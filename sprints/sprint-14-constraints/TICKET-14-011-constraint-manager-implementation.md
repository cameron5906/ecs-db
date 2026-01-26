# TICKET-14-011: Constraint Manager Implementation

## Metadata
- **Sprint:** 14
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-14-002, TICKET-14-003, TICKET-14-005, TICKET-14-009, TICKET-14-010
- **Blocks:** TICKET-14-012

## Description
Implement the concrete `ConstraintManager` that ties together all constraint components: storage, indexing, validation, and transactional operations. This is the primary entry point for all constraint operations in the system. The implementation must handle concurrent access, maintain consistency between storage and indices, and provide comprehensive monitoring.

## Acceptance Criteria
- [ ] Full `ConstraintManager` trait implementation
- [ ] Integration of storage, index, and validation components
- [ ] Thread-safe concurrent operations
- [ ] Startup initialization and recovery
- [ ] Graceful shutdown with persistence
- [ ] Metrics and monitoring support
- [ ] Configuration options

## Technical Details

### Data Structures
```rust
use std::collections::HashMap;
use std::sync::Arc;
use parking_lot::RwLock;
use uuid::Uuid;

use crate::constraint::{
    ConstraintError, ConstraintId, ConstraintIndex, ConstraintIndexManager,
    ConstraintManager, ConstraintStore, ConstraintStorageConfig,
    CreateConstraintRequest, ConstraintFilter, ConstraintStats,
    ConstraintUpdates, UniqueConstraint, ValidationResult, ConstraintViolation,
    KeyExtractor, InsertConstraintChecker, UpdateConstraintChecker,
    ConstraintCreationValidator, ConstraintValidationOptions,
    TransactionalConstraintManager, TxnId,
};

/// Configuration for the constraint manager
#[derive(Debug, Clone)]
pub struct ConstraintManagerConfig {
    /// Storage configuration
    pub storage: ConstraintStorageConfig,
    /// Enable transactional support
    pub enable_transactions: bool,
    /// Maximum constraints per component
    pub max_constraints_per_component: usize,
    /// Enable metrics collection
    pub enable_metrics: bool,
    /// Background maintenance interval (seconds)
    pub maintenance_interval_secs: u64,
}

impl Default for ConstraintManagerConfig {
    fn default() -> Self {
        Self {
            storage: ConstraintStorageConfig::default(),
            enable_transactions: true,
            max_constraints_per_component: 10,
            enable_metrics: true,
            maintenance_interval_secs: 300,
        }
    }
}

/// Metrics for constraint operations
#[derive(Debug, Default)]
pub struct ConstraintMetrics {
    pub constraints_created: std::sync::atomic::AtomicU64,
    pub constraints_deleted: std::sync::atomic::AtomicU64,
    pub validations_performed: std::sync::atomic::AtomicU64,
    pub violations_detected: std::sync::atomic::AtomicU64,
    pub index_lookups: std::sync::atomic::AtomicU64,
    pub index_updates: std::sync::atomic::AtomicU64,
}

impl ConstraintMetrics {
    pub fn record_created(&self) {
        self.constraints_created.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn record_deleted(&self) {
        self.constraints_deleted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn record_validation(&self) {
        self.validations_performed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn record_violation(&self) {
        self.violations_detected.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The main constraint manager implementation
pub struct DefaultConstraintManager {
    /// Configuration
    config: ConstraintManagerConfig,
    /// Persistent storage
    store: ConstraintStore,
    /// Index manager
    index_manager: Arc<ConstraintIndexManager>,
    /// Transactional manager (if enabled)
    txn_manager: Option<Arc<TransactionalConstraintManager>>,
    /// Cached constraints by component
    constraints_by_component: RwLock<HashMap<String, Vec<UniqueConstraint>>>,
    /// Metrics
    metrics: Arc<ConstraintMetrics>,
    /// Initialized flag
    initialized: std::sync::atomic::AtomicBool,
}

impl DefaultConstraintManager {
    /// Create a new constraint manager
    pub fn new(config: ConstraintManagerConfig) -> Result<Self, ConstraintError> {
        let store = ConstraintStore::new(config.storage.clone())?;
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let manager = Self {
            config,
            store,
            index_manager,
            txn_manager: None,
            constraints_by_component: RwLock::new(HashMap::new()),
            metrics: Arc::new(ConstraintMetrics::default()),
            initialized: std::sync::atomic::AtomicBool::new(false),
        };

        Ok(manager)
    }

    /// Initialize the manager (load constraints, rebuild indices)
    pub fn initialize(&self) -> Result<(), ConstraintError> {
        if self.initialized.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }

        let constraints = self.store.all();

        let mut by_component: HashMap<String, Vec<UniqueConstraint>> = HashMap::new();

        for constraint in constraints {
            self.index_manager.create_index(&constraint);

            by_component
                .entry(constraint.component.clone())
                .or_insert_with(Vec::new)
                .push(constraint);
        }

        *self.constraints_by_component.write() = by_component;

        if self.config.enable_transactions {
        }

        self.initialized.store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    /// Shutdown the manager (persist state)
    pub fn shutdown(&self) -> Result<(), ConstraintError> {
        Ok(())
    }

    /// Get metrics
    pub fn metrics(&self) -> &ConstraintMetrics {
        &self.metrics
    }

    /// Get index manager
    pub fn index_manager(&self) -> Arc<ConstraintIndexManager> {
        Arc::clone(&self.index_manager)
    }

    /// Rebuild index for a constraint from data
    pub fn rebuild_index<F>(&self, constraint_id: ConstraintId, scanner: F) -> Result<usize, ConstraintError>
    where
        F: Fn() -> Box<dyn Iterator<Item = (Uuid, serde_json::Value)>>,
    {
        let constraint = self.store.get(constraint_id)
            .ok_or(ConstraintError::NotFound(constraint_id))?;

        let index = self.index_manager.get_index(constraint_id)
            .ok_or(ConstraintError::NotFound(constraint_id))?;

        index.clear();

        let extractor = KeyExtractor::new(&constraint);
        let mut count = 0;

        for (entity_id, value) in scanner() {
            if let Ok(key) = extractor.extract(&value) {
                if !key.has_null() || constraint.nulls_equal {
                    index.insert(key, entity_id, 0)?;
                    count += 1;
                }
            }
        }

        Ok(count)
    }

    fn update_component_cache(&self, constraint: &UniqueConstraint, remove: bool) {
        let mut cache = self.constraints_by_component.write();
        let entry = cache.entry(constraint.component.clone()).or_insert_with(Vec::new);

        if remove {
            entry.retain(|c| c.id != constraint.id);
            if entry.is_empty() {
                cache.remove(&constraint.component);
            }
        } else {
            if let Some(existing) = entry.iter_mut().find(|c| c.id == constraint.id) {
                *existing = constraint.clone();
            } else {
                entry.push(constraint.clone());
            }
        }
    }
}

impl ConstraintManager for DefaultConstraintManager {
    fn create_constraint(
        &self,
        request: CreateConstraintRequest,
    ) -> Result<UniqueConstraint, ConstraintError> {
        let constraint = request.constraint;

        let existing = self.constraints_by_component.read()
            .get(&constraint.component)
            .map(|v| v.len())
            .unwrap_or(0);

        if existing >= self.config.max_constraints_per_component {
            return Err(ConstraintError::Violation(format!(
                "Maximum constraints per component ({}) exceeded",
                self.config.max_constraints_per_component
            )));
        }

        if request.validate_existing {
        }

        self.store.store(&constraint)?;

        self.index_manager.create_index(&constraint);

        self.update_component_cache(&constraint, false);

        if self.config.enable_metrics {
            self.metrics.record_created();
        }

        Ok(constraint)
    }

    fn get_constraint(&self, id: ConstraintId) -> Result<UniqueConstraint, ConstraintError> {
        self.store.get(id).ok_or(ConstraintError::NotFound(id))
    }

    fn get_constraint_by_name(&self, name: &str) -> Result<Option<UniqueConstraint>, ConstraintError> {
        Ok(self.store.get_by_name(name))
    }

    fn list_constraints(&self, filter: ConstraintFilter) -> Result<Vec<UniqueConstraint>, ConstraintError> {
        let all = self.store.all();

        let filtered: Vec<_> = all
            .into_iter()
            .filter(|c| {
                if let Some(ref component) = filter.component {
                    if c.component != *component {
                        return false;
                    }
                }
                if let Some(status) = filter.status {
                    if c.status != status {
                        return false;
                    }
                }
                if !filter.include_disabled && !c.is_active() {
                    return false;
                }
                true
            })
            .collect();

        Ok(filtered)
    }

    fn get_constraints_for_component(
        &self,
        component: &str,
    ) -> Result<Vec<UniqueConstraint>, ConstraintError> {
        Ok(self.constraints_by_component
            .read()
            .get(component)
            .cloned()
            .unwrap_or_default())
    }

    fn update_constraint(
        &self,
        id: ConstraintId,
        updates: ConstraintUpdates,
    ) -> Result<UniqueConstraint, ConstraintError> {
        let mut constraint = self.store.get(id).ok_or(ConstraintError::NotFound(id))?;

        if let Some(name) = updates.name {
            if self.store.name_exists(&name) && name != constraint.name {
                return Err(ConstraintError::AlreadyExists(name));
            }
            constraint.name = name;
        }

        if let Some(description) = updates.description {
            constraint.description = description;
        }

        if let Some(status) = updates.status {
            constraint.status = status;
        }

        constraint.modified_at = chrono::Utc::now();

        self.store.update(&constraint)?;
        self.update_component_cache(&constraint, false);

        Ok(constraint)
    }

    fn delete_constraint(&self, id: ConstraintId) -> Result<(), ConstraintError> {
        let constraint = self.store.delete(id)?;

        self.index_manager.remove_index(id);
        self.update_component_cache(&constraint, true);

        if self.config.enable_metrics {
            self.metrics.record_deleted();
        }

        Ok(())
    }

    fn enable_constraint(&self, id: ConstraintId) -> Result<(), ConstraintError> {
        let updates = ConstraintUpdates::new()
            .with_status(crate::constraint::ConstraintStatus::Active);
        self.update_constraint(id, updates)?;
        Ok(())
    }

    fn disable_constraint(&self, id: ConstraintId) -> Result<(), ConstraintError> {
        let updates = ConstraintUpdates::new()
            .with_status(crate::constraint::ConstraintStatus::Disabled);
        self.update_constraint(id, updates)?;
        Ok(())
    }

    fn validate_value(
        &self,
        constraint_id: ConstraintId,
        entity_id: Uuid,
        key: &[u8],
    ) -> Result<ValidationResult, ConstraintError> {
        let constraint = self.get_constraint(constraint_id)?;
        let index = self.index_manager.get_index(constraint_id)
            .ok_or(ConstraintError::NotFound(constraint_id))?;

        if self.config.enable_metrics {
            self.metrics.record_validation();
        }

        let extracted = crate::constraint::ExtractedKey::new(key.to_vec(), false);

        if let Some(existing) = index.lookup_excluding(&extracted, entity_id) {
            if self.config.enable_metrics {
                self.metrics.record_violation();
            }
            return Ok(ValidationResult::failure(vec![
                ConstraintViolation::new(&constraint, entity_id, Some(existing), key.to_vec())
            ]));
        }

        Ok(ValidationResult::success())
    }

    fn check_constraints(
        &self,
        component: &str,
        entity_id: Uuid,
        value: &[u8],
    ) -> Result<ValidationResult, ConstraintError> {
        let constraints = self.get_constraints_for_component(component)?;

        if constraints.is_empty() {
            return Ok(ValidationResult::success());
        }

        let json_value: serde_json::Value = serde_json::from_slice(value)
            .map_err(|e| ConstraintError::Violation(e.to_string()))?;

        let mut violations = Vec::new();

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            if let Some(extractor) = self.index_manager.get_extractor(constraint.id) {
                match extractor.extract(&json_value) {
                    Ok(key) => {
                        if key.has_null() && !constraint.nulls_equal {
                            continue;
                        }

                        if let Some(index) = self.index_manager.get_index(constraint.id) {
                            if let Some(existing) = index.lookup_excluding(&key, entity_id) {
                                violations.push(ConstraintViolation::new(
                                    constraint,
                                    entity_id,
                                    Some(existing),
                                    key.as_bytes().to_vec(),
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        violations.push(ConstraintViolation {
                            constraint_id: constraint.id,
                            constraint_name: constraint.name.clone(),
                            entity_id,
                            conflicting_entity: None,
                            duplicate_key: Vec::new(),
                            message: format!("Key extraction failed: {}", e),
                        });
                    }
                }
            }
        }

        if self.config.enable_metrics {
            self.metrics.record_validation();
            if !violations.is_empty() {
                self.metrics.record_violation();
            }
        }

        if violations.is_empty() {
            Ok(ValidationResult::success())
        } else {
            Ok(ValidationResult::failure(violations))
        }
    }

    fn validate_existing_data(
        &self,
        _constraint: &UniqueConstraint,
    ) -> Result<ValidationResult, ConstraintError> {
        Ok(ValidationResult::success())
    }

    fn get_stats(&self) -> Result<ConstraintStats, ConstraintError> {
        let all = self.store.all();
        let mut stats = ConstraintStats::default();

        stats.total = all.len();

        for constraint in all {
            match constraint.status {
                crate::constraint::ConstraintStatus::Active => stats.active += 1,
                crate::constraint::ConstraintStatus::Disabled => stats.disabled += 1,
                crate::constraint::ConstraintStatus::Invalid => stats.invalid += 1,
                _ => {}
            }

            *stats.by_component.entry(constraint.component).or_insert(0) += 1;
        }

        Ok(stats)
    }

    fn constraint_exists(&self, id: ConstraintId) -> bool {
        self.store.exists(id)
    }

    fn constraint_name_exists(&self, name: &str) -> bool {
        self.store.name_exists(name)
    }
}

impl Default for DefaultConstraintManager {
    fn default() -> Self {
        Self::new(ConstraintManagerConfig::default())
            .expect("Failed to create default constraint manager")
    }
}
```

### Implementation Notes
- Component cache enables fast constraint lookup
- Metrics enable operational monitoring
- Initialization rebuilds indices from storage
- Max constraints per component prevents abuse
- Thread-safe concurrent access via RwLock
- Consider lazy initialization for large systems
- Background maintenance handles cleanup tasks

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/constraint/manager_impl.rs` | Create | DefaultConstraintManager implementation |
| `ecsdb-core/src/constraint/mod.rs` | Modify | Add manager_impl module |

## Testing Requirements
- [ ] Unit tests for constraint creation
- [ ] Unit tests for constraint lookup
- [ ] Unit tests for constraint update
- [ ] Unit tests for constraint deletion
- [ ] Unit tests for validation
- [ ] Unit tests for initialization/recovery
- [ ] Unit tests for metrics
- [ ] Integration tests with storage and indices
- [ ] Concurrent access tests

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
