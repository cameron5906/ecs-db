//! Transaction manager for coordinating transaction lifecycle.
//!
//! This module provides the `TransactionManager` that coordinates
//! all transaction operations including begin, commit, and abort. It
//! integrates with the lock manager for concurrency control, the SSI
//! manager for serializable isolation, and optionally a WAL writer for
//! durability.
//!
//! # Example
//!
//! ```rust
//! use std::sync::Arc;
//! use ecsdb_txn::manager::{TransactionManager, TxnManagerConfig};
//! use ecsdb_txn::state::IsolationLevel;
//!
//! let manager = Arc::new(TransactionManager::new());
//!
//! // Begin a transaction
//! let txn_id = manager.begin().unwrap();
//!
//! // Get a snapshot
//! let snapshot = manager.get_snapshot(txn_id).unwrap();
//!
//! // Commit
//! manager.commit(txn_id).unwrap();
//! ```

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::RwLock;

use crate::error::{TxnError, TxnResult};
use crate::id::{TransactionId, TransactionIdGenerator};
use crate::lock::{LockManager, LockMode, LockResource, LockResult, TransactionLockTracker};
use crate::snapshot::Snapshot;
use crate::ssi::SsiManager;
use crate::state::{IsolationLevel, Transaction, TransactionState};
use crate::visibility::TransactionStatusLookup;

// ============================================================================
// WAL Writer Trait
// ============================================================================

/// Trait for Write-Ahead Log operations.
///
/// This trait defines the interface for WAL integration. The actual
/// implementation will be provided in TICKET-11-013.
pub trait WalWriter: Send + Sync + std::fmt::Debug {
    /// Write a begin record for a transaction.
    fn write_begin(&self, txn_id: TransactionId) -> TxnResult<()>;
    /// Write a commit record for a transaction.
    fn write_commit(&self, txn_id: TransactionId) -> TxnResult<()>;
    /// Write an abort record for a transaction.
    fn write_abort(&self, txn_id: TransactionId) -> TxnResult<()>;
    /// Flush the WAL to durable storage.
    fn flush(&self) -> TxnResult<()>;
}

/// A no-op WAL writer for testing or when durability is not required.
#[derive(Debug, Default)]
pub struct NoOpWalWriter;

impl WalWriter for NoOpWalWriter {
    fn write_begin(&self, _txn_id: TransactionId) -> TxnResult<()> {
        Ok(())
    }
    fn write_commit(&self, _txn_id: TransactionId) -> TxnResult<()> {
        Ok(())
    }
    fn write_abort(&self, _txn_id: TransactionId) -> TxnResult<()> {
        Ok(())
    }
    fn flush(&self) -> TxnResult<()> {
        Ok(())
    }
}

// ============================================================================
// Configuration
// ============================================================================

/// Configuration for the transaction manager.
#[derive(Debug, Clone)]
pub struct TxnManagerConfig {
    /// Default isolation level for new transactions.
    pub default_isolation: IsolationLevel,
    /// Maximum number of active transactions.
    pub max_active_transactions: usize,
    /// Lock wait timeout in milliseconds.
    pub lock_wait_timeout_ms: u64,
    /// Default transaction timeout.
    pub default_timeout: Duration,
    /// Whether SSI validation is enabled for serializable transactions.
    pub enable_ssi: bool,
}

impl Default for TxnManagerConfig {
    fn default() -> Self {
        Self {
            default_isolation: IsolationLevel::RepeatableRead,
            max_active_transactions: 10000,
            lock_wait_timeout_ms: 30000,
            default_timeout: Duration::from_secs(300),
            enable_ssi: true,
        }
    }
}

impl TxnManagerConfig {
    /// Create a new config with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the default isolation level.
    pub fn default_isolation(mut self, level: IsolationLevel) -> Self {
        self.default_isolation = level;
        self
    }

    /// Set the maximum active transactions.
    pub fn max_active_transactions(mut self, max: usize) -> Self {
        self.max_active_transactions = max;
        self
    }

    /// Set the lock wait timeout in milliseconds.
    pub fn lock_wait_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.lock_wait_timeout_ms = timeout_ms;
        self
    }

    /// Set the default transaction timeout.
    pub fn default_timeout(mut self, timeout: Duration) -> Self {
        self.default_timeout = timeout;
        self
    }

    /// Set whether SSI is enabled.
    pub fn enable_ssi(mut self, enable: bool) -> Self {
        self.enable_ssi = enable;
        self
    }
}

// ============================================================================
// Transaction Options
// ============================================================================

