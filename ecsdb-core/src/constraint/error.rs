//! Error types for constraint operations.
//!
//! This module defines the error types that can occur during constraint
//! creation, validation, and enforcement.
//!
//! # Error Types
//!
//! There are two levels of error types:
//!
//! - [`ConstraintError`] - Simple enum for basic error handling
//! - [`ConstraintOperationError`] - Rich error with codes, context, and serialization
//!
//! # Error Codes
//!
//! [`ConstraintErrorCode`] provides numeric codes for programmatic handling:
//!
//! ```
//! use ecsdb_core::constraint::{ConstraintErrorCode, ConstraintOperationError};
//!
//! let err = ConstraintOperationError::already_exists("unique_email");
//! assert_eq!(err.code(), ConstraintErrorCode::AlreadyExists);
//! assert!(!err.is_recoverable());
//! ```
//!
//! # Violation Details
//!
//! [`ViolationDetails`] captures conflict information for uniqueness violations:
//!
//! ```
//! use uuid::Uuid;
//! use ecsdb_core::constraint::{ConstraintId, ViolationDetails};
//!
//! let details = ViolationDetails::new(
//!     ConstraintId::new(),
//!     "unique_email".to_string(),
//!     "User".to_string(),
//!     vec!["email".to_string()],
//!     Uuid::new_v4(),
//! ).with_conflicting_entity(Uuid::new_v4());
//! ```

use std::collections::HashMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{ConstraintId, FieldPath};

/// Error codes for constraint operations.
///
/// Each code has a numeric value in the 1000 range for API responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u32)]
pub enum ConstraintErrorCode {
    /// Constraint not found
    NotFound = 1001,
    /// Constraint already exists
    AlreadyExists = 1002,
    /// Uniqueness violation
    UniqueViolation = 1003,
    /// Invalid field path
    InvalidFieldPath = 1004,
    /// Invalid constraint definition
    InvalidConstraint = 1005,
    /// Component not found
    ComponentNotFound = 1006,
    /// Schema mismatch
    SchemaMismatch = 1007,
    /// Constraint is disabled
    ConstraintDisabled = 1008,
    /// Constraint is invalid
    ConstraintInvalid = 1009,
    /// Serialization error
    SerializationError = 1010,
    /// Deserialization error
    DeserializationError = 1011,
    /// Storage error
    StorageError = 1012,
    /// Validation error
    ValidationError = 1013,
    /// Concurrent modification
    ConcurrentModification = 1014,
    /// Transaction error
    TransactionError = 1015,
    /// Internal error
    InternalError = 1099,
}

impl ConstraintErrorCode {
    /// Check if this error is recoverable.
    ///
    /// Recoverable errors can potentially be resolved by retrying or
    /// modifying the request.
    pub fn is_recoverable(&self) -> bool {
        matches!(
            self,
            ConstraintErrorCode::UniqueViolation
                | ConstraintErrorCode::ConcurrentModification
                | ConstraintErrorCode::ConstraintDisabled
        )
    }

    /// Get a short description of the error code.
    pub fn description(&self) -> &'static str {
        match self {
            ConstraintErrorCode::NotFound => "Constraint not found",
            ConstraintErrorCode::AlreadyExists => "Constraint already exists",
            ConstraintErrorCode::UniqueViolation => "Uniqueness constraint violated",
            ConstraintErrorCode::InvalidFieldPath => "Invalid field path",
            ConstraintErrorCode::InvalidConstraint => "Invalid constraint definition",
            ConstraintErrorCode::ComponentNotFound => "Component not found",
            ConstraintErrorCode::SchemaMismatch => "Schema mismatch",
            ConstraintErrorCode::ConstraintDisabled => "Constraint is disabled",
            ConstraintErrorCode::ConstraintInvalid => "Constraint is invalid",
            ConstraintErrorCode::SerializationError => "Serialization error",
            ConstraintErrorCode::DeserializationError => "Deserialization error",
            ConstraintErrorCode::StorageError => "Storage error",
            ConstraintErrorCode::ValidationError => "Validation error",
            ConstraintErrorCode::ConcurrentModification => "Concurrent modification detected",
            ConstraintErrorCode::TransactionError => "Transaction error",
            ConstraintErrorCode::InternalError => "Internal error",
        }
    }
}

impl fmt::Display for ConstraintErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.description())
    }
}

