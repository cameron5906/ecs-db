//! Transactional constraint operations.
//!
//! This module integrates constraint checking with the transaction system,
//! ensuring constraint validation participates in transaction isolation and atomicity.
//!
//! # Overview
//!
//! Constraint index updates are tracked per transaction and can be rolled back
//! if a transaction aborts. The module implements a two-phase commit protocol:
//!
//! 1. **Prepare phase**: Validate all constraint operations and acquire locks
//! 2. **Commit phase**: Apply index changes and release locks
//!
//! # Example
//!
//! ```ignore
//! use ecsdb_core::constraint::transaction::{
//!     TransactionalConstraintManager, TxnId, ConstraintTxnContext,
//! };
//!
//! // Begin a transaction
//! let txn_id = TxnId::new(1);
//! let ctx = manager.begin_transaction(txn_id, read_ts, write_ts);
//!
//! // Add pending operations
//! ctx.lock().add_insert(constraint_id, key, entity_id);
//!
//! // Prepare and commit
//! manager.prepare(txn_id)?;
//! manager.commit(txn_id)?;
//! ```
//!
//! # Isolation
//!
//! Write locks prevent concurrent modifications to the same key. Each transaction
//! must acquire locks before modifying constraint indices.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use parking_lot::{Mutex, RwLock};
use uuid::Uuid;

use super::{ConstraintError, ConstraintId, ConstraintIndex, ExtractedKey};

/// Transaction ID for constraint operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TxnId(pub u64);

impl TxnId {
    /// A null transaction ID representing no transaction.
    pub const NONE: TxnId = TxnId(0);

    /// Create a new transaction ID.
    pub fn new(id: u64) -> Self {
        Self(id)
    }

    /// Get the underlying ID value.
    pub fn id(&self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for TxnId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TxnId({})", self.0)
    }
}

/// Transaction state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxnState {
    /// Transaction is active and accepting operations.
    Active,
    /// Transaction is in prepare phase (validating).
    Preparing,
    /// Transaction has been committed.
    Committed,
    /// Transaction has been aborted.
    Aborted,
}

impl TxnState {
    /// Check if the transaction is in a terminal state.
    pub fn is_terminal(&self) -> bool {
        matches!(self, TxnState::Committed | TxnState::Aborted)
    }
}

/// A pending index operation within a transaction.
#[derive(Debug, Clone)]
pub enum IndexOperation {
    /// Insert a new key.
    Insert {
        constraint_id: ConstraintId,
        key: ExtractedKey,
        entity_id: Uuid,
    },
    /// Remove an existing key.
    Remove {
        constraint_id: ConstraintId,
        key: ExtractedKey,
        entity_id: Uuid,
    },
    /// Update a key (remove old, insert new).
    Update {
        constraint_id: ConstraintId,
        old_key: ExtractedKey,
        new_key: ExtractedKey,
        entity_id: Uuid,
    },
}

impl IndexOperation {
    /// Get the constraint ID for this operation.
    pub fn constraint_id(&self) -> ConstraintId {
        match self {
            IndexOperation::Insert { constraint_id, .. } => *constraint_id,
            IndexOperation::Remove { constraint_id, .. } => *constraint_id,
            IndexOperation::Update { constraint_id, .. } => *constraint_id,
        }
    }

    /// Get the entity ID for this operation.
    pub fn entity_id(&self) -> Uuid {
        match self {
            IndexOperation::Insert { entity_id, .. } => *entity_id,
            IndexOperation::Remove { entity_id, .. } => *entity_id,
            IndexOperation::Update { entity_id, .. } => *entity_id,
        }
    }
}

/// Transaction context for constraint operations.
///
/// Tracks pending operations, locks, and transaction state.
pub struct ConstraintTxnContext {
    /// Transaction ID.
    pub txn_id: TxnId,
    /// Transaction state.
    pub state: TxnState,
    /// Read timestamp for snapshot.
    pub read_timestamp: u64,
    /// Write timestamp for modifications.
    pub write_timestamp: u64,
    /// Pending operations.
    pending_ops: Vec<IndexOperation>,
    /// Keys locked by this transaction (constraint_id -> keys).
    locked_keys: HashMap<ConstraintId, HashSet<Vec<u8>>>,
}

impl ConstraintTxnContext {
    /// Create a new transaction context.
    pub fn new(txn_id: TxnId, read_timestamp: u64, write_timestamp: u64) -> Self {
        Self {
            txn_id,
            state: TxnState::Active,
            read_timestamp,
            write_timestamp,
            pending_ops: Vec::new(),
            locked_keys: HashMap::new(),
        }
    }

    /// Add a pending insert operation.
    pub fn add_insert(&mut self, constraint_id: ConstraintId, key: ExtractedKey, entity_id: Uuid) {
        self.pending_ops.push(IndexOperation::Insert {
            constraint_id,
            key: key.clone(),
            entity_id,
        });
        self.locked_keys
            .entry(constraint_id)
            .or_default()
            .insert(key.as_bytes().to_vec());
    }

