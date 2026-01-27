//! Entity schema version tracking.
//!
//! This module provides tracking of which schema version was used when an entity's
//! component was created or modified. This is essential for:
//! - Schema migrations (knowing which entities need migration)
//! - Temporal queries (using correct schema for historical data)
//! - Data integrity (validating with the correct schema version)
//!
//! # Overview
//!
//! Each entity can have multiple components, and each component may have been
//! created or last modified with a different schema version. The tracking system
//! records and queries these relationships.
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_schema::tracking::{EntitySchemaVersions, SchemaVersionQuery};
//! use ecsdb_schema::SchemaVersion;
//!
//! // Track schema versions for an entity
//! let mut versions = EntitySchemaVersions::new();
//! versions.set_version("Position", SchemaVersion::initial());
//! versions.set_version("Health", SchemaVersion::new(2, 0, 0));
//!
//! // Query for entities using old schemas
//! let query = SchemaVersionQuery::new("Position")
//!     .older_than(SchemaVersion::new(2, 0, 0));
//! ```

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::component::SchemaVersion;
use crate::error::SchemaError;

// ============================================================================
// EntitySchemaVersions
// ============================================================================

/// Tracks which schema version was used for each component in an entity.
///
/// This structure maintains a mapping from component names to the schema
/// versions that were used when the component data was last written.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::tracking::EntitySchemaVersions;
/// use ecsdb_schema::SchemaVersion;
///
/// let mut versions = EntitySchemaVersions::new();
/// versions.set_version("Position", SchemaVersion::initial());
/// versions.set_version("Health", SchemaVersion::new(2, 0, 0));
///
/// assert_eq!(versions.get_version("Position"), Some(&SchemaVersion::initial()));
/// assert_eq!(versions.len(), 2);
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EntitySchemaVersions {
    /// Map of component name to schema version used.
    component_versions: HashMap<String, SchemaVersion>,
    /// When this tracking was last updated.
    pub updated_at: DateTime<Utc>,
}

impl EntitySchemaVersions {
    /// Creates a new empty version tracker.
    pub fn new() -> Self {
        Self {
            component_versions: HashMap::new(),
            updated_at: Utc::now(),
        }
    }

    /// Creates with a specific timestamp.
    pub fn with_timestamp(updated_at: DateTime<Utc>) -> Self {
        Self {
            component_versions: HashMap::new(),
            updated_at,
        }
    }

    /// Sets the schema version for a component.
    pub fn set_version(&mut self, component: impl Into<String>, version: SchemaVersion) {
        self.component_versions.insert(component.into(), version);
        self.updated_at = Utc::now();
    }

    /// Gets the schema version for a component.
    pub fn get_version(&self, component: &str) -> Option<&SchemaVersion> {
        self.component_versions.get(component)
    }

    /// Removes a component from tracking.
    pub fn remove_component(&mut self, component: &str) -> Option<SchemaVersion> {
        let removed = self.component_versions.remove(component);
        if removed.is_some() {
            self.updated_at = Utc::now();
        }
        removed
    }

    /// Checks if a component is tracked.
    pub fn has_component(&self, component: &str) -> bool {
        self.component_versions.contains_key(component)
    }

    /// Returns the number of tracked components.
    pub fn len(&self) -> usize {
        self.component_versions.len()
    }

    /// Returns true if no components are tracked.
    pub fn is_empty(&self) -> bool {
        self.component_versions.is_empty()
    }

