//! Buffer pool frame implementation.
//!
//! A buffer frame is the container that holds a page in memory along with
//! metadata needed for buffer management:
//!
//! - **Page ID**: Identifies which page is in this frame
//! - **Pin Count**: Number of active references (prevents eviction)
//! - **Dirty Flag**: Whether page has been modified
//! - **Access Bit**: Used by clock-sweep eviction algorithm
//! - **Frame State**: Empty, loading, loaded, evicting
//!
//! # Frame Lifecycle
//!
//! ```text
//!               ┌──────────┐
//!               │  Empty   │
//!               └────┬─────┘
//!                    │ load
//!               ┌────▼─────┐
//!               │ Loading  │
//!               └────┬─────┘
//!                    │ complete
//!    pin ┌──────────┐
//!   ┌────│  Loaded  │◄────┐
//!   │    └────┬─────┘     │ pin_count > 0
//!   │         │ evict     │
//!   │    ┌────▼─────┐     │
//!   │    │ Evicting │─────┘ abort
//!   │    └────┬─────┘
//!   │         │ complete
//!   │    ┌────▼─────┐
//!   └────►  Empty   │
//!        └──────────┘
//! ```
//!
//! # Implementation: TICKET-05-003

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use crate::page::{PageId, PAGE_SIZE};

/// State of a buffer frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameState {
    /// Frame is empty/available.
    Empty = 0,
    /// Page is being loaded from disk.
    Loading = 1,
    /// Page is loaded and available.
    Loaded = 2,
    /// Page is being evicted.
    Evicting = 3,
}

impl FrameState {
    /// Convert from u8 value.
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

impl fmt::Display for FrameState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameState::Empty => write!(f, "Empty"),
            FrameState::Loading => write!(f, "Loading"),
            FrameState::Loaded => write!(f, "Loaded"),
            FrameState::Evicting => write!(f, "Evicting"),
        }
    }
}

/// Unique identifier for a frame in the buffer pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameId(pub u32);

impl FrameId {
    /// Invalid frame ID (used as sentinel value).
    pub const INVALID: FrameId = FrameId(u32::MAX);

    /// Create a new frame ID.
    pub const fn new(id: u32) -> Self {
        Self(id)
    }

    /// Get the frame ID as usize (for array indexing).
    pub fn as_usize(self) -> usize {
        self.0 as usize
    }

    /// Check if this is the invalid frame ID.
    pub fn is_invalid(self) -> bool {
        self.0 == u32::MAX
    }
}

impl fmt::Display for FrameId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_invalid() {
            write!(f, "FrameId(INVALID)")
        } else {
            write!(f, "FrameId({})", self.0)
        }
    }
}

/// Metadata for a buffer frame (stored separately from page data).
///
/// All fields use atomic operations for lock-free access to metadata,
/// minimizing contention on hot paths like pin/unpin.
pub struct FrameHeader {
    /// ID of the page currently in this frame (packed as u64).
    page_id: AtomicU64,
    /// Number of pins (active references).
    pin_count: AtomicU32,
    /// Frame state.
    state: AtomicU32,
    /// Whether the page has been modified.
    dirty: AtomicBool,
    /// Access bit for clock-sweep (recently accessed).
    accessed: AtomicBool,
    /// LSN at time of load (for recovery).
    load_lsn: AtomicU64,
}

impl FrameHeader {
    /// Create a new frame header in empty state.
    pub fn new() -> Self {
        Self {
            page_id: AtomicU64::new(PageId::null().as_u64()),
            pin_count: AtomicU32::new(0),
            state: AtomicU32::new(FrameState::Empty as u32),
            dirty: AtomicBool::new(false),
            accessed: AtomicBool::new(false),
            load_lsn: AtomicU64::new(0),
        }
    }

    /// Get the page ID.
    pub fn page_id(&self) -> PageId {
        PageId::from_u64(self.page_id.load(Ordering::Acquire))
    }

