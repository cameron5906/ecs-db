//! Error types for ECSdb operations.
//!
//! This module provides the [`EcsDbError`] enum for comprehensive error handling
//! across the database system, along with a convenience [`Result`] type alias.
//!
//! # Error Categories
//!
//! Errors are organized by subsystem:
//! - **Storage**: I/O, page, and buffer pool errors
//! - **Entity**: Entity lifecycle errors
//! - **Edge**: Relationship errors
//! - **Transaction**: MVCC and locking errors
//! - **Query**: Parsing and execution errors
//! - **Serialization**: Encoding/decoding errors
//! - **Configuration**: Settings errors
//! - **WAL**: Write-ahead log errors
//! - **Internal**: System errors
//!
//! # Example
//!
//! ```
//! use ecsdb_core::error::{EcsDbError, Result};
//!
//! fn find_entity(id: &str) -> Result<()> {
//!     Err(EcsDbError::EntityNotFound(id.to_string()))
//! }
//!
//! let err = find_entity("entity-123").unwrap_err();
//! assert_eq!(err.error_code(), "NOT_FOUND");
//! assert!(!err.is_retriable());
//! ```

use std::io;

use thiserror::Error;

/// Primary error type for all ECSdb operations.
///
/// This enum covers all error conditions that can occur during database
/// operations. Each variant includes enough context for debugging and
/// user-facing error messages.
#[derive(Error, Debug)]
pub enum EcsDbError {
    // =========================================================================
    // Storage errors
    // =========================================================================
    /// An I/O error occurred during a storage operation.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    /// The requested page was not found in storage.
    #[error("Page not found: page_id={0}")]
    PageNotFound(u64),

    /// A page failed integrity checks and appears corrupted.
    #[error("Page corrupted: page_id={page_id}, reason={reason}")]
    PageCorrupted {
        /// The ID of the corrupted page.
        page_id: u64,
        /// Description of the corruption.
        reason: String,
    },

    /// A checksum verification failed.
    #[error("Checksum mismatch: expected={expected}, actual={actual}")]
    ChecksumMismatch {
        /// The expected checksum value.
        expected: u32,
        /// The actual checksum value found.
        actual: u32,
    },

    /// The buffer pool has no available frames.
    #[error("Buffer pool exhausted: {0} pages in use")]
    BufferPoolExhausted(usize),

    // =========================================================================
    // Entity errors
    // =========================================================================
    /// The requested entity does not exist.
    #[error("Entity not found: {0}")]
    EntityNotFound(String),

    /// An entity with this ID already exists.
    #[error("Entity already exists: {0}")]
    EntityAlreadyExists(String),

    /// The entity has been deleted.
    #[error("Entity deleted: {0}")]
    EntityDeleted(String),

    /// The entity ID is malformed or invalid.
    #[error("Invalid entity ID: {0}")]
    InvalidEntityId(String),

    // =========================================================================
    // Edge errors
    // =========================================================================
    /// The requested edge does not exist.
    #[error("Edge not found: parent={parent}, child={child}")]
    EdgeNotFound {
        /// The parent entity ID.
        parent: String,
        /// The child entity ID.
        child: String,
    },

    /// An edge between these entities already exists.
    #[error("Edge already exists: parent={parent}, child={child}")]
    EdgeAlreadyExists {
        /// The parent entity ID.
        parent: String,
        /// The child entity ID.
        child: String,
    },

    /// Creating this edge would introduce a cycle in the graph.
    #[error("Cycle detected: would create cycle through {0}")]
    CycleDetected(String),

    // =========================================================================
    // Transaction errors
    // =========================================================================
    /// The transaction was aborted.
    #[error("Transaction aborted: {0}")]
    TransactionAborted(String),

    /// A serialization conflict occurred (write-write conflict).
    #[error("Serialization conflict: {0}")]
    SerializationConflict(String),

    /// A deadlock was detected between transactions.
    #[error("Deadlock detected")]
    DeadlockDetected,

    /// A lock acquisition timed out.
    #[error("Lock timeout after {0}ms")]
    LockTimeout(u64),

    /// The specified transaction was not found.
    #[error("Transaction not found: {0}")]
    TransactionNotFound(u64),

