//! Serializable Snapshot Isolation (SSI) implementation.
//!
//! This module provides types and tracking for SSI conflict detection,
//! including read-write (rw) and write-read (wr) anti-dependency tracking.
//!
//! # SSI Theory
//!
//! SSI extends snapshot isolation to provide full serializability by detecting
//! "dangerous structures" in the serialization graph:
//!
//! 1. **Read-Write Antidependency (rw-conflict)**: T1 reads version V, T2 writes
//!    new version V' that T1 should have seen.
//!
//! 2. **Dangerous Structure**: Two consecutive rw-antidependencies:
//!    T1 --rw--> T2 --rw--> T3, where T1 committed first.
//!
//! When a transaction is a "pivot" (has both incoming and outgoing rw-conflicts
//! with committed transactions), it must be aborted to prevent anomalies.
//!
//! # Example
//!
//! ```rust
//! use ecsdb_txn::ssi::{SsiManager, SsiAbortReason};
//! use ecsdb_txn::snapshot::Snapshot;
//! use ecsdb_txn::id::TransactionId;
//!
//! let manager = SsiManager::new();
//!
//! // Register transactions with their snapshots
//! let snapshot = Snapshot::empty();
//! let txn1 = manager.register_transaction(TransactionId::new(1), snapshot.clone());
//! let txn2 = manager.register_transaction(TransactionId::new(2), snapshot);
//!
//! // Record reads and writes, check for conflicts at commit time
//! match manager.check_safe_to_commit(TransactionId::new(1)) {
//!     Ok(()) => { /* safe to commit */ }
//!     Err(reason) => { /* must abort */ }
//! }
//! ```

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use parking_lot::RwLock;

use crate::id::TransactionId;
use crate::snapshot::Snapshot;

/// Type of conflict edge in SSI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConflictType {
    /// Read-write conflict: T1 read X, T2 wrote X.
    ReadWrite,
    /// Write-read conflict: T1 wrote X, T2 read X.
    WriteRead,
    /// Write-write conflict: T1 wrote X, T2 wrote X.
    WriteWrite,
}

/// A conflict edge between two transactions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConflictEdge {
    /// The "from" transaction (reader or earlier writer).
    pub from: TransactionId,
    /// The "to" transaction (writer or later reader).
    pub to: TransactionId,
    /// The type of conflict.
    pub conflict_type: ConflictType,
}

impl ConflictEdge {
    /// Create a new conflict edge.
    pub fn new(from: TransactionId, to: TransactionId, conflict_type: ConflictType) -> Self {
        Self {
            from,
            to,
            conflict_type,
        }
    }

    /// Create a read-write conflict edge.
    pub fn read_write(reader: TransactionId, writer: TransactionId) -> Self {
        Self::new(reader, writer, ConflictType::ReadWrite)
    }

    /// Create a write-read conflict edge.
    pub fn write_read(writer: TransactionId, reader: TransactionId) -> Self {
        Self::new(writer, reader, ConflictType::WriteRead)
    }

    /// Create a write-write conflict edge.
    pub fn write_write(writer1: TransactionId, writer2: TransactionId) -> Self {
        Self::new(writer1, writer2, ConflictType::WriteWrite)
    }
}

/// SSI conflict graph for tracking dependencies.
#[derive(Debug, Default)]
pub struct ConflictGraph {
    /// Outgoing edges for each transaction.
    out_edges: HashMap<TransactionId, Vec<ConflictEdge>>,
    /// Incoming edges for each transaction.
    in_edges: HashMap<TransactionId, Vec<ConflictEdge>>,
}

impl ConflictGraph {
    /// Create a new empty conflict graph.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a conflict edge to the graph.
    pub fn add_edge(&mut self, edge: ConflictEdge) {
        self.out_edges.entry(edge.from).or_default().push(edge);
        self.in_edges.entry(edge.to).or_default().push(edge);
    }

    /// Add a read-write conflict.
    pub fn add_rw_conflict(&mut self, reader: TransactionId, writer: TransactionId) {
        self.add_edge(ConflictEdge::read_write(reader, writer));
    }

    /// Add a write-read conflict.
    pub fn add_wr_conflict(&mut self, writer: TransactionId, reader: TransactionId) {
        self.add_edge(ConflictEdge::write_read(writer, reader));
    }

    /// Get outgoing edges for a transaction.
    pub fn out_edges(&self, txn_id: TransactionId) -> &[ConflictEdge] {
        self.out_edges.get(&txn_id).map_or(&[], |v| v.as_slice())
    }

    /// Get incoming edges for a transaction.
    pub fn in_edges(&self, txn_id: TransactionId) -> &[ConflictEdge] {
        self.in_edges.get(&txn_id).map_or(&[], |v| v.as_slice())
    }

    /// Check if a transaction has any incoming rw-conflict.
    pub fn has_incoming_rw(&self, txn_id: TransactionId) -> bool {
        self.in_edges(txn_id)
            .iter()
            .any(|e| e.conflict_type == ConflictType::ReadWrite)
    }

    /// Check if a transaction has any outgoing rw-conflict.
    pub fn has_outgoing_rw(&self, txn_id: TransactionId) -> bool {
        self.out_edges(txn_id)
            .iter()
            .any(|e| e.conflict_type == ConflictType::ReadWrite)
    }

    /// Remove all edges involving a transaction.
    pub fn remove_transaction(&mut self, txn_id: TransactionId) {
        // Remove outgoing edges
        if let Some(edges) = self.out_edges.remove(&txn_id) {
            for edge in edges {
                if let Some(in_list) = self.in_edges.get_mut(&edge.to) {
                    in_list.retain(|e| e.from != txn_id);
                }
            }
        }

        // Remove incoming edges
        if let Some(edges) = self.in_edges.remove(&txn_id) {
            for edge in edges {
                if let Some(out_list) = self.out_edges.get_mut(&edge.from) {
                    out_list.retain(|e| e.to != txn_id);
                }
            }
        }
    }
}

