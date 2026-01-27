//! Reverse adjacency index for incoming edge lookups.
//!
//! This module provides efficient O(1) lookup for finding all edges
//! pointing to a given entity (incoming edges / "parent" relationships).

use std::collections::HashMap;

use parking_lot::RwLock;
use uuid::Uuid;

use super::{Edge, EdgeId};

/// Index entry for a single incoming edge.
///
/// Contains the minimal information needed for edge lookups
/// without storing the full Edge data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReverseEdgeEntry {
    /// The edge's unique identifier.
    pub edge_id: EdgeId,
    /// The source entity (where the edge comes from).
    pub source: Uuid,
    /// The relationship type name.
    pub relationship_type: String,
}

impl ReverseEdgeEntry {
    /// Create a new reverse edge entry.
    pub fn new(edge_id: EdgeId, source: Uuid, relationship_type: impl Into<String>) -> Self {
        Self {
            edge_id,
            source,
            relationship_type: relationship_type.into(),
        }
    }

    /// Create a reverse edge entry from an Edge.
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

/// Adjacency list for a single entity's incoming edges.
///
/// Maintains a sorted list of incoming edges for efficient
/// iteration and filtering operations.
#[derive(Debug, Clone, Default)]
pub struct ReverseAdjacencyList {
    /// Sorted list of incoming edges.
    edges: Vec<ReverseEdgeEntry>,
    /// Count of edges by relationship type.
    type_counts: HashMap<String, usize>,
}

impl ReverseAdjacencyList {
    /// Create a new empty adjacency list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an edge to the adjacency list.
    ///
    /// Maintains sorted order by source, relationship type, and edge ID.
    pub fn insert(&mut self, entry: ReverseEdgeEntry) {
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

    /// Get all incoming edges.
    pub fn all(&self) -> &[ReverseEdgeEntry] {
        &self.edges
    }

    /// Get incoming edges filtered by relationship type.
    pub fn by_type<'a>(
        &'a self,
        relationship_type: &'a str,
    ) -> impl Iterator<Item = &'a ReverseEdgeEntry> {
        self.edges
            .iter()
            .filter(move |e| e.relationship_type == relationship_type)
    }

    /// Get edges from a specific source entity.
    pub fn edges_from(&self, source: Uuid) -> impl Iterator<Item = &ReverseEdgeEntry> {
        self.edges.iter().filter(move |e| e.source == source)
    }

    /// Get the count of incoming edges.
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

    /// Get all relationship types present in this list.
    pub fn relationship_types(&self) -> impl Iterator<Item = &str> {
        self.type_counts.keys().map(|s| s.as_str())
    }

    /// Get type counts map.
    pub fn type_counts(&self) -> &HashMap<String, usize> {
        &self.type_counts
    }

    /// Check if an edge from a specific source exists.
    pub fn has_edge_from(&self, source: Uuid) -> bool {
        self.edges.iter().any(|e| e.source == source)
    }

    /// Check if an edge from a specific source with a specific type exists.
    pub fn has_edge_from_with_type(&self, source: Uuid, relationship_type: &str) -> bool {
        self.edges
            .iter()
            .any(|e| e.source == source && e.relationship_type == relationship_type)
    }
}

/// Reverse adjacency index: target entity -> incoming edges.
///
/// Provides O(1) average-case lookup for finding all edges
/// pointing to a given entity. Thread-safe for concurrent reads.
///
/// # Example
///
/// ```
/// use ecsdb_core::edge::{ReverseAdjacencyIndex, Edge, RelationshipType};
/// use uuid::Uuid;
///
/// let index = ReverseAdjacencyIndex::new();
///
/// let source = Uuid::new_v4();
/// let target = Uuid::new_v4();
/// let edge = Edge::new(source, target, RelationshipType::new("owns"), 1);
///
/// index.insert(&edge);
///
/// // Find all entities that point to target
/// let incoming = index.get_incoming(target);
/// assert_eq!(incoming.len(), 1);
/// assert_eq!(incoming[0].source, source);
/// ```
pub struct ReverseAdjacencyIndex {
    /// Map from target entity to its adjacency list.
    index: RwLock<HashMap<Uuid, ReverseAdjacencyList>>,
    /// Total edge count.
    edge_count: RwLock<usize>,
}

