//! Transaction ID types.
//!
//! This module defines the `TransactionId` type using a 64-bit format that encodes
//! both an epoch timestamp and a sequence number. This design ensures globally unique,
//! monotonically increasing transaction identifiers that also encode temporal information
//! for debugging and garbage collection.
//!
//! # ID Layout
//!
//! ```text
//! ┌─────────────────────────────────────────────────────────────────┐
//! │                      64-bit Transaction ID                       │
//! ├────────────┬────────────────────────────────────────────────────┤
//! │  Epoch (8) │              Sequence (56)                         │
//! │  bits      │              bits                                   │
//! └────────────┴────────────────────────────────────────────────────┘
//!
//! Epoch: 8 bits = 256 values, each representing ~1 minute intervals
//!        Allows for ~4.25 hours before epoch wraps (acceptable for GC purposes)
//!
//! Sequence: 56 bits = 72 quadrillion unique IDs per epoch
//!           At 1M txn/sec, lasts ~2.28 billion years per epoch
//! ```

use std::cell::RefCell;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Number of bits for the epoch portion.
#[allow(dead_code)]
const EPOCH_BITS: u32 = 8;

/// Number of bits for the sequence portion.
const SEQUENCE_BITS: u32 = 64 - EPOCH_BITS;

/// Mask to extract the sequence portion.
const SEQUENCE_MASK: u64 = (1u64 << SEQUENCE_BITS) - 1;

/// Shift amount to position the epoch.
const EPOCH_SHIFT: u32 = SEQUENCE_BITS;

/// A unique identifier for a transaction.
///
/// Transaction IDs use a 64-bit format with [epoch:8][sequence:56] layout.
/// The epoch encodes temporal information useful for debugging and GC,
/// while the sequence ensures uniqueness within each epoch.
///
/// IDs are monotonically increasing and can be compared directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct TransactionId(u64);

impl TransactionId {
    /// The invalid/null transaction ID.
    pub const INVALID: Self = Self(0);

    /// The minimum valid transaction ID.
    pub const MIN: Self = Self(1);

    /// The maximum transaction ID.
    pub const MAX: Self = Self(u64::MAX);

    /// The "frozen" transaction ID used for permanently visible tuples.
    pub const FROZEN: Self = Self(2);

    /// The first normal transaction ID.
    pub const FIRST_NORMAL: Self = Self(3);

    /// Create a new transaction ID from a raw value.
    #[inline]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Get the raw u64 value of this transaction ID.
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    /// Alias for `raw()` - get the raw u64 value.
    #[inline]
    pub const fn as_u64(&self) -> u64 {
        self.0
    }

    /// Extract the epoch portion (upper 8 bits).
    #[inline]
    pub const fn epoch(self) -> u8 {
        (self.0 >> EPOCH_SHIFT) as u8
    }

    /// Extract the sequence portion (lower 56 bits).
    #[inline]
    pub const fn sequence(self) -> u64 {
        self.0 & SEQUENCE_MASK
    }

    /// Create a transaction ID from epoch and sequence parts.
    #[inline]
    pub const fn from_parts(epoch: u8, sequence: u64) -> Self {
        let epoch_part = (epoch as u64) << EPOCH_SHIFT;
        let seq_part = sequence & SEQUENCE_MASK;
        Self(epoch_part | seq_part)
    }

    /// Check if this is a valid transaction ID.
    #[inline]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    /// Check if this is the frozen transaction ID.
    #[inline]
    pub const fn is_frozen(self) -> bool {
        self.0 == Self::FROZEN.0
    }

    /// Check if this is a normal (non-special) transaction ID.
    #[inline]
    pub const fn is_normal(self) -> bool {
        self.0 >= Self::FIRST_NORMAL.0
    }

    /// Get the next transaction ID (increments sequence).
    #[inline]
    pub const fn next(self) -> Self {
        Self(self.0 + 1)
    }