/// SSI flags for a transaction.
#[derive(Debug, Clone, Copy, Default)]
pub struct SsiFlags {
    /// Transaction has an incoming rw-conflict from a committed transaction.
    pub in_conflict: bool,
    /// Transaction has an outgoing rw-conflict to a committed transaction.
    pub out_conflict: bool,
}

impl SsiFlags {
    /// Create new SSI flags.
    pub fn new() -> Self {
        Self::default()
    }

    /// Check if the transaction is in a dangerous structure.
    ///
    /// A dangerous structure is when a transaction has both incoming
    /// and outgoing rw-conflicts with committed transactions.
    pub fn is_dangerous(&self) -> bool {
        self.in_conflict && self.out_conflict
    }
}

/// SSI state tracker for a transaction.
#[derive(Debug, Default)]
pub struct SsiTracker {
    /// Read set: resources read by this transaction.
    read_set: HashSet<String>,
    /// Write set: resources written by this transaction.
    write_set: HashSet<String>,
    /// SSI flags.
    flags: SsiFlags,
}

impl SsiTracker {
    /// Create a new SSI tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a read operation.
    pub fn record_read(&mut self, resource: &str) {
        self.read_set.insert(resource.to_string());
    }

    /// Record a write operation.
    pub fn record_write(&mut self, resource: &str) {
        self.write_set.insert(resource.to_string());
    }

    /// Get the read set.
    pub fn read_set(&self) -> &HashSet<String> {
        &self.read_set
    }

    /// Get the write set.
    pub fn write_set(&self) -> &HashSet<String> {
        &self.write_set
    }

    /// Get the SSI flags.
    pub fn flags(&self) -> &SsiFlags {
        &self.flags
    }

    /// Get mutable SSI flags.
    pub fn flags_mut(&mut self) -> &mut SsiFlags {
        &mut self.flags
    }

    /// Check if the transaction should be aborted due to dangerous structure.
    pub fn should_abort(&self) -> bool {
        self.flags.is_dangerous()
    }
}

// ============================================================================
// Detailed Conflict Types
// ============================================================================

/// A detailed conflict record with resource and timing information.
#[derive(Debug, Clone)]
pub struct SsiConflict {
    /// The "from" transaction (e.g., reader in rw-conflict).
    pub from_txn: TransactionId,
    /// The "to" transaction (e.g., writer in rw-conflict).
    pub to_txn: TransactionId,
    /// The type of conflict.
    pub conflict_type: ConflictType,
    /// The resource involved in the conflict.
    pub resource: String,
    /// When the conflict was detected.
    pub detected_at: Instant,
}

impl SsiConflict {
    /// Create a new SSI conflict.
    pub fn new(
        from_txn: TransactionId,
        to_txn: TransactionId,
        conflict_type: ConflictType,
        resource: String,
    ) -> Self {
        Self {
            from_txn,
            to_txn,
            conflict_type,
            resource,
            detected_at: Instant::now(),
        }
    }

    /// Create a read-write conflict.
    pub fn read_write(reader: TransactionId, writer: TransactionId, resource: String) -> Self {
        Self::new(reader, writer, ConflictType::ReadWrite, resource)
    }

    /// Create a write-read conflict.
    pub fn write_read(writer: TransactionId, reader: TransactionId, resource: String) -> Self {
        Self::new(writer, reader, ConflictType::WriteRead, resource)
    }
}

// ============================================================================
// SSI Transaction State
// ============================================================================

/// SSI state for a single transaction.
///
/// Tracks the transaction's snapshot, conflicts, and commit status
/// for dangerous structure detection.
#[derive(Debug)]
pub struct SsiTransaction {
    /// The transaction ID.
    pub txn_id: TransactionId,
    /// The transaction's snapshot.
    pub snapshot: Snapshot,
    /// Incoming conflicts (this transaction is the "to" in the conflict).
    pub in_conflicts: RwLock<Vec<SsiConflict>>,
    /// Outgoing conflicts (this transaction is the "from" in the conflict).
    pub out_conflicts: RwLock<Vec<SsiConflict>>,
    /// Commit sequence number (None if not yet committed).
    pub commit_seq: RwLock<Option<u64>>,
    /// Whether this transaction has been aborted.
    pub aborted: RwLock<bool>,
}

impl SsiTransaction {
    /// Create a new SSI transaction.
    pub fn new(txn_id: TransactionId, snapshot: Snapshot) -> Self {
        Self {
            txn_id,
            snapshot,
            in_conflicts: RwLock::new(Vec::new()),
            out_conflicts: RwLock::new(Vec::new()),
            commit_seq: RwLock::new(None),
            aborted: RwLock::new(false),
        }
    }

    /// Add an incoming conflict.
    pub fn add_in_conflict(&self, conflict: SsiConflict) {
        self.in_conflicts.write().push(conflict);
    }

    /// Add an outgoing conflict.
    pub fn add_out_conflict(&self, conflict: SsiConflict) {
        self.out_conflicts.write().push(conflict);
    }

    /// Check if this transaction has any incoming conflicts.
    pub fn has_in_conflicts(&self) -> bool {
        !self.in_conflicts.read().is_empty()
    }

    /// Check if this transaction has any outgoing conflicts.
    pub fn has_out_conflicts(&self) -> bool {
        !self.out_conflicts.read().is_empty()
    }

    /// Check if this transaction is a dangerous pivot.
    ///
    /// A pivot is a transaction with both incoming and outgoing rw-conflicts.
    pub fn is_dangerous_pivot(&self) -> bool {
        self.has_in_conflicts() && self.has_out_conflicts()
    }

    /// Check if this transaction has been committed.
    pub fn is_committed(&self) -> bool {
        self.commit_seq.read().is_some()
    }

    /// Check if this transaction has been aborted.
    pub fn is_aborted(&self) -> bool {
        *self.aborted.read()
    }

    /// Get the commit sequence number.
    pub fn get_commit_seq(&self) -> Option<u64> {
        *self.commit_seq.read()
    }

