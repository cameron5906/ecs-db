//! Schema migration support.
//!
//! This module provides types and utilities for migrating entity component data
//! from one schema version to another.
//!
//! # Overview
//!
//! When schemas evolve over time, existing entity data may need to be transformed
//! to match the new schema structure. This module provides:
//!
//! - [`Migration`]: Definition of a schema migration with transform function
//! - [`MigrationRegistry`]: Registry of available migrations with path-finding
//! - [`MigrationExecutor`]: Async trait for applying migrations
//! - [`MigrationProgress`]: Progress tracking for batch migrations
//!
//! # Example
//!
//! ```rust
//! use ecsdb_schema::migration::{Migration, MigrationRegistry, MigrationError};
//! use ecsdb_schema::SchemaVersion;
//! use serde_json::json;
//! use std::sync::Arc;
//!
//! // Define a migration from v1 to v2
//! let migration = Migration::new(
//!     "Position",
//!     SchemaVersion::new(1, 0, 0),
//!     SchemaVersion::new(2, 0, 0),
//!     Arc::new(|data| {
//!         // Add a 'z' field with default value
//!         let mut obj = data.clone();
//!         if let Some(map) = obj.as_object_mut() {
//!             map.insert("z".to_string(), json!(0.0));
//!         }
//!         Ok(obj)
//!     }),
//! ).with_description("Add z coordinate with default 0");
//!
//! // Register the migration
//! let mut registry = MigrationRegistry::new();
//! registry.register(migration);
//!
//! // Find migration path
//! let chain = registry.find_migration_chain(
//!     "Position",
//!     &SchemaVersion::new(1, 0, 0),
//!     &SchemaVersion::new(2, 0, 0),
//! ).unwrap();
//!
//! assert_eq!(chain.len(), 1);
//! ```

use crate::component::SchemaVersion;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

// ============================================================================
// MigrationError
// ============================================================================

/// Error types for migration operations.
#[derive(Debug, Clone, thiserror::Error)]
pub enum MigrationError {
    /// Migration not found for the given version pair.
    #[error("Migration not found: {0} -> {1}")]
    NotFound(SchemaVersion, SchemaVersion),

    /// Transform function failed.
    #[error("Transform failed: {0}")]
    TransformFailed(String),

    /// Validation failed after migration.
    #[error("Validation failed after migration: {0}")]
    ValidationFailed(String),

    /// No migration path exists between the given versions.
    #[error("No migration path from {0} to {1}")]
    NoPath(SchemaVersion, SchemaVersion),

    /// Rollback operation failed.
    #[error("Rollback failed: {0}")]
    RollbackFailed(String),

    /// Migration was aborted.
    #[error("Migration aborted: {0}")]
    Aborted(String),

    /// Component not found.
    #[error("Component not found: {0}")]
    ComponentNotFound(String),
}

// ============================================================================
// TransformFn
// ============================================================================

/// Function type for transforming data between schema versions.
///
/// Transform functions receive a reference to the source data and return
/// the transformed data or an error.
pub type TransformFn = Arc<dyn Fn(&JsonValue) -> Result<JsonValue, MigrationError> + Send + Sync>;

// ============================================================================
// Migration
// ============================================================================

/// Definition of a schema migration.
///
/// A migration transforms entity component data from one schema version to another.
/// It includes the source and target versions, a transform function, and optional
/// metadata like description and reverse transform for rollback support.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::migration::Migration;
/// use ecsdb_schema::SchemaVersion;
/// use serde_json::json;
/// use std::sync::Arc;
///
/// let migration = Migration::new(
///     "Health",
///     SchemaVersion::new(1, 0, 0),
///     SchemaVersion::new(1, 1, 0),
///     Arc::new(|data| {
///         let mut obj = data.clone();
///         if let Some(map) = obj.as_object_mut() {
///             // Add shield field with default value
///             map.entry("shield").or_insert(json!(0));
///         }
///         Ok(obj)
///     }),
/// )
/// .with_description("Add shield field")
/// .with_reverse(Arc::new(|data| {
///     let mut obj = data.clone();
///     if let Some(map) = obj.as_object_mut() {
///         map.remove("shield");
///     }
///     Ok(obj)
/// }));
///
/// assert!(migration.reversible);
/// ```
#[derive(Clone)]
pub struct Migration {
    /// Component name this migration applies to.
    pub component: String,
    /// Source schema version.
    pub from_version: SchemaVersion,
    /// Target schema version.
    pub to_version: SchemaVersion,
    /// Transform function that converts data from source to target format.
    pub transform: TransformFn,
    /// Human-readable description of what this migration does.
    pub description: String,
    /// Whether this migration can be reversed.
    pub reversible: bool,
    /// Reverse transform function (if reversible).
    pub reverse_transform: Option<TransformFn>,
}

impl Migration {
    /// Creates a new migration.
    pub fn new(
        component: impl Into<String>,
        from: SchemaVersion,
        to: SchemaVersion,
        transform: TransformFn,
    ) -> Self {
        Self {
            component: component.into(),
            from_version: from,
            to_version: to,
            transform,
            description: String::new(),
            reversible: false,
            reverse_transform: None,
        }
    }

