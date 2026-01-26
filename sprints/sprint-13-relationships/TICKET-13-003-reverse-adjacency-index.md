# TICKET-13-003: Reverse Adjacency Index

## Metadata
- **Sprint:** 13
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-13-001, TICKET-13-002
- **Blocks:** TICKET-13-007, TICKET-13-008, TICKET-13-010

## Description
Implement the reverse adjacency index that maps target entities to their incoming edges. This index enables efficient "find all parents of entity X" queries by maintaining a sorted list of source entities for each target. The structure mirrors the forward adjacency index but tracks the inverse relationship direction.

## Acceptance Criteria
- [ ] `ReverseAdjacencyIndex` struct implemented
- [ ] O(1) average lookup for entity's incoming edges
- [ ] Support for relationship type filtering
- [ ] Thread-safe concurrent read access
- [ ] Efficient batch insertions for bulk loading
- [ ] Symmetric API with ForwardAdjacencyIndex
- [ ] Memory-efficient storage using sorted vectors

## Technical Details

### Data Structures
```rust
use std::collections::HashMap;
use parking_lot::RwLock;
use uuid::Uuid;

use crate::edge::{Edge, EdgeId};

/// Index entry for a single incoming edge
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReverseEdgeEntry {
    pub edge_id: EdgeId,
    pub source: Uuid,
    pub relationship_type: String,
}

impl ReverseEdgeEntry {
    pub fn from_edge(edge: &Edge) -> Self {
        Self {
            edge_id: edge.id,
            source: edge.source,
            relationship_type: edge.relationship_type.name.clone(),
        }
    }
}

impl PartialOrd for ReverseEdgeEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ReverseEdgeEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.source
            .cmp(&other.source)
            .then_with(|| self.relationship_type.cmp(&other.relationship_type))
            .then_with(|| self.edge_id.0.cmp(&other.edge_id.0))
    }
}

/// Adjacency list for a single entity's incoming edges
#[derive(Debug, Clone, Default)]
pub struct ReverseAdjacencyList {
    /// Sorted list of incoming edges
    edges: Vec<ReverseEdgeEntry>,
    /// Count of edges by relationship type
    type_counts: HashMap<String, usize>,
}

impl ReverseAdjacencyList {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an edge to the adjacency list
    pub fn insert(&mut self, entry: ReverseEdgeEntry) {
        let pos = self.edges.binary_search(&entry).unwrap_or_else(|p| p);
        *self.type_counts.entry(entry.relationship_type.clone()).or_insert(0) += 1;
        self.edges.insert(pos, entry);
    }

    /// Remove an edge from the adjacency list
    pub fn remove(&mut self, edge_id: EdgeId) -> Option<ReverseEdgeEntry> {
        if let Some(pos) = self.edges.iter().position(|e| e.edge_id == edge_id) {
            let entry = self.edges.remove(pos);
            if let Some(count) = self.type_counts.get_mut(&entry.relationship_type) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    self.type_counts.remove(&entry.relationship_type);
                }
            }
            Some(entry)
        } else {
            None
        }
    }

    /// Get all incoming edges
    pub fn all(&self) -> &[ReverseEdgeEntry] {
        &self.edges
    }

    /// Get incoming edges filtered by relationship type
    pub fn by_type(&self, relationship_type: &str) -> impl Iterator<Item = &ReverseEdgeEntry> {
        self.edges
            .iter()
            .filter(move |e| e.relationship_type == relationship_type)
    }

    /// Get the count of incoming edges
    pub fn len(&self) -> usize {
        self.edges.len()
    }

    /// Check if the adjacency list is empty
    pub fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }

    /// Get count of edges by relationship type
    pub fn count_by_type(&self, relationship_type: &str) -> usize {
        self.type_counts.get(relationship_type).copied().unwrap_or(0)
    }

    /// Check if an edge from a specific source exists
    pub fn has_edge_from(&self, source: Uuid) -> bool {
        self.edges.iter().any(|e| e.source == source)
    }

    /// Check if an edge from a specific source with a specific type exists
    pub fn has_edge_from_with_type(&self, source: Uuid, relationship_type: &str) -> bool {
        self.edges
            .iter()
            .any(|e| e.source == source && e.relationship_type == relationship_type)
    }
}

/// Reverse adjacency index: target entity -> incoming edges
pub struct ReverseAdjacencyIndex {
    /// Map from target entity to its adjacency list
    index: RwLock<HashMap<Uuid, ReverseAdjacencyList>>,
    /// Total edge count
    edge_count: RwLock<usize>,
}

impl ReverseAdjacencyIndex {
    pub fn new() -> Self {
        Self {
            index: RwLock::new(HashMap::new()),
            edge_count: RwLock::new(0),
        }
    }

    /// Create index with pre-allocated capacity
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            index: RwLock::new(HashMap::with_capacity(capacity)),
            edge_count: RwLock::new(0),
        }
    }

    /// Insert an edge into the index
    pub fn insert(&self, edge: &Edge) {
        let entry = ReverseEdgeEntry::from_edge(edge);
        let mut index = self.index.write();
        index
            .entry(edge.target)
            .or_insert_with(ReverseAdjacencyList::new)
            .insert(entry);
        *self.edge_count.write() += 1;
    }

    /// Insert multiple edges in batch
    pub fn insert_batch(&self, edges: &[Edge]) {
        let mut index = self.index.write();
        let mut count = self.edge_count.write();
        for edge in edges {
            let entry = ReverseEdgeEntry::from_edge(edge);
            index
                .entry(edge.target)
                .or_insert_with(ReverseAdjacencyList::new)
                .insert(entry);
            *count += 1;
        }
    }

    /// Remove an edge from the index
    pub fn remove(&self, target: Uuid, edge_id: EdgeId) -> bool {
        let mut index = self.index.write();
        if let Some(adj_list) = index.get_mut(&target) {
            if adj_list.remove(edge_id).is_some() {
                *self.edge_count.write() -= 1;
                if adj_list.is_empty() {
                    index.remove(&target);
                }
                return true;
            }
        }
        false
    }

    /// Get all incoming edges for an entity
    pub fn get_incoming(&self, target: Uuid) -> Vec<ReverseEdgeEntry> {
        let index = self.index.read();
        index
            .get(&target)
            .map(|adj| adj.all().to_vec())
            .unwrap_or_default()
    }

    /// Get incoming edges filtered by relationship type
    pub fn get_incoming_by_type(
        &self,
        target: Uuid,
        relationship_type: &str,
    ) -> Vec<ReverseEdgeEntry> {
        let index = self.index.read();
        index
            .get(&target)
            .map(|adj| adj.by_type(relationship_type).cloned().collect())
            .unwrap_or_default()
    }

    /// Get the count of incoming edges for an entity
    pub fn incoming_count(&self, target: Uuid) -> usize {
        let index = self.index.read();
        index.get(&target).map(|adj| adj.len()).unwrap_or(0)
    }

    /// Check if an entity has any incoming edges
    pub fn has_incoming(&self, target: Uuid) -> bool {
        let index = self.index.read();
        index.get(&target).map(|adj| !adj.is_empty()).unwrap_or(false)
    }

    /// Check if an edge exists from a source to this target
    pub fn has_edge_from(&self, target: Uuid, source: Uuid) -> bool {
        let index = self.index.read();
        index
            .get(&target)
            .map(|adj| adj.has_edge_from(source))
            .unwrap_or(false)
    }

    /// Get all sources that have edges to the given target
    pub fn get_sources(&self, target: Uuid) -> Vec<Uuid> {
        let index = self.index.read();
        index
            .get(&target)
            .map(|adj| adj.all().iter().map(|e| e.source).collect())
            .unwrap_or_default()
    }

    /// Get total number of edges in the index
    pub fn total_edges(&self) -> usize {
        *self.edge_count.read()
    }

    /// Get number of entities with incoming edges
    pub fn entity_count(&self) -> usize {
        self.index.read().len()
    }

    /// Clear the entire index
    pub fn clear(&self) {
        self.index.write().clear();
        *self.edge_count.write() = 0;
    }
}

impl Default for ReverseAdjacencyIndex {
    fn default() -> Self {
        Self::new()
    }
}

/// Iterator over incoming edges
pub struct IncomingEdgeIterator {
    entries: Vec<ReverseEdgeEntry>,
    position: usize,
}

impl Iterator for IncomingEdgeIterator {
    type Item = ReverseEdgeEntry;

    fn next(&mut self) -> Option<Self::Item> {
        if self.position < self.entries.len() {
            let entry = self.entries[self.position].clone();
            self.position += 1;
            Some(entry)
        } else {
            None
        }
    }
}

impl ExactSizeIterator for IncomingEdgeIterator {
    fn len(&self) -> usize {
        self.entries.len() - self.position
    }
}
```

### Implementation Notes
- Structure mirrors ForwardAdjacencyIndex for consistency
- Source entity tracked instead of target
- Both forward and reverse indices must be updated together for consistency
- Consider using a unified EdgeIndexManager that wraps both indices
- Type counts allow quick decisions about whether filtering is worthwhile
- Entry ordering ensures deterministic iteration

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/edge/reverse_index.rs` | Create | ReverseAdjacencyIndex implementation |
| `ecsdb-core/src/edge/mod.rs` | Modify | Add reverse_index module |

## Testing Requirements
- [ ] Unit tests for single edge insert/remove
- [ ] Unit tests for batch insert
- [ ] Unit tests for get_incoming queries
- [ ] Unit tests for relationship type filtering
- [ ] Unit tests for edge existence checks
- [ ] Unit tests for get_sources
- [ ] Concurrent read tests
- [ ] Benchmark for insert and lookup operations

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
