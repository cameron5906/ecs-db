//! Forward adjacency index for efficient outgoing edge lookups.
//!
//! Maps source entities to their outgoing edges, enabling efficient
//! "find all children of entity X" queries.

use std::collections::HashMap;

use parking_lot::RwLock;
use uuid::Uuid;

use super::{Edge, EdgeId};

/// Index entry for a single outgoing edge.
///
/// Contains only the essential information needed for traversal,
/// without the full edge metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardEdgeEntry {
    /// The edge identifier.
    pub edge_id: EdgeId,
    /// Target entity UUID.
    pub target: Uuid,
    /// Relationship type name.
    pub relationship_type: String,
}

impl ForwardEdgeEntry {
    /// Create an entry from a full Edge.
    pub fn from_edge(edge: &Edge) -> Self {
        Self {
            edge_id: edge.id,
            target: edge.target,
            relationship_type: edge.relationship_type.name.clone(),
        }
    }

    /// Create an entry directly.
    pub fn new(edge_id: EdgeId, target: Uuid, relationship_type: impl Into<String>) -> Self {
        Self {
            edge_id,
            target,
            relationship_type: relationship_type.into(),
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
            .then_with(|| self.edge_id.cmp(&other.edge_id))
    }
}

/// Adjacency list for a single entity's outgoing edges.
///
/// Maintains a sorted list of edges for cache-friendly iteration
/// and a type count map for efficient filtering decisions.
#[derive(Debug, Clone, Default)]
pub struct ForwardAdjacencyList {
    /// Sorted list of outgoing edges.
    edges: Vec<ForwardEdgeEntry>,
    /// Count of edges by relationship type for fast filtering.
    type_counts: HashMap<String, usize>,
}

impl ForwardAdjacencyList {
    /// Create a new empty adjacency list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an edge to the adjacency list.
    ///
    /// Maintains sorted order using binary search insertion.
    pub fn insert(&mut self, entry: ForwardEdgeEntry) {
        let pos = self.edges.binary_search(&entry).unwrap_or_else(|p| p);
        *self
            .type_counts
            .entry(entry.relationship_type.clone())
            .or_insert(0) += 1;
        self.edges.insert(pos, entry);
    }

    /// Remove an edge from the adjacency list by edge ID.
    ///
    /// Returns the removed entry if found.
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

    /// Get all outgoing edges.
    pub fn all(&self) -> &[ForwardEdgeEntry] {
        &self.edges
    }

    /// Get outgoing edges filtered by relationship type.
    pub fn by_type<'a>(
        &'a self,
        relationship_type: &'a str,
    ) -> impl Iterator<Item = &'a ForwardEdgeEntry> {
        self.edges
            .iter()
            .filter(move |e| e.relationship_type == relationship_type)
    }

    /// Get the count of outgoing edges.
    pub fn len(&self) -> usize {
        self.edges.len()
    }

    /// Check if the adjacency list is empty.
    pub fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }

    /// Get count of edges by relationship type.
    pub fn count_by_type(&self, relationship_type: &str) -> usize {
        self.type_counts.get(relationship_type).copied().unwrap_or(0)
    }

    /// Check if an edge to a specific target exists.
    pub fn has_edge_to(&self, target: Uuid) -> bool {
        self.edges.iter().any(|e| e.target == target)
    }

    /// Check if an edge to a specific target with a specific type exists.
    pub fn has_edge_to_with_type(&self, target: Uuid, relationship_type: &str) -> bool {
        self.edges
            .iter()
            .any(|e| e.target == target && e.relationship_type == relationship_type)
    }

    /// Get all relationship types present in this list.
    pub fn relationship_types(&self) -> impl Iterator<Item = &str> {
        self.type_counts.keys().map(|s| s.as_str())
    }

    /// Find edges to a specific target.
    pub fn edges_to(&self, target: Uuid) -> impl Iterator<Item = &ForwardEdgeEntry> {
        self.edges.iter().filter(move |e| e.target == target)
    }
}

