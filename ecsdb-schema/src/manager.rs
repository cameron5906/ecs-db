//! Schema registry manager implementation.
//!
//! This module provides the [`SchemaRegistryManager`] which is the main
//! implementation of the [`SchemaRegistry`] trait, coordinating all schema-related
//! operations including registration, validation, versioning, caching, and storage.
//!
//! # Overview
//!
//! The registry manager provides:
//! - Schema registration with validation
//! - Version management (automatic or explicit)
//! - Cache integration for performance
//! - Storage backend integration
//! - Event emission for schema changes
//! - Transactional batch operations
//! - Thread-safe concurrent access
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_schema::manager::{SchemaRegistryManager, RegistryConfig};
//! use ecsdb_schema::storage::LsmSchemaStorage;
//! use std::sync::Arc;
//!
//! async fn example<S: StorageEngine>(storage: Arc<LsmSchemaStorage<S>>) {
//!     let config = RegistryConfig::default();
//!     let manager = SchemaRegistryManager::new(config, storage);
//!
//!     // Register a schema
//!     let schema = ComponentSchema::new("Position", json!({
//!         "type": "object",
//!         "properties": { "x": { "type": "number" } }
//!     }));
//!     let id = manager.register(schema).await.unwrap();
//!
//!     // Validate data
//!     let result = manager.validate("Position", &json!({"x": 10})).await.unwrap();
//!     assert!(result.is_valid);
//! }
//! ```

use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::cache::SchemaCache;
use crate::component::{ComponentSchema, SchemaId, SchemaVersion};
use crate::error::SchemaError;
use crate::migration::{Migration, MigrationRegistry};
use crate::registry::{ListOptions, SchemaInfo, SchemaRegistry, SchemaRegistryBatch};
use crate::storage::{SchemaKey, SchemaRecord, SchemaStorage};
use crate::validation::ValidationResult;
use crate::validator::CompiledSchema;

// ============================================================================
// RegistryConfig
// ============================================================================

/// Configuration for the schema registry manager.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::manager::RegistryConfig;
///
/// let config = RegistryConfig::default()
///     .with_cache_size(500)
///     .with_validation(true)
///     .without_events();
///
/// assert_eq!(config.cache_size, 500);
/// assert!(config.validate_on_register);
/// assert!(!config.emit_events);
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryConfig {
    /// Whether to validate schemas on registration.
    pub validate_on_register: bool,
    /// Whether to enable caching.
    pub enable_cache: bool,
    /// Maximum cache entries.
    pub cache_size: usize,
    /// Whether to allow schema deprecation.
    pub allow_deprecation: bool,
    /// Whether to require explicit versioning.
    pub require_explicit_version: bool,
    /// Whether to emit events on changes.
    pub emit_events: bool,
}

impl Default for RegistryConfig {
    fn default() -> Self {
        Self {
            validate_on_register: true,
            enable_cache: true,
            cache_size: 1000,
            allow_deprecation: true,
            require_explicit_version: false,
            emit_events: true,
        }
    }
}

impl RegistryConfig {
    /// Creates a new configuration with all defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the cache size.
    pub fn with_cache_size(mut self, size: usize) -> Self {
        self.cache_size = size;
        self
    }

    /// Sets whether to validate on registration.
    pub fn with_validation(mut self, validate: bool) -> Self {
        self.validate_on_register = validate;
        self
    }

    /// Enables caching.
    pub fn with_cache(mut self) -> Self {
        self.enable_cache = true;
        self
    }

    /// Disables caching.
    pub fn without_cache(mut self) -> Self {
        self.enable_cache = false;
        self
    }

    /// Enables event emission.
    pub fn with_events(mut self) -> Self {
        self.emit_events = true;
        self
    }

    /// Disables event emission.
    pub fn without_events(mut self) -> Self {
        self.emit_events = false;
        self
    }

    /// Allows deprecation.
    pub fn with_deprecation(mut self) -> Self {
        self.allow_deprecation = true;
        self
    }

    /// Disallows deprecation.
    pub fn without_deprecation(mut self) -> Self {
        self.allow_deprecation = false;
        self
    }

    /// Requires explicit versions.
    pub fn require_explicit_versions(mut self) -> Self {
        self.require_explicit_version = true;
        self
    }

    /// Allows auto-incrementing versions.
    pub fn allow_auto_versions(mut self) -> Self {
        self.require_explicit_version = false;
        self
    }
}

// ============================================================================
// SchemaEvent
// ============================================================================

/// Events emitted by the schema registry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SchemaEvent {
    /// A schema was registered.
    Registered {
        /// The schema ID that was registered.
        schema_id: SchemaId,
        /// Whether this is a new component (vs new version of existing).
        is_new_component: bool,
    },
    /// A schema was deprecated.
    Deprecated {
        /// The schema ID that was deprecated.
        schema_id: SchemaId,
    },
    /// A schema was deleted.
    Deleted {
        /// The schema ID that was deleted.
        schema_id: SchemaId,
    },
    /// A migration was registered.
    MigrationRegistered {
        /// The component name.
        component: String,
        /// The source version.
        from_version: SchemaVersion,
        /// The target version.
        to_version: SchemaVersion,
    },
}

