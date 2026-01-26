//! LSN and Sequence types for ordering.
//!
//! This module defines the [`Lsn`] (Log Sequence Number) and [`Sequence`] types
//! used for ordering operations and tracking WAL positions. LSN provides a
//! global ordering of all write operations, while Sequence provides per-entity
//! version ordering.
//!
//! # LSN Layout
//!
//! LSN is a 64-bit value encoding both segment number and offset:
//! - Bits 63-32 (32 bits): Segment number
//! - Bits 31-0 (32 bits): Offset within segment
//!
//! This encoding allows direct comparison for ordering and efficient WAL segment lookup.
//!
//! # Example
//!
//! ```
//! use ecsdb_storage::sequence::{Lsn, Sequence, SequenceGenerator};
//!
//! // Create an LSN from segment and offset
//! let lsn = Lsn::from_parts(1, 4096);
//! assert_eq!(lsn.segment(), 1);
//! assert_eq!(lsn.offset(), 4096);
//!
//! // Create a sequence generator
//! let gen = SequenceGenerator::from_zero();
//! let seq1 = gen.next();
//! let seq2 = gen.next();
//! assert!(seq2.is_newer_than(seq1));
//! ```

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// Log Sequence Number - globally unique identifier for WAL positions.
///
/// LSN encodes both segment number and offset within segment, allowing
/// efficient ordering comparisons and WAL segment lookup.
///
/// # Layout (64 bits)
///
/// - Bits 63-32 (32 bits): Segment number
/// - Bits 31-0 (32 bits): Offset within segment
///
/// # Example
///
/// ```
/// use ecsdb_storage::sequence::Lsn;
///
/// let lsn = Lsn::from_parts(5, 1024);
/// assert_eq!(lsn.segment(), 5);
/// assert_eq!(lsn.offset(), 1024);
/// assert!(lsn.is_valid());
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct Lsn(u64);

impl Lsn {
    /// Creates an LSN from a raw u64 value.
    #[inline]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Creates an LSN from segment and offset components.
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_storage::sequence::Lsn;
    ///
    /// let lsn = Lsn::from_parts(1, 100);
    /// assert_eq!(lsn.segment(), 1);
    /// assert_eq!(lsn.offset(), 100);
    /// ```
    #[inline]
    pub const fn from_parts(segment: u32, offset: u32) -> Self {
        Self(((segment as u64) << 32) | (offset as u64))
    }

    /// Returns the zero/invalid LSN.
    #[inline]
    pub const fn zero() -> Self {
        Self(0)
    }

    /// Returns the maximum possible LSN.
    #[inline]
    pub const fn max() -> Self {
        Self(u64::MAX)
    }

    /// Returns the raw u64 value.
    #[inline]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Returns the segment number (upper 32 bits).
    #[inline]
    pub const fn segment(self) -> u32 {
        (self.0 >> 32) as u32
    }

    /// Returns the offset within the segment (lower 32 bits).
    #[inline]
    pub const fn offset(self) -> u32 {
        self.0 as u32
    }

    /// Checks if this is a valid (non-zero) LSN.
    #[inline]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    /// Returns a new LSN advanced by the given number of bytes.
    ///
    /// Note: This does not handle segment boundary crossing. For proper
    /// segment transitions, use [`LsnGenerator`].
    #[inline]
    pub const fn advance(self, bytes: u32) -> Self {
        Self(self.0 + bytes as u64)
    }

    /// Returns the starting LSN of the next segment.
    #[inline]
    pub const fn next_segment(self) -> Self {
        Self::from_parts(self.segment() + 1, 0)
    }

