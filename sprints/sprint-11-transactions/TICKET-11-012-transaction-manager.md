# TICKET-11-012: Transaction Manager

## Metadata
- **Sprint:** 11
- **Priority:** P0
- **Complexity:** XL
- **Depends On:** TICKET-11-003, TICKET-11-004, TICKET-11-005, TICKET-11-008, TICKET-11-009, TICKET-11-011
- **Blocks:** TICKET-11-013

## Description
Implement the central `TransactionManager` that coordinates all transaction operations including begin, commit, and abort. It integrates with the WAL for durability, manages snapshots for isolation, coordinates with the lock manager, and handles SSI validation for serializable transactions.

## Acceptance Criteria
- [ ] Begin transaction with configurable isolation level
- [ ] Commit with WAL integration
- [ ] Abort with rollback support
- [ ] Snapshot management for active transactions
- [ ] Integration with lock manager for cleanup
- [ ] SSI validation at commit time
- [ ] Transaction timeout handling

## Technical Details

### Transaction Manager Structure
```rust
// ecsdb-txn/src/manager.rs

use crate::id::{TransactionId, TransactionIdAllocator};
use crate::state::{Transaction, TransactionState, IsolationLevel};
use crate::snapshot::{Snapshot, SnapshotBuilder};
use crate::lock::{LockManager, LockResource, LockMode, TransactionLockTracker};
use crate::lock::escalation::EscalationManager;
use crate::deadlock::{DeadlockDetector, VictimSelectionPolicy};
use crate::ssi::SsiManager;
use crate::error::{TxnError, TxnResult};

use hashbrown::HashMap;
use parking_lot::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct TransactionManager {
    id_allocator: TransactionIdAllocator,
    transactions: RwLock<HashMap<TransactionId, Arc<Transaction>>>,
    lock_manager: Arc<LockManager>,
    escalation_manager: EscalationManager,
    deadlock_detector: DeadlockDetector,
    ssi_manager: SsiManager,
    wal_writer: Option<Arc<dyn WalWriter>>,
    config: TransactionConfig,
    stats: TransactionStats,
}

pub trait WalWriter: Send + Sync {
    fn write_begin(&self, txn_id: TransactionId) -> TxnResult<()>;
    fn write_commit(&self, txn_id: TransactionId) -> TxnResult<()>;
    fn write_abort(&self, txn_id: TransactionId) -> TxnResult<()>;
    fn flush(&self) -> TxnResult<()>;
}

#[derive(Debug, Clone)]
pub struct TransactionConfig {
    pub default_isolation: IsolationLevel,
    pub default_timeout: Duration,
    pub lock_timeout: Duration,
    pub enable_deadlock_detection: bool,
    pub deadlock_check_interval: Duration,
    pub enable_ssi: bool,
    pub max_active_transactions: usize,
}

impl Default for TransactionConfig {
    fn default() -> Self {
        Self {
            default_isolation: IsolationLevel::ReadCommitted,
            default_timeout: Duration::from_secs(300),
            lock_timeout: Duration::from_secs(30),
            enable_deadlock_detection: true,
            deadlock_check_interval: Duration::from_millis(100),
            enable_ssi: true,
            max_active_transactions: 10000,
        }
    }
}

#[derive(Debug, Default)]
pub struct TransactionStats {
    pub transactions_started: AtomicU64,
    pub transactions_committed: AtomicU64,
    pub transactions_aborted: AtomicU64,
    pub transactions_timed_out: AtomicU64,
    pub active_transactions: AtomicU64,
}
```

