# TICKET-13-006: RelationshipManager Trait

## Metadata
- **Sprint:** 13
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-13-001, TICKET-13-005
- **Blocks:** TICKET-13-007, TICKET-13-008, TICKET-13-011

## Description
Define the `RelationshipManager` trait that provides a high-level interface for managing relationships between entities. This trait abstracts the underlying storage implementation and provides a clean API for relationship operations, making it possible to swap implementations or add decorators for features like caching, logging, or metrics.

## Acceptance Criteria
- [ ] `RelationshipManager` trait with complete CRUD operations
- [ ] Async-ready method signatures
- [ ] Type-safe relationship handling
- [ ] Support for relationship metadata queries
- [ ] Batch operation support
- [ ] Clear error handling contract
- [ ] Default implementation for common patterns

## Technical Details

### Data Structures
```rust
use std::future::Future;
use std::pin::Pin;
use uuid::Uuid;

use crate::edge::{
    Edge, EdgeId, EdgeStorageError, RelationshipType,
    CreateEdgeRequest, UpdateEdgeRequest, EdgeQueryOptions,
};

/// Direction for relationship queries
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelationshipDirection {
    /// Outgoing relationships (entity is source)
    Outgoing,
    /// Incoming relationships (entity is target)
    Incoming,
    /// Both directions
    Both,
}

/// Filter criteria for relationship queries
#[derive(Debug, Clone, Default)]
pub struct RelationshipFilter {
    /// Filter by relationship type name
    pub relationship_type: Option<String>,
    /// Filter by source entity
    pub source: Option<Uuid>,
    /// Filter by target entity
    pub target: Option<Uuid>,
    /// Include deleted relationships
    pub include_deleted: bool,
    /// Maximum results to return
    pub limit: Option<usize>,
    /// Offset for pagination
    pub offset: usize,
}

impl RelationshipFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_type(mut self, relationship_type: impl Into<String>) -> Self {
        self.relationship_type = Some(relationship_type.into());
        self
    }

    pub fn with_source(mut self, source: Uuid) -> Self {
        self.source = Some(source);
        self
    }

    pub fn with_target(mut self, target: Uuid) -> Self {
        self.target = Some(target);
        self
    }

    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    pub fn with_offset(mut self, offset: usize) -> Self {
        self.offset = offset;
        self
    }

    pub fn include_deleted(mut self) -> Self {
        self.include_deleted = true;
        self
    }
}

/// Statistics about relationships
#[derive(Debug, Clone, Default)]
pub struct RelationshipStats {
    /// Total number of relationships
    pub total_count: usize,
    /// Number of relationships by type
    pub count_by_type: std::collections::HashMap<String, usize>,
    /// Number of entities with outgoing relationships
    pub entities_with_outgoing: usize,
    /// Number of entities with incoming relationships
    pub entities_with_incoming: usize,
}

/// Result type for relationship operations
pub type RelationshipResult<T> = Result<T, EdgeStorageError>;

/// Async result type alias for boxed futures
pub type AsyncRelationshipResult<'a, T> =
    Pin<Box<dyn Future<Output = RelationshipResult<T>> + Send + 'a>>;

/// Core trait for managing entity relationships
pub trait RelationshipManager: Send + Sync {
    /// Create a new relationship between entities
    fn create_relationship(
        &self,
        source: Uuid,
        target: Uuid,
        relationship_type: RelationshipType,
        payload: Option<Vec<u8>>,
        txn_id: u64,
    ) -> RelationshipResult<Edge>;

    /// Create multiple relationships in a batch
    fn create_relationships_batch(
        &self,
        requests: Vec<CreateEdgeRequest>,
        txn_id: u64,
    ) -> Vec<RelationshipResult<Edge>>;

    /// Get a relationship by its ID
    fn get_relationship(&self, edge_id: EdgeId) -> RelationshipResult<Edge>;

    /// Get relationships for an entity in a specific direction
    fn get_relationships(
        &self,
        entity: Uuid,
        direction: RelationshipDirection,
        filter: RelationshipFilter,
    ) -> RelationshipResult<Vec<Edge>>;

    /// Get all neighbors of an entity in a specific direction
    fn get_neighbors(
        &self,
        entity: Uuid,
        direction: RelationshipDirection,
        relationship_type: Option<&str>,
    ) -> RelationshipResult<Vec<Uuid>>;

    /// Check if a relationship exists between two entities
    fn has_relationship(
        &self,
        source: Uuid,
        target: Uuid,
        relationship_type: Option<&str>,
    ) -> bool;

    /// Get a specific relationship between two entities
    fn get_relationship_between(
        &self,
        source: Uuid,
        target: Uuid,
        relationship_type: Option<&str>,
    ) -> RelationshipResult<Option<Edge>>;

    /// Update a relationship's payload
    fn update_relationship(
        &self,
        edge_id: EdgeId,
        payload: Option<Vec<u8>>,
        txn_id: u64,
    ) -> RelationshipResult<Edge>;

    /// Delete a relationship (soft delete)
    fn delete_relationship(&self, edge_id: EdgeId, txn_id: u64) -> RelationshipResult<()>;

    /// Delete all relationships for an entity
    fn delete_relationships_for_entity(
        &self,
        entity: Uuid,
        direction: RelationshipDirection,
        txn_id: u64,
    ) -> RelationshipResult<usize>;

    /// Count relationships for an entity
    fn count_relationships(
        &self,
        entity: Uuid,
        direction: RelationshipDirection,
        relationship_type: Option<&str>,
    ) -> usize;

    /// Get relationship statistics
    fn get_stats(&self) -> RelationshipStats;

    /// Check if an entity has any relationships
    fn has_any_relationships(&self, entity: Uuid) -> bool;
}

/// Async version of RelationshipManager for async runtimes
pub trait AsyncRelationshipManager: Send + Sync {
    fn create_relationship<'a>(
        &'a self,
        source: Uuid,
        target: Uuid,
        relationship_type: RelationshipType,
        payload: Option<Vec<u8>>,
        txn_id: u64,
    ) -> AsyncRelationshipResult<'a, Edge>;

    fn get_relationship<'a>(&'a self, edge_id: EdgeId) -> AsyncRelationshipResult<'a, Edge>;

    fn get_relationships<'a>(
        &'a self,
        entity: Uuid,
        direction: RelationshipDirection,
        filter: RelationshipFilter,
    ) -> AsyncRelationshipResult<'a, Vec<Edge>>;

    fn delete_relationship<'a>(
        &'a self,
        edge_id: EdgeId,
        txn_id: u64,
    ) -> AsyncRelationshipResult<'a, ()>;
}

/// Extension trait for convenience methods
pub trait RelationshipManagerExt: RelationshipManager {
    /// Create a simple relationship without payload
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

    /// Remove a relationship by source, target, and type
    fn unlink(
        &self,
        source: Uuid,
        target: Uuid,
        relationship_type: &str,
        txn_id: u64,
    ) -> RelationshipResult<()> {
        if let Ok(Some(edge)) = self.get_relationship_between(source, target, Some(relationship_type)) {
            self.delete_relationship(edge.id, txn_id)
        } else {
            Err(EdgeStorageError::NotFound(EdgeId::new()))
        }
    }

    /// Get all children (outgoing relationships)
    fn get_children(&self, entity: Uuid) -> RelationshipResult<Vec<Uuid>> {
        self.get_neighbors(entity, RelationshipDirection::Outgoing, None)
    }

    /// Get all parents (incoming relationships)
    fn get_parents(&self, entity: Uuid) -> RelationshipResult<Vec<Uuid>> {
        self.get_neighbors(entity, RelationshipDirection::Incoming, None)
    }

    /// Check if source is a parent of target
    fn is_parent_of(&self, source: Uuid, target: Uuid) -> bool {
        self.has_relationship(source, target, None)
    }

    /// Check if target is a child of source
    fn is_child_of(&self, child: Uuid, parent: Uuid) -> bool {
        self.has_relationship(parent, child, None)
    }

    /// Get degree (total number of relationships) for an entity
    fn degree(&self, entity: Uuid) -> usize {
        self.count_relationships(entity, RelationshipDirection::Both, None)
    }

    /// Get out-degree (outgoing relationships) for an entity
    fn out_degree(&self, entity: Uuid) -> usize {
        self.count_relationships(entity, RelationshipDirection::Outgoing, None)
    }

    /// Get in-degree (incoming relationships) for an entity
    fn in_degree(&self, entity: Uuid) -> usize {
        self.count_relationships(entity, RelationshipDirection::Incoming, None)
    }
}

impl<T: RelationshipManager> RelationshipManagerExt for T {}
```

### Implementation Notes
- Sync trait is primary; async wrapper available for async contexts
- Extension trait provides common patterns without cluttering main trait
- Filter struct uses builder pattern for ergonomic API
- Direction enum simplifies bidirectional queries
- Stats provide insight for query optimization
- Consider adding transaction support at this level
- Boxed futures for async to avoid generic associated types complexity

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/edge/manager.rs` | Create | RelationshipManager trait and types |
| `ecsdb-core/src/edge/mod.rs` | Modify | Add manager module export |

## Testing Requirements
- [ ] Unit tests for RelationshipFilter builder
- [ ] Unit tests for RelationshipDirection usage
- [ ] Integration tests with mock implementation
- [ ] Tests for extension trait methods
- [ ] Tests for edge cases (empty results, missing entities)
- [ ] Documentation tests for examples

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