/// Options for beginning a transaction.
#[derive(Debug, Clone, Default)]
pub struct TransactionOptions {
    /// Isolation level (uses default if None).
    pub isolation: Option<IsolationLevel>,
    /// Whether the transaction is read-only.
    pub read_only: bool,
    /// Custom timeout (uses default if None).
    pub timeout: Option<Duration>,
}

impl TransactionOptions {
    /// Create new default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the isolation level.
    pub fn isolation(mut self, level: IsolationLevel) -> Self {
        self.isolation = Some(level);
        self
    }

    /// Mark as read-only.
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    /// Set a custom timeout.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
}

// ============================================================================
// Transaction Statistics
// ============================================================================

/// Statistics about transaction operations.
#[derive(Debug, Default)]
pub struct TransactionStats {
    /// Number of transactions started.
    pub transactions_started: AtomicU64,
    /// Number of transactions committed.
    pub transactions_committed: AtomicU64,
    /// Number of transactions aborted.
    pub transactions_aborted: AtomicU64,
    /// Number of transactions timed out.
    pub transactions_timed_out: AtomicU64,
    /// Current number of active transactions.
    active_transactions: AtomicU64,
}

impl TransactionStats {
    /// Create new statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get the number of active transactions.
    pub fn active_transactions(&self) -> u64 {
        self.active_transactions.load(Ordering::Relaxed)
    }

    /// Record a transaction start.
    fn record_start(&self) {
        self.transactions_started.fetch_add(1, Ordering::Relaxed);
        self.active_transactions.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a transaction commit.
    fn record_commit(&self) {
        self.transactions_committed.fetch_add(1, Ordering::Relaxed);
        self.active_transactions.fetch_sub(1, Ordering::Relaxed);
    }

    /// Record a transaction abort.
    fn record_abort(&self) {
        self.transactions_aborted.fetch_add(1, Ordering::Relaxed);
        self.active_transactions.fetch_sub(1, Ordering::Relaxed);
    }

    /// Record a transaction timeout.
    fn record_timeout(&self) {
        self.transactions_timed_out.fetch_add(1, Ordering::Relaxed);
    }

    /// Get a snapshot of all statistics.
    pub fn snapshot(&self) -> TransactionStatsSnapshot {
        TransactionStatsSnapshot {
            transactions_started: self.transactions_started.load(Ordering::Relaxed),
            transactions_committed: self.transactions_committed.load(Ordering::Relaxed),
            transactions_aborted: self.transactions_aborted.load(Ordering::Relaxed),
            transactions_timed_out: self.transactions_timed_out.load(Ordering::Relaxed),
            active_transactions: self.active_transactions.load(Ordering::Relaxed),
        }
    }
}

/// A point-in-time snapshot of transaction statistics.
#[derive(Debug, Clone, Default)]
pub struct TransactionStatsSnapshot {
    /// Number of transactions started.
    pub transactions_started: u64,
    /// Number of transactions committed.
    pub transactions_committed: u64,
    /// Number of transactions aborted.
    pub transactions_aborted: u64,
    /// Number of transactions timed out.
    pub transactions_timed_out: u64,
    /// Current number of active transactions.
    pub active_transactions: u64,
}

impl TransactionStatsSnapshot {
    /// Calculate the commit rate (0.0 to 1.0).
    pub fn commit_rate(&self) -> f64 {
        let total = self.transactions_committed + self.transactions_aborted;
        if total == 0 {
            0.0
        } else {
            self.transactions_committed as f64 / total as f64
        }
    }
}

// ============================================================================
// Managed Transaction
// ============================================================================

/// Internal state of a managed transaction.
#[derive(Debug)]
struct ManagedTransaction {
    /// The transaction state.
    transaction: Transaction,
    /// When the transaction started.
    started_at: Instant,
    /// Custom timeout for this transaction (None uses default).
    timeout: Option<Duration>,
    /// Lock tracker for this transaction.
    lock_tracker: TransactionLockTracker,
}

impl ManagedTransaction {
    /// Create a new managed transaction.
    fn new(transaction: Transaction, timeout: Option<Duration>) -> Self {
        Self {
            transaction,
            started_at: Instant::now(),
            timeout,
            lock_tracker: TransactionLockTracker::new(),
        }
    }