    // =========================================================================
    // Query errors
    // =========================================================================
    /// The query has a syntax error.
    #[error("Query syntax error: {0}")]
    QuerySyntaxError(String),

    /// An error occurred during query execution.
    #[error("Query execution error: {0}")]
    QueryExecutionError(String),

    /// A predicate in the query is invalid.
    #[error("Invalid predicate: {0}")]
    InvalidPredicate(String),

    // =========================================================================
    // Serialization errors
    // =========================================================================
    /// Failed to serialize data.
    #[error("Serialization error: {0}")]
    Serialization(String),

    /// Failed to deserialize data.
    #[error("Deserialization error: {0}")]
    Deserialization(String),

    /// A JSON processing error occurred.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    // =========================================================================
    // Configuration errors
    // =========================================================================
    /// A general configuration error.
    #[error("Configuration error: {0}")]
    Configuration(String),

    /// A specific configuration value is invalid.
    #[error("Invalid configuration: {field}={value}, reason={reason}")]
    InvalidConfig {
        /// The configuration field name.
        field: String,
        /// The invalid value.
        value: String,
        /// Why the value is invalid.
        reason: String,
    },

    // =========================================================================
    // WAL errors
    // =========================================================================
    /// The write-ahead log is corrupted.
    #[error("WAL corrupted at LSN {0}")]
    WalCorrupted(u64),

    /// Failed to write to the WAL.
    #[error("WAL write failed: {0}")]
    WalWriteFailed(String),

    // =========================================================================
    // Internal errors
    // =========================================================================
    /// An internal error occurred.
    #[error("Internal error: {0}")]
    Internal(String),

    /// The requested feature is not implemented.
    #[error("Not implemented: {0}")]
    NotImplemented(String),

    /// A resource capacity limit was exceeded.
    #[error("Capacity exceeded: {resource} limit is {limit}, requested {requested}")]
    CapacityExceeded {
        /// The resource that was exhausted.
        resource: String,
        /// The maximum allowed value.
        limit: usize,
        /// The value that was requested.
        requested: usize,
    },
}

/// Convenience Result type for ECSdb operations.
///
/// This is equivalent to `std::result::Result<T, EcsDbError>`.
pub type Result<T> = std::result::Result<T, EcsDbError>;

impl EcsDbError {
    /// Returns `true` if this error is retriable.
    ///
    /// Retriable errors are transient conditions that may succeed if the
    /// operation is retried, such as lock contention or resource exhaustion.
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_core::error::EcsDbError;
    ///
    /// let err = EcsDbError::DeadlockDetected;
    /// assert!(err.is_retriable());
    ///
    /// let err = EcsDbError::EntityNotFound("id".to_string());
    /// assert!(!err.is_retriable());
    /// ```
    pub fn is_retriable(&self) -> bool {
        matches!(
            self,
            EcsDbError::SerializationConflict(_)
                | EcsDbError::DeadlockDetected
                | EcsDbError::LockTimeout(_)
                | EcsDbError::BufferPoolExhausted(_)
        )
    }

    /// Returns `true` if this error indicates data corruption.
    ///
    /// Corruption errors indicate that data integrity has been compromised
    /// and may require recovery procedures.
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_core::error::EcsDbError;
    ///
    /// let err = EcsDbError::ChecksumMismatch { expected: 123, actual: 456 };
    /// assert!(err.is_corruption());
    ///
    /// let err = EcsDbError::EntityNotFound("id".to_string());
    /// assert!(!err.is_corruption());
    /// ```
    pub fn is_corruption(&self) -> bool {
        matches!(
            self,
            EcsDbError::PageCorrupted { .. }
                | EcsDbError::ChecksumMismatch { .. }
                | EcsDbError::WalCorrupted(_)
        )
    }

