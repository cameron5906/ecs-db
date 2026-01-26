# TICKET-05-003: Buffer Pool Frame

## Summary
Implement the buffer pool frame structure that wraps pages with metadata for caching (page_id, pin_count, dirty_flag, access tracking).

## Priority
**Critical** - Required for buffer pool management

## Estimated Effort
**3 Story Points** (1-2 days)

## Dependencies
- TICKET-05-001 (Page Structure)

## Description

A buffer pool frame is the container that holds a page in memory along with metadata needed for buffer management:
- **Page ID**: Identifies which page is in this frame
- **Pin Count**: Number of active references (prevents eviction)
- **Dirty Flag**: Whether page has been modified
- **Access Bit**: Used by clock-sweep eviction algorithm
- **Frame State**: Empty, loading, loaded, evicting

Frames must handle concurrent access safely while minimizing lock contention.

### Frame Lifecycle

```
                  ┌──────────┐
                  │  Empty   │
                  └────┬─────┘
                       │ load
                  ┌────▼─────┐
                  │ Loading  │
                  └────┬─────┘
                       │ complete
       pin ┌──────────┐
      ┌────│  Loaded  │◄────┐
      │    └────┬─────┘     │ pin_count > 0
      │         │ evict     │
      │    ┌────▼─────┐     │
      │    │ Evicting │─────┘ abort
      │    └────┬─────┘
      │         │ complete
      │    ┌────▼─────┐
      └────►  Empty   │
           └──────────┘
```

## Technical Specification

### File Location
`ecsdb-storage/src/buffer/frame.rs`

### Data Structures