    /// Check if this transaction has exceeded its timeout.
    fn is_timed_out(&self, default_timeout: Duration) -> bool {
        let timeout = self.timeout.unwrap_or(default_timeout);
        self.started_at.elapsed() > timeout
    }
}

// ============================================================================
// Transaction Manager
// ============================================================================

/// Transaction manager for coordinating transaction operations.
///
/// The transaction manager is the central coordinator for all transaction
/// lifecycle operations. It manages:
///
/// - Transaction begin, commit, and abort
/// - Snapshot creation for MVCC
/// - Lock management coordination
/// - SSI validation for serializable transactions
/// - Transaction timeout handling
pub struct TransactionManager {
    /// Configuration.
    config: TxnManagerConfig,
    /// Transaction ID generator.
    id_gen: TransactionIdGenerator,
    /// Active transactions.
    active: RwLock<HashMap<TransactionId, ManagedTransaction>>,
    /// Committed/aborted transactions kept for visibility.
    finished: RwLock<HashMap<TransactionId, TransactionState>>,
    /// Minimum active transaction ID (for snapshot calculation).
    xmin: RwLock<TransactionId>,
    /// Lock manager for concurrency control.
    lock_manager: Arc<LockManager>,
    /// SSI manager for serializable isolation.
    ssi_manager: SsiManager,
    /// Optional WAL writer for durability.
    wal_writer: Option<Arc<dyn WalWriter>>,
    /// Transaction statistics.
    stats: TransactionStats,
}

impl TransactionManager {
    /// Create a new transaction manager with default configuration.
    pub fn new() -> Self {
        Self::with_config(TxnManagerConfig::default())
    }

    /// Create a new transaction manager with custom configuration.
    pub fn with_config(config: TxnManagerConfig) -> Self {
        Self {
            config,
            id_gen: TransactionIdGenerator::new(),
            active: RwLock::new(HashMap::new()),
            finished: RwLock::new(HashMap::new()),
            xmin: RwLock::new(TransactionId::FIRST_NORMAL),
            lock_manager: Arc::new(LockManager::new()),
            ssi_manager: SsiManager::new(),
            wal_writer: None,
            stats: TransactionStats::new(),
        }
    }

    /// Set a custom lock manager.
    pub fn with_lock_manager(mut self, lock_manager: Arc<LockManager>) -> Self {
        self.lock_manager = lock_manager;
        self
    }

    /// Set a WAL writer for durability.
    pub fn with_wal_writer(mut self, wal: Arc<dyn WalWriter>) -> Self {
        self.wal_writer = Some(wal);
        self
    }

    /// Begin a new transaction with default options.
    pub fn begin(&self) -> TxnResult<TransactionId> {
        self.begin_with_options(TransactionOptions::default())
    }

    /// Begin a new transaction with a specific isolation level.
    pub fn begin_with_isolation(&self, isolation: IsolationLevel) -> TxnResult<TransactionId> {
        self.begin_with_options(TransactionOptions::new().isolation(isolation))
    }

    /// Begin a read-only transaction.
    pub fn begin_read_only(&self) -> TxnResult<TransactionId> {
        self.begin_with_options(TransactionOptions::new().read_only())
    }

    /// Begin a new transaction with custom options.
    pub fn begin_with_options(&self, options: TransactionOptions) -> TxnResult<TransactionId> {
        let mut active = self.active.write();

        // Check max active transactions
        if active.len() >= self.config.max_active_transactions {
            return Err(TxnError::Internal(
                "Maximum active transactions reached".to_string(),
            ));
        }

        let txn_id = self.id_gen.next();
        let isolation = options.isolation.unwrap_or(self.config.default_isolation);

        let transaction = if options.read_only {
            Transaction::read_only(txn_id)
        } else {
            Transaction::with_isolation(txn_id, isolation)
        };

        // Write to WAL if available
        if let Some(ref wal) = self.wal_writer {
            wal.write_begin(txn_id)?;
        }

        // Register with SSI manager for serializable transactions
        if isolation == IsolationLevel::Serializable && self.config.enable_ssi {
            let snapshot = self.create_snapshot_internal(&active, txn_id);
            self.ssi_manager.register_transaction(txn_id, snapshot);
        }

        let managed = ManagedTransaction::new(transaction, options.timeout);
        active.insert(txn_id, managed);

        self.stats.record_start();

        Ok(txn_id)
    }

    /// Get a snapshot for a transaction.
    pub fn get_snapshot(&self, txn_id: TransactionId) -> TxnResult<Snapshot> {
        let active = self.active.read();

        let managed = active
            .get(&txn_id)
            .ok_or(TxnError::TransactionNotFound(txn_id))?;

        if !managed.transaction.state().is_active() {
            return Err(TxnError::NotActive(txn_id));
        }

        Ok(self.create_snapshot_internal(&active, txn_id))
    }