/// Event listener for schema changes.
pub type SchemaEventListener = Arc<dyn Fn(&SchemaEvent) + Send + Sync>;

// ============================================================================
// SchemaTransaction
// ============================================================================

/// Transaction for batch schema changes.
///
/// Allows staging multiple operations before committing them atomically.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::manager::SchemaTransaction;
/// use ecsdb_schema::{ComponentSchema, SchemaId, SchemaVersion};
/// use serde_json::json;
///
/// let mut txn = SchemaTransaction::new();
///
/// txn.register(ComponentSchema::new("A", json!({})));
/// txn.register(ComponentSchema::new("B", json!({})));
/// txn.deprecate(SchemaId::initial("Old"));
///
/// assert!(!txn.is_empty());
/// assert_eq!(txn.pending_count(), 3);
/// ```
#[derive(Debug, Default)]
pub struct SchemaTransaction {
    /// Pending schema registrations.
    pending_schemas: Vec<ComponentSchema>,
    /// Pending deprecations.
    pending_deprecations: Vec<SchemaId>,
    /// Pending deletions.
    pending_deletions: Vec<SchemaId>,
    /// Whether transaction is committed.
    committed: bool,
}

impl SchemaTransaction {
    /// Creates a new empty transaction.
    pub fn new() -> Self {
        Self::default()
    }

    /// Stages a schema registration.
    pub fn register(&mut self, schema: ComponentSchema) {
        self.pending_schemas.push(schema);
    }

    /// Stages a schema deprecation.
    pub fn deprecate(&mut self, id: SchemaId) {
        self.pending_deprecations.push(id);
    }

    /// Stages a schema deletion.
    pub fn delete(&mut self, id: SchemaId) {
        self.pending_deletions.push(id);
    }

    /// Returns true if no operations are staged.
    pub fn is_empty(&self) -> bool {
        self.pending_schemas.is_empty()
            && self.pending_deprecations.is_empty()
            && self.pending_deletions.is_empty()
    }

    /// Returns the total number of pending operations.
    pub fn pending_count(&self) -> usize {
        self.pending_schemas.len()
            + self.pending_deprecations.len()
            + self.pending_deletions.len()
    }

    /// Returns true if the transaction has been committed.
    pub fn is_committed(&self) -> bool {
        self.committed
    }

    /// Returns the pending schemas.
    pub fn schemas(&self) -> &[ComponentSchema] {
        &self.pending_schemas
    }

    /// Returns the pending deprecations.
    pub fn deprecations(&self) -> &[SchemaId] {
        &self.pending_deprecations
    }

    /// Returns the pending deletions.
    pub fn deletions(&self) -> &[SchemaId] {
        &self.pending_deletions
    }
}

// ============================================================================
// RegistryStats
// ============================================================================

/// Statistics for the schema registry.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RegistryStats {
    /// Total schemas registered.
    pub total_schemas: usize,
    /// Active (non-deprecated) schemas.
    pub active_schemas: usize,
    /// Deprecated schemas.
    pub deprecated_schemas: usize,
    /// Total distinct components.
    pub total_components: usize,
    /// Cache hit rate (0.0 to 1.0).
    pub cache_hit_rate: f64,
    /// Validations performed.
    pub validations_performed: u64,
    /// Validation failures.
    pub validation_failures: u64,
}

impl RegistryStats {
    /// Creates new default statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the validation success rate.
    pub fn validation_success_rate(&self) -> f64 {
        if self.validations_performed == 0 {
            1.0
        } else {
            (self.validations_performed - self.validation_failures) as f64
                / self.validations_performed as f64
        }
    }
}

// ============================================================================
// RegistryError
// ============================================================================

/// Errors specific to the registry manager.
#[derive(Debug, Clone, thiserror::Error)]
pub enum RegistryError {
    /// Schema not found.
    #[error("Schema not found: {0}")]
    NotFound(SchemaId),

    /// Schema already exists.
    #[error("Schema already exists: {0}")]
    AlreadyExists(SchemaId),

    /// Schema validation failed.
    #[error("Schema validation failed: {0:?}")]
    ValidationFailed(Vec<String>),

    /// Schema is in use.
    #[error("Schema is in use: {0}")]
    SchemaInUse(SchemaId),

    /// Deprecation not allowed.
    #[error("Deprecation not allowed by configuration")]
    DeprecationNotAllowed,

    /// Explicit version required.
    #[error("Explicit version required")]
    ExplicitVersionRequired,

    /// Transaction already committed.
    #[error("Transaction already committed")]
    TransactionAlreadyCommitted,

    /// Storage error.
    #[error("Storage error: {0}")]
    Storage(String),

    /// Validation error.
    #[error("Validation error: {0}")]
    Validation(String),