    /// Set the page ID.
    pub fn set_page_id(&self, page_id: PageId) {
        self.page_id.store(page_id.as_u64(), Ordering::Release);
    }

    /// Get the pin count.
    pub fn pin_count(&self) -> u32 {
        self.pin_count.load(Ordering::Acquire)
    }

    /// Increment pin count, returns new count.
    ///
    /// Also sets the accessed bit.
    pub fn pin(&self) -> u32 {
        self.accessed.store(true, Ordering::Release);
        self.pin_count.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Decrement pin count, returns new count.
    ///
    /// # Panics
    ///
    /// Debug-panics if pin_count is already 0.
    pub fn unpin(&self) -> u32 {
        let old = self.pin_count.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(old > 0, "Unpinning frame with pin_count = 0");
        old - 1
    }

    /// Check if frame is pinned.
    pub fn is_pinned(&self) -> bool {
        self.pin_count.load(Ordering::Acquire) > 0
    }

    /// Get current state.
    pub fn state(&self) -> FrameState {
        FrameState::from_u8(self.state.load(Ordering::Acquire) as u8)
            .unwrap_or(FrameState::Empty)
    }

    /// Try to transition state using compare-and-swap.
    ///
    /// Returns true if the transition succeeded (expected state matched).
    pub fn try_set_state(&self, expected: FrameState, new: FrameState) -> bool {
        self.state
            .compare_exchange(
                expected as u32,
                new as u32,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    /// Force set state (use with caution).
    ///
    /// This bypasses the state machine validation. Only use when you have
    /// exclusive access or know the current state.
    pub fn set_state(&self, state: FrameState) {
        self.state.store(state as u32, Ordering::Release);
    }

    /// Check if dirty.
    pub fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
    }

    /// Mark as dirty.
    pub fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
    }

    /// Clear dirty flag.
    pub fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Release);
    }

    /// Check if recently accessed.
    pub fn is_accessed(&self) -> bool {
        self.accessed.load(Ordering::Acquire)
    }

    /// Clear access bit (returns old value).
    ///
    /// Used by clock-sweep eviction algorithm.
    pub fn clear_accessed(&self) -> bool {
        self.accessed.swap(false, Ordering::AcqRel)
    }

    /// Set access bit.
    pub fn set_accessed(&self) {
        self.accessed.store(true, Ordering::Release);
    }

    /// Get load LSN.
    pub fn load_lsn(&self) -> u64 {
        self.load_lsn.load(Ordering::Acquire)
    }

    /// Set load LSN.
    pub fn set_load_lsn(&self, lsn: u64) {
        self.load_lsn.store(lsn, Ordering::Release);
    }

    /// Reset frame to empty state.
    ///
    /// Clears all metadata to initial values.
    pub fn reset(&self) {
        self.page_id.store(PageId::null().as_u64(), Ordering::Release);
        self.pin_count.store(0, Ordering::Release);
        self.state.store(FrameState::Empty as u32, Ordering::Release);
        self.dirty.store(false, Ordering::Release);
        self.accessed.store(false, Ordering::Release);
        self.load_lsn.store(0, Ordering::Release);
    }

    /// Check if frame can be evicted.
    ///
    /// A frame can be evicted if:
    /// - It is not pinned (pin_count == 0)
    /// - It is in the Loaded state
    pub fn can_evict(&self) -> bool {
        !self.is_pinned() && self.state() == FrameState::Loaded
    }
}

impl Default for FrameHeader {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for FrameHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameHeader")
            .field("page_id", &self.page_id())
            .field("pin_count", &self.pin_count())
            .field("state", &self.state())
            .field("dirty", &self.is_dirty())
            .field("accessed", &self.is_accessed())
            .field("load_lsn", &self.load_lsn())
            .finish()
    }
}

