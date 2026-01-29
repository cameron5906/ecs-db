//! Buffer pool manager for caching pages in memory.
//!
//! The buffer pool manager is the central coordinator for all page access.
//! It maintains a fixed pool of frames, maps page IDs to frames via a hash
//! table, and coordinates with the disk manager and eviction policy.
//!
//! # Key Features
//!
//! - Hash table lookup with O(1) amortized complexity
//! - Pre-allocated frame array for predictable memory usage
//! - Pluggable eviction policy (default: FIFO, production: Clock-Sweep)
//! - Write-back policy for dirty pages
//! - Statistics tracking for hit ratio monitoring
//!
//! # Implementation: TICKET-05-004

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use parking_lot::{Mutex, RwLock};

use crate::disk::{DiskError, DiskManager};
use crate::page::{PageId, PAGE_SIZE};

use super::eviction::EvictionPolicy;
use super::frame::{BufferFrame, FrameId, FrameState, PinnedPage};

/// Minimum buffer pool size (64 MB).
pub const MIN_POOL_SIZE: usize = 64 * 1024 * 1024;

/// Default buffer pool size (256 MB for reasonable testing).
pub const DEFAULT_POOL_SIZE: usize = 256 * 1024 * 1024;

/// Configuration for the buffer pool.
#[derive(Debug, Clone)]
pub struct BufferPoolConfig {
    /// Total size in bytes.
    pub pool_size: usize,
    /// Number of hash table buckets (default: num_frames / 4).
    pub hash_buckets: Option<usize>,
    /// Enable prefetching (not yet implemented).
    pub prefetch_enabled: bool,
    /// Number of prefetch pages.
    pub prefetch_count: usize,
}

impl Default for BufferPoolConfig {
    fn default() -> Self {
        Self {
            pool_size: DEFAULT_POOL_SIZE,
            hash_buckets: None,
            prefetch_enabled: false,
            prefetch_count: 4,
        }
    }
}

impl BufferPoolConfig {
    /// Create config for specified size in bytes.
    pub fn with_size(size: usize) -> Self {
        Self {
            pool_size: size.max(MIN_POOL_SIZE),
            ..Default::default()
        }
    }

    /// Create config for specified size in MB.
    pub fn with_size_mb(mb: usize) -> Self {
        Self::with_size(mb * 1024 * 1024)
    }

    /// Create config for specified number of frames.
    pub fn with_frames(num_frames: usize) -> Self {
        let min_frames = MIN_POOL_SIZE / PAGE_SIZE;
        Self::with_size(num_frames.max(min_frames) * PAGE_SIZE)
    }

    /// Create config for exact number of frames (bypasses minimum).
    ///
    /// # Safety
    /// This is intended for testing only. Production code should use
    /// `with_frames` which enforces minimum pool size.
    #[cfg(test)]
    pub fn with_frames_exact(num_frames: usize) -> Self {
        Self {
            pool_size: num_frames * PAGE_SIZE,
            hash_buckets: Some(num_frames.max(1)),
            ..Default::default()
        }
    }

    /// Calculate number of frames for this config.
    pub fn num_frames(&self) -> usize {
        self.pool_size / PAGE_SIZE
    }

    /// Calculate hash bucket count.
    pub fn bucket_count(&self) -> usize {
        self.hash_buckets
            .unwrap_or_else(|| (self.num_frames() / 4).max(64))
    }

    /// Validate the configuration.
    pub fn validate(&self) -> Result<(), BufferPoolError> {
        if self.pool_size < MIN_POOL_SIZE {
            return Err(BufferPoolError::InvalidConfig(format!(
                "Pool size {} is less than minimum {}",
                self.pool_size, MIN_POOL_SIZE
            )));
        }
        Ok(())
    }
}

/// Page table entry mapping page ID to frame.
struct PageTableEntry {
    page_id: PageId,
    frame_id: FrameId,
}

/// Hash table bucket with collision chain.
struct HashBucket {
    entries: Vec<PageTableEntry>,
}

impl HashBucket {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    fn find(&self, page_id: PageId) -> Option<FrameId> {
        self.entries
            .iter()
            .find(|e| e.page_id == page_id)
            .map(|e| e.frame_id)
    }

