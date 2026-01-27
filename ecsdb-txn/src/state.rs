//! Transaction state types.
//!
//! This module defines the core transaction state machine and the
//! `Transaction` type that tracks a transaction's lifecycle, including
//! read/write sets for conflict detection and SSI support.

use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Instant;

use hashbrown::HashSet;
use parking_lot::RwLock;
use smallvec::SmallVec;
use uuid::Uuid;

use crate::id::TransactionId;
use crate::snapshot::Snapshot;

/// The state of a transaction in its lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum TransactionState {
    /// Transaction is active and can perform operations.
    #[default]
    Active = 0,
    /// Transaction is preparing to commit (two-phase commit).
    Preparing = 1,
    /// Transaction has successfully committed.
    Committed = 2,
    /// Transaction has been aborted.
    Aborted = 3,
}

impl TransactionState {
    /// Check if the transaction is still active (can perform operations).
    pub fn is_active(self) -> bool {
        matches!(self, Self::Active | Self::Preparing)
    }

    /// Check if the transaction has ended (committed or aborted).
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Committed | Self::Aborted)
    }

    /// Alias for is_terminal - check if transaction has ended.
    pub fn is_ended(self) -> bool {
        self.is_terminal()
    }

    /// Check if the transaction is committed.
    pub fn is_committed(self) -> bool {
        matches!(self, Self::Committed)
    }

    /// Check if the transaction is aborted.
    pub fn is_aborted(self) -> bool {
        matches!(self, Self::Aborted)
    }

    /// Check if a transition from this state to target is valid.
    pub fn can_transition_to(self, target: Self) -> bool {
        matches!(
            (self, target),
            (Self::Active, Self::Preparing)
                | (Self::Active, Self::Committed)
                | (Self::Active, Self::Aborted)
                | (Self::Preparing, Self::Committed)
                | (Self::Preparing, Self::Aborted)
        )
    }
}

impl From<u8> for TransactionState {
    fn from(value: u8) -> Self {
        match value {
            0 => Self::Active,
            1 => Self::Preparing,
            2 => Self::Committed,
            3 => Self::Aborted,
            _ => Self::Aborted, // Invalid values default to Aborted for safety
        }
    }
}

/// Thread-safe atomic transaction state.
///
/// Allows lock-free reads and CAS-based state transitions.
#[derive(Debug)]
pub struct AtomicTransactionState(AtomicU8);

impl AtomicTransactionState {
    /// Create a new atomic state.
    pub fn new(state: TransactionState) -> Self {
        Self(AtomicU8::new(state as u8))
    }

    /// Load the current state.
    pub fn load(&self) -> TransactionState {
        TransactionState::from(self.0.load(Ordering::SeqCst))
    }