/// A buffer pool frame containing page data and metadata.
///
/// The frame provides:
/// - Lock-free metadata access via `header`
/// - RwLock-protected page data for concurrent reads
/// - Guard types for safe access with automatic cleanup
pub struct BufferFrame {
    /// Frame identifier.
    pub frame_id: FrameId,
    /// Frame metadata (lock-free).
    pub header: FrameHeader,
    /// Page data (protected by RwLock).
    data: RwLock<Box<[u8; PAGE_SIZE]>>,
}

impl BufferFrame {
    /// Create a new empty frame.
    pub fn new(frame_id: FrameId) -> Self {
        Self {
            frame_id,
            header: FrameHeader::new(),
            data: RwLock::new(Box::new([0u8; PAGE_SIZE])),
        }
    }

    /// Get read access to page data.
    ///
    /// Sets the accessed bit for clock-sweep tracking.
    pub fn read(&self) -> FrameReadGuard<'_> {
        self.header.set_accessed();
        FrameReadGuard {
            guard: self.data.read().expect("RwLock poisoned"),
            header: &self.header,
        }
    }

    /// Get write access to page data.
    ///
    /// Sets the accessed bit and marks the frame dirty.
    pub fn write(&self) -> FrameWriteGuard<'_> {
        self.header.set_accessed();
        self.header.mark_dirty();
        FrameWriteGuard {
            guard: self.data.write().expect("RwLock poisoned"),
            header: &self.header,
        }
    }

    /// Try to get read access (non-blocking).
    ///
    /// Returns None if the lock is currently held for writing.
    pub fn try_read(&self) -> Option<FrameReadGuard<'_>> {
        self.data.try_read().ok().map(|guard| {
            self.header.set_accessed();
            FrameReadGuard {
                guard,
                header: &self.header,
            }
        })
    }

    /// Try to get write access (non-blocking).
    ///
    /// Returns None if the lock is currently held.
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

    /// Load page data into frame (used during page fetch).
    ///
    /// This sets the page ID, LSN, clears dirty flag, and sets accessed.
    pub fn load(&self, page_id: PageId, data: &[u8; PAGE_SIZE], lsn: u64) {
        let mut guard = self.data.write().expect("RwLock poisoned");
        guard.copy_from_slice(data);
        self.header.set_page_id(page_id);
        self.header.set_load_lsn(lsn);
        self.header.clear_dirty();
        self.header.set_accessed();
    }

    /// Extract page data for writing to disk.
    ///
    /// Returns a copy of the page data.
    pub fn extract(&self) -> Box<[u8; PAGE_SIZE]> {
        let guard = self.data.read().expect("RwLock poisoned");
        guard.clone()
    }

    /// Get frame statistics.
    pub fn stats(&self) -> FrameStats {
        FrameStats {
            frame_id: self.frame_id,
            page_id: self.header.page_id(),
            state: self.header.state(),
            pin_count: self.header.pin_count(),
            is_dirty: self.header.is_dirty(),
            is_accessed: self.header.is_accessed(),
            load_lsn: self.header.load_lsn(),
        }
    }
}

impl fmt::Debug for BufferFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BufferFrame")
            .field("frame_id", &self.frame_id)
            .field("header", &self.header)
            .finish_non_exhaustive()
    }
}

/// Read guard for page data.
///
/// Provides immutable access to page data and auto-releases on drop.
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
    /// Get the page ID of this frame.
    pub fn page_id(&self) -> PageId {
        self.header.page_id()
    }

    /// Check if the frame is dirty.
    pub fn is_dirty(&self) -> bool {
        self.header.is_dirty()
    }

    /// Get the LSN at which this page was loaded.
    pub fn load_lsn(&self) -> u64 {
        self.header.load_lsn()
    }
}

/// Write guard for page data.
///
/// Provides mutable access to page data and auto-releases on drop.
/// The frame is automatically marked dirty when this guard is created.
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
    /// Get the page ID of this frame.
    pub fn page_id(&self) -> PageId {
        self.header.page_id()
    }

    /// Get the LSN at which this page was loaded.
    pub fn load_lsn(&self) -> u64 {
        self.header.load_lsn()
    }
}

