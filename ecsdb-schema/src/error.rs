//! Schema-related error types.

use thiserror::Error;

/// Errors related to schema operations.
#[derive(Debug, Clone, Error)]
pub enum SchemaError {
    /// Invalid version string format.
    #[error("Invalid version string: {0}")]
    InvalidVersion(String),

    /// Schema not found in registry.
    #[error("Schema not found: {0}")]
    NotFound(String),

    /// Schema already exists in registry.
    #[error("Schema already exists: {0}")]
    AlreadyExists(String),

    /// Serialization failed.
    #[error("Serialization failed: {0}")]
    SerializationFailed(String),

    /// Deserialization failed.
    #[error("Deserialization failed: {0}")]
    DeserializationFailed(String),

    /// Invalid schema structure.
    #[error("Invalid schema: {0}")]
    InvalidSchema(String),

    /// Schema validation failed.
    #[error("Validation failed: {0}")]
    ValidationFailed(String),

    /// Schema is deprecated and cannot be used.
    #[error("Schema is deprecated: {0}")]
    Deprecated(String),

    /// Incompatible schema versions.
    #[error("Incompatible versions: {0}")]
    IncompatibleVersions(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_display() {
        let err = SchemaError::InvalidVersion("1.2".to_string());
        assert_eq!(err.to_string(), "Invalid version string: 1.2");

        let err = SchemaError::NotFound("Position".to_string());
        assert_eq!(err.to_string(), "Schema not found: Position");

        let err = SchemaError::AlreadyExists("Health@1.0.0".to_string());
        assert_eq!(err.to_string(), "Schema already exists: Health@1.0.0");
    }

    #[test]
    fn test_error_clone() {
        let err = SchemaError::InvalidVersion("bad".to_string());
        let cloned = err.clone();
        assert_eq!(err.to_string(), cloned.to_string());
    }
}