```rust
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use parking_lot::Mutex;

use crate::page::{PageId, SlottedPage, PAGE_SIZE};

/// State of a buffer frame
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameState {
    /// Frame is empty/available
    Empty = 0,
    /// Page is being loaded from disk
    Loading = 1,
    /// Page is loaded and available
    Loaded = 2,
    /// Page is being evicted
    Evicting = 3,
}

impl FrameState {
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(FrameState::Empty),
            1 => Some(FrameState::Loading),
            2 => Some(FrameState::Loaded),
            3 => Some(FrameState::Evicting),
            _ => None,
        }
    }
}

/// Unique identifier for a frame in the buffer pool
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameId(pub u32);

impl FrameId {
    pub const INVALID: FrameId = FrameId(u32::MAX);

    pub fn as_usize(self) -> usize {
        self.0 as usize
    }
}

/// Metadata for a buffer frame (stored separately from page data)
pub struct FrameHeader {
    /// ID of the page currently in this frame
    page_id: AtomicU64,
    /// Number of pins (active references)
    pin_count: AtomicU32,
    /// Frame state
    state: AtomicU32,
    /// Whether the page has been modified
    dirty: AtomicBool,
    /// Access bit for clock-sweep (recently accessed)
    accessed: AtomicBool,
    /// LSN at time of load (for recovery)
    load_lsn: AtomicU64,
}

impl FrameHeader {
    pub fn new() -> Self {
        Self {
            page_id: AtomicU64::new(PageId::INVALID.0),
            pin_count: AtomicU32::new(0),
            state: AtomicU32::new(FrameState::Empty as u32),
            dirty: AtomicBool::new(false),
            accessed: AtomicBool::new(false),
            load_lsn: AtomicU64::new(0),
        }
    }

    /// Get the page ID
    pub fn page_id(&self) -> PageId {
        PageId(self.page_id.load(Ordering::Acquire))
    }

    /// Set the page ID
    pub fn set_page_id(&self, page_id: PageId) {
        self.page_id.store(page_id.0, Ordering::Release);
    }

    /// Get the pin count
    pub fn pin_count(&self) -> u32 {
        self.pin_count.load(Ordering::Acquire)
    }

    /// Increment pin count, returns new count
    pub fn pin(&self) -> u32 {
        self.accessed.store(true, Ordering::Release);
        self.pin_count.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Decrement pin count, returns new count
    pub fn unpin(&self) -> u32 {
        let old = self.pin_count.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(old > 0, "Unpinning frame with pin_count = 0");
        old - 1
    }

    /// Check if frame is pinned
    pub fn is_pinned(&self) -> bool {
        self.pin_count.load(Ordering::Acquire) > 0
    }

    /// Get current state
    pub fn state(&self) -> FrameState {
        FrameState::from_u8(self.state.load(Ordering::Acquire) as u8)
            .unwrap_or(FrameState::Empty)
    }

    /// Try to transition state (returns true if successful)
    pub fn try_set_state(&self, expected: FrameState, new: FrameState) -> bool {
        self.state.compare_exchange(
            expected as u32,
            new as u32,
            Ordering::AcqRel,
            Ordering::Acquire,
        ).is_ok()
    }

    /// Force set state (use with caution)
    pub fn set_state(&self, state: FrameState) {
        self.state.store(state as u32, Ordering::Release);
    }

    /// Check if dirty
    pub fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
    }

    /// Mark as dirty
    pub fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
    }

    /// Clear dirty flag
    pub fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Release);
    }

    /// Check if recently accessed
    pub fn is_accessed(&self) -> bool {
        self.accessed.load(Ordering::Acquire)
    }

    /// Clear access bit (returns old value)
    pub fn clear_accessed(&self) -> bool {
        self.accessed.swap(false, Ordering::AcqRel)
    }

    /// Set access bit
    pub fn set_accessed(&self) {
        self.accessed.store(true, Ordering::Release);
    }

    /// Get load LSN
    pub fn load_lsn(&self) -> u64 {
        self.load_lsn.load(Ordering::Acquire)
    }

    /// Set load LSN
    pub fn set_load_lsn(&self, lsn: u64) {
        self.load_lsn.store(lsn, Ordering::Release);
    }

    /// Reset frame to empty state
    pub fn reset(&self) {
        self.page_id.store(PageId::INVALID.0, Ordering::Release);
        self.pin_count.store(0, Ordering::Release);
        self.state.store(FrameState::Empty as u32, Ordering::Release);
        self.dirty.store(false, Ordering::Release);
        self.accessed.store(false, Ordering::Release);
        self.load_lsn.store(0, Ordering::Release);
    }

    /// Check if frame can be evicted
    pub fn can_evict(&self) -> bool {
        !self.is_pinned() && self.state() == FrameState::Loaded
    }
}

impl Default for FrameHeader {
    fn default() -> Self {
        Self::new()
    }
}

/// A buffer pool frame containing page data and metadata
pub struct BufferFrame {
    /// Frame identifier
    pub frame_id: FrameId,
    /// Frame metadata (lock-free)
    pub header: FrameHeader,
    /// Page data (protected by RwLock)
    data: RwLock<Box<[u8; PAGE_SIZE]>>,
}

impl BufferFrame {
    /// Create a new empty frame
    pub fn new(frame_id: FrameId) -> Self {
        Self {
            frame_id,
            header: FrameHeader::new(),
            data: RwLock::new(Box::new([0u8; PAGE_SIZE])),
        }
    }

    /// Get read access to page data
    pub fn read(&self) -> FrameReadGuard<'_> {
        self.header.set_accessed();
        FrameReadGuard {
            guard: self.data.read().unwrap(),
            header: &self.header,
        }
    }

    /// Get write access to page data (marks dirty)
    pub fn write(&self) -> FrameWriteGuard<'_> {
        self.header.set_accessed();
        self.header.mark_dirty();
        FrameWriteGuard {
            guard: self.data.write().unwrap(),
            header: &self.header,
        }
    }

    /// Try to get read access (non-blocking)
    pub fn try_read(&self) -> Option<FrameReadGuard<'_>> {
        self.data.try_read().ok().map(|guard| {
            self.header.set_accessed();
            FrameReadGuard {
                guard,
                header: &self.header,
            }
        })
    }

    /// Try to get write access (non-blocking)
    pub fn try_write(&self) -> Option<FrameWriteGuard<'_>> {
        self.data.try_write().ok().map(|guard| {
            self.header.set_accessed();
            self.header.mark_dirty();
            FrameWriteGuard {
                guard,
                header: &self.header,
            }
        })
    }

    /// Load page data into frame (used during page fetch)
    pub fn load(&self, page_id: PageId, data: &[u8; PAGE_SIZE], lsn: u64) {
        let mut guard = self.data.write().unwrap();
        guard.copy_from_slice(data);
        self.header.set_page_id(page_id);
        self.header.set_load_lsn(lsn);
        self.header.clear_dirty();
        self.header.set_accessed();
    }

    /// Extract page data for writing to disk
    pub fn extract(&self) -> Box<[u8; PAGE_SIZE]> {
        let guard = self.data.read().unwrap();
        guard.clone()
    }

    /// Get frame statistics
    pub fn stats(&self) -> FrameStats {
        FrameStats {
            frame_id: self.frame_id,
            page_id: self.header.page_id(),
            state: self.header.state(),
            pin_count: self.header.pin_count(),
            is_dirty: self.header.is_dirty(),
            is_accessed: self.header.is_accessed(),
        }
    }
}

/// Read guard for page data
pub struct FrameReadGuard<'a> {
    guard: RwLockReadGuard<'a, Box<[u8; PAGE_SIZE]>>,
    header: &'a FrameHeader,
}

impl<'a> std::ops::Deref for FrameReadGuard<'a> {
    type Target = [u8; PAGE_SIZE];

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl<'a> FrameReadGuard<'a> {
    pub fn page_id(&self) -> PageId {
        self.header.page_id()
    }

    pub fn is_dirty(&self) -> bool {
        self.header.is_dirty()
    }
}

/// Write guard for page data
pub struct FrameWriteGuard<'a> {
    guard: RwLockWriteGuard<'a, Box<[u8; PAGE_SIZE]>>,
    header: &'a FrameHeader,
}

impl<'a> std::ops::Deref for FrameWriteGuard<'a> {
    type Target = [u8; PAGE_SIZE];

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl<'a> std::ops::DerefMut for FrameWriteGuard<'a> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

impl<'a> FrameWriteGuard<'a> {
    pub fn page_id(&self) -> PageId {
        self.header.page_id()
    }
}

/// Statistics for a single frame
#[derive(Debug, Clone)]
pub struct FrameStats {
    pub frame_id: FrameId,
    pub page_id: PageId,
    pub state: FrameState,
    pub pin_count: u32,
    pub is_dirty: bool,
    pub is_accessed: bool,
}

/// A pinned page handle that automatically unpins on drop
pub struct PinnedPage<'a> {
    frame: &'a BufferFrame,
}

impl<'a> PinnedPage<'a> {
    pub fn new(frame: &'a BufferFrame) -> Self {
        frame.header.pin();
        Self { frame }
    }

    pub fn page_id(&self) -> PageId {
        self.frame.header.page_id()
    }

    pub fn frame_id(&self) -> FrameId {
        self.frame.frame_id
    }

    pub fn read(&self) -> FrameReadGuard<'_> {
        self.frame.read()
    }

    pub fn write(&self) -> FrameWriteGuard<'_> {
        self.frame.write()
    }

    pub fn is_dirty(&self) -> bool {
        self.frame.header.is_dirty()
    }

    pub fn mark_dirty(&self) {
        self.frame.header.mark_dirty();
    }
}

impl<'a> Drop for PinnedPage<'a> {
    fn drop(&mut self) {
        self.frame.header.unpin();
    }
}
```

