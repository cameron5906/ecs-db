# TICKET-11-003: Transaction State

## Metadata
- **Sprint:** 11
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-11-001, TICKET-11-002
- **Blocks:** TICKET-11-005, TICKET-11-012

## Description
Implement the `Transaction` struct and `TransactionState` enum that track the lifecycle and metadata of individual transactions. This includes read/write sets, isolation level configuration, and state transitions that form the core of transaction management.

## Acceptance Criteria
- [ ] TransactionState enum with Active, Committed, Aborted states
- [ ] Transaction struct with full metadata
- [ ] Read set and write set tracking
- [ ] Isolation level support (ReadCommitted, RepeatableRead, Serializable)
- [ ] Thread-safe state transitions
- [ ] Timestamp tracking for visibility

## Technical Details

### Transaction State Enum
```rust
// ecsdb-txn/src/state.rs

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TransactionState {
    Active = 0,
    Preparing = 1,
    Committed = 2,
    Aborted = 3,
}

impl TransactionState {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Committed | Self::Aborted)
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Active | Self::Preparing)
    }

    pub fn can_transition_to(self, target: Self) -> bool {
        match (self, target) {
            (Self::Active, Self::Preparing) => true,
            (Self::Active, Self::Committed) => true,
            (Self::Active, Self::Aborted) => true,
            (Self::Preparing, Self::Committed) => true,
            (Self::Preparing, Self::Aborted) => true,
            _ => false,
        }
    }
}

impl From<u8> for TransactionState {
    fn from(value: u8) -> Self {
        match value {
            0 => Self::Active,
            1 => Self::Preparing,
            2 => Self::Committed,
            3 => Self::Aborted,
            _ => Self::Aborted,
        }
    }
}

#[derive(Debug)]
pub struct AtomicTransactionState(AtomicU8);

impl AtomicTransactionState {
    pub fn new(state: TransactionState) -> Self {
        Self(AtomicU8::new(state as u8))
    }

    pub fn load(&self) -> TransactionState {
        TransactionState::from(self.0.load(Ordering::SeqCst))
    }

    pub fn transition(&self, from: TransactionState, to: TransactionState) -> bool {
        if !from.can_transition_to(to) {
            return false;
        }
        self.0
            .compare_exchange(from as u8, to as u8, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    pub fn force_abort(&self) -> TransactionState {
        let prev = self.0.swap(TransactionState::Aborted as u8, Ordering::SeqCst);
        TransactionState::from(prev)
    }
}

impl Default for AtomicTransactionState {
    fn default() -> Self {
        Self::new(TransactionState::Active)
    }
}
```

### Isolation Levels
```rust
// ecsdb-txn/src/state.rs (continued)

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IsolationLevel {
    ReadUncommitted,
    #[default]
    ReadCommitted,
    RepeatableRead,
    Serializable,
}

impl IsolationLevel {
    pub fn requires_snapshot(self) -> bool {
        matches!(self, Self::RepeatableRead | Self::Serializable)
    }

    pub fn requires_predicate_locks(self) -> bool {
        matches!(self, Self::Serializable)
    }

    pub fn allows_dirty_reads(self) -> bool {
        matches!(self, Self::ReadUncommitted)
    }
}
```