/// Detailed constraint violation information.
///
/// Captures all relevant context when a uniqueness constraint is violated,
/// including the conflicting entity and the duplicate key values.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViolationDetails {
    /// The constraint that was violated
    pub constraint_id: ConstraintId,
    /// Constraint name for display
    pub constraint_name: String,
    /// Component type
    pub component: String,
    /// Fields involved
    pub fields: Vec<String>,
    /// Entity that caused the violation
    pub entity_id: Uuid,
    /// Entity that already has this key (if known)
    pub conflicting_entity_id: Option<Uuid>,
    /// The duplicate key value (encoded)
    pub duplicate_key: Vec<u8>,
    /// Human-readable key representation
    pub key_display: Option<String>,
}

impl ViolationDetails {
    /// Create new violation details.
    pub fn new(
        constraint_id: ConstraintId,
        constraint_name: String,
        component: String,
        fields: Vec<String>,
        entity_id: Uuid,
    ) -> Self {
        Self {
            constraint_id,
            constraint_name,
            component,
            fields,
            entity_id,
            conflicting_entity_id: None,
            duplicate_key: Vec::new(),
            key_display: None,
        }
    }

    /// Set the conflicting entity that already has this key.
    pub fn with_conflicting_entity(mut self, entity_id: Uuid) -> Self {
        self.conflicting_entity_id = Some(entity_id);
        self
    }

    /// Set the duplicate key value and optional display string.
    pub fn with_duplicate_key(mut self, key: Vec<u8>, display: Option<String>) -> Self {
        self.duplicate_key = key;
        self.key_display = display;
        self
    }
}

/// Context information for errors.
///
/// Provides structured context that can be attached to any error
/// for debugging and diagnostics.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ErrorContext {
    /// Constraint ID (if applicable)
    pub constraint_id: Option<ConstraintId>,
    /// Constraint name (if applicable)
    pub constraint_name: Option<String>,
    /// Component name (if applicable)
    pub component: Option<String>,
    /// Entity ID (if applicable)
    pub entity_id: Option<Uuid>,
    /// Field paths (if applicable)
    pub fields: Vec<String>,
    /// Violation details (for uniqueness violations)
    pub violation: Option<ViolationDetails>,
    /// Additional key-value pairs
    pub extra: HashMap<String, String>,
}

impl ErrorContext {
    /// Create an empty error context.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add constraint information to the context.
    pub fn with_constraint(mut self, id: ConstraintId, name: Option<String>) -> Self {
        self.constraint_id = Some(id);
        self.constraint_name = name;
        self
    }

    /// Add component information to the context.
    pub fn with_component(mut self, component: String) -> Self {
        self.component = Some(component);
        self
    }

    /// Add entity information to the context.
    pub fn with_entity(mut self, entity_id: Uuid) -> Self {
        self.entity_id = Some(entity_id);
        self
    }

    /// Add field information to the context.
    pub fn with_fields(mut self, fields: Vec<String>) -> Self {
        self.fields = fields;
        self
    }

    /// Add violation details to the context.
    pub fn with_violation(mut self, violation: ViolationDetails) -> Self {
        self.violation = Some(violation);
        self
    }

    /// Add extra key-value metadata to the context.
    pub fn with_extra(mut self, key: &str, value: String) -> Self {
        self.extra.insert(key.to_string(), value);
        self
    }
}

/// Comprehensive constraint error type with rich context.
///
/// This error type provides:
/// - Numeric error codes for programmatic handling
/// - Human-readable messages
/// - Structured context for debugging
/// - Serialization for API responses
///
/// # Example
///
/// ```
/// use ecsdb_core::constraint::{ConstraintOperationError, ConstraintErrorCode};
///
/// let err = ConstraintOperationError::already_exists("unique_email");
/// assert_eq!(err.code(), ConstraintErrorCode::AlreadyExists);
/// assert!(!err.is_recoverable());
/// println!("Error: {}", err); // [1002] Constraint with name 'unique_email' already exists
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConstraintOperationError {
    /// Error code
    pub code: ConstraintErrorCode,
    /// Human-readable message
    pub message: String,
    /// Additional context
    pub context: ErrorContext,
    /// Source error message (if wrapping another error)
    pub source_message: Option<String>,
}

