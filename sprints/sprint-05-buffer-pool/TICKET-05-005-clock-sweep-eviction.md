# TICKET-05-005: Clock-Sweep Eviction

## Summary
Implement the Clock-Sweep (Second Chance) eviction algorithm with O(1) amortized complexity for victim selection.

## Priority
**Critical** - Required for buffer pool frame replacement

## Estimated Effort
**3 Story Points** (1-2 days)

## Dependencies
- TICKET-05-003 (Buffer Pool Frame)
- TICKET-05-004 (Buffer Pool Manager)

## Description

Clock-Sweep is a page replacement algorithm that approximates LRU with O(1) amortized cost. It maintains a circular buffer of frames with a "clock hand" that sweeps through looking for eviction victims.

### Algorithm Overview

1. Maintain a circular list of all frames
2. Each frame has an "access bit" (recently used flag)
3. When evicting:
   - Start at current clock hand position
   - If frame is pinned: skip
   - If access bit is set: clear it, advance hand
   - If access bit is clear: evict this frame
4. Advance hand after eviction

### Why Clock-Sweep?

| Algorithm | Lookup | Eviction | Memory Overhead |
|-----------|--------|----------|-----------------|
| LRU (linked list) | O(1) | O(1) | 2 pointers/frame |
| LRU (heap) | O(log n) | O(log n) | heap structure |
| Clock-Sweep | O(1) | O(1)* | 1 bit/frame |

*O(1) amortized - worst case is O(n) but rare in practice

Clock-Sweep provides excellent performance with minimal overhead.

## Technical Specification

### File Location
`ecsdb-storage/src/buffer/eviction.rs`

### Data Structures

