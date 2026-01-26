# TICKET-13-005: Edge CRUD Operations

## Metadata
- **Sprint:** 13
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-13-001, TICKET-13-002, TICKET-13-003
- **Blocks:** TICKET-13-006, TICKET-13-007, TICKET-13-011

## Description
Implement Create, Read, Update, and Delete operations for edges, including validation, index maintenance, and transactional support. This forms the core API for manipulating relationships between entities. All CRUD operations must maintain consistency between the primary edge storage and both adjacency indices.

## Acceptance Criteria
- [ ] `create_edge` operation with validation
- [ ] `read_edge` operation by EdgeId
- [ ] `update_edge` operation for payload and metadata
- [ ] `delete_edge` operation (soft delete for MVCC)
- [ ] Batch operations for multiple edges
- [ ] Automatic index maintenance on all operations
- [ ] Entity existence validation
- [ ] Duplicate edge detection
- [ ] Transaction ID tracking for all mutations

## Technical Details

### Data Structures
```rust
use std::collections::HashMap;
use std::sync::Arc;
use parking_lot::RwLock;
use uuid::Uuid;

use crate::edge::{
    Edge, EdgeId, EdgeMetadata, EdgeStorageError, RelationshipType,
    ForwardAdjacencyIndex, ReverseAdjacencyIndex,
};

/// Request to create a new edge
#[derive(Debug, Clone)]
pub struct CreateEdgeRequest {
    pub source: Uuid,
    pub target: Uuid,
    pub relationship_type: RelationshipType,
    pub payload: Option<Vec<u8>>,
}

impl CreateEdgeRequest {
    pub fn new(source: Uuid, target: Uuid, relationship_type: RelationshipType) -> Self {
        Self {
            source,
            target,
            relationship_type,
            payload: None,
        }
    }

    pub fn with_payload(mut self, payload: Vec<u8>) -> Self {
        self.payload = Some(payload);
        self
    }
}

/// Request to update an existing edge
#[derive(Debug, Clone)]
pub struct UpdateEdgeRequest {
    pub edge_id: EdgeId,
    pub payload: Option<Vec<u8>>,
}

/// Result of a CRUD operation
#[derive(Debug)]
pub struct EdgeOperationResult {
    pub edge_id: EdgeId,
    pub success: bool,
    pub error: Option<EdgeStorageError>,
}

impl EdgeOperationResult {
    pub fn success(edge_id: EdgeId) -> Self {
        Self {
            edge_id,
            success: true,
            error: None,
        }
    }

    pub fn failure(edge_id: EdgeId, error: EdgeStorageError) -> Self {
        Self {
            edge_id,
            success: false,
            error: Some(error),
        }
    }
}

/// Options for edge queries
#[derive(Debug, Clone, Default)]
pub struct EdgeQueryOptions {
    /// Include soft-deleted edges
    pub include_deleted: bool,
    /// Filter by relationship type
    pub relationship_type: Option<String>,
    /// Maximum number of results
    pub limit: Option<usize>,
    /// Offset for pagination
    pub offset: usize,
}

/// Primary storage and index management for edges
pub struct EdgeStore {
    /// Primary edge storage by EdgeId
    edges: RwLock<HashMap<EdgeId, Edge>>,
    /// Forward adjacency index (source -> targets)
    forward_index: Arc<ForwardAdjacencyIndex>,
    /// Reverse adjacency index (target -> sources)
    reverse_index: Arc<ReverseAdjacencyIndex>,
    /// Entity existence validator
    entity_validator: Option<Arc<dyn EntityValidator>>,
}

/// Trait for validating entity existence
pub trait EntityValidator: Send + Sync {
    fn entity_exists(&self, entity_id: Uuid) -> bool;
}

impl EdgeStore {
    pub fn new() -> Self {
        Self {
            edges: RwLock::new(HashMap::new()),
            forward_index: Arc::new(ForwardAdjacencyIndex::new()),
            reverse_index: Arc::new(ReverseAdjacencyIndex::new()),
            entity_validator: None,
        }
    }

    pub fn with_validator(mut self, validator: Arc<dyn EntityValidator>) -> Self {
        self.entity_validator = Some(validator);
        self
    }

    /// Create a new edge
    pub fn create_edge(
        &self,
        request: CreateEdgeRequest,
        txn_id: u64,
    ) -> Result<Edge, EdgeStorageError> {
        // Validate entities exist
        if let Some(ref validator) = self.entity_validator {
            if !validator.entity_exists(request.source) {
                return Err(EdgeStorageError::NotFound(EdgeId::new()));
            }
            if !validator.entity_exists(request.target) {
                return Err(EdgeStorageError::NotFound(EdgeId::new()));
            }
        }

        // Check for self-loops if not allowed
        if request.source == request.target {
            return Err(EdgeStorageError::SelfLoopNotAllowed(request.source));
        }

        // Check for duplicate edge
        if self.edge_exists(request.source, request.target, &request.relationship_type.name) {
            return Err(EdgeStorageError::AlreadyExists(EdgeId::new()));
        }

        // Create the edge
        let mut edge = Edge::new(
            request.source,
            request.target,
            request.relationship_type,
            txn_id,
        );
        if let Some(payload) = request.payload {
            edge = edge.with_payload(payload);
        }

        // Insert into storage and indices
        {
            let mut edges = self.edges.write();
            edges.insert(edge.id, edge.clone());
        }

        self.forward_index.insert(&edge);
        self.reverse_index.insert(&edge);

        Ok(edge)
    }

    /// Create multiple edges in a batch
    pub fn create_edges_batch(
        &self,
        requests: Vec<CreateEdgeRequest>,
        txn_id: u64,
    ) -> Vec<EdgeOperationResult> {
        let mut results = Vec::with_capacity(requests.len());
        let mut created_edges = Vec::new();

        for request in requests {
            match self.create_edge_internal(request, txn_id) {
                Ok(edge) => {
                    results.push(EdgeOperationResult::success(edge.id));
                    created_edges.push(edge);
                }
                Err(e) => {
                    results.push(EdgeOperationResult::failure(EdgeId::new(), e));
                }
            }
        }

        // Batch insert into indices
        if !created_edges.is_empty() {
            self.forward_index.insert_batch(&created_edges);
            self.reverse_index.insert_batch(&created_edges);
        }

        results
    }

    fn create_edge_internal(
        &self,
        request: CreateEdgeRequest,
        txn_id: u64,
    ) -> Result<Edge, EdgeStorageError> {
        // Validation logic (same as create_edge)
        if request.source == request.target {
            return Err(EdgeStorageError::SelfLoopNotAllowed(request.source));
        }

        let mut edge = Edge::new(
            request.source,
            request.target,
            request.relationship_type,
            txn_id,
        );
        if let Some(payload) = request.payload {
            edge = edge.with_payload(payload);
        }

        let mut edges = self.edges.write();
        edges.insert(edge.id, edge.clone());

        Ok(edge)
    }

    /// Read an edge by ID
    pub fn read_edge(&self, edge_id: EdgeId) -> Result<Edge, EdgeStorageError> {
        let edges = self.edges.read();
        edges
            .get(&edge_id)
            .cloned()
            .ok_or(EdgeStorageError::NotFound(edge_id))
    }

    /// Read an edge by ID, optionally including deleted
    pub fn read_edge_with_options(
        &self,
        edge_id: EdgeId,
        options: &EdgeQueryOptions,
    ) -> Result<Edge, EdgeStorageError> {
        let edges = self.edges.read();
        match edges.get(&edge_id) {
            Some(edge) => {
                if edge.metadata.deleted && !options.include_deleted {
                    Err(EdgeStorageError::NotFound(edge_id))
                } else {
                    Ok(edge.clone())
                }
            }
            None => Err(EdgeStorageError::NotFound(edge_id)),
        }
    }

    /// Update an edge's payload
    pub fn update_edge(
        &self,
        request: UpdateEdgeRequest,
        txn_id: u64,
    ) -> Result<Edge, EdgeStorageError> {
        let mut edges = self.edges.write();

        let edge = edges
            .get_mut(&request.edge_id)
            .ok_or(EdgeStorageError::NotFound(request.edge_id))?;

        if edge.metadata.deleted {
            return Err(EdgeStorageError::NotFound(request.edge_id));
        }

        edge.payload = request.payload;
        edge.metadata.modified_at = chrono::Utc::now();
        edge.metadata.version = edge.metadata.version.next();
        edge.metadata.created_by_txn = txn_id;

        Ok(edge.clone())
    }

    /// Delete an edge (soft delete)
    pub fn delete_edge(&self, edge_id: EdgeId, txn_id: u64) -> Result<(), EdgeStorageError> {
        let edge = {
            let mut edges = self.edges.write();
            let edge = edges
                .get_mut(&edge_id)
                .ok_or(EdgeStorageError::NotFound(edge_id))?;

            if edge.metadata.deleted {
                return Err(EdgeStorageError::NotFound(edge_id));
            }

            edge.metadata.mark_deleted(txn_id);
            edge.clone()
        };

        // Remove from indices
        self.forward_index.remove(edge.source, edge_id);
        self.reverse_index.remove(edge.target, edge_id);

        Ok(())
    }

    /// Hard delete an edge (permanent removal)
    pub fn hard_delete_edge(&self, edge_id: EdgeId) -> Result<Edge, EdgeStorageError> {
        let edge = {
            let mut edges = self.edges.write();
            edges.remove(&edge_id).ok_or(EdgeStorageError::NotFound(edge_id))?
        };

        self.forward_index.remove(edge.source, edge_id);
        self.reverse_index.remove(edge.target, edge_id);

        Ok(edge)
    }

    /// Check if an edge exists between two entities with a given type
    pub fn edge_exists(&self, source: Uuid, target: Uuid, relationship_type: &str) -> bool {
        let outgoing = self.forward_index.get_outgoing_by_type(source, relationship_type);
        outgoing.iter().any(|e| e.target == target)
    }

    /// Get all edges for an entity (both directions)
    pub fn get_edges_for_entity(&self, entity: Uuid) -> Vec<Edge> {
        let mut result = Vec::new();
        let edges = self.edges.read();

        // Get outgoing edges
        let outgoing = self.forward_index.get_outgoing(entity);
        for entry in outgoing {
            if let Some(edge) = edges.get(&entry.edge_id) {
                if !edge.metadata.deleted {
                    result.push(edge.clone());
                }
            }
        }

        // Get incoming edges
        let incoming = self.reverse_index.get_incoming(entity);
        for entry in incoming {
            if let Some(edge) = edges.get(&entry.edge_id) {
                if !edge.metadata.deleted {
                    result.push(edge.clone());
                }
            }
        }

        result
    }

    /// Get outgoing edges for an entity
    pub fn get_outgoing_edges(&self, entity: Uuid) -> Vec<Edge> {
        let edges = self.edges.read();
        self.forward_index
            .get_outgoing(entity)
            .into_iter()
            .filter_map(|entry| {
                edges.get(&entry.edge_id).and_then(|e| {
                    if !e.metadata.deleted {
                        Some(e.clone())
                    } else {
                        None
                    }
                })
            })
            .collect()
    }

    /// Get incoming edges for an entity
    pub fn get_incoming_edges(&self, entity: Uuid) -> Vec<Edge> {
        let edges = self.edges.read();
        self.reverse_index
            .get_incoming(entity)
            .into_iter()
            .filter_map(|entry| {
                edges.get(&entry.edge_id).and_then(|e| {
                    if !e.metadata.deleted {
                        Some(e.clone())
                    } else {
                        None
                    }
                })
            })
            .collect()
    }

    /// Get total edge count
    pub fn edge_count(&self) -> usize {
        self.edges.read().values().filter(|e| !e.metadata.deleted).count()
    }

    /// Get forward index reference
    pub fn forward_index(&self) -> Arc<ForwardAdjacencyIndex> {
        Arc::clone(&self.forward_index)
    }

    /// Get reverse index reference
    pub fn reverse_index(&self) -> Arc<ReverseAdjacencyIndex> {
        Arc::clone(&self.reverse_index)
    }
}

impl Default for EdgeStore {
    fn default() -> Self {
        Self::new()
    }
}
```

### Implementation Notes
- Soft delete preserves edges for MVCC and historical queries
- Index updates must be atomic with storage updates
- Batch operations reduce lock contention
- Entity validation is optional for flexibility
- Self-loops are disallowed by default
- Consider adding edge count limits per entity
- Transaction ID enables undo/redo operations

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/edge/store.rs` | Create | EdgeStore implementation |
| `ecsdb-core/src/edge/operations.rs` | Create | CRUD request/response types |
| `ecsdb-core/src/edge/mod.rs` | Modify | Add store and operations modules |

## Testing Requirements
- [ ] Unit tests for create_edge with valid input
- [ ] Unit tests for create_edge with invalid input (self-loop, missing entity)
- [ ] Unit tests for read_edge
- [ ] Unit tests for update_edge
- [ ] Unit tests for delete_edge (soft delete)
- [ ] Unit tests for hard_delete_edge
- [ ] Unit tests for batch operations
- [ ] Unit tests for duplicate edge detection
- [ ] Integration tests with indices
- [ ] Concurrent access tests

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
