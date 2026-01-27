//! Transaction state types.
//!
//! This module defines the core transaction state machine and the
//! `Transaction` type that tracks a transaction's lifecycle.

use crate::id::TransactionId;
use crate::snapshot::Snapshot;

/// The state of a transaction in its lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionState {
    /// Transaction is active and can perform operations.
    Active,
    /// Transaction is preparing to commit (two-phase commit).
    Preparing,
    /// Transaction has successfully committed.
    Committed,
    /// Transaction has been aborted.
    Aborted,
}

impl TransactionState {
    /// Check if the transaction is still active.
    pub fn is_active(&self) -> bool {
        matches!(self, TransactionState::Active)
    }

    /// Check if the transaction has ended (committed or aborted).
    pub fn is_ended(&self) -> bool {
        matches!(self, TransactionState::Committed | TransactionState::Aborted)
    }

    /// Check if the transaction is committed.
    pub fn is_committed(&self) -> bool {
        matches!(self, TransactionState::Committed)
    }

    /// Check if the transaction is aborted.
    pub fn is_aborted(&self) -> bool {
        matches!(self, TransactionState::Aborted)
    }
}

/// Isolation level for a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IsolationLevel {
    /// Read committed: sees only committed data at statement start.
    ReadCommitted,
    /// Repeatable read: sees snapshot from transaction start.
    #[default]
    RepeatableRead,
    /// Serializable: full serializability via SSI.
    Serializable,
}

/// A transaction with its associated state and metadata.
#[derive(Debug)]
pub struct Transaction {
    /// Unique identifier for this transaction.
    id: TransactionId,
    /// Current state of the transaction.
    state: TransactionState,
    /// Snapshot for visibility checks.
    snapshot: Option<Snapshot>,
    /// Isolation level.
    isolation_level: IsolationLevel,
    /// Whether this is a read-only transaction.
    read_only: bool,
}

impl Transaction {
    /// Create a new active transaction.
    pub fn new(id: TransactionId) -> Self {
        Self {
            id,
            state: TransactionState::Active,
            snapshot: None,
            isolation_level: IsolationLevel::default(),
            read_only: false,
        }
    }

    /// Create a new transaction with a specific isolation level.
    pub fn with_isolation(id: TransactionId, isolation_level: IsolationLevel) -> Self {
        Self {
            id,
            state: TransactionState::Active,
            snapshot: None,
            isolation_level,
            read_only: false,
        }
    }

    /// Create a read-only transaction.
    pub fn read_only(id: TransactionId) -> Self {
        Self {
            id,
            state: TransactionState::Active,
            snapshot: None,
            isolation_level: IsolationLevel::default(),
            read_only: true,
        }
    }

    /// Get the transaction ID.
    pub fn id(&self) -> TransactionId {
        self.id
    }

    /// Get the current state.
    pub fn state(&self) -> TransactionState {
        self.state
    }

    /// Get the isolation level.
    pub fn isolation_level(&self) -> IsolationLevel {
        self.isolation_level
    }

    /// Check if this is a read-only transaction.
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Get the snapshot, if any.
    pub fn snapshot(&self) -> Option<&Snapshot> {
        self.snapshot.as_ref()
    }

    /// Set the snapshot for this transaction.
    pub fn set_snapshot(&mut self, snapshot: Snapshot) {
        self.snapshot = Some(snapshot);
    }

    /// Transition to committed state.
    pub fn commit(&mut self) -> bool {
        if self.state == TransactionState::Active {
            self.state = TransactionState::Committed;
            true
        } else {
            false
        }
    }

    /// Transition to aborted state.
    pub fn abort(&mut self) -> bool {
        if self.state == TransactionState::Active {
            self.state = TransactionState::Aborted;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_transaction_state_is_active() {
        assert!(TransactionState::Active.is_active());
        assert!(!TransactionState::Committed.is_active());
        assert!(!TransactionState::Aborted.is_active());
    }

    #[test]
    fn test_transaction_state_is_ended() {
        assert!(!TransactionState::Active.is_ended());
        assert!(TransactionState::Committed.is_ended());
        assert!(TransactionState::Aborted.is_ended());
    }

    #[test]
    fn test_transaction_new() {
        let txn = Transaction::new(TransactionId::new(42));
        assert_eq!(txn.id(), TransactionId::new(42));
        assert!(txn.state().is_active());
        assert!(!txn.is_read_only());
    }

    #[test]
    fn test_transaction_commit() {
        let mut txn = Transaction::new(TransactionId::new(1));
        assert!(txn.commit());
        assert!(txn.state().is_committed());
        assert!(!txn.commit()); // Can't commit twice
    }

    #[test]
    fn test_transaction_abort() {
        let mut txn = Transaction::new(TransactionId::new(1));
        assert!(txn.abort());
        assert!(txn.state().is_aborted());
        assert!(!txn.abort()); // Can't abort twice
    }

    #[test]
    fn test_transaction_read_only() {
        let txn = Transaction::read_only(TransactionId::new(1));
        assert!(txn.is_read_only());
    }

    #[test]
    fn test_isolation_level_default() {
        assert_eq!(IsolationLevel::default(), IsolationLevel::RepeatableRead);
    }
}