### Transaction Manager Implementation
```rust
// ecsdb-txn/src/manager.rs (continued)

impl TransactionManager {
    pub fn new(config: TransactionConfig) -> Self {
        Self {
            id_allocator: TransactionIdAllocator::new(),
            transactions: RwLock::new(HashMap::new()),
            lock_manager: Arc::new(LockManager::new()),
            escalation_manager: EscalationManager::default(),
            deadlock_detector: DeadlockDetector::new(VictimSelectionPolicy::Youngest),
            ssi_manager: SsiManager::new(),
            wal_writer: None,
            config,
            stats: TransactionStats::default(),
        }
    }

    pub fn with_wal(mut self, wal: Arc<dyn WalWriter>) -> Self {
        self.wal_writer = Some(wal);
        self
    }

    pub fn with_lock_manager(mut self, lock_manager: Arc<LockManager>) -> Self {
        self.lock_manager = lock_manager;
        self
    }

    pub fn begin(&self) -> TxnResult<TransactionHandle> {
        self.begin_with_options(TransactionOptions::default())
    }

    pub fn begin_with_options(&self, options: TransactionOptions) -> TxnResult<TransactionHandle> {
        let active_count = self.stats.active_transactions.load(Ordering::Relaxed);
        if active_count >= self.config.max_active_transactions as u64 {
            return Err(TxnError::Internal("Too many active transactions".into()));
        }

        let txn_id = self.id_allocator.allocate();
        let isolation = options.isolation.unwrap_or(self.config.default_isolation);

        let snapshot = if isolation.requires_snapshot() {
            Some(self.create_snapshot())
        } else {
            None
        };

        let txn = Arc::new(Transaction::new(txn_id, isolation));

        if let Some(ref snap) = snapshot {
            if isolation == IsolationLevel::Serializable && self.config.enable_ssi {
                self.ssi_manager.register_transaction(txn_id, snap.clone());
            }
        }

        if let Some(ref wal) = self.wal_writer {
            wal.write_begin(txn_id)?;
        }

        self.transactions.write().insert(txn_id, Arc::clone(&txn));

        self.stats.transactions_started.fetch_add(1, Ordering::Relaxed);
        self.stats.active_transactions.fetch_add(1, Ordering::Relaxed);

        Ok(TransactionHandle {
            manager: self,
            txn_id,
            lock_tracker: TransactionLockTracker::new(),
        })
    }

    fn create_snapshot(&self) -> Snapshot {
        let transactions = self.transactions.read();

        let active: Vec<TransactionId> = transactions
            .iter()
            .filter(|(_, txn)| txn.is_active())
            .map(|(id, _)| *id)
            .collect();

        let xmin = active.iter().min().copied().unwrap_or(self.id_allocator.current());
        let xmax = self.id_allocator.current();

        SnapshotBuilder::new()
            .xmin(xmin)
            .xmax(xmax)
            .active_transactions(active)
            .build()
    }

    pub fn commit(&self, txn_id: TransactionId, lock_tracker: &TransactionLockTracker) -> TxnResult<()> {
        let txn = self.get_transaction(txn_id)?;

        if !txn.is_active() {
            return Err(TxnError::NotActive(txn_id));
        }

        if txn.isolation_level == IsolationLevel::Serializable && self.config.enable_ssi {
            if let Err(reason) = self.ssi_manager.check_safe_to_commit(txn_id) {
                self.abort_internal(txn_id, lock_tracker)?;
                return Err(TxnError::SerializationFailure(reason.to_string()));
            }
        }

        let commit_ts = self.id_allocator.allocate();

        if let Some(ref wal) = self.wal_writer {
            wal.write_commit(txn_id)?;
            wal.flush()?;
        }

        if !txn.try_commit(commit_ts) {
            return Err(TxnError::Internal("Failed to transition to committed".into()));
        }

        self.lock_manager.release_all_for_transaction(txn_id);
        lock_tracker.clear();

        if txn.isolation_level == IsolationLevel::Serializable {
            let _ = self.ssi_manager.commit(txn_id);
        }

        self.stats.transactions_committed.fetch_add(1, Ordering::Relaxed);
        self.stats.active_transactions.fetch_sub(1, Ordering::Relaxed);

        Ok(())
    }

    pub fn abort(&self, txn_id: TransactionId, lock_tracker: &TransactionLockTracker) -> TxnResult<()> {
        self.abort_internal(txn_id, lock_tracker)
    }

    fn abort_internal(&self, txn_id: TransactionId, lock_tracker: &TransactionLockTracker) -> TxnResult<()> {
        let txn = self.get_transaction(txn_id)?;

        if txn.state().is_terminal() {
            return Ok(());
        }

        if let Some(ref wal) = self.wal_writer {
            wal.write_abort(txn_id)?;
        }

        txn.abort();

        self.lock_manager.release_all_for_transaction(txn_id);
        lock_tracker.clear();

        if txn.isolation_level == IsolationLevel::Serializable {
            self.ssi_manager.abort(txn_id);
        }

        self.stats.transactions_aborted.fetch_add(1, Ordering::Relaxed);
        self.stats.active_transactions.fetch_sub(1, Ordering::Relaxed);

        Ok(())
    }

    pub fn get_transaction(&self, txn_id: TransactionId) -> TxnResult<Arc<Transaction>> {
        self.transactions
            .read()
            .get(&txn_id)
            .cloned()
            .ok_or(TxnError::TransactionNotFound(txn_id))
    }

    pub fn get_status(&self, txn_id: TransactionId) -> Option<TransactionState> {
        self.transactions.read().get(&txn_id).map(|t| t.state())
    }

    pub fn lock_manager(&self) -> &Arc<LockManager> {
        &self.lock_manager
    }

    pub fn stats(&self) -> &TransactionStats {
        &self.stats
    }

    pub fn cleanup_committed(&self, before: TransactionId) {
        let mut transactions = self.transactions.write();
        transactions.retain(|&id, txn| {
            !(txn.state().is_terminal() && id < before)
        });
    }

    pub fn check_timeout(&self, timeout: Duration) -> Vec<TransactionId> {
        let transactions = self.transactions.read();
        transactions
            .iter()
            .filter(|(_, txn)| txn.is_active() && txn.duration() > timeout)
            .map(|(id, _)| *id)
            .collect()
    }

    pub fn abort_timed_out(&self) -> usize {
        let timed_out = self.check_timeout(self.config.default_timeout);
        let count = timed_out.len();

        for txn_id in timed_out {
            let _ = self.abort_internal(txn_id, &TransactionLockTracker::new());
            self.stats.transactions_timed_out.fetch_add(1, Ordering::Relaxed);
        }

        count
    }
}

impl Default for TransactionManager {
    fn default() -> Self {
        Self::new(TransactionConfig::default())
    }
}
```