    /// Set the commit sequence number.
    pub fn set_commit_seq(&self, seq: u64) {
        *self.commit_seq.write() = Some(seq);
    }

    /// Mark this transaction as aborted.
    pub fn mark_aborted(&self) {
        *self.aborted.write() = true;
    }

    /// Get the number of incoming conflicts.
    pub fn in_conflict_count(&self) -> usize {
        self.in_conflicts.read().len()
    }

    /// Get the number of outgoing conflicts.
    pub fn out_conflict_count(&self) -> usize {
        self.out_conflicts.read().len()
    }
}

// ============================================================================
// Predicate Locking
// ============================================================================

/// A predicate lock for phantom prevention.
///
/// Predicate locks track query predicates to detect when a write
/// might affect a concurrent transaction's query results.
#[derive(Debug, Clone)]
pub struct PredicateLock {
    /// The transaction holding the lock.
    pub txn_id: TransactionId,
    /// The component type being queried.
    pub component_type: String,
    /// Hash of the predicate (for efficient comparison).
    pub predicate_hash: u64,
    /// When the lock was acquired.
    pub acquired_at: Instant,
}

impl PredicateLock {
    /// Create a new predicate lock.
    pub fn new(txn_id: TransactionId, component_type: String, predicate_hash: u64) -> Self {
        Self {
            txn_id,
            component_type,
            predicate_hash,
            acquired_at: Instant::now(),
        }
    }

    /// Check if a write to the given component type might conflict with this predicate.
    ///
    /// This is a conservative check - it returns true if the component types match,
    /// which may produce false positives but never false negatives.
    pub fn conflicts_with_write(&self, component_type: &str) -> bool {
        self.component_type == component_type
    }
}

/// Hash a predicate for predicate locking.
///
/// Combines the component type and predicate string into a single hash.
pub fn hash_predicate(component_type: &str, predicate: &str) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    let mut hasher = DefaultHasher::new();
    component_type.hash(&mut hasher);
    predicate.hash(&mut hasher);
    hasher.finish()
}

// ============================================================================
// SSI Statistics
// ============================================================================

/// Statistics for SSI operations.
#[derive(Debug, Default)]
pub struct SsiStats {
    /// Number of conflicts detected.
    pub conflicts_detected: AtomicU64,
    /// Number of dangerous structures found.
    pub dangerous_structures: AtomicU64,
    /// Number of transactions aborted for serialization.
    pub aborts_for_serialization: AtomicU64,
    /// Number of predicate locks acquired.
    pub predicate_locks_acquired: AtomicU64,
    /// Number of successful commits.
    pub successful_commits: AtomicU64,
}

impl SsiStats {
    /// Create new statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get a snapshot of the statistics.
    pub fn snapshot(&self) -> SsiStatsSnapshot {
        SsiStatsSnapshot {
            conflicts_detected: self.conflicts_detected.load(Ordering::Relaxed),
            dangerous_structures: self.dangerous_structures.load(Ordering::Relaxed),
            aborts_for_serialization: self.aborts_for_serialization.load(Ordering::Relaxed),
            predicate_locks_acquired: self.predicate_locks_acquired.load(Ordering::Relaxed),
            successful_commits: self.successful_commits.load(Ordering::Relaxed),
        }
    }

    /// Record a conflict.
    pub fn record_conflict(&self) {
        self.conflicts_detected.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a dangerous structure.
    pub fn record_dangerous_structure(&self) {
        self.dangerous_structures.fetch_add(1, Ordering::Relaxed);
    }

    /// Record an abort for serialization.
    pub fn record_abort(&self) {
        self.aborts_for_serialization.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a predicate lock acquisition.
    pub fn record_predicate_lock(&self) {
        self.predicate_locks_acquired.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a successful commit.
    pub fn record_commit(&self) {
        self.successful_commits.fetch_add(1, Ordering::Relaxed);
    }

    /// Reset all statistics.
    pub fn reset(&self) {
        self.conflicts_detected.store(0, Ordering::Relaxed);
        self.dangerous_structures.store(0, Ordering::Relaxed);
        self.aborts_for_serialization.store(0, Ordering::Relaxed);
        self.predicate_locks_acquired.store(0, Ordering::Relaxed);
        self.successful_commits.store(0, Ordering::Relaxed);
    }
}

/// A point-in-time snapshot of SSI statistics.
#[derive(Debug, Clone, Default)]
pub struct SsiStatsSnapshot {
    /// Number of conflicts detected.
    pub conflicts_detected: u64,
    /// Number of dangerous structures found.
    pub dangerous_structures: u64,
    /// Number of transactions aborted for serialization.
    pub aborts_for_serialization: u64,
    /// Number of predicate locks acquired.
    pub predicate_locks_acquired: u64,
    /// Number of successful commits.
    pub successful_commits: u64,
}

impl SsiStatsSnapshot {
    /// Calculate the abort rate (0.0 to 1.0).
    pub fn abort_rate(&self) -> f64 {
        let total = self.successful_commits + self.aborts_for_serialization;
        if total == 0 {
            0.0
        } else {
            self.aborts_for_serialization as f64 / total as f64
        }
    }
}

// ============================================================================
// Abort Reasons
// ============================================================================

/// Reason for aborting a transaction due to SSI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SsiAbortReason {
    /// Transaction was not found in the SSI manager.
    TransactionNotFound,
    /// Transaction was already aborted.
    AlreadyAborted,
    /// Dangerous structure detected (potential serialization anomaly).
    DangerousStructure {
        /// The first transaction in the chain (already committed).
        t1: TransactionId,
        /// The pivot transaction (being checked).
        t2: TransactionId,
        /// The third transaction in the chain (still active).
        t3: TransactionId,
    },
    /// Generic serialization failure.
    SerializationFailure(String),
}

impl std::fmt::Display for SsiAbortReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TransactionNotFound => write!(f, "Transaction not found"),
            Self::AlreadyAborted => write!(f, "Transaction already aborted"),
            Self::DangerousStructure { t1, t2, t3 } => {
                write!(f, "Dangerous structure detected: {} -> {} -> {}", t1, t2, t3)
            }
            Self::SerializationFailure(msg) => write!(f, "Serialization failure: {}", msg),
        }
    }
}

