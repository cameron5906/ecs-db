//! RelationshipManager trait and related types.
//!
//! This module defines the high-level interface for managing relationships
//! between entities. The trait abstracts the underlying storage implementation
//! and provides a clean API for relationship operations.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use uuid::Uuid;

use super::{CreateEdgeRequest, Edge, EdgeId, EdgeStorageError, RelationshipType};

/// Direction for relationship queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RelationshipDirection {
    /// Outgoing relationships (entity is source).
    Outgoing,
    /// Incoming relationships (entity is target).
    Incoming,
    /// Both directions.
    #[default]
    Both,
}

impl RelationshipDirection {
    /// Check if this direction includes outgoing.
    pub fn includes_outgoing(&self) -> bool {
        matches!(self, Self::Outgoing | Self::Both)
    }

    /// Check if this direction includes incoming.
    pub fn includes_incoming(&self) -> bool {
        matches!(self, Self::Incoming | Self::Both)
    }
}

impl std::fmt::Display for RelationshipDirection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Outgoing => write!(f, "outgoing"),
            Self::Incoming => write!(f, "incoming"),
            Self::Both => write!(f, "both"),
        }
    }
}

/// Filter criteria for relationship queries.
#[derive(Debug, Clone, Default)]
pub struct RelationshipFilter {
    /// Filter by relationship type name.
    pub relationship_type: Option<String>,
    /// Filter by source entity.
    pub source: Option<Uuid>,
    /// Filter by target entity.
    pub target: Option<Uuid>,
    /// Include deleted relationships.
    pub include_deleted: bool,
    /// Maximum results to return.
    pub limit: Option<usize>,
    /// Offset for pagination.
    pub offset: usize,
}

impl RelationshipFilter {
    /// Create a new empty filter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Filter by relationship type.
    pub fn with_type(mut self, relationship_type: impl Into<String>) -> Self {
        self.relationship_type = Some(relationship_type.into());
        self
    }

    /// Filter by source entity.
    pub fn with_source(mut self, source: Uuid) -> Self {
        self.source = Some(source);
        self
    }

    /// Filter by target entity.
    pub fn with_target(mut self, target: Uuid) -> Self {
        self.target = Some(target);
        self
    }

    /// Set maximum number of results.
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Set offset for pagination.
    pub fn with_offset(mut self, offset: usize) -> Self {
        self.offset = offset;
        self
    }

    /// Include deleted relationships in results.
    pub fn include_deleted(mut self) -> Self {
        self.include_deleted = true;
        self
    }

    /// Check if filter matches an edge.
    pub fn matches(&self, edge: &Edge) -> bool {
        if let Some(ref rel_type) = self.relationship_type {
            if edge.relationship_type.name != *rel_type {
                return false;
            }
        }
        if let Some(source) = self.source {
            if edge.source != source {
                return false;
            }
        }
        if let Some(target) = self.target {
            if edge.target != target {
                return false;
            }
        }
        if !self.include_deleted && edge.metadata.deleted {
            return false;
        }
        true
    }

    /// Apply pagination to results.
    pub fn apply_pagination<T>(&self, items: Vec<T>) -> Vec<T> {
        let offset_items: Vec<T> = items.into_iter().skip(self.offset).collect();
        if let Some(limit) = self.limit {
            offset_items.into_iter().take(limit).collect()
        } else {
            offset_items
        }
    }
}

/// Statistics about relationships.
#[derive(Debug, Clone, Default)]
pub struct RelationshipStats {
    /// Total number of relationships.
    pub total_count: usize,
    /// Number of relationships by type.
    pub count_by_type: HashMap<String, usize>,
    /// Number of entities with outgoing relationships.
    pub entities_with_outgoing: usize,
    /// Number of entities with incoming relationships.
    pub entities_with_incoming: usize,
}

impl RelationshipStats {
    /// Create empty stats.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get count for a specific relationship type.
    pub fn type_count(&self, rel_type: &str) -> usize {
        self.count_by_type.get(rel_type).copied().unwrap_or(0)
    }

    /// Get all relationship types.
    pub fn relationship_types(&self) -> impl Iterator<Item = &str> {
        self.count_by_type.keys().map(|s| s.as_str())
    }
}

/// Result type for relationship operations.
pub type RelationshipResult<T> = Result<T, EdgeStorageError>;

/// Async result type alias for boxed futures.
pub type AsyncRelationshipResult<'a, T> =
    Pin<Box<dyn Future<Output = RelationshipResult<T>> + Send + 'a>>;

