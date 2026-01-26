# TICKET-05-004: Buffer Pool Manager

## Summary
Implement the buffer pool manager with hash table lookup, frame allocation, and configurable size (default 4GB capacity).

## Priority
**Critical** - Central component for all page access

## Estimated Effort
**8 Story Points** (3-4 days)

## Dependencies
- TICKET-05-001 (Page Structure)
- TICKET-05-003 (Buffer Pool Frame)
- TICKET-05-006 (Disk Manager)

## Description

The Buffer Pool Manager is the central coordinator for all page access in ECSdb. It:
- Maintains a pool of frames in memory (configurable up to 4GB+)
- Maps page IDs to frame locations via hash table
- Handles page fetches (from cache or disk)
- Coordinates with eviction policy for frame replacement
- Manages dirty page tracking for write-back

### Key Design Decisions

1. **Hash Table for Lookup**: O(1) amortized page-to-frame lookup
2. **Fixed Frame Array**: Pre-allocated frames for predictable memory
3. **Lazy Loading**: Pages loaded on demand
4. **Write-Back Policy**: Dirty pages written only on eviction or checkpoint

### Configuration

```
Default: 4GB buffer pool
  - PAGE_SIZE = 16KB
  - 4GB / 16KB = 262,144 frames

Minimum: 64MB (4,096 frames)
Maximum: Limited by system memory
```

## Technical Specification

### File Location
`ecsdb-storage/src/buffer/pool.rs`

### Data Structures