### Transaction Struct
```rust
// ecsdb-txn/src/state.rs (continued)

use crate::id::TransactionId;
use crate::snapshot::Snapshot;
use hashbrown::HashSet;
use parking_lot::RwLock;
use smallvec::SmallVec;
use std::time::Instant;
use uuid::Uuid;

#[derive(Debug)]
pub struct Transaction {
    pub id: TransactionId,
    state: AtomicTransactionState,
    pub isolation_level: IsolationLevel,
    pub snapshot: Option<Snapshot>,
    pub start_time: Instant,
    pub read_set: RwLock<ReadSet>,
    pub write_set: RwLock<WriteSet>,
    pub commit_timestamp: RwLock<Option<TransactionId>>,
}

#[derive(Debug, Default)]
pub struct ReadSet {
    pub entities: HashSet<Uuid>,
    pub components: HashSet<(Uuid, String)>,
    pub predicates: Vec<PredicateRead>,
}

#[derive(Debug, Clone)]
pub struct PredicateRead {
    pub component_type: String,
    pub predicate_hash: u64,
    pub matched_entities: SmallVec<[Uuid; 8]>,
}

#[derive(Debug, Default)]
pub struct WriteSet {
    pub inserts: HashSet<Uuid>,
    pub updates: HashSet<(Uuid, String)>,
    pub deletes: HashSet<Uuid>,
}

impl Transaction {
    pub fn new(id: TransactionId, isolation_level: IsolationLevel) -> Self {
        Self {
            id,
            state: AtomicTransactionState::new(TransactionState::Active),
            isolation_level,
            snapshot: None,
            start_time: Instant::now(),
            read_set: RwLock::new(ReadSet::default()),
            write_set: RwLock::new(WriteSet::default()),
            commit_timestamp: RwLock::new(None),
        }
    }

    pub fn with_snapshot(mut self, snapshot: Snapshot) -> Self {
        self.snapshot = Some(snapshot);
        self
    }

    pub fn state(&self) -> TransactionState {
        self.state.load()
    }

    pub fn is_active(&self) -> bool {
        self.state.load().is_active()
    }

    pub fn is_committed(&self) -> bool {
        matches!(self.state.load(), TransactionState::Committed)
    }

    pub fn is_aborted(&self) -> bool {
        matches!(self.state.load(), TransactionState::Aborted)
    }

    pub fn try_prepare(&self) -> bool {
        self.state.transition(TransactionState::Active, TransactionState::Preparing)
    }

    pub fn try_commit(&self, commit_ts: TransactionId) -> bool {
        let current = self.state.load();
        let can_commit = matches!(current, TransactionState::Active | TransactionState::Preparing);

        if can_commit {
            *self.commit_timestamp.write() = Some(commit_ts);
            self.state.transition(current, TransactionState::Committed)
        } else {
            false
        }
    }

    pub fn abort(&self) -> bool {
        let current = self.state.load();
        if current.is_terminal() {
            return false;
        }
        self.state.force_abort();
        true
    }

    pub fn add_read(&self, entity_id: Uuid) {
        self.read_set.write().entities.insert(entity_id);
    }

    pub fn add_component_read(&self, entity_id: Uuid, component: String) {
        self.read_set.write().components.insert((entity_id, component));
    }

    pub fn add_predicate_read(&self, predicate: PredicateRead) {
        self.read_set.write().predicates.push(predicate);
    }

    pub fn add_insert(&self, entity_id: Uuid) {
        self.write_set.write().inserts.insert(entity_id);
    }

    pub fn add_update(&self, entity_id: Uuid, component: String) {
        self.write_set.write().updates.insert((entity_id, component));
    }

    pub fn add_delete(&self, entity_id: Uuid) {
        self.write_set.write().deletes.insert(entity_id);
    }

    pub fn has_writes(&self) -> bool {
        let ws = self.write_set.read();
        !ws.inserts.is_empty() || !ws.updates.is_empty() || !ws.deletes.is_empty()
    }

    pub fn duration(&self) -> std::time::Duration {
        self.start_time.elapsed()
    }

    pub fn conflicts_with(&self, other: &Transaction) -> bool {
        let my_writes = self.write_set.read();
        let other_writes = other.write_set.read();

        for entity in &my_writes.inserts {
            if other_writes.inserts.contains(entity) ||
               other_writes.updates.iter().any(|(e, _)| e == entity) ||
               other_writes.deletes.contains(entity) {
                return true;
            }
        }

        for (entity, comp) in &my_writes.updates {
            if other_writes.updates.contains(&(*entity, comp.clone())) ||
               other_writes.deletes.contains(entity) {
                return true;
            }
        }

        for entity in &my_writes.deletes {
            if other_writes.inserts.contains(entity) ||
               other_writes.updates.iter().any(|(e, _)| e == entity) ||
               other_writes.deletes.contains(entity) {
                return true;
            }
        }

        false
    }
}

impl ReadSet {
    pub fn clear(&mut self) {
        self.entities.clear();
        self.components.clear();
        self.predicates.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.entities.is_empty() && self.components.is_empty() && self.predicates.is_empty()
    }
}

impl WriteSet {
    pub fn clear(&mut self) {
        self.inserts.clear();
        self.updates.clear();
        self.deletes.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.inserts.is_empty() && self.updates.is_empty() && self.deletes.is_empty()
    }

    pub fn affected_entities(&self) -> impl Iterator<Item = &Uuid> {
        self.inserts
            .iter()
            .chain(self.updates.iter().map(|(e, _)| e))
            .chain(self.deletes.iter())
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/src/state.rs` | Create | Transaction and state types |
| `ecsdb-txn/src/lib.rs` | Modify | Add state module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_state_transitions() {
        let state = AtomicTransactionState::new(TransactionState::Active);

        assert!(state.transition(TransactionState::Active, TransactionState::Preparing));
        assert_eq!(state.load(), TransactionState::Preparing);

        assert!(state.transition(TransactionState::Preparing, TransactionState::Committed));
        assert_eq!(state.load(), TransactionState::Committed);

        assert!(!state.transition(TransactionState::Committed, TransactionState::Active));
    }

    #[test]
    fn test_transaction_lifecycle() {
        let id = TransactionId::from_parts(1, 100);
        let txn = Transaction::new(id, IsolationLevel::Serializable);

        assert!(txn.is_active());
        assert!(!txn.has_writes());

        txn.add_insert(Uuid::new_v4());
        assert!(txn.has_writes());

        assert!(txn.try_commit(TransactionId::from_parts(1, 101)));
        assert!(txn.is_committed());
    }

    #[test]
    fn test_conflict_detection() {
        let id1 = TransactionId::from_parts(1, 100);
        let id2 = TransactionId::from_parts(1, 101);

        let txn1 = Transaction::new(id1, IsolationLevel::Serializable);
        let txn2 = Transaction::new(id2, IsolationLevel::Serializable);

        let entity = Uuid::new_v4();
        txn1.add_update(entity, "Position".to_string());
        txn2.add_update(entity, "Position".to_string());

        assert!(txn1.conflicts_with(&txn2));
    }

    #[test]
    fn test_isolation_levels() {
        assert!(IsolationLevel::Serializable.requires_snapshot());
        assert!(IsolationLevel::Serializable.requires_predicate_locks());
        assert!(!IsolationLevel::ReadCommitted.requires_snapshot());
        assert!(IsolationLevel::ReadUncommitted.allows_dirty_reads());
    }
}
```

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] State transitions are thread-safe
- [ ] Documentation added for public types
- [ ] Code reviewed
