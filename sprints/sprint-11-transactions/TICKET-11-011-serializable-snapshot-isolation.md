# TICKET-11-011: Serializable Snapshot Isolation (SSI)

## Metadata
- **Sprint:** 11
- **Priority:** P1
- **Complexity:** XL
- **Depends On:** TICKET-11-004, TICKET-11-005, TICKET-11-007
- **Blocks:** TICKET-11-012

## Description
Implement Serializable Snapshot Isolation (SSI) which extends snapshot isolation to provide full serializability. SSI tracks read-write dependencies between concurrent transactions and detects dangerous structures (cycles in the serialization graph) that could lead to anomalies, aborting one transaction to maintain serializability.

## Acceptance Criteria
- [x] Read-write dependency tracking (rw-antidependency)
- [x] Predicate locking for phantom prevention
- [x] Dangerous structure detection (consecutive rw-antidependencies)
- [x] Transaction abort on serialization failure
- [x] Integration with snapshot and lock manager
- [x] SSI-specific statistics

## Technical Details

### SSI Theory
```
Serializable Snapshot Isolation prevents anomalies by detecting:

1. Read-Write Antidependency (rw-conflict):
   - T1 reads version V
   - T2 writes new version V' that T1 should have seen
   - Creates edge: T1 --rw--> T2

2. Dangerous Structure:
   - Two consecutive rw-antidependencies in the serialization graph
   - T1 --rw--> T2 --rw--> T3 where T1 committed first
   - This can lead to serializability violations

Detection Strategy:
- Track in-edges (transactions that have rw-dependency TO this txn)
- Track out-edges (transactions that have rw-dependency FROM this txn)
- When T commits, check if it's the "pivot" in a dangerous structure
```

### Data Structures
```rust
// ecsdb-txn/src/ssi.rs

use crate::id::TransactionId;
use crate::snapshot::Snapshot;
use crate::state::Transaction;
use hashbrown::{HashMap, HashSet};
use parking_lot::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictType {
    ReadWrite,
    WriteRead,
    WriteWrite,
}

#[derive(Debug, Clone)]
pub struct SsiConflict {
    pub from_txn: TransactionId,
    pub to_txn: TransactionId,
    pub conflict_type: ConflictType,
    pub resource: String,
    pub detected_at: Instant,
}

#[derive(Debug)]
pub struct SsiTransaction {
    pub txn_id: TransactionId,
    pub snapshot: Snapshot,
    pub in_conflicts: RwLock<Vec<SsiConflict>>,
    pub out_conflicts: RwLock<Vec<SsiConflict>>,
    pub commit_seq: Option<u64>,
    pub aborted: bool,
}

impl SsiTransaction {
    pub fn new(txn_id: TransactionId, snapshot: Snapshot) -> Self {
        Self {
            txn_id,
            snapshot,
            in_conflicts: RwLock::new(Vec::new()),
            out_conflicts: RwLock::new(Vec::new()),
            commit_seq: None,
            aborted: false,
        }
    }

    pub fn add_in_conflict(&self, conflict: SsiConflict) {
        self.in_conflicts.write().push(conflict);
    }

    pub fn add_out_conflict(&self, conflict: SsiConflict) {
        self.out_conflicts.write().push(conflict);
    }

    pub fn has_in_conflicts(&self) -> bool {
        !self.in_conflicts.read().is_empty()
    }

    pub fn has_out_conflicts(&self) -> bool {
        !self.out_conflicts.read().is_empty()
    }

    pub fn is_dangerous_pivot(&self) -> bool {
        self.has_in_conflicts() && self.has_out_conflicts()
    }
}
```

### Predicate Lock
```rust
// ecsdb-txn/src/ssi.rs (continued)

use std::hash::{Hash, Hasher};

#[derive(Debug, Clone)]
pub struct PredicateLock {
    pub txn_id: TransactionId,
    pub component_type: String,
    pub predicate_hash: u64,
    pub acquired_at: Instant,
}

impl PredicateLock {
    pub fn new(txn_id: TransactionId, component_type: String, predicate_hash: u64) -> Self {
        Self {
            txn_id,
            component_type,
            predicate_hash,
            acquired_at: Instant::now(),
        }
    }

    pub fn conflicts_with_write(&self, component_type: &str, entity_hash: u64) -> bool {
        self.component_type == component_type
    }
}

pub fn hash_predicate(component_type: &str, predicate: &str) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    let mut hasher = DefaultHasher::new();
    component_type.hash(&mut hasher);
    predicate.hash(&mut hasher);
    hasher.finish()
}
```