/// Core trait for managing entity relationships.
///
/// This trait provides a high-level interface for managing relationships
/// between entities, abstracting the underlying storage implementation.
///
/// # Implementation
///
/// Implementations should ensure:
/// - Thread-safety (Send + Sync)
/// - Consistent error handling
/// - Index maintenance for efficient queries
///
/// # Example
///
/// ```ignore
/// use ecsdb_core::edge::{RelationshipManager, RelationshipDirection};
/// use uuid::Uuid;
///
/// fn use_manager<M: RelationshipManager>(manager: &M) {
///     let entity = Uuid::new_v4();
///
///     // Get all relationships
///     let edges = manager.get_relationships(
///         entity,
///         RelationshipDirection::Both,
///         Default::default(),
///     ).unwrap();
///
///     // Check relationship count
///     let count = manager.count_relationships(
///         entity,
///         RelationshipDirection::Outgoing,
///         Some("owns"),
///     );
/// }
/// ```
pub trait RelationshipManager: Send + Sync {
    /// Create a new relationship between entities.
    fn create_relationship(
        &self,
        source: Uuid,
        target: Uuid,
        relationship_type: RelationshipType,
        payload: Option<Vec<u8>>,
        txn_id: u64,
    ) -> RelationshipResult<Edge>;

    /// Create multiple relationships in a batch.
    fn create_relationships_batch(
        &self,
        requests: Vec<CreateEdgeRequest>,
        txn_id: u64,
    ) -> Vec<RelationshipResult<Edge>>;

    /// Get a relationship by its ID.
    fn get_relationship(&self, edge_id: EdgeId) -> RelationshipResult<Edge>;

    /// Get relationships for an entity in a specific direction.
    fn get_relationships(
        &self,
        entity: Uuid,
        direction: RelationshipDirection,
        filter: RelationshipFilter,
    ) -> RelationshipResult<Vec<Edge>>;

    /// Get all neighbors of an entity in a specific direction.
    fn get_neighbors(
        &self,
        entity: Uuid,
        direction: RelationshipDirection,
        relationship_type: Option<&str>,
    ) -> RelationshipResult<Vec<Uuid>>;

    /// Check if a relationship exists between two entities.
    fn has_relationship(
        &self,
        source: Uuid,
        target: Uuid,
        relationship_type: Option<&str>,
    ) -> bool;

    /// Get a specific relationship between two entities.
    fn get_relationship_between(
        &self,
        source: Uuid,
        target: Uuid,
        relationship_type: Option<&str>,
    ) -> RelationshipResult<Option<Edge>>;

    /// Update a relationship's payload.
    fn update_relationship(
        &self,
        edge_id: EdgeId,
        payload: Option<Vec<u8>>,
        txn_id: u64,
    ) -> RelationshipResult<Edge>;

    /// Delete a relationship (soft delete).
    fn delete_relationship(&self, edge_id: EdgeId, txn_id: u64) -> RelationshipResult<()>;

    /// Delete all relationships for an entity.
    fn delete_relationships_for_entity(
        &self,
        entity: Uuid,
        direction: RelationshipDirection,
        txn_id: u64,
    ) -> RelationshipResult<usize>;

    /// Count relationships for an entity.
    fn count_relationships(
        &self,
        entity: Uuid,
        direction: RelationshipDirection,
        relationship_type: Option<&str>,
    ) -> usize;

    /// Get relationship statistics.
    fn get_stats(&self) -> RelationshipStats;

    /// Check if an entity has any relationships.
    fn has_any_relationships(&self, entity: Uuid) -> bool;
}

/// Async version of RelationshipManager for async runtimes.
pub trait AsyncRelationshipManager: Send + Sync {
    /// Create a new relationship between entities.
    fn create_relationship<'a>(
        &'a self,
        source: Uuid,
        target: Uuid,
        relationship_type: RelationshipType,
        payload: Option<Vec<u8>>,
        txn_id: u64,
    ) -> AsyncRelationshipResult<'a, Edge>;

    /// Get a relationship by its ID.
    fn get_relationship<'a>(&'a self, edge_id: EdgeId) -> AsyncRelationshipResult<'a, Edge>;

    /// Get relationships for an entity in a specific direction.
    fn get_relationships<'a>(
        &'a self,
        entity: Uuid,
        direction: RelationshipDirection,
        filter: RelationshipFilter,
    ) -> AsyncRelationshipResult<'a, Vec<Edge>>;

    /// Delete a relationship.
    fn delete_relationship<'a>(
        &'a self,
        edge_id: EdgeId,
        txn_id: u64,
    ) -> AsyncRelationshipResult<'a, ()>;
}