    /// Returns an iterator over component names and versions.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &SchemaVersion)> {
        self.component_versions.iter()
    }

    /// Returns an iterator over component names.
    pub fn components(&self) -> impl Iterator<Item = &String> {
        self.component_versions.keys()
    }

    /// Returns an iterator over versions.
    pub fn versions(&self) -> impl Iterator<Item = &SchemaVersion> {
        self.component_versions.values()
    }

    /// Merges another set of versions into this one.
    pub fn merge(&mut self, other: EntitySchemaVersions) {
        for (component, version) in other.component_versions {
            self.component_versions.insert(component, version);
        }
        self.updated_at = Utc::now();
    }

    /// Clears all tracked versions.
    pub fn clear(&mut self) {
        self.component_versions.clear();
        self.updated_at = Utc::now();
    }

    /// Serializes to bytes.
    pub fn to_bytes(&self) -> Result<Vec<u8>, SchemaError> {
        serde_json::to_vec(self).map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }

    /// Deserializes from bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SchemaError> {
        serde_json::from_slice(bytes).map_err(|e| SchemaError::DeserializationFailed(e.to_string()))
    }
}

impl Default for EntitySchemaVersions {
    fn default() -> Self {
        Self::new()
    }
}

impl FromIterator<(String, SchemaVersion)> for EntitySchemaVersions {
    fn from_iter<T: IntoIterator<Item = (String, SchemaVersion)>>(iter: T) -> Self {
        let mut versions = Self::new();
        for (component, version) in iter {
            versions.component_versions.insert(component, version);
        }
        versions
    }
}

// ============================================================================
// EntityMetadata
// ============================================================================

/// Extended entity metadata that includes schema version tracking.
///
/// Contains all metadata about an entity including which schema versions
/// were used for each component.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EntityMetadata {
    /// The entity's unique identifier.
    pub entity_id: Uuid,
    /// Schema versions used for each component.
    pub schema_versions: EntitySchemaVersions,
    /// When the entity was created.
    pub created_at: DateTime<Utc>,
    /// When the entity was last modified.
    pub modified_at: DateTime<Utc>,
}

impl EntityMetadata {
    /// Creates new metadata for an entity.
    pub fn new(entity_id: Uuid) -> Self {
        let now = Utc::now();
        Self {
            entity_id,
            schema_versions: EntitySchemaVersions::new(),
            created_at: now,
            modified_at: now,
        }
    }

    /// Creates metadata with a specific timestamp.
    pub fn with_timestamp(entity_id: Uuid, created_at: DateTime<Utc>) -> Self {
        Self {
            entity_id,
            schema_versions: EntitySchemaVersions::with_timestamp(created_at),
            created_at,
            modified_at: created_at,
        }
    }

    /// Records a schema version for a component.
    pub fn record_component_version(&mut self, component: &str, version: SchemaVersion) {
        self.schema_versions.set_version(component, version);
        self.modified_at = Utc::now();
    }

    /// Gets the schema version for a component.
    pub fn get_component_version(&self, component: &str) -> Option<&SchemaVersion> {
        self.schema_versions.get_version(component)
    }

    /// Marks the entity as modified.
    pub fn touch(&mut self) {
        self.modified_at = Utc::now();
    }

    /// Serializes to bytes.
    pub fn to_bytes(&self) -> Result<Vec<u8>, SchemaError> {
        serde_json::to_vec(self).map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }

    /// Deserializes from bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SchemaError> {
        serde_json::from_slice(bytes).map_err(|e| SchemaError::DeserializationFailed(e.to_string()))
    }
}

// ============================================================================
// SchemaVersionQuery
// ============================================================================

/// Query filter for finding entities by schema version.
///
/// Supports filtering by exact version, versions older than a threshold,
/// and filtering for deprecated schemas only.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::tracking::SchemaVersionQuery;
/// use ecsdb_schema::SchemaVersion;
///
/// // Find entities using exactly version 1.0.0
/// let query = SchemaVersionQuery::new("Position")
///     .with_version(SchemaVersion::initial());
///
/// // Find entities using versions older than 2.0.0
/// let query = SchemaVersionQuery::new("Position")
///     .older_than(SchemaVersion::new(2, 0, 0));
///
/// // Find entities using deprecated schemas
/// let query = SchemaVersionQuery::new("Position")
///     .deprecated_only();
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaVersionQuery {
    /// Component to filter by.
    pub component: String,
    /// Version to match (exact).
    pub version: Option<SchemaVersion>,
    /// Find entities using versions older than this.
    pub older_than: Option<SchemaVersion>,
    /// Find entities using deprecated schemas.
    pub deprecated_only: bool,
    /// Maximum number of results.
    pub limit: Option<usize>,
    /// Offset for pagination.
    pub offset: usize,
}