### SSI Manager
```rust
// ecsdb-txn/src/ssi.rs (continued)

use std::sync::Arc;

#[derive(Debug, Default)]
pub struct SsiStats {
    pub conflicts_detected: AtomicU64,
    pub dangerous_structures: AtomicU64,
    pub aborts_for_serialization: AtomicU64,
    pub predicate_locks_acquired: AtomicU64,
}

pub struct SsiManager {
    transactions: RwLock<HashMap<TransactionId, Arc<SsiTransaction>>>,
    predicate_locks: RwLock<Vec<PredicateLock>>,
    commit_sequence: AtomicU64,
    stats: SsiStats,
}

impl SsiManager {
    pub fn new() -> Self {
        Self {
            transactions: RwLock::new(HashMap::new()),
            predicate_locks: RwLock::new(Vec::new()),
            commit_sequence: AtomicU64::new(0),
            stats: SsiStats::default(),
        }
    }

    pub fn register_transaction(
        &self,
        txn_id: TransactionId,
        snapshot: Snapshot,
    ) -> Arc<SsiTransaction> {
        let ssi_txn = Arc::new(SsiTransaction::new(txn_id, snapshot));
        self.transactions.write().insert(txn_id, Arc::clone(&ssi_txn));
        ssi_txn
    }

    pub fn get_transaction(&self, txn_id: TransactionId) -> Option<Arc<SsiTransaction>> {
        self.transactions.read().get(&txn_id).cloned()
    }

    pub fn remove_transaction(&self, txn_id: TransactionId) {
        self.transactions.write().remove(&txn_id);

        self.predicate_locks
            .write()
            .retain(|lock| lock.txn_id != txn_id);
    }

    pub fn acquire_predicate_lock(
        &self,
        txn_id: TransactionId,
        component_type: String,
        predicate_hash: u64,
    ) {
        let lock = PredicateLock::new(txn_id, component_type, predicate_hash);
        self.predicate_locks.write().push(lock);
        self.stats.predicate_locks_acquired.fetch_add(1, Ordering::Relaxed);
    }

    pub fn check_predicate_conflicts(
        &self,
        writer_txn: TransactionId,
        component_type: &str,
    ) -> Vec<TransactionId> {
        let locks = self.predicate_locks.read();
        locks
            .iter()
            .filter(|lock| {
                lock.txn_id != writer_txn
                    && lock.conflicts_with_write(component_type, 0)
            })
            .map(|lock| lock.txn_id)
            .collect()
    }

    pub fn record_read(
        &self,
        reader_txn: TransactionId,
        writer_txn: TransactionId,
        resource: String,
    ) {
        if reader_txn == writer_txn {
            return;
        }

        let transactions = self.transactions.read();

        let reader = transactions.get(&reader_txn);
        let writer = transactions.get(&writer_txn);

        if let (Some(reader), Some(writer)) = (reader, writer) {
            if !reader.snapshot.is_txn_visible(writer_txn) {
                let conflict = SsiConflict {
                    from_txn: reader_txn,
                    to_txn: writer_txn,
                    conflict_type: ConflictType::ReadWrite,
                    resource,
                    detected_at: Instant::now(),
                };

                reader.add_out_conflict(conflict.clone());
                writer.add_in_conflict(conflict);

                self.stats.conflicts_detected.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub fn record_write(
        &self,
        writer_txn: TransactionId,
        component_type: &str,
        resource: String,
    ) {
        let conflicting_readers = self.check_predicate_conflicts(writer_txn, component_type);

        let transactions = self.transactions.read();

        for reader_txn in conflicting_readers {
            if let (Some(reader), Some(writer)) = (
                transactions.get(&reader_txn),
                transactions.get(&writer_txn),
            ) {
                let conflict = SsiConflict {
                    from_txn: reader_txn,
                    to_txn: writer_txn,
                    conflict_type: ConflictType::ReadWrite,
                    resource: resource.clone(),
                    detected_at: Instant::now(),
                };

                reader.add_out_conflict(conflict.clone());
                writer.add_in_conflict(conflict);

                self.stats.conflicts_detected.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub fn check_safe_to_commit(&self, txn_id: TransactionId) -> Result<(), SsiAbortReason> {
        let transactions = self.transactions.read();

        let txn = transactions
            .get(&txn_id)
            .ok_or(SsiAbortReason::TransactionNotFound)?;

        if txn.aborted {
            return Err(SsiAbortReason::AlreadyAborted);
        }

        if !txn.is_dangerous_pivot() {
            return Ok(());
        }

        let in_conflicts = txn.in_conflicts.read();
        let out_conflicts = txn.out_conflicts.read();

        for in_conflict in in_conflicts.iter() {
            if let Some(in_txn) = transactions.get(&in_conflict.from_txn) {
                if in_txn.commit_seq.is_some() && !in_txn.aborted {
                    for out_conflict in out_conflicts.iter() {
                        if let Some(out_txn) = transactions.get(&out_conflict.to_txn) {
                            if out_txn.commit_seq.is_none() && !out_txn.aborted {
                                self.stats.dangerous_structures.fetch_add(1, Ordering::Relaxed);
                                return Err(SsiAbortReason::DangerousStructure {
                                    t1: in_conflict.from_txn,
                                    t2: txn_id,
                                    t3: out_conflict.to_txn,
                                });
                            }
                        }
                    }
                }
            }
        }

        Ok(())
    }

    pub fn commit(&self, txn_id: TransactionId) -> Result<u64, SsiAbortReason> {
        self.check_safe_to_commit(txn_id)?;

        let commit_seq = self.commit_sequence.fetch_add(1, Ordering::SeqCst);

        if let Some(txn) = self.transactions.write().get_mut(&txn_id) {
            Arc::get_mut(txn)
                .map(|t| t.commit_seq = Some(commit_seq));
        }

        Ok(commit_seq)
    }

    pub fn abort(&self, txn_id: TransactionId) {
        self.stats.aborts_for_serialization.fetch_add(1, Ordering::Relaxed);

        if let Some(txn) = self.transactions.write().get_mut(&txn_id) {
            Arc::get_mut(txn).map(|t| t.aborted = true);
        }
    }

    pub fn stats(&self) -> &SsiStats {
        &self.stats
    }
}

impl Default for SsiManager {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
pub enum SsiAbortReason {
    TransactionNotFound,
    AlreadyAborted,
    DangerousStructure {
        t1: TransactionId,
        t2: TransactionId,
        t3: TransactionId,
    },
    SerializationFailure(String),
}

impl std::fmt::Display for SsiAbortReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TransactionNotFound => write!(f, "Transaction not found"),
            Self::AlreadyAborted => write!(f, "Transaction already aborted"),
            Self::DangerousStructure { t1, t2, t3 } => {
                write!(f, "Dangerous structure: {} -> {} -> {}", t1, t2, t3)
            }
            Self::SerializationFailure(msg) => write!(f, "Serialization failure: {}", msg),
        }
    }
}
```