    fn insert(&mut self, page_id: PageId, frame_id: FrameId) {
        // Check for existing entry first
        if let Some(entry) = self.entries.iter_mut().find(|e| e.page_id == page_id) {
            entry.frame_id = frame_id;
        } else {
            self.entries.push(PageTableEntry { page_id, frame_id });
        }
    }

    fn remove(&mut self, page_id: PageId) -> Option<FrameId> {
        if let Some(pos) = self.entries.iter().position(|e| e.page_id == page_id) {
            Some(self.entries.swap_remove(pos).frame_id)
        } else {
            None
        }
    }
}

/// Page table using chained hashing.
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
        Self {
            buckets,
            num_buckets,
        }
    }

    fn hash(&self, page_id: PageId) -> usize {
        (page_id.as_u64() as usize) % self.num_buckets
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

/// Statistics for the buffer pool.
pub struct BufferPoolStats {
    /// Number of page fetches that hit the cache.
    hits: AtomicU64,
    /// Number of page fetches that missed the cache.
    misses: AtomicU64,
    /// Number of pages evicted.
    evictions: AtomicU64,
    /// Number of dirty pages flushed.
    flushes: AtomicU64,
    /// Number of new pages created.
    new_pages: AtomicU64,
}

impl BufferPoolStats {
    fn new() -> Self {
        Self {
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
            flushes: AtomicU64::new(0),
            new_pages: AtomicU64::new(0),
        }
    }

    fn record_hit(&self) {
        self.hits.fetch_add(1, Ordering::Relaxed);
    }

    fn record_miss(&self) {
        self.misses.fetch_add(1, Ordering::Relaxed);
    }

    fn record_eviction(&self) {
        self.evictions.fetch_add(1, Ordering::Relaxed);
    }

    fn record_flush(&self) {
        self.flushes.fetch_add(1, Ordering::Relaxed);
    }

    fn record_new_page(&self) {
        self.new_pages.fetch_add(1, Ordering::Relaxed);
    }

    /// Get a snapshot of current statistics.
    pub fn snapshot(&self) -> BufferPoolStatsSnapshot {
        BufferPoolStatsSnapshot {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            evictions: self.evictions.load(Ordering::Relaxed),
            flushes: self.flushes.load(Ordering::Relaxed),
            new_pages: self.new_pages.load(Ordering::Relaxed),
        }
    }
}

impl fmt::Debug for BufferPoolStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let snapshot = self.snapshot();
        f.debug_struct("BufferPoolStats")
            .field("hits", &snapshot.hits)
            .field("misses", &snapshot.misses)
            .field("evictions", &snapshot.evictions)
            .field("flushes", &snapshot.flushes)
            .field("new_pages", &snapshot.new_pages)
            .finish()
    }
}

/// Snapshot of buffer pool statistics.
#[derive(Debug, Clone)]
pub struct BufferPoolStatsSnapshot {
    /// Number of cache hits.
    pub hits: u64,
    /// Number of cache misses.
    pub misses: u64,
    /// Number of evictions.
    pub evictions: u64,
    /// Number of flushes.
    pub flushes: u64,
    /// Number of new pages created.
    pub new_pages: u64,
}

impl BufferPoolStatsSnapshot {
    /// Get total page accesses (hits + misses).
    pub fn total_accesses(&self) -> u64 {
        self.hits + self.misses
    }

    /// Get hit ratio (0.0 - 1.0).
    pub fn hit_ratio(&self) -> f64 {
        let total = self.total_accesses();
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }

    /// Get miss ratio (0.0 - 1.0).
    pub fn miss_ratio(&self) -> f64 {
        1.0 - self.hit_ratio()
    }
}

/// Errors from buffer pool operations.
#[derive(Debug, thiserror::Error)]
pub enum BufferPoolError {
    /// Invalid configuration.
    #[error("Invalid configuration: {0}")]
    InvalidConfig(String),

    /// Page not found.
    #[error("Page {0:?} not found")]
    PageNotFound(PageId),

    /// Page is pinned and cannot be evicted.
    #[error("Page {0:?} is pinned")]
    PagePinned(PageId),

    /// No free frames available and no evictable frames.
    #[error("No free frames available")]
    NoFreeFrames,

    /// Disk error.
    #[error("Disk error: {0}")]
    DiskError(String),

    /// Frame state error.
    #[error("Frame state error: expected {expected}, found {found}")]
    FrameStateError {
        /// Expected state.
        expected: String,
        /// Actual state.
        found: String,
    },
}

