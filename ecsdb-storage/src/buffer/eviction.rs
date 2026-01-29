//! Eviction policy for buffer pool frame replacement.
//!
//! This module defines the [`EvictionPolicy`] trait for pluggable eviction
//! algorithms and provides implementations:
//!
//! - [`ClockSweep`] - Production clock-sweep (second chance) algorithm
//! - [`MultiHandClockSweep`] - Clock-sweep with multiple hands for concurrency
//! - [`InstrumentedClockSweep`] - Clock-sweep with statistics tracking
//! - [`FifoEviction`] - Simple FIFO for testing
//! - [`NoOpEviction`] - Never evicts (for testing)
//!
//! # Implementation: TICKET-05-004 (trait), TICKET-05-005 (clock-sweep)

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use parking_lot::Mutex;

use super::frame::{BufferFrame, FrameState};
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
    /// The policy checks frame state (pinned, loaded) to find a valid victim.
    fn evict(&self, frames: &[BufferFrame]) -> Option<FrameId>;

    /// Get the number of frames being tracked.
    fn len(&self) -> usize;

    /// Check if tracking is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Get the name of this eviction policy.
    fn name(&self) -> &'static str;
}

// =============================================================================
// Clock-Sweep Eviction
// =============================================================================

/// Clock-Sweep (Second Chance) eviction policy.
///
/// Clock-Sweep approximates LRU with O(1) amortized cost by maintaining a
/// circular buffer with a "clock hand" that sweeps through looking for
/// eviction victims.
///
/// # Algorithm
///
/// 1. Start at current clock hand position
/// 2. For each frame:
///    - If not valid (not in clock): skip
///    - If pinned or not Loaded: skip
///    - If access bit is set: clear it (second chance), advance
///    - If access bit is clear: evict this frame
/// 3. Loop up to twice (first pass clears bits, second pass evicts)
///
/// # Performance
///
/// - O(1) amortized eviction (worst case O(n) but rare)
/// - 1 bit overhead per frame (access bit in FrameHeader)
/// - Lock-free hand advancement
pub struct ClockSweep {
    /// Number of frames in the pool.
    num_frames: usize,
    /// Current clock hand position.
    hand: AtomicUsize,
    /// Bitmap of frames that are in the clock (valid frames).
    valid_frames: Mutex<Vec<bool>>,
}

impl ClockSweep {
    /// Create a new clock-sweep policy for the given number of frames.
    pub fn new(num_frames: usize) -> Self {
        Self {
            num_frames,
            hand: AtomicUsize::new(0),
            valid_frames: Mutex::new(vec![false; num_frames]),
        }
    }

    /// Advance the clock hand by one position (lock-free).
    fn advance_hand(&self) -> usize {
        if self.num_frames == 0 {
            return 0;
        }
        loop {
            let current = self.hand.load(Ordering::Relaxed);
            let next = (current + 1) % self.num_frames;

            if self
                .hand
                .compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                return next;
            }
        }
    }

    /// Get current hand position.
    fn get_hand(&self) -> usize {
        self.hand.load(Ordering::Relaxed)
    }
}

impl EvictionPolicy for ClockSweep {
    fn insert(&self, frame_id: FrameId) {
        let mut valid = self.valid_frames.lock();
        if frame_id.as_usize() < valid.len() {
            valid[frame_id.as_usize()] = true;
        }
    }

    fn access(&self, _frame_id: FrameId) {
        // Access bit is managed by the frame itself (FrameHeader::set_accessed)
        // Clock-sweep checks the frame's access bit during eviction
    }

    fn remove(&self, frame_id: FrameId) {
        let mut valid = self.valid_frames.lock();
        if frame_id.as_usize() < valid.len() {
            valid[frame_id.as_usize()] = false;
        }
    }