    /// Attempt to transition from one state to another.
    ///
    /// Returns true if the transition succeeded, false if:
    /// - The transition is not valid (e.g., Committed -> Active)
    /// - The current state doesn't match `from`
    pub fn transition(&self, from: TransactionState, to: TransactionState) -> bool {
        if !from.can_transition_to(to) {
            return false;
        }
        self.0
            .compare_exchange(from as u8, to as u8, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// Force the state to Aborted, returning the previous state.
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

impl Clone for AtomicTransactionState {
    fn clone(&self) -> Self {
        Self::new(self.load())
    }
}

/// Isolation level for a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IsolationLevel {
    /// Read uncommitted: allows dirty reads.
    ReadUncommitted,
    /// Read committed: sees only committed data at statement start.
    #[default]
    ReadCommitted,
    /// Repeatable read: sees snapshot from transaction start.
    RepeatableRead,
    /// Serializable: full serializability via SSI.
    Serializable,
}

impl IsolationLevel {
    /// Check if this isolation level requires a snapshot.
    pub fn requires_snapshot(self) -> bool {
        matches!(self, Self::RepeatableRead | Self::Serializable)
    }

    /// Check if this isolation level requires predicate locks (SSI).
    pub fn requires_predicate_locks(self) -> bool {
        matches!(self, Self::Serializable)
    }

    /// Check if this isolation level allows dirty reads.
    pub fn allows_dirty_reads(self) -> bool {
        matches!(self, Self::ReadUncommitted)
    }

    /// Check if this isolation level prevents non-repeatable reads.
    pub fn prevents_non_repeatable_reads(self) -> bool {
        matches!(self, Self::RepeatableRead | Self::Serializable)
    }

    /// Check if this isolation level prevents phantom reads.
    pub fn prevents_phantom_reads(self) -> bool {
        matches!(self, Self::Serializable)
    }
}

/// A predicate read for SSI conflict detection.
///
/// Tracks which entities matched a predicate query, allowing detection
/// of phantom reads in serializable isolation.
#[derive(Debug, Clone)]
pub struct PredicateRead {
    /// The component type being queried.
    pub component_type: String,
    /// Hash of the predicate for quick comparison.
    pub predicate_hash: u64,
    /// Entities that matched the predicate.
    pub matched_entities: SmallVec<[Uuid; 8]>,
}

impl PredicateRead {
    /// Create a new predicate read.
    pub fn new(component_type: String, predicate_hash: u64) -> Self {
        Self {
            component_type,
            predicate_hash,
            matched_entities: SmallVec::new(),
        }
    }

    /// Add a matched entity.
    pub fn add_match(&mut self, entity: Uuid) {
        self.matched_entities.push(entity);
    }
}

/// Set of resources read by a transaction.
#[derive(Debug, Default)]
pub struct ReadSet {
    /// Entities read (by ID).
    pub entities: HashSet<Uuid>,
    /// Components read (entity ID, component type).
    pub components: HashSet<(Uuid, String)>,
    /// Predicate reads for SSI.
    pub predicates: Vec<PredicateRead>,
}

impl ReadSet {
    /// Create a new empty read set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear the read set.
    pub fn clear(&mut self) {
        self.entities.clear();
        self.components.clear();
        self.predicates.clear();
    }

    /// Check if the read set is empty.
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty() && self.components.is_empty() && self.predicates.is_empty()
    }

    /// Get the number of items in the read set.
    pub fn len(&self) -> usize {
        self.entities.len() + self.components.len() + self.predicates.len()
    }
}

/// Set of resources written by a transaction.
#[derive(Debug, Default)]
pub struct WriteSet {
    /// Entities inserted.
    pub inserts: HashSet<Uuid>,
    /// Components updated (entity ID, component type).
    pub updates: HashSet<(Uuid, String)>,
    /// Entities deleted.
    pub deletes: HashSet<Uuid>,
}

impl WriteSet {
    /// Create a new empty write set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear the write set.
    pub fn clear(&mut self) {
        self.inserts.clear();
        self.updates.clear();
        self.deletes.clear();
    }

    /// Check if the write set is empty.
    pub fn is_empty(&self) -> bool {
        self.inserts.is_empty() && self.updates.is_empty() && self.deletes.is_empty()
    }

    /// Get the number of items in the write set.
    pub fn len(&self) -> usize {
        self.inserts.len() + self.updates.len() + self.deletes.len()
    }

    /// Get all affected entity IDs.
    pub fn affected_entities(&self) -> impl Iterator<Item = &Uuid> {
        self.inserts
            .iter()
            .chain(self.updates.iter().map(|(e, _)| e))
            .chain(self.deletes.iter())
    }
}

/// A transaction with its associated state and metadata.
#[derive(Debug)]
pub struct Transaction {
    /// Unique identifier for this transaction.
    id: TransactionId,
    /// Current state of the transaction (atomic for thread-safety).
    state: AtomicTransactionState,
    /// Isolation level.
    isolation_level: IsolationLevel,
    /// Snapshot for visibility checks.
    snapshot: Option<Snapshot>,
    /// Whether this is a read-only transaction.
    read_only: bool,
    /// When the transaction started.
    start_time: Instant,
    /// Commit timestamp (set when committed).
    commit_timestamp: RwLock<Option<TransactionId>>,
    /// Resources read by this transaction.
    read_set: RwLock<ReadSet>,
    /// Resources written by this transaction.
    write_set: RwLock<WriteSet>,
}

impl Transaction {
    /// Create a new active transaction.
    pub fn new(id: TransactionId) -> Self {
        Self {
            id,
            state: AtomicTransactionState::new(TransactionState::Active),
            isolation_level: IsolationLevel::default(),
            snapshot: None,
            read_only: false,
            start_time: Instant::now(),
            commit_timestamp: RwLock::new(None),
            read_set: RwLock::new(ReadSet::new()),
            write_set: RwLock::new(WriteSet::new()),
        }
    }