impl ConstraintOperationError {
    /// Create a new error with the given code and message.
    pub fn new(code: ConstraintErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            context: ErrorContext::default(),
            source_message: None,
        }
    }

    /// Create an error with context.
    pub fn with_context(
        code: ConstraintErrorCode,
        message: impl Into<String>,
        context: ErrorContext,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            context,
            source_message: None,
        }
    }

    /// Add source error message.
    pub fn with_source(mut self, source: impl fmt::Display) -> Self {
        self.source_message = Some(source.to_string());
        self
    }

    /// Create a not found error.
    pub fn not_found(id: ConstraintId) -> Self {
        Self::with_context(
            ConstraintErrorCode::NotFound,
            format!("Constraint with ID '{}' not found", id),
            ErrorContext::new().with_constraint(id, None),
        )
    }

    /// Create an already exists error.
    pub fn already_exists(name: &str) -> Self {
        Self::with_context(
            ConstraintErrorCode::AlreadyExists,
            format!("Constraint with name '{}' already exists", name),
            ErrorContext::new().with_extra("name", name.to_string()),
        )
    }

    /// Create a unique violation error.
    pub fn unique_violation(details: ViolationDetails) -> Self {
        let message = if let Some(conflicting) = details.conflicting_entity_id {
            format!(
                "Unique constraint '{}' violated: entity {} conflicts with existing entity {}",
                details.constraint_name, details.entity_id, conflicting
            )
        } else {
            format!(
                "Unique constraint '{}' violated for entity {}",
                details.constraint_name, details.entity_id
            )
        };

        Self::with_context(
            ConstraintErrorCode::UniqueViolation,
            message,
            ErrorContext::new()
                .with_constraint(details.constraint_id, Some(details.constraint_name.clone()))
                .with_entity(details.entity_id)
                .with_violation(details),
        )
    }

    /// Create an invalid field path error.
    pub fn invalid_field_path(path: &FieldPath, reason: &str) -> Self {
        Self::with_context(
            ConstraintErrorCode::InvalidFieldPath,
            format!("Invalid field path '{}': {}", path, reason),
            ErrorContext::new().with_fields(vec![path.as_string()]),
        )
    }

    /// Create a component not found error.
    pub fn component_not_found(component: &str) -> Self {
        Self::with_context(
            ConstraintErrorCode::ComponentNotFound,
            format!("Component '{}' not found", component),
            ErrorContext::new().with_component(component.to_string()),
        )
    }

    /// Create a serialization error.
    pub fn serialization(source: impl fmt::Display) -> Self {
        Self::new(
            ConstraintErrorCode::SerializationError,
            "Failed to serialize constraint data",
        )
        .with_source(source)
    }

    /// Create a deserialization error.
    pub fn deserialization(source: impl fmt::Display) -> Self {
        Self::new(
            ConstraintErrorCode::DeserializationError,
            "Failed to deserialize constraint data",
        )
        .with_source(source)
    }

    /// Create a storage error.
    pub fn storage(source: impl fmt::Display) -> Self {
        Self::new(
            ConstraintErrorCode::StorageError,
            "Constraint storage operation failed",
        )
        .with_source(source)
    }

    /// Create a validation error.
    pub fn validation(message: impl Into<String>) -> Self {
        Self::new(ConstraintErrorCode::ValidationError, message)
    }

    /// Create a concurrent modification error.
    pub fn concurrent_modification(constraint_id: ConstraintId) -> Self {
        Self::with_context(
            ConstraintErrorCode::ConcurrentModification,
            "Constraint was modified by another transaction",
            ErrorContext::new().with_constraint(constraint_id, None),
        )
    }

    /// Create a transaction error.
    pub fn transaction(message: impl Into<String>) -> Self {
        Self::new(ConstraintErrorCode::TransactionError, message)
    }

    /// Create an internal error.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ConstraintErrorCode::InternalError, message)
    }

    /// Check if this error is recoverable.
    pub fn is_recoverable(&self) -> bool {
        self.code.is_recoverable()
    }

    /// Get the error code.
    pub fn code(&self) -> ConstraintErrorCode {
        self.code
    }
}

impl fmt::Display for ConstraintOperationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code as u32, self.message)?;
        if let Some(ref source) = self.source_message {
            write!(f, " (caused by: {})", source)?;
        }
        Ok(())
    }
}

impl std::error::Error for ConstraintOperationError {}

/// Result type using the detailed error.
pub type ConstraintOpResult<T> = Result<T, ConstraintOperationError>;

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