    /// Create a snapshot from the current active transactions.
    fn create_snapshot_internal(
        &self,
        active: &HashMap<TransactionId, ManagedTransaction>,
        txn_id: TransactionId,
    ) -> Snapshot {
        let xmin = *self.xmin.read();
        let xmax = self.id_gen.current();
        let xip: Vec<_> = active
            .keys()
            .filter(|&&id| id != txn_id && id >= xmin && id < xmax)
            .copied()
            .collect();

        Snapshot::new(txn_id, xmin, xmax, xip)
    }

    /// Commit a transaction.
    pub fn commit(&self, txn_id: TransactionId) -> TxnResult<()> {
        let mut active = self.active.write();

        let managed = active
            .get_mut(&txn_id)
            .ok_or(TxnError::TransactionNotFound(txn_id))?;

        if managed.transaction.state().is_committed() {
            return Err(TxnError::AlreadyCommitted(txn_id));
        }

        if managed.transaction.state().is_aborted() {
            return Err(TxnError::AlreadyAborted(txn_id));
        }

        // SSI validation for serializable transactions
        let isolation = managed.transaction.isolation_level();
        if isolation == IsolationLevel::Serializable && self.config.enable_ssi {
            if let Err(reason) = self.ssi_manager.check_safe_to_commit(txn_id) {
                // Abort the transaction due to serialization failure
                drop(active); // Release lock before calling abort
                self.abort(txn_id)?;
                return Err(TxnError::SerializationFailure(reason.to_string()));
            }
        }

        // Write commit to WAL
        if let Some(ref wal) = self.wal_writer {
            wal.write_commit(txn_id)?;
            wal.flush()?;
        }

        if !managed.transaction.commit() {
            return Err(TxnError::NotActive(txn_id));
        }

        // Release all locks
        self.lock_manager.release_all_for_transaction(txn_id);

        // Commit in SSI manager
        if isolation == IsolationLevel::Serializable && self.config.enable_ssi {
            let _ = self.ssi_manager.commit(txn_id);
        }

        // Record final state and remove from active
        self.finished.write().insert(txn_id, TransactionState::Committed);
        active.remove(&txn_id);

        // Update xmin if needed
        self.update_xmin(&active);

        self.stats.record_commit();

        Ok(())
    }

    /// Abort a transaction.
    pub fn abort(&self, txn_id: TransactionId) -> TxnResult<()> {
        let mut active = self.active.write();

        let managed = active
            .get_mut(&txn_id)
            .ok_or(TxnError::TransactionNotFound(txn_id))?;

        if managed.transaction.state().is_committed() {
            return Err(TxnError::AlreadyCommitted(txn_id));
        }

        // Already aborted is not an error - just return
        if managed.transaction.state().is_aborted() {
            return Ok(());
        }

        // Write abort to WAL
        if let Some(ref wal) = self.wal_writer {
            wal.write_abort(txn_id)?;
        }

        if !managed.transaction.abort() {
            return Err(TxnError::NotActive(txn_id));
        }

        // Release all locks
        self.lock_manager.release_all_for_transaction(txn_id);

        // Abort in SSI manager
        let isolation = managed.transaction.isolation_level();
        if isolation == IsolationLevel::Serializable && self.config.enable_ssi {
            self.ssi_manager.abort(txn_id);
        }

        // Record final state and remove from active
        self.finished.write().insert(txn_id, TransactionState::Aborted);
        active.remove(&txn_id);

        // Update xmin if needed
        self.update_xmin(&active);

        self.stats.record_abort();

        Ok(())
    }

    /// Get the state of a transaction.
    pub fn get_state(&self, txn_id: TransactionId) -> TxnResult<TransactionState> {
        // Check active first
        let active = self.active.read();
        if let Some(managed) = active.get(&txn_id) {
            return Ok(managed.transaction.state());
        }
        drop(active);

        // Check finished transactions
        let finished = self.finished.read();
        if let Some(&state) = finished.get(&txn_id) {
            return Ok(state);
        }

        Err(TxnError::TransactionNotFound(txn_id))
    }

    /// Check if a transaction is active.
    pub fn is_active(&self, txn_id: TransactionId) -> bool {
        let active = self.active.read();
        active
            .get(&txn_id)
            .is_some_and(|m| m.transaction.state().is_active())
    }

    /// Get the count of active transactions.
    pub fn active_count(&self) -> usize {
        self.active.read().len()
    }

    /// Get the current xmin (oldest active transaction).
    pub fn xmin(&self) -> TransactionId {
        *self.xmin.read()
    }