impl SchemaVersionQuery {
    /// Creates a new query for a component.
    pub fn new(component: impl Into<String>) -> Self {
        Self {
            component: component.into(),
            version: None,
            older_than: None,
            deprecated_only: false,
            limit: None,
            offset: 0,
        }
    }

    /// Filters by exact version.
    pub fn with_version(mut self, version: SchemaVersion) -> Self {
        self.version = Some(version);
        self
    }

    /// Filters for versions older than the specified version.
    pub fn older_than(mut self, version: SchemaVersion) -> Self {
        self.older_than = Some(version);
        self
    }

    /// Filters for deprecated schemas only.
    pub fn deprecated_only(mut self) -> Self {
        self.deprecated_only = true;
        self
    }

    /// Sets the maximum number of results.
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Sets the offset for pagination.
    pub fn with_offset(mut self, offset: usize) -> Self {
        self.offset = offset;
        self
    }

    /// Checks if a version matches this query.
    pub fn matches(&self, version: &SchemaVersion) -> bool {
        // Check exact version match
        if let Some(ref target) = self.version {
            if version != target {
                return false;
            }
        }

        // Check older than
        if let Some(ref threshold) = self.older_than {
            if version >= threshold {
                return false;
            }
        }

        true
    }

    /// Returns true if this query has any filters.
    pub fn has_filters(&self) -> bool {
        self.version.is_some() || self.older_than.is_some() || self.deprecated_only
    }
}

// ============================================================================
// SchemaVersionQueryResult
// ============================================================================

/// Result of schema version queries.
///
/// Contains information about an entity's component schema version
/// and whether migration is needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaVersionQueryResult {
    /// The entity ID.
    pub entity_id: Uuid,
    /// The component name.
    pub component: String,
    /// Current version used by this entity's component.
    pub current_version: SchemaVersion,
    /// Latest available version of the schema.
    pub latest_version: SchemaVersion,
    /// Whether the entity needs migration to latest version.
    pub needs_migration: bool,
    /// Whether the current version is deprecated.
    pub is_deprecated: bool,
}

impl SchemaVersionQueryResult {
    /// Creates a new query result.
    pub fn new(
        entity_id: Uuid,
        component: impl Into<String>,
        current_version: SchemaVersion,
        latest_version: SchemaVersion,
    ) -> Self {
        let needs_migration = current_version != latest_version;
        Self {
            entity_id,
            component: component.into(),
            current_version,
            latest_version,
            needs_migration,
            is_deprecated: false,
        }
    }

    /// Sets the deprecated flag.
    pub fn with_deprecated(mut self, is_deprecated: bool) -> Self {
        self.is_deprecated = is_deprecated;
        self
    }

    /// Returns the version difference (major, minor, patch).
    pub fn version_diff(&self) -> (i32, i32, i32) {
        let current = &self.current_version;
        let latest = &self.latest_version;
        (
            latest.major as i32 - current.major as i32,
            latest.minor as i32 - current.minor as i32,
            latest.patch as i32 - current.patch as i32,
        )
    }

    /// Returns true if a major version migration is needed.
    pub fn needs_major_migration(&self) -> bool {
        self.current_version.major < self.latest_version.major
    }
}

// ============================================================================
// EntitySchemaKey
// ============================================================================

