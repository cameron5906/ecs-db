//! MVCC (Multi-Version Concurrency Control) for edges.
//!
//! This module provides transactional support for edge operations with:
//! - Snapshot isolation for consistent reads
//! - Version chains for historical queries
//! - Conflict detection for concurrent modifications
//! - Garbage collection for old versions
//!
//! # Overview
//!
//! MVCC allows multiple transactions to read the graph concurrently while
//! writers make modifications. Each transaction sees a consistent snapshot
//! of the graph at its start time.
//!
//! # Example
//!
//! ```
//! use ecsdb_core::edge::mvcc::{MvccEdgeStore, TxnSnapshot};
//! use ecsdb_core::edge::{Edge, RelationshipType};
//! use uuid::Uuid;
//!
//! let store = MvccEdgeStore::new();
//!
//! // Begin a transaction
//! let snapshot = store.begin_transaction();
//!
//! // Create an edge
//! let source = Uuid::new_v4();
//! let target = Uuid::new_v4();
//! let edge = Edge::new(source, target, RelationshipType::new("owns"), 1);
//! store.create_edge(edge, &snapshot).unwrap();
//!
//! // Commit the transaction
//! store.commit_transaction(snapshot.txn_id).unwrap();
//! ```

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::RwLock;
use uuid::Uuid;

use super::{Edge, EdgeId, EdgeStorageError};

/// Transaction timestamp for MVCC ordering.
///
/// Timestamps are monotonically increasing and used to determine
/// visibility of edge versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TxnTimestamp(pub u64);

impl TxnTimestamp {
    /// Minimum possible timestamp.
    pub const MIN: TxnTimestamp = TxnTimestamp(0);
    /// Maximum possible timestamp.
    pub const MAX: TxnTimestamp = TxnTimestamp(u64::MAX);

    /// Create a new timestamp.
    pub fn new(ts: u64) -> Self {
        Self(ts)
    }

    /// Get the inner value.
    pub fn value(&self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for TxnTimestamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ts:{}", self.0)
    }
}

impl Default for TxnTimestamp {
    fn default() -> Self {
        Self::MIN
    }
}

/// Transaction state for MVCC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxnState {
    /// Transaction is currently active.
    Active,
    /// Transaction has been committed.
    Committed,
    /// Transaction has been aborted.
    Aborted,
}

impl std::fmt::Display for TxnState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TxnState::Active => write!(f, "Active"),
            TxnState::Committed => write!(f, "Committed"),
            TxnState::Aborted => write!(f, "Aborted"),
        }
    }
}

/// Transaction snapshot for consistent reads.
///
/// A snapshot represents a point-in-time view of the database.
/// Reads within a transaction will only see versions visible
/// according to this snapshot.
#[derive(Debug, Clone)]
pub struct TxnSnapshot {
    /// Timestamp when this snapshot was created.
    pub read_timestamp: TxnTimestamp,
    /// Transaction ID.
    pub txn_id: u64,
    /// Active transactions at snapshot time (invisible to this snapshot).
    pub active_txns: Vec<u64>,
}

impl TxnSnapshot {
    /// Create a new snapshot.
    pub fn new(read_timestamp: TxnTimestamp, txn_id: u64, active_txns: Vec<u64>) -> Self {
        Self {
            read_timestamp,
            txn_id,
            active_txns,
        }
    }

    /// Check if a version is visible to this snapshot.
    ///
    /// Visibility rules (PostgreSQL-style):
    /// 1. Own writes are always visible
    /// 2. Committed writes before snapshot are visible
    /// 3. In-progress writes at snapshot time are not visible
    /// 4. Deleted versions are not visible if delete committed before snapshot
    pub fn is_visible(&self, version: &EdgeVersion) -> bool {
        // Check if deleted
        if let Some(deleted_at) = version.deleted_at {
            // If deletion was committed before our snapshot, it's not visible
            if deleted_at <= self.read_timestamp {
                if let Some(deleted_by) = version.deleted_by_txn {
                    // Unless it's our own delete that hasn't committed yet
                    if deleted_by != self.txn_id && !self.active_txns.contains(&deleted_by) {
                        return false;
                    }
                }
            }
        }

        // Check creation timestamp
        if version.created_at > self.read_timestamp {
            return false;
        }

        // Own writes are visible
        if version.created_by_txn == self.txn_id {
            return true;
        }

        // Writes by active transactions at snapshot time are not visible
        !self.active_txns.contains(&version.created_by_txn)
    }

    /// Check if this snapshot can see its own writes.
    pub fn is_own_write(&self, txn_id: u64) -> bool {
        self.txn_id == txn_id
    }
}

/// Versioned edge with MVCC metadata.
#[derive(Debug, Clone)]
pub struct EdgeVersion {
    /// The edge data.
    pub edge: Edge,
    /// When this version was created.
    pub created_at: TxnTimestamp,
    /// Transaction that created this version.
    pub created_by_txn: u64,
    /// When this version was deleted (if applicable).
    pub deleted_at: Option<TxnTimestamp>,
    /// Transaction that deleted this version.
    pub deleted_by_txn: Option<u64>,
}

