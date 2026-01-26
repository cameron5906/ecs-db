# TICKET-13-011: Edge MVCC Integration

## Metadata
- **Sprint:** 13
- **Priority:** P1
- **Complexity:** XL
- **Depends On:** TICKET-13-005, TICKET-13-006
- **Blocks:** None

## Description
Integrate edge storage with the Multi-Version Concurrency Control (MVCC) system to support transactional operations on relationships. This enables snapshot isolation for graph queries, allowing readers to see a consistent view of the graph while writers make concurrent modifications. Edge versions must be tracked and visible according to transaction timestamps.

## Acceptance Criteria
- [ ] Edge versioning with transaction timestamps
- [ ] Snapshot isolation for edge reads
- [ ] Read-your-writes consistency within transactions
- [ ] Version visibility rules implementation
- [ ] Garbage collection for old edge versions
- [ ] Integration with existing MVCC transaction manager
- [ ] Conflict detection for concurrent edge modifications

## Technical Details

### Data Structures
```rust
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use parking_lot::RwLock;
use uuid::Uuid;

use crate::edge::{Edge, EdgeId, EdgeMetadata, EdgeStorageError};

/// Transaction timestamp for MVCC
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TxnTimestamp(pub u64);

impl TxnTimestamp {
    pub const MIN: TxnTimestamp = TxnTimestamp(0);
    pub const MAX: TxnTimestamp = TxnTimestamp(u64::MAX);

    pub fn new(ts: u64) -> Self {
        Self(ts)
    }
}

/// Transaction state for MVCC
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxnState {
    Active,
    Committed,
    Aborted,
}

/// Transaction snapshot for consistent reads
#[derive(Debug, Clone)]
pub struct TxnSnapshot {
    /// Timestamp when this snapshot was created
    pub read_timestamp: TxnTimestamp,
    /// Transaction ID
    pub txn_id: u64,
    /// Active transactions at snapshot time (invisible to this snapshot)
    pub active_txns: Vec<u64>,
}

impl TxnSnapshot {
    pub fn new(read_timestamp: TxnTimestamp, txn_id: u64, active_txns: Vec<u64>) -> Self {
        Self {
            read_timestamp,
            txn_id,
            active_txns,
        }
    }

    /// Check if a version is visible to this snapshot
    pub fn is_visible(&self, version: &EdgeVersion) -> bool {
        if version.deleted_at.is_some() {
            if let Some(deleted_at) = version.deleted_at {
                if deleted_at <= self.read_timestamp && !self.active_txns.contains(&version.deleted_by_txn.unwrap_or(0)) {
                    return false;
                }
            }
        }

        if version.created_at > self.read_timestamp {
            return false;
        }

        if version.created_by_txn == self.txn_id {
            return true;
        }

        !self.active_txns.contains(&version.created_by_txn)
    }
}

/// Versioned edge with MVCC metadata
#[derive(Debug, Clone)]
pub struct EdgeVersion {
    /// The edge data
    pub edge: Edge,
    /// When this version was created
    pub created_at: TxnTimestamp,
    /// Transaction that created this version
    pub created_by_txn: u64,
    /// When this version was deleted (if applicable)
    pub deleted_at: Option<TxnTimestamp>,
    /// Transaction that deleted this version
    pub deleted_by_txn: Option<u64>,
}

impl EdgeVersion {
    pub fn new(edge: Edge, timestamp: TxnTimestamp, txn_id: u64) -> Self {
        Self {
            edge,
            created_at: timestamp,
            created_by_txn: txn_id,
            deleted_at: None,
            deleted_by_txn: None,
        }
    }

    pub fn mark_deleted(&mut self, timestamp: TxnTimestamp, txn_id: u64) {
        self.deleted_at = Some(timestamp);
        self.deleted_by_txn = Some(txn_id);
    }

    pub fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }
}

/// Version chain for an edge (multiple versions over time)
#[derive(Debug)]
pub struct EdgeVersionChain {
    /// All versions sorted by creation timestamp (oldest first)
    versions: Vec<EdgeVersion>,
}

impl EdgeVersionChain {
    pub fn new(initial: EdgeVersion) -> Self {
        Self {
            versions: vec![initial],
        }
    }

    /// Add a new version to the chain
    pub fn add_version(&mut self, version: EdgeVersion) {
        let pos = self
            .versions
            .binary_search_by_key(&version.created_at, |v| v.created_at)
            .unwrap_or_else(|p| p);
        self.versions.insert(pos, version);
    }

    /// Get the visible version for a snapshot
    pub fn get_visible(&self, snapshot: &TxnSnapshot) -> Option<&EdgeVersion> {
        self.versions
            .iter()
            .rev()
            .find(|v| snapshot.is_visible(v))
    }

    /// Get the latest version (regardless of visibility)
    pub fn get_latest(&self) -> Option<&EdgeVersion> {
        self.versions.last()
    }

    /// Get mutable latest version
    pub fn get_latest_mut(&mut self) -> Option<&mut EdgeVersion> {
        self.versions.last_mut()
    }

    /// Remove versions older than the given timestamp
    pub fn gc_before(&mut self, timestamp: TxnTimestamp) -> usize {
        let original_len = self.versions.len();

        if self.versions.len() <= 1 {
            return 0;
        }

        self.versions.retain(|v| {
            v.created_at >= timestamp || v == self.versions.last().unwrap()
        });

        original_len - self.versions.len()
    }

    /// Get all versions (for debugging/testing)
    pub fn all_versions(&self) -> &[EdgeVersion] {
        &self.versions
    }
}

/// MVCC-aware edge storage
pub struct MvccEdgeStore {
    /// Version chains by edge ID
    edges: RwLock<HashMap<EdgeId, EdgeVersionChain>>,
    /// Global timestamp counter
    timestamp_counter: std::sync::atomic::AtomicU64,
    /// Active transactions
    active_txns: RwLock<HashMap<u64, TxnState>>,
    /// Minimum active transaction timestamp (for GC)
    min_active_ts: RwLock<TxnTimestamp>,
}

impl MvccEdgeStore {
    pub fn new() -> Self {
        Self {
            edges: RwLock::new(HashMap::new()),
            timestamp_counter: std::sync::atomic::AtomicU64::new(1),
            active_txns: RwLock::new(HashMap::new()),
            min_active_ts: RwLock::new(TxnTimestamp::MAX),
        }
    }

    /// Get next timestamp
    pub fn next_timestamp(&self) -> TxnTimestamp {
        TxnTimestamp(self.timestamp_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst))
    }

    /// Begin a new transaction
    pub fn begin_transaction(&self) -> TxnSnapshot {
        let ts = self.next_timestamp();
        let txn_id = ts.0;

        let mut active = self.active_txns.write();
        let active_list: Vec<u64> = active.keys().copied().collect();
        active.insert(txn_id, TxnState::Active);

        let mut min_ts = self.min_active_ts.write();
        if ts < *min_ts {
            *min_ts = ts;
        }

        TxnSnapshot::new(ts, txn_id, active_list)
    }

    /// Commit a transaction
    pub fn commit_transaction(&self, txn_id: u64) -> Result<(), EdgeStorageError> {
        let mut active = self.active_txns.write();
        if let Some(state) = active.get_mut(&txn_id) {
            *state = TxnState::Committed;
            Ok(())
        } else {
            Err(EdgeStorageError::NotFound(EdgeId::new()))
        }
    }

    /// Abort a transaction
    pub fn abort_transaction(&self, txn_id: u64) {
        let mut active = self.active_txns.write();
        if let Some(state) = active.get_mut(&txn_id) {
            *state = TxnState::Aborted;
        }
    }

    /// Create an edge within a transaction
    pub fn create_edge(
        &self,
        edge: Edge,
        snapshot: &TxnSnapshot,
    ) -> Result<EdgeId, EdgeStorageError> {
        let version = EdgeVersion::new(edge.clone(), snapshot.read_timestamp, snapshot.txn_id);

        let mut edges = self.edges.write();

        if edges.contains_key(&edge.id) {
            let chain = edges.get(&edge.id).unwrap();
            if chain.get_visible(snapshot).is_some() {
                return Err(EdgeStorageError::AlreadyExists(edge.id));
            }
        }

        edges.insert(edge.id, EdgeVersionChain::new(version));
        Ok(edge.id)
    }

    /// Read an edge with snapshot isolation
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

    /// Update an edge within a transaction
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

        let current = chain
            .get_visible(snapshot)
            .filter(|v| !v.is_deleted())
            .ok_or(EdgeStorageError::NotFound(edge_id))?;

        if current.created_by_txn != snapshot.txn_id
            && chain.get_latest().map(|v| v.created_at >= snapshot.read_timestamp).unwrap_or(false)
        {
            return Err(EdgeStorageError::IoError("Write conflict".to_string()));
        }

        let mut new_edge = current.edge.clone();
        new_edge.payload = payload;
        new_edge.metadata.version = new_edge.metadata.version.next();

        let new_version = EdgeVersion::new(new_edge.clone(), snapshot.read_timestamp, snapshot.txn_id);
        chain.add_version(new_version);

        Ok(new_edge)
    }

    /// Delete an edge within a transaction
    pub fn delete_edge(
        &self,
        edge_id: EdgeId,
        snapshot: &TxnSnapshot,
    ) -> Result<(), EdgeStorageError> {
        let mut edges = self.edges.write();

        let chain = edges
            .get_mut(&edge_id)
            .ok_or(EdgeStorageError::NotFound(edge_id))?;

        let current = chain
            .get_latest_mut()
            .filter(|v| !v.is_deleted())
            .ok_or(EdgeStorageError::NotFound(edge_id))?;

        if current.created_by_txn != snapshot.txn_id && current.created_at >= snapshot.read_timestamp {
            return Err(EdgeStorageError::IoError("Write conflict".to_string()));
        }

        current.mark_deleted(snapshot.read_timestamp, snapshot.txn_id);
        Ok(())
    }

    /// Get edges for an entity with snapshot isolation
    pub fn get_edges_for_entity(
        &self,
        entity: Uuid,
        snapshot: &TxnSnapshot,
    ) -> Vec<Edge> {
        let edges = self.edges.read();

        edges
            .values()
            .filter_map(|chain| chain.get_visible(snapshot))
            .filter(|v| !v.is_deleted())
            .filter(|v| v.edge.source == entity || v.edge.target == entity)
            .map(|v| v.edge.clone())
            .collect()
    }

    /// Run garbage collection
    pub fn gc(&self) -> GcStats {
        let min_ts = *self.min_active_ts.read();
        let mut edges = self.edges.write();
        let mut stats = GcStats::default();

        for chain in edges.values_mut() {
            stats.versions_removed += chain.gc_before(min_ts);
        }

        edges.retain(|_, chain| !chain.versions.is_empty());
        stats.chains_removed = edges.len();

        stats
    }

    /// Clean up committed/aborted transactions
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
}

impl Default for MvccEdgeStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Statistics from garbage collection
#[derive(Debug, Default)]
pub struct GcStats {
    pub versions_removed: usize,
    pub chains_removed: usize,
}

/// Write intent for conflict detection
#[derive(Debug, Clone)]
pub struct WriteIntent {
    pub edge_id: EdgeId,
    pub txn_id: u64,
    pub timestamp: TxnTimestamp,
}

/// Conflict detector for write-write conflicts
pub struct ConflictDetector {
    intents: RwLock<HashMap<EdgeId, WriteIntent>>,
}

impl ConflictDetector {
    pub fn new() -> Self {
        Self {
            intents: RwLock::new(HashMap::new()),
        }
    }

    /// Try to acquire write intent
    pub fn acquire(&self, edge_id: EdgeId, txn_id: u64, timestamp: TxnTimestamp) -> Result<(), u64> {
        let mut intents = self.intents.write();

        if let Some(existing) = intents.get(&edge_id) {
            if existing.txn_id != txn_id {
                return Err(existing.txn_id);
            }
        }

        intents.insert(edge_id, WriteIntent {
            edge_id,
            txn_id,
            timestamp,
        });

        Ok(())
    }

    /// Release write intent
    pub fn release(&self, edge_id: EdgeId, txn_id: u64) {
        let mut intents = self.intents.write();
        if let Some(intent) = intents.get(&edge_id) {
            if intent.txn_id == txn_id {
                intents.remove(&edge_id);
            }
        }
    }

    /// Release all intents for a transaction
    pub fn release_all(&self, txn_id: u64) {
        let mut intents = self.intents.write();
        intents.retain(|_, intent| intent.txn_id != txn_id);
    }
}

impl Default for ConflictDetector {
    fn default() -> Self {
        Self::new()
    }
}
```

### Implementation Notes
- Snapshot isolation provides consistent reads during traversals
- Version chains allow historical queries
- Write intents detect conflicts early
- GC removes obsolete versions to reclaim space
- Transaction cleanup prevents memory leaks
- Consider integrating with WAL for durability
- Visibility rules ensure isolation guarantees
- min_active_ts determines GC horizon

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/edge/mvcc.rs` | Create | MVCC edge storage implementation |
| `ecsdb-core/src/edge/mod.rs` | Modify | Add mvcc module |

## Testing Requirements
- [ ] Unit tests for version visibility rules
- [ ] Unit tests for snapshot creation
- [ ] Unit tests for transactional CRUD operations
- [ ] Unit tests for conflict detection
- [ ] Unit tests for garbage collection
- [ ] Integration tests with multiple concurrent transactions
- [ ] Isolation level verification tests
- [ ] Performance tests under concurrent load

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