impl ReverseAdjacencyIndex {
    /// Create a new empty reverse adjacency index.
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
        let entry = ReverseEdgeEntry::from_edge(edge);
        let mut index = self.index.write();
        index.entry(edge.target).or_default().insert(entry);
        *self.edge_count.write() += 1;
    }

    /// Insert an edge entry directly (without full Edge).
    pub fn insert_entry(&self, target: Uuid, entry: ReverseEdgeEntry) {
        let mut index = self.index.write();
        index.entry(target).or_default().insert(entry);
        *self.edge_count.write() += 1;
    }

    /// Insert multiple edges in batch.
    ///
    /// More efficient than individual inserts as it acquires the lock once.
    pub fn insert_batch(&self, edges: &[Edge]) {
        let mut index = self.index.write();
        let mut count = self.edge_count.write();
        for edge in edges {
            let entry = ReverseEdgeEntry::from_edge(edge);
            index.entry(edge.target).or_default().insert(entry);
            *count += 1;
        }
    }

    /// Remove an edge from the index.
    ///
    /// Returns true if the edge was found and removed.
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

    /// Get all incoming edges for an entity.
    pub fn get_incoming(&self, target: Uuid) -> Vec<ReverseEdgeEntry> {
        let index = self.index.read();
        index
            .get(&target)
            .map(|adj| adj.all().to_vec())
            .unwrap_or_default()
    }

    /// Get incoming edges filtered by relationship type.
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

    /// Create an iterator over incoming edges.
    pub fn iter_incoming(&self, target: Uuid) -> IncomingEdgeIterator {
        let entries = self.get_incoming(target);
        IncomingEdgeIterator {
            entries,
            position: 0,
        }
    }

    /// Create an iterator over incoming edges of a specific type.
    pub fn iter_incoming_by_type(
        &self,
        target: Uuid,
        relationship_type: &str,
    ) -> IncomingEdgeIterator {
        let entries = self.get_incoming_by_type(target, relationship_type);
        IncomingEdgeIterator {
            entries,
            position: 0,
        }
    }

    /// Get the count of incoming edges for an entity.
    pub fn incoming_count(&self, target: Uuid) -> usize {
        let index = self.index.read();
        index.get(&target).map(|adj| adj.len()).unwrap_or(0)
    }

    /// Get the count of incoming edges of a specific type for an entity.
    pub fn incoming_count_by_type(&self, target: Uuid, relationship_type: &str) -> usize {
        let index = self.index.read();
        index
            .get(&target)
            .map(|adj| adj.count_by_type(relationship_type))
            .unwrap_or(0)
    }

    /// Check if an entity has any incoming edges.
    pub fn has_incoming(&self, target: Uuid) -> bool {
        let index = self.index.read();
        index
            .get(&target)
            .map(|adj| !adj.is_empty())
            .unwrap_or(false)
    }

    /// Check if a specific edge exists in the index.
    pub fn has_edge(&self, target: Uuid, edge_id: EdgeId) -> bool {
        let index = self.index.read();
        index
            .get(&target)
            .map(|adj| adj.all().iter().any(|e| e.edge_id == edge_id))
            .unwrap_or(false)
    }

    /// Check if an edge exists from a source to this target.
    pub fn has_edge_from(&self, target: Uuid, source: Uuid) -> bool {
        let index = self.index.read();
        index
            .get(&target)
            .map(|adj| adj.has_edge_from(source))
            .unwrap_or(false)
    }

    /// Check if an edge exists from a source to this target with a specific type.
    pub fn has_edge_from_with_type(
        &self,
        target: Uuid,
        source: Uuid,
        relationship_type: &str,
    ) -> bool {
        let index = self.index.read();
        index
            .get(&target)
            .map(|adj| adj.has_edge_from_with_type(source, relationship_type))
            .unwrap_or(false)
    }

    /// Get all sources that have edges to the given target.
    pub fn get_sources(&self, target: Uuid) -> Vec<Uuid> {
        let index = self.index.read();
        index
            .get(&target)
            .map(|adj| adj.all().iter().map(|e| e.source).collect())
            .unwrap_or_default()
    }

    /// Check if the index contains a specific entity as a target.
    pub fn contains_entity(&self, target: Uuid) -> bool {
        self.index.read().contains_key(&target)
    }

    /// Get total number of edges in the index.
    pub fn total_edges(&self) -> usize {
        *self.edge_count.read()
    }

    /// Get number of entities with incoming edges.
    pub fn entity_count(&self) -> usize {
        self.index.read().len()
    }

    /// Clear the entire index.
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