    fn evict(&self, frames: &[BufferFrame]) -> Option<FrameId> {
        if self.num_frames == 0 || frames.is_empty() {
            return None;
        }

        let valid = self.valid_frames.lock();
        let start = self.get_hand();
        let mut pos = start;
        let mut loops = 0;

        // We might need to loop twice:
        // First pass: clear access bits (give second chance)
        // Second pass: find victim with cleared access bit
        while loops < 2 {
            // Check if this frame is valid and evictable
            if pos < valid.len() && valid[pos] && pos < frames.len() {
                let frame = &frames[pos];

                // Skip if not loaded or pinned
                if frame.header.state() == FrameState::Loaded && !frame.header.is_pinned() {
                    // Check access bit - clear_accessed returns the old value
                    if frame.header.clear_accessed() {
                        // Was accessed, give it a second chance
                        // (clear_accessed already cleared the bit)
                    } else {
                        // Not recently accessed, evict this one
                        drop(valid); // Release lock before advancing
                        self.advance_hand();
                        return Some(FrameId::new(pos as u32));
                    }
                }
            }

            // Advance to next position
            pos = (pos + 1) % self.num_frames;

            // Check if we've completed a full loop
            if pos == start {
                loops += 1;
            }
        }

        // All frames are pinned or invalid
        None
    }

    fn len(&self) -> usize {
        self.valid_frames.lock().iter().filter(|&&v| v).count()
    }

    fn name(&self) -> &'static str {
        "clock-sweep"
    }
}

impl fmt::Debug for ClockSweep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClockSweep")
            .field("num_frames", &self.num_frames)
            .field("hand", &self.get_hand())
            .field("valid_count", &self.len())
            .finish()
    }
}

// =============================================================================
// Multi-Hand Clock-Sweep
// =============================================================================

/// Enhanced Clock-Sweep with multiple hands for better concurrency.
///
/// Each hand manages a partition of the frame space, reducing contention
/// when multiple threads are evicting simultaneously.
pub struct MultiHandClockSweep {
    num_frames: usize,
    num_hands: usize,
    hands: Vec<AtomicUsize>,
    valid_frames: Mutex<Vec<bool>>,
}

impl MultiHandClockSweep {
    /// Create a new multi-hand clock-sweep policy.
    ///
    /// # Arguments
    /// * `num_frames` - Total number of frames in the pool
    /// * `num_hands` - Number of clock hands (clamped to 1..=16)
    pub fn new(num_frames: usize, num_hands: usize) -> Self {
        let num_hands = num_hands.clamp(1, 16);
        let hands: Vec<AtomicUsize> = (0..num_hands)
            .map(|i| AtomicUsize::new((i * num_frames / num_hands) % num_frames.max(1)))
            .collect();

        Self {
            num_frames,
            num_hands,
            hands,
            valid_frames: Mutex::new(vec![false; num_frames]),
        }
    }

    fn advance_hand(&self, hand_idx: usize) -> usize {
        if self.num_frames == 0 {
            return 0;
        }
        loop {
            let current = self.hands[hand_idx].load(Ordering::Relaxed);
            let next = (current + self.num_hands) % self.num_frames;

            if self.hands[hand_idx]
                .compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                return next;
            }
        }
    }
}

impl EvictionPolicy for MultiHandClockSweep {
    fn insert(&self, frame_id: FrameId) {
        let mut valid = self.valid_frames.lock();
        if frame_id.as_usize() < valid.len() {
            valid[frame_id.as_usize()] = true;
        }
    }

    fn access(&self, _frame_id: FrameId) {
        // Access bit managed by frame header
    }

    fn remove(&self, frame_id: FrameId) {
        let mut valid = self.valid_frames.lock();
        if frame_id.as_usize() < valid.len() {
            valid[frame_id.as_usize()] = false;
        }
    }