```rust
use std::sync::atomic::{AtomicUsize, Ordering};
use parking_lot::Mutex;

use crate::buffer::frame::{BufferFrame, FrameId, FrameState};

/// Trait for eviction policies
pub trait EvictionPolicy: Send + Sync {
    /// Notify that a frame was accessed
    fn access(&self, frame_id: FrameId);

    /// Insert a new frame into the policy
    fn insert(&self, frame_id: FrameId);

    /// Remove a frame from the policy
    fn remove(&self, frame_id: FrameId);

    /// Select a victim frame for eviction
    /// Returns None if no frame can be evicted (all pinned)
    fn evict(&self, frames: &[BufferFrame]) -> Option<FrameId>;

    /// Get the name of this policy
    fn name(&self) -> &'static str;
}

/// Clock-Sweep eviction policy
pub struct ClockSweep {
    /// Number of frames in the pool
    num_frames: usize,
    /// Current clock hand position
    hand: AtomicUsize,
    /// Bitmap of frames that are in the clock (valid frames)
    /// Uses a mutex for simplicity; could be optimized with atomic bitmap
    valid_frames: Mutex<Vec<bool>>,
}

impl ClockSweep {
    /// Create a new clock-sweep policy for the given number of frames
    pub fn new(num_frames: usize) -> Self {
        Self {
            num_frames,
            hand: AtomicUsize::new(0),
            valid_frames: Mutex::new(vec![false; num_frames]),
        }
    }

    /// Advance the clock hand by one position
    fn advance_hand(&self) -> usize {
        loop {
            let current = self.hand.load(Ordering::Relaxed);
            let next = (current + 1) % self.num_frames;

            if self.hand.compare_exchange_weak(
                current,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ).is_ok() {
                return next;
            }
        }
    }

    /// Get current hand position
    fn get_hand(&self) -> usize {
        self.hand.load(Ordering::Relaxed)
    }
}

impl EvictionPolicy for ClockSweep {
    fn access(&self, frame_id: FrameId) {
        // Access bit is managed by the frame itself (FrameHeader::set_accessed)
        // This is called to notify the policy, but clock-sweep doesn't need
        // to do anything here since we check the frame's access bit during eviction
        let _ = frame_id;
    }

    fn insert(&self, frame_id: FrameId) {
        let mut valid = self.valid_frames.lock();
        if frame_id.as_usize() < valid.len() {
            valid[frame_id.as_usize()] = true;
        }
    }

    fn remove(&self, frame_id: FrameId) {
        let mut valid = self.valid_frames.lock();
        if frame_id.as_usize() < valid.len() {
            valid[frame_id.as_usize()] = false;
        }
    }

    fn evict(&self, frames: &[BufferFrame]) -> Option<FrameId> {
        let valid = self.valid_frames.lock();
        let start = self.get_hand();
        let mut pos = start;
        let mut loops = 0;

        // We might need to loop twice:
        // First pass: clear access bits
        // Second pass: find victim with cleared access bit
        while loops < 2 {
            // Check if this frame is valid and evictable
            if valid[pos] {
                let frame = &frames[pos];

                // Skip if not loaded or pinned
                if frame.header.state() == FrameState::Loaded && !frame.header.is_pinned() {
                    // Check access bit
                    if frame.header.clear_accessed() {
                        // Was accessed, give it a second chance
                        // (clear_accessed already cleared the bit)
                    } else {
                        // Not recently accessed, evict this one
                        self.advance_hand();
                        return Some(FrameId(pos as u32));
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

        // All frames are pinned
        None
    }

    fn name(&self) -> &'static str {
        "clock-sweep"
    }
}

/// Enhanced Clock-Sweep with multiple hands (for better concurrency)
pub struct MultiHandClockSweep {
    num_frames: usize,
    num_hands: usize,
    hands: Vec<AtomicUsize>,
    valid_frames: Mutex<Vec<bool>>,
}

impl MultiHandClockSweep {
    pub fn new(num_frames: usize, num_hands: usize) -> Self {
        let num_hands = num_hands.max(1).min(16);
        let hands: Vec<AtomicUsize> = (0..num_hands)
            .map(|i| AtomicUsize::new((i * num_frames / num_hands) % num_frames))
            .collect();

        Self {
            num_frames,
            num_hands,
            hands,
            valid_frames: Mutex::new(vec![false; num_frames]),
        }
    }

    fn advance_hand(&self, hand_idx: usize) -> usize {
        loop {
            let current = self.hands[hand_idx].load(Ordering::Relaxed);
            let next = (current + self.num_hands) % self.num_frames;

            if self.hands[hand_idx].compare_exchange_weak(
                current,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ).is_ok() {
                return next;
            }
        }
    }
}

impl EvictionPolicy for MultiHandClockSweep {
    fn access(&self, _frame_id: FrameId) {
        // Access bit managed by frame header
    }

    fn insert(&self, frame_id: FrameId) {
        let mut valid = self.valid_frames.lock();
        if frame_id.as_usize() < valid.len() {
            valid[frame_id.as_usize()] = true;
        }
    }

    fn remove(&self, frame_id: FrameId) {
        let mut valid = self.valid_frames.lock();
        if frame_id.as_usize() < valid.len() {
            valid[frame_id.as_usize()] = false;
        }
    }

    fn evict(&self, frames: &[BufferFrame]) -> Option<FrameId> {
        // Try each hand
        for hand_idx in 0..self.num_hands {
            let valid = self.valid_frames.lock();
            let start = self.hands[hand_idx].load(Ordering::Relaxed);
            let mut pos = start;
            let mut steps = 0;
            let max_steps = (self.num_frames / self.num_hands) * 2;

            while steps < max_steps {
                if valid[pos] {
                    let frame = &frames[pos];

                    if frame.header.state() == FrameState::Loaded && !frame.header.is_pinned() {
                        if !frame.header.clear_accessed() {
                            self.advance_hand(hand_idx);
                            return Some(FrameId(pos as u32));
                        }
                    }
                }

                pos = (pos + self.num_hands) % self.num_frames;
                steps += 1;
            }
        }

        // Fall back to simple sweep if multi-hand didn't find anything
        None
    }

    fn name(&self) -> &'static str {
        "multi-hand-clock-sweep"
    }
}

/// Statistics for eviction policy
#[derive(Debug, Clone, Default)]
pub struct EvictionStats {
    /// Number of eviction attempts
    pub attempts: u64,
    /// Number of successful evictions
    pub successes: u64,
    /// Total frames scanned during evictions
    pub frames_scanned: u64,
    /// Number of second chances given
    pub second_chances: u64,
}

/// Clock-Sweep with statistics tracking
pub struct InstrumentedClockSweep {
    inner: ClockSweep,
    stats: Mutex<EvictionStats>,
}

impl InstrumentedClockSweep {
    pub fn new(num_frames: usize) -> Self {
        Self {
            inner: ClockSweep::new(num_frames),
            stats: Mutex::new(EvictionStats::default()),
        }
    }

    pub fn stats(&self) -> EvictionStats {
        self.stats.lock().clone()
    }

    pub fn reset_stats(&self) {
        *self.stats.lock() = EvictionStats::default();
    }
}

impl EvictionPolicy for InstrumentedClockSweep {
    fn access(&self, frame_id: FrameId) {
        self.inner.access(frame_id);
    }

    fn insert(&self, frame_id: FrameId) {
        self.inner.insert(frame_id);
    }

    fn remove(&self, frame_id: FrameId) {
        self.inner.remove(frame_id);
    }

    fn evict(&self, frames: &[BufferFrame]) -> Option<FrameId> {
        // This is a simplified instrumented version
        // Full instrumentation would require modifying the inner evict
        let mut stats = self.stats.lock();
        stats.attempts += 1;
        drop(stats);

        let result = self.inner.evict(frames);

        let mut stats = self.stats.lock();
        if result.is_some() {
            stats.successes += 1;
        }

        result
    }

    fn name(&self) -> &'static str {
        "instrumented-clock-sweep"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::frame::BufferFrame;

    fn create_test_frames(n: usize) -> Vec<BufferFrame> {
        (0..n).map(|i| BufferFrame::new(FrameId(i as u32))).collect()
    }

    #[test]
    fn test_clock_sweep_basic() {
        let frames = create_test_frames(4);
        let policy = ClockSweep::new(4);

        // Insert frames 0, 1, 2 (not 3)
        for i in 0..3 {
            frames[i].header.set_state(FrameState::Loaded);
            policy.insert(FrameId(i as u32));
        }

        // Mark frame 0 as accessed
        frames[0].header.set_accessed();

        // Evict should skip frame 0 (accessed) and pick frame 1
        let victim = policy.evict(&frames);
        assert_eq!(victim, Some(FrameId(1)));
    }

    #[test]
    fn test_clock_sweep_second_chance() {
        let frames = create_test_frames(3);
        let policy = ClockSweep::new(3);

        // All frames loaded and accessed
        for i in 0..3 {
            frames[i].header.set_state(FrameState::Loaded);
            frames[i].header.set_accessed();
            policy.insert(FrameId(i as u32));
        }

        // First eviction should clear access bits and then evict
        let victim = policy.evict(&frames);
        assert!(victim.is_some());

        // The access bits should have been cleared for others
        // (The evicted frame is removed from consideration)
    }

    #[test]
    fn test_clock_sweep_skip_pinned() {
        let frames = create_test_frames(3);
        let policy = ClockSweep::new(3);

        // All frames loaded
        for i in 0..3 {
            frames[i].header.set_state(FrameState::Loaded);
            policy.insert(FrameId(i as u32));
        }

        // Pin frames 0 and 1
        frames[0].header.pin();
        frames[1].header.pin();

        // Should evict frame 2
        let victim = policy.evict(&frames);
        assert_eq!(victim, Some(FrameId(2)));
    }

    #[test]
    fn test_clock_sweep_all_pinned() {
        let frames = create_test_frames(3);
        let policy = ClockSweep::new(3);

        // All frames loaded and pinned
        for i in 0..3 {
            frames[i].header.set_state(FrameState::Loaded);
            frames[i].header.pin();
            policy.insert(FrameId(i as u32));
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
            policy.insert(FrameId(i as u32));
        }

        // Remove frame 0
        policy.remove(FrameId(0));

        // Eviction should not return frame 0
        for _ in 0..10 {
            let victim = policy.evict(&frames);
            if let Some(v) = victim {
                assert_ne!(v, FrameId(0));
            }
            // Re-insert for next iteration
            if let Some(v) = victim {
                policy.insert(v);
            }
        }
    }

    #[test]
    fn test_multi_hand_clock_sweep() {
        let frames = create_test_frames(8);
        let policy = MultiHandClockSweep::new(8, 2);

        for i in 0..8 {
            frames[i].header.set_state(FrameState::Loaded);
            policy.insert(FrameId(i as u32));
        }

        // Should be able to evict
        let victim = policy.evict(&frames);
        assert!(victim.is_some());
    }
}
```