### Transaction Handle
```rust
// ecsdb-txn/src/manager.rs (continued)

#[derive(Debug, Clone, Default)]
pub struct TransactionOptions {
    pub isolation: Option<IsolationLevel>,
    pub read_only: bool,
    pub timeout: Option<Duration>,
}

impl TransactionOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn isolation(mut self, level: IsolationLevel) -> Self {
        self.isolation = Some(level);
        self
    }

    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
}

pub struct TransactionHandle<'a> {
    manager: &'a TransactionManager,
    txn_id: TransactionId,
    lock_tracker: TransactionLockTracker,
}

impl<'a> TransactionHandle<'a> {
    pub fn id(&self) -> TransactionId {
        self.txn_id
    }

    pub fn commit(self) -> TxnResult<()> {
        self.manager.commit(self.txn_id, &self.lock_tracker)
    }

    pub fn abort(self) -> TxnResult<()> {
        self.manager.abort(self.txn_id, &self.lock_tracker)
    }

    pub fn acquire_lock(
        &self,
        resource: LockResource,
        mode: LockMode,
    ) -> TxnResult<bool> {
        let result = self.manager.lock_manager.acquire(
            self.txn_id,
            resource.clone(),
            mode,
            self.manager.config.lock_timeout,
        )?;

        if result.is_success() {
            self.lock_tracker.add(resource, mode);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn release_lock(&self, resource: &LockResource) -> TxnResult<bool> {
        let released = self.manager.lock_manager.release(self.txn_id, resource)?;
        if released {
            self.lock_tracker.remove(resource);
        }
        Ok(released)
    }

    pub fn lock_count(&self) -> usize {
        self.lock_tracker.count()
    }

    pub fn transaction(&self) -> TxnResult<Arc<Transaction>> {
        self.manager.get_transaction(self.txn_id)
    }

    pub fn record_read(&self, entity_id: uuid::Uuid) {
        if let Ok(txn) = self.transaction() {
            txn.add_read(entity_id);
        }
    }

    pub fn record_write(&self, entity_id: uuid::Uuid, component: String) {
        if let Ok(txn) = self.transaction() {
            txn.add_update(entity_id, component);
        }
    }
}

impl<'a> Drop for TransactionHandle<'a> {
    fn drop(&mut self) {
        if let Ok(txn) = self.manager.get_transaction(self.txn_id) {
            if txn.is_active() {
                let _ = self.manager.abort(self.txn_id, &self.lock_tracker);
            }
        }
    }
}
```