/// Forward adjacency index: source entity -> outgoing edges.
///
/// Thread-safe index for looking up outgoing edges from any entity.
/// Uses RwLock for concurrent read access with exclusive writes.
pub struct ForwardAdjacencyIndex {
    /// Map from source entity to its adjacency list.
    index: RwLock<HashMap<Uuid, ForwardAdjacencyList>>,
    /// Total edge count.
    edge_count: RwLock<usize>,
}

impl ForwardAdjacencyIndex {
    /// Create a new empty index.
    pub fn new() -> Self {
        Self {
            index: RwLock::new(HashMap::new()),
            edge_count: RwLock::new(0),
        }
    }

    /// Create index with pre-allocated capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            index: RwLock::new(HashMap::with_capacity(capacity)),
            edge_count: RwLock::new(0),
        }
    }

    /// Insert an edge into the index.
    pub fn insert(&self, edge: &Edge) {
        let entry = ForwardEdgeEntry::from_edge(edge);
        let mut index = self.index.write();
        index
            .entry(edge.source)
            .or_default()
            .insert(entry);
        *self.edge_count.write() += 1;
    }

    /// Insert an edge entry directly (without full Edge).
    pub fn insert_entry(&self, source: Uuid, entry: ForwardEdgeEntry) {
        let mut index = self.index.write();
        index
            .entry(source)
            .or_default()
            .insert(entry);
        *self.edge_count.write() += 1;
    }

    /// Insert multiple edges in batch.
    ///
    /// More efficient than individual inserts as it acquires the lock once.
    pub fn insert_batch(&self, edges: &[Edge]) {
        let mut index = self.index.write();
        let mut count = self.edge_count.write();
        for edge in edges {
            let entry = ForwardEdgeEntry::from_edge(edge);
            index
                .entry(edge.source)
                .or_default()
                .insert(entry);
            *count += 1;
        }
    }

    /// Remove an edge from the index.
    ///
    /// Returns true if the edge was found and removed.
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

    /// Get all outgoing edges for an entity.
    pub fn get_outgoing(&self, source: Uuid) -> Vec<ForwardEdgeEntry> {
        let index = self.index.read();
        index
            .get(&source)
            .map(|adj| adj.all().to_vec())
            .unwrap_or_default()
    }

    /// Get outgoing edges filtered by relationship type.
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

    /// Get the count of outgoing edges for an entity.
    pub fn outgoing_count(&self, source: Uuid) -> usize {
        let index = self.index.read();
        index.get(&source).map(|adj| adj.len()).unwrap_or(0)
    }

    /// Get count of outgoing edges by type for an entity.
    pub fn outgoing_count_by_type(&self, source: Uuid, relationship_type: &str) -> usize {
        let index = self.index.read();
        index
            .get(&source)
            .map(|adj| adj.count_by_type(relationship_type))
            .unwrap_or(0)
    }

    /// Check if an entity has any outgoing edges.
    pub fn has_outgoing(&self, source: Uuid) -> bool {
        let index = self.index.read();
        index
            .get(&source)
            .map(|adj| !adj.is_empty())
            .unwrap_or(false)
    }

    /// Check if an edge exists between two entities.
    pub fn has_edge(&self, source: Uuid, target: Uuid) -> bool {
        let index = self.index.read();
        index
            .get(&source)
            .map(|adj| adj.has_edge_to(target))
            .unwrap_or(false)
    }

    /// Check if an edge exists with a specific relationship type.
    pub fn has_edge_with_type(
        &self,
        source: Uuid,
        target: Uuid,
        relationship_type: &str,
    ) -> bool {
        let index = self.index.read();
        index
            .get(&source)
            .map(|adj| adj.has_edge_to_with_type(target, relationship_type))
            .unwrap_or(false)
    }

    /// Get total number of edges in the index.
    pub fn total_edges(&self) -> usize {
        *self.edge_count.read()
    }

    /// Get number of entities with outgoing edges.
    pub fn entity_count(&self) -> usize {
        self.index.read().len()
    }

    /// Clear the entire index.
    pub fn clear(&self) {
        self.index.write().clear();
        *self.edge_count.write() = 0;
    }

    /// Get an iterator over all outgoing edges for an entity.
    pub fn iter_outgoing(&self, source: Uuid) -> OutgoingEdgeIterator {
        OutgoingEdgeIterator {
            entries: self.get_outgoing(source),
            position: 0,
        }
    }

    /// Get an iterator over outgoing edges filtered by type.
    pub fn iter_outgoing_by_type(
        &self,
        source: Uuid,
        relationship_type: &str,
    ) -> OutgoingEdgeIterator {
        OutgoingEdgeIterator {
            entries: self.get_outgoing_by_type(source, relationship_type),
            position: 0,
        }
    }

    /// Get all target entities reachable from a source.
    pub fn get_targets(&self, source: Uuid) -> Vec<Uuid> {
        let index = self.index.read();
        index
            .get(&source)
            .map(|adj| adj.all().iter().map(|e| e.target).collect())
            .unwrap_or_default()
    }

    /// Check if an entity exists in the index (has any outgoing edges).
    pub fn contains_entity(&self, entity: Uuid) -> bool {
        self.index.read().contains_key(&entity)
    }
}