    /// Get the lock manager.
    pub fn lock_manager(&self) -> &Arc<LockManager> {
        &self.lock_manager
    }

    /// Get the SSI manager.
    pub fn ssi_manager(&self) -> &SsiManager {
        &self.ssi_manager
    }

    /// Get the transaction statistics.
    pub fn stats(&self) -> &TransactionStats {
        &self.stats
    }

    /// Get the configuration.
    pub fn config(&self) -> &TxnManagerConfig {
        &self.config
    }

    /// Acquire a lock for a transaction.
    pub fn acquire_lock(
        &self,
        txn_id: TransactionId,
        resource: LockResource,
        mode: LockMode,
    ) -> TxnResult<LockResult> {
        let active = self.active.read();
        let managed = active
            .get(&txn_id)
            .ok_or(TxnError::TransactionNotFound(txn_id))?;

        if !managed.transaction.state().is_active() {
            return Err(TxnError::NotActive(txn_id));
        }

        let timeout = Duration::from_millis(self.config.lock_wait_timeout_ms);
        let result = self.lock_manager.acquire(txn_id, resource.clone(), mode, timeout)?;

        if result.is_success() {
            // Track the lock - need write access
            drop(active);
            let mut active_write = self.active.write();
            if let Some(managed) = active_write.get_mut(&txn_id) {
                managed.lock_tracker.add(resource, mode);
            }
        }

        Ok(result)
    }

    /// Release a lock for a transaction.
    pub fn release_lock(&self, txn_id: TransactionId, resource: &LockResource) -> TxnResult<bool> {
        let mut active = self.active.write();
        let managed = active
            .get_mut(&txn_id)
            .ok_or(TxnError::TransactionNotFound(txn_id))?;

        let released = self.lock_manager.release(txn_id, resource)?;
        if released {
            managed.lock_tracker.remove(resource);
        }

        Ok(released)
    }

    /// Get the lock count for a transaction.
    pub fn lock_count(&self, txn_id: TransactionId) -> TxnResult<usize> {
        let active = self.active.read();
        let managed = active
            .get(&txn_id)
            .ok_or(TxnError::TransactionNotFound(txn_id))?;

        Ok(managed.lock_tracker.count())
    }

    /// Check for timed-out transactions.
    pub fn check_timeouts(&self) -> Vec<TransactionId> {
        let active = self.active.read();
        active
            .iter()
            .filter(|(_, m)| m.is_timed_out(self.config.default_timeout))
            .map(|(&id, _)| id)
            .collect()
    }

    /// Abort all timed-out transactions.
    ///
    /// Returns the number of transactions aborted.
    pub fn abort_timed_out(&self) -> usize {
        let timed_out = self.check_timeouts();
        let count = timed_out.len();

        for txn_id in timed_out {
            if self.abort(txn_id).is_ok() {
                self.stats.record_timeout();
            }
        }

        count
    }

    /// Clean up finished transactions older than the given transaction ID.
    pub fn cleanup_finished(&self, before: TransactionId) {
        let mut finished = self.finished.write();
        finished.retain(|&id, _| id >= before);
    }

    /// Update xmin based on active transactions.
    fn update_xmin(&self, active: &HashMap<TransactionId, ManagedTransaction>) {
        let new_xmin = active
            .keys()
            .min()
            .copied()
            .unwrap_or_else(|| self.id_gen.current());

        let mut xmin = self.xmin.write();
        if new_xmin > *xmin {
            *xmin = new_xmin;
        }
    }
}

impl Default for TransactionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for TransactionManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TransactionManager")
            .field("active_count", &self.active_count())
            .field("xmin", &self.xmin())
            .field("stats", &self.stats.snapshot())
            .finish()
    }
}

// ============================================================================
// TransactionStatusLookup Implementation
// ============================================================================

impl TransactionStatusLookup for TransactionManager {
    fn get_status(&self, txn_id: TransactionId) -> Option<TransactionState> {
        // Check active first
        if let Some(managed) = self.active.read().get(&txn_id) {
            return Some(managed.transaction.state());
        }

        // Check finished
        self.finished.read().get(&txn_id).copied()
    }
}

/// A handle to an active transaction.
///
/// This provides a convenient RAII-style wrapper for transaction management.
pub struct TransactionHandle {
    manager: Arc<TransactionManager>,
    txn_id: TransactionId,
    committed: bool,
}

impl TransactionHandle {
    /// Create a new transaction handle.
    pub fn new(manager: Arc<TransactionManager>, txn_id: TransactionId) -> Self {
        Self {
            manager,
            txn_id,
            committed: false,
        }
    }