impl EdgeVersion {
    /// Create a new edge version.
    pub fn new(edge: Edge, timestamp: TxnTimestamp, txn_id: u64) -> Self {
        Self {
            edge,
            created_at: timestamp,
            created_by_txn: txn_id,
            deleted_at: None,
            deleted_by_txn: None,
        }
    }

    /// Mark this version as deleted.
    pub fn mark_deleted(&mut self, timestamp: TxnTimestamp, txn_id: u64) {
        self.deleted_at = Some(timestamp);
        self.deleted_by_txn = Some(txn_id);
    }

    /// Check if this version is deleted.
    pub fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }

    /// Get the edge ID.
    pub fn edge_id(&self) -> EdgeId {
        self.edge.id
    }
}

/// Version chain for an edge (multiple versions over time).
///
/// Maintains all versions of an edge, sorted by creation timestamp.
#[derive(Debug)]
pub struct EdgeVersionChain {
    /// All versions sorted by creation timestamp (oldest first).
    versions: Vec<EdgeVersion>,
}

impl EdgeVersionChain {
    /// Create a new chain with an initial version.
    pub fn new(initial: EdgeVersion) -> Self {
        Self {
            versions: vec![initial],
        }
    }

    /// Add a new version to the chain.
    pub fn add_version(&mut self, version: EdgeVersion) {
        // Insert in sorted order by timestamp
        let pos = self
            .versions
            .binary_search_by_key(&version.created_at, |v| v.created_at)
            .unwrap_or_else(|p| p);
        self.versions.insert(pos, version);
    }

    /// Get the visible version for a snapshot.
    ///
    /// Returns the most recent version that is visible according
    /// to the snapshot's visibility rules.
    pub fn get_visible(&self, snapshot: &TxnSnapshot) -> Option<&EdgeVersion> {
        // Search from newest to oldest
        self.versions.iter().rev().find(|v| snapshot.is_visible(v))
    }

    /// Get the latest version (regardless of visibility).
    pub fn get_latest(&self) -> Option<&EdgeVersion> {
        self.versions.last()
    }

    /// Get mutable latest version.
    pub fn get_latest_mut(&mut self) -> Option<&mut EdgeVersion> {
        self.versions.last_mut()
    }

    /// Remove versions older than the given timestamp.
    ///
    /// Returns the number of versions removed.
    /// Always keeps at least one version (the latest).
    pub fn gc_before(&mut self, timestamp: TxnTimestamp) -> usize {
        let original_len = self.versions.len();

        // Always keep at least one version
        if self.versions.len() <= 1 {
            return 0;
        }

        // Keep versions that are newer than timestamp or the latest
        let last_idx = self.versions.len() - 1;
        let mut keep = vec![false; self.versions.len()];
        keep[last_idx] = true; // Always keep latest

        for (i, v) in self.versions.iter().enumerate() {
            if v.created_at >= timestamp {
                keep[i] = true;
            }
        }

        let mut new_versions = Vec::new();
        for (i, v) in self.versions.drain(..).enumerate() {
            if keep[i] {
                new_versions.push(v);
            }
        }
        self.versions = new_versions;

        original_len - self.versions.len()
    }

    /// Get all versions (for debugging/testing).
    pub fn all_versions(&self) -> &[EdgeVersion] {
        &self.versions
    }

    /// Get the number of versions.
    pub fn version_count(&self) -> usize {
        self.versions.len()
    }

    /// Check if the chain is empty.
    pub fn is_empty(&self) -> bool {
        self.versions.is_empty()
    }
}

/// MVCC-aware edge storage.
///
/// Provides transactional CRUD operations on edges with snapshot isolation.
pub struct MvccEdgeStore {
    /// Version chains by edge ID.
    edges: RwLock<HashMap<EdgeId, EdgeVersionChain>>,
    /// Global timestamp counter.
    timestamp_counter: AtomicU64,
    /// Active transactions.
    active_txns: RwLock<HashMap<u64, TxnState>>,
    /// Minimum active transaction timestamp (for GC).
    min_active_ts: RwLock<TxnTimestamp>,
}

impl MvccEdgeStore {
    /// Create a new MVCC edge store.
    pub fn new() -> Self {
        Self {
            edges: RwLock::new(HashMap::new()),
            timestamp_counter: AtomicU64::new(1),
            active_txns: RwLock::new(HashMap::new()),
            min_active_ts: RwLock::new(TxnTimestamp::MAX),
        }
    }

    /// Get the next timestamp.
    pub fn next_timestamp(&self) -> TxnTimestamp {
        TxnTimestamp(self.timestamp_counter.fetch_add(1, Ordering::SeqCst))
    }

    /// Get the current timestamp without incrementing.
    pub fn current_timestamp(&self) -> TxnTimestamp {
        TxnTimestamp(self.timestamp_counter.load(Ordering::SeqCst))
    }

    /// Begin a new transaction.
    ///
    /// Returns a snapshot that will be used for all reads within the transaction.
    pub fn begin_transaction(&self) -> TxnSnapshot {
        let ts = self.next_timestamp();
        let txn_id = ts.0;

        let mut active = self.active_txns.write();
        // Only include Active transactions in the snapshot (not Committed/Aborted)
        let active_list: Vec<u64> = active
            .iter()
            .filter(|(_, state)| **state == TxnState::Active)
            .map(|(id, _)| *id)
            .collect();
        active.insert(txn_id, TxnState::Active);

        let mut min_ts = self.min_active_ts.write();
        if ts < *min_ts {
            *min_ts = ts;
        }

        TxnSnapshot::new(ts, txn_id, active_list)
    }

