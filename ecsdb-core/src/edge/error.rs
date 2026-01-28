//! Error types for edge storage operations.

use uuid::Uuid;

use super::EdgeId;

/// Errors related to edge storage operations.
#[derive(Debug, Clone, thiserror::Error)]
pub enum EdgeStorageError {
    /// Edge not found in storage.
    #[error("Edge not found: {0}")]
    NotFound(EdgeId),

    /// Edge already exists.
    #[error("Edge already exists: {0:?}")]
    AlreadyExists(EdgeId),

    /// Self-loops are not allowed.
    #[error("Self-loop not allowed for entity: {0}")]
    SelfLoopNotAllowed(Uuid),

    /// Serialization failed.
    #[error("Serialization failed: {0}")]
    SerializationFailed(String),

    /// Deserialization failed.
    #[error("Deserialization failed: {0}")]
    DeserializationFailed(String),

    /// Invalid relationship type.
    #[error("Invalid relationship type: {0}")]
    InvalidRelationshipType(String),

    /// Storage I/O error.
    #[error("Storage I/O error: {0}")]
    IoError(String),

    /// Invalid transaction state.
    #[error("Invalid state: {0}")]
    InvalidState(String),

    /// Write conflict detected (MVCC).
    #[error("Write conflict on edge: {0}")]
    WriteConflict(EdgeId),
}

/// Result type for edge storage operations.
pub type EdgeResult<T> = Result<T, EdgeStorageError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_edge_storage_error_display() {
        let edge_id = EdgeId::from_uuid(Uuid::nil());
        let err = EdgeStorageError::NotFound(edge_id);
        assert!(err.to_string().contains("Edge not found"));

        let err = EdgeStorageError::AlreadyExists(edge_id);
        assert!(err.to_string().contains("already exists"));

        let entity_id = Uuid::nil();
        let err = EdgeStorageError::SelfLoopNotAllowed(entity_id);
        assert!(err.to_string().contains("Self-loop"));

        let err = EdgeStorageError::SerializationFailed("test".to_string());
        assert!(err.to_string().contains("Serialization failed"));

        let err = EdgeStorageError::DeserializationFailed("test".to_string());
        assert!(err.to_string().contains("Deserialization failed"));

        let err = EdgeStorageError::InvalidRelationshipType("bad".to_string());
        assert!(err.to_string().contains("Invalid relationship type"));

        let err = EdgeStorageError::IoError("disk full".to_string());
        assert!(err.to_string().contains("I/O error"));

        let err = EdgeStorageError::InvalidState("transaction not active".to_string());
        assert!(err.to_string().contains("Invalid state"));

        let err = EdgeStorageError::WriteConflict(edge_id);
        assert!(err.to_string().contains("Write conflict"));
    }
}
