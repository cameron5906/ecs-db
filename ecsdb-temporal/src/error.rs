//! Error types for temporal operations.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// Unique identifier for a checkpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CheckpointId(pub u64);

impl CheckpointId {
    /// Create a new checkpoint ID.
    pub fn new(id: u64) -> Self {
        Self(id)
    }

    /// Get the raw u64 value.
    pub fn as_u64(self) -> u64 {
        self.0
    }

    /// The first valid checkpoint ID.
    pub const FIRST: Self = Self(1);

    /// An invalid/zero checkpoint ID.
    pub const INVALID: Self = Self(0);

    /// Check if this is a valid checkpoint ID.
    pub fn is_valid(self) -> bool {
        self.0 > 0
    }

    /// Get the next checkpoint ID.
    pub fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

impl fmt::Display for CheckpointId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "checkpoint:{}", self.0)
    }
}

impl From<u64> for CheckpointId {
    fn from(id: u64) -> Self {
        Self(id)
    }
}

impl From<CheckpointId> for u64 {
    fn from(id: CheckpointId) -> Self {
        id.0
    }
}

impl Default for CheckpointId {
    fn default() -> Self {
        Self::INVALID
    }
}

/// Errors that can occur during temporal operations.
#[derive(Debug, Error)]
pub enum TemporalError {
    /// Checkpoint not found.
    #[error("checkpoint not found: {0}")]
    CheckpointNotFound(CheckpointId),

    /// Entity has no history at the requested timestamp.
    #[error("entity {0} has no history at timestamp {1}")]
    NoHistoryAtTimestamp(Uuid, i64),

    /// Invalid time range (start > end).
    #[error("invalid time range: start {0} > end {1}")]
    InvalidTimeRange(i64, i64),

    /// Failed to apply a delta patch.
    #[error("failed to apply delta: {0}")]
    DeltaApplicationFailed(String),

    /// Failed to compute a delta.
    #[error("failed to compute delta: {0}")]
    DeltaComputationFailed(String),

    /// Storage operation failed.
    #[error("storage error: {0}")]
    StorageError(String),

    /// Serialization/deserialization failed.
    #[error("serialization error: {0}")]
    SerializationError(String),

    /// Index operation failed.
    #[error("index error: {0}")]
    IndexError(String),

    /// Query execution failed.
    #[error("query execution error: {0}")]
    QueryError(String),

    /// Entity not found.
    #[error("entity not found: {0}")]
    EntityNotFound(Uuid),

    /// Component not found on entity.
    #[error("component {1} not found on entity {0}")]
    ComponentNotFound(Uuid, String),

    /// Delta chain too long.
    #[error("delta chain too long: {0} exceeds maximum of {1}")]
    DeltaChainTooLong(usize, usize),

    /// Checkpoint already exists.
    #[error("checkpoint {0} already exists")]
    CheckpointAlreadyExists(CheckpointId),

    /// Internal error.
    #[error("internal error: {0}")]
    Internal(String),
}

impl TemporalError {
    /// Create a storage error from any error type.
    pub fn storage<E: std::error::Error>(e: E) -> Self {
        Self::StorageError(e.to_string())
    }

    /// Create a serialization error from any error type.
    pub fn serialization<E: std::error::Error>(e: E) -> Self {
        Self::SerializationError(e.to_string())
    }

    /// Create an internal error with a message.
    pub fn internal(msg: impl Into<String>) -> Self {
        Self::Internal(msg.into())
    }
}

/// Result type for temporal operations.
pub type TemporalResult<T> = Result<T, TemporalError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_checkpoint_id_new() {
        let id = CheckpointId::new(42);
        assert_eq!(id.as_u64(), 42);
    }

    #[test]
    fn test_checkpoint_id_display() {
        let id = CheckpointId::new(123);
        assert_eq!(format!("{}", id), "checkpoint:123");
    }

    #[test]
    fn test_checkpoint_id_is_valid() {
        assert!(!CheckpointId::INVALID.is_valid());
        assert!(CheckpointId::FIRST.is_valid());
        assert!(CheckpointId::new(100).is_valid());
    }

    #[test]
    fn test_checkpoint_id_next() {
        let id = CheckpointId::new(5);
        assert_eq!(id.next(), CheckpointId::new(6));
    }

    #[test]
    fn test_checkpoint_id_conversions() {
        let id = CheckpointId::new(42);
        let raw: u64 = id.into();
        assert_eq!(raw, 42);

        let back: CheckpointId = 42u64.into();
        assert_eq!(back, id);
    }

    #[test]
    fn test_checkpoint_id_ordering() {
        let id1 = CheckpointId::new(1);
        let id2 = CheckpointId::new(2);
        assert!(id1 < id2);
    }

    #[test]
    fn test_temporal_error_display() {
        let err = TemporalError::CheckpointNotFound(CheckpointId::new(42));
        assert_eq!(format!("{}", err), "checkpoint not found: checkpoint:42");

        let err = TemporalError::InvalidTimeRange(100, 50);
        assert_eq!(format!("{}", err), "invalid time range: start 100 > end 50");
    }

    #[test]
    fn test_temporal_error_no_history() {
        let entity_id = Uuid::nil();
        let err = TemporalError::NoHistoryAtTimestamp(entity_id, 1000);
        let msg = format!("{}", err);
        assert!(msg.contains("no history at timestamp"));
    }

    #[test]
    fn test_temporal_error_delta_chain_too_long() {
        let err = TemporalError::DeltaChainTooLong(150, 100);
        assert_eq!(
            format!("{}", err),
            "delta chain too long: 150 exceeds maximum of 100"
        );
    }

    #[test]
    fn test_temporal_error_helpers() {
        let err = TemporalError::internal("something went wrong");
        assert!(matches!(err, TemporalError::Internal(_)));

        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file not found");
        let err = TemporalError::storage(io_err);
        assert!(matches!(err, TemporalError::StorageError(_)));
    }
}
