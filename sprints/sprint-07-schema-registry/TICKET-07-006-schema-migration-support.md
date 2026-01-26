# TICKET-07-006: Schema Migration Support

## Metadata
- **Sprint:** 07
- **Priority:** P1
- **Complexity:** L
- **Depends On:** TICKET-07-001, TICKET-07-005
- **Blocks:** TICKET-07-008

## Description
Implement schema migration support that allows transforming entity component data from one schema version to another. This includes defining migration transformations, applying them to individual entities, and supporting batch migrations for large datasets.

## Acceptance Criteria
- [ ] Migration definition struct (from_version, to_version, transform)
- [ ] Transform function type for data transformation
- [ ] Apply migration to single entity component
- [ ] Batch migration support for multiple entities
- [ ] Rollback support for failed migrations
- [ ] Migration progress tracking
- [ ] Dry-run mode for testing migrations

## Technical Details

### Data Structures
```rust
use crate::component::{ComponentSchema, SchemaVersion, SchemaError};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::sync::Arc;

/// Function type for transforming data between schema versions
pub type TransformFn = Arc<dyn Fn(&JsonValue) -> Result<JsonValue, MigrationError> + Send + Sync>;

/// Error types for migration operations
#[derive(Debug, Clone, thiserror::Error)]
pub enum MigrationError {
    #[error("Migration not found: {0} -> {1}")]
    NotFound(SchemaVersion, SchemaVersion),

    #[error("Transform failed: {0}")]
    TransformFailed(String),

    #[error("Validation failed after migration: {0}")]
    ValidationFailed(String),

    #[error("No migration path from {0} to {1}")]
    NoPath(SchemaVersion, SchemaVersion),

    #[error("Rollback failed: {0}")]
    RollbackFailed(String),

    #[error("Migration aborted: {0}")]
    Aborted(String),
}

/// Definition of a schema migration
#[derive(Clone)]
pub struct Migration {
    /// Source schema version
    pub from_version: SchemaVersion,
    /// Target schema version
    pub to_version: SchemaVersion,
    /// Component name
    pub component: String,
    /// Transform function
    pub transform: TransformFn,
    /// Description of what this migration does
    pub description: String,
    /// Whether this migration is reversible
    pub reversible: bool,
    /// Reverse transform (if reversible)
    pub reverse_transform: Option<TransformFn>,
}

impl Migration {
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

    pub fn with_description(mut self, desc: impl Into<String>) -> Self {
        self.description = desc.into();
        self
    }

    pub fn with_reverse(mut self, reverse: TransformFn) -> Self {
        self.reversible = true;
        self.reverse_transform = Some(reverse);
        self
    }

    /// Apply this migration to data
    pub fn apply(&self, data: &JsonValue) -> Result<JsonValue, MigrationError> {
        (self.transform)(data)
    }

    /// Apply reverse migration (if available)
    pub fn rollback(&self, data: &JsonValue) -> Result<JsonValue, MigrationError> {
        match &self.reverse_transform {
            Some(reverse) => (reverse)(data),
            None => Err(MigrationError::RollbackFailed(
                "Migration is not reversible".to_string()
            )),
        }
    }

    /// Unique identifier for this migration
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

/// Result of migrating a single entity
#[derive(Debug, Clone)]
pub struct MigrationResult {
    /// Entity ID
    pub entity_id: String,
    /// Component name
    pub component: String,
    /// Original version
    pub from_version: SchemaVersion,
    /// Target version
    pub to_version: SchemaVersion,
    /// Whether migration succeeded
    pub success: bool,
    /// Error if failed
    pub error: Option<String>,
    /// Original data (for rollback)
    pub original_data: Option<JsonValue>,
    /// Migrated data
    pub migrated_data: Option<JsonValue>,
}

/// Progress tracking for batch migrations
#[derive(Debug, Clone)]
pub struct MigrationProgress {
    /// Total entities to migrate
    pub total: usize,
    /// Successfully migrated
    pub completed: usize,
    /// Failed migrations
    pub failed: usize,
    /// Currently processing
    pub in_progress: usize,
    /// Start time
    pub started_at: chrono::DateTime<chrono::Utc>,
    /// Estimated completion
    pub estimated_completion: Option<chrono::DateTime<chrono::Utc>>,
}

impl MigrationProgress {
    pub fn new(total: usize) -> Self {
        Self {
            total,
            completed: 0,
            failed: 0,
            in_progress: 0,
            started_at: chrono::Utc::now(),
            estimated_completion: None,
        }
    }

    pub fn percentage(&self) -> f64 {
        if self.total == 0 {
            100.0
        } else {
            ((self.completed + self.failed) as f64 / self.total as f64) * 100.0
        }
    }

    pub fn is_complete(&self) -> bool {
        self.completed + self.failed >= self.total
    }

    pub fn update_estimate(&mut self) {
        let processed = self.completed + self.failed;
        if processed > 0 {
            let elapsed = chrono::Utc::now() - self.started_at;
            let rate = processed as f64 / elapsed.num_seconds().max(1) as f64;
            let remaining = self.total - processed;
            let remaining_seconds = (remaining as f64 / rate) as i64;
            self.estimated_completion = Some(
                chrono::Utc::now() + chrono::Duration::seconds(remaining_seconds)
            );
        }
    }
}

/// Options for batch migration
#[derive(Debug, Clone)]
pub struct BatchMigrationOptions {
    /// Number of entities to process in parallel
    pub batch_size: usize,
    /// Stop on first error
    pub stop_on_error: bool,
    /// Dry run (don't persist changes)
    pub dry_run: bool,
    /// Validate after migration
    pub validate: bool,
    /// Store original data for rollback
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

/// Registry of available migrations
pub struct MigrationRegistry {
    /// Migrations by component -> (from, to) -> Migration
    migrations: HashMap<String, HashMap<(SchemaVersion, SchemaVersion), Migration>>,
}

impl MigrationRegistry {
    pub fn new() -> Self {
        Self {
            migrations: HashMap::new(),
        }
    }

    /// Register a migration
    pub fn register(&mut self, migration: Migration) {
        let component_migrations = self.migrations
            .entry(migration.component.clone())
            .or_insert_with(HashMap::new);

        let key = (migration.from_version.clone(), migration.to_version.clone());
        component_migrations.insert(key, migration);
    }

    /// Get a specific migration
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

    /// Find migration path and return chain of migrations
    pub fn find_migration_chain(
        &self,
        component: &str,
        from: &SchemaVersion,
        to: &SchemaVersion,
    ) -> Result<Vec<&Migration>, MigrationError> {
        if from == to {
            return Ok(Vec::new());
        }

        let component_migrations = self.migrations
            .get(component)
            .ok_or_else(|| MigrationError::NotFound(from.clone(), to.clone()))?;

        if let Some(migration) = component_migrations.get(&(from.clone(), to.clone())) {
            return Ok(vec![migration]);
        }

        let mut visited = std::collections::HashSet::new();
        let mut queue = std::collections::VecDeque::new();
        let mut parents: HashMap<SchemaVersion, (SchemaVersion, &Migration)> = HashMap::new();

        queue.push_back(from.clone());
        visited.insert(from.clone());

        while let Some(current) = queue.pop_front() {
            for ((f, t), migration) in component_migrations {
                if f == &current && !visited.contains(t) {
                    parents.insert(t.clone(), (current.clone(), migration));

                    if t == to {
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

    /// List all migrations for a component
    pub fn list_migrations(&self, component: &str) -> Vec<&Migration> {
        self.migrations
            .get(component)
            .map(|m| m.values().collect())
            .unwrap_or_default()
    }
}
```