    /// Returns an error code suitable for gRPC status.
    ///
    /// Maps ECSdb errors to standard gRPC status codes for use in the
    /// server's error responses.
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_core::error::EcsDbError;
    ///
    /// let err = EcsDbError::EntityNotFound("id".to_string());
    /// assert_eq!(err.error_code(), "NOT_FOUND");
    ///
    /// let err = EcsDbError::DeadlockDetected;
    /// assert_eq!(err.error_code(), "DEADLINE_EXCEEDED");
    /// ```
    pub fn error_code(&self) -> &'static str {
        match self {
            EcsDbError::EntityNotFound(_)
            | EcsDbError::EdgeNotFound { .. }
            | EcsDbError::PageNotFound(_)
            | EcsDbError::TransactionNotFound(_) => "NOT_FOUND",

            EcsDbError::EntityAlreadyExists(_) | EcsDbError::EdgeAlreadyExists { .. } => {
                "ALREADY_EXISTS"
            }

            EcsDbError::InvalidEntityId(_)
            | EcsDbError::InvalidPredicate(_)
            | EcsDbError::QuerySyntaxError(_)
            | EcsDbError::InvalidConfig { .. } => "INVALID_ARGUMENT",

            EcsDbError::TransactionAborted(_) | EcsDbError::SerializationConflict(_) => "ABORTED",

            EcsDbError::DeadlockDetected | EcsDbError::LockTimeout(_) => "DEADLINE_EXCEEDED",

            EcsDbError::NotImplemented(_) => "UNIMPLEMENTED",

            EcsDbError::CapacityExceeded { .. } | EcsDbError::BufferPoolExhausted(_) => {
                "RESOURCE_EXHAUSTED"
            }

            EcsDbError::Io(_)
            | EcsDbError::PageCorrupted { .. }
            | EcsDbError::ChecksumMismatch { .. }
            | EcsDbError::EntityDeleted(_)
            | EcsDbError::CycleDetected(_)
            | EcsDbError::QueryExecutionError(_)
            | EcsDbError::Serialization(_)
            | EcsDbError::Deserialization(_)
            | EcsDbError::Json(_)
            | EcsDbError::Configuration(_)
            | EcsDbError::WalCorrupted(_)
            | EcsDbError::WalWriteFailed(_)
            | EcsDbError::Internal(_) => "INTERNAL",
        }
    }
}