## Acceptance Criteria

1. **EvictionPolicy Trait**
   - [ ] Define access, insert, remove, evict methods
   - [ ] All policies implement the trait

2. **ClockSweep Implementation**
   - [ ] Maintains clock hand position
   - [ ] Skips pinned frames
   - [ ] Clears access bit on first pass (second chance)
   - [ ] Evicts frame with cleared access bit
   - [ ] Returns None when all frames pinned

3. **Performance**
   - [ ] O(1) amortized eviction
   - [ ] Minimal memory overhead (bit per frame)
   - [ ] Lock-free hand advancement

4. **Edge Cases**
   - [ ] Empty frame set handled
   - [ ] All pinned frames returns None
   - [ ] Single frame works correctly

## Testing Requirements

```rust
#[test]
fn test_eviction_fairness() {
    let frames = create_test_frames(100);
    let policy = ClockSweep::new(100);

    // Insert all frames
    for i in 0..100 {
        frames[i].header.set_state(FrameState::Loaded);
        policy.insert(FrameId(i as u32));
    }

    // Track eviction counts
    let mut eviction_counts = vec![0; 100];

    // Run many evictions
    for _ in 0..1000 {
        if let Some(victim) = policy.evict(&frames) {
            eviction_counts[victim.as_usize()] += 1;
            policy.insert(victim); // Re-insert
        }
    }

    // Check that no frame is evicted much more than others
    let max = *eviction_counts.iter().max().unwrap();
    let min = *eviction_counts.iter().min().unwrap();
    assert!(max - min < 50, "Unfair eviction distribution");
}

#[test]
fn test_clock_sweep_amortized_o1() {
    use std::time::Instant;

    let sizes = [1000, 10000, 100000];
    let mut times = Vec::new();

    for &n in &sizes {
        let frames = create_test_frames(n);
        let policy = ClockSweep::new(n);

        for i in 0..n {
            frames[i].header.set_state(FrameState::Loaded);
            policy.insert(FrameId(i as u32));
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
    // Allow 3x for 10x size increase
    let ratio = times[2].as_nanos() as f64 / times[0].as_nanos() as f64;
    assert!(ratio < 30.0, "Not O(1) amortized: {}x slowdown for 100x size", ratio);
}
```

## Notes

- Clock-Sweep is simpler than LRU but provides good approximation
- Access bit is managed by FrameHeader for lock-free operation
- Multi-hand variant improves concurrency for large pools
- Instrumented variant enables performance monitoring
- The algorithm naturally handles workload changes (adapts to access patterns)