    /// Add a pending remove operation.
    pub fn add_remove(&mut self, constraint_id: ConstraintId, key: ExtractedKey, entity_id: Uuid) {
        self.pending_ops.push(IndexOperation::Remove {
            constraint_id,
            key,
            entity_id,
        });
    }

    /// Add a pending update operation.
    pub fn add_update(
        &mut self,
        constraint_id: ConstraintId,
        old_key: ExtractedKey,
        new_key: ExtractedKey,
        entity_id: Uuid,
    ) {
        self.pending_ops.push(IndexOperation::Update {
            constraint_id,
            old_key,
            new_key: new_key.clone(),
            entity_id,
        });
        self.locked_keys
            .entry(constraint_id)
            .or_default()
            .insert(new_key.as_bytes().to_vec());
    }

    /// Get pending operations.
    pub fn pending_ops(&self) -> &[IndexOperation] {
        &self.pending_ops
    }

    /// Get count of pending operations.
    pub fn pending_count(&self) -> usize {
        self.pending_ops.len()
    }

    /// Clear pending operations.
    pub fn clear_pending(&mut self) {
        self.pending_ops.clear();
    }

    /// Check if this transaction holds a lock on a key.
    pub fn holds_lock(&self, constraint_id: ConstraintId, key: &[u8]) -> bool {
        self.locked_keys
            .get(&constraint_id)
            .map(|keys| keys.contains(key))
            .unwrap_or(false)
    }

    /// Get count of locked keys.
    pub fn lock_count(&self) -> usize {
        self.locked_keys.values().map(|s| s.len()).sum()
    }

    /// Release all locks.
    pub fn release_locks(&mut self) {
        self.locked_keys.clear();
    }

    /// Check if transaction is active.
    pub fn is_active(&self) -> bool {
        self.state == TxnState::Active
    }
}

/// Manager for transactional constraint operations.
///
/// Provides two-phase commit protocol for constraint index updates:
/// 1. Prepare: Validate operations and acquire locks
/// 2. Commit: Apply changes and release locks
///
/// Abort releases all locks and discards pending operations.
pub struct TransactionalConstraintManager {
    /// Active transaction contexts.
    transactions: RwLock<HashMap<TxnId, Arc<Mutex<ConstraintTxnContext>>>>,
    /// Write-intent locks: (constraint_id, key_bytes) -> txn_id.
    write_locks: RwLock<HashMap<(ConstraintId, Vec<u8>), TxnId>>,
    /// Constraint indices.
    indices: RwLock<HashMap<ConstraintId, Arc<ConstraintIndex>>>,
}

impl Default for TransactionalConstraintManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TransactionalConstraintManager {
    /// Create a new transactional constraint manager.
    pub fn new() -> Self {
        Self {
            transactions: RwLock::new(HashMap::new()),
            write_locks: RwLock::new(HashMap::new()),
            indices: RwLock::new(HashMap::new()),
        }
    }

    /// Create a manager with pre-existing indices.
    pub fn with_indices(indices: HashMap<ConstraintId, Arc<ConstraintIndex>>) -> Self {
        Self {
            transactions: RwLock::new(HashMap::new()),
            write_locks: RwLock::new(HashMap::new()),
            indices: RwLock::new(indices),
        }
    }

    /// Add a constraint index.
    pub fn add_index(&self, constraint_id: ConstraintId, index: Arc<ConstraintIndex>) {
        self.indices.write().insert(constraint_id, index);
    }

    /// Remove a constraint index.
    pub fn remove_index(&self, constraint_id: &ConstraintId) -> Option<Arc<ConstraintIndex>> {
        self.indices.write().remove(constraint_id)
    }

    /// Get a constraint index.
    pub fn get_index(&self, constraint_id: &ConstraintId) -> Option<Arc<ConstraintIndex>> {
        self.indices.read().get(constraint_id).cloned()
    }

    /// Begin a new transaction.
    pub fn begin_transaction(
        &self,
        txn_id: TxnId,
        read_timestamp: u64,
        write_timestamp: u64,
    ) -> Arc<Mutex<ConstraintTxnContext>> {
        let ctx = Arc::new(Mutex::new(ConstraintTxnContext::new(
            txn_id,
            read_timestamp,
            write_timestamp,
        )));
        self.transactions.write().insert(txn_id, Arc::clone(&ctx));
        ctx
    }

    /// Get an existing transaction context.
    pub fn get_transaction(&self, txn_id: TxnId) -> Option<Arc<Mutex<ConstraintTxnContext>>> {
        self.transactions.read().get(&txn_id).cloned()
    }

