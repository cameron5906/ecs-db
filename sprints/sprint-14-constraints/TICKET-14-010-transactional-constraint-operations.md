# TICKET-14-010: Transactional Constraint Operations

## Metadata
- **Sprint:** 14
- **Priority:** P1
- **Complexity:** L
- **Depends On:** TICKET-14-006, TICKET-14-007, TICKET-14-009
- **Blocks:** TICKET-14-011

## Description
Integrate constraint checking with the transaction system to ensure constraint validation participates in transaction isolation and atomicity. Constraint index updates must be rolled back if a transaction aborts, and constraint checks must use the transaction's snapshot for consistent reads. This enables proper isolation between concurrent transactions modifying constrained data.

## Acceptance Criteria
- [ ] Constraint checks use transaction snapshot
- [ ] Index updates tracked per transaction
- [ ] Rollback removes uncommitted index entries
- [ ] Commit finalizes index entries
- [ ] Isolation between concurrent transactions
- [ ] Deadlock prevention for constraint locks
- [ ] Integration with MVCC timestamp ordering

## Technical Details

### Data Structures
```rust
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use parking_lot::{RwLock, Mutex};
use uuid::Uuid;

use crate::constraint::{
    ConstraintError, ConstraintId, ConstraintIndex, ExtractedKey,
};

/// Transaction ID for constraint operations
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TxnId(pub u64);

impl TxnId {
    pub const NONE: TxnId = TxnId(0);

    pub fn new(id: u64) -> Self {
        Self(id)
    }
}

/// Transaction state
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxnState {
    Active,
    Preparing,
    Committed,
    Aborted,
}

/// A pending index operation within a transaction
#[derive(Debug, Clone)]
pub enum IndexOperation {
    /// Insert a new key
    Insert {
        constraint_id: ConstraintId,
        key: ExtractedKey,
        entity_id: Uuid,
    },
    /// Remove an existing key
    Remove {
        constraint_id: ConstraintId,
        key: ExtractedKey,
        entity_id: Uuid,
    },
    /// Update a key (remove old, insert new)
    Update {
        constraint_id: ConstraintId,
        old_key: ExtractedKey,
        new_key: ExtractedKey,
        entity_id: Uuid,
    },
}

/// Transaction context for constraint operations
pub struct ConstraintTxnContext {
    /// Transaction ID
    pub txn_id: TxnId,
    /// Transaction state
    pub state: TxnState,
    /// Read timestamp for snapshot
    pub read_timestamp: u64,
    /// Write timestamp for modifications
    pub write_timestamp: u64,
    /// Pending operations
    pending_ops: Vec<IndexOperation>,
    /// Keys locked by this transaction (constraint_id -> keys)
    locked_keys: HashMap<ConstraintId, HashSet<Vec<u8>>>,
}

impl ConstraintTxnContext {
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

    /// Add a pending insert operation
    pub fn add_insert(&mut self, constraint_id: ConstraintId, key: ExtractedKey, entity_id: Uuid) {
        self.pending_ops.push(IndexOperation::Insert {
            constraint_id,
            key: key.clone(),
            entity_id,
        });
        self.locked_keys
            .entry(constraint_id)
            .or_insert_with(HashSet::new)
            .insert(key.as_bytes().to_vec());
    }

    /// Add a pending remove operation
    pub fn add_remove(&mut self, constraint_id: ConstraintId, key: ExtractedKey, entity_id: Uuid) {
        self.pending_ops.push(IndexOperation::Remove {
            constraint_id,
            key: key.clone(),
            entity_id,
        });
    }

    /// Add a pending update operation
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
            .or_insert_with(HashSet::new)
            .insert(new_key.as_bytes().to_vec());
    }

    /// Get pending operations
    pub fn pending_ops(&self) -> &[IndexOperation] {
        &self.pending_ops
    }

    /// Clear pending operations
    pub fn clear_pending(&mut self) {
        self.pending_ops.clear();
    }

    /// Check if this transaction holds a lock on a key
    pub fn holds_lock(&self, constraint_id: ConstraintId, key: &[u8]) -> bool {
        self.locked_keys
            .get(&constraint_id)
            .map(|keys| keys.contains(key))
            .unwrap_or(false)
    }

    /// Release all locks
    pub fn release_locks(&mut self) {
        self.locked_keys.clear();
    }
}

/// Manager for transactional constraint operations
pub struct TransactionalConstraintManager {
    /// Active transaction contexts
    transactions: RwLock<HashMap<TxnId, Arc<Mutex<ConstraintTxnContext>>>>,
    /// Write-intent locks: (constraint_id, key_bytes) -> txn_id
    write_locks: RwLock<HashMap<(ConstraintId, Vec<u8>), TxnId>>,
    /// Constraint indices
    indices: HashMap<ConstraintId, Arc<ConstraintIndex>>,
}

impl TransactionalConstraintManager {
    pub fn new(indices: HashMap<ConstraintId, Arc<ConstraintIndex>>) -> Self {
        Self {
            transactions: RwLock::new(HashMap::new()),
            write_locks: RwLock::new(HashMap::new()),
            indices,
        }
    }

    /// Begin a new transaction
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

    /// Get an existing transaction context
    pub fn get_transaction(&self, txn_id: TxnId) -> Option<Arc<Mutex<ConstraintTxnContext>>> {
        self.transactions.read().get(&txn_id).cloned()
    }

    /// Check a constraint with transactional visibility
    pub fn check_constraint(
        &self,
        constraint_id: ConstraintId,
        key: &ExtractedKey,
        entity_id: Uuid,
        ctx: &ConstraintTxnContext,
    ) -> Result<(), ConstraintError> {
        let index = self
            .indices
            .get(&constraint_id)
            .ok_or_else(|| ConstraintError::NotFound(constraint_id))?;

        if let Some(existing) = index.lookup(key) {
            if existing != entity_id {
                let locks = self.write_locks.read();
                let lock_key = (constraint_id, key.as_bytes().to_vec());

                if let Some(&lock_txn) = locks.get(&lock_key) {
                    if lock_txn != ctx.txn_id {
                        return Err(ConstraintError::Violation(format!(
                            "Key locked by transaction {:?}",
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

        let locks = self.write_locks.read();
        let lock_key = (constraint_id, key.as_bytes().to_vec());
        if let Some(&lock_txn) = locks.get(&lock_key) {
            if lock_txn != ctx.txn_id {
                return Err(ConstraintError::Violation(format!(
                    "Key locked by concurrent transaction {:?}",
                    lock_txn
                )));
            }
        }

        Ok(())
    }

    /// Acquire a write lock on a key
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
                    "Lock conflict with transaction {:?}",
                    existing_txn
                )));
            }
            return Ok(());
        }

        locks.insert(lock_key, txn_id);
        Ok(())
    }

    /// Release a write lock
    pub fn release_write_lock(&self, constraint_id: ConstraintId, key: &ExtractedKey, txn_id: TxnId) {
        let lock_key = (constraint_id, key.as_bytes().to_vec());
        let mut locks = self.write_locks.write();

        if locks.get(&lock_key) == Some(&txn_id) {
            locks.remove(&lock_key);
        }
    }

    /// Prepare a transaction for commit (validation phase)
    pub fn prepare(&self, txn_id: TxnId) -> Result<(), ConstraintError> {
        let ctx_arc = self
            .get_transaction(txn_id)
            .ok_or_else(|| ConstraintError::Violation("Transaction not found".to_string()))?;

        let mut ctx = ctx_arc.lock();

        for op in ctx.pending_ops() {
            match op {
                IndexOperation::Insert { constraint_id, key, entity_id } => {
                    self.check_constraint(*constraint_id, key, *entity_id, &ctx)?;
                    self.acquire_write_lock(*constraint_id, key, txn_id)?;
                }
                IndexOperation::Update { constraint_id, new_key, entity_id, .. } => {
                    self.check_constraint(*constraint_id, new_key, *entity_id, &ctx)?;
                    self.acquire_write_lock(*constraint_id, new_key, txn_id)?;
                }
                IndexOperation::Remove { .. } => {}
            }
        }

        ctx.state = TxnState::Preparing;
        Ok(())
    }

    /// Commit a transaction
    pub fn commit(&self, txn_id: TxnId) -> Result<(), ConstraintError> {
        let ctx_arc = self
            .get_transaction(txn_id)
            .ok_or_else(|| ConstraintError::Violation("Transaction not found".to_string()))?;

        let mut ctx = ctx_arc.lock();

        for op in ctx.pending_ops().to_vec() {
            match op {
                IndexOperation::Insert { constraint_id, key, entity_id } => {
                    if let Some(index) = self.indices.get(&constraint_id) {
                        index.insert(key.clone(), entity_id, txn_id.0)?;
                    }
                    self.release_write_lock(constraint_id, &key, txn_id);
                }
                IndexOperation::Remove { constraint_id, entity_id, .. } => {
                    if let Some(index) = self.indices.get(&constraint_id) {
                        index.remove(entity_id);
                    }
                }
                IndexOperation::Update { constraint_id, old_key, new_key, entity_id } => {
                    if let Some(index) = self.indices.get(&constraint_id) {
                        index.update(entity_id, new_key.clone(), txn_id.0)?;
                    }
                    self.release_write_lock(constraint_id, &new_key, txn_id);
                }
            }
        }

        ctx.state = TxnState::Committed;
        ctx.clear_pending();
        ctx.release_locks();

        self.transactions.write().remove(&txn_id);
        Ok(())
    }

    /// Abort a transaction
    pub fn abort(&self, txn_id: TxnId) {
        if let Some(ctx_arc) = self.get_transaction(txn_id) {
            let mut ctx = ctx_arc.lock();

            for op in ctx.pending_ops() {
                match op {
                    IndexOperation::Insert { constraint_id, key, .. }
                    | IndexOperation::Update { constraint_id, new_key: key, .. } => {
                        self.release_write_lock(*constraint_id, key, txn_id);
                    }
                    _ => {}
                }
            }

            ctx.state = TxnState::Aborted;
            ctx.clear_pending();
            ctx.release_locks();
        }

        self.transactions.write().remove(&txn_id);
    }

    /// Get active transaction count
    pub fn active_transaction_count(&self) -> usize {
        self.transactions.read().len()
    }

    /// Get write lock count
    pub fn write_lock_count(&self) -> usize {
        self.write_locks.read().len()
    }
}

/// Transaction-aware constraint checker
pub struct TxnConstraintChecker<'a> {
    manager: &'a TransactionalConstraintManager,
    ctx: &'a ConstraintTxnContext,
}

impl<'a> TxnConstraintChecker<'a> {
    pub fn new(
        manager: &'a TransactionalConstraintManager,
        ctx: &'a ConstraintTxnContext,
    ) -> Self {
        Self { manager, ctx }
    }

    /// Check if a key would violate a constraint
    pub fn check(
        &self,
        constraint_id: ConstraintId,
        key: &ExtractedKey,
        entity_id: Uuid,
    ) -> Result<(), ConstraintError> {
        self.manager.check_constraint(constraint_id, key, entity_id, self.ctx)
    }
}
```

### Implementation Notes
- Two-phase commit: prepare validates, commit applies
- Write locks prevent concurrent modifications
- Lock ordering can prevent deadlocks
- Transaction context tracks all pending operations
- Abort releases all locks and discards changes
- Consider timeout for lock acquisition
- Integration with broader MVCC system needed

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/constraint/transaction.rs` | Create | Transactional constraint operations |
| `ecsdb-core/src/constraint/mod.rs` | Modify | Add transaction module |

## Testing Requirements
- [ ] Unit tests for transaction begin/commit/abort
- [ ] Unit tests for write lock acquisition
- [ ] Unit tests for lock conflict detection
- [ ] Unit tests for prepare phase validation
- [ ] Unit tests for commit applying changes
- [ ] Unit tests for abort rollback
- [ ] Concurrent transaction tests
- [ ] Deadlock prevention tests

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
