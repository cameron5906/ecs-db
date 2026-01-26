# TICKET-01-004: Result and Error Types

## Metadata
- **Sprint:** 01
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-01-002
- **Blocks:** All subsequent implementation tickets

## Description
Define the comprehensive error handling strategy for ECSdb. This includes the main EcsDbError enum with all error variants, a Result type alias, and From implementations for converting standard library and third-party errors.

## Acceptance Criteria
- [x] EcsDbError enum defined with all planned error variants
- [x] Result<T> type alias created for convenience
- [x] From implementations for std::io::Error, serde_json::Error, etc.
- [x] Error messages are clear and actionable
- [x] Errors implement std::error::Error trait
- [x] Error variants support context/source chaining

## Technical Details

### Data Structures
```rust
// ecsdb-core/src/error.rs
use std::io;
use thiserror::Error;

/// Primary error type for all ECSdb operations
#[derive(Error, Debug)]
pub enum EcsDbError {
    // Storage errors
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("Page not found: page_id={0}")]
    PageNotFound(u64),

    #[error("Page corrupted: page_id={page_id}, reason={reason}")]
    PageCorrupted { page_id: u64, reason: String },

    #[error("Checksum mismatch: expected={expected}, actual={actual}")]
    ChecksumMismatch { expected: u32, actual: u32 },

    #[error("Buffer pool exhausted: {0} pages in use")]
    BufferPoolExhausted(usize),

    // Entity errors
    #[error("Entity not found: {0}")]
    EntityNotFound(String),

    #[error("Entity already exists: {0}")]
    EntityAlreadyExists(String),

    #[error("Entity deleted: {0}")]
    EntityDeleted(String),

    #[error("Invalid entity ID: {0}")]
    InvalidEntityId(String),

    // Edge errors
    #[error("Edge not found: parent={parent}, child={child}")]
    EdgeNotFound { parent: String, child: String },

    #[error("Edge already exists: parent={parent}, child={child}")]
    EdgeAlreadyExists { parent: String, child: String },

    #[error("Cycle detected: would create cycle through {0}")]
    CycleDetected(String),

    // Transaction errors
    #[error("Transaction aborted: {0}")]
    TransactionAborted(String),

    #[error("Serialization conflict: {0}")]
    SerializationConflict(String),

    #[error("Deadlock detected")]
    DeadlockDetected,

    #[error("Lock timeout after {0}ms")]
    LockTimeout(u64),

    #[error("Transaction not found: {0}")]
    TransactionNotFound(u64),

    // Query errors
    #[error("Query syntax error: {0}")]
    QuerySyntaxError(String),

    #[error("Query execution error: {0}")]
    QueryExecutionError(String),

    #[error("Invalid predicate: {0}")]
    InvalidPredicate(String),

    // Serialization errors
    #[error("Serialization error: {0}")]
    Serialization(String),

    #[error("Deserialization error: {0}")]
    Deserialization(String),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    // Configuration errors
    #[error("Configuration error: {0}")]
    Configuration(String),

    #[error("Invalid configuration: {field}={value}, reason={reason}")]
    InvalidConfig {
        field: String,
        value: String,
        reason: String,
    },

    // WAL errors
    #[error("WAL corrupted at LSN {0}")]
    WalCorrupted(u64),

    #[error("WAL write failed: {0}")]
    WalWriteFailed(String),

    // Internal errors
    #[error("Internal error: {0}")]
    Internal(String),

    #[error("Not implemented: {0}")]
    NotImplemented(String),

    #[error("Capacity exceeded: {resource} limit is {limit}, requested {requested}")]
    CapacityExceeded {
        resource: String,
        limit: usize,
        requested: usize,
    },
}

/// Convenience Result type for ECSdb operations
pub type Result<T> = std::result::Result<T, EcsDbError>;

impl EcsDbError {
    /// Returns true if this error is retriable
    pub fn is_retriable(&self) -> bool {
        matches!(
            self,
            EcsDbError::SerializationConflict(_)
                | EcsDbError::DeadlockDetected
                | EcsDbError::LockTimeout(_)
                | EcsDbError::BufferPoolExhausted(_)
        )
    }

    /// Returns true if this error indicates data corruption
    pub fn is_corruption(&self) -> bool {
        matches!(
            self,
            EcsDbError::PageCorrupted { .. }
                | EcsDbError::ChecksumMismatch { .. }
                | EcsDbError::WalCorrupted(_)
        )
    }

    /// Returns an error code suitable for gRPC status
    pub fn error_code(&self) -> &'static str {
        match self {
            EcsDbError::EntityNotFound(_) | EcsDbError::EdgeNotFound { .. } => "NOT_FOUND",
            EcsDbError::EntityAlreadyExists(_) | EcsDbError::EdgeAlreadyExists { .. } => {
                "ALREADY_EXISTS"
            }
            EcsDbError::InvalidEntityId(_) | EcsDbError::InvalidPredicate(_) => "INVALID_ARGUMENT",
            EcsDbError::TransactionAborted(_) | EcsDbError::SerializationConflict(_) => "ABORTED",
            EcsDbError::DeadlockDetected | EcsDbError::LockTimeout(_) => "DEADLINE_EXCEEDED",
            EcsDbError::NotImplemented(_) => "UNIMPLEMENTED",
            EcsDbError::CapacityExceeded { .. } | EcsDbError::BufferPoolExhausted(_) => {
                "RESOURCE_EXHAUSTED"
            }
            _ => "INTERNAL",
        }
    }
}

impl From<uuid::Error> for EcsDbError {
    fn from(err: uuid::Error) -> Self {
        EcsDbError::InvalidEntityId(err.to_string())
    }
}
```

### Implementation Notes
- Use thiserror for derive macros
- Group errors by subsystem for organization
- Include enough context in error variants for debugging
- Implement is_retriable() for transaction retry logic
- Implement error_code() for gRPC status mapping
- Consider adding backtrace support in debug builds

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| ecsdb-core/src/error.rs | Create | Error type definitions |
| ecsdb-core/src/lib.rs | Modify | Add error module export |

## Testing Requirements
- [x] All error variants can be constructed
- [x] From implementations work correctly
- [x] Error messages are formatted properly
- [x] is_retriable() returns correct values
- [x] error_code() returns valid gRPC codes

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass (26 unit tests + 4 doc tests)
- [x] Documentation added
- [x] Error messages reviewed for clarity