    /// Check a constraint with transactional visibility.
    pub fn check_constraint(
        &self,
        constraint_id: ConstraintId,
        key: &ExtractedKey,
        entity_id: Uuid,
        ctx: &ConstraintTxnContext,
    ) -> Result<(), ConstraintError> {
        let indices = self.indices.read();
        let index = indices
            .get(&constraint_id)
            .ok_or(ConstraintError::NotFound(constraint_id))?;

        // Check if key exists in index
        if let Some(existing) = index.lookup(key) {
            if existing != entity_id {
                // Check if the existing entry is locked by another transaction
                let locks = self.write_locks.read();
                let lock_key = (constraint_id, key.as_bytes().to_vec());

                if let Some(&lock_txn) = locks.get(&lock_key) {
                    if lock_txn != ctx.txn_id {
                        return Err(ConstraintError::Violation(format!(
                            "Key locked by transaction {}",
                            lock_txn
                        )));
                    }
                }

                return Err(ConstraintError::Violation(format!(
                    "Key already exists for entity {}",
                    existing
                )));
            }
        }

        // Check for lock conflicts on the key we're trying to insert
        let locks = self.write_locks.read();
        let lock_key = (constraint_id, key.as_bytes().to_vec());
        if let Some(&lock_txn) = locks.get(&lock_key) {
            if lock_txn != ctx.txn_id {
                return Err(ConstraintError::Violation(format!(
                    "Key locked by concurrent transaction {}",
                    lock_txn
                )));
            }
        }

        Ok(())
    }

    /// Acquire a write lock on a key.
    pub fn acquire_write_lock(
        &self,
        constraint_id: ConstraintId,
        key: &ExtractedKey,
        txn_id: TxnId,
    ) -> Result<(), ConstraintError> {
        let lock_key = (constraint_id, key.as_bytes().to_vec());
        let mut locks = self.write_locks.write();

        if let Some(&existing_txn) = locks.get(&lock_key) {
            if existing_txn != txn_id {
                return Err(ConstraintError::Violation(format!(
                    "Lock conflict with transaction {}",
                    existing_txn
                )));
            }
            return Ok(());
        }

        locks.insert(lock_key, txn_id);
        Ok(())
    }

    /// Release a write lock.
    pub fn release_write_lock(
        &self,
        constraint_id: ConstraintId,
        key: &ExtractedKey,
        txn_id: TxnId,
    ) {
        let lock_key = (constraint_id, key.as_bytes().to_vec());
        let mut locks = self.write_locks.write();

        if locks.get(&lock_key) == Some(&txn_id) {
            locks.remove(&lock_key);
        }
    }

    /// Prepare a transaction for commit (validation phase).
    ///
    /// Validates all pending operations and acquires necessary locks.
    pub fn prepare(&self, txn_id: TxnId) -> Result<(), ConstraintError> {
        let ctx_arc = self
            .get_transaction(txn_id)
            .ok_or_else(|| ConstraintError::Violation("Transaction not found".to_string()))?;

        let mut ctx = ctx_arc.lock();

        // Validate state
        if ctx.state != TxnState::Active {
            return Err(ConstraintError::Violation(format!(
                "Transaction is not active: {:?}",
                ctx.state
            )));
        }

        // Clone pending ops to avoid borrow issues
        let ops: Vec<_> = ctx.pending_ops().to_vec();

        for op in &ops {
            match op {
                IndexOperation::Insert {
                    constraint_id,
                    key,
                    entity_id,
                } => {
                    self.check_constraint(*constraint_id, key, *entity_id, &ctx)?;
                    self.acquire_write_lock(*constraint_id, key, txn_id)?;
                }
                IndexOperation::Update {
                    constraint_id,
                    new_key,
                    entity_id,
                    ..
                } => {
                    self.check_constraint(*constraint_id, new_key, *entity_id, &ctx)?;
                    self.acquire_write_lock(*constraint_id, new_key, txn_id)?;
                }
                IndexOperation::Remove { .. } => {
                    // Removes don't need constraint checks
                }
            }
        }

        ctx.state = TxnState::Preparing;
        Ok(())
    }

    /// Commit a transaction.
    ///
    /// Applies all pending operations to the indices and releases locks.
    pub fn commit(&self, txn_id: TxnId) -> Result<(), ConstraintError> {
        let ctx_arc = self
            .get_transaction(txn_id)
            .ok_or_else(|| ConstraintError::Violation("Transaction not found".to_string()))?;

        let mut ctx = ctx_arc.lock();

        // Validate state
        if ctx.state != TxnState::Preparing {
            return Err(ConstraintError::Violation(format!(
                "Transaction not prepared: {:?}",
                ctx.state
            )));
        }

        // Clone pending ops to avoid borrow issues
        let ops: Vec<_> = ctx.pending_ops().to_vec();

        let indices = self.indices.read();

        for op in ops {
            match op {
                IndexOperation::Insert {
                    constraint_id,
                    key,
                    entity_id,
                } => {
                    if let Some(index) = indices.get(&constraint_id) {
                        index.insert(key.clone(), entity_id, txn_id.0)?;
                    }
                    self.release_write_lock(constraint_id, &key, txn_id);
                }
                IndexOperation::Remove {
                    constraint_id,
                    entity_id,
                    ..
                } => {
                    if let Some(index) = indices.get(&constraint_id) {
                        index.remove(entity_id);
                    }
                }
                IndexOperation::Update {
                    constraint_id,
                    new_key,
                    entity_id,
                    ..
                } => {
                    if let Some(index) = indices.get(&constraint_id) {
                        index.update(entity_id, new_key.clone(), txn_id.0)?;
                    }
                    self.release_write_lock(constraint_id, &new_key, txn_id);
                }
            }
        }

        ctx.state = TxnState::Committed;
        ctx.clear_pending();
        ctx.release_locks();

        drop(ctx);
        drop(indices);
        self.transactions.write().remove(&txn_id);
        Ok(())
    }

