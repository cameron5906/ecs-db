# TICKET-17-007: LocalTransactionCoordinator

## Summary
Implement `LocalTransactionCoordinator` that wraps the existing MVCC manager for single-node transaction management. This provides the `TransactionCoordinator` interface for standalone deployments.

## Priority
High

## Estimated Effort
3 story points

## Technical Details

### Implementation

```rust
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use parking_lot::{Mutex, RwLock};
use tokio::time::interval;

/// Local transaction coordinator that wraps MVCC manager
pub struct LocalTransactionCoordinator {
    /// Reference to the MVCC manager
    mvcc: Arc<MvccManager>,

    /// Active transactions
    transactions: RwLock<HashMap<TransactionId, TransactionInfo>>,

    /// Transaction ID generator
    next_txn_id: AtomicU64,

    /// Statistics
    stats: CoordinatorStatsInternal,

    /// Configuration
    config: LocalCoordinatorConfig,
}

#[derive(Debug, Clone)]
pub struct LocalCoordinatorConfig {
    /// Default transaction timeout
    pub default_timeout: Duration,

    /// Maximum concurrent transactions
    pub max_concurrent_transactions: usize,

    /// Cleanup interval for expired transactions
    pub cleanup_interval: Duration,

    /// Enable deadlock detection
    pub enable_deadlock_detection: bool,
}

impl Default for LocalCoordinatorConfig {
    fn default() -> Self {
        Self {
            default_timeout: Duration::from_secs(30),
            max_concurrent_transactions: 10000,
            cleanup_interval: Duration::from_secs(5),
            enable_deadlock_detection: true,
        }
    }
}

struct CoordinatorStatsInternal {
    transactions_started: AtomicU64,
    transactions_committed: AtomicU64,
    transactions_aborted: AtomicU64,
    transactions_expired: AtomicU64,
    commit_conflicts: AtomicU64,
    total_duration_ms: AtomicU64,
}

impl LocalTransactionCoordinator {
    pub fn new(mvcc: Arc<MvccManager>, config: LocalCoordinatorConfig) -> Self {
        Self {
            mvcc,
            transactions: RwLock::new(HashMap::new()),
            next_txn_id: AtomicU64::new(1),
            stats: CoordinatorStatsInternal {
                transactions_started: AtomicU64::new(0),
                transactions_committed: AtomicU64::new(0),
                transactions_aborted: AtomicU64::new(0),
                transactions_expired: AtomicU64::new(0),
                commit_conflicts: AtomicU64::new(0),
                total_duration_ms: AtomicU64::new(0),
            },
            config,
        }
    }

    /// Create with default configuration
    pub fn with_mvcc(mvcc: Arc<MvccManager>) -> Self {
        Self::new(mvcc, LocalCoordinatorConfig::default())
    }

    /// Start the background cleanup task
    pub fn start_cleanup_task(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let coordinator = Arc::clone(self);
        let interval_duration = self.config.cleanup_interval;

        tokio::spawn(async move {
            let mut interval = interval(interval_duration);
            loop {
                interval.tick().await;
                coordinator.cleanup_expired().await;
            }
        })
    }

    /// Generate a new transaction ID
    fn generate_txn_id(&self) -> TransactionId {
        TransactionId(self.next_txn_id.fetch_add(1, Ordering::SeqCst))
    }

    /// Update transaction state
    fn update_state(&self, txn_id: TransactionId, new_state: TransactionState) -> Result<(), TransactionError> {
        let mut txns = self.transactions.write();
        let info = txns.get_mut(&txn_id)
            .ok_or(TransactionError::NotFound(txn_id))?;

        // Validate state transition
        let valid_transition = match (info.state, new_state) {
            (TransactionState::Active, TransactionState::Committing) => true,
            (TransactionState::Active, TransactionState::Aborting) => true,
            (TransactionState::Committing, TransactionState::Committed) => true,
            (TransactionState::Aborting, TransactionState::Aborted) => true,
            _ => false,
        };

        if !valid_transition {
            return Err(TransactionError::InvalidState(txn_id, info.state));
        }

        info.state = new_state;
        Ok(())
    }
}

#[async_trait]
impl TransactionCoordinator for LocalTransactionCoordinator {
    async fn begin(&self, options: TransactionOptions) -> Result<TransactionHandle, TransactionError> {
        // Check capacity
        let current_count = self.transactions.read().len();
        if current_count >= self.config.max_concurrent_transactions {
            return Err(TransactionError::CoordinatorUnavailable(
                "Maximum concurrent transactions reached".to_string()
            ));
        }

        let txn_id = self.generate_txn_id();
        let timeout = if options.timeout.as_secs() > 0 {
            options.timeout
        } else {
            self.config.default_timeout
        };

        // Begin transaction in MVCC manager
        let mvcc_txn = self.mvcc.begin_transaction(
            options.isolation_level.into(),
            options.read_only,
        )?;

        let info = TransactionInfo {
            id: txn_id,
            state: TransactionState::Active,
            isolation_level: options.isolation_level,
            start_time: Instant::now(),
            timeout,
            read_only: options.read_only,
            participant_partitions: Vec::new(),
        };

        self.transactions.write().insert(txn_id, info.clone());
        self.stats.transactions_started.fetch_add(1, Ordering::Relaxed);

        Ok(TransactionHandle { id: txn_id, info })
    }

    async fn commit(&self, txn_id: TransactionId) -> Result<CommitResult, TransactionError> {
        // Check transaction exists and is active
        {
            let txns = self.transactions.read();
            let info = txns.get(&txn_id)
                .ok_or(TransactionError::NotFound(txn_id))?;

            if info.is_expired() {
                drop(txns);
                self.abort(txn_id).await?;
                return Err(TransactionError::Expired(txn_id));
            }

            if !info.is_active() {
                return Err(TransactionError::InvalidState(txn_id, info.state));
            }
        }

        // Update state to committing
        self.update_state(txn_id, TransactionState::Committing)?;

        // Attempt commit in MVCC manager
        match self.mvcc.commit_transaction(txn_id.0) {
            Ok(commit_ts) => {
                self.update_state(txn_id, TransactionState::Committed)?;

                // Update stats
                let duration = {
                    let txns = self.transactions.read();
                    txns.get(&txn_id).map(|i| i.start_time.elapsed()).unwrap_or_default()
                };
                self.stats.transactions_committed.fetch_add(1, Ordering::Relaxed);
                self.stats.total_duration_ms.fetch_add(
                    duration.as_millis() as u64,
                    Ordering::Relaxed
                );

                // Remove from active transactions
                self.transactions.write().remove(&txn_id);

                Ok(CommitResult::Committed { commit_timestamp: commit_ts })
            }
            Err(MvccError::WriteConflict(reason)) => {
                self.update_state(txn_id, TransactionState::Aborted)?;
                self.stats.commit_conflicts.fetch_add(1, Ordering::Relaxed);
                self.stats.transactions_aborted.fetch_add(1, Ordering::Relaxed);
                self.transactions.write().remove(&txn_id);

                Ok(CommitResult::Conflict { reason })
            }
            Err(e) => {
                self.update_state(txn_id, TransactionState::Aborted)?;
                self.transactions.write().remove(&txn_id);
                Err(TransactionError::Internal(e.to_string()))
            }
        }
    }

    async fn abort(&self, txn_id: TransactionId) -> Result<AbortResult, TransactionError> {
        let info = {
            let txns = self.transactions.read();
            txns.get(&txn_id).cloned()
        };

        let Some(info) = info else {
            return Ok(AbortResult::AlreadyAborted);
        };

        match info.state {
            TransactionState::Committed => {
                return Ok(AbortResult::AlreadyCommitted);
            }
            TransactionState::Aborted => {
                return Ok(AbortResult::AlreadyAborted);
            }
            _ => {}
        }

        // Update state to aborting
        self.update_state(txn_id, TransactionState::Aborting)?;

        // Abort in MVCC manager
        self.mvcc.abort_transaction(txn_id.0)?;

        self.update_state(txn_id, TransactionState::Aborted)?;
        self.stats.transactions_aborted.fetch_add(1, Ordering::Relaxed);

        // Remove from active transactions
        self.transactions.write().remove(&txn_id);

        Ok(AbortResult::Aborted)
    }

    fn get_transaction(&self, txn_id: TransactionId) -> Option<TransactionInfo> {
        self.transactions.read().get(&txn_id).cloned()
    }

    fn is_active(&self, txn_id: TransactionId) -> bool {
        self.transactions.read()
            .get(&txn_id)
            .map(|i| i.is_active())
            .unwrap_or(false)
    }

    fn add_participant(&self, txn_id: TransactionId, partition: PartitionId) -> Result<(), TransactionError> {
        let mut txns = self.transactions.write();
        let info = txns.get_mut(&txn_id)
            .ok_or(TransactionError::NotFound(txn_id))?;

        if !info.participant_partitions.contains(&partition) {
            info.participant_partitions.push(partition);
        }

        Ok(())
    }

    fn active_transactions(&self) -> Vec<TransactionInfo> {
        self.transactions.read()
            .values()
            .filter(|t| t.is_active())
            .cloned()
            .collect()
    }

    fn stats(&self) -> CoordinatorStats {
        let committed = self.stats.transactions_committed.load(Ordering::Relaxed);
        let total_ms = self.stats.total_duration_ms.load(Ordering::Relaxed);

        CoordinatorStats {
            transactions_started: self.stats.transactions_started.load(Ordering::Relaxed),
            transactions_committed: committed,
            transactions_aborted: self.stats.transactions_aborted.load(Ordering::Relaxed),
            transactions_expired: self.stats.transactions_expired.load(Ordering::Relaxed),
            active_transactions: self.transactions.read().len() as u64,
            avg_transaction_duration_ms: if committed > 0 {
                total_ms as f64 / committed as f64
            } else {
                0.0
            },
            commit_conflicts: self.stats.commit_conflicts.load(Ordering::Relaxed),
        }
    }

    async fn cleanup_expired(&self) -> usize {
        let expired: Vec<TransactionId> = {
            self.transactions.read()
                .iter()
                .filter(|(_, info)| info.is_expired() && info.is_active())
                .map(|(id, _)| *id)
                .collect()
        };

        let count = expired.len();

        for txn_id in expired {
            if let Ok(_) = self.abort(txn_id).await {
                self.stats.transactions_expired.fetch_add(1, Ordering::Relaxed);
            }
        }

        count
    }
}

/// Convert IsolationLevel to MVCC isolation level
impl From<IsolationLevel> for MvccIsolationLevel {
    fn from(level: IsolationLevel) -> Self {
        match level {
            IsolationLevel::ReadUncommitted => MvccIsolationLevel::ReadUncommitted,
            IsolationLevel::ReadCommitted => MvccIsolationLevel::ReadCommitted,
            IsolationLevel::RepeatableRead => MvccIsolationLevel::SnapshotIsolation,
            IsolationLevel::Serializable => MvccIsolationLevel::Serializable,
        }
    }
}
```