/// Extension trait for convenience methods.
///
/// This trait provides common patterns built on top of the core
/// `RelationshipManager` methods.
pub trait RelationshipManagerExt: RelationshipManager {
    /// Create a simple relationship without payload.
    fn link(
        &self,
        source: Uuid,
        target: Uuid,
        relationship_type: &str,
        txn_id: u64,
    ) -> RelationshipResult<Edge> {
        self.create_relationship(
            source,
            target,
            RelationshipType::new(relationship_type),
            None,
            txn_id,
        )
    }

    /// Remove a relationship by source, target, and type.
    fn unlink(
        &self,
        source: Uuid,
        target: Uuid,
        relationship_type: &str,
        txn_id: u64,
    ) -> RelationshipResult<()> {
        if let Ok(Some(edge)) =
            self.get_relationship_between(source, target, Some(relationship_type))
        {
            self.delete_relationship(edge.id, txn_id)
        } else {
            Err(EdgeStorageError::NotFound(EdgeId::new()))
        }
    }

    /// Get all children (outgoing relationship targets).
    fn get_children(&self, entity: Uuid) -> RelationshipResult<Vec<Uuid>> {
        self.get_neighbors(entity, RelationshipDirection::Outgoing, None)
    }

    /// Get children of a specific relationship type.
    fn get_children_by_type(
        &self,
        entity: Uuid,
        relationship_type: &str,
    ) -> RelationshipResult<Vec<Uuid>> {
        self.get_neighbors(entity, RelationshipDirection::Outgoing, Some(relationship_type))
    }

    /// Get all parents (incoming relationship sources).
    fn get_parents(&self, entity: Uuid) -> RelationshipResult<Vec<Uuid>> {
        self.get_neighbors(entity, RelationshipDirection::Incoming, None)
    }

    /// Get parents of a specific relationship type.
    fn get_parents_by_type(
        &self,
        entity: Uuid,
        relationship_type: &str,
    ) -> RelationshipResult<Vec<Uuid>> {
        self.get_neighbors(entity, RelationshipDirection::Incoming, Some(relationship_type))
    }

    /// Check if source is a parent of target (has outgoing edge).
    fn is_parent_of(&self, source: Uuid, target: Uuid) -> bool {
        self.has_relationship(source, target, None)
    }

    /// Check if source is a parent of target with specific type.
    fn is_parent_of_with_type(&self, source: Uuid, target: Uuid, relationship_type: &str) -> bool {
        self.has_relationship(source, target, Some(relationship_type))
    }

    /// Check if target is a child of source (has incoming edge).
    fn is_child_of(&self, child: Uuid, parent: Uuid) -> bool {
        self.has_relationship(parent, child, None)
    }

    /// Get degree (total number of relationships) for an entity.
    fn degree(&self, entity: Uuid) -> usize {
        self.count_relationships(entity, RelationshipDirection::Both, None)
    }

    /// Get out-degree (outgoing relationships) for an entity.
    fn out_degree(&self, entity: Uuid) -> usize {
        self.count_relationships(entity, RelationshipDirection::Outgoing, None)
    }

    /// Get in-degree (incoming relationships) for an entity.
    fn in_degree(&self, entity: Uuid) -> usize {
        self.count_relationships(entity, RelationshipDirection::Incoming, None)
    }

    /// Check if entity is a leaf node (no outgoing relationships).
    fn is_leaf(&self, entity: Uuid) -> bool {
        self.out_degree(entity) == 0
    }

    /// Check if entity is a root node (no incoming relationships).
    fn is_root(&self, entity: Uuid) -> bool {
        self.in_degree(entity) == 0
    }

    /// Check if entity is isolated (no relationships).
    fn is_isolated(&self, entity: Uuid) -> bool {
        !self.has_any_relationships(entity)
    }
}

/// Blanket implementation of RelationshipManagerExt for all RelationshipManager implementors.
impl<T: RelationshipManager> RelationshipManagerExt for T {}

#[cfg(test)]
mod tests {
    use super::*;

    // RelationshipDirection tests
    #[test]
    fn test_direction_includes() {
        assert!(RelationshipDirection::Outgoing.includes_outgoing());
        assert!(!RelationshipDirection::Outgoing.includes_incoming());

        assert!(!RelationshipDirection::Incoming.includes_outgoing());
        assert!(RelationshipDirection::Incoming.includes_incoming());

        assert!(RelationshipDirection::Both.includes_outgoing());
        assert!(RelationshipDirection::Both.includes_incoming());
    }

    #[test]
    fn test_direction_display() {
        assert_eq!(format!("{}", RelationshipDirection::Outgoing), "outgoing");
        assert_eq!(format!("{}", RelationshipDirection::Incoming), "incoming");
        assert_eq!(format!("{}", RelationshipDirection::Both), "both");
    }