    /// Calculates the absolute byte distance between two LSNs.
    #[inline]
    pub fn distance(self, other: Lsn) -> u64 {
        self.0.abs_diff(other.0)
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

/// Monotonically increasing sequence number for versioning.
///
/// Sequences are used to order operations on a single entity,
/// enabling optimistic concurrency control and conflict detection.
///
/// # Example
///
/// ```
/// use ecsdb_storage::sequence::Sequence;
///
/// let seq1 = Sequence::one();
/// let seq2 = seq1.next();
/// assert!(seq2.is_newer_than(seq1));
/// assert_eq!(seq2.as_u64(), 2);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct Sequence(u64);

impl Sequence {
    /// Creates a sequence from a raw u64 value.
    #[inline]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the zero sequence (initial/unset value).
    #[inline]
    pub const fn zero() -> Self {
        Self(0)
    }

    /// Returns sequence value 1 (first valid sequence).
    #[inline]
    pub const fn one() -> Self {
        Self(1)
    }

    /// Returns the maximum possible sequence.
    #[inline]
    pub const fn max() -> Self {
        Self(u64::MAX)
    }

    /// Returns the raw u64 value.
    #[inline]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Returns the next sequence number.
    #[inline]
    pub const fn next(self) -> Self {
        Self(self.0 + 1)
    }

    /// Checks if this sequence is newer (greater) than another.
    #[inline]
    pub const fn is_newer_than(self, other: Sequence) -> bool {
        self.0 > other.0
    }

    /// Checks if this sequence is zero (unset).
    #[inline]
    pub const fn is_zero(self) -> bool {
        self.0 == 0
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

/// Thread-safe LSN generator for allocating WAL positions.
///
/// The generator maintains the current LSN and provides atomic allocation
/// of space for WAL records.
///
/// # Example
///
/// ```
/// use ecsdb_storage::sequence::{Lsn, LsnGenerator};
///
/// let gen = LsnGenerator::from_zero(64 * 1024 * 1024); // 64MB segments
/// let lsn1 = gen.allocate(100);
/// let lsn2 = gen.allocate(200);
/// assert!(lsn2 > lsn1);
/// ```
pub struct LsnGenerator {
    current: AtomicU64,
    segment_size: u32,
}

impl LsnGenerator {
    /// Creates a new generator starting at the given LSN.
    pub fn new(start: Lsn, segment_size: u32) -> Self {
        Self {
            current: AtomicU64::new(start.as_u64()),
            segment_size,
        }
    }

    /// Creates a new generator starting at zero with the given segment size.
    pub fn from_zero(segment_size: u32) -> Self {
        Self::new(Lsn::from_parts(0, 0), segment_size)
    }

    /// Returns the configured segment size.
    pub fn segment_size(&self) -> u32 {
        self.segment_size
    }

    /// Allocates space for the given number of bytes and returns the starting LSN.
    ///
    /// The returned LSN is the position where the data should be written.
    /// This method is thread-safe and guarantees unique LSN allocation.
    pub fn allocate(&self, size: u32) -> Lsn {
        let old = self.current.fetch_add(size as u64, Ordering::SeqCst);
        Lsn::new(old)
    }

    /// Returns the current LSN without advancing.
    pub fn current(&self) -> Lsn {
        Lsn::new(self.current.load(Ordering::SeqCst))
    }

    /// Resets the generator to a specific LSN.
    ///
    /// This is typically used during recovery to restore the LSN to the
    /// last known good position.
    pub fn reset(&self, lsn: Lsn) {
        self.current.store(lsn.as_u64(), Ordering::SeqCst);
    }

    /// Updates the generator to at least the given LSN if it's higher.
    ///
    /// This is useful during recovery when processing WAL records.
    pub fn advance_to_at_least(&self, lsn: Lsn) {
        let mut current = self.current.load(Ordering::Acquire);
        while lsn.as_u64() > current {
            match self.current.compare_exchange_weak(
                current,
                lsn.as_u64(),
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(c) => current = c,
            }
        }
    }
}

impl fmt::Debug for LsnGenerator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LsnGenerator")
            .field("current", &self.current())
            .field("segment_size", &self.segment_size)
            .finish()
    }
}

/// Thread-safe sequence generator for entity versioning.
///
/// The generator maintains a monotonically increasing counter and provides
/// thread-safe sequence allocation.
///
/// # Example
///
/// ```
/// use ecsdb_storage::sequence::SequenceGenerator;
///
/// let gen = SequenceGenerator::from_zero();
/// let seq1 = gen.next();
/// let seq2 = gen.next();
/// assert_eq!(seq1.as_u64(), 1);
/// assert_eq!(seq2.as_u64(), 2);
/// ```
pub struct SequenceGenerator {
    current: AtomicU64,
}

impl SequenceGenerator {
    /// Creates a new generator starting at the given sequence.
    pub fn new(start: Sequence) -> Self {
        Self {
            current: AtomicU64::new(start.as_u64()),
        }
    }

    /// Creates a new generator starting at zero.
    pub fn from_zero() -> Self {
        Self::new(Sequence::zero())
    }

    /// Generates and returns the next sequence number.
    ///
    /// This method is thread-safe and guarantees unique, monotonically
    /// increasing sequence numbers.
    pub fn next(&self) -> Sequence {
        let value = self.current.fetch_add(1, Ordering::SeqCst);
        Sequence::new(value + 1)
    }

    /// Returns the current sequence without advancing.
    ///
    /// Note: The returned value is the last generated sequence, not the
    /// next one that will be generated.
    pub fn current(&self) -> Sequence {
        Sequence::new(self.current.load(Ordering::SeqCst))
    }

    /// Resets the generator to a specific sequence.
    ///
    /// This is typically used during recovery to restore the sequence
    /// to the last known value.
    pub fn reset(&self, seq: Sequence) {
        self.current.store(seq.as_u64(), Ordering::SeqCst);
    }

    /// Updates the generator if the given sequence is higher than current.
    ///
    /// This is useful during recovery when processing records that may
    /// have higher sequence numbers than the generator's current state.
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

impl fmt::Debug for SequenceGenerator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SequenceGenerator")
            .field("current", &self.current())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::thread;

    // =========================================================================
    // LSN tests
    // =========================================================================

    #[test]
    fn test_lsn_from_parts() {
        let lsn = Lsn::from_parts(1, 4096);
        assert_eq!(lsn.segment(), 1);
        assert_eq!(lsn.offset(), 4096);
    }

    #[test]
    fn test_lsn_from_parts_max_values() {
        let lsn = Lsn::from_parts(u32::MAX, u32::MAX);
        assert_eq!(lsn.segment(), u32::MAX);
        assert_eq!(lsn.offset(), u32::MAX);
    }

    #[test]
    fn test_lsn_zero() {
        let lsn = Lsn::zero();
        assert_eq!(lsn.segment(), 0);
        assert_eq!(lsn.offset(), 0);
        assert!(!lsn.is_valid());
    }

    #[test]
    fn test_lsn_is_valid() {
        assert!(!Lsn::zero().is_valid());
        assert!(Lsn::new(1).is_valid());
        assert!(Lsn::from_parts(0, 1).is_valid());
        assert!(Lsn::from_parts(1, 0).is_valid());
    }

    #[test]
    fn test_lsn_ordering() {
        let lsn1 = Lsn::from_parts(0, 100);
        let lsn2 = Lsn::from_parts(0, 200);
        let lsn3 = Lsn::from_parts(1, 0);

        assert!(lsn1 < lsn2);
        assert!(lsn2 < lsn3);
        assert!(lsn1 < lsn3);
    }

    #[test]
    fn test_lsn_advance() {
        let lsn = Lsn::from_parts(0, 100);
        let advanced = lsn.advance(50);
        assert_eq!(advanced.offset(), 150);
        assert_eq!(advanced.segment(), 0);
    }

    #[test]
    fn test_lsn_next_segment() {
        let lsn = Lsn::from_parts(5, 1000);
        let next = lsn.next_segment();
        assert_eq!(next.segment(), 6);
        assert_eq!(next.offset(), 0);
    }

    #[test]
    fn test_lsn_distance() {
        let lsn1 = Lsn::new(100);
        let lsn2 = Lsn::new(150);
        assert_eq!(lsn1.distance(lsn2), 50);
        assert_eq!(lsn2.distance(lsn1), 50);
    }

    #[test]
    fn test_lsn_display() {
        let lsn = Lsn::from_parts(1, 4096);
        assert_eq!(format!("{}", lsn), "00000001/00001000");
    }

    #[test]
    fn test_lsn_debug() {
        let lsn = Lsn::from_parts(1, 4096);
        assert_eq!(format!("{:?}", lsn), "Lsn(1/4096)");
    }

    #[test]
    fn test_lsn_from_u64() {
        let value: u64 = 0x0000000100001000;
        let lsn: Lsn = value.into();
        assert_eq!(lsn.segment(), 1);
        assert_eq!(lsn.offset(), 4096);
    }

    #[test]
    fn test_lsn_to_u64() {
        let lsn = Lsn::from_parts(1, 4096);
        let value: u64 = lsn.into();
        assert_eq!(value, 0x0000000100001000);
    }

    #[test]
    fn test_lsn_serialization() {
        let lsn = Lsn::from_parts(42, 12345);
        let json = serde_json::to_string(&lsn).unwrap();
        let deserialized: Lsn = serde_json::from_str(&json).unwrap();
        assert_eq!(lsn, deserialized);
    }

    #[test]
    fn test_lsn_default() {
        let lsn = Lsn::default();
        assert_eq!(lsn, Lsn::zero());
    }

    // =========================================================================
    // Sequence tests
    // =========================================================================

    #[test]
    fn test_sequence_new() {
        let seq = Sequence::new(42);
        assert_eq!(seq.as_u64(), 42);
    }

    #[test]
    fn test_sequence_zero_and_one() {
        assert_eq!(Sequence::zero().as_u64(), 0);
        assert_eq!(Sequence::one().as_u64(), 1);
        assert!(Sequence::zero().is_zero());
        assert!(!Sequence::one().is_zero());
    }

    #[test]
    fn test_sequence_next() {
        let seq = Sequence::new(10);
        let next = seq.next();
        assert_eq!(next.as_u64(), 11);
    }

    #[test]
    fn test_sequence_is_newer_than() {
        let seq1 = Sequence::new(5);
        let seq2 = Sequence::new(10);
        assert!(seq2.is_newer_than(seq1));
        assert!(!seq1.is_newer_than(seq2));
        assert!(!seq1.is_newer_than(seq1));
    }

    #[test]
    fn test_sequence_ordering() {
        let seq1 = Sequence::new(1);
        let seq2 = Sequence::new(2);
        let seq3 = Sequence::new(3);
        assert!(seq1 < seq2);
        assert!(seq2 < seq3);
    }

    #[test]
    fn test_sequence_display() {
        let seq = Sequence::new(42);
        assert_eq!(format!("{}", seq), "42");
    }

    #[test]
    fn test_sequence_debug() {
        let seq = Sequence::new(42);
        assert_eq!(format!("{:?}", seq), "Seq(42)");
    }

    #[test]
    fn test_sequence_from_u64() {
        let seq: Sequence = 100u64.into();
        assert_eq!(seq.as_u64(), 100);
    }

    #[test]
    fn test_sequence_to_u64() {
        let seq = Sequence::new(100);
        let value: u64 = seq.into();
        assert_eq!(value, 100);
    }

    #[test]
    fn test_sequence_serialization() {
        let seq = Sequence::new(12345);
        let json = serde_json::to_string(&seq).unwrap();
        let deserialized: Sequence = serde_json::from_str(&json).unwrap();
        assert_eq!(seq, deserialized);
    }

    #[test]
    fn test_sequence_default() {
        let seq = Sequence::default();
        assert_eq!(seq, Sequence::zero());
    }

    // =========================================================================
    // LsnGenerator tests
    // =========================================================================

    #[test]
    fn test_lsn_generator_from_zero() {
        let gen = LsnGenerator::from_zero(64 * 1024 * 1024);
        assert_eq!(gen.current(), Lsn::zero());
        assert_eq!(gen.segment_size(), 64 * 1024 * 1024);
    }

    #[test]
    fn test_lsn_generator_allocate() {
        let gen = LsnGenerator::from_zero(64 * 1024 * 1024);

        let lsn1 = gen.allocate(100);
        assert_eq!(lsn1, Lsn::from_parts(0, 0));

        let lsn2 = gen.allocate(200);
        assert_eq!(lsn2, Lsn::from_parts(0, 100));

        assert_eq!(gen.current(), Lsn::from_parts(0, 300));
    }

    #[test]
    fn test_lsn_generator_reset() {
        let gen = LsnGenerator::from_zero(64 * 1024 * 1024);
        gen.allocate(100);

        gen.reset(Lsn::from_parts(5, 5000));
        assert_eq!(gen.current(), Lsn::from_parts(5, 5000));
    }

    #[test]
    fn test_lsn_generator_advance_to_at_least() {
        let gen = LsnGenerator::new(Lsn::from_parts(0, 100), 64 * 1024 * 1024);

        // Should advance
        gen.advance_to_at_least(Lsn::from_parts(0, 500));
        assert_eq!(gen.current(), Lsn::from_parts(0, 500));

        // Should not go backwards
        gen.advance_to_at_least(Lsn::from_parts(0, 200));
        assert_eq!(gen.current(), Lsn::from_parts(0, 500));
    }

    #[test]
    fn test_lsn_generator_concurrent() {
        let gen = Arc::new(LsnGenerator::from_zero(64 * 1024 * 1024));
        let mut handles = vec![];

        for _ in 0..4 {
            let gen = Arc::clone(&gen);
            handles.push(thread::spawn(move || {
                let mut lsns = Vec::new();
                for _ in 0..100 {
                    lsns.push(gen.allocate(1));
                }
                lsns
            }));
        }

        let mut all_lsns = HashSet::new();
        for handle in handles {
            for lsn in handle.join().unwrap() {
                assert!(all_lsns.insert(lsn.as_u64()), "Duplicate LSN allocated");
            }
        }

        assert_eq!(all_lsns.len(), 400);
    }

    // =========================================================================
    // SequenceGenerator tests
    // =========================================================================

    #[test]
    fn test_sequence_generator_from_zero() {
        let gen = SequenceGenerator::from_zero();
        assert_eq!(gen.current(), Sequence::zero());
    }

    #[test]
    fn test_sequence_generator_next() {
        let gen = SequenceGenerator::from_zero();

        let seq1 = gen.next();
        assert_eq!(seq1, Sequence::one());

        let seq2 = gen.next();
        assert_eq!(seq2, Sequence::new(2));

        assert_eq!(gen.current(), Sequence::new(2));
    }

    #[test]
    fn test_sequence_generator_reset() {
        let gen = SequenceGenerator::from_zero();
        gen.next();
        gen.next();

        gen.reset(Sequence::new(100));
        assert_eq!(gen.current(), Sequence::new(100));

        let next = gen.next();
        assert_eq!(next, Sequence::new(101));
    }

    #[test]
    fn test_sequence_generator_update_if_higher() {
        let gen = SequenceGenerator::new(Sequence::new(50));

        // Should update
        gen.update_if_higher(Sequence::new(100));
        assert_eq!(gen.current(), Sequence::new(100));

        // Should not update (lower)
        gen.update_if_higher(Sequence::new(75));
        assert_eq!(gen.current(), Sequence::new(100));

        // Should not update (equal)
        gen.update_if_higher(Sequence::new(100));
        assert_eq!(gen.current(), Sequence::new(100));
    }

    #[test]
    fn test_sequence_generator_default() {
        let gen = SequenceGenerator::default();
        assert_eq!(gen.current(), Sequence::zero());
    }

    #[test]
    fn test_sequence_generator_concurrent() {
        let gen = Arc::new(SequenceGenerator::from_zero());
        let mut handles = vec![];

        for _ in 0..4 {
            let gen = Arc::clone(&gen);
            handles.push(thread::spawn(move || {
                let mut seqs = Vec::new();
                for _ in 0..100 {
                    seqs.push(gen.next());
                }
                seqs
            }));
        }

        let mut all_seqs = HashSet::new();
        for handle in handles {
            for seq in handle.join().unwrap() {
                assert!(
                    all_seqs.insert(seq.as_u64()),
                    "Duplicate sequence allocated"
                );
            }
        }

        assert_eq!(all_seqs.len(), 400);
    }

    #[test]
    fn test_sequence_generator_concurrent_update_if_higher() {
        let gen = Arc::new(SequenceGenerator::from_zero());
        let mut handles = vec![];

        for i in 0..4 {
            let gen = Arc::clone(&gen);
            handles.push(thread::spawn(move || {
                for j in 0..100 {
                    gen.update_if_higher(Sequence::new((i * 100 + j) as u64));
                }
            }));
        }

        for handle in handles {
            handle.join().unwrap();
        }

        // The final value should be at least 399 (0-indexed: 3*100+99)
        assert!(gen.current().as_u64() >= 399);
    }
}