/// Convert from the simpler ConstraintError to ConstraintOperationError.
impl From<ConstraintError> for ConstraintOperationError {
    fn from(err: ConstraintError) -> Self {
        match err {
            ConstraintError::NotFound(id) => ConstraintOperationError::not_found(id),
            ConstraintError::AlreadyExists(name) => ConstraintOperationError::already_exists(&name),
            ConstraintError::Violation(msg) => {
                ConstraintOperationError::new(ConstraintErrorCode::UniqueViolation, msg)
            }
            ConstraintError::InvalidFieldPath(msg) => {
                ConstraintOperationError::new(ConstraintErrorCode::InvalidFieldPath, msg)
            }
            ConstraintError::ComponentNotFound(name) => {
                ConstraintOperationError::component_not_found(&name)
            }
            ConstraintError::SerializationFailed(msg) => {
                ConstraintOperationError::new(ConstraintErrorCode::SerializationError, msg)
            }
            ConstraintError::DeserializationFailed(msg) => {
                ConstraintOperationError::new(ConstraintErrorCode::DeserializationError, msg)
            }
            ConstraintError::Disabled => ConstraintOperationError::new(
                ConstraintErrorCode::ConstraintDisabled,
                "Constraint is disabled",
            ),
            ConstraintError::Invalid => ConstraintOperationError::new(
                ConstraintErrorCode::ConstraintInvalid,
                "Constraint is invalid",
            ),
            ConstraintError::EmptyFields => ConstraintOperationError::new(
                ConstraintErrorCode::InvalidConstraint,
                "At least one field is required for a constraint",
            ),
            ConstraintError::StorageError(msg) => {
                ConstraintOperationError::new(ConstraintErrorCode::StorageError, msg)
            }
            ConstraintError::NullNotAllowed(field) => ConstraintOperationError::new(
                ConstraintErrorCode::ValidationError,
                format!("Null value not allowed for field: {}", field),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    // ====== ConstraintError (simple) tests ======

    #[test]
    fn test_constraint_error_display() {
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

        let err = ConstraintError::NullNotAllowed("email".to_string());
        assert!(err.to_string().contains("Null value not allowed"));
    }

    // ====== ConstraintErrorCode tests ======

    #[test]
    fn test_error_code_values() {
        assert_eq!(ConstraintErrorCode::NotFound as u32, 1001);
        assert_eq!(ConstraintErrorCode::AlreadyExists as u32, 1002);
        assert_eq!(ConstraintErrorCode::UniqueViolation as u32, 1003);
        assert_eq!(ConstraintErrorCode::InvalidFieldPath as u32, 1004);
        assert_eq!(ConstraintErrorCode::InvalidConstraint as u32, 1005);
        assert_eq!(ConstraintErrorCode::ComponentNotFound as u32, 1006);
        assert_eq!(ConstraintErrorCode::SchemaMismatch as u32, 1007);
        assert_eq!(ConstraintErrorCode::ConstraintDisabled as u32, 1008);
        assert_eq!(ConstraintErrorCode::ConstraintInvalid as u32, 1009);
        assert_eq!(ConstraintErrorCode::SerializationError as u32, 1010);
        assert_eq!(ConstraintErrorCode::DeserializationError as u32, 1011);
        assert_eq!(ConstraintErrorCode::StorageError as u32, 1012);
        assert_eq!(ConstraintErrorCode::ValidationError as u32, 1013);
        assert_eq!(ConstraintErrorCode::ConcurrentModification as u32, 1014);
        assert_eq!(ConstraintErrorCode::TransactionError as u32, 1015);
        assert_eq!(ConstraintErrorCode::InternalError as u32, 1099);
    }

    #[test]
    fn test_error_code_is_recoverable() {
        // Recoverable errors
        assert!(ConstraintErrorCode::UniqueViolation.is_recoverable());
        assert!(ConstraintErrorCode::ConcurrentModification.is_recoverable());
        assert!(ConstraintErrorCode::ConstraintDisabled.is_recoverable());

        // Non-recoverable errors
        assert!(!ConstraintErrorCode::NotFound.is_recoverable());
        assert!(!ConstraintErrorCode::AlreadyExists.is_recoverable());
        assert!(!ConstraintErrorCode::InvalidFieldPath.is_recoverable());
        assert!(!ConstraintErrorCode::InvalidConstraint.is_recoverable());
        assert!(!ConstraintErrorCode::ComponentNotFound.is_recoverable());
        assert!(!ConstraintErrorCode::SchemaMismatch.is_recoverable());
        assert!(!ConstraintErrorCode::ConstraintInvalid.is_recoverable());
        assert!(!ConstraintErrorCode::SerializationError.is_recoverable());
        assert!(!ConstraintErrorCode::DeserializationError.is_recoverable());
        assert!(!ConstraintErrorCode::StorageError.is_recoverable());
        assert!(!ConstraintErrorCode::ValidationError.is_recoverable());
        assert!(!ConstraintErrorCode::TransactionError.is_recoverable());
        assert!(!ConstraintErrorCode::InternalError.is_recoverable());
    }

    #[test]
    fn test_error_code_description() {
        assert_eq!(
            ConstraintErrorCode::NotFound.description(),
            "Constraint not found"
        );
        assert_eq!(
            ConstraintErrorCode::UniqueViolation.description(),
            "Uniqueness constraint violated"
        );
        assert_eq!(
            ConstraintErrorCode::InternalError.description(),
            "Internal error"
        );
    }

    #[test]
    fn test_error_code_display() {
        let code = ConstraintErrorCode::UniqueViolation;
        assert_eq!(code.to_string(), "Uniqueness constraint violated");
    }

    #[test]
    fn test_error_code_serialization() {
        let code = ConstraintErrorCode::UniqueViolation;
        let json = serde_json::to_string(&code).unwrap();
        assert!(json.contains("UniqueViolation"));

        let deserialized: ConstraintErrorCode = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized, code);
    }

    // ====== ViolationDetails tests ======

    #[test]
    fn test_violation_details_new() {
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();

        let details = ViolationDetails::new(
            constraint_id,
            "unique_email".to_string(),
            "User".to_string(),
            vec!["email".to_string()],
            entity_id,
        );

        assert_eq!(details.constraint_id, constraint_id);
        assert_eq!(details.constraint_name, "unique_email");
        assert_eq!(details.component, "User");
        assert_eq!(details.fields, vec!["email"]);
        assert_eq!(details.entity_id, entity_id);
        assert!(details.conflicting_entity_id.is_none());
        assert!(details.duplicate_key.is_empty());
        assert!(details.key_display.is_none());
    }

    #[test]
    fn test_violation_details_with_conflicting_entity() {
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();
        let conflicting_id = Uuid::new_v4();

        let details = ViolationDetails::new(
            constraint_id,
            "unique_email".to_string(),
            "User".to_string(),
            vec!["email".to_string()],
            entity_id,
        )
        .with_conflicting_entity(conflicting_id);

        assert_eq!(details.conflicting_entity_id, Some(conflicting_id));
    }

    #[test]
    fn test_violation_details_with_duplicate_key() {
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();

        let details = ViolationDetails::new(
            constraint_id,
            "unique_email".to_string(),
            "User".to_string(),
            vec!["email".to_string()],
            entity_id,
        )
        .with_duplicate_key(vec![1, 2, 3], Some("test@example.com".to_string()));

        assert_eq!(details.duplicate_key, vec![1, 2, 3]);
        assert_eq!(details.key_display, Some("test@example.com".to_string()));
    }

    #[test]
    fn test_violation_details_serialization() {
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();

        let details = ViolationDetails::new(
            constraint_id,
            "unique_email".to_string(),
            "User".to_string(),
            vec!["email".to_string()],
            entity_id,
        );

        let json = serde_json::to_string(&details).unwrap();
        let deserialized: ViolationDetails = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.constraint_id, details.constraint_id);
        assert_eq!(deserialized.constraint_name, details.constraint_name);
        assert_eq!(deserialized.component, details.component);
    }

    // ====== ErrorContext tests ======

    #[test]
    fn test_error_context_new() {
        let context = ErrorContext::new();

        assert!(context.constraint_id.is_none());
        assert!(context.constraint_name.is_none());
        assert!(context.component.is_none());
        assert!(context.entity_id.is_none());
        assert!(context.fields.is_empty());
        assert!(context.violation.is_none());
        assert!(context.extra.is_empty());
    }

    #[test]
    fn test_error_context_with_constraint() {
        let id = ConstraintId::new();
        let context = ErrorContext::new().with_constraint(id, Some("test".to_string()));

        assert_eq!(context.constraint_id, Some(id));
        assert_eq!(context.constraint_name, Some("test".to_string()));
    }

    #[test]
    fn test_error_context_with_component() {
        let context = ErrorContext::new().with_component("User".to_string());

        assert_eq!(context.component, Some("User".to_string()));
    }

    #[test]
    fn test_error_context_with_entity() {
        let entity_id = Uuid::new_v4();
        let context = ErrorContext::new().with_entity(entity_id);

        assert_eq!(context.entity_id, Some(entity_id));
    }

    #[test]
    fn test_error_context_with_fields() {
        let context = ErrorContext::new().with_fields(vec!["email".to_string(), "name".to_string()]);

        assert_eq!(context.fields, vec!["email", "name"]);
    }

    #[test]
    fn test_error_context_with_extra() {
        let context = ErrorContext::new()
            .with_extra("key1", "value1".to_string())
            .with_extra("key2", "value2".to_string());

        assert_eq!(context.extra.get("key1"), Some(&"value1".to_string()));
        assert_eq!(context.extra.get("key2"), Some(&"value2".to_string()));
    }

    #[test]
    fn test_error_context_builder_chaining() {
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();

        let context = ErrorContext::new()
            .with_constraint(constraint_id, Some("test".to_string()))
            .with_component("User".to_string())
            .with_entity(entity_id)
            .with_fields(vec!["email".to_string()])
            .with_extra("debug", "info".to_string());

        assert_eq!(context.constraint_id, Some(constraint_id));
        assert_eq!(context.component, Some("User".to_string()));
        assert_eq!(context.entity_id, Some(entity_id));
        assert_eq!(context.fields, vec!["email"]);
        assert_eq!(context.extra.get("debug"), Some(&"info".to_string()));
    }

    #[test]
    fn test_error_context_serialization() {
        let constraint_id = ConstraintId::new();
        let context = ErrorContext::new()
            .with_constraint(constraint_id, Some("test".to_string()))
            .with_component("User".to_string());

        let json = serde_json::to_string(&context).unwrap();
        let deserialized: ErrorContext = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.constraint_id, context.constraint_id);
        assert_eq!(deserialized.component, context.component);
    }

