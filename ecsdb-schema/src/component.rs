//! Component schema types.
//!
//! This module provides the foundational types for the schema registry:
//! - [`SchemaVersion`]: Semantic versioning for schema evolution
//! - [`ComponentSchema`]: Schema definition for ECS components
//! - [`SchemaId`]: Unique identifier for a schema version

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::str::FromStr;

use crate::error::SchemaError;

// ============================================================================
// SchemaVersion
// ============================================================================

/// Semantic version for schema versioning.
///
/// Uses the standard major.minor.patch format:
/// - **Major**: Breaking changes (incompatible)
/// - **Minor**: New features (backward compatible)
/// - **Patch**: Bug fixes (backward compatible)
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::SchemaVersion;
///
/// let v1 = SchemaVersion::initial(); // 1.0.0
/// let v2 = v1.bump_minor(); // 1.1.0
/// let v3 = v2.bump_patch(); // 1.1.1
///
/// assert!(v1.is_compatible_with(&v3)); // Same major version
/// assert_eq!(v3.to_string(), "1.1.1");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SchemaVersion {
    /// Major version - incremented for breaking changes.
    pub major: u32,
    /// Minor version - incremented for new features.
    pub minor: u32,
    /// Patch version - incremented for bug fixes.
    pub patch: u32,
}

impl SchemaVersion {
    /// Creates a new version.
    pub fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self { major, minor, patch }
    }

    /// Creates the initial version (1.0.0).
    pub fn initial() -> Self {
        Self::new(1, 0, 0)
    }

    /// Creates a version from a tuple.
    pub fn from_tuple(version: (u32, u32, u32)) -> Self {
        Self::new(version.0, version.1, version.2)
    }

    /// Returns version as a tuple.
    pub fn as_tuple(&self) -> (u32, u32, u32) {
        (self.major, self.minor, self.patch)
    }

    /// Bumps the major version, resetting minor and patch to 0.
    pub fn bump_major(&self) -> Self {
        Self::new(self.major + 1, 0, 0)
    }

    /// Bumps the minor version, resetting patch to 0.
    pub fn bump_minor(&self) -> Self {
        Self::new(self.major, self.minor + 1, 0)
    }

    /// Bumps the patch version.
    pub fn bump_patch(&self) -> Self {
        Self::new(self.major, self.minor, self.patch + 1)
    }

    /// Checks if this version is compatible with another.
    ///
    /// Versions are compatible if they have the same major version.
    pub fn is_compatible_with(&self, other: &Self) -> bool {
        self.major == other.major
    }

    /// Checks if this version is newer than another.
    pub fn is_newer_than(&self, other: &Self) -> bool {
        self > other
    }

    /// Checks if this is a pre-release version (0.x.x).
    pub fn is_prerelease(&self) -> bool {
        self.major == 0
    }
}

impl Default for SchemaVersion {
    fn default() -> Self {
        Self::initial()
    }
}

impl std::fmt::Display for SchemaVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl FromStr for SchemaVersion {
    type Err = SchemaError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = s.split('.').collect();
        if parts.len() != 3 {
            return Err(SchemaError::InvalidVersion(format!(
                "Expected 3 parts (major.minor.patch), got {}: '{}'",
                parts.len(),
                s
            )));
        }

        let major = parts[0]
            .parse()
            .map_err(|_| SchemaError::InvalidVersion(format!("Invalid major version: '{}'", s)))?;
        let minor = parts[1]
            .parse()
            .map_err(|_| SchemaError::InvalidVersion(format!("Invalid minor version: '{}'", s)))?;
        let patch = parts[2]
            .parse()
            .map_err(|_| SchemaError::InvalidVersion(format!("Invalid patch version: '{}'", s)))?;

        Ok(Self::new(major, minor, patch))
    }
}

impl PartialOrd for SchemaVersion {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SchemaVersion {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match self.major.cmp(&other.major) {
            std::cmp::Ordering::Equal => match self.minor.cmp(&other.minor) {
                std::cmp::Ordering::Equal => self.patch.cmp(&other.patch),
                ord => ord,
            },
            ord => ord,
        }
    }
}

// ============================================================================
// SchemaId
// ============================================================================