impl std::fmt::Debug for ReverseAdjacencyIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let index = self.index.read();
        f.debug_struct("ReverseAdjacencyIndex")
            .field("entity_count", &index.len())
            .field("total_edges", &*self.edge_count.read())
            .finish()
    }
}

/// Iterator over incoming edges.
///
/// Implements `ExactSizeIterator` for efficient size queries.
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

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.entries.len() - self.position;
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for IncomingEdgeIterator {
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

    // ReverseEdgeEntry tests
    #[test]
    fn test_reverse_edge_entry_new() {
        let edge_id = EdgeId::new();
        let source = Uuid::new_v4();
        let entry = ReverseEdgeEntry::new(edge_id, source, "owns");

        assert_eq!(entry.edge_id, edge_id);
        assert_eq!(entry.source, source);
        assert_eq!(entry.relationship_type, "owns");
    }

    #[test]
    fn test_reverse_edge_entry_from_edge() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = create_test_edge(source, target, "parent_of");

        let entry = ReverseEdgeEntry::from_edge(&edge);
        assert_eq!(entry.edge_id, edge.id);
        assert_eq!(entry.source, source);
        assert_eq!(entry.relationship_type, "parent_of");
    }

    #[test]
    fn test_reverse_edge_entry_ordering() {
        let source1 = Uuid::from_u128(1);
        let source2 = Uuid::from_u128(2);
        let edge_id1 = EdgeId::from_uuid(Uuid::from_u128(1));
        let edge_id2 = EdgeId::from_uuid(Uuid::from_u128(2));

        let entry1 = ReverseEdgeEntry::new(edge_id1, source1, "a");
        let entry2 = ReverseEdgeEntry::new(edge_id2, source2, "a");
        let entry3 = ReverseEdgeEntry::new(edge_id1, source1, "b");

        assert!(entry1 < entry2);
        assert!(entry1 < entry3);
    }

    // ReverseAdjacencyList tests
    #[test]
    fn test_adjacency_list_insert() {
        let mut list = ReverseAdjacencyList::new();
        let source = Uuid::new_v4();
        let edge_id = EdgeId::new();
        let entry = ReverseEdgeEntry::new(edge_id, source, "owns");

        list.insert(entry.clone());
        assert_eq!(list.len(), 1);
        assert_eq!(list.all()[0], entry);
    }

    #[test]
    fn test_adjacency_list_insert_maintains_order() {
        let mut list = ReverseAdjacencyList::new();
        let source1 = Uuid::from_u128(1);
        let source2 = Uuid::from_u128(2);
        let source3 = Uuid::from_u128(3);

        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source3, "owns"));
        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source1, "owns"));
        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source2, "owns"));

        let sources: Vec<_> = list.all().iter().map(|e| e.source).collect();
        assert_eq!(sources, vec![source1, source2, source3]);
    }

    #[test]
    fn test_adjacency_list_remove() {
        let mut list = ReverseAdjacencyList::new();
        let source = Uuid::new_v4();
        let edge_id = EdgeId::new();
        let entry = ReverseEdgeEntry::new(edge_id, source, "owns");

        list.insert(entry);
        assert_eq!(list.len(), 1);

        let removed = list.remove(edge_id);
        assert!(removed.is_some());
        assert_eq!(list.len(), 0);
    }

    #[test]
    fn test_adjacency_list_remove_not_found() {
        let mut list = ReverseAdjacencyList::new();
        let removed = list.remove(EdgeId::new());
        assert!(removed.is_none());
    }

    #[test]
    fn test_adjacency_list_by_type() {
        let mut list = ReverseAdjacencyList::new();
        let source = Uuid::new_v4();

        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source, "owns"));
        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source, "owns"));
        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source, "manages"));

        let owns: Vec<_> = list.by_type("owns").collect();
        assert_eq!(owns.len(), 2);

        let manages: Vec<_> = list.by_type("manages").collect();
        assert_eq!(manages.len(), 1);
    }

    #[test]
    fn test_adjacency_list_edges_from() {
        let mut list = ReverseAdjacencyList::new();
        let source1 = Uuid::new_v4();
        let source2 = Uuid::new_v4();

        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source1, "owns"));
        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source1, "manages"));
        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source2, "owns"));

        let from_source1: Vec<_> = list.edges_from(source1).collect();
        assert_eq!(from_source1.len(), 2);

        let from_source2: Vec<_> = list.edges_from(source2).collect();
        assert_eq!(from_source2.len(), 1);
    }

    #[test]
    fn test_adjacency_list_has_edge_from() {
        let mut list = ReverseAdjacencyList::new();
        let source = Uuid::new_v4();
        let other = Uuid::new_v4();

        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source, "owns"));

        assert!(list.has_edge_from(source));
        assert!(!list.has_edge_from(other));
    }

    #[test]
    fn test_adjacency_list_has_edge_from_with_type() {
        let mut list = ReverseAdjacencyList::new();
        let source = Uuid::new_v4();

        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source, "owns"));

        assert!(list.has_edge_from_with_type(source, "owns"));
        assert!(!list.has_edge_from_with_type(source, "manages"));
    }

    #[test]
    fn test_adjacency_list_type_counts() {
        let mut list = ReverseAdjacencyList::new();
        let source = Uuid::new_v4();

        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source, "owns"));
        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source, "owns"));
        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source, "manages"));

        assert_eq!(list.count_by_type("owns"), 2);
        assert_eq!(list.count_by_type("manages"), 1);
        assert_eq!(list.count_by_type("other"), 0);
    }

    #[test]
    fn test_adjacency_list_relationship_types() {
        let mut list = ReverseAdjacencyList::new();
        let source = Uuid::new_v4();

        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source, "owns"));
        list.insert(ReverseEdgeEntry::new(EdgeId::new(), source, "manages"));

        let types: Vec<_> = list.relationship_types().collect();
        assert_eq!(types.len(), 2);
        assert!(types.contains(&"owns"));
        assert!(types.contains(&"manages"));
    }

    // ReverseAdjacencyIndex tests
    #[test]
    fn test_index_new() {
        let index = ReverseAdjacencyIndex::new();
        assert_eq!(index.total_edges(), 0);
        assert_eq!(index.entity_count(), 0);
    }

    #[test]
    fn test_index_with_capacity() {
        let index = ReverseAdjacencyIndex::with_capacity(100);
        assert_eq!(index.total_edges(), 0);
    }

    #[test]
    fn test_index_insert() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = create_test_edge(source, target, "owns");

        index.insert(&edge);
        assert_eq!(index.total_edges(), 1);
        assert_eq!(index.entity_count(), 1);
    }

    #[test]
    fn test_index_insert_entry() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let entry = ReverseEdgeEntry::new(EdgeId::new(), source, "owns");

        index.insert_entry(target, entry);
        assert_eq!(index.total_edges(), 1);
    }

    #[test]
    fn test_index_insert_batch() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target1 = Uuid::new_v4();
        let target2 = Uuid::new_v4();

        let edges = vec![
            create_test_edge(source, target1, "owns"),
            create_test_edge(source, target2, "owns"),
        ];

        index.insert_batch(&edges);
        assert_eq!(index.total_edges(), 2);
        assert_eq!(index.entity_count(), 2);
    }

    #[test]
    fn test_index_remove() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = create_test_edge(source, target, "owns");

        index.insert(&edge);
        assert_eq!(index.total_edges(), 1);

        let removed = index.remove(target, edge.id);
        assert!(removed);
        assert_eq!(index.total_edges(), 0);
    }

    #[test]
    fn test_index_remove_not_found() {
        let index = ReverseAdjacencyIndex::new();
        let removed = index.remove(Uuid::new_v4(), EdgeId::new());
        assert!(!removed);
    }

    #[test]
    fn test_index_remove_wrong_target() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let wrong_target = Uuid::new_v4();
        let edge = create_test_edge(source, target, "owns");

        index.insert(&edge);
        let removed = index.remove(wrong_target, edge.id);
        assert!(!removed);
        assert_eq!(index.total_edges(), 1);
    }

    #[test]
    fn test_index_get_incoming() {
        let index = ReverseAdjacencyIndex::new();
        let source1 = Uuid::new_v4();
        let source2 = Uuid::new_v4();
        let target = Uuid::new_v4();

        index.insert(&create_test_edge(source1, target, "owns"));
        index.insert(&create_test_edge(source2, target, "manages"));

        let incoming = index.get_incoming(target);
        assert_eq!(incoming.len(), 2);
    }

    #[test]
    fn test_index_get_incoming_empty() {
        let index = ReverseAdjacencyIndex::new();
        let incoming = index.get_incoming(Uuid::new_v4());
        assert!(incoming.is_empty());
    }

    #[test]
    fn test_index_get_incoming_by_type() {
        let index = ReverseAdjacencyIndex::new();
        let source1 = Uuid::new_v4();
        let source2 = Uuid::new_v4();
        let target = Uuid::new_v4();

        index.insert(&create_test_edge(source1, target, "owns"));
        index.insert(&create_test_edge(source2, target, "manages"));

        let owns = index.get_incoming_by_type(target, "owns");
        assert_eq!(owns.len(), 1);
        assert_eq!(owns[0].source, source1);
    }

    #[test]
    fn test_index_iter_incoming() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        index.insert(&create_test_edge(source, target, "owns"));
        index.insert(&create_test_edge(Uuid::new_v4(), target, "manages"));

        let iter = index.iter_incoming(target);
        assert_eq!(iter.len(), 2);

        let entries: Vec<_> = iter.collect();
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn test_index_iter_incoming_by_type() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        index.insert(&create_test_edge(source, target, "owns"));
        index.insert(&create_test_edge(Uuid::new_v4(), target, "manages"));

        let iter = index.iter_incoming_by_type(target, "owns");
        assert_eq!(iter.len(), 1);
    }

    #[test]
    fn test_index_incoming_count() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        index.insert(&create_test_edge(source, target, "owns"));
        index.insert(&create_test_edge(Uuid::new_v4(), target, "manages"));

        assert_eq!(index.incoming_count(target), 2);
        assert_eq!(index.incoming_count(Uuid::new_v4()), 0);
    }

    #[test]
    fn test_index_incoming_count_by_type() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        index.insert(&create_test_edge(source, target, "owns"));
        index.insert(&create_test_edge(Uuid::new_v4(), target, "owns"));
        index.insert(&create_test_edge(Uuid::new_v4(), target, "manages"));

        assert_eq!(index.incoming_count_by_type(target, "owns"), 2);
        assert_eq!(index.incoming_count_by_type(target, "manages"), 1);
    }

    #[test]
    fn test_index_has_incoming() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        assert!(!index.has_incoming(target));

        index.insert(&create_test_edge(source, target, "owns"));
        assert!(index.has_incoming(target));
    }

    #[test]
    fn test_index_has_edge() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = create_test_edge(source, target, "owns");

        index.insert(&edge);
        assert!(index.has_edge(target, edge.id));
        assert!(!index.has_edge(target, EdgeId::new()));
    }

    #[test]
    fn test_index_has_edge_from() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let other = Uuid::new_v4();

        index.insert(&create_test_edge(source, target, "owns"));

        assert!(index.has_edge_from(target, source));
        assert!(!index.has_edge_from(target, other));
    }

    #[test]
    fn test_index_has_edge_from_with_type() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        index.insert(&create_test_edge(source, target, "owns"));

        assert!(index.has_edge_from_with_type(target, source, "owns"));
        assert!(!index.has_edge_from_with_type(target, source, "manages"));
    }

    #[test]
    fn test_index_get_sources() {
        let index = ReverseAdjacencyIndex::new();
        let source1 = Uuid::new_v4();
        let source2 = Uuid::new_v4();
        let target = Uuid::new_v4();

        index.insert(&create_test_edge(source1, target, "owns"));
        index.insert(&create_test_edge(source2, target, "manages"));

        let sources = index.get_sources(target);
        assert_eq!(sources.len(), 2);
        assert!(sources.contains(&source1));
        assert!(sources.contains(&source2));
    }

    #[test]
    fn test_index_contains_entity() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        assert!(!index.contains_entity(target));

        index.insert(&create_test_edge(source, target, "owns"));
        assert!(index.contains_entity(target));
    }

    #[test]
    fn test_index_clear() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        index.insert(&create_test_edge(source, target, "owns"));
        assert_eq!(index.total_edges(), 1);

        index.clear();
        assert_eq!(index.total_edges(), 0);
        assert_eq!(index.entity_count(), 0);
    }

    #[test]
    fn test_index_debug() {
        let index = ReverseAdjacencyIndex::new();
        let debug_str = format!("{:?}", index);
        assert!(debug_str.contains("ReverseAdjacencyIndex"));
    }

    #[test]
    fn test_multiple_targets() {
        let index = ReverseAdjacencyIndex::new();
        let source = Uuid::new_v4();
        let target1 = Uuid::new_v4();
        let target2 = Uuid::new_v4();

        index.insert(&create_test_edge(source, target1, "owns"));
        index.insert(&create_test_edge(source, target2, "manages"));

        assert_eq!(index.entity_count(), 2);
        assert_eq!(index.incoming_count(target1), 1);
        assert_eq!(index.incoming_count(target2), 1);
    }

    #[test]
    fn test_concurrent_reads() {
        use std::sync::Arc;
        use std::thread;

        let index = Arc::new(ReverseAdjacencyIndex::new());
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        index.insert(&create_test_edge(source, target, "owns"));

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let index = Arc::clone(&index);
                thread::spawn(move || {
                    for _ in 0..100 {
                        let _ = index.get_incoming(target);
                        let _ = index.has_edge_from(target, source);
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().unwrap();
        }
    }

    #[test]
    fn test_iterator_exact_size() {
        let index = ReverseAdjacencyIndex::new();
        let target = Uuid::new_v4();

        index.insert(&create_test_edge(Uuid::new_v4(), target, "owns"));
        index.insert(&create_test_edge(Uuid::new_v4(), target, "manages"));

        let mut iter = index.iter_incoming(target);
        assert_eq!(iter.len(), 2);

        iter.next();
        assert_eq!(iter.len(), 1);

        iter.next();
        assert_eq!(iter.len(), 0);
    }
}