    /// Abort a transaction.
    ///
    /// Releases all locks and discards pending operations.
    pub fn abort(&self, txn_id: TxnId) {
        if let Some(ctx_arc) = self.get_transaction(txn_id) {
            let mut ctx = ctx_arc.lock();

            // Release all write locks held by this transaction
            let ops: Vec<_> = ctx.pending_ops().to_vec();
            for op in ops {
                match op {
                    IndexOperation::Insert {
                        constraint_id, key, ..
                    }
                    | IndexOperation::Update {
                        constraint_id,
                        new_key: key,
                        ..
                    } => {
                        self.release_write_lock(constraint_id, &key, txn_id);
                    }
                    IndexOperation::Remove { .. } => {}
                }
            }

            ctx.state = TxnState::Aborted;
            ctx.clear_pending();
            ctx.release_locks();
        }

        self.transactions.write().remove(&txn_id);
    }

    /// Get active transaction count.
    pub fn active_transaction_count(&self) -> usize {
        self.transactions.read().len()
    }

    /// Get write lock count.
    pub fn write_lock_count(&self) -> usize {
        self.write_locks.read().len()
    }

    /// Get constraint index count.
    pub fn index_count(&self) -> usize {
        self.indices.read().len()
    }
}

/// Transaction-aware constraint checker.
///
/// Provides a convenient interface for checking constraints within a transaction.
pub struct TxnConstraintChecker<'a> {
    manager: &'a TransactionalConstraintManager,
    ctx: &'a ConstraintTxnContext,
}

impl<'a> TxnConstraintChecker<'a> {
    /// Create a new transaction-aware constraint checker.
    pub fn new(manager: &'a TransactionalConstraintManager, ctx: &'a ConstraintTxnContext) -> Self {
        Self { manager, ctx }
    }

