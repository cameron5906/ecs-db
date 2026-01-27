//! Edge storage and CRUD operations.
//!
//! This module provides the [`EdgeStore`] which manages edge storage
//! along with forward and reverse adjacency indices.

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::RwLock;
use uuid::Uuid;

use super::{
    operations::{
        BatchOperationSummary, CreateEdgeRequest, EdgeOperationResult, EdgeQueryOptions,
        UpdateEdgeRequest,
    },
    Edge, EdgeId, EdgeStorageError, ForwardAdjacencyIndex, ReverseAdjacencyIndex,
};

/// Trait for validating entity existence.
///
/// Implement this trait to provide entity validation during edge creation.
pub trait EntityValidator: Send + Sync {
    /// Check if an entity exists.
    fn entity_exists(&self, entity_id: Uuid) -> bool;
}

/// Configuration for EdgeStore behavior.
#[derive(Debug, Clone, Default)]
pub struct EdgeStoreConfig {
    /// Whether to allow self-loops (edges from entity to itself).
    pub allow_self_loops: bool,
    /// Whether to allow duplicate edges (same source, target, and type).
    pub allow_duplicates: bool,
    /// Maximum edges per entity (None for unlimited).
    pub max_edges_per_entity: Option<usize>,
}

impl EdgeStoreConfig {
    /// Create default configuration.
    pub fn new() -> Self {
        Self::default()
    }

    /// Allow self-loops.
    pub fn allow_self_loops(mut self) -> Self {
        self.allow_self_loops = true;
        self
    }

    /// Allow duplicate edges.
    pub fn allow_duplicates(mut self) -> Self {
        self.allow_duplicates = true;
        self
    }

    /// Set maximum edges per entity.
    pub fn with_max_edges(mut self, max: usize) -> Self {
        self.max_edges_per_entity = Some(max);
        self
    }
}

/// Primary storage and index management for edges.
///
/// EdgeStore provides CRUD operations for edges while maintaining
/// consistency between the primary storage and both adjacency indices.
///
/// # Example
///
/// ```
/// use ecsdb_core::edge::{EdgeStore, CreateEdgeRequest, RelationshipType};
/// use uuid::Uuid;
///
/// let store = EdgeStore::new();
///
/// let source = Uuid::new_v4();
/// let target = Uuid::new_v4();
/// let request = CreateEdgeRequest::simple(source, target, "owns");
///
/// let edge = store.create_edge(request, 1).unwrap();
/// assert_eq!(edge.source, source);
/// assert_eq!(edge.target, target);
/// ```
pub struct EdgeStore {
    /// Primary edge storage by EdgeId.
    edges: RwLock<HashMap<EdgeId, Edge>>,
    /// Forward adjacency index (source -> targets).
    forward_index: Arc<ForwardAdjacencyIndex>,
    /// Reverse adjacency index (target -> sources).
    reverse_index: Arc<ReverseAdjacencyIndex>,
    /// Entity existence validator.
    entity_validator: Option<Arc<dyn EntityValidator>>,
    /// Store configuration.
    config: EdgeStoreConfig,
}

impl EdgeStore {
    /// Create a new edge store with default configuration.
    pub fn new() -> Self {
        Self {
            edges: RwLock::new(HashMap::new()),
            forward_index: Arc::new(ForwardAdjacencyIndex::new()),
            reverse_index: Arc::new(ReverseAdjacencyIndex::new()),
            entity_validator: None,
            config: EdgeStoreConfig::default(),
        }
    }

    /// Create a new edge store with configuration.
    pub fn with_config(config: EdgeStoreConfig) -> Self {
        Self {
            edges: RwLock::new(HashMap::new()),
            forward_index: Arc::new(ForwardAdjacencyIndex::new()),
            reverse_index: Arc::new(ReverseAdjacencyIndex::new()),
            entity_validator: None,
            config,
        }
    }

    /// Set an entity validator.
    pub fn with_validator(mut self, validator: Arc<dyn EntityValidator>) -> Self {
        self.entity_validator = Some(validator);
        self
    }