    // ====== ConstraintOperationError tests ======

    #[test]
    fn test_operation_error_new() {
        let err = ConstraintOperationError::new(ConstraintErrorCode::NotFound, "test message");

        assert_eq!(err.code, ConstraintErrorCode::NotFound);
        assert_eq!(err.message, "test message");
        assert!(err.source_message.is_none());
    }

    #[test]
    fn test_operation_error_with_context() {
        let context = ErrorContext::new().with_component("User".to_string());
        let err = ConstraintOperationError::with_context(
            ConstraintErrorCode::ComponentNotFound,
            "Component not found",
            context,
        );

        assert_eq!(err.code, ConstraintErrorCode::ComponentNotFound);
        assert_eq!(err.context.component, Some("User".to_string()));
    }

    #[test]
    fn test_operation_error_with_source() {
        let err = ConstraintOperationError::new(ConstraintErrorCode::StorageError, "storage failed")
            .with_source("io error: file not found");

        assert_eq!(
            err.source_message,
            Some("io error: file not found".to_string())
        );
    }

    #[test]
    fn test_operation_error_not_found() {
        let id = ConstraintId::new();
        let err = ConstraintOperationError::not_found(id);

        assert_eq!(err.code, ConstraintErrorCode::NotFound);
        assert!(err.message.contains(&id.to_string()));
        assert_eq!(err.context.constraint_id, Some(id));
    }