    /// Create a new transaction with a specific isolation level.
    pub fn with_isolation(id: TransactionId, isolation_level: IsolationLevel) -> Self {
        Self {
            id,
            state: AtomicTransactionState::new(TransactionState::Active),
            isolation_level,
            snapshot: None,
            read_only: false,
            start_time: Instant::now(),
            commit_timestamp: RwLock::new(None),
            read_set: RwLock::new(ReadSet::new()),
            write_set: RwLock::new(WriteSet::new()),
        }
    }

    /// Create a read-only transaction.
    pub fn read_only(id: TransactionId) -> Self {
        Self {
            id,
            state: AtomicTransactionState::new(TransactionState::Active),
            isolation_level: IsolationLevel::default(),
            snapshot: None,
            read_only: true,
            start_time: Instant::now(),
            commit_timestamp: RwLock::new(None),
            read_set: RwLock::new(ReadSet::new()),
            write_set: RwLock::new(WriteSet::new()),
        }
    }

    /// Attach a snapshot to this transaction.
    pub fn with_snapshot(mut self, snapshot: Snapshot) -> Self {
        self.snapshot = Some(snapshot);
        self
    }

    /// Get the transaction ID.
    pub fn id(&self) -> TransactionId {
        self.id
    }

    /// Get the current state.
    pub fn state(&self) -> TransactionState {
        self.state.load()
    }

    /// Get the isolation level.
    pub fn isolation_level(&self) -> IsolationLevel {
        self.isolation_level
    }

    /// Check if this is a read-only transaction.
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Get the snapshot, if any.
    pub fn snapshot(&self) -> Option<&Snapshot> {
        self.snapshot.as_ref()
    }

    /// Set the snapshot for this transaction.
    pub fn set_snapshot(&mut self, snapshot: Snapshot) {
        self.snapshot = Some(snapshot);
    }

    /// Get the transaction start time.
    pub fn start_time(&self) -> Instant {
        self.start_time
    }

    /// Get the duration since transaction start.
    pub fn duration(&self) -> std::time::Duration {
        self.start_time.elapsed()
    }

    /// Get the commit timestamp, if committed.
    pub fn commit_timestamp(&self) -> Option<TransactionId> {
        *self.commit_timestamp.read()
    }

    /// Check if the transaction is active.
    pub fn is_active(&self) -> bool {
        self.state.load().is_active()
    }

    /// Check if the transaction is committed.
    pub fn is_committed(&self) -> bool {
        self.state.load().is_committed()
    }

    /// Check if the transaction is aborted.
    pub fn is_aborted(&self) -> bool {
        self.state.load().is_aborted()
    }

    // State transitions

    /// Transition to preparing state (for two-phase commit).
    pub fn try_prepare(&self) -> bool {
        self.state
            .transition(TransactionState::Active, TransactionState::Preparing)
    }

    /// Transition to committed state with a commit timestamp.
    pub fn try_commit(&self, commit_ts: TransactionId) -> bool {
        let current = self.state.load();
        let can_commit = matches!(
            current,
            TransactionState::Active | TransactionState::Preparing
        );

        if can_commit {
            *self.commit_timestamp.write() = Some(commit_ts);
            self.state.transition(current, TransactionState::Committed)
        } else {
            false
        }
    }