impl std::error::Error for SsiAbortReason {}

// ============================================================================
// SSI Manager
// ============================================================================

/// Central manager for Serializable Snapshot Isolation.
///
/// The SSI manager tracks all serializable transactions, their conflicts,
/// and predicate locks. It provides methods to record reads/writes and
/// check if a transaction can safely commit.
pub struct SsiManager {
    /// Active SSI transactions.
    transactions: RwLock<HashMap<TransactionId, Arc<SsiTransaction>>>,
    /// Predicate locks held by transactions.
    predicate_locks: RwLock<Vec<PredicateLock>>,
    /// Commit sequence counter.
    commit_sequence: AtomicU64,
    /// Statistics.
    stats: SsiStats,
}

impl SsiManager {
    /// Create a new SSI manager.
    pub fn new() -> Self {
        Self {
            transactions: RwLock::new(HashMap::new()),
            predicate_locks: RwLock::new(Vec::new()),
            commit_sequence: AtomicU64::new(0),
            stats: SsiStats::default(),
        }
    }

    /// Register a transaction for SSI tracking.
    pub fn register_transaction(
        &self,
        txn_id: TransactionId,
        snapshot: Snapshot,
    ) -> Arc<SsiTransaction> {
        let ssi_txn = Arc::new(SsiTransaction::new(txn_id, snapshot));
        self.transactions
            .write()
            .insert(txn_id, Arc::clone(&ssi_txn));
        ssi_txn
    }

    /// Get a registered transaction.
    pub fn get_transaction(&self, txn_id: TransactionId) -> Option<Arc<SsiTransaction>> {
        self.transactions.read().get(&txn_id).cloned()
    }

    /// Remove a transaction from tracking.
    pub fn remove_transaction(&self, txn_id: TransactionId) {
        self.transactions.write().remove(&txn_id);

        // Remove predicate locks held by this transaction
        self.predicate_locks
            .write()
            .retain(|lock| lock.txn_id != txn_id);
    }

    /// Acquire a predicate lock.
    pub fn acquire_predicate_lock(
        &self,
        txn_id: TransactionId,
        component_type: String,
        predicate_hash: u64,
    ) {
        let lock = PredicateLock::new(txn_id, component_type, predicate_hash);
        self.predicate_locks.write().push(lock);
        self.stats.record_predicate_lock();
    }

    /// Check for predicate conflicts with a write.
    ///
    /// Returns transaction IDs that have predicate locks that might
    /// conflict with the given write.
    pub fn check_predicate_conflicts(
        &self,
        writer_txn: TransactionId,
        component_type: &str,
    ) -> Vec<TransactionId> {
        let locks = self.predicate_locks.read();
        locks
            .iter()
            .filter(|lock| lock.txn_id != writer_txn && lock.conflicts_with_write(component_type))
            .map(|lock| lock.txn_id)
            .collect()
    }