    #[test]
    fn test_operation_error_already_exists() {
        let err = ConstraintOperationError::already_exists("unique_email");

        assert_eq!(err.code, ConstraintErrorCode::AlreadyExists);
        assert!(err.message.contains("unique_email"));
        assert_eq!(
            err.context.extra.get("name"),
            Some(&"unique_email".to_string())
        );
    }

    #[test]
    fn test_operation_error_unique_violation_with_conflicting() {
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();
        let conflicting_id = Uuid::new_v4();

        let details = ViolationDetails::new(
            constraint_id,
            "unique_email".to_string(),
            "User".to_string(),
            vec!["email".to_string()],
            entity_id,
        )
        .with_conflicting_entity(conflicting_id);

        let err = ConstraintOperationError::unique_violation(details);

        assert_eq!(err.code, ConstraintErrorCode::UniqueViolation);
        assert!(err.message.contains("unique_email"));
        assert!(err.message.contains(&entity_id.to_string()));
        assert!(err.message.contains(&conflicting_id.to_string()));
        assert!(err.context.violation.is_some());
    }

    #[test]
    fn test_operation_error_unique_violation_without_conflicting() {
        let constraint_id = ConstraintId::new();
        let entity_id = Uuid::new_v4();

        let details = ViolationDetails::new(
            constraint_id,
            "unique_email".to_string(),
            "User".to_string(),
            vec!["email".to_string()],
            entity_id,
        );

        let err = ConstraintOperationError::unique_violation(details);

        assert_eq!(err.code, ConstraintErrorCode::UniqueViolation);
        assert!(err.message.contains("unique_email"));
        assert!(err.message.contains(&entity_id.to_string()));
    }