    /// Sets the description for this migration.
    pub fn with_description(mut self, desc: impl Into<String>) -> Self {
        self.description = desc.into();
        self
    }

    /// Sets the reverse transform, making this migration reversible.
    pub fn with_reverse(mut self, reverse: TransformFn) -> Self {
        self.reversible = true;
        self.reverse_transform = Some(reverse);
        self
    }

    /// Applies this migration to the given data.
    pub fn apply(&self, data: &JsonValue) -> Result<JsonValue, MigrationError> {
        (self.transform)(data)
    }

    /// Applies the reverse migration (rollback) to the given data.
    ///
    /// Returns an error if this migration is not reversible.
    pub fn rollback(&self, data: &JsonValue) -> Result<JsonValue, MigrationError> {
        match &self.reverse_transform {
            Some(reverse) => (reverse)(data),
            None => Err(MigrationError::RollbackFailed(
                "Migration is not reversible".to_string(),
            )),
        }
    }

    /// Returns a unique identifier for this migration.
    pub fn id(&self) -> String {
        format!("{}:{}:{}", self.component, self.from_version, self.to_version)
    }
}

impl std::fmt::Debug for Migration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Migration")
            .field("component", &self.component)
            .field("from_version", &self.from_version)
            .field("to_version", &self.to_version)
            .field("description", &self.description)
            .field("reversible", &self.reversible)
            .finish()
    }
}

// ============================================================================
// MigrationResult
// ============================================================================

/// Result of migrating a single entity component.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationResult {
    /// Entity ID that was migrated.
    pub entity_id: String,
    /// Component name that was migrated.
    pub component: String,
    /// Original schema version.
    pub from_version: SchemaVersion,
    /// Target schema version.
    pub to_version: SchemaVersion,
    /// Whether the migration succeeded.
    pub success: bool,
    /// Error message if the migration failed.
    pub error: Option<String>,
    /// Original data before migration (for rollback).
    pub original_data: Option<JsonValue>,
    /// Migrated data after successful migration.
    pub migrated_data: Option<JsonValue>,
}

impl MigrationResult {
    /// Creates a successful migration result.
    pub fn success(
        entity_id: impl Into<String>,
        component: impl Into<String>,
        from: SchemaVersion,
        to: SchemaVersion,
        original: JsonValue,
        migrated: JsonValue,
    ) -> Self {
        Self {
            entity_id: entity_id.into(),
            component: component.into(),
            from_version: from,
            to_version: to,
            success: true,
            error: None,
            original_data: Some(original),
            migrated_data: Some(migrated),
        }
    }

    /// Creates a failed migration result.
    pub fn failure(
        entity_id: impl Into<String>,
        component: impl Into<String>,
        from: SchemaVersion,
        to: SchemaVersion,
        original: JsonValue,
        error: impl Into<String>,
    ) -> Self {
        Self {
            entity_id: entity_id.into(),
            component: component.into(),
            from_version: from,
            to_version: to,
            success: false,
            error: Some(error.into()),
            original_data: Some(original),
            migrated_data: None,
        }
    }

    /// Returns true if the migration was successful.
    pub fn is_success(&self) -> bool {
        self.success
    }

    /// Returns true if the migration failed.
    pub fn is_failure(&self) -> bool {
        !self.success
    }
}

// ============================================================================
// MigrationProgress
// ============================================================================

/// Progress tracking for batch migrations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationProgress {
    /// Total number of entities to migrate.
    pub total: usize,
    /// Number of successfully migrated entities.
    pub completed: usize,
    /// Number of failed migrations.
    pub failed: usize,
    /// Number of entities currently being processed.
    pub in_progress: usize,
    /// When the migration started.
    pub started_at: DateTime<Utc>,
    /// Estimated completion time (if calculable).
    pub estimated_completion: Option<DateTime<Utc>>,
}

impl MigrationProgress {
    /// Creates a new progress tracker for the given total.
    pub fn new(total: usize) -> Self {
        Self {
            total,
            completed: 0,
            failed: 0,
            in_progress: 0,
            started_at: Utc::now(),
            estimated_completion: None,
        }
    }

    /// Returns the completion percentage (0.0 to 100.0).
    pub fn percentage(&self) -> f64 {
        if self.total == 0 {
            100.0
        } else {
            ((self.completed + self.failed) as f64 / self.total as f64) * 100.0
        }
    }

    /// Returns true if the migration is complete.
    pub fn is_complete(&self) -> bool {
        self.completed + self.failed >= self.total
    }

    /// Returns the number of processed entities (completed + failed).
    pub fn processed(&self) -> usize {
        self.completed + self.failed
    }

    /// Returns the number of remaining entities.
    pub fn remaining(&self) -> usize {
        self.total.saturating_sub(self.processed())
    }

    /// Records a successful migration.
    pub fn record_success(&mut self) {
        self.completed += 1;
        if self.in_progress > 0 {
            self.in_progress -= 1;
        }
        self.update_estimate();
    }

    /// Records a failed migration.
    pub fn record_failure(&mut self) {
        self.failed += 1;
        if self.in_progress > 0 {
            self.in_progress -= 1;
        }
        self.update_estimate();
    }

