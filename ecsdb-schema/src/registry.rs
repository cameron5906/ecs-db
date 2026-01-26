//! Schema registry trait and related types.
//!
//! This module defines the [`SchemaRegistry`] trait that provides the interface
//! for registering, retrieving, and managing component schemas.

use std::collections::HashMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::component::{ComponentSchema, SchemaVersion};
use crate::error::SchemaError;
use crate::validation::ValidationResult;
use crate::SchemaId;

// ============================================================================
// SchemaInfo
// ============================================================================

/// Information about a registered schema.
///
/// Provides a summary of a schema including all available versions
/// and the current deprecation status.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaInfo {
    /// Component name.
    pub name: String,
    /// All available versions (sorted ascending).
    pub versions: Vec<SchemaVersion>,
    /// Latest (highest) version.
    pub latest: SchemaVersion,
    /// Whether the latest version is deprecated.
    pub is_deprecated: bool,
}

impl SchemaInfo {
    /// Creates a new SchemaInfo.
    pub fn new(
        name: impl Into<String>,
        versions: Vec<SchemaVersion>,
        is_deprecated: bool,
    ) -> Self {
        let mut versions = versions;
        versions.sort();
        let latest = versions.last().cloned().unwrap_or_else(SchemaVersion::initial);

        Self {
            name: name.into(),
            versions,
            latest,
            is_deprecated,
        }
    }

    /// Creates SchemaInfo from a single schema.
    pub fn from_schema(schema: &ComponentSchema) -> Self {
        Self {
            name: schema.name.clone(),
            versions: vec![schema.version.clone()],
            latest: schema.version.clone(),
            is_deprecated: schema.is_deprecated(),
        }
    }

    /// Returns the number of versions.
    pub fn version_count(&self) -> usize {
        self.versions.len()
    }

    /// Checks if a specific version exists.
    pub fn has_version(&self, version: &SchemaVersion) -> bool {
        self.versions.contains(version)
    }
}

// ============================================================================
// ListOptions
// ============================================================================

/// Options for listing schemas.
///
/// Supports pagination and filtering for large registries.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::ListOptions;
///
/// let options = ListOptions::new()
///     .with_prefix("Player")
///     .with_limit(10)
///     .include_deprecated();
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ListOptions {
    /// Include deprecated schemas in results.
    pub include_deprecated: bool,
    /// Filter by name prefix.
    pub name_prefix: Option<String>,
    /// Maximum number of results.
    pub limit: Option<usize>,
    /// Offset for pagination.
    pub offset: usize,
}

impl ListOptions {
    /// Creates new default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Includes deprecated schemas in results.
    pub fn include_deprecated(mut self) -> Self {
        self.include_deprecated = true;
        self
    }

    /// Excludes deprecated schemas from results (default).
    pub fn exclude_deprecated(mut self) -> Self {
        self.include_deprecated = false;
        self
    }

    /// Filters by name prefix.
    pub fn with_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.name_prefix = Some(prefix.into());
        self
    }

    /// Clears the name prefix filter.
    pub fn without_prefix(mut self) -> Self {
        self.name_prefix = None;
        self
    }

    /// Sets the maximum number of results.
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Removes the result limit.
    pub fn without_limit(mut self) -> Self {
        self.limit = None;
        self
    }

    /// Sets the offset for pagination.
    pub fn with_offset(mut self, offset: usize) -> Self {
        self.offset = offset;
        self
    }

    /// Checks if a schema matches these filter options.
    pub fn matches(&self, info: &SchemaInfo) -> bool {
        // Check deprecation filter
        if !self.include_deprecated && info.is_deprecated {
            return false;
        }

        // Check prefix filter
        if let Some(ref prefix) = self.name_prefix {
            if !info.name.starts_with(prefix) {
                return false;
            }
        }

        true
    }

    /// Applies pagination to a list of results.
    pub fn apply_pagination<T>(&self, items: Vec<T>) -> Vec<T> {
        let mut items = items;

        // Apply offset
        if self.offset > 0 {
            if self.offset >= items.len() {
                return Vec::new();
            }
            items = items.into_iter().skip(self.offset).collect();
        }

        // Apply limit
        if let Some(limit) = self.limit {
            items.truncate(limit);
        }

        items
    }
}

// ============================================================================
// SchemaRegistry Trait
// ============================================================================

