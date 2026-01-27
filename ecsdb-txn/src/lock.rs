//! Lock types and lock table for transaction isolation.
//!
//! This module provides the lock primitives used to implement
//! transaction isolation levels.

use std::collections::HashMap;

use crate::error::{TxnError, TxnResult};
use crate::id::TransactionId;

/// Lock modes for transaction locking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockMode {
    /// Shared lock (allows concurrent readers).
    Shared,
    /// Exclusive lock (no concurrent access).
    Exclusive,
    /// Update lock (shared that can upgrade to exclusive).
    Update,
}

impl LockMode {
    /// Check if this lock mode conflicts with another.
    pub fn conflicts_with(&self, other: LockMode) -> bool {
        !matches!(
            (self, other),
            (LockMode::Shared, LockMode::Shared)
                | (LockMode::Shared, LockMode::Update)
                | (LockMode::Update, LockMode::Shared)
        )
    }

    /// Check if this lock mode can be upgraded to another.
    pub fn can_upgrade_to(&self, target: LockMode) -> bool {
        matches!(
            (self, target),
            (LockMode::Shared, LockMode::Update)
                | (LockMode::Shared, LockMode::Exclusive)
                | (LockMode::Update, LockMode::Exclusive)
        )
    }
}

/// A lock request from a transaction.
#[derive(Debug, Clone)]
pub struct LockRequest {
    /// The transaction requesting the lock.
    pub txn_id: TransactionId,
    /// The requested lock mode.
    pub mode: LockMode,
    /// Whether this request is granted.
    pub granted: bool,
}

impl LockRequest {
    /// Create a new lock request.
    pub fn new(txn_id: TransactionId, mode: LockMode) -> Self {
        Self {
            txn_id,
            mode,
            granted: false,
        }
    }

    /// Create a granted lock request.
    pub fn granted(txn_id: TransactionId, mode: LockMode) -> Self {
        Self {
            txn_id,
            mode,
            granted: true,
        }
    }
}

/// A lock entry for a resource.
#[derive(Debug, Clone, Default)]
pub struct LockEntry {
    /// Currently granted locks.
    pub granted: Vec<LockRequest>,
    /// Waiting lock requests.
    pub waiting: Vec<LockRequest>,
}

impl LockEntry {
    /// Create a new empty lock entry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Check if any exclusive lock is held.
    pub fn has_exclusive(&self) -> bool {
        self.granted
            .iter()
            .any(|r| r.mode == LockMode::Exclusive)
    }

    /// Get the holder of an exclusive lock, if any.
    pub fn exclusive_holder(&self) -> Option<TransactionId> {
        self.granted
            .iter()
            .find(|r| r.mode == LockMode::Exclusive)
            .map(|r| r.txn_id)
    }

    /// Check if a transaction holds any lock on this resource.
    pub fn is_held_by(&self, txn_id: TransactionId) -> bool {
        self.granted.iter().any(|r| r.txn_id == txn_id)
    }

    /// Get the lock mode held by a transaction, if any.
    pub fn mode_held_by(&self, txn_id: TransactionId) -> Option<LockMode> {
        self.granted
            .iter()
            .find(|r| r.txn_id == txn_id)
            .map(|r| r.mode)
    }
}

/// Lock table for managing locks on resources.
///
/// This is a stub implementation that will be expanded in future tickets.
#[derive(Debug, Default)]
pub struct LockTable {
    /// Locks by resource key.
    locks: HashMap<String, LockEntry>,
}

impl LockTable {
    /// Create a new lock table.
    pub fn new() -> Self {
        Self {
            locks: HashMap::new(),
        }
    }

    /// Try to acquire a lock on a resource.
    ///
    /// Returns Ok(true) if lock was granted immediately,
    /// Ok(false) if lock request was queued,
    /// Err if there was a conflict.
    pub fn try_lock(
        &mut self,
        resource: &str,
        txn_id: TransactionId,
        mode: LockMode,
    ) -> TxnResult<bool> {
        let entry = self.locks.entry(resource.to_string()).or_default();

        // Check if we already hold this or a stronger lock
        if let Some(held_mode) = entry.mode_held_by(txn_id) {
            if held_mode == mode || !held_mode.can_upgrade_to(mode) {
                return Ok(true); // Already have sufficient lock
            }
            // Would need upgrade - check for conflicts
        }

        // Check for conflicts with existing locks
        for granted in &entry.granted {
            if granted.txn_id != txn_id && mode.conflicts_with(granted.mode) {
                return Err(TxnError::LockConflict {
                    holder: granted.txn_id,
                    resource: resource.to_string(),
                });
            }
        }

        // Grant the lock
        entry.granted.push(LockRequest::granted(txn_id, mode));
        Ok(true)
    }

    /// Release a lock on a resource.
    pub fn unlock(&mut self, resource: &str, txn_id: TransactionId) -> bool {
        if let Some(entry) = self.locks.get_mut(resource) {
            let len_before = entry.granted.len();
            entry.granted.retain(|r| r.txn_id != txn_id);
            return entry.granted.len() < len_before;
        }
        false
    }