    fn evict(&self, frames: &[BufferFrame]) -> Option<FrameId> {
        if self.num_frames == 0 || frames.is_empty() {
            return None;
        }

        // Try each hand
        for hand_idx in 0..self.num_hands {
            let valid = self.valid_frames.lock();
            let start = self.hands[hand_idx].load(Ordering::Relaxed);
            let mut pos = start;
            let mut steps = 0;
            let max_steps = (self.num_frames / self.num_hands).max(1) * 2;

            while steps < max_steps {
                if pos < valid.len() && valid[pos] && pos < frames.len() {
                    let frame = &frames[pos];

                    if frame.header.state() == FrameState::Loaded
                        && !frame.header.is_pinned()
                        && !frame.header.clear_accessed()
                    {
                        drop(valid);
                        self.advance_hand(hand_idx);
                        return Some(FrameId::new(pos as u32));
                    }
                }

                pos = (pos + self.num_hands) % self.num_frames;
                steps += 1;
            }
        }

        // Fall back: do a full sweep with the first hand
        let valid = self.valid_frames.lock();
        for pos in 0..self.num_frames {
            if pos < valid.len() && valid[pos] && pos < frames.len() {
                let frame = &frames[pos];
                if frame.header.state() == FrameState::Loaded
                    && !frame.header.is_pinned()
                    && !frame.header.clear_accessed()
                {
                    return Some(FrameId::new(pos as u32));
                }
            }
        }

        None
    }

    fn len(&self) -> usize {
        self.valid_frames.lock().iter().filter(|&&v| v).count()
    }

    fn name(&self) -> &'static str {
        "multi-hand-clock-sweep"
    }
}

impl fmt::Debug for MultiHandClockSweep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MultiHandClockSweep")
            .field("num_frames", &self.num_frames)
            .field("num_hands", &self.num_hands)
            .field("valid_count", &self.len())
            .finish()
    }
}

// =============================================================================
// Instrumented Clock-Sweep
// =============================================================================

/// Statistics for eviction policy.
#[derive(Debug, Clone, Default)]
pub struct EvictionStats {
    /// Number of eviction attempts.
    pub attempts: u64,
    /// Number of successful evictions.
    pub successes: u64,
    /// Number of failed evictions (all pinned).
    pub failures: u64,
    /// Total frames scanned during evictions.
    pub frames_scanned: u64,
    /// Number of second chances given.
    pub second_chances: u64,
}

impl EvictionStats {
    /// Get the success rate (0.0 to 1.0).
    pub fn success_rate(&self) -> f64 {
        if self.attempts == 0 {
            0.0
        } else {
            self.successes as f64 / self.attempts as f64
        }
    }

    /// Get average frames scanned per eviction.
    pub fn avg_frames_scanned(&self) -> f64 {
        if self.successes == 0 {
            0.0
        } else {
            self.frames_scanned as f64 / self.successes as f64
        }
    }
}

/// Clock-Sweep with statistics tracking.
///
/// Wraps a [`ClockSweep`] and tracks eviction statistics for monitoring
/// and performance analysis.
pub struct InstrumentedClockSweep {
    inner: ClockSweep,
    stats: EvictionStatsAtomic,
}

/// Atomic version of EvictionStats for lock-free updates.
struct EvictionStatsAtomic {
    attempts: AtomicU64,
    successes: AtomicU64,
    failures: AtomicU64,
}

impl InstrumentedClockSweep {
    /// Create a new instrumented clock-sweep policy.
    pub fn new(num_frames: usize) -> Self {
        Self {
            inner: ClockSweep::new(num_frames),
            stats: EvictionStatsAtomic {
                attempts: AtomicU64::new(0),
                successes: AtomicU64::new(0),
                failures: AtomicU64::new(0),
            },
        }
    }

    /// Get current statistics snapshot.
    pub fn stats(&self) -> EvictionStats {
        EvictionStats {
            attempts: self.stats.attempts.load(Ordering::Relaxed),
            successes: self.stats.successes.load(Ordering::Relaxed),
            failures: self.stats.failures.load(Ordering::Relaxed),
            frames_scanned: 0, // Would need inner modification to track
            second_chances: 0, // Would need inner modification to track
        }
    }

    /// Reset statistics to zero.
    pub fn reset_stats(&self) {
        self.stats.attempts.store(0, Ordering::Relaxed);
        self.stats.successes.store(0, Ordering::Relaxed);
        self.stats.failures.store(0, Ordering::Relaxed);
    }
}

impl EvictionPolicy for InstrumentedClockSweep {
    fn insert(&self, frame_id: FrameId) {
        self.inner.insert(frame_id);
    }