    /// Transition to committed state (legacy method without timestamp).
    pub fn commit(&self) -> bool {
        self.try_commit(self.id)
    }

    /// Abort the transaction.
    pub fn abort(&self) -> bool {
        let current = self.state.load();
        if current.is_terminal() {
            return false;
        }
        self.state.force_abort();
        true
    }

    // Read set operations

    /// Record a read of an entity.
    pub fn add_read(&self, entity_id: Uuid) {
        self.read_set.write().entities.insert(entity_id);
    }

    /// Record a read of a component.
    pub fn add_component_read(&self, entity_id: Uuid, component: String) {
        self.read_set.write().components.insert((entity_id, component));
    }

    /// Record a predicate read (for SSI).
    pub fn add_predicate_read(&self, predicate: PredicateRead) {
        self.read_set.write().predicates.push(predicate);
    }

    /// Get read access to the read set.
    pub fn read_set(&self) -> parking_lot::RwLockReadGuard<'_, ReadSet> {
        self.read_set.read()
    }

    // Write set operations

    /// Record an entity insert.
    pub fn add_insert(&self, entity_id: Uuid) {
        self.write_set.write().inserts.insert(entity_id);
    }

    /// Record a component update.
    pub fn add_update(&self, entity_id: Uuid, component: String) {
        self.write_set.write().updates.insert((entity_id, component));
    }

    /// Record an entity delete.
    pub fn add_delete(&self, entity_id: Uuid) {
        self.write_set.write().deletes.insert(entity_id);
    }