    #[test]
    fn test_operation_error_invalid_field_path() {
        let path = FieldPath::new("invalid..path");
        let err = ConstraintOperationError::invalid_field_path(&path, "empty segment");

        assert_eq!(err.code, ConstraintErrorCode::InvalidFieldPath);
        assert!(err.message.contains("invalid..path"));
        assert!(err.message.contains("empty segment"));
    }

    #[test]
    fn test_operation_error_component_not_found() {
        let err = ConstraintOperationError::component_not_found("MissingComponent");

        assert_eq!(err.code, ConstraintErrorCode::ComponentNotFound);
        assert!(err.message.contains("MissingComponent"));
        assert_eq!(
            err.context.component,
            Some("MissingComponent".to_string())
        );
    }

    #[test]
    fn test_operation_error_serialization_helper() {
        let err = ConstraintOperationError::serialization("msgpack error");

        assert_eq!(err.code, ConstraintErrorCode::SerializationError);
        assert_eq!(
            err.source_message,
            Some("msgpack error".to_string())
        );
    }

    #[test]
    fn test_operation_error_deserialization_helper() {
        let err = ConstraintOperationError::deserialization("invalid format");

        assert_eq!(err.code, ConstraintErrorCode::DeserializationError);
        assert_eq!(err.source_message, Some("invalid format".to_string()));
    }

    #[test]
    fn test_operation_error_storage_helper() {
        let err = ConstraintOperationError::storage("disk full");

        assert_eq!(err.code, ConstraintErrorCode::StorageError);
        assert_eq!(err.source_message, Some("disk full".to_string()));
    }

    #[test]
    fn test_operation_error_validation_helper() {
        let err = ConstraintOperationError::validation("field type mismatch");

        assert_eq!(err.code, ConstraintErrorCode::ValidationError);
        assert_eq!(err.message, "field type mismatch");
    }

    #[test]
    fn test_operation_error_concurrent_modification_helper() {
        let id = ConstraintId::new();
        let err = ConstraintOperationError::concurrent_modification(id);

        assert_eq!(err.code, ConstraintErrorCode::ConcurrentModification);
        assert_eq!(err.context.constraint_id, Some(id));
    }

    #[test]
    fn test_operation_error_transaction_helper() {
        let err = ConstraintOperationError::transaction("rollback required");

        assert_eq!(err.code, ConstraintErrorCode::TransactionError);
        assert_eq!(err.message, "rollback required");
    }

    #[test]
    fn test_operation_error_internal_helper() {
        let err = ConstraintOperationError::internal("unexpected state");

        assert_eq!(err.code, ConstraintErrorCode::InternalError);
        assert_eq!(err.message, "unexpected state");
    }

    #[test]
    fn test_operation_error_is_recoverable() {
        let recoverable = ConstraintOperationError::new(
            ConstraintErrorCode::UniqueViolation,
            "duplicate",
        );
        assert!(recoverable.is_recoverable());

        let non_recoverable =
            ConstraintOperationError::new(ConstraintErrorCode::NotFound, "not found");
        assert!(!non_recoverable.is_recoverable());
    }

    #[test]
    fn test_operation_error_code_getter() {
        let err = ConstraintOperationError::new(ConstraintErrorCode::StorageError, "failed");
        assert_eq!(err.code(), ConstraintErrorCode::StorageError);
    }

    #[test]
    fn test_operation_error_display() {
        let err = ConstraintOperationError::new(ConstraintErrorCode::NotFound, "constraint missing");
        let display = err.to_string();

        assert!(display.contains("[1001]"));
        assert!(display.contains("constraint missing"));
    }

    #[test]
    fn test_operation_error_display_with_source() {
        let err = ConstraintOperationError::new(ConstraintErrorCode::StorageError, "storage failed")
            .with_source("io error");
        let display = err.to_string();

        assert!(display.contains("[1012]"));
        assert!(display.contains("storage failed"));
        assert!(display.contains("(caused by: io error)"));
    }

