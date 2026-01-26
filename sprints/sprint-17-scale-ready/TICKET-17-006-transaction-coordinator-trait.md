# TICKET-17-006: TransactionCoordinator Trait

## Summary
Define the `TransactionCoordinator` trait that abstracts transaction management. This enables swapping between local MVCC and distributed 2PC implementations.

## Priority
High

## Estimated Effort
3 story points

## Technical Details

### Transaction Types

```rust
use std::time::{Duration, Instant};

/// Unique transaction identifier
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TransactionId(pub u64);

impl TransactionId {
    pub fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        TransactionId(COUNTER.fetch_add(1, Ordering::SeqCst))
    }
}

/// Transaction isolation level
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IsolationLevel {
    /// Read uncommitted (dirty reads allowed)
    ReadUncommitted,

    /// Read committed (no dirty reads)
    ReadCommitted,

    /// Repeatable read (snapshot isolation)
    #[default]
    RepeatableRead,

    /// Serializable (full isolation)
    Serializable,
}

/// Transaction state
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionState {
    /// Transaction is active
    Active,

    /// Transaction is preparing (2PC phase 1)
    Preparing,

    /// Transaction is prepared and can commit
    Prepared,

    /// Transaction is committing
    Committing,

    /// Transaction has committed
    Committed,

    /// Transaction is aborting
    Aborting,

    /// Transaction has aborted
    Aborted,
}

/// Transaction metadata
#[derive(Debug, Clone)]
pub struct TransactionInfo {
    pub id: TransactionId,
    pub state: TransactionState,
    pub isolation_level: IsolationLevel,
    pub start_time: Instant,
    pub timeout: Duration,
    pub read_only: bool,
    pub participant_partitions: Vec<PartitionId>,
}

impl TransactionInfo {
    pub fn is_expired(&self) -> bool {
        self.start_time.elapsed() > self.timeout
    }

    pub fn is_active(&self) -> bool {
        matches!(self.state, TransactionState::Active | TransactionState::Preparing)
    }

    pub fn is_finished(&self) -> bool {
        matches!(self.state, TransactionState::Committed | TransactionState::Aborted)
    }
}

/// Options for beginning a transaction
#[derive(Debug, Clone)]
pub struct TransactionOptions {
    pub isolation_level: IsolationLevel,
    pub read_only: bool,
    pub timeout: Duration,
    pub label: Option<String>,
}

impl Default for TransactionOptions {
    fn default() -> Self {
        Self {
            isolation_level: IsolationLevel::RepeatableRead,
            read_only: false,
            timeout: Duration::from_secs(30),
            label: None,
        }
    }
}

impl TransactionOptions {
    pub fn read_only() -> Self {
        Self {
            read_only: true,
            ..Default::default()
        }
    }

    pub fn with_isolation(mut self, level: IsolationLevel) -> Self {
        self.isolation_level = level;
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }
}
```

### TransactionCoordinator Trait

```rust
use async_trait::async_trait;

/// Result of a commit operation
#[derive(Debug)]
pub enum CommitResult {
    /// Transaction committed successfully
    Committed {
        commit_timestamp: u64,
    },

    /// Transaction was already committed
    AlreadyCommitted,

    /// Transaction was aborted due to conflict
    Conflict {
        reason: String,
    },

    /// Transaction timed out
    Timeout,
}

/// Result of an abort operation
#[derive(Debug)]
pub enum AbortResult {
    /// Transaction aborted successfully
    Aborted,

    /// Transaction was already aborted
    AlreadyAborted,

    /// Transaction was already committed (cannot abort)
    AlreadyCommitted,
}

/// Handle to an active transaction
pub struct TransactionHandle {
    pub id: TransactionId,
    pub info: TransactionInfo,
}

/// The main transaction coordinator trait
#[async_trait]
pub trait TransactionCoordinator: Send + Sync {
    /// Begin a new transaction
    async fn begin(&self, options: TransactionOptions) -> Result<TransactionHandle, TransactionError>;

    /// Commit a transaction
    async fn commit(&self, txn_id: TransactionId) -> Result<CommitResult, TransactionError>;

    /// Abort a transaction
    async fn abort(&self, txn_id: TransactionId) -> Result<AbortResult, TransactionError>;

    /// Get transaction information
    fn get_transaction(&self, txn_id: TransactionId) -> Option<TransactionInfo>;

    /// Check if a transaction is active
    fn is_active(&self, txn_id: TransactionId) -> bool;

    /// Register a partition as participating in a transaction
    fn add_participant(&self, txn_id: TransactionId, partition: PartitionId) -> Result<(), TransactionError>;

    /// Get all active transactions
    fn active_transactions(&self) -> Vec<TransactionInfo>;

    /// Get coordinator statistics
    fn stats(&self) -> CoordinatorStats;

    /// Cleanup expired transactions
    async fn cleanup_expired(&self) -> usize;
}

#[derive(Debug, thiserror::Error)]
pub enum TransactionError {
    #[error("Transaction {0:?} not found")]
    NotFound(TransactionId),

    #[error("Transaction {0:?} is not active")]
    NotActive(TransactionId),

    #[error("Transaction {0:?} has expired")]
    Expired(TransactionId),

    #[error("Transaction {0:?} is in invalid state {1:?} for this operation")]
    InvalidState(TransactionId, TransactionState),

    #[error("Commit conflict: {0}")]
    CommitConflict(String),

    #[error("Coordinator unavailable: {0}")]
    CoordinatorUnavailable(String),

    #[error("Internal error: {0}")]
    Internal(String),
}

/// Coordinator statistics
#[derive(Debug, Default, Clone)]
pub struct CoordinatorStats {
    pub transactions_started: u64,
    pub transactions_committed: u64,
    pub transactions_aborted: u64,
    pub transactions_expired: u64,
    pub active_transactions: u64,
    pub avg_transaction_duration_ms: f64,
    pub commit_conflicts: u64,
}
```