    /// Check if a key would violate a constraint.
    pub fn check(
        &self,
        constraint_id: ConstraintId,
        key: &ExtractedKey,
        entity_id: Uuid,
    ) -> Result<(), ConstraintError> {
        self.manager
            .check_constraint(constraint_id, key, entity_id, self.ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_key(value: &str) -> ExtractedKey {
        ExtractedKey::new(value.as_bytes().to_vec(), false)
    }

    // ====== TxnId tests ======

    #[test]
    fn test_txn_id_new() {
        let id = TxnId::new(42);
        assert_eq!(id.0, 42);
        assert_eq!(id.id(), 42);
    }

    #[test]
    fn test_txn_id_none() {
        assert_eq!(TxnId::NONE.0, 0);
    }

    #[test]
    fn test_txn_id_display() {
        let id = TxnId::new(123);
        assert_eq!(id.to_string(), "TxnId(123)");
    }

    #[test]
    fn test_txn_id_equality() {
        let id1 = TxnId::new(1);
        let id2 = TxnId::new(1);
        let id3 = TxnId::new(2);

        assert_eq!(id1, id2);
        assert_ne!(id1, id3);
    }

    #[test]
    fn test_txn_id_hash() {
        use std::collections::HashSet;

        let mut set = HashSet::new();
        set.insert(TxnId::new(1));
        set.insert(TxnId::new(2));
        set.insert(TxnId::new(1));

        assert_eq!(set.len(), 2);
    }

    // ====== TxnState tests ======

    #[test]
    fn test_txn_state_is_terminal() {
        assert!(!TxnState::Active.is_terminal());
        assert!(!TxnState::Preparing.is_terminal());
        assert!(TxnState::Committed.is_terminal());
        assert!(TxnState::Aborted.is_terminal());
    }

    // ====== IndexOperation tests ======

    #[test]
    fn test_index_operation_insert() {
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();
        let key = make_key("test");

        let op = IndexOperation::Insert {
            constraint_id,
            key,
            entity_id,
        };

        assert_eq!(op.constraint_id(), constraint_id);
        assert_eq!(op.entity_id(), entity_id);
    }

    #[test]
    fn test_index_operation_remove() {
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();
        let key = make_key("test");

        let op = IndexOperation::Remove {
            constraint_id,
            key,
            entity_id,
        };

        assert_eq!(op.constraint_id(), constraint_id);
        assert_eq!(op.entity_id(), entity_id);
    }

    #[test]
    fn test_index_operation_update() {
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();
        let old_key = make_key("old");
        let new_key = make_key("new");

        let op = IndexOperation::Update {
            constraint_id,
            old_key,
            new_key,
            entity_id,
        };

        assert_eq!(op.constraint_id(), constraint_id);
        assert_eq!(op.entity_id(), entity_id);
    }

    // ====== ConstraintTxnContext tests ======

    #[test]
    fn test_txn_context_new() {
        let ctx = ConstraintTxnContext::new(TxnId::new(1), 100, 200);

        assert_eq!(ctx.txn_id, TxnId::new(1));
        assert_eq!(ctx.state, TxnState::Active);
        assert_eq!(ctx.read_timestamp, 100);
        assert_eq!(ctx.write_timestamp, 200);
        assert!(ctx.pending_ops().is_empty());
        assert_eq!(ctx.pending_count(), 0);
        assert_eq!(ctx.lock_count(), 0);
        assert!(ctx.is_active());
    }

    #[test]
    fn test_txn_context_add_insert() {
        let mut ctx = ConstraintTxnContext::new(TxnId::new(1), 100, 200);
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();
        let key = make_key("test");

        ctx.add_insert(constraint_id, key.clone(), entity_id);

        assert_eq!(ctx.pending_count(), 1);
        assert!(ctx.holds_lock(constraint_id, key.as_bytes()));
        assert_eq!(ctx.lock_count(), 1);
    }

    #[test]
    fn test_txn_context_add_remove() {
        let mut ctx = ConstraintTxnContext::new(TxnId::new(1), 100, 200);
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();
        let key = make_key("test");

        ctx.add_remove(constraint_id, key.clone(), entity_id);

        assert_eq!(ctx.pending_count(), 1);
        // Remove doesn't acquire locks
        assert!(!ctx.holds_lock(constraint_id, key.as_bytes()));
    }

    #[test]
    fn test_txn_context_add_update() {
        let mut ctx = ConstraintTxnContext::new(TxnId::new(1), 100, 200);
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();
        let old_key = make_key("old");
        let new_key = make_key("new");

        ctx.add_update(constraint_id, old_key.clone(), new_key.clone(), entity_id);

        assert_eq!(ctx.pending_count(), 1);
        // Update locks the new key, not the old key
        assert!(!ctx.holds_lock(constraint_id, old_key.as_bytes()));
        assert!(ctx.holds_lock(constraint_id, new_key.as_bytes()));
    }

    #[test]
    fn test_txn_context_clear_pending() {
        let mut ctx = ConstraintTxnContext::new(TxnId::new(1), 100, 200);
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();

        ctx.add_insert(constraint_id, make_key("a"), entity_id);
        ctx.add_insert(constraint_id, make_key("b"), entity_id);
        assert_eq!(ctx.pending_count(), 2);

        ctx.clear_pending();
        assert_eq!(ctx.pending_count(), 0);
    }

    #[test]
    fn test_txn_context_release_locks() {
        let mut ctx = ConstraintTxnContext::new(TxnId::new(1), 100, 200);
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();
        let key = make_key("test");

        ctx.add_insert(constraint_id, key.clone(), entity_id);
        assert_eq!(ctx.lock_count(), 1);

        ctx.release_locks();
        assert_eq!(ctx.lock_count(), 0);
        assert!(!ctx.holds_lock(constraint_id, key.as_bytes()));
    }

    #[test]
    fn test_txn_context_is_active() {
        let mut ctx = ConstraintTxnContext::new(TxnId::new(1), 100, 200);
        assert!(ctx.is_active());

        ctx.state = TxnState::Preparing;
        assert!(!ctx.is_active());
    }

    // ====== TransactionalConstraintManager tests ======

    #[test]
    fn test_manager_new() {
        let manager = TransactionalConstraintManager::new();
        assert_eq!(manager.active_transaction_count(), 0);
        assert_eq!(manager.write_lock_count(), 0);
        assert_eq!(manager.index_count(), 0);
    }

    #[test]
    fn test_manager_with_indices() {
        let constraint_id = ConstraintId::new();
        let index = Arc::new(ConstraintIndex::new(constraint_id));

        let mut indices = HashMap::new();
        indices.insert(constraint_id, index);

        let manager = TransactionalConstraintManager::with_indices(indices);
        assert_eq!(manager.index_count(), 1);
        assert!(manager.get_index(&constraint_id).is_some());
    }

    #[test]
    fn test_manager_add_remove_index() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let index = Arc::new(ConstraintIndex::new(constraint_id));

        manager.add_index(constraint_id, index);
        assert_eq!(manager.index_count(), 1);

        let removed = manager.remove_index(&constraint_id);
        assert!(removed.is_some());
        assert_eq!(manager.index_count(), 0);
    }

    #[test]
    fn test_manager_begin_transaction() {
        let manager = TransactionalConstraintManager::new();

        let ctx = manager.begin_transaction(TxnId::new(1), 100, 200);
        assert_eq!(manager.active_transaction_count(), 1);

        let ctx_lock = ctx.lock();
        assert_eq!(ctx_lock.txn_id, TxnId::new(1));
        assert_eq!(ctx_lock.read_timestamp, 100);
        assert_eq!(ctx_lock.write_timestamp, 200);
    }

    #[test]
    fn test_manager_get_transaction() {
        let manager = TransactionalConstraintManager::new();

        assert!(manager.get_transaction(TxnId::new(1)).is_none());

        manager.begin_transaction(TxnId::new(1), 100, 200);
        assert!(manager.get_transaction(TxnId::new(1)).is_some());
    }

    #[test]
    fn test_manager_acquire_release_write_lock() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let key = make_key("test");
        let txn_id = TxnId::new(1);

        // Acquire lock
        let result = manager.acquire_write_lock(constraint_id, &key, txn_id);
        assert!(result.is_ok());
        assert_eq!(manager.write_lock_count(), 1);

        // Re-acquire same lock by same transaction is OK
        let result = manager.acquire_write_lock(constraint_id, &key, txn_id);
        assert!(result.is_ok());
        assert_eq!(manager.write_lock_count(), 1);

        // Release lock
        manager.release_write_lock(constraint_id, &key, txn_id);
        assert_eq!(manager.write_lock_count(), 0);
    }