    /// Release all locks held by a transaction.
    pub fn release_all(&mut self, txn_id: TransactionId) {
        for entry in self.locks.values_mut() {
            entry.granted.retain(|r| r.txn_id != txn_id);
            entry.waiting.retain(|r| r.txn_id != txn_id);
        }
        // Clean up empty entries
        self.locks.retain(|_, entry| !entry.granted.is_empty() || !entry.waiting.is_empty());
    }

    /// Get the number of locks currently in the table.
    pub fn lock_count(&self) -> usize {
        self.locks.values().map(|e| e.granted.len()).sum()
    }

    /// Check if a resource is locked.
    pub fn is_locked(&self, resource: &str) -> bool {
        self.locks
            .get(resource)
            .is_some_and(|e| !e.granted.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lock_mode_conflicts() {
        assert!(!LockMode::Shared.conflicts_with(LockMode::Shared));
        assert!(LockMode::Shared.conflicts_with(LockMode::Exclusive));
        assert!(LockMode::Exclusive.conflicts_with(LockMode::Shared));
        assert!(LockMode::Exclusive.conflicts_with(LockMode::Exclusive));
        assert!(!LockMode::Update.conflicts_with(LockMode::Shared));
        assert!(LockMode::Update.conflicts_with(LockMode::Exclusive));
    }

    #[test]
    fn test_lock_mode_can_upgrade() {
        assert!(LockMode::Shared.can_upgrade_to(LockMode::Update));
        assert!(LockMode::Shared.can_upgrade_to(LockMode::Exclusive));
        assert!(LockMode::Update.can_upgrade_to(LockMode::Exclusive));
        assert!(!LockMode::Exclusive.can_upgrade_to(LockMode::Shared));
    }

    #[test]
    fn test_lock_request_new() {
        let req = LockRequest::new(TransactionId::new(5), LockMode::Shared);
        assert_eq!(req.txn_id, TransactionId::new(5));
        assert_eq!(req.mode, LockMode::Shared);
        assert!(!req.granted);
    }

    #[test]
    fn test_lock_request_granted() {
        let req = LockRequest::granted(TransactionId::new(5), LockMode::Exclusive);
        assert!(req.granted);
    }

    #[test]
    fn test_lock_entry_new() {
        let entry = LockEntry::new();
        assert!(entry.granted.is_empty());
        assert!(entry.waiting.is_empty());
    }

    #[test]
    fn test_lock_entry_has_exclusive() {
        let mut entry = LockEntry::new();
        assert!(!entry.has_exclusive());

        entry.granted.push(LockRequest::granted(TransactionId::new(5), LockMode::Exclusive));
        assert!(entry.has_exclusive());
    }

    #[test]
    fn test_lock_table_try_lock_success() {
        let mut table = LockTable::new();
        let result = table.try_lock("resource1", TransactionId::new(5), LockMode::Shared);
        assert!(result.unwrap());
        assert!(table.is_locked("resource1"));
    }

    #[test]
    fn test_lock_table_shared_compatible() {
        let mut table = LockTable::new();
        table.try_lock("resource1", TransactionId::new(5), LockMode::Shared).unwrap();
        let result = table.try_lock("resource1", TransactionId::new(6), LockMode::Shared);
        assert!(result.unwrap());
    }

    #[test]
    fn test_lock_table_exclusive_conflict() {
        let mut table = LockTable::new();
        table.try_lock("resource1", TransactionId::new(5), LockMode::Exclusive).unwrap();
        let result = table.try_lock("resource1", TransactionId::new(6), LockMode::Shared);
        assert!(result.is_err());
    }

    #[test]
    fn test_lock_table_unlock() {
        let mut table = LockTable::new();
        table.try_lock("resource1", TransactionId::new(5), LockMode::Exclusive).unwrap();
        assert!(table.is_locked("resource1"));

        table.unlock("resource1", TransactionId::new(5));
        assert!(!table.is_locked("resource1"));
    }

    #[test]
    fn test_lock_table_release_all() {
        let mut table = LockTable::new();
        table.try_lock("r1", TransactionId::new(5), LockMode::Shared).unwrap();
        table.try_lock("r2", TransactionId::new(5), LockMode::Exclusive).unwrap();
        table.try_lock("r3", TransactionId::new(6), LockMode::Shared).unwrap();

        table.release_all(TransactionId::new(5));

        assert!(!table.is_locked("r1"));
        assert!(!table.is_locked("r2"));
        assert!(table.is_locked("r3"));
    }

    #[test]
    fn test_lock_table_reacquire_same_lock() {
        let mut table = LockTable::new();
        table.try_lock("r1", TransactionId::new(5), LockMode::Shared).unwrap();
        // Reacquiring same lock should succeed
        let result = table.try_lock("r1", TransactionId::new(5), LockMode::Shared);
        assert!(result.unwrap());
    }

    #[test]
    fn test_lock_table_lock_count() {
        let mut table = LockTable::new();
        assert_eq!(table.lock_count(), 0);

        table.try_lock("r1", TransactionId::new(5), LockMode::Shared).unwrap();
        table.try_lock("r2", TransactionId::new(5), LockMode::Shared).unwrap();
        assert_eq!(table.lock_count(), 2);
    }
}