/// Unique identifier for a schema version.
///
/// Combines the component name with a specific version.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::{SchemaId, SchemaVersion};
///
/// let id = SchemaId::new("Position", SchemaVersion::new(1, 2, 0));
/// assert_eq!(id.to_string(), "Position@1.2.0");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SchemaId {
    /// Component name.
    pub name: String,
    /// Schema version.
    pub version: SchemaVersion,
}

impl SchemaId {
    /// Creates a new schema ID.
    pub fn new(name: impl Into<String>, version: SchemaVersion) -> Self {
        Self {
            name: name.into(),
            version,
        }
    }

    /// Creates a schema ID with the initial version (1.0.0).
    pub fn initial(name: impl Into<String>) -> Self {
        Self::new(name, SchemaVersion::initial())
    }

    /// Parses a schema ID from "Name@version" format.
    pub fn parse(s: &str) -> Result<Self, SchemaError> {
        let parts: Vec<&str> = s.split('@').collect();
        if parts.len() != 2 {
            return Err(SchemaError::InvalidVersion(format!(
                "Expected 'name@version' format, got: '{}'",
                s
            )));
        }

        let name = parts[0].to_string();
        if name.is_empty() {
            return Err(SchemaError::InvalidVersion(
                "Schema name cannot be empty".to_string(),
            ));
        }

        let version = SchemaVersion::from_str(parts[1])?;
        Ok(Self { name, version })
    }
}

impl std::fmt::Display for SchemaId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}@{}", self.name, self.version)
    }
}

impl FromStr for SchemaId {
    type Err = SchemaError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

// ============================================================================
// ComponentSchema
// ============================================================================

/// A component schema definition.
///
/// Defines the structure of an ECS component using JSON Schema (draft-07).
/// Schemas are versioned and can evolve over time while maintaining
/// compatibility tracking.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::{ComponentSchema, SchemaVersion};
/// use serde_json::json;
///
/// let schema = ComponentSchema::new("Position", json!({
///     "type": "object",
///     "properties": {
///         "x": { "type": "number" },
///         "y": { "type": "number" },
///         "z": { "type": "number" }
///     },
///     "required": ["x", "y"]
/// }))
/// .with_description("3D position component");
///
/// assert_eq!(schema.name, "Position");
/// assert_eq!(schema.version, SchemaVersion::initial());
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentSchema {
    /// Unique component name (e.g., "Position", "Health", "Inventory").
    pub name: String,

    /// Schema version using semantic versioning.
    pub version: SchemaVersion,

    /// JSON Schema defining the component structure.
    pub schema: JsonValue,

    /// When this schema version was created.
    pub created_at: DateTime<Utc>,

    /// When this schema was deprecated (if applicable).
    pub deprecated_at: Option<DateTime<Utc>>,

    /// Reference to the previous version this migrates from.
    pub migration_from: Option<SchemaVersion>,

    /// Human-readable description.
    pub description: Option<String>,
}

impl ComponentSchema {
    /// Creates a new schema with the given name and JSON Schema.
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

    /// Creates a schema with a specific creation timestamp (for testing).
    pub fn new_with_timestamp(
        name: impl Into<String>,
        schema: JsonValue,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            name: name.into(),
            version: SchemaVersion::initial(),
            schema,
            created_at,
            deprecated_at: None,
            migration_from: None,
            description: None,
        }
    }

    /// Sets the version.
    pub fn with_version(mut self, version: SchemaVersion) -> Self {
        self.version = version;
        self
    }

    /// Sets the description.
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Sets the migration source version.
    pub fn with_migration_from(mut self, from: SchemaVersion) -> Self {
        self.migration_from = Some(from);
        self
    }

    /// Sets the creation timestamp.
    pub fn with_created_at(mut self, created_at: DateTime<Utc>) -> Self {
        self.created_at = created_at;
        self
    }

    /// Gets the unique identifier for this schema version.
    pub fn id(&self) -> SchemaId {
        SchemaId {
            name: self.name.clone(),
            version: self.version.clone(),
        }
    }

    /// Checks if this schema is deprecated.
    pub fn is_deprecated(&self) -> bool {
        self.deprecated_at.is_some()
    }