    /// Create a new edge.
    pub fn create_edge(
        &self,
        request: CreateEdgeRequest,
        txn_id: u64,
    ) -> Result<Edge, EdgeStorageError> {
        self.validate_create(&request)?;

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

    /// Validate a create request.
    fn validate_create(&self, request: &CreateEdgeRequest) -> Result<(), EdgeStorageError> {
        // Check for self-loops
        if !self.config.allow_self_loops && request.source == request.target {
            return Err(EdgeStorageError::SelfLoopNotAllowed(request.source));
        }

        // Validate entities exist
        if let Some(ref validator) = self.entity_validator {
            if !validator.entity_exists(request.source) {
                return Err(EdgeStorageError::IoError(format!(
                    "Source entity not found: {}",
                    request.source
                )));
            }
            if !validator.entity_exists(request.target) {
                return Err(EdgeStorageError::IoError(format!(
                    "Target entity not found: {}",
                    request.target
                )));
            }
        }

        // Check for duplicate edge
        if !self.config.allow_duplicates
            && self.edge_exists(request.source, request.target, &request.relationship_type.name)
        {
            return Err(EdgeStorageError::AlreadyExists(EdgeId::new()));
        }

        // Check max edges per entity
        if let Some(max) = self.config.max_edges_per_entity {
            let source_count = self.forward_index.outgoing_count(request.source);
            if source_count >= max {
                return Err(EdgeStorageError::IoError(format!(
                    "Entity {} has reached max edges ({})",
                    request.source, max
                )));
            }
        }

        Ok(())
    }

    /// Create multiple edges in a batch.
    pub fn create_edges_batch(
        &self,
        requests: Vec<CreateEdgeRequest>,
        txn_id: u64,
    ) -> BatchOperationSummary {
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

        BatchOperationSummary::from_results(results)
    }

    /// Internal create without index updates (for batch).
    fn create_edge_internal(
        &self,
        request: CreateEdgeRequest,
        txn_id: u64,
    ) -> Result<Edge, EdgeStorageError> {
        // Basic validation only
        if !self.config.allow_self_loops && request.source == request.target {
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

    /// Read an edge by ID.
    pub fn read_edge(&self, edge_id: EdgeId) -> Result<Edge, EdgeStorageError> {
        let edges = self.edges.read();
        let edge = edges
            .get(&edge_id)
            .ok_or(EdgeStorageError::NotFound(edge_id))?;

        if edge.metadata.deleted {
            return Err(EdgeStorageError::NotFound(edge_id));
        }

        Ok(edge.clone())
    }

    /// Read an edge by ID with options.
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

    /// Read multiple edges by ID.
    pub fn read_edges(&self, edge_ids: &[EdgeId]) -> Vec<Result<Edge, EdgeStorageError>> {
        let edges = self.edges.read();
        edge_ids
            .iter()
            .map(|&id| {
                edges
                    .get(&id)
                    .filter(|e| !e.metadata.deleted)
                    .cloned()
                    .ok_or(EdgeStorageError::NotFound(id))
            })
            .collect()
    }

    /// Update an edge's payload.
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

    /// Delete an edge (soft delete for MVCC).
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

    /// Hard delete an edge (permanent removal).
    pub fn hard_delete_edge(&self, edge_id: EdgeId) -> Result<Edge, EdgeStorageError> {
        let edge = {
            let mut edges = self.edges.write();
            edges
                .remove(&edge_id)
                .ok_or(EdgeStorageError::NotFound(edge_id))?
        };

        self.forward_index.remove(edge.source, edge_id);
        self.reverse_index.remove(edge.target, edge_id);

        Ok(edge)
    }

    /// Check if an edge exists between two entities with a given type.
    pub fn edge_exists(&self, source: Uuid, target: Uuid, relationship_type: &str) -> bool {
        let outgoing = self.forward_index.get_outgoing_by_type(source, relationship_type);
        outgoing.iter().any(|e| e.target == target)
    }

    /// Find an edge between two entities with a given type.
    pub fn find_edge(
        &self,
        source: Uuid,
        target: Uuid,
        relationship_type: &str,
    ) -> Option<Edge> {
        let outgoing = self.forward_index.get_outgoing_by_type(source, relationship_type);
        let edges = self.edges.read();

        for entry in outgoing {
            if entry.target == target {
                if let Some(edge) = edges.get(&entry.edge_id) {
                    if !edge.metadata.deleted {
                        return Some(edge.clone());
                    }
                }
            }
        }
        None
    }

    /// Get all edges for an entity (both directions).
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

    /// Get outgoing edges for an entity.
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

    /// Get outgoing edges for an entity filtered by type.
    pub fn get_outgoing_edges_by_type(&self, entity: Uuid, relationship_type: &str) -> Vec<Edge> {
        let edges = self.edges.read();
        self.forward_index
            .get_outgoing_by_type(entity, relationship_type)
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

    /// Get incoming edges for an entity.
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

    /// Get incoming edges for an entity filtered by type.
    pub fn get_incoming_edges_by_type(&self, entity: Uuid, relationship_type: &str) -> Vec<Edge> {
        let edges = self.edges.read();
        self.reverse_index
            .get_incoming_by_type(entity, relationship_type)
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

    /// Get target entities from outgoing edges.
    pub fn get_targets(&self, entity: Uuid) -> Vec<Uuid> {
        self.forward_index.get_targets(entity)
    }

    /// Get source entities from incoming edges.
    pub fn get_sources(&self, entity: Uuid) -> Vec<Uuid> {
        self.reverse_index.get_sources(entity)
    }

    /// Get total edge count (excluding deleted).
    pub fn edge_count(&self) -> usize {
        self.edges
            .read()
            .values()
            .filter(|e| !e.metadata.deleted)
            .count()
    }

    /// Get total edge count including deleted.
    pub fn total_edge_count(&self) -> usize {
        self.edges.read().len()
    }

    /// Get forward index reference.
    pub fn forward_index(&self) -> Arc<ForwardAdjacencyIndex> {
        Arc::clone(&self.forward_index)
    }

    /// Get reverse index reference.
    pub fn reverse_index(&self) -> Arc<ReverseAdjacencyIndex> {
        Arc::clone(&self.reverse_index)
    }

    /// Clear all edges and indices.
    pub fn clear(&self) {
        self.edges.write().clear();
        self.forward_index.clear();
        self.reverse_index.clear();
    }
}

impl Default for EdgeStore {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for EdgeStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EdgeStore")
            .field("edge_count", &self.edge_count())
            .field("total_edges", &self.total_edge_count())
            .field("allow_self_loops", &self.config.allow_self_loops)
            .field("allow_duplicates", &self.config.allow_duplicates)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_store() -> EdgeStore {
        EdgeStore::new()
    }

    #[test]
    fn test_store_new() {
        let store = create_test_store();
        assert_eq!(store.edge_count(), 0);
    }

    #[test]
    fn test_store_create_edge() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let request = CreateEdgeRequest::simple(source, target, "owns");
        let edge = store.create_edge(request, 1).unwrap();

        assert_eq!(edge.source, source);
        assert_eq!(edge.target, target);
        assert_eq!(edge.relationship_type.name, "owns");
        assert_eq!(store.edge_count(), 1);
    }

    #[test]
    fn test_store_create_edge_with_payload() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let request =
            CreateEdgeRequest::simple(source, target, "owns").with_payload(vec![1, 2, 3]);
        let edge = store.create_edge(request, 1).unwrap();

        assert_eq!(edge.payload, Some(vec![1, 2, 3]));
    }

    #[test]
    fn test_store_create_edge_self_loop_error() {
        let store = create_test_store();
        let entity = Uuid::new_v4();

        let request = CreateEdgeRequest::simple(entity, entity, "owns");
        let result = store.create_edge(request, 1);

        assert!(matches!(
            result,
            Err(EdgeStorageError::SelfLoopNotAllowed(_))
        ));
    }

    #[test]
    fn test_store_create_edge_self_loop_allowed() {
        let store = EdgeStore::with_config(EdgeStoreConfig::new().allow_self_loops());
        let entity = Uuid::new_v4();

        let request = CreateEdgeRequest::simple(entity, entity, "owns");
        let edge = store.create_edge(request, 1).unwrap();

        assert_eq!(edge.source, edge.target);
    }

    #[test]
    fn test_store_create_edge_duplicate_error() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let request1 = CreateEdgeRequest::simple(source, target, "owns");
        store.create_edge(request1, 1).unwrap();

        let request2 = CreateEdgeRequest::simple(source, target, "owns");
        let result = store.create_edge(request2, 2);

        assert!(matches!(result, Err(EdgeStorageError::AlreadyExists(_))));
    }

    #[test]
    fn test_store_create_edge_duplicate_allowed() {
        let store = EdgeStore::with_config(EdgeStoreConfig::new().allow_duplicates());
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let request1 = CreateEdgeRequest::simple(source, target, "owns");
        store.create_edge(request1, 1).unwrap();

        let request2 = CreateEdgeRequest::simple(source, target, "owns");
        let edge2 = store.create_edge(request2, 2).unwrap();

        assert_eq!(store.edge_count(), 2);
        assert_eq!(edge2.source, source);
    }

    #[test]
    fn test_store_read_edge() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let request = CreateEdgeRequest::simple(source, target, "owns");
        let created = store.create_edge(request, 1).unwrap();

        let read = store.read_edge(created.id).unwrap();
        assert_eq!(read.id, created.id);
        assert_eq!(read.source, source);
    }

    #[test]
    fn test_store_read_edge_not_found() {
        let store = create_test_store();
        let result = store.read_edge(EdgeId::new());
        assert!(matches!(result, Err(EdgeStorageError::NotFound(_))));
    }

    #[test]
    fn test_store_read_edges_batch() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target1 = Uuid::new_v4();
        let target2 = Uuid::new_v4();

        let edge1 = store
            .create_edge(CreateEdgeRequest::simple(source, target1, "owns"), 1)
            .unwrap();
        let edge2 = store
            .create_edge(CreateEdgeRequest::simple(source, target2, "owns"), 1)
            .unwrap();

        let results = store.read_edges(&[edge1.id, edge2.id, EdgeId::new()]);
        assert!(results[0].is_ok());
        assert!(results[1].is_ok());
        assert!(results[2].is_err());
    }

