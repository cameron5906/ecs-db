# TICKET-14-001: UniqueConstraint Type

## Metadata
- **Sprint:** 14
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-07-001
- **Blocks:** TICKET-14-002, TICKET-14-003, TICKET-14-004, TICKET-14-005

## Description
Define the `UniqueConstraint` type that represents a uniqueness constraint on one or more component fields. Uniqueness constraints ensure that no two entities can have the same values for the specified fields within a component. The constraint definition includes the component name, field paths, and optional scope (global or per-archetype).

## Acceptance Criteria
- [ ] `UniqueConstraint` struct with component and field specifications
- [ ] Support for single-field and compound (multi-field) constraints
- [ ] Constraint naming for error messages and management
- [ ] Serialization for persistent storage
- [ ] Constraint scope (global vs scoped)
- [ ] Constraint status (active, disabled, pending)
- [ ] Validation of field paths against schema

## Technical Details

### Data Structures
```rust
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Unique identifier for a constraint
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ConstraintId(pub Uuid);

impl ConstraintId {
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    pub fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }
}

impl Default for ConstraintId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for ConstraintId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Scope of a uniqueness constraint
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConstraintScope {
    /// Constraint applies globally across all entities
    Global,
    /// Constraint applies within entities that have a specific component
    WithinComponent(String),
    /// Constraint applies within a specific archetype
    WithinArchetype(String),
}

impl Default for ConstraintScope {
    fn default() -> Self {
        ConstraintScope::Global
    }
}

/// Status of a constraint
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConstraintStatus {
    /// Constraint is active and being enforced
    Active,
    /// Constraint is disabled (not enforced)
    Disabled,
    /// Constraint is being built (during creation on existing data)
    Building,
    /// Constraint is invalid (e.g., schema changed)
    Invalid,
}

impl Default for ConstraintStatus {
    fn default() -> Self {
        ConstraintStatus::Active
    }
}

/// A field path within a component (supports nested fields)
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FieldPath {
    /// Path segments (e.g., ["address", "city"] for address.city)
    pub segments: Vec<String>,
}

impl FieldPath {
    pub fn new(path: impl Into<String>) -> Self {
        let path_str = path.into();
        Self {
            segments: path_str.split('.').map(|s| s.to_string()).collect(),
        }
    }

    pub fn from_segments(segments: Vec<String>) -> Self {
        Self { segments }
    }

    /// Check if this is a simple (non-nested) field path
    pub fn is_simple(&self) -> bool {
        self.segments.len() == 1
    }

    /// Get the field path as a dot-separated string
    pub fn as_string(&self) -> String {
        self.segments.join(".")
    }

    /// Get the root field name
    pub fn root(&self) -> Option<&str> {
        self.segments.first().map(|s| s.as_str())
    }
}

impl std::fmt::Display for FieldPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_string())
    }
}

/// Definition of fields included in a unique constraint
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UniqueFields {
    /// Ordered list of field paths (order matters for compound keys)
    pub fields: Vec<FieldPath>,
}

impl UniqueFields {
    pub fn single(field: impl Into<String>) -> Self {
        Self {
            fields: vec![FieldPath::new(field)],
        }
    }

    pub fn compound(fields: Vec<impl Into<String>>) -> Self {
        Self {
            fields: fields.into_iter().map(FieldPath::new).collect(),
        }
    }

    /// Check if this is a single-field constraint
    pub fn is_single(&self) -> bool {
        self.fields.len() == 1
    }

    /// Get the number of fields
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    /// Check if empty
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Get field paths as strings for display
    pub fn field_names(&self) -> Vec<String> {
        self.fields.iter().map(|f| f.as_string()).collect()
    }
}

/// A uniqueness constraint on a component
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UniqueConstraint {
    /// Unique identifier for this constraint
    pub id: ConstraintId,
    /// Human-readable name for the constraint
    pub name: String,
    /// Component this constraint applies to
    pub component: String,
    /// Fields that must be unique
    pub fields: UniqueFields,
    /// Scope of the constraint
    pub scope: ConstraintScope,
    /// Current status
    pub status: ConstraintStatus,
    /// When the constraint was created
    pub created_at: DateTime<Utc>,
    /// When the constraint was last modified
    pub modified_at: DateTime<Utc>,
    /// Optional description
    pub description: Option<String>,
    /// Whether null values are considered equal (true) or distinct (false)
    pub nulls_equal: bool,
}

impl UniqueConstraint {
    /// Create a new unique constraint on a single field
    pub fn on_field(component: impl Into<String>, field: impl Into<String>) -> Self {
        let component = component.into();
        let field = field.into();
        let name = format!("{}_{}_unique", component, field.replace('.', "_"));

        Self {
            id: ConstraintId::new(),
            name,
            component,
            fields: UniqueFields::single(field),
            scope: ConstraintScope::Global,
            status: ConstraintStatus::Active,
            created_at: Utc::now(),
            modified_at: Utc::now(),
            description: None,
            nulls_equal: false,
        }
    }

    /// Create a new compound unique constraint
    pub fn on_fields(component: impl Into<String>, fields: Vec<impl Into<String>>) -> Self {
        let component = component.into();
        let field_names: Vec<String> = fields.into_iter().map(|f| f.into()).collect();
        let name = format!(
            "{}_{}_unique",
            component,
            field_names.join("_").replace('.', "_")
        );

        Self {
            id: ConstraintId::new(),
            name,
            component,
            fields: UniqueFields::compound(field_names),
            scope: ConstraintScope::Global,
            status: ConstraintStatus::Active,
            created_at: Utc::now(),
            modified_at: Utc::now(),
            description: None,
            nulls_equal: false,
        }
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    pub fn with_scope(mut self, scope: ConstraintScope) -> Self {
        self.scope = scope;
        self
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn with_nulls_equal(mut self, nulls_equal: bool) -> Self {
        self.nulls_equal = nulls_equal;
        self
    }

    /// Check if this is a single-field constraint
    pub fn is_single_field(&self) -> bool {
        self.fields.is_single()
    }

    /// Check if the constraint is currently active
    pub fn is_active(&self) -> bool {
        self.status == ConstraintStatus::Active
    }

    /// Disable the constraint
    pub fn disable(&mut self) {
        self.status = ConstraintStatus::Disabled;
        self.modified_at = Utc::now();
    }

    /// Enable the constraint
    pub fn enable(&mut self) {
        self.status = ConstraintStatus::Active;
        self.modified_at = Utc::now();
    }

    /// Mark as invalid
    pub fn invalidate(&mut self) {
        self.status = ConstraintStatus::Invalid;
        self.modified_at = Utc::now();
    }

    /// Serialize for storage
    pub fn to_bytes(&self) -> Result<Vec<u8>, ConstraintError> {
        bincode::serialize(self).map_err(|e| ConstraintError::SerializationFailed(e.to_string()))
    }

    /// Deserialize from storage
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ConstraintError> {
        bincode::deserialize(bytes)
            .map_err(|e| ConstraintError::DeserializationFailed(e.to_string()))
    }
}

impl PartialEq for UniqueConstraint {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for UniqueConstraint {}

impl std::hash::Hash for UniqueConstraint {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

/// Errors related to constraints
#[derive(Debug, Clone, thiserror::Error)]
pub enum ConstraintError {
    #[error("Constraint not found: {0}")]
    NotFound(ConstraintId),

    #[error("Constraint already exists: {0}")]
    AlreadyExists(String),

    #[error("Constraint violation: {0}")]
    Violation(String),

    #[error("Invalid field path: {0}")]
    InvalidFieldPath(String),

    #[error("Component not found: {0}")]
    ComponentNotFound(String),

    #[error("Serialization failed: {0}")]
    SerializationFailed(String),

    #[error("Deserialization failed: {0}")]
    DeserializationFailed(String),

    #[error("Constraint is disabled")]
    Disabled,

    #[error("Constraint is invalid")]
    Invalid,
}

/// Builder for creating constraints with fluent API
pub struct UniqueConstraintBuilder {
    component: String,
    fields: Vec<String>,
    name: Option<String>,
    scope: ConstraintScope,
    description: Option<String>,
    nulls_equal: bool,
}

impl UniqueConstraintBuilder {
    pub fn new(component: impl Into<String>) -> Self {
        Self {
            component: component.into(),
            fields: Vec::new(),
            name: None,
            scope: ConstraintScope::Global,
            description: None,
            nulls_equal: false,
        }
    }

    pub fn field(mut self, field: impl Into<String>) -> Self {
        self.fields.push(field.into());
        self
    }

    pub fn fields(mut self, fields: Vec<impl Into<String>>) -> Self {
        self.fields.extend(fields.into_iter().map(|f| f.into()));
        self
    }

    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn global(mut self) -> Self {
        self.scope = ConstraintScope::Global;
        self
    }

    pub fn within_component(mut self, component: impl Into<String>) -> Self {
        self.scope = ConstraintScope::WithinComponent(component.into());
        self
    }

    pub fn description(mut self, desc: impl Into<String>) -> Self {
        self.description = Some(desc.into());
        self
    }

    pub fn nulls_equal(mut self) -> Self {
        self.nulls_equal = true;
        self
    }

    pub fn build(self) -> Result<UniqueConstraint, ConstraintError> {
        if self.fields.is_empty() {
            return Err(ConstraintError::InvalidFieldPath(
                "At least one field is required".to_string(),
            ));
        }

        let mut constraint = if self.fields.len() == 1 {
            UniqueConstraint::on_field(&self.component, &self.fields[0])
        } else {
            UniqueConstraint::on_fields(&self.component, self.fields)
        };

        if let Some(name) = self.name {
            constraint = constraint.with_name(name);
        }

        constraint = constraint
            .with_scope(self.scope)
            .with_nulls_equal(self.nulls_equal);

        if let Some(desc) = self.description {
            constraint = constraint.with_description(desc);
        }

        Ok(constraint)
    }
}
```

### Implementation Notes
- FieldPath supports nested field access using dot notation
- Compound constraints maintain field order for consistent key generation
- Scope allows constraints within specific contexts
- nulls_equal controls whether NULL values are considered duplicates
- Builder pattern provides ergonomic constraint creation
- Serialization uses bincode for efficient storage
- Status tracking enables constraint lifecycle management

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/constraint/mod.rs` | Create | Module root with exports |
| `ecsdb-core/src/constraint/types.rs` | Create | UniqueConstraint and related types |
| `ecsdb-core/src/constraint/error.rs` | Create | ConstraintError enum |
| `ecsdb-core/src/lib.rs` | Modify | Add constraint module |

## Testing Requirements
- [ ] Unit tests for single-field constraint creation
- [ ] Unit tests for compound constraint creation
- [ ] Unit tests for FieldPath parsing and formatting
- [ ] Unit tests for constraint builder
- [ ] Unit tests for serialization round-trip
- [ ] Unit tests for scope variations
- [ ] Unit tests for status transitions

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