    #[test]
    fn test_operation_error_serialization() {
        let err = ConstraintOperationError::new(ConstraintErrorCode::NotFound, "not found")
            .with_source("lookup failed");

        let json = serde_json::to_string(&err).unwrap();
        let deserialized: ConstraintOperationError = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.code, err.code);
        assert_eq!(deserialized.message, err.message);
        assert_eq!(deserialized.source_message, err.source_message);
    }

    #[test]
    fn test_operation_error_is_error_trait() {
        let err = ConstraintOperationError::new(ConstraintErrorCode::InternalError, "oops");

        // Verify it implements std::error::Error
        fn check_error<E: std::error::Error>(_: &E) {}
        check_error(&err);
    }

    // ====== Conversion tests ======

    #[test]
    fn test_constraint_error_to_operation_error_not_found() {
        let id = ConstraintId::new();
        let simple = ConstraintError::NotFound(id);
        let rich: ConstraintOperationError = simple.into();

        assert_eq!(rich.code, ConstraintErrorCode::NotFound);
        assert_eq!(rich.context.constraint_id, Some(id));
    }

    #[test]
    fn test_constraint_error_to_operation_error_already_exists() {
        let simple = ConstraintError::AlreadyExists("test".to_string());
        let rich: ConstraintOperationError = simple.into();

        assert_eq!(rich.code, ConstraintErrorCode::AlreadyExists);
        assert!(rich.message.contains("test"));
    }

    #[test]
    fn test_constraint_error_to_operation_error_violation() {
        let simple = ConstraintError::Violation("duplicate value".to_string());
        let rich: ConstraintOperationError = simple.into();

        assert_eq!(rich.code, ConstraintErrorCode::UniqueViolation);
        assert_eq!(rich.message, "duplicate value");
    }

    #[test]
    fn test_constraint_error_to_operation_error_invalid_field_path() {
        let simple = ConstraintError::InvalidFieldPath("bad.path".to_string());
        let rich: ConstraintOperationError = simple.into();

        assert_eq!(rich.code, ConstraintErrorCode::InvalidFieldPath);
        assert_eq!(rich.message, "bad.path");
    }

    #[test]
    fn test_constraint_error_to_operation_error_component_not_found() {
        let simple = ConstraintError::ComponentNotFound("Missing".to_string());
        let rich: ConstraintOperationError = simple.into();

        assert_eq!(rich.code, ConstraintErrorCode::ComponentNotFound);
        assert_eq!(rich.context.component, Some("Missing".to_string()));
    }

    #[test]
    fn test_constraint_error_to_operation_error_serialization_failed() {
        let simple = ConstraintError::SerializationFailed("encode error".to_string());
        let rich: ConstraintOperationError = simple.into();

        assert_eq!(rich.code, ConstraintErrorCode::SerializationError);
    }

    #[test]
    fn test_constraint_error_to_operation_error_deserialization_failed() {
        let simple = ConstraintError::DeserializationFailed("decode error".to_string());
        let rich: ConstraintOperationError = simple.into();

        assert_eq!(rich.code, ConstraintErrorCode::DeserializationError);
    }

    #[test]
    fn test_constraint_error_to_operation_error_disabled() {
        let simple = ConstraintError::Disabled;
        let rich: ConstraintOperationError = simple.into();

        assert_eq!(rich.code, ConstraintErrorCode::ConstraintDisabled);
    }

    #[test]
    fn test_constraint_error_to_operation_error_invalid() {
        let simple = ConstraintError::Invalid;
        let rich: ConstraintOperationError = simple.into();

        assert_eq!(rich.code, ConstraintErrorCode::ConstraintInvalid);
    }

    #[test]
    fn test_constraint_error_to_operation_error_empty_fields() {
        let simple = ConstraintError::EmptyFields;
        let rich: ConstraintOperationError = simple.into();

        assert_eq!(rich.code, ConstraintErrorCode::InvalidConstraint);
    }

    #[test]
    fn test_constraint_error_to_operation_error_storage() {
        let simple = ConstraintError::StorageError("disk error".to_string());
        let rich: ConstraintOperationError = simple.into();

        assert_eq!(rich.code, ConstraintErrorCode::StorageError);
    }

    #[test]
    fn test_constraint_error_to_operation_error_null_not_allowed() {
        let simple = ConstraintError::NullNotAllowed("email".to_string());
        let rich: ConstraintOperationError = simple.into();

        assert_eq!(rich.code, ConstraintErrorCode::ValidationError);
        assert!(rich.message.contains("email"));
    }
}
