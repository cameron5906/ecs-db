# TICKET-11-001: ecsdb-txn Crate Setup

## Metadata
- **Sprint:** 11
- **Priority:** P0
- **Complexity:** S
- **Depends On:** None
- **Blocks:** TICKET-11-002, TICKET-11-003, TICKET-11-004, TICKET-11-007

## Description
Create the `ecsdb-txn` crate that will house all transaction management and MVCC functionality. This crate provides the foundational infrastructure for multi-version concurrency control, transaction isolation, and lock management in the ECS database.

## Acceptance Criteria
- [x] Crate created with proper Cargo.toml configuration
- [x] Module structure defined for all transaction subsystems
- [x] Error types defined for transaction operations
- [x] Re-exports configured in lib.rs
- [x] Integration with workspace Cargo.toml

## Technical Details

### Cargo.toml
```toml
[package]
name = "ecsdb-txn"
version = "0.1.0"
edition = "2021"
description = "Transaction management and MVCC for ECSdb"
license = "MIT OR Apache-2.0"

[dependencies]
ecsdb-core = { path = "../ecsdb-core" }
ecsdb-wal = { path = "../ecsdb-wal" }

thiserror = "1.0"
parking_lot = "0.12"
crossbeam-epoch = "0.9"
crossbeam-utils = "0.8"
hashbrown = "0.14"
smallvec = "1.11"
uuid = { version = "1.0", features = ["v4"] }
tracing = "0.1"

[dev-dependencies]
criterion = "0.5"
proptest = "1.0"
tempfile = "3.0"

[[bench]]
name = "txn_benchmarks"
harness = false
```

### Module Structure
```rust
// ecsdb-txn/src/lib.rs

pub mod error;
pub mod id;
pub mod state;
pub mod snapshot;
pub mod visibility;
pub mod version;
pub mod lock;
pub mod deadlock;
pub mod ssi;
pub mod manager;
pub mod gc;

pub use error::{TxnError, TxnResult};
pub use id::TransactionId;
pub use state::{Transaction, TransactionState};
pub use snapshot::Snapshot;
pub use visibility::VisibilityChecker;
pub use version::{VersionChain, VersionedValue};
pub use lock::{LockManager, LockMode, LockGuard};
pub use deadlock::DeadlockDetector;
pub use ssi::SsiManager;
pub use manager::TransactionManager;
pub use gc::GarbageCollector;
```

### Error Types
```rust
// ecsdb-txn/src/error.rs

use thiserror::Error;
use crate::id::TransactionId;

#[derive(Debug, Error)]
pub enum TxnError {
    #[error("Transaction {0} not found")]
    TransactionNotFound(TransactionId),

    #[error("Transaction {0} already committed")]
    AlreadyCommitted(TransactionId),

    #[error("Transaction {0} already aborted")]
    AlreadyAborted(TransactionId),

    #[error("Transaction {0} is not active")]
    NotActive(TransactionId),

    #[error("Lock conflict: transaction {holder} holds lock on {resource}")]
    LockConflict {
        holder: TransactionId,
        resource: String,
    },

    #[error("Deadlock detected involving transaction {0}")]
    DeadlockDetected(TransactionId),

    #[error("Lock wait timeout after {0}ms")]
    LockTimeout(u64),

    #[error("Serialization failure: {0}")]
    SerializationFailure(String),

    #[error("Write-write conflict on entity {0}")]
    WriteWriteConflict(uuid::Uuid),

    #[error("Version not visible to transaction {0}")]
    VersionNotVisible(TransactionId),

    #[error("Transaction {0} exceeded maximum lock count")]
    LockEscalationRequired(TransactionId),

    #[error("WAL write failed: {0}")]
    WalError(String),

    #[error("Internal error: {0}")]
    Internal(String),
}

pub type TxnResult<T> = Result<T, TxnError>;
```

### Constants
```rust
// ecsdb-txn/src/lib.rs (constants section)

pub const LOCK_PARTITIONS: usize = 256;

pub const LOCK_ESCALATION_THRESHOLD: usize = 5000;

pub const DEFAULT_LOCK_TIMEOUT_MS: u64 = 30_000;

pub const DEADLOCK_CHECK_INTERVAL_MS: u64 = 100;

pub const GC_EPOCH_INTERVAL_MS: u64 = 10;
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/Cargo.toml` | Create | Crate manifest |
| `ecsdb-txn/src/lib.rs` | Create | Crate root with re-exports |
| `ecsdb-txn/src/error.rs` | Create | Error types |
| `Cargo.toml` (workspace) | Modify | Add ecsdb-txn to members |

## Testing Requirements
- [x] Crate compiles with no warnings
- [x] All module stubs resolve correctly
- [x] Error types can be constructed and displayed

## Definition of Done
- [x] Code compiles with no warnings
- [x] Module structure in place
- [x] Error types documented
- [x] Workspace integration complete

## Implementation Notes
- Omitted `ecsdb-wal` dependency as Sprint 03 delegated WAL to fjall
- Created 10 modules with full implementations and 127 unit tests
- Includes types beyond stubs: TransactionId, TransactionState, Transaction,
  Snapshot, Version, Visibility, LockTable, WaitForGraph, ConflictGraph,
  TransactionManager, GarbageCollector