    /// Get the transaction ID.
    pub fn id(&self) -> TransactionId {
        self.txn_id
    }

    /// Get a snapshot for this transaction.
    pub fn snapshot(&self) -> TxnResult<Snapshot> {
        self.manager.get_snapshot(self.txn_id)
    }

    /// Commit the transaction.
    pub fn commit(mut self) -> TxnResult<()> {
        self.manager.commit(self.txn_id)?;
        self.committed = true;
        Ok(())
    }

    /// Abort the transaction.
    pub fn abort(mut self) -> TxnResult<()> {
        self.manager.abort(self.txn_id)?;
        self.committed = true; // Prevent drop from aborting again
        Ok(())
    }
}

impl Drop for TransactionHandle {
    fn drop(&mut self) {
        if !self.committed {
            // Auto-abort on drop
            let _ = self.manager.abort(self.txn_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_txn_manager_config_default() {
        let config = TxnManagerConfig::default();
        assert_eq!(config.default_isolation, IsolationLevel::RepeatableRead);
        assert_eq!(config.max_active_transactions, 10000);
    }

    #[test]
    fn test_txn_manager_new() {
        let manager = TransactionManager::new();
        assert_eq!(manager.active_count(), 0);
    }

    #[test]
    fn test_txn_manager_begin() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        assert!(txn_id.is_normal());
        assert_eq!(manager.active_count(), 1);
        assert!(manager.is_active(txn_id));
    }

    #[test]
    fn test_txn_manager_begin_with_isolation() {
        let manager = TransactionManager::new();
        let txn_id = manager
            .begin_with_isolation(IsolationLevel::Serializable)
            .unwrap();

        assert!(manager.is_active(txn_id));
    }

    #[test]
    fn test_txn_manager_begin_read_only() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin_read_only().unwrap();

        assert!(manager.is_active(txn_id));
    }

    #[test]
    fn test_txn_manager_commit() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        manager.commit(txn_id).unwrap();

        assert!(!manager.is_active(txn_id));
        assert_eq!(manager.active_count(), 0);
    }

    #[test]
    fn test_txn_manager_abort() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        manager.abort(txn_id).unwrap();

