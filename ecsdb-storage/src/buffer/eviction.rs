//! Eviction policy for buffer pool frame replacement.
//!
//! This module defines the [`EvictionPolicy`] trait for pluggable eviction
//! algorithms and provides a simple FIFO implementation for testing.
//! The production clock-sweep implementation is in TICKET-05-005.
//!
//! # Implementation: TICKET-05-004 (trait), TICKET-05-005 (clock-sweep)

use std::collections::VecDeque;
use std::fmt;

use parking_lot::Mutex;

use super::FrameId;

/// Trait for buffer pool eviction policies.
///
/// Eviction policies determine which frame to evict when the buffer pool
/// is full and a new page needs to be loaded. The policy tracks frame
/// access patterns and selects victims for eviction.
pub trait EvictionPolicy: Send + Sync {
    /// Register a frame as being in the pool.
    ///
    /// Called when a frame is loaded with a new page.
    fn insert(&self, frame_id: FrameId);

    /// Record an access to a frame.
    ///
    /// Called when a page in the frame is accessed (read or write).
    fn access(&self, frame_id: FrameId);

    /// Remove a frame from tracking.
    ///
    /// Called when a frame is evicted or the page is deleted.
    fn remove(&self, frame_id: FrameId);

    /// Select a victim frame for eviction.
    ///
    /// Returns the frame ID to evict, or None if no frames are available.
    /// The caller is responsible for checking if the frame is pinned.
    fn evict(&self) -> Option<FrameId>;

    /// Get the number of frames being tracked.
    fn len(&self) -> usize;

    /// Check if tracking is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Simple FIFO eviction policy for testing.
///
/// This is a placeholder implementation that uses FIFO ordering.
/// It should be replaced with [`ClockSweep`] for production use.
pub struct FifoEviction {
    /// Queue of frame IDs in insertion order.
    queue: Mutex<VecDeque<FrameId>>,
}

impl FifoEviction {
    /// Create a new FIFO eviction policy.
    pub fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::new()),
        }
    }

    /// Create with pre-allocated capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            queue: Mutex::new(VecDeque::with_capacity(capacity)),
        }
    }
}

impl Default for FifoEviction {
    fn default() -> Self {
        Self::new()
    }
}

impl EvictionPolicy for FifoEviction {
    fn insert(&self, frame_id: FrameId) {
        let mut queue = self.queue.lock();
        // Only insert if not already present
        if !queue.contains(&frame_id) {
            queue.push_back(frame_id);
        }
    }

    fn access(&self, _frame_id: FrameId) {
        // FIFO ignores access - order stays the same
    }

    fn remove(&self, frame_id: FrameId) {
        let mut queue = self.queue.lock();
        if let Some(pos) = queue.iter().position(|&id| id == frame_id) {
            queue.remove(pos);
        }
    }

    fn evict(&self) -> Option<FrameId> {
        let mut queue = self.queue.lock();
        queue.pop_front()
    }

    fn len(&self) -> usize {
        self.queue.lock().len()
    }
}

impl fmt::Debug for FifoEviction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = self.len();
        f.debug_struct("FifoEviction")
            .field("len", &len)
            .finish()
    }
}

/// No-op eviction policy that never evicts.
///
/// Useful for testing scenarios where eviction should not occur.
pub struct NoOpEviction;

impl NoOpEviction {
    /// Create a new no-op eviction policy.
    pub fn new() -> Self {
        Self
    }
}

impl Default for NoOpEviction {
    fn default() -> Self {
        Self::new()
    }
}

impl EvictionPolicy for NoOpEviction {
    fn insert(&self, _frame_id: FrameId) {}
    fn access(&self, _frame_id: FrameId) {}
    fn remove(&self, _frame_id: FrameId) {}
    fn evict(&self) -> Option<FrameId> {
        None
    }
    fn len(&self) -> usize {
        0
    }
}

impl fmt::Debug for NoOpEviction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoOpEviction").finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fifo_eviction_basic() {
        let eviction = FifoEviction::new();

        eviction.insert(FrameId::new(0));
        eviction.insert(FrameId::new(1));
        eviction.insert(FrameId::new(2));

        assert_eq!(eviction.len(), 3);

        // FIFO order
        assert_eq!(eviction.evict(), Some(FrameId::new(0)));
        assert_eq!(eviction.evict(), Some(FrameId::new(1)));
        assert_eq!(eviction.evict(), Some(FrameId::new(2)));
        assert_eq!(eviction.evict(), None);
    }

    #[test]
    fn test_fifo_eviction_remove() {
        let eviction = FifoEviction::new();

        eviction.insert(FrameId::new(0));
        eviction.insert(FrameId::new(1));
        eviction.insert(FrameId::new(2));

        eviction.remove(FrameId::new(1));

        assert_eq!(eviction.len(), 2);
        assert_eq!(eviction.evict(), Some(FrameId::new(0)));
        assert_eq!(eviction.evict(), Some(FrameId::new(2)));
    }

    #[test]
    fn test_fifo_eviction_no_duplicates() {
        let eviction = FifoEviction::new();

        eviction.insert(FrameId::new(0));
        eviction.insert(FrameId::new(0)); // Duplicate
        eviction.insert(FrameId::new(1));

        assert_eq!(eviction.len(), 2);
    }

    #[test]
    fn test_fifo_access_ignored() {
        let eviction = FifoEviction::new();

        eviction.insert(FrameId::new(0));
        eviction.insert(FrameId::new(1));

        // Access shouldn't change order
        eviction.access(FrameId::new(0));
        eviction.access(FrameId::new(0));

        assert_eq!(eviction.evict(), Some(FrameId::new(0)));
    }

    #[test]
    fn test_noop_eviction() {
        let eviction = NoOpEviction::new();

        eviction.insert(FrameId::new(0));
        eviction.access(FrameId::new(0));
        eviction.remove(FrameId::new(0));

        assert_eq!(eviction.evict(), None);
        assert_eq!(eviction.len(), 0);
    }

    #[test]
    fn test_fifo_debug() {
        let eviction = FifoEviction::new();
        eviction.insert(FrameId::new(0));

        let debug = format!("{:?}", eviction);
        assert!(debug.contains("FifoEviction"));
    }
}
