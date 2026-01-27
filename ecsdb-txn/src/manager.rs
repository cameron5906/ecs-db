//! Transaction manager for coordinating transaction lifecycle.
//!
//! This module provides the `TransactionManager` that coordinates
//! all transaction operations including begin, commit, and abort.

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::RwLock;

use crate::error::{TxnError, TxnResult};
use crate::id::{TransactionId, TransactionIdGenerator};
use crate::snapshot::Snapshot;
use crate::state::{IsolationLevel, Transaction, TransactionState};

/// Configuration for the transaction manager.
#[derive(Debug, Clone)]
pub struct TxnManagerConfig {
    /// Default isolation level for new transactions.
    pub default_isolation: IsolationLevel,
    /// Maximum number of active transactions.
    pub max_active_transactions: usize,
    /// Lock wait timeout in milliseconds.
    pub lock_wait_timeout_ms: u64,
}

impl Default for TxnManagerConfig {
    fn default() -> Self {
        Self {
            default_isolation: IsolationLevel::RepeatableRead,
            max_active_transactions: 10000,
            lock_wait_timeout_ms: 30000,
        }
    }
}

/// Internal state of a managed transaction.
#[derive(Debug)]
struct ManagedTransaction {
    /// The transaction state.
    transaction: Transaction,
}

/// Transaction manager for coordinating transaction operations.
///
/// This is a stub implementation that will be expanded in future tickets.
#[derive(Debug)]
pub struct TransactionManager {
    /// Configuration.
    config: TxnManagerConfig,
    /// Transaction ID generator.
    id_gen: TransactionIdGenerator,
    /// Active transactions.
    active: RwLock<HashMap<TransactionId, ManagedTransaction>>,
    /// Minimum active transaction ID (for snapshot calculation).
    xmin: RwLock<TransactionId>,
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
            xmin: RwLock::new(TransactionId::FIRST_NORMAL),
        }
    }

    /// Begin a new transaction.
    pub fn begin(&self) -> TxnResult<TransactionId> {
        self.begin_with_isolation(self.config.default_isolation)
    }

    /// Begin a new transaction with a specific isolation level.
    pub fn begin_with_isolation(&self, isolation: IsolationLevel) -> TxnResult<TransactionId> {
        let txn_id = self.id_gen.next();
        let transaction = Transaction::with_isolation(txn_id, isolation);

        let mut active = self.active.write();

        // Check max active transactions
        if active.len() >= self.config.max_active_transactions {
            return Err(TxnError::Internal(
                "Maximum active transactions reached".to_string(),
            ));
        }

        let managed = ManagedTransaction { transaction };

        active.insert(txn_id, managed);

        Ok(txn_id)
    }

    /// Begin a read-only transaction.
    pub fn begin_read_only(&self) -> TxnResult<TransactionId> {
        let txn_id = self.id_gen.next();
        let transaction = Transaction::read_only(txn_id);

        let mut active = self.active.write();

        if active.len() >= self.config.max_active_transactions {
            return Err(TxnError::Internal(
                "Maximum active transactions reached".to_string(),
            ));
        }

        let managed = ManagedTransaction { transaction };

        active.insert(txn_id, managed);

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

        // Build snapshot from active transactions
        let xmin = *self.xmin.read();
        let xmax = self.id_gen.current();
        let xip: Vec<_> = active
            .keys()
            .filter(|&&id| id != txn_id && id >= xmin && id < xmax)
            .copied()
            .collect();

        Ok(Snapshot::new(txn_id, xmin, xmax, xip))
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

        if !managed.transaction.commit() {
            return Err(TxnError::NotActive(txn_id));
        }

        // Remove from active set
        active.remove(&txn_id);

        // Update xmin if needed
        self.update_xmin(&active);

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

        if managed.transaction.state().is_aborted() {
            return Err(TxnError::AlreadyAborted(txn_id));
        }

        if !managed.transaction.abort() {
            return Err(TxnError::NotActive(txn_id));
        }

        // Remove from active set
        active.remove(&txn_id);

        // Update xmin if needed
        self.update_xmin(&active);

        Ok(())
    }

    /// Get the state of a transaction.
    pub fn get_state(&self, txn_id: TransactionId) -> TxnResult<TransactionState> {
        let active = self.active.read();

        if let Some(managed) = active.get(&txn_id) {
            Ok(managed.transaction.state())
        } else {
            // Transaction not in active set - could be committed or not exist
            Err(TxnError::TransactionNotFound(txn_id))
        }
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
}