### Factory Functions

```rust
/// Create a standalone coordinator with MVCC manager
pub fn create_local_coordinator(storage: Arc<Storage>) -> Arc<LocalTransactionCoordinator> {
    let mvcc = Arc::new(MvccManager::new(storage));
    Arc::new(LocalTransactionCoordinator::with_mvcc(mvcc))
}

/// Create and start coordinator with background cleanup
pub async fn create_and_start_local_coordinator(
    storage: Arc<Storage>,
    config: LocalCoordinatorConfig,
) -> (Arc<LocalTransactionCoordinator>, tokio::task::JoinHandle<()>) {
    let mvcc = Arc::new(MvccManager::new(storage));
    let coordinator = Arc::new(LocalTransactionCoordinator::new(mvcc, config));
    let cleanup_handle = coordinator.start_cleanup_task();
    (coordinator, cleanup_handle)
}
```

## Acceptance Criteria
- [ ] `LocalTransactionCoordinator` implements `TransactionCoordinator` trait
- [ ] Wraps existing MVCC manager for transaction operations
- [ ] Transaction ID generation is thread-safe
- [ ] State transitions are validated
- [ ] Background task cleans up expired transactions
- [ ] Statistics track all transaction outcomes
- [ ] Commit conflicts detected and reported
- [ ] Read-only transactions optimized
- [ ] RAII guard works with local coordinator
- [ ] Unit tests for all transaction scenarios

## Dependencies
- TICKET-17-006: TransactionCoordinator Trait
- Existing MVCC Manager implementation

## Blocked By
- TICKET-17-006

## Notes
- Reuses existing MVCC manager implementation
- Background cleanup prevents transaction leaks
- State machine ensures valid transitions
- Statistics enable monitoring and debugging