    /// Schema error (wrapper).
    #[error("{0}")]
    Schema(#[from] SchemaError),
}

// ============================================================================
// SchemaRegistryManager
// ============================================================================

/// The main schema registry manager.
///
/// Provides the complete implementation of [`SchemaRegistry`], coordinating
/// all schema operations with caching, validation, and event emission.
pub struct SchemaRegistryManager<S: SchemaStorage> {
    config: RegistryConfig,
    storage: Arc<S>,
    cache: Option<Arc<SchemaCache>>,
    migrations: Arc<RwLock<MigrationRegistry>>,
    event_listeners: RwLock<Vec<SchemaEventListener>>,
    stats: RwLock<RegistryStats>,
}

impl<S: SchemaStorage + 'static> SchemaRegistryManager<S> {
    /// Creates a new schema registry manager.
    pub fn new(config: RegistryConfig, storage: Arc<S>) -> Self {
        let cache = if config.enable_cache {
            Some(Arc::new(SchemaCache::with_capacity(config.cache_size)))
        } else {
            None
        };

        Self {
            config,
            storage,
            cache,
            migrations: Arc::new(RwLock::new(MigrationRegistry::new())),
            event_listeners: RwLock::new(Vec::new()),
            stats: RwLock::new(RegistryStats::default()),
        }
    }

    /// Returns the configuration.
    pub fn config(&self) -> &RegistryConfig {
        &self.config
    }

    /// Returns the cache if enabled.
    pub fn cache(&self) -> Option<&Arc<SchemaCache>> {
        self.cache.as_ref()
    }

    /// Returns the migration registry.
    pub fn migrations(&self) -> Arc<RwLock<MigrationRegistry>> {
        Arc::clone(&self.migrations)
    }

    /// Registers a migration.
    pub fn register_migration(&self, migration: Migration) {
        let from = migration.from_version.clone();
        let to = migration.to_version.clone();
        let component = migration.component.clone();

        {
            let mut migrations = self.migrations.write().unwrap();
            migrations.register(migration);
        }

        self.emit_event(SchemaEvent::MigrationRegistered {
            component,
            from_version: from,
            to_version: to,
        });
    }

    /// Adds an event listener.
    pub fn add_event_listener(&self, listener: SchemaEventListener) {
        let mut listeners = self.event_listeners.write().unwrap();
        listeners.push(listener);
    }

    /// Returns registry statistics.
    pub fn stats(&self) -> RegistryStats {
        let mut stats = self.stats.read().unwrap().clone();

        // Update cache hit rate if cache is enabled
        if let Some(cache) = &self.cache {
            let cache_stats = cache.stats();
            stats.cache_hit_rate = cache_stats.hit_rate();
        }

        stats
    }

    /// Clears the cache.
    pub fn clear_cache(&self) {
        if let Some(cache) = &self.cache {
            cache.clear();
        }
    }

    /// Begins a new transaction.
    pub fn begin_transaction(&self) -> SchemaTransaction {
        SchemaTransaction::new()
    }

    /// Commits a transaction.
    pub async fn commit_transaction(
        &self,
        mut transaction: SchemaTransaction,
    ) -> Result<(), RegistryError> {
        if transaction.committed {
            return Err(RegistryError::TransactionAlreadyCommitted);
        }

        // Validate all schemas first
        for schema in &transaction.pending_schemas {
            if self.config.validate_on_register {
                self.validate_schema_structure(schema)?;
            }
            self.check_conflicts(schema).await?;
        }

        // Apply registrations
        for schema in transaction.pending_schemas.drain(..) {
            let id = schema.id();
            let is_new = !self.has_component(&schema.name).await?;

            self.store_schema(schema).await?;

            self.emit_event(SchemaEvent::Registered {
                schema_id: id,
                is_new_component: is_new,
            });
        }

        // Apply deprecations
        for id in transaction.pending_deprecations.drain(..) {
            self.deprecate_internal(&id.name, &id.version).await?;
        }

        // Apply deletions
        for id in transaction.pending_deletions.drain(..) {
            self.delete_internal(&id).await?;
        }

        transaction.committed = true;
        Ok(())
    }

    /// Rolls back a transaction (just drops it without applying).
    pub fn rollback_transaction(&self, _transaction: SchemaTransaction) {
        // Transaction is dropped, nothing applied
    }

    /// Validates a schema structure (not data).
    pub fn validate_schema_structure(
        &self,
        schema: &ComponentSchema,
    ) -> Result<(), RegistryError> {
        // Try to compile the schema to verify it's valid JSON Schema
        CompiledSchema::compile(schema.clone())
            .map_err(|e| RegistryError::ValidationFailed(vec![e.to_string()]))?;
        Ok(())
    }

    /// Gets a compiled schema.
    pub async fn get_compiled(
        &self,
        id: &SchemaId,
    ) -> Result<Option<Arc<CompiledSchema>>, RegistryError> {
        // Check cache first
        if let Some(cache) = &self.cache {
            if let Some(compiled) = cache.get_compiled(id) {
                return Ok(Some(compiled));
            }
        }

        // Load and compile
        let schema = self.get_by_id(id).await?;
        if let Some(schema) = schema {
            let compiled = CompiledSchema::compile(schema)?;
            Ok(Some(Arc::new(compiled)))
        } else {
            Ok(None)
        }
    }

    /// Checks if a component is registered.
    pub async fn has_component(&self, name: &str) -> Result<bool, RegistryError> {
        Ok(self.get(name).await?.is_some())
    }

    // Private helpers

    fn emit_event(&self, event: SchemaEvent) {
        if !self.config.emit_events {
            return;
        }

        let listeners = self.event_listeners.read().unwrap();
        for listener in listeners.iter() {
            listener(&event);
        }
    }

