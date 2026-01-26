# TICKET-13-002: Forward Adjacency Index

## Metadata
- **Sprint:** 13
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-13-001
- **Blocks:** TICKET-13-007, TICKET-13-008, TICKET-13-010

## Description
Implement the forward adjacency index that maps source entities to their outgoing edges. This index enables efficient "find all children of entity X" queries by maintaining a sorted list of target entities for each source. The index must support concurrent reads, efficient insertions/deletions, and optional filtering by relationship type.

## Acceptance Criteria
- [ ] `ForwardAdjacencyIndex` struct implemented
- [ ] O(1) average lookup for entity's outgoing edges
- [ ] Support for relationship type filtering
- [ ] Thread-safe concurrent read access
- [ ] Efficient batch insertions for bulk loading
- [ ] Memory-efficient storage using sorted vectors
- [ ] Iterator support for streaming results

## Technical Details

### Data Structures
```rust
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use parking_lot::RwLock;
use uuid::Uuid;

use crate::edge::{Edge, EdgeId, EdgeRef, RelationshipType};

/// Index entry for a single outgoing edge
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardEdgeEntry {
    pub edge_id: EdgeId,
    pub target: Uuid,
    pub relationship_type: String,
}

impl ForwardEdgeEntry {
    pub fn from_edge(edge: &Edge) -> Self {
        Self {
            edge_id: edge.id,
            target: edge.target,
            relationship_type: edge.relationship_type.name.clone(),
        }
    }
}

impl PartialOrd for ForwardEdgeEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ForwardEdgeEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.target
            .cmp(&other.target)
            .then_with(|| self.relationship_type.cmp(&other.relationship_type))
            .then_with(|| self.edge_id.0.cmp(&other.edge_id.0))
    }
}

/// Adjacency list for a single entity's outgoing edges
#[derive(Debug, Clone, Default)]
pub struct ForwardAdjacencyList {
    /// Sorted list of outgoing edges
    edges: Vec<ForwardEdgeEntry>,
    /// Count of edges by relationship type for fast filtering
    type_counts: HashMap<String, usize>,
}

impl ForwardAdjacencyList {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an edge to the adjacency list
    pub fn insert(&mut self, entry: ForwardEdgeEntry) {
        let pos = self.edges.binary_search(&entry).unwrap_or_else(|p| p);
        *self.type_counts.entry(entry.relationship_type.clone()).or_insert(0) += 1;
        self.edges.insert(pos, entry);
    }

    /// Remove an edge from the adjacency list
    pub fn remove(&mut self, edge_id: EdgeId) -> Option<ForwardEdgeEntry> {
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

    /// Get all outgoing edges
    pub fn all(&self) -> &[ForwardEdgeEntry] {
        &self.edges
    }

    /// Get outgoing edges filtered by relationship type
    pub fn by_type(&self, relationship_type: &str) -> impl Iterator<Item = &ForwardEdgeEntry> {
        self.edges
            .iter()
            .filter(move |e| e.relationship_type == relationship_type)
    }

    /// Get the count of outgoing edges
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

    /// Check if an edge to a specific target exists
    pub fn has_edge_to(&self, target: Uuid) -> bool {
        self.edges.iter().any(|e| e.target == target)
    }

    /// Check if an edge to a specific target with a specific type exists
    pub fn has_edge_to_with_type(&self, target: Uuid, relationship_type: &str) -> bool {
        self.edges
            .iter()
            .any(|e| e.target == target && e.relationship_type == relationship_type)
    }
}

/// Forward adjacency index: source entity -> outgoing edges
pub struct ForwardAdjacencyIndex {
    /// Map from source entity to its adjacency list
    index: RwLock<HashMap<Uuid, ForwardAdjacencyList>>,
    /// Total edge count
    edge_count: RwLock<usize>,
}

impl ForwardAdjacencyIndex {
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
        let entry = ForwardEdgeEntry::from_edge(edge);
        let mut index = self.index.write();
        index
            .entry(edge.source)
            .or_insert_with(ForwardAdjacencyList::new)
            .insert(entry);
        *self.edge_count.write() += 1;
    }

    /// Insert multiple edges in batch
    pub fn insert_batch(&self, edges: &[Edge]) {
        let mut index = self.index.write();
        let mut count = self.edge_count.write();
        for edge in edges {
            let entry = ForwardEdgeEntry::from_edge(edge);
            index
                .entry(edge.source)
                .or_insert_with(ForwardAdjacencyList::new)
                .insert(entry);
            *count += 1;
        }
    }

    /// Remove an edge from the index
    pub fn remove(&self, source: Uuid, edge_id: EdgeId) -> bool {
        let mut index = self.index.write();
        if let Some(adj_list) = index.get_mut(&source) {
            if adj_list.remove(edge_id).is_some() {
                *self.edge_count.write() -= 1;
                if adj_list.is_empty() {
                    index.remove(&source);
                }
                return true;
            }
        }
        false
    }

    /// Get all outgoing edges for an entity
    pub fn get_outgoing(&self, source: Uuid) -> Vec<ForwardEdgeEntry> {
        let index = self.index.read();
        index
            .get(&source)
            .map(|adj| adj.all().to_vec())
            .unwrap_or_default()
    }

    /// Get outgoing edges filtered by relationship type
    pub fn get_outgoing_by_type(
        &self,
        source: Uuid,
        relationship_type: &str,
    ) -> Vec<ForwardEdgeEntry> {
        let index = self.index.read();
        index
            .get(&source)
            .map(|adj| adj.by_type(relationship_type).cloned().collect())
            .unwrap_or_default()
    }

    /// Get the count of outgoing edges for an entity
    pub fn outgoing_count(&self, source: Uuid) -> usize {
        let index = self.index.read();
        index.get(&source).map(|adj| adj.len()).unwrap_or(0)
    }

    /// Check if an entity has any outgoing edges
    pub fn has_outgoing(&self, source: Uuid) -> bool {
        let index = self.index.read();
        index.get(&source).map(|adj| !adj.is_empty()).unwrap_or(false)
    }

    /// Check if an edge exists between two entities
    pub fn has_edge(&self, source: Uuid, target: Uuid) -> bool {
        let index = self.index.read();
        index
            .get(&source)
            .map(|adj| adj.has_edge_to(target))
            .unwrap_or(false)
    }

    /// Get total number of edges in the index
    pub fn total_edges(&self) -> usize {
        *self.edge_count.read()
    }

    /// Get number of entities with outgoing edges
    pub fn entity_count(&self) -> usize {
        self.index.read().len()
    }

    /// Clear the entire index
    pub fn clear(&self) {
        self.index.write().clear();
        *self.edge_count.write() = 0;
    }
}

impl Default for ForwardAdjacencyIndex {
    fn default() -> Self {
        Self::new()
    }
}

/// Iterator over outgoing edges
pub struct OutgoingEdgeIterator {
    entries: Vec<ForwardEdgeEntry>,
    position: usize,
}

impl Iterator for OutgoingEdgeIterator {
    type Item = ForwardEdgeEntry;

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

impl ExactSizeIterator for OutgoingEdgeIterator {
    fn len(&self) -> usize {
        self.entries.len() - self.position
    }
}
```

### Implementation Notes
- Uses sorted vectors for adjacency lists to maintain order and enable binary search
- Type counts maintained separately for O(1) filtering decisions
- RwLock enables concurrent reads with exclusive writes
- Batch insert avoids repeated lock acquisitions
- Empty adjacency lists are removed to save memory
- Iterator clones data to avoid holding locks during iteration

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/edge/forward_index.rs` | Create | ForwardAdjacencyIndex implementation |
| `ecsdb-core/src/edge/mod.rs` | Modify | Add forward_index module |

## Testing Requirements
- [ ] Unit tests for single edge insert/remove
- [ ] Unit tests for batch insert
- [ ] Unit tests for get_outgoing queries
- [ ] Unit tests for relationship type filtering
- [ ] Unit tests for edge existence checks
- [ ] Concurrent read tests
- [ ] Benchmark for insert and lookup operations

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