## Acceptance Criteria

1. **FrameHeader**
   - [ ] Atomic page_id access
   - [ ] Atomic pin_count with increment/decrement
   - [ ] Atomic state transitions with CAS
   - [ ] Atomic dirty flag
   - [ ] Atomic access bit for clock-sweep
   - [ ] LSN tracking for recovery

2. **BufferFrame**
   - [ ] Frame holds PAGE_SIZE bytes
   - [ ] RwLock for concurrent read/write access
   - [ ] Read access sets access bit
   - [ ] Write access sets dirty flag
   - [ ] Load/extract methods for I/O

3. **Guard Types**
   - [ ] FrameReadGuard provides immutable access
   - [ ] FrameWriteGuard provides mutable access
   - [ ] Guards auto-release on drop

4. **PinnedPage**
   - [ ] Auto-pins on creation
   - [ ] Auto-unpins on drop
   - [ ] Provides read/write access

5. **Concurrency**
   - [ ] Multiple readers allowed
   - [ ] Single writer exclusive
   - [ ] Pin/unpin is lock-free

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn test_frame_header_defaults() {
        let header = FrameHeader::new();

        assert_eq!(header.page_id(), PageId::INVALID);
        assert_eq!(header.pin_count(), 0);
        assert_eq!(header.state(), FrameState::Empty);
        assert!(!header.is_dirty());
        assert!(!header.is_accessed());
    }

    #[test]
    fn test_pin_unpin() {
        let header = FrameHeader::new();

        assert_eq!(header.pin(), 1);
        assert_eq!(header.pin(), 2);
        assert!(header.is_pinned());

        assert_eq!(header.unpin(), 1);
        assert_eq!(header.unpin(), 0);
        assert!(!header.is_pinned());
    }

    #[test]
    fn test_state_transitions() {
        let header = FrameHeader::new();

        assert!(header.try_set_state(FrameState::Empty, FrameState::Loading));
        assert_eq!(header.state(), FrameState::Loading);

        assert!(!header.try_set_state(FrameState::Empty, FrameState::Loaded));
        assert_eq!(header.state(), FrameState::Loading);

        assert!(header.try_set_state(FrameState::Loading, FrameState::Loaded));
        assert_eq!(header.state(), FrameState::Loaded);
    }

    #[test]
    fn test_dirty_flag() {
        let header = FrameHeader::new();

        assert!(!header.is_dirty());
        header.mark_dirty();
        assert!(header.is_dirty());
        header.clear_dirty();
        assert!(!header.is_dirty());
    }

    #[test]
    fn test_access_bit() {
        let header = FrameHeader::new();

        assert!(!header.is_accessed());
        header.set_accessed();
        assert!(header.is_accessed());
        assert!(header.clear_accessed());
        assert!(!header.is_accessed());
    }

    #[test]
    fn test_frame_read_write() {
        let frame = BufferFrame::new(FrameId(0));

        // Write some data
        {
            let mut guard = frame.write();
            guard[0..4].copy_from_slice(&[1, 2, 3, 4]);
        }

        // Read it back
        {
            let guard = frame.read();
            assert_eq!(&guard[0..4], &[1, 2, 3, 4]);
        }

        assert!(frame.header.is_dirty());
    }

    #[test]
    fn test_frame_load() {
        let frame = BufferFrame::new(FrameId(0));
        let mut data = [0u8; PAGE_SIZE];
        data[0..8].copy_from_slice(&42u64.to_le_bytes());

        frame.load(PageId(42), &data, 100);

        assert_eq!(frame.header.page_id(), PageId(42));
        assert_eq!(frame.header.load_lsn(), 100);
        assert!(!frame.header.is_dirty());

        let guard = frame.read();
        assert_eq!(&guard[0..8], &42u64.to_le_bytes());
    }

    #[test]
    fn test_pinned_page_raii() {
        let frame = BufferFrame::new(FrameId(0));
        frame.header.set_state(FrameState::Loaded);

        assert_eq!(frame.header.pin_count(), 0);

        {
            let _pinned = PinnedPage::new(&frame);
            assert_eq!(frame.header.pin_count(), 1);

            {
                let _pinned2 = PinnedPage::new(&frame);
                assert_eq!(frame.header.pin_count(), 2);
            }

            assert_eq!(frame.header.pin_count(), 1);
        }

        assert_eq!(frame.header.pin_count(), 0);
    }

    #[test]
    fn test_concurrent_reads() {
        let frame = Arc::new(BufferFrame::new(FrameId(0)));

        // Initialize with data
        {
            let mut guard = frame.write();
            guard[0] = 42;
        }

        let handles: Vec<_> = (0..4).map(|_| {
            let frame = Arc::clone(&frame);
            thread::spawn(move || {
                for _ in 0..1000 {
                    let guard = frame.read();
                    assert_eq!(guard[0], 42);
                }
            })
        }).collect();

        for handle in handles {
            handle.join().unwrap();
        }
    }

    #[test]
    fn test_can_evict() {
        let header = FrameHeader::new();

        assert!(!header.can_evict()); // Not loaded

        header.set_state(FrameState::Loaded);
        assert!(header.can_evict()); // Loaded, not pinned

        header.pin();
        assert!(!header.can_evict()); // Pinned

        header.unpin();
        assert!(header.can_evict()); // Unpinned again
    }
}
```

## Notes

- Atomic operations chosen over locks for metadata to minimize contention
- RwLock allows multiple concurrent readers
- PinnedPage RAII pattern prevents pin leaks
- Access bit cleared by clock-sweep, set on any access
- Frame state machine prevents invalid transitions