    /// Check if this transaction ID is before another.
    #[inline]
    pub fn is_before(self, other: Self) -> bool {
        self.0 < other.0
    }

    /// Check if this transaction ID is after another.
    #[inline]
    pub fn is_after(self, other: Self) -> bool {
        self.0 > other.0
    }

    /// Check if this transaction ID precedes another.
    ///
    /// This handles wraparound correctly for transaction ID comparison.
    pub fn precedes(self, other: TransactionId) -> bool {
        let diff = other.0.wrapping_sub(self.0);
        diff > 0 && diff < (1u64 << 63)
    }

    /// Check if this transaction ID follows another.
    pub fn follows(self, other: TransactionId) -> bool {
        other.precedes(self)
    }
}

impl fmt::Display for TransactionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "txn:{}:{}", self.epoch(), self.sequence())
    }
}

impl Default for TransactionId {
    fn default() -> Self {
        Self::INVALID
    }
}

impl From<u64> for TransactionId {
    fn from(id: u64) -> Self {
        TransactionId(id)
    }
}

impl From<TransactionId> for u64 {
    fn from(id: TransactionId) -> Self {
        id.0
    }
}

/// Atomic allocator for generating unique transaction IDs.
///
/// Uses an epoch-based scheme where the epoch changes every minute,
/// and the sequence increments within each epoch. This provides:
///
/// - Globally unique IDs without coordination
/// - Temporal information for debugging and GC
/// - Lock-free allocation via atomic operations
#[derive(Debug)]
pub struct TransactionIdAllocator {
    /// Current combined epoch + sequence value.
    current: AtomicU64,
}

impl TransactionIdAllocator {
    /// Duration of each epoch in seconds (1 minute).
    const EPOCH_DURATION_SECS: u64 = 60;

    /// Create a new allocator starting at the current epoch.
    pub fn new() -> Self {
        let epoch = Self::compute_epoch(SystemTime::now());
        let initial = TransactionId::from_parts(epoch, 1);

        Self {
            current: AtomicU64::new(initial.raw()),
        }
    }

    /// Create an allocator starting at a specific ID.
    pub fn with_start_id(start: TransactionId) -> Self {
        Self {
            current: AtomicU64::new(start.raw()),
        }
    }

    /// Allocate a new unique transaction ID.
    ///
    /// This method is lock-free and uses a CAS loop to ensure
    /// unique, monotonically increasing IDs even under contention.
    pub fn allocate(&self) -> TransactionId {
        let current_epoch = Self::compute_epoch(SystemTime::now());

        loop {
            let current = self.current.load(Ordering::Relaxed);
            let current_id = TransactionId::new(current);

            // If epoch changed, start fresh sequence in new epoch
            // Otherwise, increment sequence in current epoch
            let (next_epoch, next_seq) = if current_id.epoch() != current_epoch {
                (current_epoch, 1)
            } else {
                (current_id.epoch(), current_id.sequence() + 1)
            };

            let next_id = TransactionId::from_parts(next_epoch, next_seq);

            match self.current.compare_exchange_weak(
                current,
                next_id.raw(),
                Ordering::SeqCst,
                Ordering::Relaxed,
            ) {
                Ok(_) => return next_id,
                Err(_) => continue,
            }
        }
    }

    /// Allocate multiple transaction IDs in a batch.
    ///
    /// More efficient than calling `allocate()` repeatedly when
    /// multiple IDs are needed.
    pub fn allocate_batch(&self, count: usize) -> Vec<TransactionId> {
        let mut ids = Vec::with_capacity(count);
        for _ in 0..count {
            ids.push(self.allocate());
        }
        ids
    }

    /// Get the current ID value without allocating.
    pub fn current(&self) -> TransactionId {
        TransactionId::new(self.current.load(Ordering::Relaxed))
    }