    /// Records that an entity started processing.
    pub fn record_started(&mut self) {
        self.in_progress += 1;
    }

    /// Updates the estimated completion time based on current progress.
    pub fn update_estimate(&mut self) {
        let processed = self.processed();
        if processed > 0 {
            let elapsed = Utc::now() - self.started_at;
            let elapsed_secs = elapsed.num_seconds().max(1);
            let rate = processed as f64 / elapsed_secs as f64;
            let remaining = self.remaining();
            let remaining_seconds = (remaining as f64 / rate) as i64;
            self.estimated_completion = Some(Utc::now() + Duration::seconds(remaining_seconds));
        }
    }

    /// Returns the elapsed time since the migration started.
    pub fn elapsed(&self) -> Duration {
        Utc::now() - self.started_at
    }

    /// Returns the processing rate (entities per second).
    pub fn rate(&self) -> f64 {
        let elapsed_secs = self.elapsed().num_seconds().max(1);
        self.processed() as f64 / elapsed_secs as f64
    }
}

impl Default for MigrationProgress {
    fn default() -> Self {
        Self::new(0)
    }
}

// ============================================================================
// BatchMigrationOptions
// ============================================================================

/// Options for batch migration operations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchMigrationOptions {
    /// Number of entities to process in each batch.
    pub batch_size: usize,
    /// Whether to stop on the first error.
    pub stop_on_error: bool,
    /// Whether to run in dry-run mode (don't persist changes).
    pub dry_run: bool,
    /// Whether to validate data after migration.
    pub validate: bool,
    /// Whether to store original data for rollback.
    pub enable_rollback: bool,
}

impl Default for BatchMigrationOptions {
    fn default() -> Self {
        Self {
            batch_size: 1000,
            stop_on_error: false,
            dry_run: false,
            validate: true,
            enable_rollback: true,
        }
    }
}

impl BatchMigrationOptions {
    /// Creates options for a dry-run migration.
    pub fn dry_run() -> Self {
        Self {
            dry_run: true,
            ..Default::default()
        }
    }

    /// Creates options that stop on the first error.
    pub fn strict() -> Self {
        Self {
            stop_on_error: true,
            ..Default::default()
        }
    }

    /// Sets the batch size.
    pub fn with_batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }

    /// Sets whether to stop on error.
    pub fn with_stop_on_error(mut self, stop: bool) -> Self {
        self.stop_on_error = stop;
        self
    }

    /// Sets dry-run mode.
    pub fn with_dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }

    /// Sets whether to validate after migration.
    pub fn with_validate(mut self, validate: bool) -> Self {
        self.validate = validate;
        self
    }

    /// Sets whether to enable rollback support.
    pub fn with_rollback(mut self, enable: bool) -> Self {
        self.enable_rollback = enable;
        self
    }
}

// ============================================================================
// MigrationRegistry
// ============================================================================

/// Registry of available migrations.
///
/// The registry stores migrations organized by component and version pair,
/// and provides BFS-based path-finding to find migration chains between
/// any two versions.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::migration::{Migration, MigrationRegistry};
/// use ecsdb_schema::SchemaVersion;
/// use std::sync::Arc;
///
/// let mut registry = MigrationRegistry::new();
///
/// // Register migrations: v1 -> v2 -> v3
/// registry.register(Migration::new(
///     "Position",
///     SchemaVersion::new(1, 0, 0),
///     SchemaVersion::new(2, 0, 0),
///     Arc::new(|data| Ok(data.clone())),
/// ));
/// registry.register(Migration::new(
///     "Position",
///     SchemaVersion::new(2, 0, 0),
///     SchemaVersion::new(3, 0, 0),
///     Arc::new(|data| Ok(data.clone())),
/// ));
///
/// // Find path from v1 to v3 (returns chain of [v1->v2, v2->v3])
/// let chain = registry.find_migration_chain(
///     "Position",
///     &SchemaVersion::new(1, 0, 0),
///     &SchemaVersion::new(3, 0, 0),
/// ).unwrap();
///
/// assert_eq!(chain.len(), 2);
/// ```
#[derive(Default)]
pub struct MigrationRegistry {
    /// Migrations indexed by component -> (from_version, to_version) -> Migration
    migrations: HashMap<String, HashMap<(SchemaVersion, SchemaVersion), Migration>>,
}

impl MigrationRegistry {
    /// Creates a new empty registry.
    pub fn new() -> Self {
        Self {
            migrations: HashMap::new(),
        }
    }

    /// Registers a migration.
    pub fn register(&mut self, migration: Migration) {
        let component_migrations = self
            .migrations
            .entry(migration.component.clone())
            .or_default();

        let key = (migration.from_version.clone(), migration.to_version.clone());
        component_migrations.insert(key, migration);
    }

    /// Unregisters a migration.
    pub fn unregister(
        &mut self,
        component: &str,
        from: &SchemaVersion,
        to: &SchemaVersion,
    ) -> Option<Migration> {
        self.migrations
            .get_mut(component)
            .and_then(|m| m.remove(&(from.clone(), to.clone())))
    }