    /// Marks this schema as deprecated.
    pub fn deprecate(&mut self) {
        if self.deprecated_at.is_none() {
            self.deprecated_at = Some(Utc::now());
        }
    }

    /// Marks this schema as deprecated with a specific timestamp.
    pub fn deprecate_at(&mut self, at: DateTime<Utc>) {
        self.deprecated_at = Some(at);
    }

    /// Checks if this schema is compatible with another version.
    ///
    /// Schemas are compatible if they have the same name and
    /// the same major version.
    pub fn is_compatible_with(&self, other: &Self) -> bool {
        self.name == other.name && self.version.is_compatible_with(&other.version)
    }

    /// Serializes the schema for storage.
    ///
    /// Uses JSON internally since `serde_json::Value` doesn't work with bincode.
    pub fn to_bytes(&self) -> Result<Vec<u8>, SchemaError> {
        serde_json::to_vec(self).map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }

    /// Deserializes a schema from storage.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SchemaError> {
        serde_json::from_slice(bytes).map_err(|e| SchemaError::DeserializationFailed(e.to_string()))
    }

    /// Serializes the schema to JSON.
    pub fn to_json(&self) -> Result<String, SchemaError> {
        serde_json::to_string(self).map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }

    /// Serializes the schema to pretty JSON.
    pub fn to_json_pretty(&self) -> Result<String, SchemaError> {
        serde_json::to_string_pretty(self)
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }

    /// Deserializes a schema from JSON.
    pub fn from_json(json: &str) -> Result<Self, SchemaError> {
        serde_json::from_str(json).map_err(|e| SchemaError::DeserializationFailed(e.to_string()))
    }

    /// Creates a new version of this schema with bumped version.
    pub fn new_version(&self, schema: JsonValue, bump: VersionBump) -> Self {
        let new_version = match bump {
            VersionBump::Major => self.version.bump_major(),
            VersionBump::Minor => self.version.bump_minor(),
            VersionBump::Patch => self.version.bump_patch(),
        };

        Self {
            name: self.name.clone(),
            version: new_version,
            schema,
            created_at: Utc::now(),
            deprecated_at: None,
            migration_from: Some(self.version.clone()),
            description: self.description.clone(),
        }
    }
}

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

// ============================================================================
// VersionBump
// ============================================================================