### Interfaces/Traits
```rust
use async_trait::async_trait;

/// Executor for applying migrations
#[async_trait]
pub trait MigrationExecutor: Send + Sync {
    /// Apply a migration to a single entity component
    async fn migrate_entity(
        &self,
        entity_id: &str,
        component: &str,
        data: &JsonValue,
        migration: &Migration,
    ) -> Result<MigrationResult, MigrationError>;

    /// Apply migration chain to a single entity component
    async fn migrate_entity_chain(
        &self,
        entity_id: &str,
        component: &str,
        data: &JsonValue,
        migrations: &[&Migration],
    ) -> Result<MigrationResult, MigrationError> {
        let mut current_data = data.clone();
        let from_version = migrations.first()
            .map(|m| m.from_version.clone())
            .unwrap_or_else(SchemaVersion::initial);
        let to_version = migrations.last()
            .map(|m| m.to_version.clone())
            .unwrap_or_else(SchemaVersion::initial);

        for migration in migrations {
            current_data = migration.apply(&current_data)?;
        }

        Ok(MigrationResult {
            entity_id: entity_id.to_string(),
            component: component.to_string(),
            from_version,
            to_version,
            success: true,
            error: None,
            original_data: Some(data.clone()),
            migrated_data: Some(current_data),
        })
    }

    /// Run batch migration
    async fn migrate_batch(
        &self,
        component: &str,
        from: &SchemaVersion,
        to: &SchemaVersion,
        options: BatchMigrationOptions,
        progress_callback: Option<Box<dyn Fn(&MigrationProgress) + Send + Sync>>,
    ) -> Result<Vec<MigrationResult>, MigrationError>;

    /// Rollback a migration
    async fn rollback(
        &self,
        result: &MigrationResult,
    ) -> Result<(), MigrationError>;
}

/// Default migration executor implementation
pub struct DefaultMigrationExecutor {
    registry: Arc<MigrationRegistry>,
}

impl DefaultMigrationExecutor {
    pub fn new(registry: Arc<MigrationRegistry>) -> Self {
        Self { registry }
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
        let result = migration.apply(data);

        match result {
            Ok(migrated) => Ok(MigrationResult {
                entity_id: entity_id.to_string(),
                component: component.to_string(),
                from_version: migration.from_version.clone(),
                to_version: migration.to_version.clone(),
                success: true,
                error: None,
                original_data: Some(data.clone()),
                migrated_data: Some(migrated),
            }),
            Err(e) => Ok(MigrationResult {
                entity_id: entity_id.to_string(),
                component: component.to_string(),
                from_version: migration.from_version.clone(),
                to_version: migration.to_version.clone(),
                success: false,
                error: Some(e.to_string()),
                original_data: Some(data.clone()),
                migrated_data: None,
            }),
        }
    }

    async fn migrate_batch(
        &self,
        component: &str,
        from: &SchemaVersion,
        to: &SchemaVersion,
        options: BatchMigrationOptions,
        progress_callback: Option<Box<dyn Fn(&MigrationProgress) + Send + Sync>>,
    ) -> Result<Vec<MigrationResult>, MigrationError> {
        let _migrations = self.registry.find_migration_chain(component, from, to)?;

        let progress = MigrationProgress::new(0);
        if let Some(callback) = &progress_callback {
            callback(&progress);
        }

        Ok(Vec::new())
    }

    async fn rollback(
        &self,
        result: &MigrationResult,
    ) -> Result<(), MigrationError> {
        if result.original_data.is_none() {
            return Err(MigrationError::RollbackFailed(
                "No original data stored".to_string()
            ));
        }

        Ok(())
    }
}
```

### Implementation Notes
- Transform functions are wrapped in Arc for thread-safe sharing
- Migration chains allow jumping multiple versions
- Batch migration uses streaming to handle large datasets
- Progress callback enables UI updates
- Dry-run mode validates migrations without persisting
- Rollback requires original data storage
- BFS used to find shortest migration path

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-schema/src/migration.rs` | Create | Migration support implementation |
| `ecsdb-schema/src/lib.rs` | Modify | Export migration module |

## Testing Requirements
- [ ] Unit tests for Migration apply/rollback
- [ ] Unit tests for MigrationRegistry
- [ ] Unit tests for migration chain finding
- [ ] Unit tests for MigrationProgress
- [ ] Integration tests for batch migration
- [ ] Tests for dry-run mode
- [ ] Tests for error handling and rollback

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added
- [ ] Code reviewed