    #[test]
    fn test_store_update_edge() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let request = CreateEdgeRequest::simple(source, target, "owns");
        let created = store.create_edge(request, 1).unwrap();

        let update = UpdateEdgeRequest::new(created.id).with_payload(vec![4, 5, 6]);
        let updated = store.update_edge(update, 2).unwrap();

        assert_eq!(updated.payload, Some(vec![4, 5, 6]));
        assert!(updated.metadata.version.as_u64() > created.metadata.version.as_u64());
    }

    #[test]
    fn test_store_update_edge_not_found() {
        let store = create_test_store();
        let update = UpdateEdgeRequest::new(EdgeId::new());
        let result = store.update_edge(update, 1);
        assert!(matches!(result, Err(EdgeStorageError::NotFound(_))));
    }

    #[test]
    fn test_store_delete_edge() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let request = CreateEdgeRequest::simple(source, target, "owns");
        let created = store.create_edge(request, 1).unwrap();
        assert_eq!(store.edge_count(), 1);

        store.delete_edge(created.id, 2).unwrap();
        assert_eq!(store.edge_count(), 0);

        // Can't read deleted edge
        let result = store.read_edge(created.id);
        assert!(matches!(result, Err(EdgeStorageError::NotFound(_))));
    }

    #[test]
    fn test_store_delete_edge_read_with_options() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let request = CreateEdgeRequest::simple(source, target, "owns");
        let created = store.create_edge(request, 1).unwrap();

        store.delete_edge(created.id, 2).unwrap();

        // Can read with include_deleted
        let options = EdgeQueryOptions::new().include_deleted();
        let edge = store.read_edge_with_options(created.id, &options).unwrap();
        assert!(edge.metadata.deleted);
    }

    #[test]
    fn test_store_hard_delete_edge() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let request = CreateEdgeRequest::simple(source, target, "owns");
        let created = store.create_edge(request, 1).unwrap();

        let removed = store.hard_delete_edge(created.id).unwrap();
        assert_eq!(removed.id, created.id);
        assert_eq!(store.total_edge_count(), 0);
    }

    #[test]
    fn test_store_edge_exists() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        assert!(!store.edge_exists(source, target, "owns"));

        let request = CreateEdgeRequest::simple(source, target, "owns");
        store.create_edge(request, 1).unwrap();

        assert!(store.edge_exists(source, target, "owns"));
        assert!(!store.edge_exists(source, target, "manages"));
    }

    #[test]
    fn test_store_find_edge() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        assert!(store.find_edge(source, target, "owns").is_none());

        let request = CreateEdgeRequest::simple(source, target, "owns");
        let created = store.create_edge(request, 1).unwrap();

        let found = store.find_edge(source, target, "owns").unwrap();
        assert_eq!(found.id, created.id);
    }

    #[test]
    fn test_store_get_outgoing_edges() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target1 = Uuid::new_v4();
        let target2 = Uuid::new_v4();

        store
            .create_edge(CreateEdgeRequest::simple(source, target1, "owns"), 1)
            .unwrap();
        store
            .create_edge(CreateEdgeRequest::simple(source, target2, "manages"), 1)
            .unwrap();

        let outgoing = store.get_outgoing_edges(source);
        assert_eq!(outgoing.len(), 2);
    }

    #[test]
    fn test_store_get_outgoing_edges_by_type() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target1 = Uuid::new_v4();
        let target2 = Uuid::new_v4();

        store
            .create_edge(CreateEdgeRequest::simple(source, target1, "owns"), 1)
            .unwrap();
        store
            .create_edge(CreateEdgeRequest::simple(source, target2, "manages"), 1)
            .unwrap();

        let owns = store.get_outgoing_edges_by_type(source, "owns");
        assert_eq!(owns.len(), 1);
        assert_eq!(owns[0].target, target1);
    }

    #[test]
    fn test_store_get_incoming_edges() {
        let store = create_test_store();
        let source1 = Uuid::new_v4();
        let source2 = Uuid::new_v4();
        let target = Uuid::new_v4();

        store
            .create_edge(CreateEdgeRequest::simple(source1, target, "owns"), 1)
            .unwrap();
        store
            .create_edge(CreateEdgeRequest::simple(source2, target, "manages"), 1)
            .unwrap();

        let incoming = store.get_incoming_edges(target);
        assert_eq!(incoming.len(), 2);
    }

    #[test]
    fn test_store_get_edges_for_entity() {
        let store = create_test_store();
        let entity = Uuid::new_v4();
        let other1 = Uuid::new_v4();
        let other2 = Uuid::new_v4();

        store
            .create_edge(CreateEdgeRequest::simple(entity, other1, "owns"), 1)
            .unwrap();
        store
            .create_edge(CreateEdgeRequest::simple(other2, entity, "manages"), 1)
            .unwrap();

        let all = store.get_edges_for_entity(entity);
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn test_store_get_targets() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target1 = Uuid::new_v4();
        let target2 = Uuid::new_v4();

        store
            .create_edge(CreateEdgeRequest::simple(source, target1, "owns"), 1)
            .unwrap();
        store
            .create_edge(CreateEdgeRequest::simple(source, target2, "manages"), 1)
            .unwrap();

        let targets = store.get_targets(source);
        assert_eq!(targets.len(), 2);
        assert!(targets.contains(&target1));
        assert!(targets.contains(&target2));
    }

    #[test]
    fn test_store_get_sources() {
        let store = create_test_store();
        let source1 = Uuid::new_v4();
        let source2 = Uuid::new_v4();
        let target = Uuid::new_v4();

        store
            .create_edge(CreateEdgeRequest::simple(source1, target, "owns"), 1)
            .unwrap();
        store
            .create_edge(CreateEdgeRequest::simple(source2, target, "manages"), 1)
            .unwrap();

        let sources = store.get_sources(target);
        assert_eq!(sources.len(), 2);
        assert!(sources.contains(&source1));
        assert!(sources.contains(&source2));
    }

    #[test]
    fn test_store_batch_create() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let targets: Vec<_> = (0..5).map(|_| Uuid::new_v4()).collect();

        let requests: Vec<_> = targets
            .iter()
            .map(|&t| CreateEdgeRequest::simple(source, t, "owns"))
            .collect();

        let summary = store.create_edges_batch(requests, 1);

        assert_eq!(summary.total, 5);
        assert_eq!(summary.succeeded, 5);
        assert_eq!(summary.failed, 0);
        assert!(summary.all_succeeded());
    }

    #[test]
    fn test_store_batch_create_with_errors() {
        let store = create_test_store();
        let entity = Uuid::new_v4();
        let target = Uuid::new_v4();

        let requests = vec![
            CreateEdgeRequest::simple(entity, target, "owns"),
            CreateEdgeRequest::simple(entity, entity, "self"), // Self-loop error
        ];

        let summary = store.create_edges_batch(requests, 1);

        assert_eq!(summary.total, 2);
        assert_eq!(summary.succeeded, 1);
        assert_eq!(summary.failed, 1);
    }

    #[test]
    fn test_store_clear() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        store
            .create_edge(CreateEdgeRequest::simple(source, target, "owns"), 1)
            .unwrap();
        assert_eq!(store.edge_count(), 1);

        store.clear();
        assert_eq!(store.edge_count(), 0);
        assert_eq!(store.total_edge_count(), 0);
    }

    #[test]
    fn test_store_debug() {
        let store = create_test_store();
        let debug_str = format!("{:?}", store);
        assert!(debug_str.contains("EdgeStore"));
    }

    #[test]
    fn test_store_indices_synced() {
        let store = create_test_store();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let edge = store
            .create_edge(CreateEdgeRequest::simple(source, target, "owns"), 1)
            .unwrap();

        // Check forward index
        assert_eq!(store.forward_index().outgoing_count(source), 1);
        // Check reverse index
        assert_eq!(store.reverse_index().incoming_count(target), 1);

        // Delete and check indices updated
        store.delete_edge(edge.id, 2).unwrap();
        assert_eq!(store.forward_index().outgoing_count(source), 0);
        assert_eq!(store.reverse_index().incoming_count(target), 0);
    }

    #[test]
    fn test_store_with_config() {
        let config = EdgeStoreConfig::new()
            .allow_self_loops()
            .allow_duplicates()
            .with_max_edges(100);

        let store = EdgeStore::with_config(config);
        assert!(store.config.allow_self_loops);
        assert!(store.config.allow_duplicates);
        assert_eq!(store.config.max_edges_per_entity, Some(100));
    }

    // Entity validator tests
    struct MockValidator {
        valid_entities: Vec<Uuid>,
    }

    impl EntityValidator for MockValidator {
        fn entity_exists(&self, entity_id: Uuid) -> bool {
            self.valid_entities.contains(&entity_id)
        }
    }

    #[test]
    fn test_store_with_validator() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let validator = Arc::new(MockValidator {
            valid_entities: vec![source, target],
        });

        let store = EdgeStore::new().with_validator(validator);

        // Valid entities - should succeed
        let request = CreateEdgeRequest::simple(source, target, "owns");
        let result = store.create_edge(request, 1);
        assert!(result.is_ok());

        // Invalid entity - should fail
        let invalid = Uuid::new_v4();
        let request = CreateEdgeRequest::simple(invalid, target, "owns");
        let result = store.create_edge(request, 1);
        assert!(result.is_err());
    }
}