        assert!(!manager.is_active(txn_id));
        assert_eq!(manager.active_count(), 0);
    }

    #[test]
    fn test_txn_manager_double_commit() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        manager.commit(txn_id).unwrap();
        let result = manager.commit(txn_id);

        assert!(result.is_err());
    }

    #[test]
    fn test_txn_manager_commit_after_abort() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        manager.abort(txn_id).unwrap();
        let result = manager.commit(txn_id);

        assert!(result.is_err());
    }

    #[test]
    fn test_txn_manager_get_snapshot() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        let snapshot = manager.get_snapshot(txn_id).unwrap();

        assert_eq!(snapshot.xid(), txn_id);
    }

    #[test]
    fn test_txn_manager_get_state() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        let state = manager.get_state(txn_id).unwrap();
        assert!(state.is_active());
    }

    #[test]
    fn test_txn_manager_xmin_updates() {
        let manager = TransactionManager::new();

        let txn1 = manager.begin().unwrap();
        let txn2 = manager.begin().unwrap();

        // xmin should be txn1
        assert_eq!(manager.xmin(), txn1);

        manager.commit(txn1).unwrap();

        // xmin should now be txn2
        assert_eq!(manager.xmin(), txn2);
    }

    #[test]
    fn test_txn_manager_max_active() {
        let config = TxnManagerConfig {
            max_active_transactions: 2,
            ..Default::default()
        };
        let manager = TransactionManager::with_config(config);

        manager.begin().unwrap();
        manager.begin().unwrap();

        let result = manager.begin();
        assert!(result.is_err());
    }

    #[test]
    fn test_transaction_handle_commit() {
        let manager = Arc::new(TransactionManager::new());
        let txn_id = manager.begin().unwrap();
        let handle = TransactionHandle::new(Arc::clone(&manager), txn_id);

        handle.commit().unwrap();

        assert!(!manager.is_active(txn_id));
    }

    #[test]
    fn test_transaction_handle_abort_on_drop() {
        let manager = Arc::new(TransactionManager::new());
        let txn_id = manager.begin().unwrap();

        {
            let _handle = TransactionHandle::new(Arc::clone(&manager), txn_id);
            // Handle dropped without commit
        }

        assert!(!manager.is_active(txn_id));
    }

    #[test]
    fn test_transaction_handle_snapshot() {
        let manager = Arc::new(TransactionManager::new());
        let txn_id = manager.begin().unwrap();
        let handle = TransactionHandle::new(Arc::clone(&manager), txn_id);

        let snapshot = handle.snapshot().unwrap();
        assert_eq!(snapshot.xid(), txn_id);
    }

    #[test]
    fn test_transaction_status_lookup() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        let status = manager.get_status(txn_id);
        assert!(status.is_some());
        assert!(status.unwrap().is_active());

        manager.commit(txn_id).unwrap();

        let status = manager.get_status(txn_id);
        assert!(status.is_some());
        assert!(status.unwrap().is_committed());
    }

    #[test]
    fn test_transaction_status_lookup_aborted() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        manager.abort(txn_id).unwrap();

        let status = manager.get_status(txn_id);
        assert!(status.is_some());
        assert!(status.unwrap().is_aborted());
    }

    #[test]
    fn test_transaction_status_lookup_not_found() {
        let manager = TransactionManager::new();
        let status = manager.get_status(TransactionId::new(999));
        assert!(status.is_none());
    }

    #[test]
    fn test_acquire_and_release_lock() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        let resource = LockResource::Entity(uuid::Uuid::new_v4());
        let result = manager.acquire_lock(txn_id, resource.clone(), LockMode::Exclusive).unwrap();
        assert!(result.is_success());

        let count = manager.lock_count(txn_id).unwrap();
        assert_eq!(count, 1);

        let released = manager.release_lock(txn_id, &resource).unwrap();
        assert!(released);

        let count = manager.lock_count(txn_id).unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn test_lock_released_on_commit() {
        let manager = TransactionManager::new();
        let txn1 = manager.begin().unwrap();

        let resource = LockResource::Entity(uuid::Uuid::new_v4());
        manager.acquire_lock(txn1, resource.clone(), LockMode::Exclusive).unwrap();

        manager.commit(txn1).unwrap();

        let txn2 = manager.begin().unwrap();
        let result = manager.acquire_lock(txn2, resource, LockMode::Exclusive).unwrap();
        assert!(result.is_success());
    }

    #[test]
    fn test_lock_released_on_abort() {
        let manager = TransactionManager::new();
        let txn1 = manager.begin().unwrap();

        let resource = LockResource::Entity(uuid::Uuid::new_v4());
        manager.acquire_lock(txn1, resource.clone(), LockMode::Exclusive).unwrap();

        manager.abort(txn1).unwrap();

        let txn2 = manager.begin().unwrap();
        let result = manager.acquire_lock(txn2, resource, LockMode::Exclusive).unwrap();
        assert!(result.is_success());
    }

    #[test]
    fn test_transaction_stats() {
        let manager = TransactionManager::new();

        let stats = manager.stats().snapshot();
        assert_eq!(stats.transactions_started, 0);
        assert_eq!(stats.transactions_committed, 0);
        assert_eq!(stats.transactions_aborted, 0);
        assert_eq!(stats.active_transactions, 0);

        let txn1 = manager.begin().unwrap();
        let txn2 = manager.begin().unwrap();

        let stats = manager.stats().snapshot();
        assert_eq!(stats.transactions_started, 2);
        assert_eq!(stats.active_transactions, 2);

        manager.commit(txn1).unwrap();

        let stats = manager.stats().snapshot();
        assert_eq!(stats.transactions_committed, 1);
        assert_eq!(stats.active_transactions, 1);

        manager.abort(txn2).unwrap();

        let stats = manager.stats().snapshot();
        assert_eq!(stats.transactions_aborted, 1);
        assert_eq!(stats.active_transactions, 0);
    }

    #[test]
    fn test_stats_commit_rate() {
        let snapshot = TransactionStatsSnapshot {
            transactions_started: 10,
            transactions_committed: 8,
            transactions_aborted: 2,
            transactions_timed_out: 0,
            active_transactions: 0,
        };

        assert!((snapshot.commit_rate() - 0.8).abs() < 0.001);
    }

    #[test]
    fn test_stats_commit_rate_zero() {
        let snapshot = TransactionStatsSnapshot::default();
        assert_eq!(snapshot.commit_rate(), 0.0);
    }

    #[test]
    fn test_transaction_options_builder() {
        let options = TransactionOptions::new()
            .isolation(IsolationLevel::Serializable)
            .read_only()
            .timeout(Duration::from_secs(60));

        assert_eq!(options.isolation, Some(IsolationLevel::Serializable));
        assert!(options.read_only);
        assert_eq!(options.timeout, Some(Duration::from_secs(60)));
    }

    #[test]
    fn test_config_builder() {
        let config = TxnManagerConfig::new()
            .default_isolation(IsolationLevel::Serializable)
            .max_active_transactions(100)
            .lock_wait_timeout_ms(5000)
            .default_timeout(Duration::from_secs(60))
            .enable_ssi(false);

        assert_eq!(config.default_isolation, IsolationLevel::Serializable);
        assert_eq!(config.max_active_transactions, 100);
        assert_eq!(config.lock_wait_timeout_ms, 5000);
        assert_eq!(config.default_timeout, Duration::from_secs(60));
        assert!(!config.enable_ssi);
    }

    #[test]
    fn test_check_timeouts_empty() {
        let manager = TransactionManager::new();
        let timed_out = manager.check_timeouts();
        assert!(timed_out.is_empty());
    }

    #[test]
    fn test_cleanup_finished() {
        let manager = TransactionManager::new();
        let txn1 = manager.begin().unwrap();
        let txn2 = manager.begin().unwrap();

        manager.commit(txn1).unwrap();
        manager.commit(txn2).unwrap();

        manager.cleanup_finished(txn2);
    }

    #[test]
    fn test_with_lock_manager() {
        let custom_lock_manager = Arc::new(LockManager::new());
        let manager = TransactionManager::new().with_lock_manager(Arc::clone(&custom_lock_manager));

        assert!(Arc::ptr_eq(manager.lock_manager(), &custom_lock_manager));
    }

    #[test]
    fn test_with_wal_writer() {
        let wal = Arc::new(NoOpWalWriter);
        let manager = TransactionManager::new().with_wal_writer(wal);

        let txn_id = manager.begin().unwrap();
        manager.commit(txn_id).unwrap();
    }

    #[test]
    fn test_noop_wal_writer() {
        let wal = NoOpWalWriter;
        let txn_id = TransactionId::new(1);

        assert!(wal.write_begin(txn_id).is_ok());
        assert!(wal.write_commit(txn_id).is_ok());
        assert!(wal.write_abort(txn_id).is_ok());
        assert!(wal.flush().is_ok());
    }

    #[test]
    fn test_serializable_transaction() {
        let config = TxnManagerConfig::new()
            .enable_ssi(true)
            .default_isolation(IsolationLevel::Serializable);
        let manager = TransactionManager::with_config(config);

        let txn_id = manager.begin().unwrap();
        assert!(manager.is_active(txn_id));

        manager.commit(txn_id).unwrap();
        assert!(!manager.is_active(txn_id));
    }

    #[test]
    fn test_manager_debug() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        let debug_str = format!("{:?}", manager);
        assert!(debug_str.contains("TransactionManager"));
        assert!(debug_str.contains("active_count"));

        manager.commit(txn_id).unwrap();
    }

    #[test]
    fn test_acquire_lock_inactive_transaction() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();
        manager.commit(txn_id).unwrap();

        let resource = LockResource::Entity(uuid::Uuid::new_v4());
        let result = manager.acquire_lock(txn_id, resource, LockMode::Exclusive);
        assert!(result.is_err());
    }

    #[test]
    fn test_release_lock_not_found() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        let resource = LockResource::Entity(uuid::Uuid::new_v4());
        let released = manager.release_lock(txn_id, &resource).unwrap();
        assert!(!released);
    }

    #[test]
    fn test_get_snapshot_after_commit_fails() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();
        manager.commit(txn_id).unwrap();

        let result = manager.get_snapshot(txn_id);
        assert!(result.is_err());
    }

    #[test]
    fn test_transaction_handle_abort() {
        let manager = Arc::new(TransactionManager::new());
        let txn_id = manager.begin().unwrap();
        let handle = TransactionHandle::new(Arc::clone(&manager), txn_id);

        handle.abort().unwrap();

        assert!(!manager.is_active(txn_id));
        let state = manager.get_state(txn_id).unwrap();
        assert!(state.is_aborted());
    }

    #[test]
    fn test_ssi_manager_accessor() {
        let manager = TransactionManager::new();
        let _ssi = manager.ssi_manager();
    }

    #[test]
    fn test_config_accessor() {
        let config = TxnManagerConfig::new().max_active_transactions(500);
        let manager = TransactionManager::with_config(config);

        assert_eq!(manager.config().max_active_transactions, 500);
    }

    #[test]
    fn test_double_abort_returns_error() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        manager.abort(txn_id).unwrap();
        let result = manager.abort(txn_id);
        assert!(result.is_err());
    }
}