### Transaction Guard (RAII)

```rust
/// RAII guard that ensures transaction is either committed or aborted
pub struct TransactionGuard<C: TransactionCoordinator> {
    coordinator: Arc<C>,
    txn_id: TransactionId,
    committed: bool,
}

impl<C: TransactionCoordinator> TransactionGuard<C> {
    pub fn new(coordinator: Arc<C>, txn_id: TransactionId) -> Self {
        Self {
            coordinator,
            txn_id,
            committed: false,
        }
    }

    pub fn id(&self) -> TransactionId {
        self.txn_id
    }

    /// Commit the transaction
    pub async fn commit(mut self) -> Result<CommitResult, TransactionError> {
        self.committed = true;
        self.coordinator.commit(self.txn_id).await
    }

    /// Explicitly abort the transaction
    pub async fn abort(mut self) -> Result<AbortResult, TransactionError> {
        self.committed = true; // Prevent drop from aborting again
        self.coordinator.abort(self.txn_id).await
    }
}

impl<C: TransactionCoordinator> Drop for TransactionGuard<C> {
    fn drop(&mut self) {
        if !self.committed {
            // Spawn abort task to avoid blocking in drop
            let coordinator = self.coordinator.clone();
            let txn_id = self.txn_id;
            tokio::spawn(async move {
                let _ = coordinator.abort(txn_id).await;
            });
        }
    }
}
```

### Extension Traits for Distributed Transactions

```rust
/// Extended trait for distributed transaction coordinators
#[async_trait]
pub trait DistributedTransactionCoordinator: TransactionCoordinator {
    /// 2PC Phase 1: Prepare all participants
    async fn prepare(&self, txn_id: TransactionId) -> Result<PrepareResult, TransactionError>;

    /// 2PC Phase 2: Commit after successful prepare
    async fn commit_prepared(&self, txn_id: TransactionId) -> Result<CommitResult, TransactionError>;

    /// Get the coordinator node for a transaction
    fn coordinator_node(&self, txn_id: TransactionId) -> Option<NodeId>;

    /// Check if this node is the coordinator for a transaction
    fn is_coordinator(&self, txn_id: TransactionId) -> bool;
}

#[derive(Debug)]
pub enum PrepareResult {
    /// All participants prepared successfully
    Prepared,

    /// One or more participants voted to abort
    Aborted {
        reason: String,
        failed_partitions: Vec<PartitionId>,
    },

    /// Prepare timed out
    Timeout {
        pending_partitions: Vec<PartitionId>,
    },
}
```

## Acceptance Criteria
- [ ] `TransactionCoordinator` trait with begin/commit/abort
- [ ] `TransactionId`, `IsolationLevel`, `TransactionState` types
- [ ] `TransactionOptions` for configuring new transactions
- [ ] `TransactionInfo` for querying transaction metadata
- [ ] `TransactionGuard` for RAII-style transaction management
- [ ] `DistributedTransactionCoordinator` extension trait for 2PC
- [ ] `CoordinatorStats` for monitoring
- [ ] Comprehensive error types
- [ ] Support for read-only transactions
- [ ] Transaction timeout handling

## Dependencies
- TICKET-17-001: PartitionMap Structure

## Blocked By
- None

## Notes
- Trait design allows both local and distributed implementations
- RAII guard ensures transactions don't leak
- Read-only transactions can be optimized (no write locks)
- Timeout handling prevents stuck transactions