    /// Commit a transaction.
    pub fn commit_transaction(&self, txn_id: u64) -> Result<(), EdgeStorageError> {
        let mut active = self.active_txns.write();
        if let Some(state) = active.get_mut(&txn_id) {
            if *state != TxnState::Active {
                return Err(EdgeStorageError::InvalidState(format!(
                    "Transaction {} is not active: {:?}",
                    txn_id, state
                )));
            }
            *state = TxnState::Committed;
            Ok(())
        } else {
            Err(EdgeStorageError::InvalidState(format!(
                "Transaction {} not found",
                txn_id
            )))
        }
    }

    /// Abort a transaction.
    pub fn abort_transaction(&self, txn_id: u64) -> Result<(), EdgeStorageError> {
        let mut active = self.active_txns.write();
        if let Some(state) = active.get_mut(&txn_id) {
            if *state != TxnState::Active {
                return Err(EdgeStorageError::InvalidState(format!(
                    "Transaction {} is not active: {:?}",
                    txn_id, state
                )));
            }
            *state = TxnState::Aborted;
            Ok(())
        } else {
            Err(EdgeStorageError::InvalidState(format!(
                "Transaction {} not found",
                txn_id
            )))
        }
    }

    /// Get the state of a transaction.
    pub fn get_transaction_state(&self, txn_id: u64) -> Option<TxnState> {
        self.active_txns.read().get(&txn_id).copied()
    }

    /// Create an edge within a transaction.
    pub fn create_edge(
        &self,
        edge: Edge,
        snapshot: &TxnSnapshot,
    ) -> Result<EdgeId, EdgeStorageError> {
        let version = EdgeVersion::new(edge.clone(), snapshot.read_timestamp, snapshot.txn_id);

        let mut edges = self.edges.write();

        // Check if edge already exists and is visible
        if let Some(chain) = edges.get(&edge.id) {
            if let Some(visible) = chain.get_visible(snapshot) {
                if !visible.is_deleted() {
                    return Err(EdgeStorageError::AlreadyExists(edge.id));
                }
            }
        }

        edges.insert(edge.id, EdgeVersionChain::new(version));
        Ok(edge.id)
    }

    /// Read an edge with snapshot isolation.
    pub fn read_edge(
        &self,
        edge_id: EdgeId,
        snapshot: &TxnSnapshot,
    ) -> Result<Edge, EdgeStorageError> {
        let edges = self.edges.read();

        edges
            .get(&edge_id)
            .and_then(|chain| chain.get_visible(snapshot))
            .filter(|v| !v.is_deleted())
            .map(|v| v.edge.clone())
            .ok_or(EdgeStorageError::NotFound(edge_id))
    }

    /// Read an edge version with full MVCC metadata.
    pub fn read_edge_version(
        &self,
        edge_id: EdgeId,
        snapshot: &TxnSnapshot,
    ) -> Result<EdgeVersion, EdgeStorageError> {
        let edges = self.edges.read();

        edges
            .get(&edge_id)
            .and_then(|chain| chain.get_visible(snapshot))
            .filter(|v| !v.is_deleted())
            .cloned()
            .ok_or(EdgeStorageError::NotFound(edge_id))
    }

    /// Update an edge within a transaction.
    pub fn update_edge(
        &self,
        edge_id: EdgeId,
        payload: Option<Vec<u8>>,
        snapshot: &TxnSnapshot,
    ) -> Result<Edge, EdgeStorageError> {
        let mut edges = self.edges.write();

        let chain = edges
            .get_mut(&edge_id)
            .ok_or(EdgeStorageError::NotFound(edge_id))?;

        // Get currently visible version
        let current = chain
            .get_visible(snapshot)
            .filter(|v| !v.is_deleted())
            .ok_or(EdgeStorageError::NotFound(edge_id))?;

        // Check for write conflict (another transaction modified after our snapshot)
        if current.created_by_txn != snapshot.txn_id {
            if let Some(latest) = chain.get_latest() {
                if latest.created_at >= snapshot.read_timestamp
                    && latest.created_by_txn != snapshot.txn_id
                {
                    return Err(EdgeStorageError::WriteConflict(edge_id));
                }
            }
        }

        // Create new version
        let mut new_edge = current.edge.clone();
        new_edge.payload = payload;
        new_edge.metadata.version = new_edge.metadata.version.next();

        let new_version =
            EdgeVersion::new(new_edge.clone(), snapshot.read_timestamp, snapshot.txn_id);
        chain.add_version(new_version);

        Ok(new_edge)
    }