    #[test]
    fn test_direction_default() {
        assert_eq!(RelationshipDirection::default(), RelationshipDirection::Both);
    }

    // RelationshipFilter tests
    #[test]
    fn test_filter_new() {
        let filter = RelationshipFilter::new();
        assert!(filter.relationship_type.is_none());
        assert!(filter.source.is_none());
        assert!(filter.target.is_none());
        assert!(!filter.include_deleted);
        assert!(filter.limit.is_none());
        assert_eq!(filter.offset, 0);
    }

    #[test]
    fn test_filter_builder() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let filter = RelationshipFilter::new()
            .with_type("owns")
            .with_source(source)
            .with_target(target)
            .with_limit(10)
            .with_offset(5)
            .include_deleted();

        assert_eq!(filter.relationship_type, Some("owns".to_string()));
        assert_eq!(filter.source, Some(source));
        assert_eq!(filter.target, Some(target));
        assert_eq!(filter.limit, Some(10));
        assert_eq!(filter.offset, 5);
        assert!(filter.include_deleted);
    }

    #[test]
    fn test_filter_matches_type() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = Edge::new(source, target, RelationshipType::new("owns"), 1);

        let filter = RelationshipFilter::new().with_type("owns");
        assert!(filter.matches(&edge));

        let filter = RelationshipFilter::new().with_type("manages");
        assert!(!filter.matches(&edge));
    }

    #[test]
    fn test_filter_matches_source() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = Edge::new(source, target, RelationshipType::new("owns"), 1);

        let filter = RelationshipFilter::new().with_source(source);
        assert!(filter.matches(&edge));

        let filter = RelationshipFilter::new().with_source(Uuid::new_v4());
        assert!(!filter.matches(&edge));
    }

    #[test]
    fn test_filter_matches_target() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = Edge::new(source, target, RelationshipType::new("owns"), 1);

        let filter = RelationshipFilter::new().with_target(target);
        assert!(filter.matches(&edge));

        let filter = RelationshipFilter::new().with_target(Uuid::new_v4());
        assert!(!filter.matches(&edge));
    }

    #[test]
    fn test_filter_matches_deleted() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let mut edge = Edge::new(source, target, RelationshipType::new("owns"), 1);
        edge.metadata.mark_deleted(2);

        let filter = RelationshipFilter::new();
        assert!(!filter.matches(&edge));

        let filter = RelationshipFilter::new().include_deleted();
        assert!(filter.matches(&edge));
    }

    #[test]
    fn test_filter_pagination() {
        let items: Vec<i32> = (0..20).collect();

        let filter = RelationshipFilter::new().with_offset(5).with_limit(10);
        let result = filter.apply_pagination(items);
        assert_eq!(result.len(), 10);
        assert_eq!(result[0], 5);
        assert_eq!(result[9], 14);
    }

    #[test]
    fn test_filter_pagination_offset_only() {
        let items: Vec<i32> = (0..20).collect();

        let filter = RelationshipFilter::new().with_offset(15);
        let result = filter.apply_pagination(items);
        assert_eq!(result.len(), 5);
        assert_eq!(result[0], 15);
    }

    #[test]
    fn test_filter_pagination_limit_only() {
        let items: Vec<i32> = (0..20).collect();

        let filter = RelationshipFilter::new().with_limit(5);
        let result = filter.apply_pagination(items);
        assert_eq!(result.len(), 5);
        assert_eq!(result[0], 0);
    }

    // RelationshipStats tests
    #[test]
    fn test_stats_new() {
        let stats = RelationshipStats::new();
        assert_eq!(stats.total_count, 0);
        assert!(stats.count_by_type.is_empty());
    }

    #[test]
    fn test_stats_type_count() {
        let mut stats = RelationshipStats::new();
        stats.count_by_type.insert("owns".to_string(), 5);
        stats.count_by_type.insert("manages".to_string(), 3);

        assert_eq!(stats.type_count("owns"), 5);
        assert_eq!(stats.type_count("manages"), 3);
        assert_eq!(stats.type_count("unknown"), 0);
    }

    #[test]
    fn test_stats_relationship_types() {
        let mut stats = RelationshipStats::new();
        stats.count_by_type.insert("owns".to_string(), 5);
        stats.count_by_type.insert("manages".to_string(), 3);

        let types: Vec<&str> = stats.relationship_types().collect();
        assert_eq!(types.len(), 2);
        assert!(types.contains(&"owns"));
        assert!(types.contains(&"manages"));
    }
}