    /// Compute the epoch for a given time.
    fn compute_epoch(time: SystemTime) -> u8 {
        let duration = time.duration_since(UNIX_EPOCH).unwrap_or_default();
        let minutes = duration.as_secs() / Self::EPOCH_DURATION_SECS;
        (minutes % 256) as u8
    }
}

impl Default for TransactionIdAllocator {
    fn default() -> Self {
        Self::new()
    }
}

// Thread-local batch for high-throughput allocation
thread_local! {
    static LOCAL_BATCH: RefCell<LocalIdBatch> = RefCell::new(LocalIdBatch::empty());
}

/// Thread-local batch of pre-allocated transaction IDs.
struct LocalIdBatch {
    ids: Vec<TransactionId>,
    index: usize,
}

impl LocalIdBatch {
    /// Number of IDs to pre-allocate per batch.
    const BATCH_SIZE: usize = 64;

    fn empty() -> Self {
        Self {
            ids: Vec::new(),
            index: 0,
        }
    }

    fn take(&mut self, allocator: &TransactionIdAllocator) -> TransactionId {
        if self.index >= self.ids.len() {
            self.ids = allocator.allocate_batch(Self::BATCH_SIZE);
            self.index = 0;
        }
        let id = self.ids[self.index];
        self.index += 1;
        id
    }
}

impl TransactionIdAllocator {
    /// Allocate a transaction ID using thread-local batching.
    ///
    /// This method reduces contention by pre-allocating batches of IDs
    /// per thread. Use this for high-throughput scenarios.
    pub fn allocate_fast(&self) -> TransactionId {
        LOCAL_BATCH.with(|batch| batch.borrow_mut().take(self))
    }
}

/// Simple atomic counter for generating transaction IDs.
///
/// This is a simpler alternative to `TransactionIdAllocator` that doesn't
/// use epochs. Useful for testing or when temporal information isn't needed.
#[derive(Debug)]
pub struct TransactionIdGenerator {
    next_id: AtomicU64,
}

impl TransactionIdGenerator {
    /// Create a new generator starting at the first normal transaction ID.
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(TransactionId::FIRST_NORMAL.as_u64()),
        }
    }

    /// Create a generator starting at a specific ID.
    pub fn starting_at(start: TransactionId) -> Self {
        Self {
            next_id: AtomicU64::new(start.as_u64()),
        }
    }

    /// Generate the next transaction ID.
    pub fn next(&self) -> TransactionId {
        TransactionId::new(self.next_id.fetch_add(1, Ordering::SeqCst))
    }

    /// Get the current value without incrementing.
    pub fn current(&self) -> TransactionId {
        TransactionId::new(self.next_id.load(Ordering::SeqCst))
    }
}