/// Statistics for a single frame.
#[derive(Debug, Clone)]
pub struct FrameStats {
    /// Frame identifier.
    pub frame_id: FrameId,
    /// Page ID currently in this frame.
    pub page_id: PageId,
    /// Current frame state.
    pub state: FrameState,
    /// Number of active pins.
    pub pin_count: u32,
    /// Whether the page has been modified.
    pub is_dirty: bool,
    /// Whether the page was recently accessed.
    pub is_accessed: bool,
    /// LSN at time of load.
    pub load_lsn: u64,
}

impl FrameStats {
    /// Check if this frame is available for eviction.
    pub fn can_evict(&self) -> bool {
        self.pin_count == 0 && self.state == FrameState::Loaded
    }
}

/// A pinned page handle that automatically unpins on drop.
///
/// This provides RAII-style pin management to prevent pin leaks.
/// When the PinnedPage is dropped, the frame is automatically unpinned.
pub struct PinnedPage<'a> {
    frame: &'a BufferFrame,
}

impl<'a> PinnedPage<'a> {
    /// Create a new pinned page handle.
    ///
    /// This increments the frame's pin count.
    pub fn new(frame: &'a BufferFrame) -> Self {
        frame.header.pin();
        Self { frame }
    }

    /// Get the page ID.
    pub fn page_id(&self) -> PageId {
        self.frame.header.page_id()
    }

    /// Get the frame ID.
    pub fn frame_id(&self) -> FrameId {
        self.frame.frame_id
    }

    /// Get read access to the page data.
    pub fn read(&self) -> FrameReadGuard<'_> {
        self.frame.read()
    }

    /// Get write access to the page data.
    pub fn write(&self) -> FrameWriteGuard<'_> {
        self.frame.write()
    }

    /// Check if the page is dirty.
    pub fn is_dirty(&self) -> bool {
        self.frame.header.is_dirty()
    }

    /// Mark the page as dirty.
    pub fn mark_dirty(&self) {
        self.frame.header.mark_dirty();
    }

    /// Get the current pin count.
    pub fn pin_count(&self) -> u32 {
        self.frame.header.pin_count()
    }
}

impl<'a> Drop for PinnedPage<'a> {
    fn drop(&mut self) {
        self.frame.header.unpin();
    }
}