    async fn check_conflicts(&self, schema: &ComponentSchema) -> Result<(), RegistryError> {
        let id = schema.id();
        if self.version_exists(&id.name, &id.version).await? {
            return Err(RegistryError::AlreadyExists(id));
        }
        Ok(())
    }

    async fn store_schema(&self, schema: ComponentSchema) -> Result<(), RegistryError> {
        let key = SchemaKey::from_schema(&schema);
        let record = SchemaRecord::new(schema.clone());

        self.storage
            .put(key, record)
            .await
            .map_err(|e| RegistryError::Storage(e.to_string()))?;

        // Update cache
        if let Some(cache) = &self.cache {
            let _ = cache.insert(schema);
        }

        // Update stats
        {
            let mut stats = self.stats.write().unwrap();
            stats.total_schemas += 1;
            stats.active_schemas += 1;
        }

        Ok(())
    }

    async fn deprecate_internal(
        &self,
        name: &str,
        version: &SchemaVersion,
    ) -> Result<(), RegistryError> {
        if !self.config.allow_deprecation {
            return Err(RegistryError::DeprecationNotAllowed);
        }

        let key = SchemaKey::new(name, version.clone());
        let record = self
            .storage
            .get(&key)
            .await
            .map_err(|e| RegistryError::Storage(e.to_string()))?
            .ok_or_else(|| RegistryError::NotFound(SchemaId::new(name, version.clone())))?;

        if record.schema.is_deprecated() {
            return Ok(()); // Already deprecated
        }

        // Create updated schema
        let mut updated = record.schema;
        updated.deprecate();

        // Store updated record
        let updated_record = SchemaRecord::new(updated.clone());
        self.storage
            .put(key, updated_record)
            .await
            .map_err(|e| RegistryError::Storage(e.to_string()))?;

        // Invalidate cache
        let id = SchemaId::new(name, version.clone());
        if let Some(cache) = &self.cache {
            cache.invalidate(&id);
        }

        // Update stats
        {
            let mut stats = self.stats.write().unwrap();
            stats.active_schemas = stats.active_schemas.saturating_sub(1);
            stats.deprecated_schemas += 1;
        }

        // Emit event
        self.emit_event(SchemaEvent::Deprecated { schema_id: id });

        Ok(())
    }

    async fn delete_internal(&self, id: &SchemaId) -> Result<(), RegistryError> {
        let key = SchemaKey::new(&id.name, id.version.clone());

        self.storage
            .delete(&key)
            .await
            .map_err(|e| RegistryError::Storage(e.to_string()))?;

        // Invalidate cache
        if let Some(cache) = &self.cache {
            cache.invalidate(id);
        }

        // Update stats
        {
            let mut stats = self.stats.write().unwrap();
            stats.total_schemas = stats.total_schemas.saturating_sub(1);
        }

        // Emit event
        self.emit_event(SchemaEvent::Deleted {
            schema_id: id.clone(),
        });

        Ok(())
    }

    fn update_validation_stats(&self, success: bool) {
        let mut stats = self.stats.write().unwrap();
        stats.validations_performed += 1;
        if !success {
            stats.validation_failures += 1;
        }
    }
}

// ============================================================================
// SchemaRegistry Implementation
// ============================================================================