    /// Record a read operation for conflict tracking.
    ///
    /// If the reader transaction read a version written by another
    /// transaction that wasn't visible in the reader's snapshot,
    /// this creates an rw-antidependency.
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
            // Check if the write was not visible to the reader's snapshot
            // If the writer committed after the reader's snapshot was taken,
            // this is an rw-antidependency
            if !reader.snapshot.is_txn_visible(writer_txn) {
                let conflict = SsiConflict::read_write(reader_txn, writer_txn, resource);

                reader.add_out_conflict(conflict.clone());
                writer.add_in_conflict(conflict);

                self.stats.record_conflict();
            }
        }
    }

    /// Record a write operation for conflict tracking.
    ///
    /// Checks for predicate conflicts with readers and records
    /// appropriate conflicts.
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
                let conflict = SsiConflict::read_write(reader_txn, writer_txn, resource.clone());

                reader.add_out_conflict(conflict.clone());
                writer.add_in_conflict(conflict);

                self.stats.record_conflict();
            }
        }
    }

    /// Check if a transaction can safely commit.
    ///
    /// Returns `Ok(())` if the transaction can commit, or an `SsiAbortReason`
    /// if it must be aborted.
    pub fn check_safe_to_commit(&self, txn_id: TransactionId) -> Result<(), SsiAbortReason> {
        let transactions = self.transactions.read();

        let txn = transactions
            .get(&txn_id)
            .ok_or(SsiAbortReason::TransactionNotFound)?;

        if txn.is_aborted() {
            return Err(SsiAbortReason::AlreadyAborted);
        }

        // If not a pivot, safe to commit
        if !txn.is_dangerous_pivot() {
            return Ok(());
        }

        // Check for dangerous structure: T1 --rw--> T2 --rw--> T3
        // where T1 is committed and T3 is still active
        let in_conflicts = txn.in_conflicts.read();
        let out_conflicts = txn.out_conflicts.read();

        for in_conflict in in_conflicts.iter() {
            if let Some(in_txn) = transactions.get(&in_conflict.from_txn) {
                // T1 must be committed (and not aborted)
                if in_txn.is_committed() && !in_txn.is_aborted() {
                    for out_conflict in out_conflicts.iter() {
                        if let Some(out_txn) = transactions.get(&out_conflict.to_txn) {
                            // T3 must be active (not committed, not aborted)
                            if !out_txn.is_committed() && !out_txn.is_aborted() {
                                self.stats.record_dangerous_structure();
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

    /// Commit a transaction.
    ///
    /// First checks if the commit is safe, then assigns a commit sequence number.
    pub fn commit(&self, txn_id: TransactionId) -> Result<u64, SsiAbortReason> {
        self.check_safe_to_commit(txn_id)?;

        let commit_seq = self.commit_sequence.fetch_add(1, Ordering::SeqCst);

        if let Some(txn) = self.transactions.read().get(&txn_id) {
            txn.set_commit_seq(commit_seq);
        }

        self.stats.record_commit();
        Ok(commit_seq)
    }

    /// Abort a transaction.
    pub fn abort(&self, txn_id: TransactionId) {
        if let Some(txn) = self.transactions.read().get(&txn_id) {
            txn.mark_aborted();
        }
        self.stats.record_abort();
    }

    /// Get the statistics.
    pub fn stats(&self) -> &SsiStats {
        &self.stats
    }

    /// Get the number of active transactions.
    pub fn active_transaction_count(&self) -> usize {
        self.transactions.read().len()
    }

    /// Get the number of predicate locks.
    pub fn predicate_lock_count(&self) -> usize {
        self.predicate_locks.read().len()
    }

    /// Clean up finished transactions (committed or aborted).
    ///
    /// This removes transactions that are no longer needed for
    /// conflict detection.
    pub fn cleanup_finished(&self) {
        let mut txns = self.transactions.write();
        txns.retain(|_, txn| !txn.is_committed() && !txn.is_aborted());

        // Also clean up predicate locks for removed transactions
        let active_txns: HashSet<_> = txns.keys().copied().collect();
        self.predicate_locks
            .write()
            .retain(|lock| active_txns.contains(&lock.txn_id));
    }
}

impl Default for SsiManager {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for SsiManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SsiManager")
            .field("active_transactions", &self.active_transaction_count())
            .field("predicate_locks", &self.predicate_lock_count())
            .field("stats", &self.stats.snapshot())
            .finish()
    }
}

// ============================================================================
// SSI Read Tracker
// ============================================================================

/// Tracks reads by component type and entity for SSI conflict detection.
#[derive(Debug, Default)]
pub struct SsiReadTracker {
    /// Transactions that have read each component type.
    component_reads: RwLock<HashMap<String, HashSet<TransactionId>>>,
    /// Transactions that have read each entity.
    entity_reads: RwLock<HashMap<uuid::Uuid, HashSet<TransactionId>>>,
}

impl SsiReadTracker {
    /// Create a new read tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Track a component type read by a transaction.
    pub fn track_component_read(&self, txn_id: TransactionId, component_type: &str) {
        self.component_reads
            .write()
            .entry(component_type.to_string())
            .or_default()
            .insert(txn_id);
    }

    /// Track an entity read by a transaction.
    pub fn track_entity_read(&self, txn_id: TransactionId, entity_id: uuid::Uuid) {
        self.entity_reads
            .write()
            .entry(entity_id)
            .or_default()
            .insert(txn_id);
    }

    /// Get all transactions that have read a component type.
    pub fn get_readers_of_component(&self, component_type: &str) -> HashSet<TransactionId> {
        self.component_reads
            .read()
            .get(component_type)
            .cloned()
            .unwrap_or_default()
    }

    /// Get all transactions that have read an entity.
    pub fn get_readers_of_entity(&self, entity_id: uuid::Uuid) -> HashSet<TransactionId> {
        self.entity_reads
            .read()
            .get(&entity_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Remove all read tracking for a transaction.
    pub fn remove_transaction(&self, txn_id: TransactionId) {
        for readers in self.component_reads.write().values_mut() {
            readers.remove(&txn_id);
        }
        for readers in self.entity_reads.write().values_mut() {
            readers.remove(&txn_id);
        }
    }

    /// Clean up empty tracking entries.
    pub fn cleanup_empty(&self) {
        self.component_reads.write().retain(|_, v| !v.is_empty());
        self.entity_reads.write().retain(|_, v| !v.is_empty());
    }

    /// Get the number of component types being tracked.
    pub fn component_type_count(&self) -> usize {
        self.component_reads.read().len()
    }

    /// Get the number of entities being tracked.
    pub fn entity_count(&self) -> usize {
        self.entity_reads.read().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_conflict_edge_new() {
        let edge = ConflictEdge::new(
            TransactionId::new(1),
            TransactionId::new(2),
            ConflictType::ReadWrite,
        );
        assert_eq!(edge.from, TransactionId::new(1));
        assert_eq!(edge.to, TransactionId::new(2));
        assert_eq!(edge.conflict_type, ConflictType::ReadWrite);
    }

    #[test]
    fn test_conflict_edge_read_write() {
        let edge = ConflictEdge::read_write(TransactionId::new(1), TransactionId::new(2));
        assert_eq!(edge.conflict_type, ConflictType::ReadWrite);
    }

    #[test]
    fn test_conflict_edge_write_read() {
        let edge = ConflictEdge::write_read(TransactionId::new(1), TransactionId::new(2));
        assert_eq!(edge.conflict_type, ConflictType::WriteRead);
    }

    #[test]
    fn test_conflict_graph_new() {
        let graph = ConflictGraph::new();
        assert!(graph.out_edges(TransactionId::new(1)).is_empty());
        assert!(graph.in_edges(TransactionId::new(1)).is_empty());
    }

    #[test]
    fn test_conflict_graph_add_rw_conflict() {
        let mut graph = ConflictGraph::new();
        graph.add_rw_conflict(TransactionId::new(1), TransactionId::new(2));

        assert_eq!(graph.out_edges(TransactionId::new(1)).len(), 1);
        assert_eq!(graph.in_edges(TransactionId::new(2)).len(), 1);
    }

    #[test]
    fn test_conflict_graph_has_incoming_rw() {
        let mut graph = ConflictGraph::new();
        graph.add_rw_conflict(TransactionId::new(1), TransactionId::new(2));

        assert!(!graph.has_incoming_rw(TransactionId::new(1)));
        assert!(graph.has_incoming_rw(TransactionId::new(2)));
    }

    #[test]
    fn test_conflict_graph_has_outgoing_rw() {
        let mut graph = ConflictGraph::new();
        graph.add_rw_conflict(TransactionId::new(1), TransactionId::new(2));

        assert!(graph.has_outgoing_rw(TransactionId::new(1)));
        assert!(!graph.has_outgoing_rw(TransactionId::new(2)));
    }

    #[test]
    fn test_conflict_graph_remove_transaction() {
        let mut graph = ConflictGraph::new();
        graph.add_rw_conflict(TransactionId::new(1), TransactionId::new(2));
        graph.add_wr_conflict(TransactionId::new(2), TransactionId::new(3));

        graph.remove_transaction(TransactionId::new(2));

        assert!(graph.out_edges(TransactionId::new(1)).is_empty());
        assert!(graph.in_edges(TransactionId::new(3)).is_empty());
    }

    #[test]
    fn test_ssi_flags_new() {
        let flags = SsiFlags::new();
        assert!(!flags.in_conflict);
        assert!(!flags.out_conflict);
        assert!(!flags.is_dangerous());
    }

    #[test]
    fn test_ssi_flags_is_dangerous() {
        let mut flags = SsiFlags::new();
        flags.in_conflict = true;
        assert!(!flags.is_dangerous());

        flags.out_conflict = true;
        assert!(flags.is_dangerous());
    }

    #[test]
    fn test_ssi_tracker_new() {
        let tracker = SsiTracker::new();
        assert!(tracker.read_set().is_empty());
        assert!(tracker.write_set().is_empty());
    }

    #[test]
    fn test_ssi_tracker_record_read() {
        let mut tracker = SsiTracker::new();
        tracker.record_read("resource1");

        assert!(tracker.read_set().contains("resource1"));
        assert!(!tracker.write_set().contains("resource1"));
    }

    #[test]
    fn test_ssi_tracker_record_write() {
        let mut tracker = SsiTracker::new();
        tracker.record_write("resource1");

        assert!(!tracker.read_set().contains("resource1"));
        assert!(tracker.write_set().contains("resource1"));
    }

    #[test]
    fn test_ssi_tracker_should_abort() {
        let mut tracker = SsiTracker::new();
        assert!(!tracker.should_abort());

        tracker.flags_mut().in_conflict = true;
        tracker.flags_mut().out_conflict = true;
        assert!(tracker.should_abort());
    }

    // ========================================================================
    // New SSI Implementation Tests
    // ========================================================================

    fn make_txn(seq: u64) -> TransactionId {
        TransactionId::from_parts(1, seq)
    }

    #[test]
    fn test_conflict_edge_write_write() {
        let edge = ConflictEdge::write_write(TransactionId::new(1), TransactionId::new(2));
        assert_eq!(edge.conflict_type, ConflictType::WriteWrite);
    }

    #[test]
    fn test_ssi_conflict_new() {
        let conflict = SsiConflict::new(
            make_txn(1),
            make_txn(2),
            ConflictType::ReadWrite,
            "resource".to_string(),
        );
        assert_eq!(conflict.from_txn, make_txn(1));
        assert_eq!(conflict.to_txn, make_txn(2));
        assert_eq!(conflict.conflict_type, ConflictType::ReadWrite);
        assert_eq!(conflict.resource, "resource");
    }

    #[test]
    fn test_ssi_conflict_read_write() {
        let conflict = SsiConflict::read_write(make_txn(1), make_txn(2), "res".to_string());
        assert_eq!(conflict.conflict_type, ConflictType::ReadWrite);
    }

    #[test]
    fn test_ssi_conflict_write_read() {
        let conflict = SsiConflict::write_read(make_txn(1), make_txn(2), "res".to_string());
        assert_eq!(conflict.conflict_type, ConflictType::WriteRead);
    }

    #[test]
    fn test_ssi_transaction_new() {
        let snapshot = Snapshot::empty();
        let txn = SsiTransaction::new(make_txn(1), snapshot);

        assert_eq!(txn.txn_id, make_txn(1));
        assert!(!txn.has_in_conflicts());
        assert!(!txn.has_out_conflicts());
        assert!(!txn.is_dangerous_pivot());
        assert!(!txn.is_committed());
        assert!(!txn.is_aborted());
    }

    #[test]
    fn test_ssi_transaction_conflicts() {
        let snapshot = Snapshot::empty();
        let txn = SsiTransaction::new(make_txn(1), snapshot);

        let conflict = SsiConflict::read_write(make_txn(1), make_txn(2), "res".to_string());
        txn.add_out_conflict(conflict.clone());
        txn.add_in_conflict(conflict);

        assert!(txn.has_in_conflicts());
        assert!(txn.has_out_conflicts());
        assert!(txn.is_dangerous_pivot());
        assert_eq!(txn.in_conflict_count(), 1);
        assert_eq!(txn.out_conflict_count(), 1);
    }

    #[test]
    fn test_ssi_transaction_commit_seq() {
        let snapshot = Snapshot::empty();
        let txn = SsiTransaction::new(make_txn(1), snapshot);

        assert!(txn.get_commit_seq().is_none());
        assert!(!txn.is_committed());

        txn.set_commit_seq(42);
        assert_eq!(txn.get_commit_seq(), Some(42));
        assert!(txn.is_committed());
    }

    #[test]
    fn test_ssi_transaction_aborted() {
        let snapshot = Snapshot::empty();
        let txn = SsiTransaction::new(make_txn(1), snapshot);

        assert!(!txn.is_aborted());
        txn.mark_aborted();
        assert!(txn.is_aborted());
    }

    #[test]
    fn test_predicate_lock_new() {
        let lock = PredicateLock::new(make_txn(1), "Position".to_string(), 12345);
        assert_eq!(lock.txn_id, make_txn(1));
        assert_eq!(lock.component_type, "Position");
        assert_eq!(lock.predicate_hash, 12345);
    }

    #[test]
    fn test_predicate_lock_conflicts_with_write() {
        let lock = PredicateLock::new(make_txn(1), "Position".to_string(), 12345);

        assert!(lock.conflicts_with_write("Position"));
        assert!(!lock.conflicts_with_write("Velocity"));
    }

    #[test]
    fn test_hash_predicate() {
        let hash1 = hash_predicate("Position", "x > 10");
        let hash2 = hash_predicate("Position", "x > 10");
        let hash3 = hash_predicate("Position", "x > 20");
        let hash4 = hash_predicate("Velocity", "x > 10");

        assert_eq!(hash1, hash2);
        assert_ne!(hash1, hash3);
        assert_ne!(hash1, hash4);
    }

    #[test]
    fn test_ssi_stats_new() {
        let stats = SsiStats::new();
        let snapshot = stats.snapshot();
        assert_eq!(snapshot.conflicts_detected, 0);
        assert_eq!(snapshot.dangerous_structures, 0);
        assert_eq!(snapshot.aborts_for_serialization, 0);
        assert_eq!(snapshot.predicate_locks_acquired, 0);
        assert_eq!(snapshot.successful_commits, 0);
    }

    #[test]
    fn test_ssi_stats_recording() {
        let stats = SsiStats::new();
        stats.record_conflict();
        stats.record_conflict();
        stats.record_dangerous_structure();
        stats.record_abort();
        stats.record_predicate_lock();
        stats.record_commit();
        stats.record_commit();

        let snapshot = stats.snapshot();
        assert_eq!(snapshot.conflicts_detected, 2);
        assert_eq!(snapshot.dangerous_structures, 1);
        assert_eq!(snapshot.aborts_for_serialization, 1);
        assert_eq!(snapshot.predicate_locks_acquired, 1);
        assert_eq!(snapshot.successful_commits, 2);
    }

    #[test]
    fn test_ssi_stats_abort_rate() {
        let snapshot = SsiStatsSnapshot {
            conflicts_detected: 0,
            dangerous_structures: 0,
            aborts_for_serialization: 2,
            predicate_locks_acquired: 0,
            successful_commits: 8,
        };

        assert!((snapshot.abort_rate() - 0.2).abs() < 0.001);
    }

    #[test]
    fn test_ssi_stats_abort_rate_zero() {
        let snapshot = SsiStatsSnapshot::default();
        assert_eq!(snapshot.abort_rate(), 0.0);
    }

    #[test]
    fn test_ssi_stats_reset() {
        let stats = SsiStats::new();
        stats.record_conflict();
        stats.record_commit();
        stats.reset();

        let snapshot = stats.snapshot();
        assert_eq!(snapshot.conflicts_detected, 0);
        assert_eq!(snapshot.successful_commits, 0);
    }

    #[test]
    fn test_ssi_abort_reason_display() {
        assert_eq!(
            format!("{}", SsiAbortReason::TransactionNotFound),
            "Transaction not found"
        );
        assert_eq!(
            format!("{}", SsiAbortReason::AlreadyAborted),
            "Transaction already aborted"
        );
        let reason = SsiAbortReason::DangerousStructure {
            t1: make_txn(1),
            t2: make_txn(2),
            t3: make_txn(3),
        };
        assert!(format!("{}", reason).contains("Dangerous structure"));
        assert_eq!(
            format!("{}", SsiAbortReason::SerializationFailure("test".to_string())),
            "Serialization failure: test"
        );
    }

    #[test]
    fn test_ssi_manager_new() {
        let manager = SsiManager::new();
        assert_eq!(manager.active_transaction_count(), 0);
        assert_eq!(manager.predicate_lock_count(), 0);
    }

    #[test]
    fn test_ssi_manager_register_transaction() {
        let manager = SsiManager::new();
        let snapshot = Snapshot::empty();

        let txn = manager.register_transaction(make_txn(1), snapshot);

        assert_eq!(txn.txn_id, make_txn(1));
        assert_eq!(manager.active_transaction_count(), 1);

        let retrieved = manager.get_transaction(make_txn(1));
        assert!(retrieved.is_some());
    }

    #[test]
    fn test_ssi_manager_remove_transaction() {
        let manager = SsiManager::new();
        let snapshot = Snapshot::empty();

        manager.register_transaction(make_txn(1), snapshot);
        assert_eq!(manager.active_transaction_count(), 1);

        manager.remove_transaction(make_txn(1));
        assert_eq!(manager.active_transaction_count(), 0);
        assert!(manager.get_transaction(make_txn(1)).is_none());
    }

    #[test]
    fn test_ssi_manager_predicate_locks() {
        let manager = SsiManager::new();
        let snapshot = Snapshot::empty();

        manager.register_transaction(make_txn(1), snapshot.clone());
        manager.register_transaction(make_txn(2), snapshot);

        manager.acquire_predicate_lock(make_txn(1), "Position".to_string(), 12345);

        assert_eq!(manager.predicate_lock_count(), 1);

        let conflicts = manager.check_predicate_conflicts(make_txn(2), "Position");
        assert!(conflicts.contains(&make_txn(1)));

        let no_conflicts = manager.check_predicate_conflicts(make_txn(2), "Velocity");
        assert!(no_conflicts.is_empty());
    }

    #[test]
    fn test_ssi_manager_no_conflict_commits() {
        let manager = SsiManager::new();
        let snapshot = Snapshot::empty();

        manager.register_transaction(make_txn(1), snapshot.clone());
        manager.register_transaction(make_txn(2), snapshot);

        assert!(manager.check_safe_to_commit(make_txn(1)).is_ok());
        assert!(manager.commit(make_txn(1)).is_ok());

        assert!(manager.check_safe_to_commit(make_txn(2)).is_ok());
        assert!(manager.commit(make_txn(2)).is_ok());
    }

    #[test]
    fn test_ssi_manager_commit_not_found() {
        let manager = SsiManager::new();

        let result = manager.check_safe_to_commit(make_txn(999));
        assert!(matches!(result, Err(SsiAbortReason::TransactionNotFound)));
    }

    #[test]
    fn test_ssi_manager_commit_already_aborted() {
        let manager = SsiManager::new();
        let snapshot = Snapshot::empty();

        manager.register_transaction(make_txn(1), snapshot);
        manager.abort(make_txn(1));

        let result = manager.check_safe_to_commit(make_txn(1));
        assert!(matches!(result, Err(SsiAbortReason::AlreadyAborted)));
    }

    #[test]
    fn test_ssi_manager_dangerous_structure_detection() {
        let manager = SsiManager::new();

        // Create snapshot where T1, T2, T3 don't see each other
        let snapshot = Snapshot::new(make_txn(0), make_txn(0), make_txn(10), vec![]);

        let _t1 = manager.register_transaction(make_txn(1), snapshot.clone());
        let t2 = manager.register_transaction(make_txn(2), snapshot.clone());
        let t3 = manager.register_transaction(make_txn(3), snapshot);

        // Create conflicts: T1 --rw--> T2 --rw--> T3
        let c1 = SsiConflict::read_write(make_txn(1), make_txn(2), "res".to_string());
        let c2 = SsiConflict::read_write(make_txn(2), make_txn(3), "res".to_string());

        // T1 has out to T2, T2 has in from T1
        manager.get_transaction(make_txn(1)).unwrap().add_out_conflict(c1.clone());
        t2.add_in_conflict(c1);

        // T2 has out to T3, T3 has in from T2
        t2.add_out_conflict(c2.clone());
        t3.add_in_conflict(c2);

        // T1 commits first
        assert!(manager.commit(make_txn(1)).is_ok());

        // T2 tries to commit - should detect dangerous structure
        let result = manager.check_safe_to_commit(make_txn(2));
        assert!(matches!(
            result,
            Err(SsiAbortReason::DangerousStructure { .. })
        ));
    }

    #[test]
    fn test_ssi_manager_cleanup_finished() {
        let manager = SsiManager::new();
        let snapshot = Snapshot::empty();

        manager.register_transaction(make_txn(1), snapshot.clone());
        manager.register_transaction(make_txn(2), snapshot.clone());
        manager.register_transaction(make_txn(3), snapshot);

        manager.acquire_predicate_lock(make_txn(1), "Pos".to_string(), 1);
        manager.acquire_predicate_lock(make_txn(2), "Pos".to_string(), 2);

        assert!(manager.commit(make_txn(1)).is_ok());
        manager.abort(make_txn(2));

        assert_eq!(manager.active_transaction_count(), 3);
        assert_eq!(manager.predicate_lock_count(), 2);

        manager.cleanup_finished();

        // Only T3 should remain
        assert_eq!(manager.active_transaction_count(), 1);
        assert!(manager.get_transaction(make_txn(3)).is_some());
        // Predicate locks for T1 and T2 should be removed
        assert_eq!(manager.predicate_lock_count(), 0);
    }

    #[test]
    fn test_ssi_manager_debug() {
        let manager = SsiManager::new();
        let debug_str = format!("{:?}", manager);
        assert!(debug_str.contains("SsiManager"));
    }

    #[test]
    fn test_ssi_read_tracker_new() {
        let tracker = SsiReadTracker::new();
        assert_eq!(tracker.component_type_count(), 0);
        assert_eq!(tracker.entity_count(), 0);
    }

    #[test]
    fn test_ssi_read_tracker_component_reads() {
        let tracker = SsiReadTracker::new();

        tracker.track_component_read(make_txn(1), "Position");
        tracker.track_component_read(make_txn(2), "Position");
        tracker.track_component_read(make_txn(1), "Velocity");

        let pos_readers = tracker.get_readers_of_component("Position");
        assert!(pos_readers.contains(&make_txn(1)));
        assert!(pos_readers.contains(&make_txn(2)));

        let vel_readers = tracker.get_readers_of_component("Velocity");
        assert!(vel_readers.contains(&make_txn(1)));
        assert!(!vel_readers.contains(&make_txn(2)));

        assert_eq!(tracker.component_type_count(), 2);
    }

    #[test]
    fn test_ssi_read_tracker_entity_reads() {
        let tracker = SsiReadTracker::new();
        let entity1 = uuid::Uuid::new_v4();
        let entity2 = uuid::Uuid::new_v4();

        tracker.track_entity_read(make_txn(1), entity1);
        tracker.track_entity_read(make_txn(2), entity1);
        tracker.track_entity_read(make_txn(1), entity2);

        let readers1 = tracker.get_readers_of_entity(entity1);
        assert!(readers1.contains(&make_txn(1)));
        assert!(readers1.contains(&make_txn(2)));

        let readers2 = tracker.get_readers_of_entity(entity2);
        assert!(readers2.contains(&make_txn(1)));
        assert!(!readers2.contains(&make_txn(2)));

        assert_eq!(tracker.entity_count(), 2);
    }

    #[test]
    fn test_ssi_read_tracker_remove_transaction() {
        let tracker = SsiReadTracker::new();

        tracker.track_component_read(make_txn(1), "Position");
        tracker.track_component_read(make_txn(2), "Position");

        tracker.remove_transaction(make_txn(1));

        let readers = tracker.get_readers_of_component("Position");
        assert!(!readers.contains(&make_txn(1)));
        assert!(readers.contains(&make_txn(2)));
    }

    #[test]
    fn test_ssi_read_tracker_cleanup_empty() {
        let tracker = SsiReadTracker::new();

        tracker.track_component_read(make_txn(1), "Position");
        tracker.track_component_read(make_txn(1), "Velocity");
        tracker.remove_transaction(make_txn(1));

        assert_eq!(tracker.component_type_count(), 2); // Still has empty entries

        tracker.cleanup_empty();

        assert_eq!(tracker.component_type_count(), 0);
    }

    #[test]
    fn test_ssi_read_tracker_nonexistent_reads() {
        let tracker = SsiReadTracker::new();

        let readers = tracker.get_readers_of_component("Unknown");
        assert!(readers.is_empty());

        let entity_readers = tracker.get_readers_of_entity(uuid::Uuid::new_v4());
        assert!(entity_readers.is_empty());
    }
}