```rust
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use parking_lot::{RwLock, Mutex};

use crate::page::{PageId, SlottedPage, PageType, PAGE_SIZE};
use crate::buffer::frame::{BufferFrame, FrameId, FrameState, PinnedPage, FrameHeader};
use crate::buffer::eviction::EvictionPolicy;
use crate::disk::DiskManager;

/// Configuration for the buffer pool
#[derive(Debug, Clone)]
pub struct BufferPoolConfig {
    /// Total size in bytes (default 4GB)
    pub pool_size: usize,
    /// Number of hash table buckets (default: num_frames / 4)
    pub hash_buckets: Option<usize>,
    /// Enable prefetching
    pub prefetch_enabled: bool,
    /// Number of prefetch pages
    pub prefetch_count: usize,
}

impl Default for BufferPoolConfig {
    fn default() -> Self {
        Self {
            pool_size: 4 * 1024 * 1024 * 1024, // 4GB
            hash_buckets: None,
            prefetch_enabled: true,
            prefetch_count: 4,
        }
    }
}

impl BufferPoolConfig {
    /// Create config for specified size in MB
    pub fn with_size_mb(mb: usize) -> Self {
        Self {
            pool_size: mb * 1024 * 1024,
            ..Default::default()
        }
    }

    /// Calculate number of frames for this config
    pub fn num_frames(&self) -> usize {
        self.pool_size / PAGE_SIZE
    }

    /// Calculate hash bucket count
    pub fn bucket_count(&self) -> usize {
        self.hash_buckets.unwrap_or_else(|| {
            (self.num_frames() / 4).max(1024)
        })
    }
}

/// Page table entry mapping page ID to frame
struct PageTableEntry {
    page_id: PageId,
    frame_id: FrameId,
}

/// Hash table bucket with collision chain
struct HashBucket {
    entries: Vec<PageTableEntry>,
}

impl HashBucket {
    fn new() -> Self {
        Self { entries: Vec::new() }
    }

    fn find(&self, page_id: PageId) -> Option<FrameId> {
        self.entries.iter()
            .find(|e| e.page_id == page_id)
            .map(|e| e.frame_id)
    }

    fn insert(&mut self, page_id: PageId, frame_id: FrameId) {
        self.entries.push(PageTableEntry { page_id, frame_id });
    }

    fn remove(&mut self, page_id: PageId) -> Option<FrameId> {
        if let Some(pos) = self.entries.iter().position(|e| e.page_id == page_id) {
            Some(self.entries.swap_remove(pos).frame_id)
        } else {
            None
        }
    }
}

/// Page table using chained hashing
struct PageTable {
    buckets: Vec<RwLock<HashBucket>>,
    num_buckets: usize,
}

impl PageTable {
    fn new(num_buckets: usize) -> Self {
        let mut buckets = Vec::with_capacity(num_buckets);
        for _ in 0..num_buckets {
            buckets.push(RwLock::new(HashBucket::new()));
        }
        Self { buckets, num_buckets }
    }

    fn hash(&self, page_id: PageId) -> usize {
        (page_id.0 as usize) % self.num_buckets
    }

    fn lookup(&self, page_id: PageId) -> Option<FrameId> {
        let bucket_idx = self.hash(page_id);
        let bucket = self.buckets[bucket_idx].read();
        bucket.find(page_id)
    }

    fn insert(&self, page_id: PageId, frame_id: FrameId) {
        let bucket_idx = self.hash(page_id);
        let mut bucket = self.buckets[bucket_idx].write();
        bucket.insert(page_id, frame_id);
    }

    fn remove(&self, page_id: PageId) -> Option<FrameId> {
        let bucket_idx = self.hash(page_id);
        let mut bucket = self.buckets[bucket_idx].write();
        bucket.remove(page_id)
    }
}

/// The main buffer pool manager
pub struct BufferPoolManager {
    /// Configuration
    config: BufferPoolConfig,
    /// All frames in the pool
    frames: Vec<BufferFrame>,
    /// Page ID to frame ID mapping
    page_table: PageTable,
    /// Free frame list
    free_frames: Mutex<Vec<FrameId>>,
    /// Eviction policy
    eviction: Box<dyn EvictionPolicy + Send + Sync>,
    /// Disk manager for I/O
    disk_manager: Arc<DiskManager>,
    /// Statistics
    stats: BufferPoolStats,
}

impl BufferPoolManager {
    /// Create a new buffer pool with the given configuration
    pub fn new(
        config: BufferPoolConfig,
        disk_manager: Arc<DiskManager>,
        eviction: Box<dyn EvictionPolicy + Send + Sync>,
    ) -> Self {
        let num_frames = config.num_frames();
        let bucket_count = config.bucket_count();

        // Pre-allocate all frames
        let frames: Vec<BufferFrame> = (0..num_frames)
            .map(|i| BufferFrame::new(FrameId(i as u32)))
            .collect();

        // Initialize free list with all frames
        let free_frames: Vec<FrameId> = (0..num_frames)
            .map(|i| FrameId(i as u32))
            .collect();

        Self {
            config,
            frames,
            page_table: PageTable::new(bucket_count),
            free_frames: Mutex::new(free_frames),
            eviction,
            disk_manager,
            stats: BufferPoolStats::new(),
        }
    }

    /// Create with default configuration
    pub fn with_defaults(disk_manager: Arc<DiskManager>) -> Self {
        use crate::buffer::eviction::ClockSweep;

        let config = BufferPoolConfig::default();
        let num_frames = config.num_frames();
        let eviction = Box::new(ClockSweep::new(num_frames));

        Self::new(config, disk_manager, eviction)
    }

    /// Get number of frames in the pool
    pub fn num_frames(&self) -> usize {
        self.frames.len()
    }

    /// Fetch a page, loading from disk if necessary
    pub fn fetch_page(&self, page_id: PageId) -> Result<PinnedPage<'_>, BufferPoolError> {
        // Fast path: page already in buffer pool
        if let Some(frame_id) = self.page_table.lookup(page_id) {
            let frame = &self.frames[frame_id.as_usize()];

            // Verify the frame still has our page (might have been evicted)
            if frame.header.page_id() == page_id &&
               frame.header.state() == FrameState::Loaded {
                self.stats.record_hit();
                self.eviction.access(frame_id);
                return Ok(PinnedPage::new(frame));
            }
        }

        // Slow path: need to load from disk
        self.stats.record_miss();
        self.load_page(page_id)
    }

    /// Load a page from disk into a frame
    fn load_page(&self, page_id: PageId) -> Result<PinnedPage<'_>, BufferPoolError> {
        // Get a free frame (may trigger eviction)
        let frame_id = self.get_free_frame()?;
        let frame = &self.frames[frame_id.as_usize()];

        // Mark frame as loading
        if !frame.header.try_set_state(FrameState::Empty, FrameState::Loading) {
            // Frame was claimed by someone else, retry
            return self.fetch_page(page_id);
        }

        // Read page from disk
        let mut page_data = [0u8; PAGE_SIZE];
        match self.disk_manager.read_page(page_id, &mut page_data) {
            Ok(()) => {
                // Load data into frame
                frame.load(page_id, &page_data, 0); // TODO: get LSN from page
                frame.header.set_state(FrameState::Loaded);

                // Update page table
                self.page_table.insert(page_id, frame_id);

                // Register with eviction policy
                self.eviction.insert(frame_id);

                Ok(PinnedPage::new(frame))
            }
            Err(e) => {
                // Failed to load, reset frame
                frame.header.reset();
                self.return_free_frame(frame_id);
                Err(BufferPoolError::DiskError(e.to_string()))
            }
        }
    }

    /// Get a free frame, evicting if necessary
    fn get_free_frame(&self) -> Result<FrameId, BufferPoolError> {
        // Try to get from free list
        {
            let mut free_list = self.free_frames.lock();
            if let Some(frame_id) = free_list.pop() {
                return Ok(frame_id);
            }
        }

        // Need to evict a page
        self.evict_page()
    }

    /// Return a frame to the free list
    fn return_free_frame(&self, frame_id: FrameId) {
        let mut free_list = self.free_frames.lock();
        free_list.push(frame_id);
    }

    /// Evict a page to free up a frame
    fn evict_page(&self) -> Result<FrameId, BufferPoolError> {
        // Ask eviction policy for a victim
        let frame_id = self.eviction.evict(&self.frames)
            .ok_or(BufferPoolError::NoEvictableFrame)?;

        let frame = &self.frames[frame_id.as_usize()];
        let page_id = frame.header.page_id();

        // Try to mark as evicting
        if !frame.header.try_set_state(FrameState::Loaded, FrameState::Evicting) {
            // Someone else grabbed it, retry
            return self.get_free_frame();
        }

        // Write dirty page to disk
        if frame.header.is_dirty() {
            let page_data = frame.extract();
            self.disk_manager.write_page(page_id, &page_data)
                .map_err(|e| BufferPoolError::DiskError(e.to_string()))?;
            self.stats.record_eviction_dirty();
        } else {
            self.stats.record_eviction_clean();
        }

        // Remove from page table
        self.page_table.remove(page_id);

        // Remove from eviction policy
        self.eviction.remove(frame_id);

        // Reset frame
        frame.header.reset();

        Ok(frame_id)
    }

    /// Create a new page
    pub fn new_page(&self, page_type: PageType) -> Result<(PageId, PinnedPage<'_>), BufferPoolError> {
        // Allocate page ID from disk manager
        let page_id = self.disk_manager.allocate_page()
            .map_err(|e| BufferPoolError::DiskError(e.to_string()))?;

        // Get a free frame
        let frame_id = self.get_free_frame()?;
        let frame = &self.frames[frame_id.as_usize()];

        // Initialize new page
        let page = SlottedPage::new(page_id, page_type);
        let page_data = *page.as_bytes();

        // Mark as loading and load
        frame.header.set_state(FrameState::Loading);
        frame.load(page_id, &page_data, 0);
        frame.header.mark_dirty(); // New page is dirty
        frame.header.set_state(FrameState::Loaded);

        // Update page table
        self.page_table.insert(page_id, frame_id);

        // Register with eviction policy
        self.eviction.insert(frame_id);

        Ok((page_id, PinnedPage::new(frame)))
    }

    /// Deallocate a page
    pub fn delete_page(&self, page_id: PageId) -> Result<(), BufferPoolError> {
        // Remove from buffer pool if present
        if let Some(frame_id) = self.page_table.remove(page_id) {
            let frame = &self.frames[frame_id.as_usize()];

            // Wait for unpinned
            if frame.header.is_pinned() {
                return Err(BufferPoolError::PagePinned(page_id));
            }

            self.eviction.remove(frame_id);
            frame.header.reset();
            self.return_free_frame(frame_id);
        }

        // Mark page as free on disk
        self.disk_manager.deallocate_page(page_id)
            .map_err(|e| BufferPoolError::DiskError(e.to_string()))?;

        Ok(())
    }

    /// Flush a specific page to disk
    pub fn flush_page(&self, page_id: PageId) -> Result<(), BufferPoolError> {
        if let Some(frame_id) = self.page_table.lookup(page_id) {
            let frame = &self.frames[frame_id.as_usize()];

            if frame.header.is_dirty() {
                let page_data = frame.extract();
                self.disk_manager.write_page(page_id, &page_data)
                    .map_err(|e| BufferPoolError::DiskError(e.to_string()))?;
                frame.header.clear_dirty();
            }
        }
        Ok(())
    }

    /// Flush all dirty pages to disk
    pub fn flush_all(&self) -> Result<usize, BufferPoolError> {
        let mut flushed = 0;

        for frame in &self.frames {
            if frame.header.state() == FrameState::Loaded && frame.header.is_dirty() {
                let page_id = frame.header.page_id();
                let page_data = frame.extract();

                self.disk_manager.write_page(page_id, &page_data)
                    .map_err(|e| BufferPoolError::DiskError(e.to_string()))?;
                frame.header.clear_dirty();
                flushed += 1;
            }
        }

        Ok(flushed)
    }

    /// Get buffer pool statistics
    pub fn stats(&self) -> BufferPoolSnapshot {
        self.stats.snapshot(self)
    }

    /// Get number of free frames
    pub fn free_frame_count(&self) -> usize {
        self.free_frames.lock().len()
    }
}

/// Errors from buffer pool operations
#[derive(Debug, thiserror::Error)]
pub enum BufferPoolError {
    #[error("Page {0:?} not found")]
    PageNotFound(PageId),

    #[error("Page {0:?} is pinned and cannot be evicted")]
    PagePinned(PageId),

    #[error("No frame available for eviction (all pinned)")]
    NoEvictableFrame,

    #[error("Disk I/O error: {0}")]
    DiskError(String),

    #[error("Buffer pool is full")]
    PoolFull,
}

/// Statistics counters (atomic for lock-free updates)
pub struct BufferPoolStats {
    hits: AtomicU64,
    misses: AtomicU64,
    evictions_clean: AtomicU64,
    evictions_dirty: AtomicU64,
}

impl BufferPoolStats {
    fn new() -> Self {
        Self {
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            evictions_clean: AtomicU64::new(0),
            evictions_dirty: AtomicU64::new(0),
        }
    }

    fn record_hit(&self) {
        self.hits.fetch_add(1, Ordering::Relaxed);
    }

    fn record_miss(&self) {
        self.misses.fetch_add(1, Ordering::Relaxed);
    }

    fn record_eviction_clean(&self) {
        self.evictions_clean.fetch_add(1, Ordering::Relaxed);
    }

    fn record_eviction_dirty(&self) {
        self.evictions_dirty.fetch_add(1, Ordering::Relaxed);
    }

    fn snapshot(&self, pool: &BufferPoolManager) -> BufferPoolSnapshot {
        let hits = self.hits.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);
        let total = hits + misses;

        BufferPoolSnapshot {
            total_frames: pool.num_frames(),
            free_frames: pool.free_frame_count(),
            hits,
            misses,
            hit_ratio: if total > 0 { hits as f64 / total as f64 } else { 0.0 },
            evictions_clean: self.evictions_clean.load(Ordering::Relaxed),
            evictions_dirty: self.evictions_dirty.load(Ordering::Relaxed),
        }
    }
}

/// Snapshot of buffer pool statistics
#[derive(Debug, Clone)]
pub struct BufferPoolSnapshot {
    pub total_frames: usize,
    pub free_frames: usize,
    pub hits: u64,
    pub misses: u64,
    pub hit_ratio: f64,
    pub evictions_clean: u64,
    pub evictions_dirty: u64,
}

impl BufferPoolSnapshot {
    pub fn used_frames(&self) -> usize {
        self.total_frames - self.free_frames
    }

    pub fn total_evictions(&self) -> u64 {
        self.evictions_clean + self.evictions_dirty
    }

    pub fn dirty_eviction_ratio(&self) -> f64 {
        let total = self.total_evictions();
        if total > 0 {
            self.evictions_dirty as f64 / total as f64
        } else {
            0.0
        }
    }
}
```

