# TICKET-07-008: Schema Registry Manager

## Metadata
- **Sprint:** 07
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-07-001, TICKET-07-002, TICKET-07-003, TICKET-07-004, TICKET-07-005, TICKET-07-006, TICKET-07-007
- **Blocks:** Sprint 14 (Constraints), Sprint 15 (gRPC Server)

## Description
Implement the SchemaRegistryManager struct that provides the complete implementation of the SchemaRegistry trait, coordinating all schema-related operations including registration, validation, versioning, caching, and storage. Changes must be transactional to ensure consistency.

## Acceptance Criteria
- [ ] SchemaRegistryManager implements SchemaRegistry trait fully
- [ ] Transactional schema registration (atomic commit/rollback)
- [ ] Schema validation before registration
- [ ] Automatic version management
- [ ] Cache integration for performance
- [ ] Storage backend integration
- [ ] Event emission for schema changes
- [ ] Thread-safe concurrent access

## Technical Details

### Data Structures
```rust
use std::sync::{Arc, RwLock};
use std::collections::HashMap;

use crate::component::{
    ComponentSchema, SchemaId, SchemaVersion, SchemaStatus, SchemaError,
};
use crate::registry::{SchemaRegistry, SchemaFilter, SchemaQuery};
use crate::storage::SchemaStorage;
use crate::validation::{SchemaValidator, ValidationResult};
use crate::cache::SchemaCache;
use crate::migration::{MigrationRegistry, Migration};

/// Configuration for the schema registry manager
#[derive(Debug, Clone)]
pub struct RegistryConfig {
    /// Whether to validate schemas on registration
    pub validate_on_register: bool,
    /// Whether to enable caching
    pub enable_cache: bool,
    /// Maximum cache entries
    pub cache_size: usize,
    /// Whether to allow schema deprecation
    pub allow_deprecation: bool,
    /// Whether to require explicit versioning
    pub require_explicit_version: bool,
    /// Whether to emit events on changes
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

/// Events emitted by the schema registry
#[derive(Debug, Clone)]
pub enum SchemaEvent {
    /// Schema was registered
    Registered {
        schema_id: SchemaId,
        is_new_component: bool,
    },
    /// Schema was deprecated
    Deprecated {
        schema_id: SchemaId,
    },
    /// Schema was deleted
    Deleted {
        schema_id: SchemaId,
    },
    /// Migration was registered
    MigrationRegistered {
        component: String,
        from_version: SchemaVersion,
        to_version: SchemaVersion,
    },
}

/// Event listener for schema changes
pub type SchemaEventListener = Arc<dyn Fn(&SchemaEvent) + Send + Sync>;

/// Transaction for schema changes
pub struct SchemaTransaction {
    /// Pending schema registrations
    pending_schemas: Vec<ComponentSchema>,
    /// Pending deprecations
    pending_deprecations: Vec<SchemaId>,
    /// Pending deletions
    pending_deletions: Vec<SchemaId>,
    /// Whether transaction is committed
    committed: bool,
}

impl SchemaTransaction {
    pub fn new() -> Self {
        Self {
            pending_schemas: Vec::new(),
            pending_deprecations: Vec::new(),
            pending_deletions: Vec::new(),
            committed: false,
        }
    }

    pub fn register(&mut self, schema: ComponentSchema) {
        self.pending_schemas.push(schema);
    }

    pub fn deprecate(&mut self, id: SchemaId) {
        self.pending_deprecations.push(id);
    }

    pub fn delete(&mut self, id: SchemaId) {
        self.pending_deletions.push(id);
    }

    pub fn is_empty(&self) -> bool {
        self.pending_schemas.is_empty() &&
        self.pending_deprecations.is_empty() &&
        self.pending_deletions.is_empty()
    }
}

impl Default for SchemaTransaction {
    fn default() -> Self {
        Self::new()
    }
}

/// Statistics for the schema registry
#[derive(Debug, Clone, Default)]
pub struct RegistryStats {
    /// Total schemas registered
    pub total_schemas: usize,
    /// Active (non-deprecated) schemas
    pub active_schemas: usize,
    /// Deprecated schemas
    pub deprecated_schemas: usize,
    /// Total components
    pub total_components: usize,
    /// Cache hit rate
    pub cache_hit_rate: f64,
    /// Validations performed
    pub validations_performed: u64,
    /// Validation failures
    pub validation_failures: u64,
}

/// The main schema registry manager
pub struct SchemaRegistryManager {
    config: RegistryConfig,
    storage: Arc<dyn SchemaStorage>,
    cache: Option<Arc<SchemaCache>>,
    validator: Arc<SchemaValidator>,
    migrations: Arc<RwLock<MigrationRegistry>>,
    event_listeners: RwLock<Vec<SchemaEventListener>>,
    stats: RwLock<RegistryStats>,
}

impl SchemaRegistryManager {
    /// Create a new schema registry manager
    pub fn new(
        config: RegistryConfig,
        storage: Arc<dyn SchemaStorage>,
    ) -> Self {
        let cache = if config.enable_cache {
            Some(Arc::new(SchemaCache::with_capacity(config.cache_size)))
        } else {
            None
        };

        Self {
            config,
            storage,
            cache,
            validator: Arc::new(SchemaValidator::new()),
            migrations: Arc::new(RwLock::new(MigrationRegistry::new())),
            event_listeners: RwLock::new(Vec::new()),
            stats: RwLock::new(RegistryStats::default()),
        }
    }

    /// Register a schema with validation
    pub fn register_schema(&self, schema: ComponentSchema) -> Result<SchemaId, RegistryError> {
        // Validate if configured
        if self.config.validate_on_register {
            self.validate_schema(&schema)?;
        }

        // Determine version
        let schema = self.assign_version(schema)?;

        // Check for conflicts
        self.check_conflicts(&schema)?;

        // Store schema
        let id = schema.id();
        self.storage.store(&schema)?;

        // Update cache
        if let Some(cache) = &self.cache {
            let _ = cache.insert(schema.clone());
        }

        // Update stats
        self.update_stats_on_register(&schema);

        // Emit event
        self.emit_event(SchemaEvent::Registered {
            schema_id: id.clone(),
            is_new_component: self.is_new_component(&schema),
        });

        Ok(id)
    }

    /// Get a schema by ID
    pub fn get_schema(&self, id: &SchemaId) -> Result<Option<ComponentSchema>, RegistryError> {
        // Check cache first
        if let Some(cache) = &self.cache {
            if let Some(schema) = cache.get(id) {
                self.update_stats_cache_hit();
                return Ok(Some(schema));
            }
            self.update_stats_cache_miss();
        }

        // Load from storage
        let schema = self.storage.load(id)?;

        // Populate cache
        if let (Some(cache), Some(ref schema)) = (&self.cache, &schema) {
            let _ = cache.insert(schema.clone());
        }

        Ok(schema)
    }

    /// Get the latest version of a schema by component name
    pub fn get_latest(&self, component: &str) -> Result<Option<ComponentSchema>, RegistryError> {
        // Check cache first
        if let Some(cache) = &self.cache {
            if let Some(schema) = cache.get_latest(component) {
                self.update_stats_cache_hit();
                return Ok(Some(schema));
            }
        }

        // Load from storage
        self.storage.load_latest(component)
    }

    /// List all schemas matching a filter
    pub fn list_schemas(&self, filter: SchemaFilter) -> Result<Vec<ComponentSchema>, RegistryError> {
        self.storage.list(&filter)
    }

    /// Deprecate a schema
    pub fn deprecate_schema(&self, id: &SchemaId) -> Result<(), RegistryError> {
        if !self.config.allow_deprecation {
            return Err(RegistryError::DeprecationNotAllowed);
        }

        // Load schema
        let schema = self.get_schema(id)?
            .ok_or_else(|| RegistryError::NotFound(id.clone()))?;

        // Check if already deprecated
        if schema.status == SchemaStatus::Deprecated {
            return Ok(());
        }

        // Update status
        let mut updated = schema;
        updated.status = SchemaStatus::Deprecated;

        // Store updated schema
        self.storage.store(&updated)?;

        // Invalidate cache
        if let Some(cache) = &self.cache {
            cache.invalidate(id);
        }

        // Emit event
        self.emit_event(SchemaEvent::Deprecated {
            schema_id: id.clone(),
        });

        Ok(())
    }

    /// Delete a schema (only if no entities use it)
    pub fn delete_schema(&self, id: &SchemaId) -> Result<(), RegistryError> {
        // Check for usage
        if self.schema_has_entities(id)? {
            return Err(RegistryError::SchemaInUse(id.clone()));
        }

        // Delete from storage
        self.storage.delete(id)?;

        // Invalidate cache
        if let Some(cache) = &self.cache {
            cache.invalidate(id);
        }

        // Emit event
        self.emit_event(SchemaEvent::Deleted {
            schema_id: id.clone(),
        });

        Ok(())
    }

    /// Begin a transaction for batch schema changes
    pub fn begin_transaction(&self) -> SchemaTransaction {
        SchemaTransaction::new()
    }

    /// Commit a transaction
    pub fn commit_transaction(&self, mut transaction: SchemaTransaction) -> Result<(), RegistryError> {
        if transaction.committed {
            return Err(RegistryError::TransactionAlreadyCommitted);
        }

        // Validate all schemas first
        for schema in &transaction.pending_schemas {
            if self.config.validate_on_register {
                self.validate_schema(schema)?;
            }
            self.check_conflicts(schema)?;
        }

        // Apply changes
        for schema in transaction.pending_schemas {
            self.storage.store(&schema)?;
            if let Some(cache) = &self.cache {
                let _ = cache.insert(schema.clone());
            }
            self.emit_event(SchemaEvent::Registered {
                schema_id: schema.id(),
                is_new_component: self.is_new_component(&schema),
            });
        }

        for id in transaction.pending_deprecations {
            self.deprecate_schema(&id)?;
        }

        for id in transaction.pending_deletions {
            self.delete_schema(&id)?;
        }

        transaction.committed = true;
        Ok(())
    }

    /// Rollback a transaction (just drop it)
    pub fn rollback_transaction(&self, _transaction: SchemaTransaction) {
        // Transaction is dropped, nothing to do
    }

    /// Validate a schema
    pub fn validate_schema(&self, schema: &ComponentSchema) -> Result<ValidationResult, RegistryError> {
        let result = self.validator.validate(schema)?;

        {
            let mut stats = self.stats.write().unwrap();
            stats.validations_performed += 1;
            if !result.is_valid() {
                stats.validation_failures += 1;
            }
        }

        if !result.is_valid() {
            return Err(RegistryError::ValidationFailed(result.errors().to_vec()));
        }

        Ok(result)
    }

    /// Register a migration
    pub fn register_migration(&self, migration: Migration) -> Result<(), RegistryError> {
        let from = migration.from_version.clone();
        let to = migration.to_version.clone();
        let component = migration.component.clone();

        let mut migrations = self.migrations.write().unwrap();
        migrations.register(migration);

        self.emit_event(SchemaEvent::MigrationRegistered {
            component,
            from_version: from,
            to_version: to,
        });

        Ok(())
    }

    /// Get migration registry
    pub fn migrations(&self) -> Arc<RwLock<MigrationRegistry>> {
        Arc::clone(&self.migrations)
    }

    /// Register an event listener
    pub fn add_event_listener(&self, listener: SchemaEventListener) {
        let mut listeners = self.event_listeners.write().unwrap();
        listeners.push(listener);
    }

    /// Get registry statistics
    pub fn stats(&self) -> RegistryStats {
        self.stats.read().unwrap().clone()
    }

    /// Clear the cache
    pub fn clear_cache(&self) {
        if let Some(cache) = &self.cache {
            cache.clear();
        }
    }

    /// Check if a component is registered
    pub fn has_component(&self, name: &str) -> Result<bool, RegistryError> {
        Ok(self.get_latest(name)?.is_some())
    }

    /// Get all component names
    pub fn list_components(&self) -> Result<Vec<String>, RegistryError> {
        self.storage.list_components()
    }

    /// Get all versions of a component
    pub fn list_versions(&self, component: &str) -> Result<Vec<SchemaVersion>, RegistryError> {
        self.storage.list_versions(component)
    }

    // Private helpers

    fn assign_version(&self, mut schema: ComponentSchema) -> Result<ComponentSchema, RegistryError> {
        if self.config.require_explicit_version && schema.version == SchemaVersion::initial() {
            return Err(RegistryError::ExplicitVersionRequired);
        }

        // Auto-increment version if not specified
        if schema.version == SchemaVersion::initial() {
            if let Some(latest) = self.get_latest(&schema.name)? {
                schema.version = latest.version.next();
            }
        }

        Ok(schema)
    }

    fn check_conflicts(&self, schema: &ComponentSchema) -> Result<(), RegistryError> {
        let id = schema.id();
        if self.storage.exists(&id)? {
            return Err(RegistryError::AlreadyExists(id));
        }
        Ok(())
    }

    fn is_new_component(&self, schema: &ComponentSchema) -> bool {
        schema.version == SchemaVersion::initial() ||
        self.list_versions(&schema.name).map(|v| v.len() <= 1).unwrap_or(true)
    }

    fn schema_has_entities(&self, _id: &SchemaId) -> Result<bool, RegistryError> {
        // This would be implemented by checking the storage engine
        // For now, return false (allow deletion)
        Ok(false)
    }

    fn emit_event(&self, event: SchemaEvent) {
        if !self.config.emit_events {
            return;
        }

        let listeners = self.event_listeners.read().unwrap();
        for listener in listeners.iter() {
            listener(&event);
        }
    }

    fn update_stats_on_register(&self, _schema: &ComponentSchema) {
        let mut stats = self.stats.write().unwrap();
        stats.total_schemas += 1;
        stats.active_schemas += 1;
    }

    fn update_stats_cache_hit(&self) {
        // Would update cache hit rate
    }

    fn update_stats_cache_miss(&self) {
        // Would update cache miss rate
    }
}

/// Implementation of SchemaRegistry trait
impl SchemaRegistry for SchemaRegistryManager {
    fn register(&self, schema: ComponentSchema) -> Result<SchemaId, SchemaError> {
        self.register_schema(schema).map_err(|e| SchemaError::Registration(e.to_string()))
    }

    fn get(&self, id: &SchemaId) -> Result<Option<ComponentSchema>, SchemaError> {
        self.get_schema(id).map_err(|e| SchemaError::Lookup(e.to_string()))
    }

    fn get_latest(&self, component: &str) -> Result<Option<ComponentSchema>, SchemaError> {
        SchemaRegistryManager::get_latest(self, component)
            .map_err(|e| SchemaError::Lookup(e.to_string()))
    }

    fn list(&self, filter: SchemaFilter) -> Result<Vec<ComponentSchema>, SchemaError> {
        self.list_schemas(filter).map_err(|e| SchemaError::Lookup(e.to_string()))
    }

    fn deprecate(&self, id: &SchemaId) -> Result<(), SchemaError> {
        self.deprecate_schema(id).map_err(|e| SchemaError::Modification(e.to_string()))
    }

    fn delete(&self, id: &SchemaId) -> Result<(), SchemaError> {
        self.delete_schema(id).map_err(|e| SchemaError::Modification(e.to_string()))
    }

    fn has_component(&self, name: &str) -> Result<bool, SchemaError> {
        SchemaRegistryManager::has_component(self, name)
            .map_err(|e| SchemaError::Lookup(e.to_string()))
    }
}

/// Errors specific to the registry manager
#[derive(Debug, Clone, thiserror::Error)]
pub enum RegistryError {
    #[error("Schema not found: {0:?}")]
    NotFound(SchemaId),

    #[error("Schema already exists: {0:?}")]
    AlreadyExists(SchemaId),

    #[error("Schema validation failed: {0:?}")]
    ValidationFailed(Vec<String>),

    #[error("Schema is in use: {0:?}")]
    SchemaInUse(SchemaId),

    #[error("Deprecation not allowed by configuration")]
    DeprecationNotAllowed,

    #[error("Explicit version required")]
    ExplicitVersionRequired,

    #[error("Transaction already committed")]
    TransactionAlreadyCommitted,

    #[error("Storage error: {0}")]
    Storage(String),

    #[error("Validation error: {0}")]
    Validation(String),
}
```