/// Type of version bump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionBump {
    /// Bump major version (breaking change).
    Major,
    /// Bump minor version (new feature).
    Minor,
    /// Bump patch version (bug fix).
    Patch,
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // ========================================================================
    // SchemaVersion tests
    // ========================================================================

    #[test]
    fn test_schema_version_new() {
        let v = SchemaVersion::new(1, 2, 3);
        assert_eq!(v.major, 1);
        assert_eq!(v.minor, 2);
        assert_eq!(v.patch, 3);
    }

    #[test]
    fn test_schema_version_initial() {
        let v = SchemaVersion::initial();
        assert_eq!(v, SchemaVersion::new(1, 0, 0));
    }

    #[test]
    fn test_schema_version_default() {
        let v = SchemaVersion::default();
        assert_eq!(v, SchemaVersion::initial());
    }

    #[test]
    fn test_schema_version_from_tuple() {
        let v = SchemaVersion::from_tuple((2, 3, 4));
        assert_eq!(v.as_tuple(), (2, 3, 4));
    }

    #[test]
    fn test_schema_version_bump_major() {
        let v = SchemaVersion::new(1, 2, 3).bump_major();
        assert_eq!(v, SchemaVersion::new(2, 0, 0));
    }

    #[test]
    fn test_schema_version_bump_minor() {
        let v = SchemaVersion::new(1, 2, 3).bump_minor();
        assert_eq!(v, SchemaVersion::new(1, 3, 0));
    }

    #[test]
    fn test_schema_version_bump_patch() {
        let v = SchemaVersion::new(1, 2, 3).bump_patch();
        assert_eq!(v, SchemaVersion::new(1, 2, 4));
    }

    #[test]
    fn test_schema_version_is_compatible() {
        let v1 = SchemaVersion::new(1, 0, 0);
        let v2 = SchemaVersion::new(1, 5, 3);
        let v3 = SchemaVersion::new(2, 0, 0);

        assert!(v1.is_compatible_with(&v2));
        assert!(v2.is_compatible_with(&v1));
        assert!(!v1.is_compatible_with(&v3));
    }

    #[test]
    fn test_schema_version_is_newer_than() {
        let v1 = SchemaVersion::new(1, 0, 0);
        let v2 = SchemaVersion::new(1, 1, 0);
        let v3 = SchemaVersion::new(2, 0, 0);

        assert!(v2.is_newer_than(&v1));
        assert!(v3.is_newer_than(&v2));
        assert!(!v1.is_newer_than(&v2));
    }

    #[test]
    fn test_schema_version_is_prerelease() {
        assert!(SchemaVersion::new(0, 1, 0).is_prerelease());
        assert!(!SchemaVersion::new(1, 0, 0).is_prerelease());
    }

    #[test]
    fn test_schema_version_display() {
        let v = SchemaVersion::new(1, 2, 3);
        assert_eq!(v.to_string(), "1.2.3");
    }

    #[test]
    fn test_schema_version_from_str() {
        let v: SchemaVersion = "1.2.3".parse().unwrap();
        assert_eq!(v, SchemaVersion::new(1, 2, 3));
    }

    #[test]
    fn test_schema_version_from_str_invalid() {
        assert!(SchemaVersion::from_str("1.2").is_err());
        assert!(SchemaVersion::from_str("1.2.3.4").is_err());
        assert!(SchemaVersion::from_str("a.b.c").is_err());
        assert!(SchemaVersion::from_str("").is_err());
    }

    #[test]
    fn test_schema_version_ordering() {
        let versions = vec![
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(1, 0, 1),
            SchemaVersion::new(1, 1, 0),
            SchemaVersion::new(2, 0, 0),
        ];

        for i in 0..versions.len() - 1 {
            assert!(versions[i] < versions[i + 1]);
        }
    }

    #[test]
    fn test_schema_version_hash() {
        use std::collections::HashSet;

        let mut set = HashSet::new();
        set.insert(SchemaVersion::new(1, 0, 0));
        set.insert(SchemaVersion::new(1, 0, 0)); // Duplicate

        assert_eq!(set.len(), 1);
    }

    #[test]
    fn test_schema_version_serialization() {
        let v = SchemaVersion::new(1, 2, 3);
        let json = serde_json::to_string(&v).unwrap();
        let restored: SchemaVersion = serde_json::from_str(&json).unwrap();
        assert_eq!(v, restored);
    }

    // ========================================================================
    // SchemaId tests
    // ========================================================================

    #[test]
    fn test_schema_id_new() {
        let id = SchemaId::new("Position", SchemaVersion::new(1, 2, 0));
        assert_eq!(id.name, "Position");
        assert_eq!(id.version, SchemaVersion::new(1, 2, 0));
    }

    #[test]
    fn test_schema_id_initial() {
        let id = SchemaId::initial("Health");
        assert_eq!(id.name, "Health");
        assert_eq!(id.version, SchemaVersion::initial());
    }

    #[test]
    fn test_schema_id_display() {
        let id = SchemaId::new("Position", SchemaVersion::new(1, 2, 3));
        assert_eq!(id.to_string(), "Position@1.2.3");
    }

    #[test]
    fn test_schema_id_parse() {
        let id = SchemaId::parse("Position@1.2.3").unwrap();
        assert_eq!(id.name, "Position");
        assert_eq!(id.version, SchemaVersion::new(1, 2, 3));
    }

    #[test]
    fn test_schema_id_from_str() {
        let id: SchemaId = "Health@2.0.0".parse().unwrap();
        assert_eq!(id.name, "Health");
        assert_eq!(id.version, SchemaVersion::new(2, 0, 0));
    }

    #[test]
    fn test_schema_id_parse_invalid() {
        assert!(SchemaId::parse("Position").is_err());
        assert!(SchemaId::parse("Position@1.2").is_err());
        assert!(SchemaId::parse("@1.2.3").is_err());
        assert!(SchemaId::parse("Position@1@2@3").is_err());
    }

    #[test]
    fn test_schema_id_hash() {
        use std::collections::HashSet;

        let mut set = HashSet::new();
        set.insert(SchemaId::new("Position", SchemaVersion::new(1, 0, 0)));
        set.insert(SchemaId::new("Position", SchemaVersion::new(1, 0, 0)));

        assert_eq!(set.len(), 1);
    }

    #[test]
    fn test_schema_id_serialization() {
        let id = SchemaId::new("Velocity", SchemaVersion::new(2, 1, 0));
        let json = serde_json::to_string(&id).unwrap();
        let restored: SchemaId = serde_json::from_str(&json).unwrap();
        assert_eq!(id, restored);
    }

    // ========================================================================
    // ComponentSchema tests
    // ========================================================================

    fn sample_schema() -> JsonValue {
        json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" },
                "y": { "type": "number" }
            },
            "required": ["x", "y"]
        })
    }

    #[test]
    fn test_component_schema_new() {
        let schema = ComponentSchema::new("Position", sample_schema());
        assert_eq!(schema.name, "Position");
        assert_eq!(schema.version, SchemaVersion::initial());
        assert!(schema.deprecated_at.is_none());
        assert!(schema.migration_from.is_none());
        assert!(schema.description.is_none());
    }

    #[test]
    fn test_component_schema_builder() {
        let schema = ComponentSchema::new("Position", sample_schema())
            .with_version(SchemaVersion::new(2, 0, 0))
            .with_description("A 2D position")
            .with_migration_from(SchemaVersion::new(1, 0, 0));

        assert_eq!(schema.version, SchemaVersion::new(2, 0, 0));
        assert_eq!(schema.description, Some("A 2D position".to_string()));
        assert_eq!(schema.migration_from, Some(SchemaVersion::new(1, 0, 0)));
    }

    #[test]
    fn test_component_schema_id() {
        let schema = ComponentSchema::new("Health", sample_schema())
            .with_version(SchemaVersion::new(1, 2, 3));

        let id = schema.id();
        assert_eq!(id.name, "Health");
        assert_eq!(id.version, SchemaVersion::new(1, 2, 3));
    }

    #[test]
    fn test_component_schema_deprecation() {
        let mut schema = ComponentSchema::new("OldComponent", sample_schema());
        assert!(!schema.is_deprecated());

        schema.deprecate();
        assert!(schema.is_deprecated());
        assert!(schema.deprecated_at.is_some());
    }

    #[test]
    fn test_component_schema_compatibility() {
        let v1 = ComponentSchema::new("Position", sample_schema())
            .with_version(SchemaVersion::new(1, 0, 0));
        let v2 = ComponentSchema::new("Position", sample_schema())
            .with_version(SchemaVersion::new(1, 5, 0));
        let v3 = ComponentSchema::new("Position", sample_schema())
            .with_version(SchemaVersion::new(2, 0, 0));
        let other = ComponentSchema::new("Velocity", sample_schema())
            .with_version(SchemaVersion::new(1, 0, 0));

        assert!(v1.is_compatible_with(&v2));
        assert!(!v1.is_compatible_with(&v3));
        assert!(!v1.is_compatible_with(&other));
    }

    #[test]
    fn test_component_schema_equality() {
        let s1 = ComponentSchema::new("Position", sample_schema())
            .with_version(SchemaVersion::new(1, 0, 0));
        let s2 = ComponentSchema::new("Position", sample_schema())
            .with_version(SchemaVersion::new(1, 0, 0))
            .with_description("Different description");

        // Equality is based only on name and version
        assert_eq!(s1, s2);
    }

    #[test]
    fn test_component_schema_hash() {
        use std::collections::HashSet;

        let s1 = ComponentSchema::new("Position", sample_schema());
        let s2 = ComponentSchema::new("Position", sample_schema())
            .with_description("Different");

        let mut set = HashSet::new();
        set.insert(s1);
        set.insert(s2); // Same name+version, should not add

        assert_eq!(set.len(), 1);
    }

    #[test]
    fn test_component_schema_bincode_roundtrip() {
        let schema = ComponentSchema::new("Position", sample_schema())
            .with_version(SchemaVersion::new(1, 2, 3))
            .with_description("Test schema");

        let bytes = schema.to_bytes().unwrap();
        let restored = ComponentSchema::from_bytes(&bytes).unwrap();

        assert_eq!(schema.name, restored.name);
        assert_eq!(schema.version, restored.version);
        assert_eq!(schema.description, restored.description);
        assert_eq!(schema.schema, restored.schema);
    }

    #[test]
    fn test_component_schema_json_roundtrip() {
        let schema = ComponentSchema::new("Health", json!({
            "type": "object",
            "properties": {
                "current": { "type": "integer" },
                "max": { "type": "integer" }
            }
        }))
        .with_description("Health component");

        let json = schema.to_json().unwrap();
        let restored = ComponentSchema::from_json(&json).unwrap();

        assert_eq!(schema.name, restored.name);
        assert_eq!(schema.version, restored.version);
    }

    #[test]
    fn test_component_schema_json_pretty() {
        let schema = ComponentSchema::new("Test", json!({"type": "object"}));
        let pretty = schema.to_json_pretty().unwrap();
        assert!(pretty.contains('\n')); // Pretty format has newlines
    }

    #[test]
    fn test_component_schema_new_version() {
        let v1 = ComponentSchema::new("Position", sample_schema());
        let new_schema = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" },
                "y": { "type": "number" },
                "z": { "type": "number" }
            }
        });

        let v2 = v1.new_version(new_schema.clone(), VersionBump::Minor);
        assert_eq!(v2.name, "Position");
        assert_eq!(v2.version, SchemaVersion::new(1, 1, 0));
        assert_eq!(v2.migration_from, Some(SchemaVersion::new(1, 0, 0)));
        assert_eq!(v2.schema, new_schema);
    }

    #[test]
    fn test_component_schema_new_version_major() {
        let v1 = ComponentSchema::new("Test", sample_schema())
            .with_version(SchemaVersion::new(1, 5, 3));

        let v2 = v1.new_version(json!({}), VersionBump::Major);
        assert_eq!(v2.version, SchemaVersion::new(2, 0, 0));
    }

    #[test]
    fn test_component_schema_new_version_patch() {
        let v1 = ComponentSchema::new("Test", sample_schema())
            .with_version(SchemaVersion::new(1, 5, 3));

        let v2 = v1.new_version(json!({}), VersionBump::Patch);
        assert_eq!(v2.version, SchemaVersion::new(1, 5, 4));
    }

    // ========================================================================
    // Property tests
    // ========================================================================

    mod proptests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn test_version_roundtrip_display(major in 0u32..1000, minor in 0u32..1000, patch in 0u32..1000) {
                let v = SchemaVersion::new(major, minor, patch);
                let s = v.to_string();
                let parsed: SchemaVersion = s.parse().unwrap();
                prop_assert_eq!(v, parsed);
            }

            #[test]
            fn test_version_ordering_transitive(
                a in (0u32..100, 0u32..100, 0u32..100),
                b in (0u32..100, 0u32..100, 0u32..100),
                c in (0u32..100, 0u32..100, 0u32..100)
            ) {
                let va = SchemaVersion::from_tuple(a);
                let vb = SchemaVersion::from_tuple(b);
                let vc = SchemaVersion::from_tuple(c);

                // Transitivity: if a <= b and b <= c, then a <= c
                if va <= vb && vb <= vc {
                    prop_assert!(va <= vc);
                }
            }

            #[test]
            fn test_version_compatibility_reflexive(major in 0u32..1000, minor in 0u32..1000, patch in 0u32..1000) {
                let v = SchemaVersion::new(major, minor, patch);
                prop_assert!(v.is_compatible_with(&v));
            }

            #[test]
            fn test_schema_id_roundtrip(name in "[A-Za-z][A-Za-z0-9]*", major in 0u32..100, minor in 0u32..100, patch in 0u32..100) {
                let id = SchemaId::new(&name, SchemaVersion::new(major, minor, patch));
                let s = id.to_string();
                let parsed: SchemaId = s.parse().unwrap();
                prop_assert_eq!(id, parsed);
            }
        }
    }
}