### Read Tracking Integration
```rust
// ecsdb-txn/src/ssi.rs (continued)

pub struct SsiReadTracker {
    component_reads: RwLock<HashMap<String, HashSet<TransactionId>>>,
    entity_reads: RwLock<HashMap<uuid::Uuid, HashSet<TransactionId>>>,
}

impl SsiReadTracker {
    pub fn new() -> Self {
        Self {
            component_reads: RwLock::new(HashMap::new()),
            entity_reads: RwLock::new(HashMap::new()),
        }
    }

    pub fn track_component_read(&self, txn_id: TransactionId, component_type: &str) {
        self.component_reads
            .write()
            .entry(component_type.to_string())
            .or_default()
            .insert(txn_id);
    }

    pub fn track_entity_read(&self, txn_id: TransactionId, entity_id: uuid::Uuid) {
        self.entity_reads
            .write()
            .entry(entity_id)
            .or_default()
            .insert(txn_id);
    }

    pub fn get_readers_of_component(&self, component_type: &str) -> HashSet<TransactionId> {
        self.component_reads
            .read()
            .get(component_type)
            .cloned()
            .unwrap_or_default()
    }

    pub fn get_readers_of_entity(&self, entity_id: uuid::Uuid) -> HashSet<TransactionId> {
        self.entity_reads
            .read()
            .get(&entity_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn remove_transaction(&self, txn_id: TransactionId) {
        for readers in self.component_reads.write().values_mut() {
            readers.remove(&txn_id);
        }
        for readers in self.entity_reads.write().values_mut() {
            readers.remove(&txn_id);
        }
    }

    pub fn cleanup_empty(&self) {
        self.component_reads.write().retain(|_, v| !v.is_empty());
        self.entity_reads.write().retain(|_, v| !v.is_empty());
    }
}

impl Default for SsiReadTracker {
    fn default() -> Self {
        Self::new()
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/src/ssi.rs` | Create | SSI implementation |
| `ecsdb-txn/src/lib.rs` | Modify | Add ssi module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn make_txn(seq: u64) -> TransactionId {
        TransactionId::from_parts(1, seq)
    }

    #[test]
    fn test_no_conflict_commits() {
        let manager = SsiManager::new();

        let snapshot = Snapshot::empty();
        let txn1 = manager.register_transaction(make_txn(1), snapshot.clone());
        let txn2 = manager.register_transaction(make_txn(2), snapshot);

        assert!(manager.check_safe_to_commit(make_txn(1)).is_ok());
        assert!(manager.commit(make_txn(1)).is_ok());

        assert!(manager.check_safe_to_commit(make_txn(2)).is_ok());
        assert!(manager.commit(make_txn(2)).is_ok());
    }

    #[test]
    fn test_dangerous_structure_detection() {
        let manager = SsiManager::new();

        let snapshot = Snapshot::new(
            make_txn(0),
            make_txn(10),
            vec![],
        );

        let _txn1 = manager.register_transaction(make_txn(1), snapshot.clone());
        let _txn2 = manager.register_transaction(make_txn(2), snapshot.clone());
        let _txn3 = manager.register_transaction(make_txn(3), snapshot);

        manager.record_read(make_txn(1), make_txn(2), "resource".to_string());
        manager.record_read(make_txn(2), make_txn(3), "resource".to_string());

        assert!(manager.commit(make_txn(1)).is_ok());

        let result = manager.check_safe_to_commit(make_txn(2));
        assert!(matches!(result, Err(SsiAbortReason::DangerousStructure { .. })));
    }

    #[test]
    fn test_predicate_lock_conflict() {
        let manager = SsiManager::new();

        let snapshot = Snapshot::empty();
        let _txn1 = manager.register_transaction(make_txn(1), snapshot.clone());
        let _txn2 = manager.register_transaction(make_txn(2), snapshot);

        manager.acquire_predicate_lock(
            make_txn(1),
            "Position".to_string(),
            12345,
        );

        let conflicts = manager.check_predicate_conflicts(make_txn(2), "Position");
        assert!(conflicts.contains(&make_txn(1)));
    }

    #[test]
    fn test_read_tracker() {
        let tracker = SsiReadTracker::new();

        tracker.track_component_read(make_txn(1), "Position");
        tracker.track_component_read(make_txn(2), "Position");
        tracker.track_component_read(make_txn(1), "Velocity");

        let readers = tracker.get_readers_of_component("Position");
        assert!(readers.contains(&make_txn(1)));
        assert!(readers.contains(&make_txn(2)));

        tracker.remove_transaction(make_txn(1));
        let readers = tracker.get_readers_of_component("Position");
        assert!(!readers.contains(&make_txn(1)));
        assert!(readers.contains(&make_txn(2)));
    }
}
```

## Performance Considerations
- Conflict tracking is O(1) per operation with HashMap
- Dangerous structure check is O(in * out) at commit time
- Predicate locks use simple component-type matching (can be refined)
- Read tracker cleanup prevents unbounded memory growth

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Dangerous structure detection verified
- [ ] Integration with transaction manager planned
- [ ] Documentation added for public types