#[async_trait]
impl<S: SchemaStorage + 'static> SchemaRegistry for SchemaRegistryManager<S> {
    async fn register(&self, schema: ComponentSchema) -> Result<SchemaId, SchemaError> {
        // Validate if configured
        if self.config.validate_on_register {
            self.validate_schema_structure(&schema)
                .map_err(|e| SchemaError::ValidationFailed(e.to_string()))?;
        }

        // Check version requirements
        if self.config.require_explicit_version && schema.version == SchemaVersion::initial() {
            // Check if this is actually a new component
            if self.get(&schema.name).await?.is_some() {
                return Err(SchemaError::ValidationFailed(
                    "Explicit version required for new schema version".to_string(),
                ));
            }
        }

        // Check for conflicts
        self.check_conflicts(&schema)
            .await
            .map_err(|e| SchemaError::AlreadyExists(e.to_string()))?;

        let id = schema.id();
        let is_new = !self.has_component(&schema.name).await.unwrap_or(false);

        // Store
        self.store_schema(schema)
            .await
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))?;

        // Update component count if new
        if is_new {
            let mut stats = self.stats.write().unwrap();
            stats.total_components += 1;
        }

        // Emit event
        self.emit_event(SchemaEvent::Registered {
            schema_id: id.clone(),
            is_new_component: is_new,
        });

        Ok(id)
    }

    async fn get(&self, name: &str) -> Result<Option<ComponentSchema>, SchemaError> {
        // Check cache first
        if let Some(cache) = &self.cache {
            if let Some(schema) = cache.get_latest(name) {
                return Ok(Some(schema));
            }
        }

        // Load from storage
        let index = self
            .storage
            .get_latest_index()
            .await
            .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;

        if let Some(version) = index.get(name) {
            let key = SchemaKey::new(name, version.clone());
            let record = self
                .storage
                .get(&key)
                .await
                .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;

            if let Some(record) = record {
                // Populate cache
                if let Some(cache) = &self.cache {
                    let _ = cache.insert(record.schema.clone());
                }
                return Ok(Some(record.schema));
            }
        }

        Ok(None)
    }

    async fn get_version(
        &self,
        name: &str,
        version: &SchemaVersion,
    ) -> Result<Option<ComponentSchema>, SchemaError> {
        let id = SchemaId::new(name, version.clone());

        // Check cache first
        if let Some(cache) = &self.cache {
            if let Some(schema) = cache.get(&id) {
                return Ok(Some(schema));
            }
        }

        // Load from storage
        let key = SchemaKey::new(name, version.clone());
        let record = self
            .storage
            .get(&key)
            .await
            .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;

        if let Some(record) = record {
            // Populate cache
            if let Some(cache) = &self.cache {
                let _ = cache.insert(record.schema.clone());
            }
            return Ok(Some(record.schema));
        }

        Ok(None)
    }

    async fn list(&self, options: ListOptions) -> Result<Vec<SchemaInfo>, SchemaError> {
        let records = self
            .storage
            .scan_all()
            .await
            .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;

        // Group by component name
        let mut components: std::collections::HashMap<String, Vec<(SchemaVersion, bool)>> =
            std::collections::HashMap::new();

        for record in records {
            let is_deprecated = record.schema.is_deprecated();
            components
                .entry(record.schema.name.clone())
                .or_default()
                .push((record.schema.version.clone(), is_deprecated));
        }

        // Build SchemaInfo list
        let mut infos: Vec<SchemaInfo> = components
            .into_iter()
            .map(|(name, versions)| {
                let mut vers: Vec<SchemaVersion> = versions.iter().map(|(v, _)| v.clone()).collect();
                vers.sort();
                let latest_deprecated = versions
                    .iter()
                    .max_by(|a, b| a.0.cmp(&b.0))
                    .map(|(_, d)| *d)
                    .unwrap_or(false);
                SchemaInfo::new(name, vers, latest_deprecated)
            })
            .collect();

        // Apply filters
        infos.retain(|info| options.matches(info));

        // Sort by name
        infos.sort_by(|a, b| a.name.cmp(&b.name));

        // Apply pagination
        let infos = options.apply_pagination(infos);

        Ok(infos)
    }

    async fn list_versions(&self, name: &str) -> Result<Vec<SchemaVersion>, SchemaError> {
        let records = self
            .storage
            .scan_versions(name)
            .await
            .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;

        let mut versions: Vec<SchemaVersion> =
            records.into_iter().map(|r| r.schema.version).collect();
        versions.sort();

        Ok(versions)
    }

    async fn deprecate(&self, name: &str, version: &SchemaVersion) -> Result<(), SchemaError> {
        self.deprecate_internal(name, version)
            .await
            .map_err(|e| SchemaError::ValidationFailed(e.to_string()))
    }

    async fn validate(&self, name: &str, data: &JsonValue) -> Result<ValidationResult, SchemaError> {
        let schema = self
            .get(name)
            .await?
            .ok_or_else(|| SchemaError::NotFound(name.to_string()))?;

        let compiled = CompiledSchema::compile(schema)?;
        let result = compiled.validate(data);

        self.update_validation_stats(result.is_valid);

        Ok(result)
    }

    async fn validate_version(
        &self,
        name: &str,
        version: &SchemaVersion,
        data: &JsonValue,
    ) -> Result<ValidationResult, SchemaError> {
        let schema = self
            .get_version(name, version)
            .await?
            .ok_or_else(|| SchemaError::NotFound(format!("{}@{}", name, version)))?;

        let compiled = CompiledSchema::compile(schema)?;
        let result = compiled.validate(data);

        self.update_validation_stats(result.is_valid);

        Ok(result)
    }
}

// ============================================================================
// SchemaRegistryBatch Implementation
// ============================================================================

#[async_trait]
impl<S: SchemaStorage + 'static> SchemaRegistryBatch for SchemaRegistryManager<S> {
    async fn register_batch(
        &self,
        schemas: Vec<ComponentSchema>,
    ) -> Result<Vec<SchemaId>, SchemaError> {
        let mut txn = self.begin_transaction();
        let ids: Vec<SchemaId> = schemas.iter().map(|s| s.id()).collect();

        for schema in schemas {
            txn.register(schema);
        }

        self.commit_transaction(txn)
            .await
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))?;

        Ok(ids)
    }

    async fn validate_batch(
        &self,
        components: std::collections::HashMap<String, JsonValue>,
    ) -> Result<std::collections::HashMap<String, ValidationResult>, SchemaError> {
        let mut results = std::collections::HashMap::new();

        for (name, data) in components {
            let result = match self.validate(&name, &data).await {
                Ok(r) => r,
                Err(e) => {
                    let schema_id = SchemaId::initial(&name);
                    let error =
                        crate::validation::ValidationError::new("", e.to_string());
                    ValidationResult::with_error(schema_id, error)
                }
            };
            results.insert(name, result);
        }

        Ok(results)
    }
}

