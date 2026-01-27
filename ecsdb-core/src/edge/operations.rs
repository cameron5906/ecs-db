//! Edge CRUD operation request and response types.
//!
//! This module provides the data structures for edge create, read,
//! update, and delete operations.

use super::{EdgeId, EdgeStorageError, RelationshipType};
use uuid::Uuid;

/// Request to create a new edge.
#[derive(Debug, Clone)]
pub struct CreateEdgeRequest {
    /// Source entity ID.
    pub source: Uuid,
    /// Target entity ID.
    pub target: Uuid,
    /// Relationship type.
    pub relationship_type: RelationshipType,
    /// Optional payload data.
    pub payload: Option<Vec<u8>>,
}

impl CreateEdgeRequest {
    /// Create a new request for an edge without payload.
    pub fn new(source: Uuid, target: Uuid, relationship_type: RelationshipType) -> Self {
        Self {
            source,
            target,
            relationship_type,
            payload: None,
        }
    }

    /// Create a request with a simple relationship type name.
    pub fn simple(source: Uuid, target: Uuid, relationship_type: impl Into<String>) -> Self {
        Self::new(source, target, RelationshipType::new(relationship_type))
    }

    /// Add a payload to the request.
    pub fn with_payload(mut self, payload: Vec<u8>) -> Self {
        self.payload = Some(payload);
        self
    }
}

/// Request to update an existing edge.
#[derive(Debug, Clone)]
pub struct UpdateEdgeRequest {
    /// ID of the edge to update.
    pub edge_id: EdgeId,
    /// New payload (None to clear, Some to set).
    pub payload: Option<Vec<u8>>,
}

impl UpdateEdgeRequest {
    /// Create a new update request.
    pub fn new(edge_id: EdgeId) -> Self {
        Self {
            edge_id,
            payload: None,
        }
    }

    /// Set the new payload.
    pub fn with_payload(mut self, payload: Vec<u8>) -> Self {
        self.payload = Some(payload);
        self
    }

    /// Clear the payload.
    pub fn clear_payload(mut self) -> Self {
        self.payload = None;
        self
    }
}

/// Result of a CRUD operation.
#[derive(Debug, Clone)]
pub struct EdgeOperationResult {
    /// The edge ID involved in the operation.
    pub edge_id: EdgeId,
    /// Whether the operation succeeded.
    pub success: bool,
    /// Error if the operation failed.
    pub error: Option<EdgeStorageError>,
}

impl EdgeOperationResult {
    /// Create a success result.
    pub fn success(edge_id: EdgeId) -> Self {
        Self {
            edge_id,
            success: true,
            error: None,
        }
    }

    /// Create a failure result.
    pub fn failure(edge_id: EdgeId, error: EdgeStorageError) -> Self {
        Self {
            edge_id,
            success: false,
            error: Some(error),
        }
    }

    /// Check if the operation was successful.
    pub fn is_success(&self) -> bool {
        self.success
    }

    /// Check if the operation failed.
    pub fn is_failure(&self) -> bool {
        !self.success
    }

    /// Get the error if present.
    pub fn error(&self) -> Option<&EdgeStorageError> {
        self.error.as_ref()
    }
}

/// Options for edge queries.
#[derive(Debug, Clone, Default)]
pub struct EdgeQueryOptions {
    /// Include soft-deleted edges in results.
    pub include_deleted: bool,
    /// Filter by relationship type.
    pub relationship_type: Option<String>,
    /// Maximum number of results.
    pub limit: Option<usize>,
    /// Offset for pagination.
    pub offset: usize,
}

impl EdgeQueryOptions {
    /// Create default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Include deleted edges.
    pub fn include_deleted(mut self) -> Self {
        self.include_deleted = true;
        self
    }

    /// Filter by relationship type.
    pub fn with_relationship_type(mut self, rel_type: impl Into<String>) -> Self {
        self.relationship_type = Some(rel_type.into());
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
}

/// Batch operation result summary.
#[derive(Debug, Clone, Default)]
pub struct BatchOperationSummary {
    /// Total operations attempted.
    pub total: usize,
    /// Successful operations.
    pub succeeded: usize,
    /// Failed operations.
    pub failed: usize,
    /// Individual results.
    pub results: Vec<EdgeOperationResult>,
}

impl BatchOperationSummary {
    /// Create a new summary from results.
    pub fn from_results(results: Vec<EdgeOperationResult>) -> Self {
        let total = results.len();
        let succeeded = results.iter().filter(|r| r.success).count();
        let failed = total - succeeded;
        Self {
            total,
            succeeded,
            failed,
            results,
        }
    }