impl Default for ForwardAdjacencyIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ForwardAdjacencyIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ForwardAdjacencyIndex")
            .field("entity_count", &self.entity_count())
            .field("total_edges", &self.total_edges())
            .finish()
    }
}

/// Iterator over outgoing edges.
///
/// Owns a copy of the edge entries to avoid holding locks during iteration.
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

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.entries.len() - self.position;
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for OutgoingEdgeIterator {
    fn len(&self) -> usize {
        self.entries.len() - self.position
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edge::RelationshipType;

    fn create_test_edge(source: Uuid, target: Uuid, rel_type: &str) -> Edge {
        Edge::new(source, target, RelationshipType::new(rel_type), 1)
    }

    #[test]
    fn test_forward_edge_entry_from_edge() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = create_test_edge(source, target, "owns");

        let entry = ForwardEdgeEntry::from_edge(&edge);

        assert_eq!(entry.edge_id, edge.id);
        assert_eq!(entry.target, target);
        assert_eq!(entry.relationship_type, "owns");
    }

    #[test]
    fn test_forward_edge_entry_new() {
        let edge_id = EdgeId::new();
        let target = Uuid::new_v4();

        let entry = ForwardEdgeEntry::new(edge_id, target, "parent_of");

        assert_eq!(entry.edge_id, edge_id);
        assert_eq!(entry.target, target);
        assert_eq!(entry.relationship_type, "parent_of");
    }

    #[test]
    fn test_forward_edge_entry_ordering() {
        let target1 = Uuid::from_u128(1);
        let target2 = Uuid::from_u128(2);

        let entry1 = ForwardEdgeEntry::new(EdgeId::new(), target1, "a");
        let entry2 = ForwardEdgeEntry::new(EdgeId::new(), target2, "a");

        assert!(entry1 < entry2);
    }

    #[test]
    fn test_adjacency_list_insert() {
        let mut list = ForwardAdjacencyList::new();
        let entry = ForwardEdgeEntry::new(EdgeId::new(), Uuid::new_v4(), "owns");

        list.insert(entry.clone());

        assert_eq!(list.len(), 1);
        assert!(!list.is_empty());
        assert_eq!(list.all()[0], entry);
    }

    #[test]
    fn test_adjacency_list_insert_maintains_order() {
        let mut list = ForwardAdjacencyList::new();
        let target1 = Uuid::from_u128(1);
        let target2 = Uuid::from_u128(2);
        let target3 = Uuid::from_u128(3);

        list.insert(ForwardEdgeEntry::new(EdgeId::new(), target3, "a"));
        list.insert(ForwardEdgeEntry::new(EdgeId::new(), target1, "a"));
        list.insert(ForwardEdgeEntry::new(EdgeId::new(), target2, "a"));

        let targets: Vec<_> = list.all().iter().map(|e| e.target).collect();
        assert_eq!(targets, vec![target1, target2, target3]);
    }

    #[test]
    fn test_adjacency_list_remove() {
        let mut list = ForwardAdjacencyList::new();
        let edge_id = EdgeId::new();
        let entry = ForwardEdgeEntry::new(edge_id, Uuid::new_v4(), "owns");

        list.insert(entry);
        assert_eq!(list.len(), 1);

        let removed = list.remove(edge_id);
        assert!(removed.is_some());
        assert_eq!(list.len(), 0);
        assert!(list.is_empty());
    }

    #[test]
    fn test_adjacency_list_remove_not_found() {
        let mut list = ForwardAdjacencyList::new();
        let entry = ForwardEdgeEntry::new(EdgeId::new(), Uuid::new_v4(), "owns");

        list.insert(entry);

        let removed = list.remove(EdgeId::new()); // Different ID
        assert!(removed.is_none());
        assert_eq!(list.len(), 1);
    }

    #[test]
    fn test_adjacency_list_type_counts() {
        let mut list = ForwardAdjacencyList::new();

        list.insert(ForwardEdgeEntry::new(EdgeId::new(), Uuid::new_v4(), "owns"));
        list.insert(ForwardEdgeEntry::new(EdgeId::new(), Uuid::new_v4(), "owns"));
        list.insert(ForwardEdgeEntry::new(EdgeId::new(), Uuid::new_v4(), "has"));

        assert_eq!(list.count_by_type("owns"), 2);
        assert_eq!(list.count_by_type("has"), 1);
        assert_eq!(list.count_by_type("unknown"), 0);
    }

    #[test]
    fn test_adjacency_list_by_type() {
        let mut list = ForwardAdjacencyList::new();

        list.insert(ForwardEdgeEntry::new(EdgeId::new(), Uuid::new_v4(), "owns"));
        list.insert(ForwardEdgeEntry::new(EdgeId::new(), Uuid::new_v4(), "has"));
        list.insert(ForwardEdgeEntry::new(EdgeId::new(), Uuid::new_v4(), "owns"));

        let owns: Vec<_> = list.by_type("owns").collect();
        assert_eq!(owns.len(), 2);

        let has: Vec<_> = list.by_type("has").collect();
        assert_eq!(has.len(), 1);
    }

    #[test]
    fn test_adjacency_list_has_edge_to() {
        let mut list = ForwardAdjacencyList::new();
        let target = Uuid::new_v4();

        list.insert(ForwardEdgeEntry::new(EdgeId::new(), target, "owns"));

        assert!(list.has_edge_to(target));
        assert!(!list.has_edge_to(Uuid::new_v4()));
    }

    #[test]
    fn test_adjacency_list_has_edge_to_with_type() {
        let mut list = ForwardAdjacencyList::new();
        let target = Uuid::new_v4();

        list.insert(ForwardEdgeEntry::new(EdgeId::new(), target, "owns"));

        assert!(list.has_edge_to_with_type(target, "owns"));
        assert!(!list.has_edge_to_with_type(target, "has"));
        assert!(!list.has_edge_to_with_type(Uuid::new_v4(), "owns"));
    }

    #[test]
    fn test_adjacency_list_relationship_types() {
        let mut list = ForwardAdjacencyList::new();

        list.insert(ForwardEdgeEntry::new(EdgeId::new(), Uuid::new_v4(), "owns"));
        list.insert(ForwardEdgeEntry::new(EdgeId::new(), Uuid::new_v4(), "has"));

        let types: Vec<_> = list.relationship_types().collect();
        assert_eq!(types.len(), 2);
        assert!(types.contains(&"owns"));
        assert!(types.contains(&"has"));
    }

    #[test]
    fn test_adjacency_list_edges_to() {
        let mut list = ForwardAdjacencyList::new();
        let target = Uuid::new_v4();

        list.insert(ForwardEdgeEntry::new(EdgeId::new(), target, "owns"));
        list.insert(ForwardEdgeEntry::new(EdgeId::new(), target, "has"));
        list.insert(ForwardEdgeEntry::new(EdgeId::new(), Uuid::new_v4(), "owns"));

        let edges: Vec<_> = list.edges_to(target).collect();
        assert_eq!(edges.len(), 2);
    }

    #[test]
    fn test_index_new() {
        let index = ForwardAdjacencyIndex::new();
        assert_eq!(index.total_edges(), 0);
        assert_eq!(index.entity_count(), 0);
    }

    #[test]
    fn test_index_insert() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = create_test_edge(source, target, "owns");

        index.insert(&edge);

        assert_eq!(index.total_edges(), 1);
        assert_eq!(index.entity_count(), 1);
        assert!(index.has_outgoing(source));
    }

    #[test]
    fn test_index_insert_entry() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let entry = ForwardEdgeEntry::new(EdgeId::new(), Uuid::new_v4(), "owns");

        index.insert_entry(source, entry);

        assert_eq!(index.total_edges(), 1);
        assert!(index.has_outgoing(source));
    }

    #[test]
    fn test_index_insert_batch() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let edges: Vec<_> = (0..5)
            .map(|_| create_test_edge(source, Uuid::new_v4(), "owns"))
            .collect();

        index.insert_batch(&edges);

        assert_eq!(index.total_edges(), 5);
        assert_eq!(index.entity_count(), 1);
        assert_eq!(index.outgoing_count(source), 5);
    }

    #[test]
    fn test_index_remove() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let edge = create_test_edge(source, Uuid::new_v4(), "owns");
        let edge_id = edge.id;

        index.insert(&edge);
        assert_eq!(index.total_edges(), 1);

        let removed = index.remove(source, edge_id);
        assert!(removed);
        assert_eq!(index.total_edges(), 0);
        assert_eq!(index.entity_count(), 0);
    }

    #[test]
    fn test_index_remove_not_found() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let edge = create_test_edge(source, Uuid::new_v4(), "owns");

        index.insert(&edge);

        let removed = index.remove(source, EdgeId::new());
        assert!(!removed);
        assert_eq!(index.total_edges(), 1);
    }

    #[test]
    fn test_index_remove_wrong_source() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let edge = create_test_edge(source, Uuid::new_v4(), "owns");
        let edge_id = edge.id;

        index.insert(&edge);

        let removed = index.remove(Uuid::new_v4(), edge_id);
        assert!(!removed);
        assert_eq!(index.total_edges(), 1);
    }

    #[test]
    fn test_index_get_outgoing() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target1 = Uuid::new_v4();
        let target2 = Uuid::new_v4();

        index.insert(&create_test_edge(source, target1, "owns"));
        index.insert(&create_test_edge(source, target2, "owns"));

        let outgoing = index.get_outgoing(source);
        assert_eq!(outgoing.len(), 2);
    }

    #[test]
    fn test_index_get_outgoing_empty() {
        let index = ForwardAdjacencyIndex::new();
        let outgoing = index.get_outgoing(Uuid::new_v4());
        assert!(outgoing.is_empty());
    }

    #[test]
    fn test_index_get_outgoing_by_type() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();

        index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));
        index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));
        index.insert(&create_test_edge(source, Uuid::new_v4(), "has"));

        let owns = index.get_outgoing_by_type(source, "owns");
        assert_eq!(owns.len(), 2);

        let has = index.get_outgoing_by_type(source, "has");
        assert_eq!(has.len(), 1);
    }

    #[test]
    fn test_index_outgoing_count() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();

        assert_eq!(index.outgoing_count(source), 0);

        index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));
        index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));

        assert_eq!(index.outgoing_count(source), 2);
    }

    #[test]
    fn test_index_outgoing_count_by_type() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();

        index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));
        index.insert(&create_test_edge(source, Uuid::new_v4(), "has"));

        assert_eq!(index.outgoing_count_by_type(source, "owns"), 1);
        assert_eq!(index.outgoing_count_by_type(source, "has"), 1);
        assert_eq!(index.outgoing_count_by_type(source, "unknown"), 0);
    }

    #[test]
    fn test_index_has_edge() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        index.insert(&create_test_edge(source, target, "owns"));

        assert!(index.has_edge(source, target));
        assert!(!index.has_edge(source, Uuid::new_v4()));
        assert!(!index.has_edge(Uuid::new_v4(), target));
    }

    #[test]
    fn test_index_has_edge_with_type() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        index.insert(&create_test_edge(source, target, "owns"));

        assert!(index.has_edge_with_type(source, target, "owns"));
        assert!(!index.has_edge_with_type(source, target, "has"));
    }

    #[test]
    fn test_index_clear() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();

        index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));
        index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));

        assert_eq!(index.total_edges(), 2);

        index.clear();

        assert_eq!(index.total_edges(), 0);
        assert_eq!(index.entity_count(), 0);
    }

    #[test]
    fn test_index_iter_outgoing() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();

        index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));
        index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));

        let iter = index.iter_outgoing(source);
        assert_eq!(iter.len(), 2);

        let collected: Vec<_> = iter.collect();
        assert_eq!(collected.len(), 2);
    }

    #[test]
    fn test_index_iter_outgoing_by_type() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();

        index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));
        index.insert(&create_test_edge(source, Uuid::new_v4(), "has"));

        let iter = index.iter_outgoing_by_type(source, "owns");
        assert_eq!(iter.len(), 1);
    }

    #[test]
    fn test_index_get_targets() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target1 = Uuid::new_v4();
        let target2 = Uuid::new_v4();

        index.insert(&create_test_edge(source, target1, "owns"));
        index.insert(&create_test_edge(source, target2, "owns"));

        let targets = index.get_targets(source);
        assert_eq!(targets.len(), 2);
        assert!(targets.contains(&target1));
        assert!(targets.contains(&target2));
    }

    #[test]
    fn test_index_contains_entity() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();

        assert!(!index.contains_entity(source));

        index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));

        assert!(index.contains_entity(source));
    }

    #[test]
    fn test_index_debug() {
        let index = ForwardAdjacencyIndex::new();
        let debug = format!("{:?}", index);
        assert!(debug.contains("ForwardAdjacencyIndex"));
    }

    #[test]
    fn test_index_with_capacity() {
        let index = ForwardAdjacencyIndex::with_capacity(100);
        assert_eq!(index.total_edges(), 0);
    }

    #[test]
    fn test_iterator_exact_size() {
        let index = ForwardAdjacencyIndex::new();
        let source = Uuid::new_v4();

        index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));
        index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));
        index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));

        let mut iter = index.iter_outgoing(source);
        assert_eq!(iter.len(), 3);

        iter.next();
        assert_eq!(iter.len(), 2);

        iter.next();
        assert_eq!(iter.len(), 1);

        iter.next();
        assert_eq!(iter.len(), 0);
    }

    #[test]
    fn test_concurrent_reads() {
        use std::sync::Arc;
        use std::thread;

        let index = Arc::new(ForwardAdjacencyIndex::new());
        let source = Uuid::new_v4();

        for _ in 0..10 {
            index.insert(&create_test_edge(source, Uuid::new_v4(), "owns"));
        }

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let index = Arc::clone(&index);
                thread::spawn(move || {
                    for _ in 0..100 {
                        let _ = index.get_outgoing(source);
                        let _ = index.outgoing_count(source);
                        let _ = index.has_outgoing(source);
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().unwrap();
        }

        assert_eq!(index.total_edges(), 10);
    }

    #[test]
    fn test_multiple_sources() {
        let index = ForwardAdjacencyIndex::new();
        let source1 = Uuid::new_v4();
        let source2 = Uuid::new_v4();

        index.insert(&create_test_edge(source1, Uuid::new_v4(), "owns"));
        index.insert(&create_test_edge(source1, Uuid::new_v4(), "owns"));
        index.insert(&create_test_edge(source2, Uuid::new_v4(), "has"));

        assert_eq!(index.entity_count(), 2);
        assert_eq!(index.total_edges(), 3);
        assert_eq!(index.outgoing_count(source1), 2);
        assert_eq!(index.outgoing_count(source2), 1);
    }
}