/// Key format for entity schema version storage.
///
/// Format: "_entity_schema:{entity_id}:{component}"
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::tracking::EntitySchemaKey;
/// use uuid::Uuid;
///
/// let entity_id = Uuid::new_v4();
/// let key = EntitySchemaKey::new(entity_id, "Position");
/// let encoded = key.encode();
///
/// // Decode back
/// let decoded = EntitySchemaKey::decode(&encoded).unwrap();
/// assert_eq!(decoded.entity_id, entity_id);
/// assert_eq!(decoded.component, "Position");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EntitySchemaKey {
    /// The entity ID.
    pub entity_id: Uuid,
    /// The component name.
    pub component: String,
}

impl EntitySchemaKey {
    /// Prefix for all entity schema keys.
    pub const PREFIX: &'static str = "_entity_schema:";

    /// Creates a new key.
    pub fn new(entity_id: Uuid, component: impl Into<String>) -> Self {
        Self {
            entity_id,
            component: component.into(),
        }
    }

    /// Encodes the key to bytes.
    pub fn encode(&self) -> Vec<u8> {
        format!("{}{}:{}", Self::PREFIX, self.entity_id, self.component).into_bytes()
    }

    /// Decodes a key from bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, SchemaError> {
        let s = std::str::from_utf8(bytes)
            .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;

        if !s.starts_with(Self::PREFIX) {
            return Err(SchemaError::DeserializationFailed(
                "Invalid entity schema key prefix".to_string(),
            ));
        }

        let rest = &s[Self::PREFIX.len()..];
        let parts: Vec<&str> = rest.splitn(2, ':').collect();
        if parts.len() != 2 {
            return Err(SchemaError::DeserializationFailed(
                "Invalid entity schema key format".to_string(),
            ));
        }

        let entity_id = Uuid::parse_str(parts[0])
            .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;

        Ok(Self {
            entity_id,
            component: parts[1].to_string(),
        })
    }

    /// Returns the prefix for all keys of a specific entity.
    pub fn prefix_for_entity(entity_id: Uuid) -> Vec<u8> {
        format!("{}{}:", Self::PREFIX, entity_id).into_bytes()
    }

    /// Returns the prefix for all entity schema keys.
    pub fn prefix_all() -> Vec<u8> {
        Self::PREFIX.as_bytes().to_vec()
    }
}

impl std::fmt::Display for EntitySchemaKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}{}:{}",
            Self::PREFIX,
            self.entity_id,
            self.component
        )
    }
}

// ============================================================================
// EntitySchemaTracker Trait
// ============================================================================

/// Service for tracking entity schema versions.
///
/// This trait defines the interface for recording and querying which schema
/// versions are used by entity components.
///
/// # Implementation Notes
///
/// Implementations should:
/// - Store versions separately from entity data for efficient querying
/// - Support batch operations for migration scenarios
/// - Consider caching frequently accessed version data
#[async_trait]
pub trait EntitySchemaTracker: Send + Sync {
    /// Records the schema version used for a component in an entity.
    ///
    /// Called when a component is created or updated with a new schema version.
    async fn record_version(
        &self,
        entity_id: Uuid,
        component: &str,
        version: SchemaVersion,
    ) -> Result<(), SchemaError>;

    /// Gets all schema versions used by an entity.
    ///
    /// Returns the complete mapping of components to schema versions.
    async fn get_versions(&self, entity_id: Uuid) -> Result<EntitySchemaVersions, SchemaError>;

    /// Gets the schema version for a specific component in an entity.
    ///
    /// Returns None if the component is not tracked.
    async fn get_component_version(
        &self,
        entity_id: Uuid,
        component: &str,
    ) -> Result<Option<SchemaVersion>, SchemaError>;

    /// Finds entities using specific schema versions.
    ///
    /// Returns detailed results including migration status.
    async fn find_by_version(
        &self,
        query: SchemaVersionQuery,
    ) -> Result<Vec<SchemaVersionQueryResult>, SchemaError>;

    /// Counts entities using a specific schema version.
    async fn count_by_version(
        &self,
        component: &str,
        version: &SchemaVersion,
    ) -> Result<usize, SchemaError>;