impl From<DiskError> for BufferPoolError {
    fn from(err: DiskError) -> Self {
        BufferPoolError::DiskError(err.to_string())
    }
}

/// The main buffer pool manager.
pub struct BufferPoolManager {
    /// Configuration.
    config: BufferPoolConfig,
    /// All frames in the pool.
    frames: Vec<BufferFrame>,
    /// Page ID to frame ID mapping.
    page_table: PageTable,
    /// Free frame list.
    free_frames: Mutex<Vec<FrameId>>,
    /// Eviction policy.
    eviction: Box<dyn EvictionPolicy>,
    /// Disk manager for I/O.
    disk_manager: Arc<DiskManager>,
    /// Statistics.
    stats: BufferPoolStats,
}

impl BufferPoolManager {
    /// Create a new buffer pool with the given configuration.
    pub fn new(
        config: BufferPoolConfig,
        disk_manager: Arc<DiskManager>,
        eviction: Box<dyn EvictionPolicy>,
    ) -> Result<Self, BufferPoolError> {
        config.validate()?;

        let num_frames = config.num_frames();
        let bucket_count = config.bucket_count();

        // Pre-allocate all frames
        let frames: Vec<BufferFrame> = (0..num_frames)
            .map(|i| BufferFrame::new(FrameId::new(i as u32)))
            .collect();

        // Initialize free list with all frames
        let free_frames: Vec<FrameId> = (0..num_frames).map(|i| FrameId::new(i as u32)).collect();

        Ok(Self {
            config,
            frames,
            page_table: PageTable::new(bucket_count),
            free_frames: Mutex::new(free_frames),
            eviction,
            disk_manager,
            stats: BufferPoolStats::new(),
        })
    }

    /// Create a new buffer pool without validation (for testing).
    #[cfg(test)]
    pub fn new_unchecked(
        config: BufferPoolConfig,
        disk_manager: Arc<DiskManager>,
        eviction: Box<dyn EvictionPolicy>,
    ) -> Result<Self, BufferPoolError> {
        let num_frames = config.num_frames();
        let bucket_count = config.bucket_count();

        let frames: Vec<BufferFrame> = (0..num_frames)
            .map(|i| BufferFrame::new(FrameId::new(i as u32)))
            .collect();

        let free_frames: Vec<FrameId> = (0..num_frames).map(|i| FrameId::new(i as u32)).collect();

        Ok(Self {
            config,
            frames,
            page_table: PageTable::new(bucket_count),
            free_frames: Mutex::new(free_frames),
            eviction,
            disk_manager,
            stats: BufferPoolStats::new(),
        })
    }

    /// Fetch a page from the buffer pool.
    ///
    /// If the page is already cached, returns it immediately.
    /// Otherwise, loads it from disk into a free frame.
    pub fn fetch_page(&self, page_id: PageId) -> Result<PinnedPage<'_>, BufferPoolError> {
        // Check if already in pool
        if let Some(frame_id) = self.page_table.lookup(page_id) {
            let frame = &self.frames[frame_id.as_usize()];

            // Verify it's still the right page (could have been evicted and reused)
            if frame.header.page_id() == page_id
                && frame.header.state() == FrameState::Loaded
            {
                self.stats.record_hit();
                self.eviction.access(frame_id);
                return Ok(PinnedPage::new(frame));
            }
        }