/// Registry for managing component schemas.
///
/// Provides the core interface for storing, retrieving, and managing
/// versioned component schemas. Implementations may be in-memory,
/// persistent, or distributed.
///
/// # Thread Safety
///
/// Implementations must be `Send + Sync` for use in async contexts.
///
/// # Example
///
/// ```rust,ignore
/// use ecsdb_schema::{SchemaRegistry, ComponentSchema, SchemaVersion};
/// use serde_json::json;
///
/// async fn example(registry: &impl SchemaRegistry) {
///     // Register a schema
///     let schema = ComponentSchema::new("Position", json!({
///         "type": "object",
///         "properties": {
///             "x": { "type": "number" },
///             "y": { "type": "number" }
///         }
///     }));
///     let id = registry.register(schema).await.unwrap();
///
///     // Get the latest version
///     let schema = registry.get("Position").await.unwrap();
///
///     // Validate data
///     let data = json!({"x": 10, "y": 20});
///     let result = registry.validate("Position", &data).await.unwrap();
///     assert!(result.is_valid);
/// }
/// ```
#[async_trait]
pub trait SchemaRegistry: Send + Sync {
    /// Registers a new schema or new version of an existing schema.
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - A schema with the same name and version already exists
    /// - The schema JSON is invalid
    /// - For updates, the version is not greater than existing versions
    async fn register(&self, schema: ComponentSchema) -> Result<SchemaId, SchemaError>;

    /// Gets the latest version of a schema by name.
    ///
    /// Returns `None` if no schema with this name exists.
    async fn get(&self, name: &str) -> Result<Option<ComponentSchema>, SchemaError>;

    /// Gets a specific version of a schema.
    ///
    /// Returns `None` if this exact version doesn't exist.
    async fn get_version(
        &self,
        name: &str,
        version: &SchemaVersion,
    ) -> Result<Option<ComponentSchema>, SchemaError>;

    /// Gets a schema by its unique ID (name + version).
    ///
    /// Default implementation delegates to `get_version`.
    async fn get_by_id(&self, id: &SchemaId) -> Result<Option<ComponentSchema>, SchemaError> {
        self.get_version(&id.name, &id.version).await
    }

    /// Lists all registered schemas with optional filtering.
    async fn list(&self, options: ListOptions) -> Result<Vec<SchemaInfo>, SchemaError>;

    /// Lists all versions of a specific schema.
    ///
    /// Returns an empty vector if the schema doesn't exist.
    async fn list_versions(&self, name: &str) -> Result<Vec<SchemaVersion>, SchemaError>;

    /// Deprecates a specific schema version.
    ///
    /// Deprecated schemas can still be read but should not be used
    /// for new entities.
    async fn deprecate(&self, name: &str, version: &SchemaVersion) -> Result<(), SchemaError>;

    /// Checks if a schema with the given name exists.
    ///
    /// Default implementation delegates to `get`.
    async fn exists(&self, name: &str) -> Result<bool, SchemaError> {
        Ok(self.get(name).await?.is_some())
    }

    /// Checks if a specific version exists.
    ///
    /// Default implementation delegates to `get_version`.
    async fn version_exists(
        &self,
        name: &str,
        version: &SchemaVersion,
    ) -> Result<bool, SchemaError> {
        Ok(self.get_version(name, version).await?.is_some())
    }

    /// Validates data against the latest version of a schema.
    ///
    /// # Errors
    ///
    /// Returns an error if the schema doesn't exist.
    async fn validate(&self, name: &str, data: &JsonValue) -> Result<ValidationResult, SchemaError>;

    /// Validates data against a specific schema version.
    ///
    /// # Errors
    ///
    /// Returns an error if the schema version doesn't exist.
    async fn validate_version(
        &self,
        name: &str,
        version: &SchemaVersion,
        data: &JsonValue,
    ) -> Result<ValidationResult, SchemaError>;

    /// Returns the total number of registered schemas.
    async fn count(&self) -> Result<usize, SchemaError> {
        let schemas = self.list(ListOptions::new().include_deprecated()).await?;
        Ok(schemas.len())
    }

    /// Returns the total number of schema versions across all schemas.
    async fn version_count(&self) -> Result<usize, SchemaError> {
        let schemas = self.list(ListOptions::new().include_deprecated()).await?;
        Ok(schemas.iter().map(|s| s.version_count()).sum())
    }
}

// ============================================================================
// SchemaRegistryBatch Trait
// ============================================================================

/// Extension trait for batch operations on schema registries.
///
/// Implementations may provide optimized batch operations that are
/// more efficient than individual calls.
#[async_trait]
pub trait SchemaRegistryBatch: SchemaRegistry {
    /// Registers multiple schemas atomically.
    ///
    /// Either all schemas are registered or none are.
    async fn register_batch(
        &self,
        schemas: Vec<ComponentSchema>,
    ) -> Result<Vec<SchemaId>, SchemaError>;

    /// Validates multiple components against their schemas.
    ///
    /// Keys are component names, values are the data to validate.
    /// Returns validation results for each component.
    async fn validate_batch(
        &self,
        components: HashMap<String, JsonValue>,
    ) -> Result<HashMap<String, ValidationResult>, SchemaError>;
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // SchemaInfo tests
    // ========================================================================

    #[test]
    fn test_schema_info_new() {
        let versions = vec![
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(1, 1, 0),
            SchemaVersion::new(2, 0, 0),
        ];
        let info = SchemaInfo::new("Test", versions, false);

        assert_eq!(info.name, "Test");
        assert_eq!(info.version_count(), 3);
        assert_eq!(info.latest, SchemaVersion::new(2, 0, 0));
        assert!(!info.is_deprecated);
    }

