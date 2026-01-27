//! Error types for transaction operations.
//!
//! This module defines all error types that can occur during transaction
//! processing, including lock conflicts, deadlocks, serialization failures,
//! and visibility issues.

use thiserror::Error;

use crate::id::TransactionId;

/// Errors that can occur during transaction operations.
#[derive(Debug, Error)]
pub enum TxnError {
    /// Transaction was not found in the transaction table.
    #[error("Transaction {0} not found")]
    TransactionNotFound(TransactionId),

    /// Attempted to modify a transaction that has already committed.
    #[error("Transaction {0} already committed")]
    AlreadyCommitted(TransactionId),

    /// Attempted to modify a transaction that has already aborted.
    #[error("Transaction {0} already aborted")]
    AlreadyAborted(TransactionId),

    /// Attempted an operation on a transaction that is not active.
    #[error("Transaction {0} is not active")]
    NotActive(TransactionId),

    /// Lock conflict occurred with another transaction.
    #[error("Lock conflict: transaction {holder} holds lock on {resource}")]
    LockConflict {
        /// The transaction holding the conflicting lock.
        holder: TransactionId,
        /// The resource that is locked.
        resource: String,
    },

    /// Deadlock was detected involving the specified transaction.
    #[error("Deadlock detected involving transaction {0}")]
    DeadlockDetected(TransactionId),

    /// Lock acquisition timed out.
    #[error("Lock wait timeout after {0}ms")]
    LockTimeout(u64),

    /// Serialization failure under SSI.
    #[error("Serialization failure: {0}")]
    SerializationFailure(String),

    /// Write-write conflict between concurrent transactions.
    #[error("Write-write conflict on entity {0}")]
    WriteWriteConflict(uuid::Uuid),

    /// Version is not visible to the requesting transaction.
    #[error("Version not visible to transaction {0}")]
    VersionNotVisible(TransactionId),

    /// Transaction exceeded maximum lock count and needs escalation.
    #[error("Transaction {0} exceeded maximum lock count")]
    LockEscalationRequired(TransactionId),

    /// WAL write operation failed.
    #[error("WAL write failed: {0}")]
    WalError(String),

    /// Internal error that should not occur under normal operation.
    #[error("Internal error: {0}")]
    Internal(String),
}

/// Result type for transaction operations.
pub type TxnResult<T> = Result<T, TxnError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_display_transaction_not_found() {
        let err = TxnError::TransactionNotFound(TransactionId::new(42));
        assert!(err.to_string().contains("42"));
        assert!(err.to_string().contains("not found"));
    }

    #[test]
    fn test_error_display_already_committed() {
        let err = TxnError::AlreadyCommitted(TransactionId::new(100));
        assert!(err.to_string().contains("100"));
        assert!(err.to_string().contains("committed"));
    }

    #[test]
    fn test_error_display_lock_conflict() {
        let err = TxnError::LockConflict {
            holder: TransactionId::new(5),
            resource: "entity:abc123".to_string(),
        };
        let msg = err.to_string();
        assert!(msg.contains("5"));
        assert!(msg.contains("entity:abc123"));
    }

    #[test]
    fn test_error_display_deadlock() {
        let err = TxnError::DeadlockDetected(TransactionId::new(7));
        assert!(err.to_string().contains("Deadlock"));
        assert!(err.to_string().contains("7"));
    }

    #[test]
    fn test_error_display_lock_timeout() {
        let err = TxnError::LockTimeout(30000);
        assert!(err.to_string().contains("30000"));
        assert!(err.to_string().contains("timeout"));
    }

    #[test]
    fn test_error_display_serialization_failure() {
        let err = TxnError::SerializationFailure("rw-conflict detected".to_string());
        assert!(err.to_string().contains("rw-conflict"));
    }

    #[test]
    fn test_error_display_write_write_conflict() {
        let entity_id = uuid::Uuid::new_v4();
        let err = TxnError::WriteWriteConflict(entity_id);
        assert!(err.to_string().contains(&entity_id.to_string()));
    }

    #[test]
    fn test_txn_result_ok() {
        let result: TxnResult<i32> = Ok(42);
        assert_eq!(result.unwrap(), 42);
    }

    #[test]
    fn test_txn_result_err() {
        let result: TxnResult<i32> = Err(TxnError::Internal("test".to_string()));
        assert!(result.is_err());
    }
}