        // Cache miss - need to load from disk
        self.stats.record_miss();
        self.load_page(page_id)
    }

    /// Load a page from disk into the buffer pool.
    fn load_page(&self, page_id: PageId) -> Result<PinnedPage<'_>, BufferPoolError> {
        // Get a free frame (may evict)
        let frame_id = self.get_free_frame()?;
        let frame = &self.frames[frame_id.as_usize()];

        // Transition to loading state
        if !frame
            .header
            .try_set_state(FrameState::Empty, FrameState::Loading)
        {
            // Frame was grabbed by another thread, retry
            return self.load_page(page_id);
        }

        // Read page from disk
        let mut buf = [0u8; PAGE_SIZE];
        match self.disk_manager.read_page(page_id, &mut buf) {
            Ok(()) => {
                // Load data into frame
                frame.load(page_id, &buf, 0);
                frame.header.set_state(FrameState::Loaded);

                // Update page table
                self.page_table.insert(page_id, frame_id);

                // Register with eviction policy
                self.eviction.insert(frame_id);

                Ok(PinnedPage::new(frame))
            }
            Err(e) => {
                // Failed to load - return frame to free list
                frame.header.reset();
                self.return_free_frame(frame_id);
                Err(e.into())
            }
        }
    }

    /// Get a free frame, evicting if necessary.
    fn get_free_frame(&self) -> Result<FrameId, BufferPoolError> {
        // Try to get from free list first
        {
            let mut free_list = self.free_frames.lock();
            if let Some(frame_id) = free_list.pop() {
                return Ok(frame_id);
            }
        }

        // Need to evict
        self.evict_frame()
    }

    /// Return a frame to the free list.
    fn return_free_frame(&self, frame_id: FrameId) {
        let mut free_list = self.free_frames.lock();
        free_list.push(frame_id);
    }

    /// Evict a frame to make room for a new page.
    fn evict_frame(&self) -> Result<FrameId, BufferPoolError> {
        // Try multiple times to find an evictable frame
        for _ in 0..self.config.num_frames() {
            if let Some(victim_id) = self.eviction.evict() {
                let frame = &self.frames[victim_id.as_usize()];

                // Skip if pinned
                if frame.header.is_pinned() {
                    // Re-insert for later consideration
                    self.eviction.insert(victim_id);
                    continue;
                }

                // Skip if not in loaded state
                if frame.header.state() != FrameState::Loaded {
                    continue;
                }

                // Try to transition to evicting
                if !frame
                    .header
                    .try_set_state(FrameState::Loaded, FrameState::Evicting)
                {
                    // State changed, skip
                    self.eviction.insert(victim_id);
                    continue;
                }

                // Write dirty page to disk
                if frame.header.is_dirty() {
                    let page_id = frame.header.page_id();
                    let data = frame.extract();
                    if let Err(e) = self.disk_manager.write_page(page_id, &data) {
                        // Failed to write - abort eviction
                        frame.header.set_state(FrameState::Loaded);
                        self.eviction.insert(victim_id);
                        return Err(e.into());
                    }
                    self.stats.record_flush();
                }

                // Remove from page table
                let page_id = frame.header.page_id();
                self.page_table.remove(page_id);

                // Reset frame
                frame.header.reset();

                self.stats.record_eviction();
                return Ok(victim_id);
            } else {
                // No frames in eviction policy - all must be pinned
                break;
            }
        }

        Err(BufferPoolError::NoFreeFrames)
    }

    /// Create a new page in the buffer pool.
    ///
    /// Allocates a page ID from the disk manager and loads an empty
    /// page into a frame. The page is marked dirty.
    pub fn new_page(&self) -> Result<(PageId, PinnedPage<'_>), BufferPoolError> {
        // Allocate page ID from disk manager
        let page_id = self.disk_manager.allocate_page()?;

        // Get a free frame
        let frame_id = self.get_free_frame()?;
        let frame = &self.frames[frame_id.as_usize()];

        // Transition to loading state
        if !frame
            .header
            .try_set_state(FrameState::Empty, FrameState::Loading)
        {
            // Frame was grabbed by another thread
            self.disk_manager.deallocate_page(page_id)?;
            return self.new_page();
        }

        // Initialize empty page
        let empty_page = [0u8; PAGE_SIZE];
        frame.load(page_id, &empty_page, 0);
        frame.header.mark_dirty(); // New page is dirty
        frame.header.set_state(FrameState::Loaded);

        // Update page table
        self.page_table.insert(page_id, frame_id);

        // Register with eviction policy
        self.eviction.insert(frame_id);

        self.stats.record_new_page();

        Ok((page_id, PinnedPage::new(frame)))
    }

    /// Delete a page from the buffer pool and disk.
    pub fn delete_page(&self, page_id: PageId) -> Result<(), BufferPoolError> {
        // Remove from buffer pool if present
        if let Some(frame_id) = self.page_table.remove(page_id) {
            let frame = &self.frames[frame_id.as_usize()];

            // Check if pinned
            if frame.header.is_pinned() {
                // Re-add to page table and fail
                self.page_table.insert(page_id, frame_id);
                return Err(BufferPoolError::PagePinned(page_id));
            }

            // Remove from eviction policy
            self.eviction.remove(frame_id);

            // Reset frame
            frame.header.reset();

            // Return to free list
            self.return_free_frame(frame_id);
        }

        // Mark page as free on disk
        self.disk_manager.deallocate_page(page_id)?;

        Ok(())
    }

    /// Flush a specific page to disk.
    pub fn flush_page(&self, page_id: PageId) -> Result<(), BufferPoolError> {
        if let Some(frame_id) = self.page_table.lookup(page_id) {
            let frame = &self.frames[frame_id.as_usize()];

            if frame.header.is_dirty() && frame.header.page_id() == page_id {
                let page_data = frame.extract();
                self.disk_manager.write_page(page_id, &page_data)?;
                frame.header.clear_dirty();
                self.stats.record_flush();
            }
        }
        Ok(())
    }

    /// Flush all dirty pages to disk.
    pub fn flush_all(&self) -> Result<usize, BufferPoolError> {
        let mut flushed = 0;

        for frame in &self.frames {
            if frame.header.is_dirty() && frame.header.state() == FrameState::Loaded {
                let page_id = frame.header.page_id();
                if !page_id.is_null() {
                    let page_data = frame.extract();
                    self.disk_manager.write_page(page_id, &page_data)?;
                    frame.header.clear_dirty();
                    self.stats.record_flush();
                    flushed += 1;
                }
            }
        }

        Ok(flushed)
    }

    /// Get buffer pool statistics.
    pub fn stats(&self) -> BufferPoolStatsSnapshot {
        self.stats.snapshot()
    }

    /// Get the number of frames in the pool.
    pub fn num_frames(&self) -> usize {
        self.frames.len()
    }

    /// Get the number of free frames.
    pub fn free_frame_count(&self) -> usize {
        self.free_frames.lock().len()
    }

    /// Get the pool configuration.
    pub fn config(&self) -> &BufferPoolConfig {
        &self.config
    }

    /// Check if a page is in the buffer pool.
    pub fn contains_page(&self, page_id: PageId) -> bool {
        self.page_table.lookup(page_id).is_some()
    }

    /// Get the disk manager reference.
    pub fn disk_manager(&self) -> &Arc<DiskManager> {
        &self.disk_manager
    }
}