    #[test]
    fn test_schema_info_sorts_versions() {
        let versions = vec![
            SchemaVersion::new(2, 0, 0),
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(1, 5, 0),
        ];
        let info = SchemaInfo::new("Test", versions, false);

        assert_eq!(info.versions[0], SchemaVersion::new(1, 0, 0));
        assert_eq!(info.versions[1], SchemaVersion::new(1, 5, 0));
        assert_eq!(info.versions[2], SchemaVersion::new(2, 0, 0));
    }

    #[test]
    fn test_schema_info_has_version() {
        let versions = vec![
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
        ];
        let info = SchemaInfo::new("Test", versions, false);

        assert!(info.has_version(&SchemaVersion::new(1, 0, 0)));
        assert!(info.has_version(&SchemaVersion::new(2, 0, 0)));
        assert!(!info.has_version(&SchemaVersion::new(3, 0, 0)));
    }

    #[test]
    fn test_schema_info_from_schema() {
        use serde_json::json;

        let schema = ComponentSchema::new("Position", json!({}))
            .with_version(SchemaVersion::new(1, 2, 3));

        let info = SchemaInfo::from_schema(&schema);

        assert_eq!(info.name, "Position");
        assert_eq!(info.latest, SchemaVersion::new(1, 2, 3));
        assert_eq!(info.version_count(), 1);
        assert!(!info.is_deprecated);
    }

    #[test]
    fn test_schema_info_serialization() {
        let info = SchemaInfo::new(
            "Test",
            vec![SchemaVersion::new(1, 0, 0)],
            false,
        );
        let json = serde_json::to_string(&info).unwrap();
        let restored: SchemaInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(info.name, restored.name);
        assert_eq!(info.latest, restored.latest);
    }

    // ========================================================================
    // ListOptions tests
    // ========================================================================

    #[test]
    fn test_list_options_default() {
        let options = ListOptions::default();
        assert!(!options.include_deprecated);
        assert!(options.name_prefix.is_none());
        assert!(options.limit.is_none());
        assert_eq!(options.offset, 0);
    }

    #[test]
    fn test_list_options_builder() {
        let options = ListOptions::new()
            .include_deprecated()
            .with_prefix("Player")
            .with_limit(10)
            .with_offset(5);

        assert!(options.include_deprecated);
        assert_eq!(options.name_prefix, Some("Player".to_string()));
        assert_eq!(options.limit, Some(10));
        assert_eq!(options.offset, 5);
    }

    #[test]
    fn test_list_options_clear_methods() {
        let options = ListOptions::new()
            .include_deprecated()
            .with_prefix("Test")
            .with_limit(10)
            .exclude_deprecated()
            .without_prefix()
            .without_limit();

        assert!(!options.include_deprecated);
        assert!(options.name_prefix.is_none());
        assert!(options.limit.is_none());
    }

    #[test]
    fn test_list_options_matches_deprecated() {
        let info = SchemaInfo::new("Test", vec![SchemaVersion::initial()], true);

        let options = ListOptions::new();
        assert!(!options.matches(&info)); // Deprecated not included by default

        let options = ListOptions::new().include_deprecated();
        assert!(options.matches(&info));
    }

    #[test]
    fn test_list_options_matches_prefix() {
        let info = SchemaInfo::new("PlayerHealth", vec![SchemaVersion::initial()], false);

        let options = ListOptions::new().with_prefix("Player");
        assert!(options.matches(&info));

        let options = ListOptions::new().with_prefix("Enemy");
        assert!(!options.matches(&info));

        let options = ListOptions::new();
        assert!(options.matches(&info)); // No prefix = matches all
    }

    #[test]
    fn test_list_options_apply_pagination() {
        let items: Vec<i32> = (0..100).collect();

        // Offset only
        let options = ListOptions::new().with_offset(10);
        let result = options.apply_pagination(items.clone());
        assert_eq!(result.len(), 90);
        assert_eq!(result[0], 10);

        // Limit only
        let options = ListOptions::new().with_limit(5);
        let result = options.apply_pagination(items.clone());
        assert_eq!(result.len(), 5);
        assert_eq!(result, vec![0, 1, 2, 3, 4]);

        // Both
        let options = ListOptions::new().with_offset(10).with_limit(5);
        let result = options.apply_pagination(items.clone());
        assert_eq!(result, vec![10, 11, 12, 13, 14]);

        // Offset past end
        let options = ListOptions::new().with_offset(200);
        let result = options.apply_pagination(items);
        assert!(result.is_empty());
    }

    #[test]
    fn test_list_options_serialization() {
        let options = ListOptions::new()
            .include_deprecated()
            .with_prefix("Test")
            .with_limit(10);

        let json = serde_json::to_string(&options).unwrap();
        let restored: ListOptions = serde_json::from_str(&json).unwrap();

        assert_eq!(options.include_deprecated, restored.include_deprecated);
        assert_eq!(options.name_prefix, restored.name_prefix);
        assert_eq!(options.limit, restored.limit);
    }
}