    /// Gets a specific migration.
    pub fn get(
        &self,
        component: &str,
        from: &SchemaVersion,
        to: &SchemaVersion,
    ) -> Option<&Migration> {
        self.migrations
            .get(component)
            .and_then(|m| m.get(&(from.clone(), to.clone())))
    }

    /// Finds a migration chain from source to target version using BFS.
    ///
    /// Returns the shortest path (fewest migrations) between the versions.
    pub fn find_migration_chain(
        &self,
        component: &str,
        from: &SchemaVersion,
        to: &SchemaVersion,
    ) -> Result<Vec<&Migration>, MigrationError> {
        // Same version - no migration needed
        if from == to {
            return Ok(Vec::new());
        }

        let component_migrations = self
            .migrations
            .get(component)
            .ok_or_else(|| MigrationError::ComponentNotFound(component.to_string()))?;

        // Check for direct migration
        if let Some(migration) = component_migrations.get(&(from.clone(), to.clone())) {
            return Ok(vec![migration]);
        }

        // BFS to find shortest path
        let mut visited = HashSet::new();
        let mut queue = VecDeque::new();
        let mut parents: HashMap<SchemaVersion, (SchemaVersion, &Migration)> = HashMap::new();

        queue.push_back(from.clone());
        visited.insert(from.clone());

        while let Some(current) = queue.pop_front() {
            for ((f, t), migration) in component_migrations {
                if f == &current && !visited.contains(t) {
                    parents.insert(t.clone(), (current.clone(), migration));

                    if t == to {
                        // Reconstruct path
                        let mut chain = Vec::new();
                        let mut curr = to.clone();
                        while let Some((prev, migration)) = parents.get(&curr) {
                            chain.push(*migration);
                            curr = prev.clone();
                        }
                        chain.reverse();
                        return Ok(chain);
                    }

                    visited.insert(t.clone());
                    queue.push_back(t.clone());
                }
            }
        }

        Err(MigrationError::NoPath(from.clone(), to.clone()))
    }

    /// Lists all migrations for a component.
    pub fn list_migrations(&self, component: &str) -> Vec<&Migration> {
        self.migrations
            .get(component)
            .map(|m| m.values().collect())
            .unwrap_or_default()
    }

    /// Lists all components that have registered migrations.
    pub fn list_components(&self) -> Vec<&str> {
        self.migrations.keys().map(|s| s.as_str()).collect()
    }

    /// Returns the total number of registered migrations.
    pub fn len(&self) -> usize {
        self.migrations.values().map(|m| m.len()).sum()
    }

    /// Returns true if no migrations are registered.
    pub fn is_empty(&self) -> bool {
        self.migrations.is_empty() || self.migrations.values().all(|m| m.is_empty())
    }

    /// Checks if a direct migration exists.
    pub fn has_migration(
        &self,
        component: &str,
        from: &SchemaVersion,
        to: &SchemaVersion,
    ) -> bool {
        self.get(component, from, to).is_some()
    }

    /// Checks if any migration path exists between versions.
    pub fn has_path(
        &self,
        component: &str,
        from: &SchemaVersion,
        to: &SchemaVersion,
    ) -> bool {
        self.find_migration_chain(component, from, to).is_ok()
    }

    /// Clears all registered migrations.
    pub fn clear(&mut self) {
        self.migrations.clear();
    }
}

impl std::fmt::Debug for MigrationRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MigrationRegistry")
            .field("components", &self.migrations.keys().collect::<Vec<_>>())
            .field("total_migrations", &self.len())
            .finish()
    }
}

// ============================================================================
// MigrationExecutor
// ============================================================================

/// Async trait for executing migrations.
///
/// Implementations of this trait handle the actual application of migrations
/// to entity data, including batch processing and progress tracking.
#[async_trait]
pub trait MigrationExecutor: Send + Sync {
    /// Applies a single migration to entity component data.
    async fn migrate_entity(
        &self,
        entity_id: &str,
        component: &str,
        data: &JsonValue,
        migration: &Migration,
    ) -> Result<MigrationResult, MigrationError>;

    /// Applies a chain of migrations to entity component data.
    async fn migrate_entity_chain(
        &self,
        entity_id: &str,
        component: &str,
        data: &JsonValue,
        migrations: &[&Migration],
    ) -> Result<MigrationResult, MigrationError> {
        if migrations.is_empty() {
            return Ok(MigrationResult {
                entity_id: entity_id.to_string(),
                component: component.to_string(),
                from_version: SchemaVersion::initial(),
                to_version: SchemaVersion::initial(),
                success: true,
                error: None,
                original_data: Some(data.clone()),
                migrated_data: Some(data.clone()),
            });
        }

        let from_version = migrations
            .first()
            .map(|m| m.from_version.clone())
            .unwrap_or_else(SchemaVersion::initial);
        let to_version = migrations
            .last()
            .map(|m| m.to_version.clone())
            .unwrap_or_else(SchemaVersion::initial);

        let mut current_data = data.clone();
        for migration in migrations {
            current_data = migration.apply(&current_data)?;
        }

        Ok(MigrationResult::success(
            entity_id,
            component,
            from_version,
            to_version,
            data.clone(),
            current_data,
        ))
    }