impl fmt::Debug for BufferPoolManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BufferPoolManager")
            .field("num_frames", &self.num_frames())
            .field("free_frames", &self.free_frame_count())
            .field("stats", &self.stats)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::eviction::FifoEviction;
    use tempfile::tempdir;

    fn create_test_pool(num_frames: usize) -> (BufferPoolManager, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let disk_manager = Arc::new(DiskManager::new(dir.path()).unwrap());
        let config = BufferPoolConfig::with_frames_exact(num_frames);
        let eviction = Box::new(FifoEviction::with_capacity(num_frames));
        let pool = BufferPoolManager::new_unchecked(config, disk_manager, eviction).unwrap();
        (pool, dir)
    }

    // =========================================================================
    // Configuration tests
    // =========================================================================

    #[test]
    fn test_config_default() {
        let config = BufferPoolConfig::default();
        assert_eq!(config.pool_size, DEFAULT_POOL_SIZE);
        assert!(config.num_frames() > 0);
    }

    #[test]
    fn test_config_with_size_mb() {
        let config = BufferPoolConfig::with_size_mb(128);
        assert_eq!(config.pool_size, 128 * 1024 * 1024);
    }

    #[test]
    fn test_config_with_frames() {
        let config = BufferPoolConfig::with_frames(1000);
        assert_eq!(config.num_frames(), 1000.max(MIN_POOL_SIZE / PAGE_SIZE));
    }

    #[test]
    fn test_config_minimum_enforced() {
        let config = BufferPoolConfig::with_size(1024); // Way too small
        assert!(config.pool_size >= MIN_POOL_SIZE);
    }

    #[test]
    fn test_config_validate() {
        let mut config = BufferPoolConfig::default();
        assert!(config.validate().is_ok());

        config.pool_size = 1024;
        assert!(config.validate().is_err());
    }

    // =========================================================================
    // Pool creation tests
    // =========================================================================

    #[test]
    fn test_pool_creation() {
        let (pool, _dir) = create_test_pool(100);
        assert!(pool.num_frames() >= 100);
        assert_eq!(pool.free_frame_count(), pool.num_frames());
    }

    // =========================================================================
    // Page operations tests
    // =========================================================================

    #[test]
    fn test_new_page() {
        let (pool, _dir) = create_test_pool(100);

        let (page_id, pinned) = pool.new_page().unwrap();

        assert!(!page_id.is_null());
        assert!(pinned.is_dirty());
        assert!(pool.contains_page(page_id));

        let stats = pool.stats();
        assert_eq!(stats.new_pages, 1);
    }

    #[test]
    fn test_new_page_multiple() {
        let (pool, _dir) = create_test_pool(100);

        let mut page_ids = Vec::new();
        for _ in 0..10 {
            let (page_id, _pinned) = pool.new_page().unwrap();
            page_ids.push(page_id);
        }

        // All pages should be unique
        let unique: std::collections::HashSet<_> = page_ids.iter().collect();
        assert_eq!(unique.len(), 10);

        let stats = pool.stats();
        assert_eq!(stats.new_pages, 10);
    }

    #[test]
    fn test_fetch_page_cached() {
        let (pool, _dir) = create_test_pool(100);

        // Create a new page
        let (page_id, pinned) = pool.new_page().unwrap();

        // Write some data
        {
            let mut guard = pinned.write();
            guard[0..4].copy_from_slice(&[1, 2, 3, 4]);
        }
        drop(pinned);

        // Fetch it - should hit cache
        let pinned2 = pool.fetch_page(page_id).unwrap();
        {
            let guard = pinned2.read();
            assert_eq!(&guard[0..4], &[1, 2, 3, 4]);
        }

        let stats = pool.stats();
        assert_eq!(stats.hits, 1);
        assert_eq!(stats.misses, 0);
    }

    #[test]
    fn test_fetch_page_from_disk() {
        let dir = tempdir().unwrap();
        let disk_manager = Arc::new(DiskManager::new(dir.path()).unwrap());

        // Create page and write data
        let page_id = {
            let config = BufferPoolConfig::with_frames(100);
            let eviction = Box::new(FifoEviction::with_capacity(100));
            let pool = BufferPoolManager::new(config, disk_manager.clone(), eviction).unwrap();

            let (page_id, pinned) = pool.new_page().unwrap();
            {
                let mut guard = pinned.write();
                guard[100] = 42;
            }
            drop(pinned);
            pool.flush_all().unwrap();
            page_id
        };

        // Create new pool and fetch the page (cache miss)
        let config = BufferPoolConfig::with_frames(100);
        let eviction = Box::new(FifoEviction::with_capacity(100));
        let pool = BufferPoolManager::new(config, disk_manager, eviction).unwrap();

        let pinned = pool.fetch_page(page_id).unwrap();
        {
            let guard = pinned.read();
            assert_eq!(guard[100], 42);
        }

        let stats = pool.stats();
        assert_eq!(stats.misses, 1);
    }

    #[test]
    fn test_delete_page() {
        let (pool, _dir) = create_test_pool(100);

        let (page_id, pinned) = pool.new_page().unwrap();
        drop(pinned); // Unpin

        assert!(pool.contains_page(page_id));

        pool.delete_page(page_id).unwrap();

        assert!(!pool.contains_page(page_id));
    }

    #[test]
    fn test_delete_page_pinned_fails() {
        let (pool, _dir) = create_test_pool(100);

        let (page_id, _pinned) = pool.new_page().unwrap();
        // Page is still pinned

        let result = pool.delete_page(page_id);
        assert!(matches!(result, Err(BufferPoolError::PagePinned(_))));
    }

    // =========================================================================
    // Flush tests
    // =========================================================================

    #[test]
    fn test_flush_page() {
        let (pool, _dir) = create_test_pool(100);

        let (page_id, pinned) = pool.new_page().unwrap();
        {
            let mut guard = pinned.write();
            guard[0] = 99;
        }
        drop(pinned);

        assert!(pool.flush_page(page_id).is_ok());

        let stats = pool.stats();
        assert_eq!(stats.flushes, 1);
    }

    #[test]
    fn test_flush_all() {
        let (pool, _dir) = create_test_pool(100);

        // Create multiple dirty pages
        for _ in 0..5 {
            let (_page_id, pinned) = pool.new_page().unwrap();
            {
                let mut guard = pinned.write();
                guard[0] = 1;
            }
            // pinned is dropped here, unpinning the page
        }

        let flushed = pool.flush_all().unwrap();
        assert_eq!(flushed, 5);
    }

    // =========================================================================
    // Eviction tests
    // =========================================================================

    #[test]
    fn test_eviction_on_full_pool() {
        // Create a small pool
        let (pool, _dir) = create_test_pool(10);

        // Fill the pool
        let mut page_ids = Vec::new();
        for _ in 0..10 {
            let (page_id, _pinned) = pool.new_page().unwrap();
            page_ids.push(page_id);
            // pinned dropped here - page unpinned
        }

        assert_eq!(pool.free_frame_count(), 0);

        // Create one more - should trigger eviction
        let (new_page_id, _pinned) = pool.new_page().unwrap();
        page_ids.push(new_page_id);

        let stats = pool.stats();
        assert!(stats.evictions >= 1);
    }

    #[test]
    fn test_eviction_writes_dirty() {
        let dir = tempdir().unwrap();
        let disk_manager = Arc::new(DiskManager::new(dir.path()).unwrap());

        let config = BufferPoolConfig::with_frames_exact(10);
        let eviction = Box::new(FifoEviction::with_capacity(10));
        let pool = BufferPoolManager::new_unchecked(config, disk_manager.clone(), eviction).unwrap();

        // Fill pool with dirty pages
        let first_page_id;
        {
            let (page_id, pinned) = pool.new_page().unwrap();
            first_page_id = page_id;
            {
                let mut guard = pinned.write();
                guard[50] = 77;
            }
            // Unpin
        }

        // Fill remaining slots
        for _ in 1..10 {
            let (_page_id, _pinned) = pool.new_page().unwrap();
        }

        // One more should evict the first (FIFO)
        let _ = pool.new_page().unwrap();

        // The evicted page should have been written to disk
        // Read it directly from disk to verify
        let mut buf = [0u8; PAGE_SIZE];
        disk_manager.read_page(first_page_id, &mut buf).unwrap();
        assert_eq!(buf[50], 77);
    }

    #[test]
    fn test_no_evict_pinned() {
        let (pool, _dir) = create_test_pool(5);

        // Pin all pages
        let mut pinned_pages = Vec::new();
        for _ in 0..5 {
            let (_, pinned) = pool.new_page().unwrap();
            pinned_pages.push(pinned);
        }

        // Try to create one more - should fail
        let result = pool.new_page();
        assert!(matches!(result, Err(BufferPoolError::NoFreeFrames)));
    }

    // =========================================================================
    // Statistics tests
    // =========================================================================

    #[test]
    fn test_stats_hit_ratio() {
        let (pool, _dir) = create_test_pool(100);

        // Create and access pages
        let (page_id, pinned) = pool.new_page().unwrap();
        drop(pinned);

        // Fetch same page multiple times (should hit)
        for _ in 0..10 {
            let pinned = pool.fetch_page(page_id).unwrap();
            drop(pinned);
        }

        let stats = pool.stats();
        assert_eq!(stats.hits, 10);
        assert_eq!(stats.misses, 0);
        assert!((stats.hit_ratio() - 1.0).abs() < 0.001);
    }

    #[test]
    fn test_stats_snapshot_methods() {
        let snapshot = BufferPoolStatsSnapshot {
            hits: 80,
            misses: 20,
            evictions: 5,
            flushes: 10,
            new_pages: 100,
        };

        assert_eq!(snapshot.total_accesses(), 100);
        assert!((snapshot.hit_ratio() - 0.8).abs() < 0.001);
        assert!((snapshot.miss_ratio() - 0.2).abs() < 0.001);
    }

    // =========================================================================
    // Utility tests
    // =========================================================================

    #[test]
    fn test_contains_page() {
        let (pool, _dir) = create_test_pool(100);

        let (page_id, pinned) = pool.new_page().unwrap();
        assert!(pool.contains_page(page_id));

        drop(pinned);
        pool.delete_page(page_id).unwrap();

        assert!(!pool.contains_page(page_id));
    }

    #[test]
    fn test_pool_debug() {
        let (pool, _dir) = create_test_pool(100);
        let debug = format!("{:?}", pool);
        assert!(debug.contains("BufferPoolManager"));
        assert!(debug.contains("num_frames"));
    }
}
