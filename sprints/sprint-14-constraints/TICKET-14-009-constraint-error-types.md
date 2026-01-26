# TICKET-14-009: Constraint Error Types

## Metadata
- **Sprint:** 14
- **Priority:** P1
- **Complexity:** S
- **Depends On:** TICKET-14-001
- **Blocks:** TICKET-14-010, TICKET-14-011

## Description
Define comprehensive error types for constraint operations that provide clear, actionable error messages. Errors must include sufficient context to diagnose issues, identify conflicting entities, and guide users toward resolution. The error types should integrate with the broader ECSdb error handling strategy.

## Acceptance Criteria
- [ ] Rich error types for all failure modes
- [ ] Contextual information in errors
- [ ] User-friendly error messages
- [ ] Error categorization (recoverable vs fatal)
- [ ] Error codes for programmatic handling
- [ ] Integration with standard error traits
- [ ] Serialization support for API responses

## Technical Details

### Data Structures
```rust
use std::fmt;
use uuid::Uuid;
use serde::{Deserialize, Serialize};

use crate::constraint::{ConstraintId, FieldPath};

/// Error codes for constraint operations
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
    /// Check if this error is recoverable
    pub fn is_recoverable(&self) -> bool {
        matches!(
            self,
            ConstraintErrorCode::UniqueViolation
                | ConstraintErrorCode::ConcurrentModification
                | ConstraintErrorCode::ConstraintDisabled
        )
    }

    /// Get a short description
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

/// Detailed constraint violation information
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

    pub fn with_conflicting_entity(mut self, entity_id: Uuid) -> Self {
        self.conflicting_entity_id = Some(entity_id);
        self
    }

    pub fn with_duplicate_key(mut self, key: Vec<u8>, display: Option<String>) -> Self {
        self.duplicate_key = key;
        self.key_display = display;
        self
    }
}

/// Comprehensive constraint error type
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

/// Context information for errors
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
    pub extra: std::collections::HashMap<String, String>,
}

impl ErrorContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_constraint(mut self, id: ConstraintId, name: Option<String>) -> Self {
        self.constraint_id = Some(id);
        self.constraint_name = name;
        self
    }

    pub fn with_component(mut self, component: String) -> Self {
        self.component = Some(component);
        self
    }

    pub fn with_entity(mut self, entity_id: Uuid) -> Self {
        self.entity_id = Some(entity_id);
        self
    }

    pub fn with_fields(mut self, fields: Vec<String>) -> Self {
        self.fields = fields;
        self
    }

    pub fn with_violation(mut self, violation: ViolationDetails) -> Self {
        self.violation = Some(violation);
        self
    }

    pub fn with_extra(mut self, key: &str, value: String) -> Self {
        self.extra.insert(key.to_string(), value);
        self
    }
}

impl ConstraintOperationError {
    /// Create a new error
    pub fn new(code: ConstraintErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            context: ErrorContext::default(),
            source_message: None,
        }
    }

    /// Create with context
    pub fn with_context(code: ConstraintErrorCode, message: impl Into<String>, context: ErrorContext) -> Self {
        Self {
            code,
            message: message.into(),
            context,
            source_message: None,
        }
    }

    /// Add source error
    pub fn with_source(mut self, source: impl fmt::Display) -> Self {
        self.source_message = Some(source.to_string());
        self
    }

    /// Create a not found error
    pub fn not_found(id: ConstraintId) -> Self {
        Self::with_context(
            ConstraintErrorCode::NotFound,
            format!("Constraint with ID '{}' not found", id),
            ErrorContext::new().with_constraint(id, None),
        )
    }

    /// Create an already exists error
    pub fn already_exists(name: &str) -> Self {
        Self::with_context(
            ConstraintErrorCode::AlreadyExists,
            format!("Constraint with name '{}' already exists", name),
            ErrorContext::new().with_extra("name", name.to_string()),
        )
    }

    /// Create a unique violation error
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

    /// Create an invalid field path error
    pub fn invalid_field_path(path: &FieldPath, reason: &str) -> Self {
        Self::with_context(
            ConstraintErrorCode::InvalidFieldPath,
            format!("Invalid field path '{}': {}", path, reason),
            ErrorContext::new().with_fields(vec![path.as_string()]),
        )
    }

    /// Create a component not found error
    pub fn component_not_found(component: &str) -> Self {
        Self::with_context(
            ConstraintErrorCode::ComponentNotFound,
            format!("Component '{}' not found", component),
            ErrorContext::new().with_component(component.to_string()),
        )
    }

    /// Create a serialization error
    pub fn serialization(source: impl fmt::Display) -> Self {
        Self::new(
            ConstraintErrorCode::SerializationError,
            "Failed to serialize constraint data",
        )
        .with_source(source)
    }

    /// Create a deserialization error
    pub fn deserialization(source: impl fmt::Display) -> Self {
        Self::new(
            ConstraintErrorCode::DeserializationError,
            "Failed to deserialize constraint data",
        )
        .with_source(source)
    }

    /// Create a storage error
    pub fn storage(source: impl fmt::Display) -> Self {
        Self::new(
            ConstraintErrorCode::StorageError,
            "Constraint storage operation failed",
        )
        .with_source(source)
    }

    /// Check if this error is recoverable
    pub fn is_recoverable(&self) -> bool {
        self.code.is_recoverable()
    }

    /// Get the error code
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

/// Convert from the simpler ConstraintError
impl From<crate::constraint::ConstraintError> for ConstraintOperationError {
    fn from(err: crate::constraint::ConstraintError) -> Self {
        match err {
            crate::constraint::ConstraintError::NotFound(id) => {
                ConstraintOperationError::not_found(id)
            }
            crate::constraint::ConstraintError::AlreadyExists(name) => {
                ConstraintOperationError::already_exists(&name)
            }
            crate::constraint::ConstraintError::Violation(msg) => {
                ConstraintOperationError::new(ConstraintErrorCode::UniqueViolation, msg)
            }
            crate::constraint::ConstraintError::InvalidFieldPath(msg) => {
                ConstraintOperationError::new(ConstraintErrorCode::InvalidFieldPath, msg)
            }
            crate::constraint::ConstraintError::ComponentNotFound(name) => {
                ConstraintOperationError::component_not_found(&name)
            }
            crate::constraint::ConstraintError::SerializationFailed(msg) => {
                ConstraintOperationError::new(ConstraintErrorCode::SerializationError, msg)
            }
            crate::constraint::ConstraintError::DeserializationFailed(msg) => {
                ConstraintOperationError::new(ConstraintErrorCode::DeserializationError, msg)
            }
            crate::constraint::ConstraintError::Disabled => {
                ConstraintOperationError::new(
                    ConstraintErrorCode::ConstraintDisabled,
                    "Constraint is disabled",
                )
            }
            crate::constraint::ConstraintError::Invalid => {
                ConstraintOperationError::new(
                    ConstraintErrorCode::ConstraintInvalid,
                    "Constraint is invalid",
                )
            }
        }
    }
}

/// Result type using the detailed error
pub type ConstraintOpResult<T> = Result<T, ConstraintOperationError>;
```

### Implementation Notes
- Error codes enable programmatic handling
- Rich context helps with debugging
- ViolationDetails provides full conflict info
- Serialization enables API error responses
- Display impl provides user-friendly messages
- Recoverable flag guides retry logic
- Conversion from simple errors maintains compatibility

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/constraint/error.rs` | Modify | Extended error types |
| `ecsdb-core/src/constraint/mod.rs` | Modify | Re-export error types |

## Testing Requirements
- [ ] Unit tests for error creation
- [ ] Unit tests for error display formatting
- [ ] Unit tests for error serialization
- [ ] Unit tests for error code classification
- [ ] Unit tests for context building
- [ ] Unit tests for error conversion

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