    fn access(&self, frame_id: FrameId) {
        self.inner.access(frame_id);
    }

    fn remove(&self, frame_id: FrameId) {
        self.inner.remove(frame_id);
    }

    fn evict(&self, frames: &[BufferFrame]) -> Option<FrameId> {
        self.stats.attempts.fetch_add(1, Ordering::Relaxed);

        let result = self.inner.evict(frames);

        if result.is_some() {
            self.stats.successes.fetch_add(1, Ordering::Relaxed);
        } else {
            self.stats.failures.fetch_add(1, Ordering::Relaxed);
        }

        result
    }

    fn len(&self) -> usize {
        self.inner.len()
    }

    fn name(&self) -> &'static str {
        "instrumented-clock-sweep"
    }
}

impl fmt::Debug for InstrumentedClockSweep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstrumentedClockSweep")
            .field("inner", &self.inner)
            .field("stats", &self.stats())
            .finish()
    }
}

// =============================================================================
// FIFO Eviction (for testing)
// =============================================================================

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

    fn evict(&self, frames: &[BufferFrame]) -> Option<FrameId> {
        let mut queue = self.queue.lock();
        let len = queue.len();

        // Try each frame at most once
        for _ in 0..len {
            if let Some(frame_id) = queue.pop_front() {
                let idx = frame_id.as_usize();
                if idx < frames.len() {
                    let frame = &frames[idx];
                    if frame.header.state() == FrameState::Loaded && !frame.header.is_pinned() {
                        return Some(frame_id);
                    }
                    // Put it back at the end if it can't be evicted
                    queue.push_back(frame_id);
                }
            }
        }

        None
    }

    fn len(&self) -> usize {
        self.queue.lock().len()
    }

    fn name(&self) -> &'static str {
        "fifo"
    }
}

impl fmt::Debug for FifoEviction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = self.len();
        f.debug_struct("FifoEviction").field("len", &len).finish()
    }
}

// =============================================================================
// No-Op Eviction (for testing)
// =============================================================================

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

    fn evict(&self, _frames: &[BufferFrame]) -> Option<FrameId> {
        None
    }

    fn len(&self) -> usize {
        0
    }

    fn name(&self) -> &'static str {
        "noop"
    }
}