    #[test]
    fn test_manager_lock_conflict() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let key = make_key("test");

        // Transaction 1 acquires lock
        let result = manager.acquire_write_lock(constraint_id, &key, TxnId::new(1));
        assert!(result.is_ok());

        // Transaction 2 tries to acquire same lock - conflict
        let result = manager.acquire_write_lock(constraint_id, &key, TxnId::new(2));
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("conflict"));
    }

    #[test]
    fn test_manager_check_constraint_no_index() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let key = make_key("test");
        let entity_id = Uuid::new_v4();
        let ctx = ConstraintTxnContext::new(TxnId::new(1), 100, 200);

        let result = manager.check_constraint(constraint_id, &key, entity_id, &ctx);
        assert!(result.is_err());
        match result.unwrap_err() {
            ConstraintError::NotFound(id) => assert_eq!(id, constraint_id),
            _ => panic!("Expected NotFound error"),
        }
    }

    #[test]
    fn test_manager_check_constraint_empty_index() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let index = Arc::new(ConstraintIndex::new(constraint_id));
        manager.add_index(constraint_id, index);

        let key = make_key("test");
        let entity_id = Uuid::new_v4();
        let ctx = ConstraintTxnContext::new(TxnId::new(1), 100, 200);

        // No conflict in empty index
        let result = manager.check_constraint(constraint_id, &key, entity_id, &ctx);
        assert!(result.is_ok());
    }

    #[test]
    fn test_manager_check_constraint_duplicate() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let index = Arc::new(ConstraintIndex::new(constraint_id));

        // Pre-populate index with existing entity
        let existing_entity = Uuid::new_v4();
        let key = make_key("test");
        index.insert(key.clone(), existing_entity, 1).unwrap();

        manager.add_index(constraint_id, index);

        // New entity tries to use same key
        let new_entity = Uuid::new_v4();
        let ctx = ConstraintTxnContext::new(TxnId::new(1), 100, 200);

        let result = manager.check_constraint(constraint_id, &key, new_entity, &ctx);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("already exists"));
    }

    #[test]
    fn test_manager_check_constraint_same_entity_ok() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let index = Arc::new(ConstraintIndex::new(constraint_id));

        // Pre-populate index
        let entity_id = Uuid::new_v4();
        let key = make_key("test");
        index.insert(key.clone(), entity_id, 1).unwrap();

        manager.add_index(constraint_id, index);

        // Same entity checking same key is OK
        let ctx = ConstraintTxnContext::new(TxnId::new(1), 100, 200);
        let result = manager.check_constraint(constraint_id, &key, entity_id, &ctx);
        assert!(result.is_ok());
    }

    #[test]
    fn test_manager_prepare_commit() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let index = Arc::new(ConstraintIndex::new(constraint_id));
        manager.add_index(constraint_id, index.clone());

        let txn_id = TxnId::new(1);
        let entity_id = Uuid::new_v4();
        let key = make_key("test");

        // Begin transaction and add insert
        let ctx = manager.begin_transaction(txn_id, 100, 200);
        ctx.lock().add_insert(constraint_id, key.clone(), entity_id);

        // Prepare
        let result = manager.prepare(txn_id);
        assert!(result.is_ok());
        assert_eq!(manager.write_lock_count(), 1);

        // Commit
        let result = manager.commit(txn_id);
        assert!(result.is_ok());
        assert_eq!(manager.write_lock_count(), 0);
        assert_eq!(manager.active_transaction_count(), 0);

        // Verify index was updated
        assert_eq!(index.lookup(&key), Some(entity_id));
    }

    #[test]
    fn test_manager_prepare_requires_active_state() {
        let manager = TransactionalConstraintManager::new();
        let txn_id = TxnId::new(1);

        let ctx = manager.begin_transaction(txn_id, 100, 200);
        ctx.lock().state = TxnState::Committed;

        let result = manager.prepare(txn_id);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("not active"));
    }

    #[test]
    fn test_manager_commit_requires_preparing_state() {
        let manager = TransactionalConstraintManager::new();
        let txn_id = TxnId::new(1);

        manager.begin_transaction(txn_id, 100, 200);

        // Try to commit without prepare
        let result = manager.commit(txn_id);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("not prepared"));
    }

    #[test]
    fn test_manager_abort() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let index = Arc::new(ConstraintIndex::new(constraint_id));
        manager.add_index(constraint_id, index.clone());

        let txn_id = TxnId::new(1);
        let entity_id = Uuid::new_v4();
        let key = make_key("test");

        // Begin transaction and add insert
        let ctx = manager.begin_transaction(txn_id, 100, 200);
        ctx.lock().add_insert(constraint_id, key.clone(), entity_id);

        // Prepare (acquires locks)
        manager.prepare(txn_id).unwrap();
        assert_eq!(manager.write_lock_count(), 1);

        // Abort
        manager.abort(txn_id);
        assert_eq!(manager.write_lock_count(), 0);
        assert_eq!(manager.active_transaction_count(), 0);

        // Verify index was NOT updated
        assert!(index.lookup(&key).is_none());
    }

    #[test]
    fn test_manager_abort_releases_locks() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let key = make_key("test");

        // Transaction 1 acquires lock
        let ctx = manager.begin_transaction(TxnId::new(1), 100, 200);
        ctx.lock()
            .add_insert(constraint_id, key.clone(), Uuid::new_v4());

        // Abort releases lock
        manager.abort(TxnId::new(1));

        // Transaction 2 can now acquire the lock
        manager.begin_transaction(TxnId::new(2), 200, 300);
        let result = manager.acquire_write_lock(constraint_id, &key, TxnId::new(2));
        assert!(result.is_ok());
    }

    #[test]
    fn test_manager_update_operation() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let index = Arc::new(ConstraintIndex::new(constraint_id));

        // Pre-populate with old key
        let entity_id = Uuid::new_v4();
        let old_key = make_key("old");
        index.insert(old_key.clone(), entity_id, 1).unwrap();

        manager.add_index(constraint_id, index.clone());

        let txn_id = TxnId::new(1);
        let new_key = make_key("new");

        // Begin transaction and add update
        let ctx = manager.begin_transaction(txn_id, 100, 200);
        ctx.lock()
            .add_update(constraint_id, old_key.clone(), new_key.clone(), entity_id);

        // Prepare and commit
        manager.prepare(txn_id).unwrap();
        manager.commit(txn_id).unwrap();

        // Verify old key removed, new key present
        assert!(index.lookup(&old_key).is_none());
        assert_eq!(index.lookup(&new_key), Some(entity_id));
    }

    #[test]
    fn test_manager_remove_operation() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let index = Arc::new(ConstraintIndex::new(constraint_id));

        // Pre-populate
        let entity_id = Uuid::new_v4();
        let key = make_key("test");
        index.insert(key.clone(), entity_id, 1).unwrap();

        manager.add_index(constraint_id, index.clone());

        let txn_id = TxnId::new(1);

        // Begin transaction and add remove
        let ctx = manager.begin_transaction(txn_id, 100, 200);
        ctx.lock()
            .add_remove(constraint_id, key.clone(), entity_id);

        // Prepare and commit
        manager.prepare(txn_id).unwrap();
        manager.commit(txn_id).unwrap();

        // Verify removed
        assert!(index.lookup(&key).is_none());
    }

    #[test]
    fn test_manager_concurrent_insert_conflict() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let index = Arc::new(ConstraintIndex::new(constraint_id));
        manager.add_index(constraint_id, index);

        let key = make_key("test");

        // Transaction 1 prepares first
        let ctx1 = manager.begin_transaction(TxnId::new(1), 100, 200);
        ctx1.lock()
            .add_insert(constraint_id, key.clone(), Uuid::new_v4());
        manager.prepare(TxnId::new(1)).unwrap();

        // Transaction 2 tries to insert same key - should fail at prepare
        let ctx2 = manager.begin_transaction(TxnId::new(2), 100, 200);
        ctx2.lock()
            .add_insert(constraint_id, key.clone(), Uuid::new_v4());
        let result = manager.prepare(TxnId::new(2));
        assert!(result.is_err());
        // Error message contains "locked" since the key is locked by transaction 1
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("locked") || err_msg.contains("conflict"),
            "Expected lock/conflict error, got: {}",
            err_msg
        );
    }

    // ====== TxnConstraintChecker tests ======

    #[test]
    fn test_txn_checker_check() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let index = Arc::new(ConstraintIndex::new(constraint_id));
        manager.add_index(constraint_id, index);

        let txn_id = TxnId::new(1);
        let ctx_arc = manager.begin_transaction(txn_id, 100, 200);
        let ctx = ctx_arc.lock();

        let checker = TxnConstraintChecker::new(&manager, &ctx);

        let key = make_key("test");
        let entity_id = Uuid::new_v4();

        let result = checker.check(constraint_id, &key, entity_id);
        assert!(result.is_ok());
    }

    #[test]
    fn test_txn_checker_detects_conflict() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let index = Arc::new(ConstraintIndex::new(constraint_id));

        // Pre-populate index
        let existing_entity = Uuid::new_v4();
        let key = make_key("test");
        index.insert(key.clone(), existing_entity, 1).unwrap();

        manager.add_index(constraint_id, index);

        let txn_id = TxnId::new(1);
        let ctx_arc = manager.begin_transaction(txn_id, 100, 200);
        let ctx = ctx_arc.lock();

        let checker = TxnConstraintChecker::new(&manager, &ctx);

        let new_entity = Uuid::new_v4();
        let result = checker.check(constraint_id, &key, new_entity);
        assert!(result.is_err());
    }

    // ====== Integration tests ======

    #[test]
    fn test_full_transaction_lifecycle() {
        let manager = TransactionalConstraintManager::new();
        let constraint_id = ConstraintId::new();
        let index = Arc::new(ConstraintIndex::new(constraint_id));
        manager.add_index(constraint_id, index.clone());

        // Transaction 1: Insert entity A
        let txn1 = TxnId::new(1);
        let entity_a = Uuid::new_v4();
        let key_a = make_key("a@example.com");

        let ctx1 = manager.begin_transaction(txn1, 100, 200);
        ctx1.lock().add_insert(constraint_id, key_a.clone(), entity_a);
        manager.prepare(txn1).unwrap();
        manager.commit(txn1).unwrap();

        assert_eq!(index.lookup(&key_a), Some(entity_a));

        // Transaction 2: Insert entity B
        let txn2 = TxnId::new(2);
        let entity_b = Uuid::new_v4();
        let key_b = make_key("b@example.com");

        let ctx2 = manager.begin_transaction(txn2, 200, 300);
        ctx2.lock().add_insert(constraint_id, key_b.clone(), entity_b);
        manager.prepare(txn2).unwrap();
        manager.commit(txn2).unwrap();

        assert_eq!(index.lookup(&key_b), Some(entity_b));

        // Transaction 3: Try duplicate - should fail
        let txn3 = TxnId::new(3);
        let entity_c = Uuid::new_v4();

        let ctx3 = manager.begin_transaction(txn3, 300, 400);
        ctx3.lock()
            .add_insert(constraint_id, key_a.clone(), entity_c);
        let result = manager.prepare(txn3);
        assert!(result.is_err());
        manager.abort(txn3);

        // Transaction 4: Update entity A's email
        let txn4 = TxnId::new(4);
        let new_key_a = make_key("a-new@example.com");

        let ctx4 = manager.begin_transaction(txn4, 400, 500);
        ctx4.lock()
            .add_update(constraint_id, key_a.clone(), new_key_a.clone(), entity_a);
        manager.prepare(txn4).unwrap();
        manager.commit(txn4).unwrap();

        assert!(index.lookup(&key_a).is_none());
        assert_eq!(index.lookup(&new_key_a), Some(entity_a));

        // Transaction 5: Delete entity B
        let txn5 = TxnId::new(5);

        let ctx5 = manager.begin_transaction(txn5, 500, 600);
        ctx5.lock()
            .add_remove(constraint_id, key_b.clone(), entity_b);
        manager.prepare(txn5).unwrap();
        manager.commit(txn5).unwrap();

        assert!(index.lookup(&key_b).is_none());
    }

    #[test]
    fn test_multiple_constraints_same_transaction() {
        let manager = TransactionalConstraintManager::new();

        let constraint1 = ConstraintId::new();
        let constraint2 = ConstraintId::new();
        let index1 = Arc::new(ConstraintIndex::new(constraint1));
        let index2 = Arc::new(ConstraintIndex::new(constraint2));

        manager.add_index(constraint1, index1.clone());
        manager.add_index(constraint2, index2.clone());

        let txn_id = TxnId::new(1);
        let entity_id = Uuid::new_v4();
        let key1 = make_key("email@test.com");
        let key2 = make_key("username");

        let ctx = manager.begin_transaction(txn_id, 100, 200);
        {
            let mut ctx_lock = ctx.lock();
            ctx_lock.add_insert(constraint1, key1.clone(), entity_id);
            ctx_lock.add_insert(constraint2, key2.clone(), entity_id);
        }

        manager.prepare(txn_id).unwrap();
        manager.commit(txn_id).unwrap();

        assert_eq!(index1.lookup(&key1), Some(entity_id));
        assert_eq!(index2.lookup(&key2), Some(entity_id));
    }
}
