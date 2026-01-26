# TICKET-07-002: SchemaRegistry Trait

## Metadata
- **Sprint:** 07
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-07-001
- **Blocks:** TICKET-07-008, TICKET-07-009, TICKET-07-010

## Description
Define the `SchemaRegistry` trait that provides the interface for registering, retrieving, and managing component schemas. This trait establishes the contract that all schema registry implementations must fulfill, enabling both in-memory and persistent storage backends.

## Acceptance Criteria
- [ ] `SchemaRegistry` trait defined with all CRUD operations
- [ ] `ValidationResult` type for schema validation feedback
- [ ] Support for retrieving latest version of a schema
- [ ] Support for retrieving specific version of a schema
- [ ] List all registered schemas
- [ ] Deprecation support
- [ ] Async-ready design (using async_trait)

## Technical Details

### Data Structures
```rust
use crate::component::{ComponentSchema, SchemaId, SchemaVersion, SchemaError};
use std::collections::HashMap;

/// Result of validating data against a schema
#[derive(Debug, Clone)]
pub struct ValidationResult {
    /// Whether validation passed
    pub is_valid: bool,
    /// List of validation errors (empty if valid)
    pub errors: Vec<ValidationError>,
    /// Schema that was validated against
    pub schema_id: SchemaId,
}

impl ValidationResult {
    pub fn valid(schema_id: SchemaId) -> Self {
        Self {
            is_valid: true,
            errors: Vec::new(),
            schema_id,
        }
    }

    pub fn invalid(schema_id: SchemaId, errors: Vec<ValidationError>) -> Self {
        Self {
            is_valid: false,
            errors,
            schema_id,
        }
    }

    pub fn merge(mut self, other: ValidationResult) -> Self {
        self.is_valid = self.is_valid && other.is_valid;
        self.errors.extend(other.errors);
        self
    }
}

/// A single validation error
#[derive(Debug, Clone)]
pub struct ValidationError {
    /// JSON path to the invalid field
    pub path: String,
    /// Description of the error
    pub message: String,
    /// Expected value or type
    pub expected: Option<String>,
    /// Actual value found
    pub actual: Option<String>,
}

impl ValidationError {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
            expected: None,
            actual: None,
        }
    }

    pub fn with_expected(mut self, expected: impl Into<String>) -> Self {
        self.expected = Some(expected.into());
        self
    }

    pub fn with_actual(mut self, actual: impl Into<String>) -> Self {
        self.actual = Some(actual.into());
        self
    }
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path, self.message)?;
        if let Some(ref expected) = self.expected {
            write!(f, " (expected: {})", expected)?;
        }
        if let Some(ref actual) = self.actual {
            write!(f, " (got: {})", actual)?;
        }
        Ok(())
    }
}

/// Schema listing with metadata
#[derive(Debug, Clone)]
pub struct SchemaInfo {
    /// Component name
    pub name: String,
    /// All available versions
    pub versions: Vec<SchemaVersion>,
    /// Latest version
    pub latest: SchemaVersion,
    /// Whether the latest version is deprecated
    pub is_deprecated: bool,
}

/// Options for listing schemas
#[derive(Debug, Clone, Default)]
pub struct ListOptions {
    /// Include deprecated schemas
    pub include_deprecated: bool,
    /// Filter by name prefix
    pub name_prefix: Option<String>,
    /// Maximum results
    pub limit: Option<usize>,
    /// Offset for pagination
    pub offset: usize,
}

impl ListOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn include_deprecated(mut self) -> Self {
        self.include_deprecated = true;
        self
    }

    pub fn with_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.name_prefix = Some(prefix.into());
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
}
```

### Interfaces/Traits
```rust
use async_trait::async_trait;
use serde_json::Value as JsonValue;

/// Registry for managing component schemas
#[async_trait]
pub trait SchemaRegistry: Send + Sync {
    /// Register a new schema or new version of existing schema
    ///
    /// Returns error if:
    /// - Schema with same name and version already exists
    /// - Schema JSON is invalid
    /// - Version is not greater than existing versions
    async fn register(&self, schema: ComponentSchema) -> Result<SchemaId, SchemaError>;

    /// Get the latest version of a schema by name
    ///
    /// Returns None if no schema with this name exists
    async fn get(&self, name: &str) -> Result<Option<ComponentSchema>, SchemaError>;

    /// Get a specific version of a schema
    ///
    /// Returns None if this exact version doesn't exist
    async fn get_version(
        &self,
        name: &str,
        version: &SchemaVersion
    ) -> Result<Option<ComponentSchema>, SchemaError>;

    /// Get schema by its unique ID (name + version)
    async fn get_by_id(&self, id: &SchemaId) -> Result<Option<ComponentSchema>, SchemaError> {
        self.get_version(&id.name, &id.version).await
    }

    /// List all registered schemas
    async fn list(&self, options: ListOptions) -> Result<Vec<SchemaInfo>, SchemaError>;

    /// List all versions of a specific schema
    async fn list_versions(&self, name: &str) -> Result<Vec<SchemaVersion>, SchemaError>;

    /// Deprecate a schema version
    ///
    /// Deprecated schemas can still be read but cannot be used for new entities
    async fn deprecate(
        &self,
        name: &str,
        version: &SchemaVersion
    ) -> Result<(), SchemaError>;

    /// Check if a schema exists
    async fn exists(&self, name: &str) -> Result<bool, SchemaError> {
        Ok(self.get(name).await?.is_some())
    }

    /// Check if a specific version exists
    async fn version_exists(
        &self,
        name: &str,
        version: &SchemaVersion
    ) -> Result<bool, SchemaError> {
        Ok(self.get_version(name, version).await?.is_some())
    }

    /// Validate data against the latest schema version
    async fn validate(
        &self,
        name: &str,
        data: &JsonValue
    ) -> Result<ValidationResult, SchemaError>;

    /// Validate data against a specific schema version
    async fn validate_version(
        &self,
        name: &str,
        version: &SchemaVersion,
        data: &JsonValue,
    ) -> Result<ValidationResult, SchemaError>;
}

/// Extension trait for batch operations
#[async_trait]
pub trait SchemaRegistryBatch: SchemaRegistry {
    /// Register multiple schemas atomically
    async fn register_batch(
        &self,
        schemas: Vec<ComponentSchema>
    ) -> Result<Vec<SchemaId>, SchemaError>;

    /// Validate multiple components against their schemas
    async fn validate_batch(
        &self,
        components: HashMap<String, JsonValue>,
    ) -> Result<HashMap<String, ValidationResult>, SchemaError>;
}
```

### Implementation Notes
- Use `async_trait` for async methods in the trait
- Default implementations provided where possible
- `ValidationResult` aggregates multiple errors for better UX
- `ListOptions` supports pagination for large registries
- Separation of concerns: validation logic goes in separate module
- Thread-safe design with `Send + Sync` bounds

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-schema/src/traits.rs` | Create | SchemaRegistry trait definition |
| `ecsdb-schema/src/validation.rs` | Create | ValidationResult types |
| `ecsdb-schema/src/lib.rs` | Modify | Export new modules |
| `ecsdb-schema/Cargo.toml` | Modify | Add async-trait dependency |

## Testing Requirements
- [ ] Unit tests for ValidationResult construction
- [ ] Unit tests for ValidationError formatting
- [ ] Unit tests for ListOptions builder pattern
- [ ] Mock implementation for trait testing
- [ ] Integration tests with mock registry

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types and trait methods
- [ ] Code reviewed