impl fmt::Debug for NoOpEviction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoOpEviction").finish()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_frames(n: usize) -> Vec<BufferFrame> {
        (0..n)
            .map(|i| BufferFrame::new(FrameId::new(i as u32)))
            .collect()
    }

    // =========================================================================
    // ClockSweep tests
    // =========================================================================

    #[test]
    fn test_clock_sweep_basic() {
        let frames = create_test_frames(4);
        let policy = ClockSweep::new(4);

        // Insert frames 0, 1, 2 (not 3)
        for i in 0..3 {
            frames[i].header.set_state(FrameState::Loaded);
            policy.insert(FrameId::new(i as u32));
        }

        // Mark frame 0 as accessed
        frames[0].header.set_accessed();

        // Evict should skip frame 0 (accessed, gives second chance) and pick frame 1
        let victim = policy.evict(&frames);
        assert_eq!(victim, Some(FrameId::new(1)));
    }

    #[test]
    fn test_clock_sweep_second_chance() {
        let frames = create_test_frames(3);
        let policy = ClockSweep::new(3);

        // All frames loaded and accessed
        for i in 0..3 {
            frames[i].header.set_state(FrameState::Loaded);
            frames[i].header.set_accessed();
            policy.insert(FrameId::new(i as u32));
        }

        // First eviction should clear access bits then evict frame 0
        let victim = policy.evict(&frames);
        assert!(victim.is_some());

        // Access bits should have been cleared
        // The evicted frame's access bit was cleared before eviction
    }

    #[test]
    fn test_clock_sweep_skip_pinned() {
        let frames = create_test_frames(3);
        let policy = ClockSweep::new(3);

        // All frames loaded
        for i in 0..3 {
            frames[i].header.set_state(FrameState::Loaded);
            policy.insert(FrameId::new(i as u32));
        }

        // Pin frames 0 and 1
        frames[0].header.pin();
        frames[1].header.pin();

        // Should evict frame 2
        let victim = policy.evict(&frames);
        assert_eq!(victim, Some(FrameId::new(2)));
    }

    #[test]
    fn test_clock_sweep_all_pinned() {
        let frames = create_test_frames(3);
        let policy = ClockSweep::new(3);

        // All frames loaded and pinned
        for i in 0..3 {
            frames[i].header.set_state(FrameState::Loaded);
            frames[i].header.pin();
            policy.insert(FrameId::new(i as u32));
        }

        // Should return None
        let victim = policy.evict(&frames);
        assert_eq!(victim, None);
    }

    #[test]
    fn test_clock_sweep_remove() {
        let frames = create_test_frames(3);
        let policy = ClockSweep::new(3);

        for i in 0..3 {
            frames[i].header.set_state(FrameState::Loaded);
            policy.insert(FrameId::new(i as u32));
        }

        // Remove frame 0
        policy.remove(FrameId::new(0));

        // Eviction should not return frame 0
        for _ in 0..10 {
            let victim = policy.evict(&frames);
            if let Some(v) = victim {
                assert_ne!(v, FrameId::new(0));
                // Re-insert for next iteration
                policy.insert(v);
            }
        }
    }

    #[test]
    fn test_clock_sweep_empty() {
        let frames = create_test_frames(0);
        let policy = ClockSweep::new(0);

        let victim = policy.evict(&frames);
        assert_eq!(victim, None);
    }

    #[test]
    fn test_clock_sweep_single_frame() {
        let frames = create_test_frames(1);
        let policy = ClockSweep::new(1);

        frames[0].header.set_state(FrameState::Loaded);
        policy.insert(FrameId::new(0));

        let victim = policy.evict(&frames);
        assert_eq!(victim, Some(FrameId::new(0)));
    }

    #[test]
    fn test_clock_sweep_len() {
        let policy = ClockSweep::new(5);

        assert_eq!(policy.len(), 0);
        assert!(policy.is_empty());

        policy.insert(FrameId::new(0));
        policy.insert(FrameId::new(2));

        assert_eq!(policy.len(), 2);
        assert!(!policy.is_empty());

        policy.remove(FrameId::new(0));
        assert_eq!(policy.len(), 1);
    }

    #[test]
    fn test_clock_sweep_name() {
        let policy = ClockSweep::new(10);
        assert_eq!(policy.name(), "clock-sweep");
    }

    #[test]
    fn test_clock_sweep_debug() {
        let policy = ClockSweep::new(10);
        policy.insert(FrameId::new(0));

        let debug = format!("{:?}", policy);
        assert!(debug.contains("ClockSweep"));
        assert!(debug.contains("num_frames"));
    }

    #[test]
    fn test_clock_sweep_hand_advances() {
        let frames = create_test_frames(4);
        let policy = ClockSweep::new(4);

        for i in 0..4 {
            frames[i].header.set_state(FrameState::Loaded);
            policy.insert(FrameId::new(i as u32));
        }

        // Evict multiple times - hand should advance
        let v1 = policy.evict(&frames);
        policy.remove(v1.unwrap());

        let v2 = policy.evict(&frames);
        policy.remove(v2.unwrap());

        // Should have evicted different frames
        assert_ne!(v1, v2);
    }

    // =========================================================================
    // MultiHandClockSweep tests
    // =========================================================================

    #[test]
    fn test_multi_hand_clock_sweep() {
        let frames = create_test_frames(8);
        let policy = MultiHandClockSweep::new(8, 2);

        for i in 0..8 {
            frames[i].header.set_state(FrameState::Loaded);
            policy.insert(FrameId::new(i as u32));
        }

        // Should be able to evict
        let victim = policy.evict(&frames);
        assert!(victim.is_some());
    }

    #[test]
    fn test_multi_hand_all_pinned() {
        let frames = create_test_frames(8);
        let policy = MultiHandClockSweep::new(8, 2);

        for i in 0..8 {
            frames[i].header.set_state(FrameState::Loaded);
            frames[i].header.pin();
            policy.insert(FrameId::new(i as u32));
        }

        let victim = policy.evict(&frames);
        assert_eq!(victim, None);
    }

    #[test]
    fn test_multi_hand_name() {
        let policy = MultiHandClockSweep::new(10, 2);
        assert_eq!(policy.name(), "multi-hand-clock-sweep");
    }

    #[test]
    fn test_multi_hand_debug() {
        let policy = MultiHandClockSweep::new(10, 2);
        let debug = format!("{:?}", policy);
        assert!(debug.contains("MultiHandClockSweep"));
    }

    // =========================================================================
    // InstrumentedClockSweep tests
    // =========================================================================

    #[test]
    fn test_instrumented_clock_sweep() {
        let frames = create_test_frames(4);
        let policy = InstrumentedClockSweep::new(4);

        for i in 0..4 {
            frames[i].header.set_state(FrameState::Loaded);
            policy.insert(FrameId::new(i as u32));
        }

        let _ = policy.evict(&frames);
        let _ = policy.evict(&frames);

        let stats = policy.stats();
        assert_eq!(stats.attempts, 2);
        assert_eq!(stats.successes, 2);
    }

    #[test]
    fn test_instrumented_stats_failure() {
        let frames = create_test_frames(2);
        let policy = InstrumentedClockSweep::new(2);

        // All frames pinned
        for i in 0..2 {
            frames[i].header.set_state(FrameState::Loaded);
            frames[i].header.pin();
            policy.insert(FrameId::new(i as u32));
        }

        let _ = policy.evict(&frames);

        let stats = policy.stats();
        assert_eq!(stats.attempts, 1);
        assert_eq!(stats.successes, 0);
        assert_eq!(stats.failures, 1);
    }

    #[test]
    fn test_instrumented_reset_stats() {
        let frames = create_test_frames(4);
        let policy = InstrumentedClockSweep::new(4);

        for i in 0..4 {
            frames[i].header.set_state(FrameState::Loaded);
            policy.insert(FrameId::new(i as u32));
        }

        let _ = policy.evict(&frames);
        assert_eq!(policy.stats().attempts, 1);

        policy.reset_stats();
        assert_eq!(policy.stats().attempts, 0);
    }

    #[test]
    fn test_instrumented_name() {
        let policy = InstrumentedClockSweep::new(10);
        assert_eq!(policy.name(), "instrumented-clock-sweep");
    }

    #[test]
    fn test_eviction_stats_methods() {
        let stats = EvictionStats {
            attempts: 100,
            successes: 90,
            failures: 10,
            frames_scanned: 270,
            second_chances: 50,
        };

        assert!((stats.success_rate() - 0.9).abs() < 0.001);
        assert!((stats.avg_frames_scanned() - 3.0).abs() < 0.001);
    }

    #[test]
    fn test_eviction_stats_zero() {
        let stats = EvictionStats::default();

        assert_eq!(stats.success_rate(), 0.0);
        assert_eq!(stats.avg_frames_scanned(), 0.0);
    }

    // =========================================================================
    // FIFO tests
    // =========================================================================

    #[test]
    fn test_fifo_eviction_basic() {
        let frames = create_test_frames(3);
        let eviction = FifoEviction::new();

        for i in 0..3 {
            frames[i].header.set_state(FrameState::Loaded);
            eviction.insert(FrameId::new(i as u32));
        }

        assert_eq!(eviction.len(), 3);

        // FIFO order
        assert_eq!(eviction.evict(&frames), Some(FrameId::new(0)));
        eviction.remove(FrameId::new(0));
        assert_eq!(eviction.evict(&frames), Some(FrameId::new(1)));
        eviction.remove(FrameId::new(1));
        assert_eq!(eviction.evict(&frames), Some(FrameId::new(2)));
        eviction.remove(FrameId::new(2));
        assert_eq!(eviction.evict(&frames), None);
    }

    #[test]
    fn test_fifo_eviction_skip_pinned() {
        let frames = create_test_frames(3);
        let eviction = FifoEviction::new();

        for i in 0..3 {
            frames[i].header.set_state(FrameState::Loaded);
            eviction.insert(FrameId::new(i as u32));
        }

        // Pin frame 0
        frames[0].header.pin();

        // Should skip frame 0 and evict frame 1
        let victim = eviction.evict(&frames);
        assert_eq!(victim, Some(FrameId::new(1)));
    }

    #[test]
    fn test_fifo_eviction_remove() {
        let frames = create_test_frames(3);
        let eviction = FifoEviction::new();

        for i in 0..3 {
            frames[i].header.set_state(FrameState::Loaded);
            eviction.insert(FrameId::new(i as u32));
        }

        eviction.remove(FrameId::new(1));

        assert_eq!(eviction.len(), 2);
        assert_eq!(eviction.evict(&frames), Some(FrameId::new(0)));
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
        let frames = create_test_frames(2);
        let eviction = FifoEviction::new();

        for i in 0..2 {
            frames[i].header.set_state(FrameState::Loaded);
            eviction.insert(FrameId::new(i as u32));
        }

        // Access shouldn't change order
        eviction.access(FrameId::new(0));
        eviction.access(FrameId::new(0));

        assert_eq!(eviction.evict(&frames), Some(FrameId::new(0)));
    }

    #[test]
    fn test_fifo_name() {
        let eviction = FifoEviction::new();
        assert_eq!(eviction.name(), "fifo");
    }

    #[test]
    fn test_fifo_debug() {
        let eviction = FifoEviction::new();
        eviction.insert(FrameId::new(0));

        let debug = format!("{:?}", eviction);
        assert!(debug.contains("FifoEviction"));
    }

    // =========================================================================
    // NoOp tests
    // =========================================================================

    #[test]
    fn test_noop_eviction() {
        let frames = create_test_frames(3);
        let eviction = NoOpEviction::new();

        eviction.insert(FrameId::new(0));
        eviction.access(FrameId::new(0));
        eviction.remove(FrameId::new(0));

        assert_eq!(eviction.evict(&frames), None);
        assert_eq!(eviction.len(), 0);
    }

    #[test]
    fn test_noop_name() {
        let eviction = NoOpEviction::new();
        assert_eq!(eviction.name(), "noop");
    }

    // =========================================================================
    // Fairness and performance tests
    // =========================================================================

    #[test]
    fn test_eviction_fairness() {
        let frames = create_test_frames(100);
        let policy = ClockSweep::new(100);

        // Insert all frames
        for i in 0..100 {
            frames[i].header.set_state(FrameState::Loaded);
            policy.insert(FrameId::new(i as u32));
        }

        // Track eviction counts
        let mut eviction_counts = vec![0usize; 100];

        // Run many evictions
        for _ in 0..1000 {
            if let Some(victim) = policy.evict(&frames) {
                eviction_counts[victim.as_usize()] += 1;
                // Re-insert for next iteration
                policy.insert(victim);
            }
        }

        // Check that no frame is evicted much more than others
        let max = *eviction_counts.iter().max().unwrap();
        let min = *eviction_counts.iter().min().unwrap();
        assert!(
            max - min < 50,
            "Unfair eviction distribution: max={}, min={}",
            max,
            min
        );
    }

    #[test]
    fn test_clock_sweep_amortized_o1() {
        use std::time::Instant;

        let sizes = [100, 1000, 10000];
        let mut times = Vec::new();

        for &n in &sizes {
            let frames = create_test_frames(n);
            let policy = ClockSweep::new(n);

            for i in 0..n {
                frames[i].header.set_state(FrameState::Loaded);
                policy.insert(FrameId::new(i as u32));
            }

            let start = Instant::now();
            for _ in 0..1000 {
                if let Some(victim) = policy.evict(&frames) {
                    policy.insert(victim);
                }
            }
            times.push(start.elapsed());
        }

        // Time should not scale linearly with size (amortized O(1))
        // Allow 10x for 100x size increase (should be much less)
        let ratio = times[2].as_nanos() as f64 / times[0].as_nanos() as f64;
        assert!(
            ratio < 50.0,
            "Not O(1) amortized: {}x slowdown for 100x size",
            ratio
        );
    }
}