impl From<uuid::Error> for EcsDbError {
    fn from(err: uuid::Error) -> Self {
        EcsDbError::InvalidEntityId(err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_storage_errors_construct() {
        let _ = EcsDbError::Io(io::Error::new(io::ErrorKind::NotFound, "test"));
        let _ = EcsDbError::PageNotFound(42);
        let _ = EcsDbError::PageCorrupted {
            page_id: 1,
            reason: "bad header".to_string(),
        };
        let _ = EcsDbError::ChecksumMismatch {
            expected: 123,
            actual: 456,
        };
        let _ = EcsDbError::BufferPoolExhausted(100);
    }

    #[test]
    fn test_entity_errors_construct() {
        let _ = EcsDbError::EntityNotFound("entity-1".to_string());
        let _ = EcsDbError::EntityAlreadyExists("entity-2".to_string());
        let _ = EcsDbError::EntityDeleted("entity-3".to_string());
        let _ = EcsDbError::InvalidEntityId("bad-id".to_string());
    }

    #[test]
    fn test_edge_errors_construct() {
        let _ = EcsDbError::EdgeNotFound {
            parent: "p1".to_string(),
            child: "c1".to_string(),
        };
        let _ = EcsDbError::EdgeAlreadyExists {
            parent: "p2".to_string(),
            child: "c2".to_string(),
        };
        let _ = EcsDbError::CycleDetected("node-1".to_string());
    }

    #[test]
    fn test_transaction_errors_construct() {
        let _ = EcsDbError::TransactionAborted("conflict".to_string());
        let _ = EcsDbError::SerializationConflict("write-write".to_string());
        let _ = EcsDbError::DeadlockDetected;
        let _ = EcsDbError::LockTimeout(5000);
        let _ = EcsDbError::TransactionNotFound(123);
    }

    #[test]
    fn test_query_errors_construct() {
        let _ = EcsDbError::QuerySyntaxError("unexpected token".to_string());
        let _ = EcsDbError::QueryExecutionError("division by zero".to_string());
        let _ = EcsDbError::InvalidPredicate("unknown operator".to_string());
    }

    #[test]
    fn test_serialization_errors_construct() {
        let _ = EcsDbError::Serialization("encode failed".to_string());
        let _ = EcsDbError::Deserialization("decode failed".to_string());
    }

    #[test]
    fn test_config_errors_construct() {
        let _ = EcsDbError::Configuration("missing required field".to_string());
        let _ = EcsDbError::InvalidConfig {
            field: "buffer_size".to_string(),
            value: "-1".to_string(),
            reason: "must be positive".to_string(),
        };
    }

    #[test]
    fn test_wal_errors_construct() {
        let _ = EcsDbError::WalCorrupted(12345);
        let _ = EcsDbError::WalWriteFailed("disk full".to_string());
    }

    #[test]
    fn test_internal_errors_construct() {
        let _ = EcsDbError::Internal("unexpected state".to_string());
        let _ = EcsDbError::NotImplemented("feature X".to_string());
        let _ = EcsDbError::CapacityExceeded {
            resource: "connections".to_string(),
            limit: 100,
            requested: 101,
        };
    }

    #[test]
    fn test_from_io_error() {
        let io_err = io::Error::new(io::ErrorKind::NotFound, "file not found");
        let err: EcsDbError = io_err.into();
        assert!(matches!(err, EcsDbError::Io(_)));
        assert!(err.to_string().contains("I/O error"));
    }

    #[test]
    fn test_from_json_error() {
        let json_result: std::result::Result<serde_json::Value, _> =
            serde_json::from_str("invalid json");
        let json_err = json_result.unwrap_err();
        let err: EcsDbError = json_err.into();
        assert!(matches!(err, EcsDbError::Json(_)));
        assert!(err.to_string().contains("JSON error"));
    }

    #[test]
    fn test_from_uuid_error() {
        let uuid_result = uuid::Uuid::parse_str("not-a-uuid");
        let uuid_err = uuid_result.unwrap_err();
        let err: EcsDbError = uuid_err.into();
        assert!(matches!(err, EcsDbError::InvalidEntityId(_)));
    }

    #[test]
    fn test_error_display_messages() {
        let err = EcsDbError::EntityNotFound("entity-123".to_string());
        assert_eq!(err.to_string(), "Entity not found: entity-123");

        let err = EcsDbError::PageCorrupted {
            page_id: 42,
            reason: "bad magic".to_string(),
        };
        assert_eq!(
            err.to_string(),
            "Page corrupted: page_id=42, reason=bad magic"
        );

        let err = EcsDbError::ChecksumMismatch {
            expected: 100,
            actual: 200,
        };
        assert_eq!(
            err.to_string(),
            "Checksum mismatch: expected=100, actual=200"
        );

        let err = EcsDbError::CapacityExceeded {
            resource: "pages".to_string(),
            limit: 1000,
            requested: 1001,
        };
        assert_eq!(
            err.to_string(),
            "Capacity exceeded: pages limit is 1000, requested 1001"
        );
    }

    #[test]
    fn test_is_retriable() {
        // Retriable errors
        assert!(EcsDbError::SerializationConflict("test".to_string()).is_retriable());
        assert!(EcsDbError::DeadlockDetected.is_retriable());
        assert!(EcsDbError::LockTimeout(1000).is_retriable());
        assert!(EcsDbError::BufferPoolExhausted(50).is_retriable());

        // Non-retriable errors
        assert!(!EcsDbError::EntityNotFound("id".to_string()).is_retriable());
        assert!(!EcsDbError::InvalidEntityId("bad".to_string()).is_retriable());
        assert!(!EcsDbError::PageCorrupted {
            page_id: 1,
            reason: "x".to_string()
        }
        .is_retriable());
        assert!(!EcsDbError::Internal("err".to_string()).is_retriable());
    }

    #[test]
    fn test_is_corruption() {
        // Corruption errors
        assert!(EcsDbError::PageCorrupted {
            page_id: 1,
            reason: "bad".to_string()
        }
        .is_corruption());
        assert!(EcsDbError::ChecksumMismatch {
            expected: 1,
            actual: 2
        }
        .is_corruption());
        assert!(EcsDbError::WalCorrupted(100).is_corruption());

        // Non-corruption errors
        assert!(!EcsDbError::EntityNotFound("id".to_string()).is_corruption());
        assert!(!EcsDbError::Io(io::Error::new(io::ErrorKind::NotFound, "x")).is_corruption());
        assert!(!EcsDbError::Internal("err".to_string()).is_corruption());
    }

    #[test]
    fn test_error_code_not_found() {
        assert_eq!(
            EcsDbError::EntityNotFound("x".to_string()).error_code(),
            "NOT_FOUND"
        );
        assert_eq!(
            EcsDbError::EdgeNotFound {
                parent: "p".to_string(),
                child: "c".to_string()
            }
            .error_code(),
            "NOT_FOUND"
        );
        assert_eq!(EcsDbError::PageNotFound(1).error_code(), "NOT_FOUND");
        assert_eq!(EcsDbError::TransactionNotFound(1).error_code(), "NOT_FOUND");
    }

    #[test]
    fn test_error_code_already_exists() {
        assert_eq!(
            EcsDbError::EntityAlreadyExists("x".to_string()).error_code(),
            "ALREADY_EXISTS"
        );
        assert_eq!(
            EcsDbError::EdgeAlreadyExists {
                parent: "p".to_string(),
                child: "c".to_string()
            }
            .error_code(),
            "ALREADY_EXISTS"
        );
    }

    #[test]
    fn test_error_code_invalid_argument() {
        assert_eq!(
            EcsDbError::InvalidEntityId("x".to_string()).error_code(),
            "INVALID_ARGUMENT"
        );
        assert_eq!(
            EcsDbError::InvalidPredicate("x".to_string()).error_code(),
            "INVALID_ARGUMENT"
        );
        assert_eq!(
            EcsDbError::QuerySyntaxError("x".to_string()).error_code(),
            "INVALID_ARGUMENT"
        );
        assert_eq!(
            EcsDbError::InvalidConfig {
                field: "f".to_string(),
                value: "v".to_string(),
                reason: "r".to_string()
            }
            .error_code(),
            "INVALID_ARGUMENT"
        );
    }

    #[test]
    fn test_error_code_aborted() {
        assert_eq!(
            EcsDbError::TransactionAborted("x".to_string()).error_code(),
            "ABORTED"
        );
        assert_eq!(
            EcsDbError::SerializationConflict("x".to_string()).error_code(),
            "ABORTED"
        );
    }

    #[test]
    fn test_error_code_deadline_exceeded() {
        assert_eq!(
            EcsDbError::DeadlockDetected.error_code(),
            "DEADLINE_EXCEEDED"
        );
        assert_eq!(
            EcsDbError::LockTimeout(100).error_code(),
            "DEADLINE_EXCEEDED"
        );
    }

    #[test]
    fn test_error_code_unimplemented() {
        assert_eq!(
            EcsDbError::NotImplemented("x".to_string()).error_code(),
            "UNIMPLEMENTED"
        );
    }

    #[test]
    fn test_error_code_resource_exhausted() {
        assert_eq!(
            EcsDbError::CapacityExceeded {
                resource: "r".to_string(),
                limit: 1,
                requested: 2
            }
            .error_code(),
            "RESOURCE_EXHAUSTED"
        );
        assert_eq!(
            EcsDbError::BufferPoolExhausted(100).error_code(),
            "RESOURCE_EXHAUSTED"
        );
    }

    #[test]
    fn test_error_code_internal() {
        assert_eq!(
            EcsDbError::Internal("x".to_string()).error_code(),
            "INTERNAL"
        );
        assert_eq!(
            EcsDbError::PageCorrupted {
                page_id: 1,
                reason: "x".to_string()
            }
            .error_code(),
            "INTERNAL"
        );
        assert_eq!(
            EcsDbError::Io(io::Error::new(io::ErrorKind::Other, "x")).error_code(),
            "INTERNAL"
        );
    }

    #[test]
    fn test_result_type_alias() {
        fn returns_ok() -> Result<i32> {
            Ok(42)
        }

        fn returns_err() -> Result<i32> {
            Err(EcsDbError::Internal("test".to_string()))
        }

        assert_eq!(returns_ok().unwrap(), 42);
        assert!(returns_err().is_err());
    }

    #[test]
    fn test_error_is_send_sync() {
        fn assert_send<T: Send>() {}
        fn assert_sync<T: Sync>() {}

        assert_send::<EcsDbError>();
        assert_sync::<EcsDbError>();
    }
}