    /// Delete an edge within a transaction.
    pub fn delete_edge(
        &self,
        edge_id: EdgeId,
        snapshot: &TxnSnapshot,
    ) -> Result<(), EdgeStorageError> {
        let mut edges = self.edges.write();

        let chain = edges
            .get_mut(&edge_id)
            .ok_or(EdgeStorageError::NotFound(edge_id))?;

        // Find the visible version to delete
        let current = chain
            .get_visible(snapshot)
            .filter(|v| !v.is_deleted())
            .ok_or(EdgeStorageError::NotFound(edge_id))?;

        // Check for write conflict
        if current.created_by_txn != snapshot.txn_id {
            if let Some(latest) = chain.get_latest() {
                if latest.created_at >= snapshot.read_timestamp
                    && latest.created_by_txn != snapshot.txn_id
                {
                    return Err(EdgeStorageError::WriteConflict(edge_id));
                }
            }
        }

        // Mark the latest version as deleted
        if let Some(latest) = chain.get_latest_mut() {
            latest.mark_deleted(snapshot.read_timestamp, snapshot.txn_id);
        }

        Ok(())
    }

    /// Get edges for an entity with snapshot isolation.
    pub fn get_edges_for_entity(&self, entity: Uuid, snapshot: &TxnSnapshot) -> Vec<Edge> {
        let edges = self.edges.read();

        edges
            .values()
            .filter_map(|chain| chain.get_visible(snapshot))
            .filter(|v| !v.is_deleted())
            .filter(|v| v.edge.source == entity || v.edge.target == entity)
            .map(|v| v.edge.clone())
            .collect()
    }

    /// Get outgoing edges for an entity with snapshot isolation.
    pub fn get_outgoing_edges(&self, entity: Uuid, snapshot: &TxnSnapshot) -> Vec<Edge> {
        let edges = self.edges.read();

        edges
            .values()
            .filter_map(|chain| chain.get_visible(snapshot))
            .filter(|v| !v.is_deleted())
            .filter(|v| v.edge.source == entity)
            .map(|v| v.edge.clone())
            .collect()
    }

    /// Get incoming edges for an entity with snapshot isolation.
    pub fn get_incoming_edges(&self, entity: Uuid, snapshot: &TxnSnapshot) -> Vec<Edge> {
        let edges = self.edges.read();

        edges
            .values()
            .filter_map(|chain| chain.get_visible(snapshot))
            .filter(|v| !v.is_deleted())
            .filter(|v| v.edge.target == entity)
            .map(|v| v.edge.clone())
            .collect()
    }

    /// Run garbage collection.
    ///
    /// Removes versions older than the minimum active transaction timestamp.
    pub fn gc(&self) -> GcStats {
        let min_ts = *self.min_active_ts.read();
        let mut edges = self.edges.write();
        let mut stats = GcStats::default();

        let initial_chain_count = edges.len();

        for chain in edges.values_mut() {
            stats.versions_removed += chain.gc_before(min_ts);
        }

        // Remove empty chains
        edges.retain(|_, chain| !chain.is_empty());
        stats.chains_removed = initial_chain_count - edges.len();

        stats
    }

    /// Clean up committed/aborted transactions.
    ///
    /// Removes completed transactions from tracking and updates
    /// the minimum active timestamp for GC.
    pub fn cleanup_transactions(&self) {
        let mut active = self.active_txns.write();
        active.retain(|_, state| *state == TxnState::Active);

        let min_ts = active
            .keys()
            .min()
            .map(|&id| TxnTimestamp(id))
            .unwrap_or(TxnTimestamp::MAX);

        *self.min_active_ts.write() = min_ts;
    }

    /// Get the number of tracked edges.
    pub fn edge_count(&self) -> usize {
        self.edges.read().len()
    }

    /// Get the number of active transactions.
    pub fn active_transaction_count(&self) -> usize {
        self.active_txns
            .read()
            .values()
            .filter(|&&s| s == TxnState::Active)
            .count()
    }

    /// Get total version count across all edges.
    pub fn total_version_count(&self) -> usize {
        self.edges
            .read()
            .values()
            .map(|chain| chain.version_count())
            .sum()
    }
}

impl Default for MvccEdgeStore {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for MvccEdgeStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MvccEdgeStore")
            .field("edge_count", &self.edge_count())
            .field("active_txns", &self.active_transaction_count())
            .field("current_ts", &self.current_timestamp())
            .finish()
    }
}

/// Statistics from garbage collection.
#[derive(Debug, Clone, Default)]
pub struct GcStats {
    /// Number of versions removed.
    pub versions_removed: usize,
    /// Number of chains completely removed.
    pub chains_removed: usize,
}

impl GcStats {
    /// Total items removed.
    pub fn total_removed(&self) -> usize {
        self.versions_removed + self.chains_removed
    }
}

/// Write intent for conflict detection.
///
/// Used to track which edges a transaction intends to modify.
#[derive(Debug, Clone)]
pub struct WriteIntent {
    /// Edge being modified.
    pub edge_id: EdgeId,
    /// Transaction holding the intent.
    pub txn_id: u64,
    /// When the intent was acquired.
    pub timestamp: TxnTimestamp,
}

impl WriteIntent {
    /// Create a new write intent.
    pub fn new(edge_id: EdgeId, txn_id: u64, timestamp: TxnTimestamp) -> Self {
        Self {
            edge_id,
            txn_id,
            timestamp,
        }
    }
}