    /// Runs a batch migration.
    async fn migrate_batch(
        &self,
        component: &str,
        from: &SchemaVersion,
        to: &SchemaVersion,
        options: BatchMigrationOptions,
        progress_callback: Option<Box<dyn Fn(&MigrationProgress) + Send + Sync>>,
    ) -> Result<Vec<MigrationResult>, MigrationError>;

    /// Rolls back a migration using the stored original data.
    async fn rollback(&self, result: &MigrationResult) -> Result<(), MigrationError>;
}

// ============================================================================
// DefaultMigrationExecutor
// ============================================================================

/// Default implementation of MigrationExecutor.
///
/// This executor applies migrations in-memory and does not persist changes.
/// It's useful for testing and dry-run scenarios.
pub struct DefaultMigrationExecutor {
    registry: Arc<MigrationRegistry>,
}

impl DefaultMigrationExecutor {
    /// Creates a new executor with the given registry.
    pub fn new(registry: Arc<MigrationRegistry>) -> Self {
        Self { registry }
    }

    /// Returns a reference to the migration registry.
    pub fn registry(&self) -> &MigrationRegistry {
        &self.registry
    }
}

#[async_trait]
impl MigrationExecutor for DefaultMigrationExecutor {
    async fn migrate_entity(
        &self,
        entity_id: &str,
        component: &str,
        data: &JsonValue,
        migration: &Migration,
    ) -> Result<MigrationResult, MigrationError> {
        match migration.apply(data) {
            Ok(migrated) => Ok(MigrationResult::success(
                entity_id,
                component,
                migration.from_version.clone(),
                migration.to_version.clone(),
                data.clone(),
                migrated,
            )),
            Err(e) => Ok(MigrationResult::failure(
                entity_id,
                component,
                migration.from_version.clone(),
                migration.to_version.clone(),
                data.clone(),
                e.to_string(),
            )),
        }
    }

    async fn migrate_batch(
        &self,
        component: &str,
        from: &SchemaVersion,
        to: &SchemaVersion,
        _options: BatchMigrationOptions,
        _progress_callback: Option<Box<dyn Fn(&MigrationProgress) + Send + Sync>>,
    ) -> Result<Vec<MigrationResult>, MigrationError> {
        // Verify migration path exists
        let _migrations = self.registry.find_migration_chain(component, from, to)?;

        // In a real implementation, this would:
        // 1. Query storage for entities with this component
        // 2. Apply migrations in batches
        // 3. Report progress via callback
        // 4. Persist migrated data
        // For now, this is a stub that just verifies the migration path exists.

        Ok(Vec::new())
    }

    async fn rollback(&self, result: &MigrationResult) -> Result<(), MigrationError> {
        if result.original_data.is_none() {
            return Err(MigrationError::RollbackFailed(
                "No original data stored for rollback".to_string(),
            ));
        }

        // In a real implementation, this would restore the original data
        // to the storage. For now, we just verify the data exists.
        Ok(())
    }
}