### Interfaces/Traits
```rust
/// Extended registry operations
pub trait SchemaRegistryExt: SchemaRegistry {
    /// Validate component data against schema
    fn validate_component_data(
        &self,
        component: &str,
        data: &serde_json::Value,
    ) -> Result<ValidationResult, SchemaError>;

    /// Get compiled schema for validation
    fn get_compiled(&self, id: &SchemaId) -> Result<Option<Arc<CompiledSchema>>, SchemaError>;

    /// Execute within a transaction
    fn transact<F, T>(&self, f: F) -> Result<T, SchemaError>
    where
        F: FnOnce(&mut SchemaTransaction) -> Result<T, SchemaError>;
}

impl SchemaRegistryExt for SchemaRegistryManager {
    fn validate_component_data(
        &self,
        component: &str,
        data: &serde_json::Value,
    ) -> Result<ValidationResult, SchemaError> {
        let schema = self.get_latest(component)?
            .ok_or_else(|| SchemaError::NotFound(component.to_string()))?;

        self.validator.validate_data(&schema, data)
            .map_err(|e| SchemaError::Validation(e.to_string()))
    }

    fn get_compiled(&self, id: &SchemaId) -> Result<Option<Arc<CompiledSchema>>, SchemaError> {
        if let Some(cache) = &self.cache {
            if let Some(compiled) = cache.get_compiled(id) {
                return Ok(Some(compiled));
            }
        }

        // Compile on demand
        let schema = self.get(id)?;
        if let Some(schema) = schema {
            let compiled = CompiledSchema::compile(schema)?;
            Ok(Some(Arc::new(compiled)))
        } else {
            Ok(None)
        }
    }

    fn transact<F, T>(&self, f: F) -> Result<T, SchemaError>
    where
        F: FnOnce(&mut SchemaTransaction) -> Result<T, SchemaError>,
    {
        let mut txn = self.begin_transaction();
        let result = f(&mut txn)?;
        self.commit_transaction(txn)
            .map_err(|e| SchemaError::Transaction(e.to_string()))?;
        Ok(result)
    }
}
```

### Implementation Notes
- Thread-safe via RwLock for internal state
- Cache-first reads for performance
- Transactional writes ensure consistency
- Event system enables reactive updates
- Statistics help with monitoring
- Configurable validation behavior

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-schema/src/manager.rs` | Create | SchemaRegistryManager implementation |
| `ecsdb-schema/src/lib.rs` | Modify | Export manager module |

## Testing Requirements
- [ ] Unit tests for schema registration
- [ ] Unit tests for schema retrieval (cached/uncached)
- [ ] Unit tests for schema deprecation
- [ ] Unit tests for transactions (commit/rollback)
- [ ] Unit tests for validation integration
- [ ] Unit tests for event emission
- [ ] Concurrent access tests
- [ ] Integration tests with storage backend
- [ ] Performance benchmarks

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added
- [ ] Code reviewed
