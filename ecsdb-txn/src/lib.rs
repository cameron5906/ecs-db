//! Transaction management and MVCC for ECSdb.
//!
//! This crate provides the transaction layer for ECSdb, including:
//!
//! - **Transaction lifecycle**: Begin, commit, abort transactions
//! - **MVCC**: Multi-Version Concurrency Control for isolation
//! - **Snapshots**: Point-in-time views for consistent reads
//! - **Locking**: Row-level and predicate locking
//! - **Deadlock detection**: Wait-for graph based detection
//! - **SSI**: Serializable Snapshot Isolation support
//! - **Garbage collection**: Cleanup of old tuple versions
//!
//! # Architecture
//!
//! The transaction system follows PostgreSQL's MVCC model:
//!
//! ```text
//! ┌─────────────────────────────────────────────────────────────┐
//! │                  TransactionManager                         │
//! │  - Begin/Commit/Abort transactions                          │
//! │  - Coordinate snapshots and visibility                      │
//! └─────────────────────────────────────────────────────────────┘
//!                              │
//!          ┌───────────────────┼───────────────────┐
//!          ▼                   ▼                   ▼
//! ┌─────────────────┐ ┌─────────────────┐ ┌─────────────────┐
//! │    Snapshot     │ │   LockTable     │ │  SSI Tracker    │
//! │  - xmin/xmax    │ │  - Shared/Excl  │ │  - RW conflicts │
//! │  - Active txns  │ │  - Deadlock det │ │  - WR conflicts │
//! └─────────────────┘ └─────────────────┘ └─────────────────┘
//!          │                   │                   │
//!          └───────────────────┼───────────────────┘
//!                              ▼
//! ┌─────────────────────────────────────────────────────────────┐
//! │                   Visibility Layer                          │
//! │  - Tuple visibility checks                                  │
//! │  - Version chain management                                 │
//! │  - Garbage collection coordination                          │
//! └─────────────────────────────────────────────────────────────┘
//! ```
//!
//! # Example
//!
//! ```rust
//! use ecsdb_txn::{TransactionManager, IsolationLevel};
//!
//! let manager = TransactionManager::new();
//!
//! // Begin a transaction
//! let txn_id = manager.begin().unwrap();
//!
//! // Get a snapshot for consistent reads
//! let snapshot = manager.get_snapshot(txn_id).unwrap();
//!
//! // ... perform operations ...
//!
//! // Commit the transaction
//! manager.commit(txn_id).unwrap();
//! ```

#![warn(missing_docs)]
#![warn(clippy::all)]

pub mod deadlock;
pub mod error;
pub mod gc;
pub mod id;
pub mod lock;
pub mod manager;
pub mod recovery;
pub mod snapshot;
pub mod ssi;
pub mod state;
pub mod version;
pub mod visibility;
pub mod wal;

// Re-export main types for convenience
pub use error::{TxnError, TxnResult};
pub use id::{TransactionId, TransactionIdAllocator, TransactionIdGenerator};
pub use manager::{
    NoOpWalWriter, TransactionHandle, TransactionManager, TransactionOptions, TransactionStats,
    TransactionStatsSnapshot, TxnManagerConfig, WalWriter,
};
pub use snapshot::{Snapshot, SnapshotBuilder};
pub use state::{
    AtomicTransactionState, IsolationLevel, PredicateRead, ReadSet, Transaction, TransactionState,
    WriteSet,
};

// Re-export commonly used types from submodules
pub use deadlock::{
    BackgroundDeadlockDetector, DeadlockCycle, DeadlockDetector, DeadlockStats,
    DeadlockStatsSnapshot, TarjanScc, VictimSelection, WaitForEdge, WaitForGraph,
};
pub use gc::{
    EpochAdvancer, GarbageCollector, GcConfig, GcHorizon, GcResult, GcStats, GcStatsSnapshot,
    GcTarget, SafePointCalculator, TransactionCleanupTarget, VersionChainCleaner,
};
pub use lock::{
    LockEntry, LockGuard, LockHolder, LockManager, LockMode, LockPartition, LockRequest,
    LockResource, LockResult, LockStats, LockStatsSnapshot, LockTable, LockWaiter, PartitionStats,
    PartitionStatsSnapshot, TransactionLockTracker, WaitQueue, DEFAULT_LOCK_TIMEOUT_MS,
    NUM_PARTITIONS,
};
pub use lock::escalation::{
    EscalationConfig, EscalationEvent, EscalationLevel, EscalationManager, EscalationObserver,
    EscalationPlan, EscalationStats, EscalationStatsSnapshot, LoggingEscalationObserver,
    NoOpEscalationObserver, DEFAULT_COMPONENT_TO_ENTITY_THRESHOLD, DEFAULT_ENTITY_TO_TYPE_THRESHOLD,
    DEFAULT_ESCALATION_THRESHOLD, DEFAULT_TYPE_TO_TABLE_THRESHOLD,
};
pub use ssi::{
    hash_predicate, ConflictEdge, ConflictGraph, ConflictType, PredicateLock, SsiAbortReason,
    SsiConflict, SsiFlags, SsiManager, SsiReadTracker, SsiStats, SsiStatsSnapshot, SsiTracker,
    SsiTransaction,
};
pub use version::{
    Version, VersionChain, VersionChainStats, VersionError, VersionNode, VersionedEntity,
    VersionedValue,
};
pub use visibility::{
    check_visibility, HintBitFlag, HintBits, ReadCommittedChecker, TransactionStatusLookup,
    TupleHeader, Visibility, VisibilityChecker,
};

// Re-export recovery types
pub use recovery::{
    AnalysisResult, CheckpointInfo, LoggingProgressCallback, NoOpProgressCallback,
    NoOpRecoveryTarget, RecoveryConfig, RecoveryError, RecoveryManager, RecoveryPhase,
    RecoveryProgress, RecoveryProgressCallback, RecoveryResult, RecoveryStats,
    RecoveryStatsSnapshot, RecoveryTarget,
};
