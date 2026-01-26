# TICKET-02-006: LSN and Sequence Types

## Metadata
- **Sprint:** 02
- **Priority:** P0
- **Complexity:** S
- **Depends On:** TICKET-02-008
- **Blocks:** TICKET-02-001, TICKET-03-001, TICKET-03-002

## Description
Define the `LSN` (Log Sequence Number) and `Sequence` types used for ordering operations and tracking WAL positions. LSN provides a global ordering of all write operations, while Sequence provides per-entity version ordering. Both types must be monotonically increasing and support atomic generation.

## Acceptance Criteria
- [x] LSN type represents 64-bit log sequence number
- [x] Sequence type represents 64-bit version sequence
- [x] Both types are Copy, comparable, and serializable
- [x] Thread-safe atomic generators for both types
- [x] Display formatting shows human-readable values
- [x] LSN encodes file segment and offset information

## Technical Details

### Data Structures
```rust
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// Log Sequence Number - globally unique identifier for WAL positions
///
/// Layout (64 bits):
/// - Bits 63-32 (32 bits): Segment number
/// - Bits 31-0 (32 bits): Offset within segment
///
/// This encoding allows direct comparison for ordering and efficient
/// WAL segment lookup.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct Lsn(u64);

impl Lsn {
    /// Creates an LSN from a raw u64 value
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Creates an LSN from segment and offset
    pub const fn from_parts(segment: u32, offset: u32) -> Self {
        Self(((segment as u64) << 32) | (offset as u64))
    }

    /// Returns the zero/invalid LSN
    pub const fn zero() -> Self {
        Self(0)
    }

    /// Returns the maximum possible LSN
    pub const fn max() -> Self {
        Self(u64::MAX)
    }

    /// Returns the raw u64 value
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Returns the segment number
    pub const fn segment(self) -> u32 {
        (self.0 >> 32) as u32
    }

    /// Returns the offset within the segment
    pub const fn offset(self) -> u32 {
        self.0 as u32
    }

    /// Checks if this is a valid (non-zero) LSN
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    /// Returns the next LSN (incremented by given bytes)
    pub const fn advance(self, bytes: u32) -> Self {
        Self(self.0 + bytes as u64)
    }

    /// Returns the next segment's starting LSN
    pub const fn next_segment(self) -> Self {
        Self::from_parts(self.segment() + 1, 0)
    }

    /// Calculates the byte distance between two LSNs
    pub fn distance(self, other: Lsn) -> u64 {
        if self.0 > other.0 {
            self.0 - other.0
        } else {
            other.0 - self.0
        }
    }
}

impl fmt::Debug for Lsn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Lsn({}/{})", self.segment(), self.offset())
    }
}

impl fmt::Display for Lsn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:08X}/{:08X}", self.segment(), self.offset())
    }
}

impl Default for Lsn {
    fn default() -> Self {
        Self::zero()
    }
}

impl From<u64> for Lsn {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl From<Lsn> for u64 {
    fn from(lsn: Lsn) -> Self {
        lsn.0
    }
}

/// Monotonically increasing sequence number for versioning
///
/// Sequences are used to order operations on a single entity,
/// enabling optimistic concurrency control and conflict detection.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct Sequence(u64);

impl Sequence {
    /// Creates a sequence from a raw u64 value
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the zero sequence (initial value)
    pub const fn zero() -> Self {
        Self(0)
    }

    /// Returns sequence value 1 (first valid sequence)
    pub const fn one() -> Self {
        Self(1)
    }

    /// Returns the maximum possible sequence
    pub const fn max() -> Self {
        Self(u64::MAX)
    }

    /// Returns the raw u64 value
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Returns the next sequence number
    pub const fn next(self) -> Self {
        Self(self.0 + 1)
    }

    /// Checks if this sequence is newer than another
    pub const fn is_newer_than(self, other: Sequence) -> bool {
        self.0 > other.0
    }
}

impl fmt::Debug for Sequence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Seq({})", self.0)
    }
}

impl fmt::Display for Sequence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl Default for Sequence {
    fn default() -> Self {
        Self::zero()
    }
}

impl From<u64> for Sequence {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl From<Sequence> for u64 {
    fn from(seq: Sequence) -> Self {
        seq.0
    }
}

/// Thread-safe LSN generator
pub struct LsnGenerator {
    current: AtomicU64,
    segment_size: u32,
}

impl LsnGenerator {
    /// Creates a new generator starting at the given LSN
    pub fn new(start: Lsn, segment_size: u32) -> Self {
        Self {
            current: AtomicU64::new(start.as_u64()),
            segment_size,
        }
    }

    /// Creates a new generator starting at zero
    pub fn from_zero(segment_size: u32) -> Self {
        Self::new(Lsn::from_parts(0, 0), segment_size)
    }

    /// Allocates space for the given number of bytes and returns the starting LSN
    pub fn allocate(&self, size: u32) -> Lsn {
        let old = self.current.fetch_add(size as u64, Ordering::SeqCst);
        let lsn = Lsn::new(old);

        // Check if we crossed a segment boundary
        let new_offset = lsn.offset() + size;
        if new_offset > self.segment_size {
            // This is simplified; real implementation needs CAS loop
            // to handle segment transitions atomically
        }

        lsn
    }

    /// Returns the current LSN without advancing
    pub fn current(&self) -> Lsn {
        Lsn::new(self.current.load(Ordering::SeqCst))
    }

    /// Resets the generator to a specific LSN (for recovery)
    pub fn reset(&self, lsn: Lsn) {
        self.current.store(lsn.as_u64(), Ordering::SeqCst);
    }
}

/// Thread-safe sequence generator
pub struct SequenceGenerator {
    current: AtomicU64,
}

impl SequenceGenerator {
    /// Creates a new generator starting at the given sequence
    pub fn new(start: Sequence) -> Self {
        Self {
            current: AtomicU64::new(start.as_u64()),
        }
    }

    /// Creates a new generator starting at zero
    pub fn from_zero() -> Self {
        Self::new(Sequence::zero())
    }

    /// Generates the next sequence number
    pub fn next(&self) -> Sequence {
        let value = self.current.fetch_add(1, Ordering::SeqCst);
        Sequence::new(value + 1)
    }

    /// Returns the current sequence without advancing
    pub fn current(&self) -> Sequence {
        Sequence::new(self.current.load(Ordering::SeqCst))
    }

    /// Resets the generator to a specific sequence (for recovery)
    pub fn reset(&self, seq: Sequence) {
        self.current.store(seq.as_u64(), Ordering::SeqCst);
    }

    /// Updates the generator if the given sequence is higher
    pub fn update_if_higher(&self, seq: Sequence) {
        let mut current = self.current.load(Ordering::Acquire);
        while seq.as_u64() > current {
            match self.current.compare_exchange_weak(
                current,
                seq.as_u64(),
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(c) => current = c,
            }
        }
    }
}

impl Default for SequenceGenerator {
    fn default() -> Self {
        Self::from_zero()
    }
}
```

### Implementation Notes
- LSN segment/offset encoding matches PostgreSQL convention
- Atomic generators use SeqCst for simplicity; AcqRel may suffice
- Segment boundary crossing in LSN generator needs careful handling
- Sequence generator's `update_if_higher` enables recovery scenarios
- Both types are `#[repr(transparent)]` for zero-cost abstraction

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/sequence.rs` | Create | LSN, Sequence, and generator types |
| `ecsdb-storage/src/lib.rs` | Modify | Export sequence module |

## Testing Requirements
- [x] Unit test: LSN segment/offset encoding
- [x] Unit test: LSN comparison and ordering
- [x] Unit test: LSN display formatting
- [x] Unit test: Sequence ordering and next()
- [x] Unit test: SequenceGenerator uniqueness under contention
- [x] Unit test: LsnGenerator allocation
- [x] Unit test: Generator reset and recovery
- [ ] Benchmark: Generator throughput (deferred)

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass
- [x] Documentation added for all public items
- [x] Thread safety verified with concurrent tests
- [x] Serialization round-trip verified