impl std::fmt::Debug for DefaultMigrationExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DefaultMigrationExecutor")
            .field("registry", &self.registry)
            .finish()
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // ========================================================================
    // MigrationError tests
    // ========================================================================

    #[test]
    fn test_migration_error_display() {
        let v1 = SchemaVersion::new(1, 0, 0);
        let v2 = SchemaVersion::new(2, 0, 0);

        let err = MigrationError::NotFound(v1.clone(), v2.clone());
        assert!(err.to_string().contains("1.0.0"));
        assert!(err.to_string().contains("2.0.0"));

        let err = MigrationError::TransformFailed("test error".to_string());
        assert!(err.to_string().contains("test error"));

        let err = MigrationError::NoPath(v1, v2);
        assert!(err.to_string().contains("No migration path"));
    }

    // ========================================================================
    // Migration tests
    // ========================================================================

    fn identity_transform() -> TransformFn {
        Arc::new(|data| Ok(data.clone()))
    }

    fn add_field_transform(field: &'static str, value: JsonValue) -> TransformFn {
        Arc::new(move |data| {
            let mut obj = data.clone();
            if let Some(map) = obj.as_object_mut() {
                map.insert(field.to_string(), value.clone());
            }
            Ok(obj)
        })
    }

    fn remove_field_transform(field: &'static str) -> TransformFn {
        Arc::new(move |data| {
            let mut obj = data.clone();
            if let Some(map) = obj.as_object_mut() {
                map.remove(field);
            }
            Ok(obj)
        })
    }

    #[test]
    fn test_migration_new() {
        let m = Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        );

        assert_eq!(m.component, "Position");
        assert_eq!(m.from_version, SchemaVersion::new(1, 0, 0));
        assert_eq!(m.to_version, SchemaVersion::new(2, 0, 0));
        assert!(!m.reversible);
        assert!(m.description.is_empty());
    }

    #[test]
    fn test_migration_with_description() {
        let m = Migration::new(
            "Test",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        )
        .with_description("Add z coordinate");

        assert_eq!(m.description, "Add z coordinate");
    }

    #[test]
    fn test_migration_with_reverse() {
        let m = Migration::new(
            "Test",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            add_field_transform("z", json!(0.0)),
        )
        .with_reverse(remove_field_transform("z"));

        assert!(m.reversible);
        assert!(m.reverse_transform.is_some());
    }

    #[test]
    fn test_migration_apply() {
        let m = Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            add_field_transform("z", json!(0.0)),
        );

        let data = json!({"x": 1.0, "y": 2.0});
        let result = m.apply(&data).unwrap();

        assert_eq!(result["x"], 1.0);
        assert_eq!(result["y"], 2.0);
        assert_eq!(result["z"], 0.0);
    }

    #[test]
    fn test_migration_rollback_success() {
        let m = Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            add_field_transform("z", json!(0.0)),
        )
        .with_reverse(remove_field_transform("z"));

        let data = json!({"x": 1.0, "y": 2.0, "z": 0.0});
        let result = m.rollback(&data).unwrap();

        assert_eq!(result["x"], 1.0);
        assert_eq!(result["y"], 2.0);
        assert!(result.get("z").is_none());
    }

    #[test]
    fn test_migration_rollback_not_reversible() {
        let m = Migration::new(
            "Test",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        );

        let data = json!({});
        let result = m.rollback(&data);

        assert!(matches!(result, Err(MigrationError::RollbackFailed(_))));
    }

    #[test]
    fn test_migration_id() {
        let m = Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        );

        assert_eq!(m.id(), "Position:1.0.0:2.0.0");
    }

    #[test]
    fn test_migration_debug() {
        let m = Migration::new(
            "Test",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        )
        .with_description("Test migration");

        let debug = format!("{:?}", m);
        assert!(debug.contains("Test"));
        assert!(debug.contains("Test migration"));
    }

    // ========================================================================
    // MigrationResult tests
    // ========================================================================

    #[test]
    fn test_migration_result_success() {
        let result = MigrationResult::success(
            "entity-1",
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            json!({"x": 1}),
            json!({"x": 1, "z": 0}),
        );

        assert!(result.is_success());
        assert!(!result.is_failure());
        assert!(result.error.is_none());
        assert!(result.original_data.is_some());
        assert!(result.migrated_data.is_some());
    }

    #[test]
    fn test_migration_result_failure() {
        let result = MigrationResult::failure(
            "entity-1",
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            json!({"x": 1}),
            "Transform failed",
        );

        assert!(result.is_failure());
        assert!(!result.is_success());
        assert_eq!(result.error, Some("Transform failed".to_string()));
        assert!(result.migrated_data.is_none());
    }

    // ========================================================================
    // MigrationProgress tests
    // ========================================================================

    #[test]
    fn test_migration_progress_new() {
        let progress = MigrationProgress::new(100);

        assert_eq!(progress.total, 100);
        assert_eq!(progress.completed, 0);
        assert_eq!(progress.failed, 0);
        assert_eq!(progress.in_progress, 0);
    }

    #[test]
    fn test_migration_progress_percentage() {
        let mut progress = MigrationProgress::new(100);
        assert_eq!(progress.percentage(), 0.0);

        progress.completed = 50;
        assert_eq!(progress.percentage(), 50.0);

        progress.failed = 25;
        assert_eq!(progress.percentage(), 75.0);
    }

    #[test]
    fn test_migration_progress_percentage_zero_total() {
        let progress = MigrationProgress::new(0);
        assert_eq!(progress.percentage(), 100.0);
    }

    #[test]
    fn test_migration_progress_is_complete() {
        let mut progress = MigrationProgress::new(100);
        assert!(!progress.is_complete());

        progress.completed = 100;
        assert!(progress.is_complete());
    }

    #[test]
    fn test_migration_progress_is_complete_with_failures() {
        let mut progress = MigrationProgress::new(100);
        progress.completed = 80;
        progress.failed = 20;
        assert!(progress.is_complete());
    }

    #[test]
    fn test_migration_progress_processed() {
        let mut progress = MigrationProgress::new(100);
        progress.completed = 30;
        progress.failed = 10;

        assert_eq!(progress.processed(), 40);
    }

    #[test]
    fn test_migration_progress_remaining() {
        let mut progress = MigrationProgress::new(100);
        progress.completed = 30;
        progress.failed = 10;

        assert_eq!(progress.remaining(), 60);
    }

    #[test]
    fn test_migration_progress_record_success() {
        let mut progress = MigrationProgress::new(100);
        progress.in_progress = 5;

        progress.record_success();

        assert_eq!(progress.completed, 1);
        assert_eq!(progress.in_progress, 4);
    }

    #[test]
    fn test_migration_progress_record_failure() {
        let mut progress = MigrationProgress::new(100);
        progress.in_progress = 5;

        progress.record_failure();

        assert_eq!(progress.failed, 1);
        assert_eq!(progress.in_progress, 4);
    }

    #[test]
    fn test_migration_progress_record_started() {
        let mut progress = MigrationProgress::new(100);
        progress.record_started();
        assert_eq!(progress.in_progress, 1);
    }

    // ========================================================================
    // BatchMigrationOptions tests
    // ========================================================================

    #[test]
    fn test_batch_migration_options_default() {
        let options = BatchMigrationOptions::default();

        assert_eq!(options.batch_size, 1000);
        assert!(!options.stop_on_error);
        assert!(!options.dry_run);
        assert!(options.validate);
        assert!(options.enable_rollback);
    }

    #[test]
    fn test_batch_migration_options_dry_run() {
        let options = BatchMigrationOptions::dry_run();
        assert!(options.dry_run);
    }

    #[test]
    fn test_batch_migration_options_strict() {
        let options = BatchMigrationOptions::strict();
        assert!(options.stop_on_error);
    }

    #[test]
    fn test_batch_migration_options_builder() {
        let options = BatchMigrationOptions::default()
            .with_batch_size(500)
            .with_stop_on_error(true)
            .with_dry_run(true)
            .with_validate(false)
            .with_rollback(false);

        assert_eq!(options.batch_size, 500);
        assert!(options.stop_on_error);
        assert!(options.dry_run);
        assert!(!options.validate);
        assert!(!options.enable_rollback);
    }

    // ========================================================================
    // MigrationRegistry tests
    // ========================================================================

    #[test]
    fn test_registry_new() {
        let registry = MigrationRegistry::new();
        assert!(registry.is_empty());
        assert_eq!(registry.len(), 0);
    }

    #[test]
    fn test_registry_register_and_get() {
        let mut registry = MigrationRegistry::new();
        let m = Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        );

        registry.register(m);

        let retrieved = registry.get(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(2, 0, 0),
        );

        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().component, "Position");
    }

    #[test]
    fn test_registry_unregister() {
        let mut registry = MigrationRegistry::new();
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        ));

        let removed = registry.unregister(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(2, 0, 0),
        );

        assert!(removed.is_some());
        assert!(registry.get(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(2, 0, 0),
        ).is_none());
    }

    #[test]
    fn test_registry_find_chain_direct() {
        let mut registry = MigrationRegistry::new();
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        ));

        let chain = registry.find_migration_chain(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(2, 0, 0),
        ).unwrap();

        assert_eq!(chain.len(), 1);
        assert_eq!(chain[0].from_version, SchemaVersion::new(1, 0, 0));
        assert_eq!(chain[0].to_version, SchemaVersion::new(2, 0, 0));
    }

    #[test]
    fn test_registry_find_chain_multi_hop() {
        let mut registry = MigrationRegistry::new();

        // v1 -> v2 -> v3
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        ));
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(2, 0, 0),
            SchemaVersion::new(3, 0, 0),
            identity_transform(),
        ));

        let chain = registry.find_migration_chain(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(3, 0, 0),
        ).unwrap();

        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].from_version, SchemaVersion::new(1, 0, 0));
        assert_eq!(chain[0].to_version, SchemaVersion::new(2, 0, 0));
        assert_eq!(chain[1].from_version, SchemaVersion::new(2, 0, 0));
        assert_eq!(chain[1].to_version, SchemaVersion::new(3, 0, 0));
    }

    #[test]
    fn test_registry_find_chain_same_version() {
        let registry = MigrationRegistry::new();

        let chain = registry.find_migration_chain(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(1, 0, 0),
        ).unwrap();

        assert!(chain.is_empty());
    }

    #[test]
    fn test_registry_find_chain_no_path() {
        let mut registry = MigrationRegistry::new();
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        ));

        let result = registry.find_migration_chain(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(5, 0, 0),
        );

        assert!(matches!(result, Err(MigrationError::NoPath(_, _))));
    }

    #[test]
    fn test_registry_find_chain_component_not_found() {
        let registry = MigrationRegistry::new();

        let result = registry.find_migration_chain(
            "Unknown",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(2, 0, 0),
        );

        assert!(matches!(result, Err(MigrationError::ComponentNotFound(_))));
    }

    #[test]
    fn test_registry_list_migrations() {
        let mut registry = MigrationRegistry::new();
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        ));
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(2, 0, 0),
            SchemaVersion::new(3, 0, 0),
            identity_transform(),
        ));

        let migrations = registry.list_migrations("Position");
        assert_eq!(migrations.len(), 2);
    }

    #[test]
    fn test_registry_list_components() {
        let mut registry = MigrationRegistry::new();
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        ));
        registry.register(Migration::new(
            "Health",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        ));

        let components = registry.list_components();
        assert_eq!(components.len(), 2);
        assert!(components.contains(&"Position"));
        assert!(components.contains(&"Health"));
    }

    #[test]
    fn test_registry_len() {
        let mut registry = MigrationRegistry::new();
        assert_eq!(registry.len(), 0);

        registry.register(Migration::new(
            "A",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        ));
        registry.register(Migration::new(
            "B",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        ));

        assert_eq!(registry.len(), 2);
    }

    #[test]
    fn test_registry_has_migration() {
        let mut registry = MigrationRegistry::new();
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        ));

        assert!(registry.has_migration(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(2, 0, 0),
        ));
        assert!(!registry.has_migration(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(3, 0, 0),
        ));
    }

    #[test]
    fn test_registry_has_path() {
        let mut registry = MigrationRegistry::new();
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        ));
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(2, 0, 0),
            SchemaVersion::new(3, 0, 0),
            identity_transform(),
        ));

        assert!(registry.has_path(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(3, 0, 0),
        ));
        assert!(!registry.has_path(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(5, 0, 0),
        ));
    }

    #[test]
    fn test_registry_clear() {
        let mut registry = MigrationRegistry::new();
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        ));

        registry.clear();
        assert!(registry.is_empty());
    }

    // ========================================================================
    // DefaultMigrationExecutor tests
    // ========================================================================

    #[tokio::test]
    async fn test_executor_migrate_entity_success() {
        let mut registry = MigrationRegistry::new();
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            add_field_transform("z", json!(0.0)),
        ));

        let executor = DefaultMigrationExecutor::new(Arc::new(registry));
        let migration = executor.registry().get(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(2, 0, 0),
        ).unwrap();

        let data = json!({"x": 1.0, "y": 2.0});
        let result = executor.migrate_entity("entity-1", "Position", &data, migration).await.unwrap();

        assert!(result.is_success());
        assert_eq!(result.migrated_data.unwrap()["z"], 0.0);
    }

    #[tokio::test]
    async fn test_executor_migrate_entity_failure() {
        let mut registry = MigrationRegistry::new();
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            Arc::new(|_| Err(MigrationError::TransformFailed("test failure".to_string()))),
        ));

        let executor = DefaultMigrationExecutor::new(Arc::new(registry));
        let migration = executor.registry().get(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(2, 0, 0),
        ).unwrap();

        let data = json!({"x": 1.0});
        let result = executor.migrate_entity("entity-1", "Position", &data, migration).await.unwrap();

        assert!(result.is_failure());
        assert!(result.error.unwrap().contains("test failure"));
    }

    #[tokio::test]
    async fn test_executor_migrate_entity_chain() {
        let mut registry = MigrationRegistry::new();
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            add_field_transform("z", json!(0.0)),
        ));
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(2, 0, 0),
            SchemaVersion::new(3, 0, 0),
            add_field_transform("w", json!(1.0)),
        ));

        let executor = DefaultMigrationExecutor::new(Arc::new(registry));
        let chain = executor.registry().find_migration_chain(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(3, 0, 0),
        ).unwrap();

        let data = json!({"x": 1.0, "y": 2.0});
        let result = executor.migrate_entity_chain("entity-1", "Position", &data, &chain).await.unwrap();

        assert!(result.is_success());
        let migrated = result.migrated_data.unwrap();
        assert_eq!(migrated["x"], 1.0);
        assert_eq!(migrated["y"], 2.0);
        assert_eq!(migrated["z"], 0.0);
        assert_eq!(migrated["w"], 1.0);
    }

    #[tokio::test]
    async fn test_executor_migrate_entity_chain_empty() {
        let registry = MigrationRegistry::new();
        let executor = DefaultMigrationExecutor::new(Arc::new(registry));

        let data = json!({"x": 1.0});
        let chain: Vec<&Migration> = vec![];
        let result = executor.migrate_entity_chain("entity-1", "Position", &data, &chain).await.unwrap();

        assert!(result.is_success());
        assert_eq!(result.migrated_data.unwrap(), data);
    }

    #[tokio::test]
    async fn test_executor_rollback_success() {
        let registry = MigrationRegistry::new();
        let executor = DefaultMigrationExecutor::new(Arc::new(registry));

        let result = MigrationResult::success(
            "entity-1",
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            json!({"x": 1}),
            json!({"x": 1, "z": 0}),
        );

        let rollback_result = executor.rollback(&result).await;
        assert!(rollback_result.is_ok());
    }

    #[tokio::test]
    async fn test_executor_rollback_no_original() {
        let registry = MigrationRegistry::new();
        let executor = DefaultMigrationExecutor::new(Arc::new(registry));

        let result = MigrationResult {
            entity_id: "entity-1".to_string(),
            component: "Position".to_string(),
            from_version: SchemaVersion::new(1, 0, 0),
            to_version: SchemaVersion::new(2, 0, 0),
            success: true,
            error: None,
            original_data: None,
            migrated_data: Some(json!({})),
        };

        let rollback_result = executor.rollback(&result).await;
        assert!(matches!(rollback_result, Err(MigrationError::RollbackFailed(_))));
    }

    #[tokio::test]
    async fn test_executor_migrate_batch() {
        let mut registry = MigrationRegistry::new();
        registry.register(Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            identity_transform(),
        ));

        let executor = DefaultMigrationExecutor::new(Arc::new(registry));
        let options = BatchMigrationOptions::default();

        let results = executor.migrate_batch(
            "Position",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(2, 0, 0),
            options,
            None,
        ).await.unwrap();

        // Default executor returns empty results
        assert!(results.is_empty());
    }

    #[tokio::test]
    async fn test_executor_migrate_batch_no_path() {
        let registry = MigrationRegistry::new();
        let executor = DefaultMigrationExecutor::new(Arc::new(registry));
        let options = BatchMigrationOptions::default();

        let result = executor.migrate_batch(
            "Unknown",
            &SchemaVersion::new(1, 0, 0),
            &SchemaVersion::new(2, 0, 0),
            options,
            None,
        ).await;

        assert!(result.is_err());
    }
}