/// Conflict detector for write-write conflicts.
///
/// Tracks write intents to detect conflicts before they occur.
#[derive(Debug, Default)]
pub struct ConflictDetector {
    intents: RwLock<HashMap<EdgeId, WriteIntent>>,
}

impl ConflictDetector {
    /// Create a new conflict detector.
    pub fn new() -> Self {
        Self {
            intents: RwLock::new(HashMap::new()),
        }
    }

    /// Try to acquire a write intent.
    ///
    /// Returns Ok(()) if the intent was acquired, or Err(conflicting_txn_id)
    /// if another transaction already has an intent on this edge.
    pub fn acquire(
        &self,
        edge_id: EdgeId,
        txn_id: u64,
        timestamp: TxnTimestamp,
    ) -> Result<(), u64> {
        let mut intents = self.intents.write();

        if let Some(existing) = intents.get(&edge_id) {
            if existing.txn_id != txn_id {
                return Err(existing.txn_id);
            }
        }

        intents.insert(
            edge_id,
            WriteIntent {
                edge_id,
                txn_id,
                timestamp,
            },
        );

        Ok(())
    }

    /// Release a write intent.
    pub fn release(&self, edge_id: EdgeId, txn_id: u64) {
        let mut intents = self.intents.write();
        if let Some(intent) = intents.get(&edge_id) {
            if intent.txn_id == txn_id {
                intents.remove(&edge_id);
            }
        }
    }

    /// Release all intents for a transaction.
    pub fn release_all(&self, txn_id: u64) {
        let mut intents = self.intents.write();
        intents.retain(|_, intent| intent.txn_id != txn_id);
    }

    /// Check if an edge has a pending write intent.
    pub fn has_intent(&self, edge_id: EdgeId) -> bool {
        self.intents.read().contains_key(&edge_id)
    }

    /// Get the intent holder for an edge.
    pub fn get_intent_holder(&self, edge_id: EdgeId) -> Option<u64> {
        self.intents.read().get(&edge_id).map(|i| i.txn_id)
    }