### Transaction Status Lookup
```rust
// ecsdb-txn/src/manager.rs (continued)

use crate::visibility::TransactionStatusLookup;

impl TransactionStatusLookup for TransactionManager {
    fn get_status(&self, txn_id: TransactionId) -> Option<TransactionState> {
        self.transactions.read().get(&txn_id).map(|t| t.state())
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/src/manager.rs` | Create | Transaction manager implementation |
| `ecsdb-txn/src/lib.rs` | Modify | Add manager module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_begin_commit() {
        let manager = TransactionManager::default();

        let handle = manager.begin().unwrap();
        let txn_id = handle.id();

        assert!(manager.get_status(txn_id).unwrap().is_active());

        handle.commit().unwrap();

        assert_eq!(
            manager.get_status(txn_id),
            Some(TransactionState::Committed)
        );
    }

    #[test]
    fn test_begin_abort() {
        let manager = TransactionManager::default();

        let handle = manager.begin().unwrap();
        let txn_id = handle.id();

        handle.abort().unwrap();

        assert_eq!(
            manager.get_status(txn_id),
            Some(TransactionState::Aborted)
        );
    }

    #[test]
    fn test_auto_abort_on_drop() {
        let manager = TransactionManager::default();
        let txn_id;

        {
            let handle = manager.begin().unwrap();
            txn_id = handle.id();
        }

        assert_eq!(
            manager.get_status(txn_id),
            Some(TransactionState::Aborted)
        );
    }

    #[test]
    fn test_snapshot_isolation() {
        let manager = TransactionManager::new(TransactionConfig {
            default_isolation: IsolationLevel::RepeatableRead,
            ..Default::default()
        });

        let handle = manager.begin().unwrap();
        let txn = handle.transaction().unwrap();

        assert!(txn.snapshot.is_some());
    }

    #[test]
    fn test_lock_acquisition() {
        let manager = TransactionManager::default();
        let handle = manager.begin().unwrap();

        let resource = LockResource::entity(uuid::Uuid::new_v4());

        assert!(handle.acquire_lock(resource.clone(), LockMode::Exclusive).unwrap());
        assert_eq!(handle.lock_count(), 1);

        assert!(handle.release_lock(&resource).unwrap());
        assert_eq!(handle.lock_count(), 0);
    }

    #[test]
    fn test_transaction_stats() {
        let manager = TransactionManager::default();

        let h1 = manager.begin().unwrap();
        let h2 = manager.begin().unwrap();

        assert_eq!(manager.stats().active_transactions.load(Ordering::Relaxed), 2);

        h1.commit().unwrap();
        h2.abort().unwrap();

        assert_eq!(manager.stats().transactions_committed.load(Ordering::Relaxed), 1);
        assert_eq!(manager.stats().transactions_aborted.load(Ordering::Relaxed), 1);
        assert_eq!(manager.stats().active_transactions.load(Ordering::Relaxed), 0);
    }
}
```

## Performance Considerations
- RwLock for transaction map allows concurrent reads
- Lock tracker uses SmallVec for typical transaction sizes
- Snapshot creation scans active transactions once
- Auto-abort on drop prevents resource leaks

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] WAL integration tested
- [ ] SSI integration tested
- [ ] Documentation added for public types