    /// Get read access to the write set.
    pub fn write_set(&self) -> parking_lot::RwLockReadGuard<'_, WriteSet> {
        self.write_set.read()
    }

    /// Check if the transaction has any writes.
    pub fn has_writes(&self) -> bool {
        !self.write_set.read().is_empty()
    }

    /// Check if this transaction conflicts with another (write-write conflict).
    pub fn conflicts_with(&self, other: &Transaction) -> bool {
        let my_writes = self.write_set.read();
        let other_writes = other.write_set.read();

        // Check insert conflicts
        for entity in &my_writes.inserts {
            if other_writes.inserts.contains(entity)
                || other_writes.updates.iter().any(|(e, _)| e == entity)
                || other_writes.deletes.contains(entity)
            {
                return true;
            }
        }

        // Check update conflicts
        for (entity, comp) in &my_writes.updates {
            if other_writes.updates.contains(&(*entity, comp.clone()))
                || other_writes.deletes.contains(entity)
            {
                return true;
            }
        }

        // Check delete conflicts
        for entity in &my_writes.deletes {
            if other_writes.inserts.contains(entity)
                || other_writes.updates.iter().any(|(e, _)| e == entity)
                || other_writes.deletes.contains(entity)
            {
                return true;
            }
        }

        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TransactionState tests

    #[test]
    fn test_transaction_state_is_active() {
        assert!(TransactionState::Active.is_active());
        assert!(TransactionState::Preparing.is_active());
        assert!(!TransactionState::Committed.is_active());
        assert!(!TransactionState::Aborted.is_active());
    }

    #[test]
    fn test_transaction_state_is_terminal() {
        assert!(!TransactionState::Active.is_terminal());
        assert!(!TransactionState::Preparing.is_terminal());
        assert!(TransactionState::Committed.is_terminal());
        assert!(TransactionState::Aborted.is_terminal());
    }

    #[test]
    fn test_transaction_state_is_ended() {
        assert!(!TransactionState::Active.is_ended());
        assert!(TransactionState::Committed.is_ended());
        assert!(TransactionState::Aborted.is_ended());
    }

    #[test]
    fn test_transaction_state_can_transition_to() {
        // Valid transitions from Active
        assert!(TransactionState::Active.can_transition_to(TransactionState::Preparing));
        assert!(TransactionState::Active.can_transition_to(TransactionState::Committed));
        assert!(TransactionState::Active.can_transition_to(TransactionState::Aborted));

        // Valid transitions from Preparing
        assert!(TransactionState::Preparing.can_transition_to(TransactionState::Committed));
        assert!(TransactionState::Preparing.can_transition_to(TransactionState::Aborted));

        // Invalid transitions
        assert!(!TransactionState::Committed.can_transition_to(TransactionState::Active));
        assert!(!TransactionState::Aborted.can_transition_to(TransactionState::Active));
        assert!(!TransactionState::Preparing.can_transition_to(TransactionState::Active));
    }

    #[test]
    fn test_transaction_state_from_u8() {
        assert_eq!(TransactionState::from(0), TransactionState::Active);
        assert_eq!(TransactionState::from(1), TransactionState::Preparing);
        assert_eq!(TransactionState::from(2), TransactionState::Committed);
        assert_eq!(TransactionState::from(3), TransactionState::Aborted);
        assert_eq!(TransactionState::from(255), TransactionState::Aborted); // Invalid defaults to Aborted
    }

    // AtomicTransactionState tests

    #[test]
    fn test_atomic_state_new() {
        let state = AtomicTransactionState::new(TransactionState::Active);
        assert_eq!(state.load(), TransactionState::Active);
    }

    #[test]
    fn test_atomic_state_transitions() {
        let state = AtomicTransactionState::new(TransactionState::Active);

        assert!(state.transition(TransactionState::Active, TransactionState::Preparing));
        assert_eq!(state.load(), TransactionState::Preparing);

        assert!(state.transition(TransactionState::Preparing, TransactionState::Committed));
        assert_eq!(state.load(), TransactionState::Committed);

        // Can't transition from terminal state
        assert!(!state.transition(TransactionState::Committed, TransactionState::Active));
    }

    #[test]
    fn test_atomic_state_invalid_transition() {
        let state = AtomicTransactionState::new(TransactionState::Active);

        // Wrong current state
        assert!(!state.transition(TransactionState::Preparing, TransactionState::Committed));
        assert_eq!(state.load(), TransactionState::Active);
    }

    #[test]
    fn test_atomic_state_force_abort() {
        let state = AtomicTransactionState::new(TransactionState::Preparing);
        let prev = state.force_abort();
        assert_eq!(prev, TransactionState::Preparing);
        assert_eq!(state.load(), TransactionState::Aborted);
    }

    // IsolationLevel tests

    #[test]
    fn test_isolation_level_default() {
        assert_eq!(IsolationLevel::default(), IsolationLevel::ReadCommitted);
    }

    #[test]
    fn test_isolation_level_requires_snapshot() {
        assert!(!IsolationLevel::ReadUncommitted.requires_snapshot());
        assert!(!IsolationLevel::ReadCommitted.requires_snapshot());
        assert!(IsolationLevel::RepeatableRead.requires_snapshot());
        assert!(IsolationLevel::Serializable.requires_snapshot());
    }

    #[test]
    fn test_isolation_level_requires_predicate_locks() {
        assert!(!IsolationLevel::ReadUncommitted.requires_predicate_locks());
        assert!(!IsolationLevel::ReadCommitted.requires_predicate_locks());
        assert!(!IsolationLevel::RepeatableRead.requires_predicate_locks());
        assert!(IsolationLevel::Serializable.requires_predicate_locks());
    }

    #[test]
    fn test_isolation_level_allows_dirty_reads() {
        assert!(IsolationLevel::ReadUncommitted.allows_dirty_reads());
        assert!(!IsolationLevel::ReadCommitted.allows_dirty_reads());
        assert!(!IsolationLevel::RepeatableRead.allows_dirty_reads());
        assert!(!IsolationLevel::Serializable.allows_dirty_reads());
    }

    #[test]
    fn test_isolation_level_prevents_non_repeatable_reads() {
        assert!(!IsolationLevel::ReadUncommitted.prevents_non_repeatable_reads());
        assert!(!IsolationLevel::ReadCommitted.prevents_non_repeatable_reads());
        assert!(IsolationLevel::RepeatableRead.prevents_non_repeatable_reads());
        assert!(IsolationLevel::Serializable.prevents_non_repeatable_reads());
    }

    // ReadSet tests

    #[test]
    fn test_read_set_new() {
        let rs = ReadSet::new();
        assert!(rs.is_empty());
        assert_eq!(rs.len(), 0);
    }

    #[test]
    fn test_read_set_operations() {
        let mut rs = ReadSet::new();
        let entity = Uuid::new_v4();

        rs.entities.insert(entity);
        rs.components.insert((entity, "Position".to_string()));

        assert!(!rs.is_empty());
        assert_eq!(rs.len(), 2);

        rs.clear();
        assert!(rs.is_empty());
    }

    // WriteSet tests

    #[test]
    fn test_write_set_new() {
        let ws = WriteSet::new();
        assert!(ws.is_empty());
        assert_eq!(ws.len(), 0);
    }

    #[test]
    fn test_write_set_operations() {
        let mut ws = WriteSet::new();
        let entity = Uuid::new_v4();

        ws.inserts.insert(entity);
        ws.updates.insert((entity, "Position".to_string()));

        assert!(!ws.is_empty());
        assert_eq!(ws.len(), 2);

        ws.clear();
        assert!(ws.is_empty());
    }

    #[test]
    fn test_write_set_affected_entities() {
        let mut ws = WriteSet::new();
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();
        let e3 = Uuid::new_v4();

        ws.inserts.insert(e1);
        ws.updates.insert((e2, "Position".to_string()));
        ws.deletes.insert(e3);

        let affected: Vec<_> = ws.affected_entities().collect();
        assert_eq!(affected.len(), 3);
    }

    // PredicateRead tests

    #[test]
    fn test_predicate_read_new() {
        let pr = PredicateRead::new("Position".to_string(), 12345);
        assert_eq!(pr.component_type, "Position");
        assert_eq!(pr.predicate_hash, 12345);
        assert!(pr.matched_entities.is_empty());
    }

    #[test]
    fn test_predicate_read_add_match() {
        let mut pr = PredicateRead::new("Position".to_string(), 12345);
        let entity = Uuid::new_v4();
        pr.add_match(entity);
        assert_eq!(pr.matched_entities.len(), 1);
        assert_eq!(pr.matched_entities[0], entity);
    }

    // Transaction tests

    #[test]
    fn test_transaction_new() {
        let txn = Transaction::new(TransactionId::new(42));
        assert_eq!(txn.id(), TransactionId::new(42));
        assert!(txn.state().is_active());
        assert!(!txn.is_read_only());
        assert!(!txn.has_writes());
    }

    #[test]
    fn test_transaction_with_isolation() {
        let txn = Transaction::with_isolation(
            TransactionId::new(1),
            IsolationLevel::Serializable,
        );
        assert_eq!(txn.isolation_level(), IsolationLevel::Serializable);
    }

    #[test]
    fn test_transaction_read_only() {
        let txn = Transaction::read_only(TransactionId::new(1));
        assert!(txn.is_read_only());
    }

    #[test]
    fn test_transaction_lifecycle() {
        let id = TransactionId::from_parts(1, 100);
        let txn = Transaction::new(id);

        assert!(txn.is_active());
        assert!(!txn.has_writes());

        txn.add_insert(Uuid::new_v4());
        assert!(txn.has_writes());

        assert!(txn.try_commit(TransactionId::from_parts(1, 101)));
        assert!(txn.is_committed());
        assert_eq!(txn.commit_timestamp(), Some(TransactionId::from_parts(1, 101)));
    }

    #[test]
    fn test_transaction_prepare_then_commit() {
        let txn = Transaction::new(TransactionId::new(1));

        assert!(txn.try_prepare());
        assert_eq!(txn.state(), TransactionState::Preparing);

        assert!(txn.try_commit(TransactionId::new(2)));
        assert!(txn.is_committed());
    }

    #[test]
    fn test_transaction_abort() {
        let txn = Transaction::new(TransactionId::new(1));
        assert!(txn.abort());
        assert!(txn.is_aborted());
        assert!(!txn.abort()); // Can't abort twice
    }

    #[test]
    fn test_transaction_commit_legacy() {
        let txn = Transaction::new(TransactionId::new(1));
        assert!(txn.commit());
        assert!(txn.is_committed());
        assert!(!txn.commit()); // Can't commit twice
    }

    #[test]
    fn test_transaction_read_set() {
        let txn = Transaction::new(TransactionId::new(1));
        let entity = Uuid::new_v4();

        txn.add_read(entity);
        txn.add_component_read(entity, "Position".to_string());

        let rs = txn.read_set();
        assert!(rs.entities.contains(&entity));
        assert!(rs.components.contains(&(entity, "Position".to_string())));
    }

    #[test]
    fn test_transaction_write_set() {
        let txn = Transaction::new(TransactionId::new(1));
        let entity = Uuid::new_v4();

        txn.add_insert(entity);
        txn.add_update(entity, "Position".to_string());

        let ws = txn.write_set();
        assert!(ws.inserts.contains(&entity));
        assert!(ws.updates.contains(&(entity, "Position".to_string())));
    }

    #[test]
    fn test_transaction_predicate_read() {
        let txn = Transaction::new(TransactionId::new(1));
        let predicate = PredicateRead::new("Position".to_string(), 12345);

        txn.add_predicate_read(predicate);

        let rs = txn.read_set();
        assert_eq!(rs.predicates.len(), 1);
        assert_eq!(rs.predicates[0].component_type, "Position");
    }

    #[test]
    fn test_transaction_duration() {
        let txn = Transaction::new(TransactionId::new(1));
        std::thread::sleep(std::time::Duration::from_millis(10));
        assert!(txn.duration().as_millis() >= 10);
    }

    #[test]
    fn test_conflict_detection_no_conflict() {
        let txn1 = Transaction::new(TransactionId::new(1));
        let txn2 = Transaction::new(TransactionId::new(2));

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        txn1.add_update(entity1, "Position".to_string());
        txn2.add_update(entity2, "Position".to_string());

        assert!(!txn1.conflicts_with(&txn2));
    }

    #[test]
    fn test_conflict_detection_same_entity_same_component() {
        let txn1 = Transaction::new(TransactionId::new(1));
        let txn2 = Transaction::new(TransactionId::new(2));

        let entity = Uuid::new_v4();

        txn1.add_update(entity, "Position".to_string());
        txn2.add_update(entity, "Position".to_string());

        assert!(txn1.conflicts_with(&txn2));
    }

    #[test]
    fn test_conflict_detection_same_entity_different_component() {
        let txn1 = Transaction::new(TransactionId::new(1));
        let txn2 = Transaction::new(TransactionId::new(2));

        let entity = Uuid::new_v4();

        txn1.add_update(entity, "Position".to_string());
        txn2.add_update(entity, "Velocity".to_string());

        assert!(!txn1.conflicts_with(&txn2));
    }

    #[test]
    fn test_conflict_detection_insert_vs_delete() {
        let txn1 = Transaction::new(TransactionId::new(1));
        let txn2 = Transaction::new(TransactionId::new(2));

        let entity = Uuid::new_v4();

        txn1.add_insert(entity);
        txn2.add_delete(entity);

        assert!(txn1.conflicts_with(&txn2));
    }

    #[test]
    fn test_conflict_detection_update_vs_delete() {
        let txn1 = Transaction::new(TransactionId::new(1));
        let txn2 = Transaction::new(TransactionId::new(2));

        let entity = Uuid::new_v4();

        txn1.add_update(entity, "Position".to_string());
        txn2.add_delete(entity);

        assert!(txn1.conflicts_with(&txn2));
    }
}