    /// Finds entities that need migration to the latest version.
    ///
    /// Returns entity IDs that are not using the latest schema version.
    async fn find_needing_migration(&self, component: &str) -> Result<Vec<Uuid>, SchemaError>;

    /// Bulk updates schema versions after migration.
    ///
    /// Returns the number of entities updated.
    async fn bulk_update_version(
        &self,
        entity_ids: &[Uuid],
        component: &str,
        new_version: SchemaVersion,
    ) -> Result<usize, SchemaError>;

    /// Removes version tracking for a component from an entity.
    async fn remove_component(
        &self,
        entity_id: Uuid,
        component: &str,
    ) -> Result<(), SchemaError>;

    /// Removes all version tracking for an entity.
    async fn remove_entity(&self, entity_id: Uuid) -> Result<(), SchemaError>;
}

// ============================================================================
// MigrationStats
// ============================================================================

/// Statistics about entities needing migration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MigrationStats {
    /// Total entities using this component.
    pub total_entities: usize,
    /// Entities on the latest version.
    pub on_latest: usize,
    /// Entities needing migration.
    pub needs_migration: usize,
    /// Entities using deprecated versions.
    pub on_deprecated: usize,
    /// Breakdown by version.
    pub by_version: HashMap<SchemaVersion, usize>,
}

impl MigrationStats {
    /// Creates empty stats.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the percentage of entities on the latest version.
    pub fn latest_percentage(&self) -> f64 {
        if self.total_entities == 0 {
            100.0
        } else {
            (self.on_latest as f64 / self.total_entities as f64) * 100.0
        }
    }

    /// Returns the percentage needing migration.
    pub fn migration_percentage(&self) -> f64 {
        if self.total_entities == 0 {
            0.0
        } else {
            (self.needs_migration as f64 / self.total_entities as f64) * 100.0
        }
    }