impl<'a> fmt::Debug for PinnedPage<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinnedPage")
            .field("frame_id", &self.frame.frame_id)
            .field("page_id", &self.page_id())
            .field("pin_count", &self.pin_count())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    // =========================================================================
    // FrameState tests
    // =========================================================================

    #[test]
    fn test_frame_state_from_u8() {
        assert_eq!(FrameState::from_u8(0), Some(FrameState::Empty));
        assert_eq!(FrameState::from_u8(1), Some(FrameState::Loading));
        assert_eq!(FrameState::from_u8(2), Some(FrameState::Loaded));
        assert_eq!(FrameState::from_u8(3), Some(FrameState::Evicting));
        assert_eq!(FrameState::from_u8(255), None);
    }

    #[test]
    fn test_frame_state_display() {
        assert_eq!(format!("{}", FrameState::Empty), "Empty");
        assert_eq!(format!("{}", FrameState::Loading), "Loading");
        assert_eq!(format!("{}", FrameState::Loaded), "Loaded");
        assert_eq!(format!("{}", FrameState::Evicting), "Evicting");
    }

    // =========================================================================
    // FrameId tests
    // =========================================================================

    #[test]
    fn test_frame_id_new() {
        let id = FrameId::new(42);
        assert_eq!(id.0, 42);
        assert_eq!(id.as_usize(), 42);
        assert!(!id.is_invalid());
    }

    #[test]
    fn test_frame_id_invalid() {
        let id = FrameId::INVALID;
        assert!(id.is_invalid());
        assert_eq!(id.0, u32::MAX);
    }

    #[test]
    fn test_frame_id_display() {
        assert_eq!(format!("{}", FrameId::new(42)), "FrameId(42)");
        assert_eq!(format!("{}", FrameId::INVALID), "FrameId(INVALID)");
    }

    // =========================================================================
    // FrameHeader tests
    // =========================================================================

    #[test]
    fn test_frame_header_defaults() {
        let header = FrameHeader::new();

        assert!(header.page_id().is_null());
        assert_eq!(header.pin_count(), 0);
        assert_eq!(header.state(), FrameState::Empty);
        assert!(!header.is_dirty());
        assert!(!header.is_accessed());
        assert_eq!(header.load_lsn(), 0);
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
    fn test_pin_sets_accessed() {
        let header = FrameHeader::new();
        assert!(!header.is_accessed());

        header.pin();
        assert!(header.is_accessed());
    }

    #[test]
    fn test_state_transitions() {
        let header = FrameHeader::new();

        // Empty -> Loading (should succeed)
        assert!(header.try_set_state(FrameState::Empty, FrameState::Loading));
        assert_eq!(header.state(), FrameState::Loading);

        // Empty -> Loaded (should fail, we're in Loading)
        assert!(!header.try_set_state(FrameState::Empty, FrameState::Loaded));
        assert_eq!(header.state(), FrameState::Loading);

        // Loading -> Loaded (should succeed)
        assert!(header.try_set_state(FrameState::Loading, FrameState::Loaded));
        assert_eq!(header.state(), FrameState::Loaded);
    }

    #[test]
    fn test_force_set_state() {
        let header = FrameHeader::new();

        header.set_state(FrameState::Loaded);
        assert_eq!(header.state(), FrameState::Loaded);

        header.set_state(FrameState::Empty);
        assert_eq!(header.state(), FrameState::Empty);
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

        // clear_accessed returns old value
        assert!(header.clear_accessed());
        assert!(!header.is_accessed());
        assert!(!header.clear_accessed());
    }

    #[test]
    fn test_page_id_operations() {
        let header = FrameHeader::new();

        let page_id = PageId::new(1, 42);
        header.set_page_id(page_id);
        assert_eq!(header.page_id(), page_id);
    }

    #[test]
    fn test_load_lsn() {
        let header = FrameHeader::new();

        header.set_load_lsn(12345);
        assert_eq!(header.load_lsn(), 12345);
    }

    #[test]
    fn test_reset() {
        let header = FrameHeader::new();

        // Set various fields
        header.set_page_id(PageId::new(1, 100));
        header.pin();
        header.set_state(FrameState::Loaded);
        header.mark_dirty();
        header.set_accessed();
        header.set_load_lsn(999);

        // Reset
        header.reset();

        // Verify all fields are reset
        assert!(header.page_id().is_null());
        assert_eq!(header.pin_count(), 0);
        assert_eq!(header.state(), FrameState::Empty);
        assert!(!header.is_dirty());
        assert!(!header.is_accessed());
        assert_eq!(header.load_lsn(), 0);
    }

    #[test]
    fn test_can_evict() {
        let header = FrameHeader::new();

        // Empty state: cannot evict
        assert!(!header.can_evict());

        // Loaded state, not pinned: can evict
        header.set_state(FrameState::Loaded);
        assert!(header.can_evict());

        // Loaded state, pinned: cannot evict
        header.pin();
        assert!(!header.can_evict());

        // Loaded state, unpinned again: can evict
        header.unpin();
        assert!(header.can_evict());

        // Evicting state: cannot evict
        header.set_state(FrameState::Evicting);
        assert!(!header.can_evict());
    }

    #[test]
    fn test_frame_header_debug() {
        let header = FrameHeader::new();
        let debug = format!("{:?}", header);
        assert!(debug.contains("FrameHeader"));
        assert!(debug.contains("page_id"));
        assert!(debug.contains("state"));
    }

    // =========================================================================
    // BufferFrame tests
    // =========================================================================

    #[test]
    fn test_buffer_frame_new() {
        let frame = BufferFrame::new(FrameId::new(42));

        assert_eq!(frame.frame_id, FrameId::new(42));
        assert!(frame.header.page_id().is_null());
        assert_eq!(frame.header.state(), FrameState::Empty);
    }

    #[test]
    fn test_frame_read_write() {
        let frame = BufferFrame::new(FrameId::new(0));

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
        assert!(frame.header.is_accessed());
    }

    #[test]
    fn test_frame_try_read_write() {
        let frame = BufferFrame::new(FrameId::new(0));

        // try_read should succeed when no writer
        {
            let guard = frame.try_read();
            assert!(guard.is_some());
        }

        // try_write should succeed when no locks held
        {
            let guard = frame.try_write();
            assert!(guard.is_some());
        }
    }

    #[test]
    fn test_frame_load() {
        let frame = BufferFrame::new(FrameId::new(0));
        let mut data = [0u8; PAGE_SIZE];
        data[0..8].copy_from_slice(&42u64.to_le_bytes());

        frame.load(PageId::new(1, 42), &data, 100);

        assert_eq!(frame.header.page_id(), PageId::new(1, 42));
        assert_eq!(frame.header.load_lsn(), 100);
        assert!(!frame.header.is_dirty()); // load clears dirty
        assert!(frame.header.is_accessed());

        let guard = frame.read();
        assert_eq!(&guard[0..8], &42u64.to_le_bytes());
    }

    #[test]
    fn test_frame_extract() {
        let frame = BufferFrame::new(FrameId::new(0));

        // Write data
        {
            let mut guard = frame.write();
            guard[0..4].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        }

        // Extract
        let extracted = frame.extract();
        assert_eq!(&extracted[0..4], &[0xDE, 0xAD, 0xBE, 0xEF]);
    }

    #[test]
    fn test_frame_stats() {
        let frame = BufferFrame::new(FrameId::new(5));
        frame.header.set_page_id(PageId::new(1, 100));
        frame.header.set_state(FrameState::Loaded);
        frame.header.pin();
        frame.header.mark_dirty();
        frame.header.set_load_lsn(999);

        let stats = frame.stats();

        assert_eq!(stats.frame_id, FrameId::new(5));
        assert_eq!(stats.page_id, PageId::new(1, 100));
        assert_eq!(stats.state, FrameState::Loaded);
        assert_eq!(stats.pin_count, 1);
        assert!(stats.is_dirty);
        assert!(stats.is_accessed);
        assert_eq!(stats.load_lsn, 999);
    }

    #[test]
    fn test_frame_debug() {
        let frame = BufferFrame::new(FrameId::new(0));
        let debug = format!("{:?}", frame);
        assert!(debug.contains("BufferFrame"));
        assert!(debug.contains("frame_id"));
    }

    // =========================================================================
    // Guard tests
    // =========================================================================

    #[test]
    fn test_read_guard_methods() {
        let frame = BufferFrame::new(FrameId::new(0));
        frame.header.set_page_id(PageId::new(1, 42));
        frame.header.mark_dirty();
        frame.header.set_load_lsn(123);

        let guard = frame.read();

        assert_eq!(guard.page_id(), PageId::new(1, 42));
        assert!(guard.is_dirty());
        assert_eq!(guard.load_lsn(), 123);
    }

    #[test]
    fn test_write_guard_methods() {
        let frame = BufferFrame::new(FrameId::new(0));
        frame.header.set_page_id(PageId::new(1, 42));
        frame.header.set_load_lsn(456);

        let guard = frame.write();

        assert_eq!(guard.page_id(), PageId::new(1, 42));
        assert_eq!(guard.load_lsn(), 456);
    }

    // =========================================================================
    // PinnedPage tests
    // =========================================================================

    #[test]
    fn test_pinned_page_new() {
        let frame = BufferFrame::new(FrameId::new(0));
        frame.header.set_state(FrameState::Loaded);
        frame.header.set_page_id(PageId::new(1, 42));

        assert_eq!(frame.header.pin_count(), 0);

        let pinned = PinnedPage::new(&frame);

        assert_eq!(frame.header.pin_count(), 1);
        assert_eq!(pinned.page_id(), PageId::new(1, 42));
        assert_eq!(pinned.frame_id(), FrameId::new(0));
    }

    #[test]
    fn test_pinned_page_raii() {
        let frame = BufferFrame::new(FrameId::new(0));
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
    fn test_pinned_page_read_write() {
        let frame = BufferFrame::new(FrameId::new(0));
        frame.header.set_state(FrameState::Loaded);

        let pinned = PinnedPage::new(&frame);

        // Write through pinned page
        {
            let mut guard = pinned.write();
            guard[0] = 42;
        }

        // Read through pinned page
        {
            let guard = pinned.read();
            assert_eq!(guard[0], 42);
        }

        assert!(pinned.is_dirty());
    }

    #[test]
    fn test_pinned_page_mark_dirty() {
        let frame = BufferFrame::new(FrameId::new(0));
        let pinned = PinnedPage::new(&frame);

        assert!(!pinned.is_dirty());
        pinned.mark_dirty();
        assert!(pinned.is_dirty());
    }

    #[test]
    fn test_pinned_page_debug() {
        let frame = BufferFrame::new(FrameId::new(5));
        frame.header.set_page_id(PageId::new(1, 42));

        let pinned = PinnedPage::new(&frame);
        let debug = format!("{:?}", pinned);

        assert!(debug.contains("PinnedPage"));
        assert!(debug.contains("frame_id"));
    }

    // =========================================================================
    // FrameStats tests
    // =========================================================================

    #[test]
    fn test_frame_stats_can_evict() {
        let stats = FrameStats {
            frame_id: FrameId::new(0),
            page_id: PageId::new(0, 0),
            state: FrameState::Loaded,
            pin_count: 0,
            is_dirty: false,
            is_accessed: false,
            load_lsn: 0,
        };

        assert!(stats.can_evict());

        let stats_pinned = FrameStats {
            pin_count: 1,
            ..stats.clone()
        };
        assert!(!stats_pinned.can_evict());

        let stats_empty = FrameStats {
            state: FrameState::Empty,
            ..stats.clone()
        };
        assert!(!stats_empty.can_evict());
    }

    // =========================================================================
    // Concurrency tests
    // =========================================================================

    #[test]
    fn test_concurrent_reads() {
        let frame = Arc::new(BufferFrame::new(FrameId::new(0)));

        // Initialize with data
        {
            let mut guard = frame.write();
            guard[0] = 42;
        }

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let frame = Arc::clone(&frame);
                thread::spawn(move || {
                    for _ in 0..1000 {
                        let guard = frame.read();
                        assert_eq!(guard[0], 42);
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().unwrap();
        }
    }

    #[test]
    fn test_concurrent_pin_unpin() {
        let frame = Arc::new(BufferFrame::new(FrameId::new(0)));

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let frame = Arc::clone(&frame);
                thread::spawn(move || {
                    for _ in 0..1000 {
                        frame.header.pin();
                        frame.header.unpin();
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().unwrap();
        }

        assert_eq!(frame.header.pin_count(), 0);
    }

    #[test]
    fn test_concurrent_pinned_pages() {
        let frame = Arc::new(BufferFrame::new(FrameId::new(0)));
        frame.header.set_state(FrameState::Loaded);

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let frame = Arc::clone(&frame);
                thread::spawn(move || {
                    for _ in 0..100 {
                        let _pinned = PinnedPage::new(&frame);
                        // Pin is held for the scope
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().unwrap();
        }

        assert_eq!(frame.header.pin_count(), 0);
    }
}