    /// Check if all operations succeeded.
    pub fn all_succeeded(&self) -> bool {
        self.failed == 0
    }

    /// Check if all operations failed.
    pub fn all_failed(&self) -> bool {
        self.succeeded == 0
    }

    /// Get failed results.
    pub fn failures(&self) -> impl Iterator<Item = &EdgeOperationResult> {
        self.results.iter().filter(|r| !r.success)
    }

    /// Get successful results.
    pub fn successes(&self) -> impl Iterator<Item = &EdgeOperationResult> {
        self.results.iter().filter(|r| r.success)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_create_edge_request() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let rel_type = RelationshipType::new("owns");

        let request = CreateEdgeRequest::new(source, target, rel_type.clone());
        assert_eq!(request.source, source);
        assert_eq!(request.target, target);
        assert_eq!(request.relationship_type, rel_type);
        assert!(request.payload.is_none());
    }

    #[test]
    fn test_create_edge_request_simple() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let request = CreateEdgeRequest::simple(source, target, "owns");
        assert_eq!(request.relationship_type.name, "owns");
    }

    #[test]
    fn test_create_edge_request_with_payload() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let request = CreateEdgeRequest::simple(source, target, "owns")
            .with_payload(vec![1, 2, 3]);
        assert_eq!(request.payload, Some(vec![1, 2, 3]));
    }

    #[test]
    fn test_update_edge_request() {
        let edge_id = EdgeId::new();
        let request = UpdateEdgeRequest::new(edge_id)
            .with_payload(vec![4, 5, 6]);

        assert_eq!(request.edge_id, edge_id);
        assert_eq!(request.payload, Some(vec![4, 5, 6]));
    }

    #[test]
    fn test_update_edge_request_clear_payload() {
        let edge_id = EdgeId::new();
        let request = UpdateEdgeRequest::new(edge_id)
            .with_payload(vec![1, 2, 3])
            .clear_payload();

        assert!(request.payload.is_none());
    }

    #[test]
    fn test_operation_result_success() {
        let edge_id = EdgeId::new();
        let result = EdgeOperationResult::success(edge_id);

        assert!(result.is_success());
        assert!(!result.is_failure());
        assert!(result.error().is_none());
    }

    #[test]
    fn test_operation_result_failure() {
        let edge_id = EdgeId::new();
        let error = EdgeStorageError::NotFound(edge_id);
        let result = EdgeOperationResult::failure(edge_id, error);

        assert!(!result.is_success());
        assert!(result.is_failure());
        assert!(result.error().is_some());
    }

    #[test]
    fn test_edge_query_options() {
        let options = EdgeQueryOptions::new()
            .include_deleted()
            .with_relationship_type("owns")
            .with_limit(10)
            .with_offset(20);

        assert!(options.include_deleted);
        assert_eq!(options.relationship_type, Some("owns".to_string()));
        assert_eq!(options.limit, Some(10));
        assert_eq!(options.offset, 20);
    }

    #[test]
    fn test_batch_operation_summary() {
        let results = vec![
            EdgeOperationResult::success(EdgeId::new()),
            EdgeOperationResult::success(EdgeId::new()),
            EdgeOperationResult::failure(
                EdgeId::new(),
                EdgeStorageError::NotFound(EdgeId::new()),
            ),
        ];

        let summary = BatchOperationSummary::from_results(results);

        assert_eq!(summary.total, 3);
        assert_eq!(summary.succeeded, 2);
        assert_eq!(summary.failed, 1);
        assert!(!summary.all_succeeded());
        assert!(!summary.all_failed());
    }

    #[test]
    fn test_batch_operation_summary_all_success() {
        let results = vec![
            EdgeOperationResult::success(EdgeId::new()),
            EdgeOperationResult::success(EdgeId::new()),
        ];

        let summary = BatchOperationSummary::from_results(results);
        assert!(summary.all_succeeded());
    }

    #[test]
    fn test_batch_operation_summary_all_failed() {
        let results = vec![
            EdgeOperationResult::failure(
                EdgeId::new(),
                EdgeStorageError::NotFound(EdgeId::new()),
            ),
        ];

        let summary = BatchOperationSummary::from_results(results);
        assert!(summary.all_failed());
    }
}