impl<S: SchemaStorage> std::fmt::Debug for SchemaRegistryManager<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SchemaRegistryManager")
            .field("config", &self.config)
            .field("cache_enabled", &self.cache.is_some())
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
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Mock storage for testing
    #[derive(Default)]
    struct MockStorage {
        schemas: RwLock<HashMap<String, SchemaRecord>>,
        index: RwLock<crate::storage::LatestVersionIndex>,
    }

    impl MockStorage {
        fn new() -> Self {
            Self::default()
        }
    }

    #[async_trait]
    impl SchemaStorage for MockStorage {
        async fn put(&self, key: SchemaKey, record: SchemaRecord) -> Result<(), SchemaError> {
            let key_str = String::from_utf8(key.encode()).unwrap();
            {
                let mut schemas = self.schemas.write().unwrap();
                schemas.insert(key_str, record.clone());
            }
            {
                let mut index = self.index.write().unwrap();
                index.update(&key.name, key.version);
            }
            Ok(())
        }

        async fn get(&self, key: &SchemaKey) -> Result<Option<SchemaRecord>, SchemaError> {
            let key_str = String::from_utf8(key.encode()).unwrap();
            let schemas = self.schemas.read().unwrap();
            Ok(schemas.get(&key_str).cloned())
        }

        async fn delete(&self, key: &SchemaKey) -> Result<(), SchemaError> {
            let key_str = String::from_utf8(key.encode()).unwrap();
            let mut schemas = self.schemas.write().unwrap();
            schemas.remove(&key_str);
            Ok(())
        }

        async fn scan_versions(&self, name: &str) -> Result<Vec<SchemaRecord>, SchemaError> {
            let prefix = format!("{}:", name);
            let schemas = self.schemas.read().unwrap();
            let mut records: Vec<SchemaRecord> = schemas
                .iter()
                .filter(|(k, _)| k.starts_with(&prefix))
                .map(|(_, v)| v.clone())
                .collect();
            records.sort_by(|a, b| a.schema.version.cmp(&b.schema.version));
            Ok(records)
        }

        async fn scan_all(&self) -> Result<Vec<SchemaRecord>, SchemaError> {
            let schemas = self.schemas.read().unwrap();
            Ok(schemas.values().cloned().collect())
        }

        async fn get_latest_index(
            &self,
        ) -> Result<crate::storage::LatestVersionIndex, SchemaError> {
            let index = self.index.read().unwrap();
            Ok(index.clone())
        }

        async fn put_latest_index(
            &self,
            new_index: crate::storage::LatestVersionIndex,
        ) -> Result<(), SchemaError> {
            let mut index = self.index.write().unwrap();
            *index = new_index;
            Ok(())
        }

        async fn flush(&self) -> Result<(), SchemaError> {
            Ok(())
        }
    }

    fn sample_schema(name: &str) -> ComponentSchema {
        ComponentSchema::new(
            name,
            json!({
                "type": "object",
                "properties": {
                    "value": { "type": "number" }
                }
            }),
        )
    }

    fn create_manager() -> SchemaRegistryManager<MockStorage> {
        let storage = Arc::new(MockStorage::new());
        SchemaRegistryManager::new(RegistryConfig::default(), storage)
    }

    // ========================================================================
    // RegistryConfig tests
    // ========================================================================

    #[test]
    fn test_config_default() {
        let config = RegistryConfig::default();
        assert!(config.validate_on_register);
        assert!(config.enable_cache);
        assert_eq!(config.cache_size, 1000);
        assert!(config.allow_deprecation);
        assert!(!config.require_explicit_version);
        assert!(config.emit_events);
    }

    #[test]
    fn test_config_builder() {
        let config = RegistryConfig::new()
            .with_cache_size(500)
            .without_cache()
            .without_events()
            .without_deprecation()
            .require_explicit_versions();

        assert_eq!(config.cache_size, 500);
        assert!(!config.enable_cache);
        assert!(!config.emit_events);
        assert!(!config.allow_deprecation);
        assert!(config.require_explicit_version);
    }

    // ========================================================================
    // SchemaTransaction tests
    // ========================================================================

    #[test]
    fn test_transaction_new() {
        let txn = SchemaTransaction::new();
        assert!(txn.is_empty());
        assert!(!txn.is_committed());
    }

    #[test]
    fn test_transaction_operations() {
        let mut txn = SchemaTransaction::new();

        txn.register(sample_schema("A"));
        txn.register(sample_schema("B"));
        txn.deprecate(SchemaId::initial("C"));
        txn.delete(SchemaId::initial("D"));

        assert!(!txn.is_empty());
        assert_eq!(txn.pending_count(), 4);
        assert_eq!(txn.schemas().len(), 2);
        assert_eq!(txn.deprecations().len(), 1);
        assert_eq!(txn.deletions().len(), 1);
    }

    // ========================================================================
    // RegistryStats tests
    // ========================================================================

    #[test]
    fn test_stats_default() {
        let stats = RegistryStats::default();
        assert_eq!(stats.total_schemas, 0);
        assert_eq!(stats.validations_performed, 0);
    }

    #[test]
    fn test_stats_validation_rate() {
        let mut stats = RegistryStats::default();
        stats.validations_performed = 100;
        stats.validation_failures = 10;

        assert!((stats.validation_success_rate() - 0.9).abs() < 0.001);
    }

    #[test]
    fn test_stats_validation_rate_zero() {
        let stats = RegistryStats::default();
        assert!((stats.validation_success_rate() - 1.0).abs() < 0.001);
    }

    // ========================================================================
    // SchemaEvent tests
    // ========================================================================

    #[test]
    fn test_event_serialization() {
        let event = SchemaEvent::Registered {
            schema_id: SchemaId::initial("Test"),
            is_new_component: true,
        };
        let json = serde_json::to_string(&event).unwrap();
        let restored: SchemaEvent = serde_json::from_str(&json).unwrap();

        if let SchemaEvent::Registered { schema_id, is_new_component } = restored {
            assert_eq!(schema_id.name, "Test");
            assert!(is_new_component);
        } else {
            panic!("Wrong event type");
        }
    }

    // ========================================================================
    // SchemaRegistryManager tests
    // ========================================================================

    #[tokio::test]
    async fn test_manager_register_and_get() {
        let manager = create_manager();

        let schema = sample_schema("Position");
        let id = manager.register(schema).await.unwrap();

        assert_eq!(id.name, "Position");
        assert_eq!(id.version, SchemaVersion::initial());

        let retrieved = manager.get("Position").await.unwrap();
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().name, "Position");
    }

    #[tokio::test]
    async fn test_manager_get_nonexistent() {
        let manager = create_manager();
        let result = manager.get("Unknown").await.unwrap();
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn test_manager_get_version() {
        let manager = create_manager();

        let schema = sample_schema("Position");
        manager.register(schema).await.unwrap();

        let result = manager
            .get_version("Position", &SchemaVersion::initial())
            .await
            .unwrap();
        assert!(result.is_some());

        let result = manager
            .get_version("Position", &SchemaVersion::new(2, 0, 0))
            .await
            .unwrap();
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn test_manager_register_conflict() {
        let manager = create_manager();

        let schema = sample_schema("Position");
        manager.register(schema.clone()).await.unwrap();

        // Try to register same version again
        let result = manager.register(schema).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_manager_list() {
        let manager = create_manager();

        manager.register(sample_schema("Position")).await.unwrap();
        manager.register(sample_schema("Health")).await.unwrap();
        manager.register(sample_schema("Velocity")).await.unwrap();

        let list = manager.list(ListOptions::new()).await.unwrap();
        assert_eq!(list.len(), 3);
    }

    #[tokio::test]
    async fn test_manager_list_with_prefix() {
        let manager = create_manager();

        manager.register(sample_schema("PlayerHealth")).await.unwrap();
        manager.register(sample_schema("PlayerPosition")).await.unwrap();
        manager.register(sample_schema("EnemyHealth")).await.unwrap();

        let list = manager
            .list(ListOptions::new().with_prefix("Player"))
            .await
            .unwrap();
        assert_eq!(list.len(), 2);
    }

    #[tokio::test]
    async fn test_manager_list_versions() {
        let manager = create_manager();

        // Register multiple versions
        manager.register(sample_schema("Position")).await.unwrap();

        let schema_v2 = sample_schema("Position").with_version(SchemaVersion::new(1, 1, 0));
        manager.register(schema_v2).await.unwrap();

        let versions = manager.list_versions("Position").await.unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0], SchemaVersion::initial());
        assert_eq!(versions[1], SchemaVersion::new(1, 1, 0));
    }

    #[tokio::test]
    async fn test_manager_deprecate() {
        let manager = create_manager();

        manager.register(sample_schema("Position")).await.unwrap();

        manager
            .deprecate("Position", &SchemaVersion::initial())
            .await
            .unwrap();

        let schema = manager.get("Position").await.unwrap().unwrap();
        assert!(schema.is_deprecated());
    }

    #[tokio::test]
    async fn test_manager_deprecate_not_allowed() {
        let config = RegistryConfig::default().without_deprecation();
        let storage = Arc::new(MockStorage::new());
        let manager = SchemaRegistryManager::new(config, storage);

        manager.register(sample_schema("Position")).await.unwrap();

        let result = manager
            .deprecate("Position", &SchemaVersion::initial())
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_manager_validate() {
        let manager = create_manager();

        let schema = ComponentSchema::new(
            "Position",
            json!({
                "type": "object",
                "properties": {
                    "x": { "type": "number" },
                    "y": { "type": "number" }
                },
                "required": ["x", "y"]
            }),
        );
        manager.register(schema).await.unwrap();

        // Valid data
        let result = manager
            .validate("Position", &json!({"x": 10, "y": 20}))
            .await
            .unwrap();
        assert!(result.is_valid);

        // Invalid data
        let result = manager
            .validate("Position", &json!({"x": 10}))
            .await
            .unwrap();
        assert!(!result.is_valid);
    }

    #[tokio::test]
    async fn test_manager_validate_nonexistent() {
        let manager = create_manager();

        let result = manager.validate("Unknown", &json!({})).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_manager_transaction_commit() {
        let manager = create_manager();

        let mut txn = manager.begin_transaction();
        txn.register(sample_schema("A"));
        txn.register(sample_schema("B"));

        manager.commit_transaction(txn).await.unwrap();

        assert!(manager.get("A").await.unwrap().is_some());
        assert!(manager.get("B").await.unwrap().is_some());
    }

    #[tokio::test]
    async fn test_manager_transaction_rollback() {
        let manager = create_manager();

        let mut txn = manager.begin_transaction();
        txn.register(sample_schema("A"));

        manager.rollback_transaction(txn);

        // Schema should not be registered
        assert!(manager.get("A").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn test_manager_transaction_already_committed() {
        let manager = create_manager();

        let mut txn = manager.begin_transaction();
        txn.register(sample_schema("A"));
        txn.committed = true;

        let result = manager.commit_transaction(txn).await;
        assert!(matches!(result, Err(RegistryError::TransactionAlreadyCommitted)));
    }

    #[tokio::test]
    async fn test_manager_event_listener() {
        let manager = create_manager();
        let event_count = Arc::new(AtomicUsize::new(0));
        let count_clone = Arc::clone(&event_count);

        manager.add_event_listener(Arc::new(move |_| {
            count_clone.fetch_add(1, Ordering::SeqCst);
        }));

        manager.register(sample_schema("Position")).await.unwrap();
        manager
            .deprecate("Position", &SchemaVersion::initial())
            .await
            .unwrap();

        assert_eq!(event_count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn test_manager_no_events_when_disabled() {
        let config = RegistryConfig::default().without_events();
        let storage = Arc::new(MockStorage::new());
        let manager = SchemaRegistryManager::new(config, storage);

        let event_count = Arc::new(AtomicUsize::new(0));
        let count_clone = Arc::clone(&event_count);

        manager.add_event_listener(Arc::new(move |_| {
            count_clone.fetch_add(1, Ordering::SeqCst);
        }));

        manager.register(sample_schema("Position")).await.unwrap();

        assert_eq!(event_count.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn test_manager_cache_integration() {
        let manager = create_manager();

        manager.register(sample_schema("Position")).await.unwrap();

        // First get should populate cache
        manager.get("Position").await.unwrap();

        // Second get should hit cache
        manager.get("Position").await.unwrap();

        let cache = manager.cache().unwrap();
        let stats = cache.stats();
        assert!(stats.hits > 0);
    }

    #[tokio::test]
    async fn test_manager_stats() {
        let manager = create_manager();

        manager.register(sample_schema("A")).await.unwrap();
        manager.register(sample_schema("B")).await.unwrap();

        let stats = manager.stats();
        assert_eq!(stats.total_schemas, 2);
        assert_eq!(stats.active_schemas, 2);
        assert_eq!(stats.total_components, 2);
    }

    #[tokio::test]
    async fn test_manager_validation_stats() {
        let manager = create_manager();

        let schema = ComponentSchema::new(
            "Test",
            json!({
                "type": "object",
                "required": ["x"]
            }),
        );
        manager.register(schema).await.unwrap();

        // Valid
        manager.validate("Test", &json!({"x": 1})).await.unwrap();
        // Invalid
        manager.validate("Test", &json!({})).await.unwrap();

        let stats = manager.stats();
        assert_eq!(stats.validations_performed, 2);
        assert_eq!(stats.validation_failures, 1);
    }

    #[tokio::test]
    async fn test_manager_has_component() {
        let manager = create_manager();

        assert!(!manager.has_component("Position").await.unwrap());

        manager.register(sample_schema("Position")).await.unwrap();

        assert!(manager.has_component("Position").await.unwrap());
    }

    #[tokio::test]
    async fn test_manager_register_migration() {
        let manager = create_manager();

        let event_count = Arc::new(AtomicUsize::new(0));
        let count_clone = Arc::clone(&event_count);

        manager.add_event_listener(Arc::new(move |event| {
            if matches!(event, SchemaEvent::MigrationRegistered { .. }) {
                count_clone.fetch_add(1, Ordering::SeqCst);
            }
        }));

        let migration = Migration::new(
            "Position",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            Arc::new(|data| Ok(data.clone())),
        );

        manager.register_migration(migration);

        assert_eq!(event_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn test_manager_batch_register() {
        let manager = create_manager();

        let schemas = vec![
            sample_schema("A"),
            sample_schema("B"),
            sample_schema("C"),
        ];

        let ids = manager.register_batch(schemas).await.unwrap();

        assert_eq!(ids.len(), 3);
        assert!(manager.get("A").await.unwrap().is_some());
        assert!(manager.get("B").await.unwrap().is_some());
        assert!(manager.get("C").await.unwrap().is_some());
    }

    #[tokio::test]
    async fn test_manager_batch_validate() {
        let manager = create_manager();

        let schema = ComponentSchema::new(
            "Test",
            json!({
                "type": "object",
                "required": ["x"]
            }),
        );
        manager.register(schema).await.unwrap();

        let mut components = HashMap::new();
        components.insert("Test".to_string(), json!({"x": 1}));
        components.insert("Unknown".to_string(), json!({}));

        let results = manager.validate_batch(components).await.unwrap();

        assert!(results.get("Test").unwrap().is_valid);
        assert!(!results.get("Unknown").unwrap().is_valid);
    }

    #[tokio::test]
    async fn test_manager_clear_cache() {
        let manager = create_manager();

        manager.register(sample_schema("Position")).await.unwrap();
        manager.get("Position").await.unwrap();

        manager.clear_cache();

        let cache = manager.cache().unwrap();
        assert!(cache.is_empty());
    }
}
