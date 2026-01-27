//! Transaction ID types.
//!
//! This module defines the `TransactionId` type used to uniquely identify
//! transactions throughout their lifecycle.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

/// A unique identifier for a transaction.
///
/// Transaction IDs are monotonically increasing 64-bit integers assigned
/// when a transaction begins. The ID remains constant throughout the
/// transaction's lifetime and is used for:
///
/// - Visibility checks (comparing xmin/xmax)
/// - Lock ownership tracking
/// - Deadlock detection
/// - Logging and debugging
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TransactionId(u64);

impl TransactionId {
    /// The invalid/null transaction ID.
    pub const INVALID: TransactionId = TransactionId(0);

    /// The minimum valid transaction ID.
    pub const MIN_VALID: TransactionId = TransactionId(1);

    /// The "frozen" transaction ID used for permanently visible tuples.
    pub const FROZEN: TransactionId = TransactionId(2);

    /// The first normal transaction ID.
    pub const FIRST_NORMAL: TransactionId = TransactionId(3);

    /// Create a new transaction ID from a raw value.
    pub const fn new(id: u64) -> Self {
        TransactionId(id)
    }

    /// Get the raw u64 value of this transaction ID.
    pub const fn as_u64(&self) -> u64 {
        self.0
    }

    /// Check if this is a valid transaction ID.
    pub const fn is_valid(&self) -> bool {
        self.0 > 0
    }

    /// Check if this is the frozen transaction ID.
    pub const fn is_frozen(&self) -> bool {
        self.0 == Self::FROZEN.0
    }

    /// Check if this is a normal (non-special) transaction ID.
    pub const fn is_normal(&self) -> bool {
        self.0 >= Self::FIRST_NORMAL.0
    }

    /// Get the next transaction ID.
    pub const fn next(&self) -> Self {
        TransactionId(self.0 + 1)
    }

    /// Check if this transaction ID precedes another.
    ///
    /// This handles wraparound correctly for transaction ID comparison.
    pub fn precedes(&self, other: TransactionId) -> bool {
        let diff = other.0.wrapping_sub(self.0);
        diff > 0 && diff < (1u64 << 63)
    }

    /// Check if this transaction ID follows another.
    pub fn follows(&self, other: TransactionId) -> bool {
        other.precedes(*self)
    }
}

impl fmt::Display for TransactionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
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

/// Atomic counter for generating transaction IDs.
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

    #[test]
    fn test_transaction_id_new() {
        let id = TransactionId::new(42);
        assert_eq!(id.as_u64(), 42);
    }

    #[test]
    fn test_transaction_id_constants() {
        assert!(!TransactionId::INVALID.is_valid());
        assert!(TransactionId::MIN_VALID.is_valid());
        assert!(TransactionId::FROZEN.is_frozen());
        assert!(TransactionId::FIRST_NORMAL.is_normal());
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
    fn test_transaction_id_display() {
        let id = TransactionId::new(12345);
        assert_eq!(format!("{}", id), "12345");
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
    fn test_transaction_id_ordering() {
        let a = TransactionId::new(10);
        let b = TransactionId::new(20);
        let c = TransactionId::new(10);

        assert!(a < b);
        assert!(b > a);
        assert!(a == c);
    }

    #[test]
    fn test_transaction_id_generator_new() {
        let gen = TransactionIdGenerator::new();
        assert_eq!(gen.current(), TransactionId::FIRST_NORMAL);
    }

    #[test]
    fn test_transaction_id_generator_next() {
        let gen = TransactionIdGenerator::new();

        let id1 = gen.next();
        let id2 = gen.next();
        let id3 = gen.next();

        assert_eq!(id1, TransactionId::new(3));
        assert_eq!(id2, TransactionId::new(4));
        assert_eq!(id3, TransactionId::new(5));
    }

    #[test]
    fn test_transaction_id_generator_starting_at() {
        let gen = TransactionIdGenerator::starting_at(TransactionId::new(100));

        let id1 = gen.next();
        let id2 = gen.next();

        assert_eq!(id1, TransactionId::new(100));
        assert_eq!(id2, TransactionId::new(101));
    }

    #[test]
    fn test_transaction_id_generator_thread_safe() {
        use std::sync::Arc;
        use std::thread;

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
}