## Acceptance Criteria

1. **Configuration**
   - [ ] Configurable pool size (default 4GB)
   - [ ] Minimum pool size enforced (64MB)
   - [ ] Correct frame count calculation

2. **Page Table**
   - [ ] O(1) amortized lookup
   - [ ] Concurrent access safe
   - [ ] Correct hash distribution

3. **Frame Management**
   - [ ] Pre-allocated frame array
   - [ ] Free list maintained
   - [ ] Frame state transitions correct

4. **Page Operations**
   - [ ] fetch_page returns cached or loads from disk
   - [ ] new_page allocates and initializes
   - [ ] delete_page removes from pool and disk
   - [ ] flush_page writes dirty pages
   - [ ] flush_all writes all dirty pages

5. **Eviction**
   - [ ] Evicts when no free frames
   - [ ] Writes dirty pages before evicting
   - [ ] Never evicts pinned pages

6. **Statistics**
   - [ ] Hit/miss counting
   - [ ] Hit ratio calculation
   - [ ] Eviction counting

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn create_test_pool(num_frames: usize) -> BufferPoolManager {
        let dir = tempdir().unwrap();
        let disk_manager = Arc::new(DiskManager::new(dir.path()).unwrap());
        let config = BufferPoolConfig {
            pool_size: num_frames * PAGE_SIZE,
            ..Default::default()
        };
        let eviction = Box::new(ClockSweep::new(num_frames));
        BufferPoolManager::new(config, disk_manager, eviction)
    }

    #[test]
    fn test_new_page() {
        let pool = create_test_pool(100);

        let (page_id, pinned) = pool.new_page(PageType::Data).unwrap();
        assert!(page_id.is_valid());
        assert!(pinned.is_dirty());

        // Page should be readable
        let guard = pinned.read();
        assert_eq!(guard[0..8], page_id.0.to_le_bytes());
    }

    #[test]
    fn test_fetch_page_cache_hit() {
        let pool = create_test_pool(100);

        let (page_id, _) = pool.new_page(PageType::Data).unwrap();

        // Fetch should hit cache
        let _pinned = pool.fetch_page(page_id).unwrap();

        let stats = pool.stats();
        assert!(stats.hits >= 1);
    }

    #[test]
    fn test_eviction() {
        let pool = create_test_pool(4); // Very small pool

        // Create enough pages to trigger eviction
        let mut page_ids = Vec::new();
        for _ in 0..10 {
            let (page_id, pinned) = pool.new_page(PageType::Data).unwrap();
            page_ids.push(page_id);
            drop(pinned); // Unpin immediately
        }

        let stats = pool.stats();
        assert!(stats.total_evictions() > 0);
    }

    #[test]
    fn test_flush_page() {
        let pool = create_test_pool(100);

        let (page_id, pinned) = pool.new_page(PageType::Data).unwrap();

        // Modify page
        {
            let mut guard = pinned.write();
            guard[100] = 42;
        }

        drop(pinned);

        // Flush to disk
        pool.flush_page(page_id).unwrap();

        // Verify not dirty anymore
        let pinned = pool.fetch_page(page_id).unwrap();
        assert!(!pinned.is_dirty());
    }

    #[test]
    fn test_delete_page() {
        let pool = create_test_pool(100);

        let (page_id, pinned) = pool.new_page(PageType::Data).unwrap();
        drop(pinned);

        pool.delete_page(page_id).unwrap();

        // Should have more free frames now
        let stats = pool.stats();
        assert!(stats.free_frames > 0);
    }

    #[test]
    fn test_cannot_evict_pinned() {
        let pool = create_test_pool(2);

        // Pin both frames
        let (_, pinned1) = pool.new_page(PageType::Data).unwrap();
        let (_, pinned2) = pool.new_page(PageType::Data).unwrap();

        // This should fail - no evictable frames
        let result = pool.new_page(PageType::Data);
        assert!(matches!(result, Err(BufferPoolError::NoEvictableFrame)));

        drop(pinned1);
        drop(pinned2);
    }

    #[test]
    fn test_stats() {
        let pool = create_test_pool(100);

        let stats = pool.stats();
        assert_eq!(stats.total_frames, 100);
        assert_eq!(stats.free_frames, 100);
        assert_eq!(stats.hits, 0);
        assert_eq!(stats.misses, 0);
    }
}
```

## Notes

- Hash table uses chaining for collision resolution (simple and cache-friendly)
- Frame array is pre-allocated to avoid allocation during operation
- Statistics use relaxed ordering for performance (exact counts not critical)
- PinnedPage RAII ensures pages are properly unpinned
- Eviction integrates with pluggable policy (Clock-Sweep in TICKET-05-005)
