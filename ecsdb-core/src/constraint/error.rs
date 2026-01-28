//! Error types for constraint operations.
//!
//! This module defines the error types that can occur during constraint
//! creation, validation, and enforcement.

use super::ConstraintId;

/// Errors related to constraints.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ConstraintError {
    /// Constraint with the given ID was not found.
    #[error("Constraint not found: {0}")]
    NotFound(ConstraintId),

    /// A constraint with the same name already exists.
    #[error("Constraint already exists: {0}")]
    AlreadyExists(String),

    /// A constraint violation occurred (duplicate value).
    #[error("Constraint violation: {0}")]
    Violation(String),

    /// The specified field path is invalid.
    #[error("Invalid field path: {0}")]
    InvalidFieldPath(String),

    /// The referenced component was not found.
    #[error("Component not found: {0}")]
    ComponentNotFound(String),

    /// Serialization of constraint data failed.
    #[error("Serialization failed: {0}")]
    SerializationFailed(String),

    /// Deserialization of constraint data failed.
    #[error("Deserialization failed: {0}")]
    DeserializationFailed(String),

    /// Operation attempted on a disabled constraint.
    #[error("Constraint is disabled")]
    Disabled,

    /// Operation attempted on an invalid constraint.
    #[error("Constraint is invalid")]
    Invalid,

    /// Empty fields specified for constraint.
    #[error("At least one field is required for a constraint")]
    EmptyFields,

    /// Storage operation failed.
    #[error("Storage error: {0}")]
    StorageError(String),

    /// Null value not allowed for field.
    #[error("Null value not allowed for field: {0}")]
    NullNotAllowed(String),
}

/// Result type for constraint operations.
pub type ConstraintResult<T> = Result<T, ConstraintError>;

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn test_error_display() {
        let id = ConstraintId::from_uuid(Uuid::nil());
        let err = ConstraintError::NotFound(id);
        assert!(err.to_string().contains("not found"));

        let err = ConstraintError::AlreadyExists("test_constraint".to_string());
        assert!(err.to_string().contains("already exists"));

        let err = ConstraintError::Violation("duplicate value".to_string());
        assert!(err.to_string().contains("violation"));

        let err = ConstraintError::InvalidFieldPath("bad.path".to_string());
        assert!(err.to_string().contains("Invalid field path"));

        let err = ConstraintError::ComponentNotFound("Missing".to_string());
        assert!(err.to_string().contains("Component not found"));

        let err = ConstraintError::SerializationFailed("encode error".to_string());
        assert!(err.to_string().contains("Serialization failed"));

        let err = ConstraintError::DeserializationFailed("decode error".to_string());
        assert!(err.to_string().contains("Deserialization failed"));

        let err = ConstraintError::Disabled;
        assert!(err.to_string().contains("disabled"));

        let err = ConstraintError::Invalid;
        assert!(err.to_string().contains("invalid"));

        let err = ConstraintError::EmptyFields;
        assert!(err.to_string().contains("At least one field"));

        let err = ConstraintError::StorageError("io error".to_string());
        assert!(err.to_string().contains("Storage error"));
    }
}