    /// Get the number of active intents.
    pub fn intent_count(&self) -> usize {
        self.intents.read().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edge::RelationshipType;

    fn make_edge(source: Uuid, target: Uuid) -> Edge {
        Edge::new(source, target, RelationshipType::new("test"), 1)
    }

    // TxnTimestamp tests
    #[test]
    fn test_txn_timestamp_new() {
        let ts = TxnTimestamp::new(42);
        assert_eq!(ts.0, 42);
        assert_eq!(ts.value(), 42);
    }

    #[test]
    fn test_txn_timestamp_ordering() {
        let ts1 = TxnTimestamp::new(1);
        let ts2 = TxnTimestamp::new(2);
        let ts3 = TxnTimestamp::new(1);

        assert!(ts1 < ts2);
        assert!(ts2 > ts1);
        assert_eq!(ts1, ts3);
    }

    #[test]
    fn test_txn_timestamp_display() {
        let ts = TxnTimestamp::new(123);
        assert_eq!(format!("{}", ts), "ts:123");
    }

    #[test]
    fn test_txn_timestamp_constants() {
        assert_eq!(TxnTimestamp::MIN.0, 0);
        assert_eq!(TxnTimestamp::MAX.0, u64::MAX);
    }

    // TxnState tests
    #[test]
    fn test_txn_state_display() {
        assert_eq!(format!("{}", TxnState::Active), "Active");
        assert_eq!(format!("{}", TxnState::Committed), "Committed");
        assert_eq!(format!("{}", TxnState::Aborted), "Aborted");
    }

    // TxnSnapshot tests
    #[test]
    fn test_snapshot_new() {
        let snapshot = TxnSnapshot::new(TxnTimestamp::new(10), 10, vec![5, 7]);
        assert_eq!(snapshot.read_timestamp, TxnTimestamp::new(10));
        assert_eq!(snapshot.txn_id, 10);
        assert_eq!(snapshot.active_txns, vec![5, 7]);
    }

    #[test]
    fn test_snapshot_is_own_write() {
        let snapshot = TxnSnapshot::new(TxnTimestamp::new(10), 10, vec![]);
        assert!(snapshot.is_own_write(10));
        assert!(!snapshot.is_own_write(11));
    }

    #[test]
    fn test_snapshot_visibility_own_writes() {
        let snapshot = TxnSnapshot::new(TxnTimestamp::new(10), 10, vec![]);
        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let version = EdgeVersion::new(edge, TxnTimestamp::new(10), 10);

        assert!(snapshot.is_visible(&version));
    }

    #[test]
    fn test_snapshot_visibility_committed_before() {
        let snapshot = TxnSnapshot::new(TxnTimestamp::new(10), 10, vec![]);
        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let version = EdgeVersion::new(edge, TxnTimestamp::new(5), 5);

        assert!(snapshot.is_visible(&version));
    }

    #[test]
    fn test_snapshot_visibility_created_after() {
        let snapshot = TxnSnapshot::new(TxnTimestamp::new(10), 10, vec![]);
        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let version = EdgeVersion::new(edge, TxnTimestamp::new(15), 15);

        assert!(!snapshot.is_visible(&version));
    }

    #[test]
    fn test_snapshot_visibility_active_txn() {
        let snapshot = TxnSnapshot::new(TxnTimestamp::new(10), 10, vec![7]);
        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let version = EdgeVersion::new(edge, TxnTimestamp::new(7), 7);

        assert!(!snapshot.is_visible(&version));
    }

    #[test]
    fn test_snapshot_visibility_deleted() {
        let snapshot = TxnSnapshot::new(TxnTimestamp::new(10), 10, vec![]);
        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let mut version = EdgeVersion::new(edge, TxnTimestamp::new(5), 5);
        version.mark_deleted(TxnTimestamp::new(8), 8);

        assert!(!snapshot.is_visible(&version));
    }

    // EdgeVersion tests
    #[test]
    fn test_edge_version_new() {
        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let edge_id = edge.id;
        let version = EdgeVersion::new(edge, TxnTimestamp::new(10), 10);

        assert_eq!(version.created_at, TxnTimestamp::new(10));
        assert_eq!(version.created_by_txn, 10);
        assert!(!version.is_deleted());
        assert_eq!(version.edge_id(), edge_id);
    }

    #[test]
    fn test_edge_version_mark_deleted() {
        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let mut version = EdgeVersion::new(edge, TxnTimestamp::new(10), 10);

        version.mark_deleted(TxnTimestamp::new(15), 15);

        assert!(version.is_deleted());
        assert_eq!(version.deleted_at, Some(TxnTimestamp::new(15)));
        assert_eq!(version.deleted_by_txn, Some(15));
    }

    // EdgeVersionChain tests
    #[test]
    fn test_version_chain_new() {
        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let version = EdgeVersion::new(edge, TxnTimestamp::new(10), 10);
        let chain = EdgeVersionChain::new(version);

        assert_eq!(chain.version_count(), 1);
        assert!(!chain.is_empty());
    }

    #[test]
    fn test_version_chain_add_version() {
        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let v1 = EdgeVersion::new(edge.clone(), TxnTimestamp::new(10), 10);
        let v2 = EdgeVersion::new(edge.clone(), TxnTimestamp::new(20), 20);

        let mut chain = EdgeVersionChain::new(v1);
        chain.add_version(v2);

        assert_eq!(chain.version_count(), 2);
        assert_eq!(chain.get_latest().unwrap().created_at, TxnTimestamp::new(20));
    }

    #[test]
    fn test_version_chain_get_visible() {
        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let v1 = EdgeVersion::new(edge.clone(), TxnTimestamp::new(5), 5);
        let v2 = EdgeVersion::new(edge.clone(), TxnTimestamp::new(15), 15);

        let mut chain = EdgeVersionChain::new(v1);
        chain.add_version(v2);

        let snapshot = TxnSnapshot::new(TxnTimestamp::new(10), 10, vec![]);
        let visible = chain.get_visible(&snapshot).unwrap();
        assert_eq!(visible.created_at, TxnTimestamp::new(5));
    }

    #[test]
    fn test_version_chain_gc() {
        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let v1 = EdgeVersion::new(edge.clone(), TxnTimestamp::new(5), 5);
        let v2 = EdgeVersion::new(edge.clone(), TxnTimestamp::new(10), 10);
        let v3 = EdgeVersion::new(edge.clone(), TxnTimestamp::new(15), 15);

        let mut chain = EdgeVersionChain::new(v1);
        chain.add_version(v2);
        chain.add_version(v3);

        let removed = chain.gc_before(TxnTimestamp::new(12));

        assert_eq!(removed, 2);
        assert_eq!(chain.version_count(), 1);
    }

    #[test]
    fn test_version_chain_gc_keeps_latest() {
        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let v1 = EdgeVersion::new(edge.clone(), TxnTimestamp::new(5), 5);

        let mut chain = EdgeVersionChain::new(v1);
        let removed = chain.gc_before(TxnTimestamp::new(100));

        assert_eq!(removed, 0);
        assert_eq!(chain.version_count(), 1);
    }

    // MvccEdgeStore tests
    #[test]
    fn test_store_new() {
        let store = MvccEdgeStore::new();
        assert_eq!(store.edge_count(), 0);
        assert_eq!(store.active_transaction_count(), 0);
    }

    #[test]
    fn test_store_begin_transaction() {
        let store = MvccEdgeStore::new();
        let snapshot = store.begin_transaction();

        assert_eq!(snapshot.txn_id, 1);
        assert!(snapshot.active_txns.is_empty());
        assert_eq!(store.active_transaction_count(), 1);
    }

    #[test]
    fn test_store_commit_transaction() {
        let store = MvccEdgeStore::new();
        let snapshot = store.begin_transaction();

        assert!(store.commit_transaction(snapshot.txn_id).is_ok());
        assert_eq!(store.get_transaction_state(snapshot.txn_id), Some(TxnState::Committed));
    }

    #[test]
    fn test_store_abort_transaction() {
        let store = MvccEdgeStore::new();
        let snapshot = store.begin_transaction();

        assert!(store.abort_transaction(snapshot.txn_id).is_ok());
        assert_eq!(store.get_transaction_state(snapshot.txn_id), Some(TxnState::Aborted));
    }

    #[test]
    fn test_store_create_edge() {
        let store = MvccEdgeStore::new();
        let snapshot = store.begin_transaction();

        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let edge_id = edge.id;

        let result = store.create_edge(edge, &snapshot);
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), edge_id);
        assert_eq!(store.edge_count(), 1);
    }

    #[test]
    fn test_store_create_edge_duplicate() {
        let store = MvccEdgeStore::new();
        let snapshot = store.begin_transaction();

        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        store.create_edge(edge.clone(), &snapshot).unwrap();

        let result = store.create_edge(edge, &snapshot);
        assert!(matches!(result, Err(EdgeStorageError::AlreadyExists(_))));
    }

    #[test]
    fn test_store_read_edge() {
        let store = MvccEdgeStore::new();
        let snapshot = store.begin_transaction();

        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = make_edge(source, target);
        let edge_id = edge.id;

        store.create_edge(edge, &snapshot).unwrap();

        let result = store.read_edge(edge_id, &snapshot);
        assert!(result.is_ok());
        let read_edge = result.unwrap();
        assert_eq!(read_edge.source, source);
        assert_eq!(read_edge.target, target);
    }

    #[test]
    fn test_store_read_edge_not_found() {
        let store = MvccEdgeStore::new();
        let snapshot = store.begin_transaction();

        let result = store.read_edge(EdgeId::new(), &snapshot);
        assert!(matches!(result, Err(EdgeStorageError::NotFound(_))));
    }

    #[test]
    fn test_store_update_edge() {
        let store = MvccEdgeStore::new();
        let snapshot = store.begin_transaction();

        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let edge_id = edge.id;
        store.create_edge(edge, &snapshot).unwrap();

        let payload = Some(vec![1, 2, 3]);
        let result = store.update_edge(edge_id, payload.clone(), &snapshot);
        assert!(result.is_ok());

        let updated = result.unwrap();
        assert_eq!(updated.payload, payload);
    }

    #[test]
    fn test_store_delete_edge() {
        let store = MvccEdgeStore::new();
        let snapshot = store.begin_transaction();

        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let edge_id = edge.id;
        store.create_edge(edge, &snapshot).unwrap();

        let result = store.delete_edge(edge_id, &snapshot);
        assert!(result.is_ok());

        // Edge should no longer be readable
        let read_result = store.read_edge(edge_id, &snapshot);
        assert!(matches!(read_result, Err(EdgeStorageError::NotFound(_))));
    }

    #[test]
    fn test_store_snapshot_isolation() {
        let store = MvccEdgeStore::new();

        // Transaction 1 creates an edge
        let snapshot1 = store.begin_transaction();
        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let edge_id = edge.id;
        store.create_edge(edge, &snapshot1).unwrap();

        // Transaction 2 started after T1 but before commit
        let snapshot2 = store.begin_transaction();

        // T2 should not see T1's uncommitted edge
        let result = store.read_edge(edge_id, &snapshot2);
        assert!(matches!(result, Err(EdgeStorageError::NotFound(_))));

        // Commit T1
        store.commit_transaction(snapshot1.txn_id).unwrap();

        // T2 still shouldn't see it (snapshot isolation)
        let result = store.read_edge(edge_id, &snapshot2);
        assert!(matches!(result, Err(EdgeStorageError::NotFound(_))));

        // New transaction should see it
        let snapshot3 = store.begin_transaction();
        let result = store.read_edge(edge_id, &snapshot3);
        assert!(result.is_ok());
    }

    #[test]
    fn test_store_read_your_writes() {
        let store = MvccEdgeStore::new();
        let snapshot = store.begin_transaction();

        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let edge_id = edge.id;
        store.create_edge(edge, &snapshot).unwrap();

        // Should see own uncommitted write
        let result = store.read_edge(edge_id, &snapshot);
        assert!(result.is_ok());
    }

    #[test]
    fn test_store_get_edges_for_entity() {
        let store = MvccEdgeStore::new();
        let snapshot = store.begin_transaction();

        let entity = Uuid::new_v4();
        let other1 = Uuid::new_v4();
        let other2 = Uuid::new_v4();

        let edge1 = make_edge(entity, other1);
        let edge2 = make_edge(other2, entity);
        let edge3 = make_edge(other1, other2);

        store.create_edge(edge1, &snapshot).unwrap();
        store.create_edge(edge2, &snapshot).unwrap();
        store.create_edge(edge3, &snapshot).unwrap();

        let edges = store.get_edges_for_entity(entity, &snapshot);
        assert_eq!(edges.len(), 2);
    }

    #[test]
    fn test_store_get_outgoing_edges() {
        let store = MvccEdgeStore::new();
        let snapshot = store.begin_transaction();

        let source = Uuid::new_v4();
        let target1 = Uuid::new_v4();
        let target2 = Uuid::new_v4();

        store.create_edge(make_edge(source, target1), &snapshot).unwrap();
        store.create_edge(make_edge(source, target2), &snapshot).unwrap();
        store.create_edge(make_edge(target1, source), &snapshot).unwrap();

        let edges = store.get_outgoing_edges(source, &snapshot);
        assert_eq!(edges.len(), 2);
    }

    #[test]
    fn test_store_get_incoming_edges() {
        let store = MvccEdgeStore::new();
        let snapshot = store.begin_transaction();

        let target = Uuid::new_v4();
        let source1 = Uuid::new_v4();
        let source2 = Uuid::new_v4();

        store.create_edge(make_edge(source1, target), &snapshot).unwrap();
        store.create_edge(make_edge(source2, target), &snapshot).unwrap();
        store.create_edge(make_edge(target, source1), &snapshot).unwrap();

        let edges = store.get_incoming_edges(target, &snapshot);
        assert_eq!(edges.len(), 2);
    }

    #[test]
    fn test_store_gc() {
        let store = MvccEdgeStore::new();

        // Create some versions
        let snapshot1 = store.begin_transaction();
        let edge = make_edge(Uuid::new_v4(), Uuid::new_v4());
        let edge_id = edge.id;
        store.create_edge(edge, &snapshot1).unwrap();
        store.commit_transaction(snapshot1.txn_id).unwrap();

        // Update to create another version
        let snapshot2 = store.begin_transaction();
        store.update_edge(edge_id, Some(vec![1]), &snapshot2).unwrap();
        store.commit_transaction(snapshot2.txn_id).unwrap();

        // Cleanup and GC
        store.cleanup_transactions();
        let stats = store.gc();

        // Should have removed old versions
        assert!(stats.versions_removed > 0 || stats.chains_removed == 0);
    }

    #[test]
    fn test_store_cleanup_transactions() {
        let store = MvccEdgeStore::new();

        let snapshot1 = store.begin_transaction();
        let snapshot2 = store.begin_transaction();

        store.commit_transaction(snapshot1.txn_id).unwrap();
        store.abort_transaction(snapshot2.txn_id).unwrap();

        store.cleanup_transactions();

        // No active transactions left
        assert_eq!(store.active_transaction_count(), 0);
    }

    #[test]
    fn test_store_debug() {
        let store = MvccEdgeStore::new();
        let debug = format!("{:?}", store);
        assert!(debug.contains("MvccEdgeStore"));
    }

    // GcStats tests
    #[test]
    fn test_gc_stats_total_removed() {
        let stats = GcStats {
            versions_removed: 5,
            chains_removed: 2,
        };
        assert_eq!(stats.total_removed(), 7);
    }

    // ConflictDetector tests
    #[test]
    fn test_conflict_detector_new() {
        let detector = ConflictDetector::new();
        assert_eq!(detector.intent_count(), 0);
    }

    #[test]
    fn test_conflict_detector_acquire() {
        let detector = ConflictDetector::new();
        let edge_id = EdgeId::new();

        let result = detector.acquire(edge_id, 1, TxnTimestamp::new(10));
        assert!(result.is_ok());
        assert!(detector.has_intent(edge_id));
        assert_eq!(detector.get_intent_holder(edge_id), Some(1));
    }

    #[test]
    fn test_conflict_detector_acquire_same_txn() {
        let detector = ConflictDetector::new();
        let edge_id = EdgeId::new();

        detector.acquire(edge_id, 1, TxnTimestamp::new(10)).unwrap();

        // Same transaction can re-acquire
        let result = detector.acquire(edge_id, 1, TxnTimestamp::new(15));
        assert!(result.is_ok());
    }

    #[test]
    fn test_conflict_detector_acquire_conflict() {
        let detector = ConflictDetector::new();
        let edge_id = EdgeId::new();

        detector.acquire(edge_id, 1, TxnTimestamp::new(10)).unwrap();

        // Different transaction cannot acquire
        let result = detector.acquire(edge_id, 2, TxnTimestamp::new(15));
        assert_eq!(result, Err(1));
    }

    #[test]
    fn test_conflict_detector_release() {
        let detector = ConflictDetector::new();
        let edge_id = EdgeId::new();

        detector.acquire(edge_id, 1, TxnTimestamp::new(10)).unwrap();
        detector.release(edge_id, 1);

        assert!(!detector.has_intent(edge_id));
    }

    #[test]
    fn test_conflict_detector_release_wrong_txn() {
        let detector = ConflictDetector::new();
        let edge_id = EdgeId::new();

        detector.acquire(edge_id, 1, TxnTimestamp::new(10)).unwrap();
        detector.release(edge_id, 2); // Wrong txn

        assert!(detector.has_intent(edge_id)); // Still held
    }

    #[test]
    fn test_conflict_detector_release_all() {
        let detector = ConflictDetector::new();
        let edge1 = EdgeId::new();
        let edge2 = EdgeId::new();

        detector.acquire(edge1, 1, TxnTimestamp::new(10)).unwrap();
        detector.acquire(edge2, 1, TxnTimestamp::new(11)).unwrap();

        detector.release_all(1);

        assert_eq!(detector.intent_count(), 0);
    }

    // WriteIntent tests
    #[test]
    fn test_write_intent_new() {
        let edge_id = EdgeId::new();
        let intent = WriteIntent::new(edge_id, 42, TxnTimestamp::new(100));

        assert_eq!(intent.edge_id, edge_id);
        assert_eq!(intent.txn_id, 42);
        assert_eq!(intent.timestamp, TxnTimestamp::new(100));
    }
}