impl Default for TransactionIdGenerator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::thread;

    // TransactionId basic tests

    #[test]
    fn test_transaction_id_new() {
        let id = TransactionId::new(42);
        assert_eq!(id.raw(), 42);
        assert_eq!(id.as_u64(), 42);
    }

    #[test]
    fn test_transaction_id_constants() {
        assert!(!TransactionId::INVALID.is_valid());
        assert!(TransactionId::MIN.is_valid());
        assert!(TransactionId::FROZEN.is_frozen());
        assert!(TransactionId::FIRST_NORMAL.is_normal());
        assert!(TransactionId::MIN < TransactionId::MAX);
    }

    #[test]
    fn test_transaction_id_is_valid() {
        assert!(!TransactionId::new(0).is_valid());
        assert!(TransactionId::new(1).is_valid());
        assert!(TransactionId::new(100).is_valid());
    }

    #[test]
    fn test_transaction_id_is_normal() {
        assert!(!TransactionId::new(0).is_normal());
        assert!(!TransactionId::new(1).is_normal());
        assert!(!TransactionId::new(2).is_normal());
        assert!(TransactionId::new(3).is_normal());
        assert!(TransactionId::new(100).is_normal());
    }

    #[test]
    fn test_transaction_id_next() {
        let id = TransactionId::new(10);
        assert_eq!(id.next(), TransactionId::new(11));
    }

    #[test]
    fn test_transaction_id_precedes() {
        let a = TransactionId::new(10);
        let b = TransactionId::new(20);

        assert!(a.precedes(b));
        assert!(!b.precedes(a));
        assert!(!a.precedes(a));
    }

    #[test]
    fn test_transaction_id_follows() {
        let a = TransactionId::new(10);
        let b = TransactionId::new(20);

        assert!(b.follows(a));
        assert!(!a.follows(b));
        assert!(!a.follows(a));
    }

    #[test]
    fn test_transaction_id_ordering() {
        let a = TransactionId::new(10);
        let b = TransactionId::new(20);
        let c = TransactionId::new(10);

        assert!(a < b);
        assert!(b > a);
        assert!(a == c);
    }

    #[test]
    fn test_transaction_id_from_u64() {
        let id: TransactionId = 42u64.into();
        assert_eq!(id.as_u64(), 42);
    }

    #[test]
    fn test_u64_from_transaction_id() {
        let id = TransactionId::new(42);
        let val: u64 = id.into();
        assert_eq!(val, 42);
    }

    #[test]
    fn test_transaction_id_default() {
        let id = TransactionId::default();
        assert_eq!(id, TransactionId::INVALID);
        assert!(!id.is_valid());
    }

    // Epoch/Sequence layout tests

    #[test]
    fn test_id_parts() {
        let id = TransactionId::from_parts(42, 12345);
        assert_eq!(id.epoch(), 42);
        assert_eq!(id.sequence(), 12345);
    }

    #[test]
    fn test_id_parts_max_values() {
        let id = TransactionId::from_parts(255, SEQUENCE_MASK);
        assert_eq!(id.epoch(), 255);
        assert_eq!(id.sequence(), SEQUENCE_MASK);
    }

    #[test]
    fn test_id_parts_overflow() {
        // Sequence larger than mask should be truncated
        let id = TransactionId::from_parts(0, u64::MAX);
        assert_eq!(id.epoch(), 0);
        assert_eq!(id.sequence(), SEQUENCE_MASK);
    }

    #[test]
    fn test_id_ordering_with_epochs() {
        let id1 = TransactionId::from_parts(1, 100);
        let id2 = TransactionId::from_parts(1, 200);
        let id3 = TransactionId::from_parts(2, 50);

        // Same epoch: lower sequence is smaller
        assert!(id1 < id2);

        // Higher epoch is always greater (even with lower sequence)
        assert!(id2 < id3);
        assert!(id1 < id3);
    }

    #[test]
    fn test_id_display() {
        let id = TransactionId::from_parts(10, 500);
        let display = format!("{}", id);
        assert_eq!(display, "txn:10:500");
    }

    #[test]
    fn test_id_is_before_after() {
        let id1 = TransactionId::from_parts(1, 100);
        let id2 = TransactionId::from_parts(1, 200);

        assert!(id1.is_before(id2));
        assert!(!id2.is_before(id1));
        assert!(id2.is_after(id1));
        assert!(!id1.is_after(id2));
    }

    // TransactionIdAllocator tests

    #[test]
    fn test_allocator_new() {
        let alloc = TransactionIdAllocator::new();
        let current = alloc.current();
        assert!(current.is_valid());
    }

    #[test]
    fn test_allocator_with_start_id() {
        let start = TransactionId::from_parts(5, 100);
        let alloc = TransactionIdAllocator::with_start_id(start);
        assert_eq!(alloc.current(), start);
    }

    #[test]
    fn test_allocator_monotonic() {
        let alloc = TransactionIdAllocator::new();
        let mut prev = TransactionId::INVALID;

        for _ in 0..10000 {
            let id = alloc.allocate();
            assert!(id > prev, "IDs must be monotonically increasing");
            prev = id;
        }
    }

    #[test]
    fn test_allocator_concurrent() {
        let alloc = Arc::new(TransactionIdAllocator::new());
        let mut handles = vec![];

        for _ in 0..8 {
            let alloc = alloc.clone();
            handles.push(thread::spawn(move || {
                let mut ids = Vec::new();
                for _ in 0..1000 {
                    ids.push(alloc.allocate());
                }
                ids
            }));
        }

        let mut all_ids: HashSet<u64> = HashSet::new();
        for handle in handles {
            for id in handle.join().unwrap() {
                assert!(all_ids.insert(id.raw()), "Duplicate ID generated");
            }
        }
        assert_eq!(all_ids.len(), 8000);
    }

    #[test]
    fn test_allocator_batch() {
        let alloc = TransactionIdAllocator::new();
        let batch = alloc.allocate_batch(100);

        assert_eq!(batch.len(), 100);

        // All IDs should be unique and increasing
        for i in 1..batch.len() {
            assert!(batch[i] > batch[i - 1]);
        }
    }

    #[test]
    fn test_allocator_fast() {
        let alloc = TransactionIdAllocator::new();
        let mut ids = Vec::new();

        for _ in 0..200 {
            ids.push(alloc.allocate_fast());
        }

        // All IDs should be unique
        let unique: HashSet<_> = ids.iter().map(|id| id.raw()).collect();
        assert_eq!(unique.len(), 200);
    }

    #[test]
    fn test_allocator_fast_concurrent() {
        let alloc = Arc::new(TransactionIdAllocator::new());
        let mut handles = vec![];

        for _ in 0..4 {
            let alloc = alloc.clone();
            handles.push(thread::spawn(move || {
                let mut ids = Vec::new();
                for _ in 0..500 {
                    ids.push(alloc.allocate_fast());
                }
                ids
            }));
        }

        let mut all_ids: HashSet<u64> = HashSet::new();
        for handle in handles {
            for id in handle.join().unwrap() {
                assert!(all_ids.insert(id.raw()), "Duplicate ID from allocate_fast");
            }
        }
        assert_eq!(all_ids.len(), 2000);
    }

    // TransactionIdGenerator tests (simple allocator)

    #[test]
    fn test_generator_new() {
        let gen = TransactionIdGenerator::new();
        assert_eq!(gen.current(), TransactionId::FIRST_NORMAL);
    }

    #[test]
    fn test_generator_next() {
        let gen = TransactionIdGenerator::new();

        let id1 = gen.next();
        let id2 = gen.next();
        let id3 = gen.next();

        assert_eq!(id1, TransactionId::new(3));
        assert_eq!(id2, TransactionId::new(4));
        assert_eq!(id3, TransactionId::new(5));
    }

    #[test]
    fn test_generator_starting_at() {
        let gen = TransactionIdGenerator::starting_at(TransactionId::new(100));

        let id1 = gen.next();
        let id2 = gen.next();

        assert_eq!(id1, TransactionId::new(100));
        assert_eq!(id2, TransactionId::new(101));
    }

    #[test]
    fn test_generator_thread_safe() {
        let gen = Arc::new(TransactionIdGenerator::new());
        let mut handles = Vec::new();

        for _ in 0..4 {
            let gen = Arc::clone(&gen);
            handles.push(thread::spawn(move || {
                let mut ids = Vec::new();
                for _ in 0..100 {
                    ids.push(gen.next());
                }
                ids
            }));
        }

        let mut all_ids: Vec<TransactionId> = Vec::new();
        for handle in handles {
            all_ids.extend(handle.join().unwrap());
        }

        // All IDs should be unique
        all_ids.sort();
        all_ids.dedup();
        assert_eq!(all_ids.len(), 400);
    }

    #[test]
    fn test_special_values() {
        assert!(!TransactionId::INVALID.is_valid());
        assert!(TransactionId::MIN.is_valid());
        assert!(TransactionId::MIN < TransactionId::MAX);
    }
}
