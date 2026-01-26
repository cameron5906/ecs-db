# TICKET-07-001: ComponentSchema Type

## Metadata
- **Sprint:** 07
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-02-001
- **Blocks:** TICKET-07-002, TICKET-07-003, TICKET-07-004

## Description
Define the `ComponentSchema` struct that represents a versioned schema for an ECS component. This is the foundational type for the entire schema registry system. Each component in the system must have a registered schema that defines its structure, and schemas can evolve over time through versioning.

## Acceptance Criteria
- [ ] `ComponentSchema` struct defined with all required fields
- [ ] Schema supports JSON Schema draft-07 specification
- [ ] Version field uses semantic versioning
- [ ] Created timestamp uses UTC
- [ ] Optional deprecation timestamp
- [ ] Migration reference to previous version
- [ ] Serialization to/from bytes for storage
- [ ] Schema equality based on name + version

## Technical Details

### Data Structures
```rust
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

/// Semantic version for schema versioning
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SchemaVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl SchemaVersion {
    pub fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self { major, minor, patch }
    }

    pub fn initial() -> Self {
        Self::new(1, 0, 0)
    }

    pub fn bump_major(&self) -> Self {
        Self::new(self.major + 1, 0, 0)
    }

    pub fn bump_minor(&self) -> Self {
        Self::new(self.major, self.minor + 1, 0)
    }

    pub fn bump_patch(&self) -> Self {
        Self::new(self.major, self.minor, self.patch + 1)
    }

    pub fn is_compatible_with(&self, other: &Self) -> bool {
        self.major == other.major
    }
}

impl std::fmt::Display for SchemaVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl std::str::FromStr for SchemaVersion {
    type Err = SchemaError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = s.split('.').collect();
        if parts.len() != 3 {
            return Err(SchemaError::InvalidVersion(s.to_string()));
        }
        Ok(Self {
            major: parts[0].parse().map_err(|_| SchemaError::InvalidVersion(s.to_string()))?,
            minor: parts[1].parse().map_err(|_| SchemaError::InvalidVersion(s.to_string()))?,
            patch: parts[2].parse().map_err(|_| SchemaError::InvalidVersion(s.to_string()))?,
        })
    }
}

/// A component schema definition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentSchema {
    /// Unique component name (e.g., "Position", "Health", "Inventory")
    pub name: String,

    /// Schema version using semantic versioning
    pub version: SchemaVersion,

    /// JSON Schema defining the component structure
    pub schema: JsonValue,

    /// When this schema version was created
    pub created_at: DateTime<Utc>,

    /// When this schema was deprecated (if applicable)
    pub deprecated_at: Option<DateTime<Utc>>,

    /// Reference to the previous version this migrates from
    pub migration_from: Option<SchemaVersion>,

    /// Human-readable description
    pub description: Option<String>,
}

impl ComponentSchema {
    pub fn new(name: impl Into<String>, schema: JsonValue) -> Self {
        Self {
            name: name.into(),
            version: SchemaVersion::initial(),
            schema,
            created_at: Utc::now(),
            deprecated_at: None,
            migration_from: None,
            description: None,
        }
    }

    pub fn with_version(mut self, version: SchemaVersion) -> Self {
        self.version = version;
        self
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn with_migration_from(mut self, from: SchemaVersion) -> Self {
        self.migration_from = Some(from);
        self
    }

    /// Unique identifier for this schema version
    pub fn id(&self) -> SchemaId {
        SchemaId {
            name: self.name.clone(),
            version: self.version.clone(),
        }
    }

    /// Check if this schema is deprecated
    pub fn is_deprecated(&self) -> bool {
        self.deprecated_at.is_some()
    }

    /// Check if this schema is compatible with another version
    pub fn is_compatible_with(&self, other: &Self) -> bool {
        self.name == other.name && self.version.is_compatible_with(&other.version)
    }

    /// Serialize for storage
    pub fn to_bytes(&self) -> Result<Vec<u8>, SchemaError> {
        bincode::serialize(self).map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }

    /// Deserialize from storage
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SchemaError> {
        bincode::deserialize(bytes).map_err(|e| SchemaError::DeserializationFailed(e.to_string()))
    }
}

/// Unique identifier for a schema (name + version)
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SchemaId {
    pub name: String,
    pub version: SchemaVersion,
}

impl SchemaId {
    pub fn new(name: impl Into<String>, version: SchemaVersion) -> Self {
        Self {
            name: name.into(),
            version,
        }
    }

    pub fn latest(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: SchemaVersion::initial(),
        }
    }
}

impl std::fmt::Display for SchemaId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}@{}", self.name, self.version)
    }
}

/// Errors related to schema operations
#[derive(Debug, Clone, thiserror::Error)]
pub enum SchemaError {
    #[error("Invalid version string: {0}")]
    InvalidVersion(String),

    #[error("Schema not found: {0}")]
    NotFound(String),

    #[error("Schema already exists: {0}")]
    AlreadyExists(String),

    #[error("Serialization failed: {0}")]
    SerializationFailed(String),

    #[error("Deserialization failed: {0}")]
    DeserializationFailed(String),

    #[error("Invalid schema: {0}")]
    InvalidSchema(String),
}
```

### Interfaces/Traits
```rust
impl PartialEq for ComponentSchema {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.version == other.version
    }
}

impl Eq for ComponentSchema {}

impl std::hash::Hash for ComponentSchema {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name.hash(state);
        self.version.hash(state);
    }
}
```

### Implementation Notes
- Use `serde_json::Value` for the JSON Schema to allow flexibility
- The `jsonschema` crate validation will be handled in a separate ticket
- `bincode` is used for efficient binary serialization for storage
- Schema names should follow conventions (PascalCase recommended)
- Version comparison uses semver rules for compatibility checking
- Created timestamp is automatically set on construction

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-schema/Cargo.toml` | Create | Crate manifest with dependencies |
| `ecsdb-schema/src/lib.rs` | Create | Crate root with module exports |
| `ecsdb-schema/src/component.rs` | Create | ComponentSchema implementation |
| `ecsdb-schema/src/error.rs` | Create | SchemaError enum |

## Testing Requirements
- [ ] Unit tests for SchemaVersion parsing and comparison
- [ ] Unit tests for ComponentSchema construction
- [ ] Unit tests for serialization round-trip
- [ ] Unit tests for schema equality
- [ ] Unit tests for version bumping
- [ ] Property tests for version ordering

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types
- [ ] Code reviewed