    /// Records an entity using a specific version.
    pub fn record(&mut self, version: SchemaVersion, is_latest: bool, is_deprecated: bool) {
        self.total_entities += 1;
        if is_latest {
            self.on_latest += 1;
        } else {
            self.needs_migration += 1;
        }
        if is_deprecated {
            self.on_deprecated += 1;
        }
        *self.by_version.entry(version).or_insert(0) += 1;
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // EntitySchemaVersions tests
    // ========================================================================

    #[test]
    fn test_entity_schema_versions_new() {
        let versions = EntitySchemaVersions::new();
        assert!(versions.is_empty());
        assert_eq!(versions.len(), 0);
    }

    #[test]
    fn test_entity_schema_versions_set_get() {
        let mut versions = EntitySchemaVersions::new();
        versions.set_version("Position", SchemaVersion::initial());
        versions.set_version("Health", SchemaVersion::new(2, 0, 0));

        assert_eq!(versions.get_version("Position"), Some(&SchemaVersion::initial()));
        assert_eq!(versions.get_version("Health"), Some(&SchemaVersion::new(2, 0, 0)));
        assert_eq!(versions.get_version("Unknown"), None);
        assert_eq!(versions.len(), 2);
    }

    #[test]
    fn test_entity_schema_versions_remove() {
        let mut versions = EntitySchemaVersions::new();
        versions.set_version("Position", SchemaVersion::initial());

        let removed = versions.remove_component("Position");
        assert_eq!(removed, Some(SchemaVersion::initial()));
        assert!(!versions.has_component("Position"));

        let removed = versions.remove_component("NonExistent");
        assert!(removed.is_none());
    }

    #[test]
    fn test_entity_schema_versions_has_component() {
        let mut versions = EntitySchemaVersions::new();
        versions.set_version("Position", SchemaVersion::initial());

        assert!(versions.has_component("Position"));
        assert!(!versions.has_component("Health"));
    }

    #[test]
    fn test_entity_schema_versions_iter() {
        let mut versions = EntitySchemaVersions::new();
        versions.set_version("A", SchemaVersion::new(1, 0, 0));
        versions.set_version("B", SchemaVersion::new(2, 0, 0));

        let items: Vec<_> = versions.iter().collect();
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn test_entity_schema_versions_merge() {
        let mut versions1 = EntitySchemaVersions::new();
        versions1.set_version("A", SchemaVersion::new(1, 0, 0));

        let mut versions2 = EntitySchemaVersions::new();
        versions2.set_version("B", SchemaVersion::new(2, 0, 0));
        versions2.set_version("A", SchemaVersion::new(1, 1, 0)); // Override

        versions1.merge(versions2);

        assert_eq!(versions1.len(), 2);
        assert_eq!(versions1.get_version("A"), Some(&SchemaVersion::new(1, 1, 0)));
        assert_eq!(versions1.get_version("B"), Some(&SchemaVersion::new(2, 0, 0)));
    }

    #[test]
    fn test_entity_schema_versions_clear() {
        let mut versions = EntitySchemaVersions::new();
        versions.set_version("A", SchemaVersion::initial());
        versions.set_version("B", SchemaVersion::initial());

        versions.clear();
        assert!(versions.is_empty());
    }

    #[test]
    fn test_entity_schema_versions_from_iter() {
        let items = vec![
            ("Position".to_string(), SchemaVersion::new(1, 0, 0)),
            ("Health".to_string(), SchemaVersion::new(2, 0, 0)),
        ];

        let versions: EntitySchemaVersions = items.into_iter().collect();
        assert_eq!(versions.len(), 2);
    }

    #[test]
    fn test_entity_schema_versions_serialization() {
        let mut versions = EntitySchemaVersions::new();
        versions.set_version("Position", SchemaVersion::new(1, 2, 3));

        let bytes = versions.to_bytes().unwrap();
        let restored = EntitySchemaVersions::from_bytes(&bytes).unwrap();

        assert_eq!(versions.get_version("Position"), restored.get_version("Position"));
    }

    // ========================================================================
    // EntityMetadata tests
    // ========================================================================

    #[test]
    fn test_entity_metadata_new() {
        let id = Uuid::new_v4();
        let metadata = EntityMetadata::new(id);

        assert_eq!(metadata.entity_id, id);
        assert!(metadata.schema_versions.is_empty());
    }

    #[test]
    fn test_entity_metadata_record_version() {
        let id = Uuid::new_v4();
        let mut metadata = EntityMetadata::new(id);

        metadata.record_component_version("Position", SchemaVersion::initial());

        assert_eq!(
            metadata.get_component_version("Position"),
            Some(&SchemaVersion::initial())
        );
    }

    #[test]
    fn test_entity_metadata_touch() {
        let id = Uuid::new_v4();
        let mut metadata = EntityMetadata::new(id);
        let original = metadata.modified_at;

        std::thread::sleep(std::time::Duration::from_millis(10));
        metadata.touch();

        assert!(metadata.modified_at > original);
    }

    #[test]
    fn test_entity_metadata_serialization() {
        let id = Uuid::new_v4();
        let mut metadata = EntityMetadata::new(id);
        metadata.record_component_version("Test", SchemaVersion::new(1, 2, 3));

        let bytes = metadata.to_bytes().unwrap();
        let restored = EntityMetadata::from_bytes(&bytes).unwrap();

        assert_eq!(metadata.entity_id, restored.entity_id);
        assert_eq!(
            metadata.get_component_version("Test"),
            restored.get_component_version("Test")
        );
    }

    // ========================================================================
    // SchemaVersionQuery tests
    // ========================================================================

    #[test]
    fn test_query_new() {
        let query = SchemaVersionQuery::new("Position");
        assert_eq!(query.component, "Position");
        assert!(query.version.is_none());
        assert!(query.older_than.is_none());
        assert!(!query.deprecated_only);
    }

    #[test]
    fn test_query_with_version() {
        let query = SchemaVersionQuery::new("Position")
            .with_version(SchemaVersion::new(1, 2, 0));

        assert_eq!(query.version, Some(SchemaVersion::new(1, 2, 0)));
    }

    #[test]
    fn test_query_older_than() {
        let query = SchemaVersionQuery::new("Position")
            .older_than(SchemaVersion::new(2, 0, 0));

        assert_eq!(query.older_than, Some(SchemaVersion::new(2, 0, 0)));
    }

    #[test]
    fn test_query_deprecated_only() {
        let query = SchemaVersionQuery::new("Position").deprecated_only();
        assert!(query.deprecated_only);
    }

    #[test]
    fn test_query_pagination() {
        let query = SchemaVersionQuery::new("Position")
            .with_limit(10)
            .with_offset(20);

        assert_eq!(query.limit, Some(10));
        assert_eq!(query.offset, 20);
    }

    #[test]
    fn test_query_matches_exact() {
        let query = SchemaVersionQuery::new("Position")
            .with_version(SchemaVersion::new(1, 0, 0));

        assert!(query.matches(&SchemaVersion::new(1, 0, 0)));
        assert!(!query.matches(&SchemaVersion::new(1, 1, 0)));
        assert!(!query.matches(&SchemaVersion::new(2, 0, 0)));
    }

    #[test]
    fn test_query_matches_older_than() {
        let query = SchemaVersionQuery::new("Position")
            .older_than(SchemaVersion::new(2, 0, 0));

        assert!(query.matches(&SchemaVersion::new(1, 0, 0)));
        assert!(query.matches(&SchemaVersion::new(1, 9, 9)));
        assert!(!query.matches(&SchemaVersion::new(2, 0, 0)));
        assert!(!query.matches(&SchemaVersion::new(3, 0, 0)));
    }

    #[test]
    fn test_query_has_filters() {
        let query = SchemaVersionQuery::new("Position");
        assert!(!query.has_filters());

        let query = query.with_version(SchemaVersion::initial());
        assert!(query.has_filters());

        let query = SchemaVersionQuery::new("Position").deprecated_only();
        assert!(query.has_filters());
    }

    // ========================================================================
    // SchemaVersionQueryResult tests
    // ========================================================================

    #[test]
    fn test_query_result_new() {
        let id = Uuid::new_v4();
        let result = SchemaVersionQueryResult::new(
            id,
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
        );

        assert_eq!(result.entity_id, id);
        assert_eq!(result.component, "Position");
        assert!(result.needs_migration);
        assert!(!result.is_deprecated);
    }

    #[test]
    fn test_query_result_no_migration() {
        let id = Uuid::new_v4();
        let result = SchemaVersionQueryResult::new(
            id,
            "Position",
            SchemaVersion::new(2, 0, 0),
            SchemaVersion::new(2, 0, 0),
        );

        assert!(!result.needs_migration);
    }

    #[test]
    fn test_query_result_with_deprecated() {
        let id = Uuid::new_v4();
        let result = SchemaVersionQueryResult::new(
            id,
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
        )
        .with_deprecated(true);

        assert!(result.is_deprecated);
    }

    #[test]
    fn test_query_result_version_diff() {
        let id = Uuid::new_v4();
        let result = SchemaVersionQueryResult::new(
            id,
            "Position",
            SchemaVersion::new(1, 2, 3),
            SchemaVersion::new(2, 5, 1),
        );

        assert_eq!(result.version_diff(), (1, 3, -2));
    }

    #[test]
    fn test_query_result_needs_major_migration() {
        let id = Uuid::new_v4();

        let result = SchemaVersionQueryResult::new(
            id,
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
        );
        assert!(result.needs_major_migration());

        let result = SchemaVersionQueryResult::new(
            id,
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(1, 5, 0),
        );
        assert!(!result.needs_major_migration());
    }

    // ========================================================================
    // EntitySchemaKey tests
    // ========================================================================

    #[test]
    fn test_key_new() {
        let id = Uuid::new_v4();
        let key = EntitySchemaKey::new(id, "Position");

        assert_eq!(key.entity_id, id);
        assert_eq!(key.component, "Position");
    }

    #[test]
    fn test_key_encode_decode() {
        let id = Uuid::new_v4();
        let key = EntitySchemaKey::new(id, "Position");

        let encoded = key.encode();
        let decoded = EntitySchemaKey::decode(&encoded).unwrap();

        assert_eq!(key, decoded);
    }

    #[test]
    fn test_key_encode_format() {
        let id = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").unwrap();
        let key = EntitySchemaKey::new(id, "Position");

        let encoded = String::from_utf8(key.encode()).unwrap();
        assert_eq!(
            encoded,
            "_entity_schema:550e8400-e29b-41d4-a716-446655440000:Position"
        );
    }

    #[test]
    fn test_key_decode_invalid_prefix() {
        let bytes = b"invalid:123:Position";
        let result = EntitySchemaKey::decode(bytes);
        assert!(result.is_err());
    }

    #[test]
    fn test_key_decode_invalid_format() {
        let bytes = b"_entity_schema:not-a-uuid:Position";
        let result = EntitySchemaKey::decode(bytes);
        assert!(result.is_err());
    }

    #[test]
    fn test_key_prefix_for_entity() {
        let id = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").unwrap();
        let prefix = EntitySchemaKey::prefix_for_entity(id);
        let prefix_str = String::from_utf8(prefix).unwrap();

        assert_eq!(
            prefix_str,
            "_entity_schema:550e8400-e29b-41d4-a716-446655440000:"
        );
    }

    #[test]
    fn test_key_prefix_all() {
        let prefix = EntitySchemaKey::prefix_all();
        assert_eq!(prefix, b"_entity_schema:");
    }

    #[test]
    fn test_key_display() {
        let id = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").unwrap();
        let key = EntitySchemaKey::new(id, "Position");

        assert_eq!(
            key.to_string(),
            "_entity_schema:550e8400-e29b-41d4-a716-446655440000:Position"
        );
    }

    // ========================================================================
    // MigrationStats tests
    // ========================================================================

    #[test]
    fn test_migration_stats_new() {
        let stats = MigrationStats::new();
        assert_eq!(stats.total_entities, 0);
        assert_eq!(stats.on_latest, 0);
        assert_eq!(stats.needs_migration, 0);
    }

    #[test]
    fn test_migration_stats_record() {
        let mut stats = MigrationStats::new();
        stats.record(SchemaVersion::new(1, 0, 0), false, false);
        stats.record(SchemaVersion::new(2, 0, 0), true, false);
        stats.record(SchemaVersion::new(1, 0, 0), false, true);

        assert_eq!(stats.total_entities, 3);
        assert_eq!(stats.on_latest, 1);
        assert_eq!(stats.needs_migration, 2);
        assert_eq!(stats.on_deprecated, 1);
        assert_eq!(stats.by_version.get(&SchemaVersion::new(1, 0, 0)), Some(&2));
        assert_eq!(stats.by_version.get(&SchemaVersion::new(2, 0, 0)), Some(&1));
    }

    #[test]
    fn test_migration_stats_percentages() {
        let mut stats = MigrationStats::new();
        stats.record(SchemaVersion::new(1, 0, 0), false, false);
        stats.record(SchemaVersion::new(2, 0, 0), true, false);
        stats.record(SchemaVersion::new(2, 0, 0), true, false);
        stats.record(SchemaVersion::new(2, 0, 0), true, false);

        assert!((stats.latest_percentage() - 75.0).abs() < 0.01);
        assert!((stats.migration_percentage() - 25.0).abs() < 0.01);
    }

    #[test]
    fn test_migration_stats_percentages_empty() {
        let stats = MigrationStats::new();
        assert_eq!(stats.latest_percentage(), 100.0);
        assert_eq!(stats.migration_percentage(), 0.0);
    }
}
