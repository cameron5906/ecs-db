//! Default constraint manager implementation.
//!
//! This module provides `DefaultConstraintManager`, the concrete implementation
//! of the `ConstraintManager` trait that integrates all constraint components:
//! storage, indexing, validation, and transactional operations.
//!
//! # Overview
//!
//! The `DefaultConstraintManager` is the primary entry point for constraint
//! operations in the system. It handles:
//!
//! - Constraint CRUD operations
//! - Validation against constraint indices
//! - Component-level constraint caching for fast lookups
//! - Metrics collection for monitoring
//!
//! # Example
//!
//! ```
//! use ecsdb_core::constraint::{
//!     DefaultConstraintManager, ConstraintManagerConfig, ConstraintManager,
//!     ConstraintManagerExt, CreateConstraintRequest, UniqueConstraint,
//! };
//!
//! let config = ConstraintManagerConfig::default();
//! let manager = DefaultConstraintManager::new(config);
//! manager.initialize().unwrap();
//!
//! // Create a constraint
//! let constraint = manager.create_unique("User", "email").unwrap();
//!
//! // Check constraints
//! let entity_id = uuid::Uuid::new_v4();
//! let value = br#"{"email": "test@example.com"}"#;
//! let result = manager.check_constraints("User", entity_id, value).unwrap();
//! ```

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use parking_lot::RwLock;
use uuid::Uuid;

use super::{
    ConstraintError, ConstraintFilter, ConstraintId, ConstraintIndexManager, ConstraintManager,
    ConstraintResult, ConstraintStats, ConstraintStatus, ConstraintUpdates, ConstraintViolation,
    CreateConstraintRequest, ExtractedKey, KeyExtractor, UniqueConstraint, ValidationResult,
};

/// Configuration for the constraint manager.
#[derive(Debug, Clone)]
pub struct ConstraintManagerConfig {
    /// Enable transactional support.
    pub enable_transactions: bool,
    /// Maximum constraints per component.
    pub max_constraints_per_component: usize,
    /// Enable metrics collection.
    pub enable_metrics: bool,
    /// Background maintenance interval (seconds).
    pub maintenance_interval_secs: u64,
}

impl Default for ConstraintManagerConfig {
    fn default() -> Self {
        Self {
            enable_transactions: true,
            max_constraints_per_component: 10,
            enable_metrics: true,
            maintenance_interval_secs: 300,
        }
    }
}

impl ConstraintManagerConfig {
    /// Create a new configuration with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the maximum constraints per component.
    pub fn with_max_constraints_per_component(mut self, max: usize) -> Self {
        self.max_constraints_per_component = max;
        self
    }

    /// Enable or disable transactions.
    pub fn with_transactions(mut self, enable: bool) -> Self {
        self.enable_transactions = enable;
        self
    }

    /// Enable or disable metrics.
    pub fn with_metrics(mut self, enable: bool) -> Self {
        self.enable_metrics = enable;
        self
    }
}

/// Metrics for constraint operations.
#[derive(Debug, Default)]
pub struct ConstraintMetrics {
    /// Number of constraints created.
    pub constraints_created: AtomicU64,
    /// Number of constraints deleted.
    pub constraints_deleted: AtomicU64,
    /// Number of validations performed.
    pub validations_performed: AtomicU64,
    /// Number of violations detected.
    pub violations_detected: AtomicU64,
    /// Number of index lookups.
    pub index_lookups: AtomicU64,
    /// Number of index updates.
    pub index_updates: AtomicU64,
}

impl ConstraintMetrics {
    /// Create new empty metrics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a constraint creation.
    pub fn record_created(&self) {
        self.constraints_created.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a constraint deletion.
    pub fn record_deleted(&self) {
        self.constraints_deleted.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a validation.
    pub fn record_validation(&self) {
        self.validations_performed.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a violation.
    pub fn record_violation(&self) {
        self.violations_detected.fetch_add(1, Ordering::Relaxed);
    }

    /// Record an index lookup.
    pub fn record_index_lookup(&self) {
        self.index_lookups.fetch_add(1, Ordering::Relaxed);
    }

    /// Record an index update.
    pub fn record_index_update(&self) {
        self.index_updates.fetch_add(1, Ordering::Relaxed);
    }

    /// Get total constraints created.
    pub fn get_created(&self) -> u64 {
        self.constraints_created.load(Ordering::Relaxed)
    }

    /// Get total constraints deleted.
    pub fn get_deleted(&self) -> u64 {
        self.constraints_deleted.load(Ordering::Relaxed)
    }

    /// Get total validations.
    pub fn get_validations(&self) -> u64 {
        self.validations_performed.load(Ordering::Relaxed)
    }

    /// Get total violations.
    pub fn get_violations(&self) -> u64 {
        self.violations_detected.load(Ordering::Relaxed)
    }

    /// Reset all metrics.
    pub fn reset(&self) {
        self.constraints_created.store(0, Ordering::Relaxed);
        self.constraints_deleted.store(0, Ordering::Relaxed);
        self.validations_performed.store(0, Ordering::Relaxed);
        self.violations_detected.store(0, Ordering::Relaxed);
        self.index_lookups.store(0, Ordering::Relaxed);
        self.index_updates.store(0, Ordering::Relaxed);
    }
}

/// In-memory constraint storage.
///
/// Thread-safe storage for constraint definitions.
struct ConstraintStorage {
    /// Constraints by ID.
    constraints: RwLock<HashMap<ConstraintId, UniqueConstraint>>,
    /// Name to ID mapping for uniqueness checking.
    names: RwLock<HashMap<String, ConstraintId>>,
}

impl ConstraintStorage {
    fn new() -> Self {
        Self {
            constraints: RwLock::new(HashMap::new()),
            names: RwLock::new(HashMap::new()),
        }
    }

    fn store(&self, constraint: &UniqueConstraint) -> ConstraintResult<()> {
        let mut constraints = self.constraints.write();
        let mut names = self.names.write();

        // Check name uniqueness
        if let Some(&existing_id) = names.get(&constraint.name) {
            if existing_id != constraint.id {
                return Err(ConstraintError::AlreadyExists(constraint.name.clone()));
            }
        }

        constraints.insert(constraint.id, constraint.clone());
        names.insert(constraint.name.clone(), constraint.id);
        Ok(())
    }

    fn get(&self, id: ConstraintId) -> Option<UniqueConstraint> {
        self.constraints.read().get(&id).cloned()
    }

    fn get_by_name(&self, name: &str) -> Option<UniqueConstraint> {
        let names = self.names.read();
        let constraints = self.constraints.read();
        names
            .get(name)
            .and_then(|id| constraints.get(id).cloned())
    }

    fn update(&self, constraint: &UniqueConstraint) -> ConstraintResult<()> {
        let mut constraints = self.constraints.write();
        let mut names = self.names.write();

        // Get old name if constraint exists
        let old_name = constraints.get(&constraint.id).map(|c| c.name.clone());

        // Check name uniqueness if name changed
        if let Some(ref old) = old_name {
            if *old != constraint.name {
                if names.contains_key(&constraint.name) {
                    return Err(ConstraintError::AlreadyExists(constraint.name.clone()));
                }
                names.remove(old);
            }
        }

        constraints.insert(constraint.id, constraint.clone());
        names.insert(constraint.name.clone(), constraint.id);
        Ok(())
    }

    fn delete(&self, id: ConstraintId) -> ConstraintResult<UniqueConstraint> {
        let mut constraints = self.constraints.write();
        let mut names = self.names.write();

        let constraint = constraints
            .remove(&id)
            .ok_or(ConstraintError::NotFound(id))?;
        names.remove(&constraint.name);
        Ok(constraint)
    }

    fn all(&self) -> Vec<UniqueConstraint> {
        self.constraints.read().values().cloned().collect()
    }

    fn exists(&self, id: ConstraintId) -> bool {
        self.constraints.read().contains_key(&id)
    }

    fn name_exists(&self, name: &str) -> bool {
        self.names.read().contains_key(name)
    }

    #[allow(dead_code)]
    fn count(&self) -> usize {
        self.constraints.read().len()
    }
}

/// The default constraint manager implementation.
///
/// Provides a complete implementation of the `ConstraintManager` trait,
/// integrating storage, indexing, and validation components.
pub struct DefaultConstraintManager {
    /// Configuration.
    config: ConstraintManagerConfig,
    /// Constraint storage.
    storage: ConstraintStorage,
    /// Index manager.
    index_manager: Arc<ConstraintIndexManager>,
    /// Cached constraints by component for fast lookup.
    constraints_by_component: RwLock<HashMap<String, Vec<UniqueConstraint>>>,
    /// Metrics.
    metrics: Arc<ConstraintMetrics>,
    /// Initialized flag.
    initialized: AtomicBool,
}

impl DefaultConstraintManager {
    /// Create a new constraint manager.
    pub fn new(config: ConstraintManagerConfig) -> Self {
        Self {
            config,
            storage: ConstraintStorage::new(),
            index_manager: Arc::new(ConstraintIndexManager::new()),
            constraints_by_component: RwLock::new(HashMap::new()),
            metrics: Arc::new(ConstraintMetrics::new()),
            initialized: AtomicBool::new(false),
        }
    }

    /// Initialize the manager.
    ///
    /// Loads constraints from storage and rebuilds indices.
    /// Safe to call multiple times - subsequent calls are no-ops.
    pub fn initialize(&self) -> ConstraintResult<()> {
        if self.initialized.load(Ordering::Acquire) {
            return Ok(());
        }

        // Load all constraints and build indices
        let constraints = self.storage.all();
        let mut by_component: HashMap<String, Vec<UniqueConstraint>> = HashMap::new();

        for constraint in constraints {
            self.index_manager.create_index(&constraint);
            by_component
                .entry(constraint.component.clone())
                .or_default()
                .push(constraint);
        }

        *self.constraints_by_component.write() = by_component;
        self.initialized.store(true, Ordering::Release);
        Ok(())
    }

    /// Check if the manager is initialized.
    pub fn is_initialized(&self) -> bool {
        self.initialized.load(Ordering::Acquire)
    }

    /// Shutdown the manager.
    ///
    /// Persists any pending state. Currently a no-op for in-memory storage.
    pub fn shutdown(&self) -> ConstraintResult<()> {
        Ok(())
    }

    /// Get the metrics.
    pub fn metrics(&self) -> &ConstraintMetrics {
        &self.metrics
    }

    /// Get the index manager.
    pub fn index_manager(&self) -> Arc<ConstraintIndexManager> {
        Arc::clone(&self.index_manager)
    }

    /// Get the configuration.
    pub fn config(&self) -> &ConstraintManagerConfig {
        &self.config
    }

    /// Rebuild an index from data.
    ///
    /// Clears the existing index and repopulates it by scanning data.
    pub fn rebuild_index<F>(
        &self,
        constraint_id: ConstraintId,
        scanner: F,
    ) -> ConstraintResult<usize>
    where
        F: FnOnce() -> Box<dyn Iterator<Item = (Uuid, serde_json::Value)>>,
    {
        let constraint = self
            .storage
            .get(constraint_id)
            .ok_or(ConstraintError::NotFound(constraint_id))?;

        let index = self
            .index_manager
            .get_index(constraint_id)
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

        if self.config.enable_metrics {
            self.metrics.record_index_update();
        }

        Ok(count)
    }

    /// Update the component cache after a constraint change.
    fn update_component_cache(&self, constraint: &UniqueConstraint, remove: bool) {
        let mut cache = self.constraints_by_component.write();
        let entry = cache.entry(constraint.component.clone()).or_default();

        if remove {
            entry.retain(|c| c.id != constraint.id);
            if entry.is_empty() {
                cache.remove(&constraint.component);
            }
        } else if let Some(existing) = entry.iter_mut().find(|c| c.id == constraint.id) {
            *existing = constraint.clone();
        } else {
            entry.push(constraint.clone());
        }
    }

    /// Get constraint count for a component.
    fn component_constraint_count(&self, component: &str) -> usize {
        self.constraints_by_component
            .read()
            .get(component)
            .map(|v| v.len())
            .unwrap_or(0)
    }

    /// Register an index entry after successful insert.
    pub fn register_index_entry(
        &self,
        constraint_id: ConstraintId,
        entity_id: Uuid,
        key: ExtractedKey,
        txn_id: u64,
    ) -> ConstraintResult<()> {
        let index = self
            .index_manager
            .get_index(constraint_id)
            .ok_or(ConstraintError::NotFound(constraint_id))?;

        index.insert(key, entity_id, txn_id)?;

        if self.config.enable_metrics {
            self.metrics.record_index_update();
        }

        Ok(())
    }

    /// Remove an index entry.
    pub fn remove_index_entry(
        &self,
        constraint_id: ConstraintId,
        entity_id: Uuid,
    ) -> ConstraintResult<bool> {
        let index = self
            .index_manager
            .get_index(constraint_id)
            .ok_or(ConstraintError::NotFound(constraint_id))?;

        let removed = index.remove(entity_id);

        if self.config.enable_metrics && removed {
            self.metrics.record_index_update();
        }

        Ok(removed)
    }

    /// Update an index entry.
    pub fn update_index_entry(
        &self,
        constraint_id: ConstraintId,
        entity_id: Uuid,
        new_key: ExtractedKey,
        txn_id: u64,
    ) -> ConstraintResult<()> {
        let index = self
            .index_manager
            .get_index(constraint_id)
            .ok_or(ConstraintError::NotFound(constraint_id))?;

        index.update(entity_id, new_key, txn_id)?;

        if self.config.enable_metrics {
            self.metrics.record_index_update();
        }

        Ok(())
    }
}

impl Default for DefaultConstraintManager {
    fn default() -> Self {
        Self::new(ConstraintManagerConfig::default())
    }
}

impl ConstraintManager for DefaultConstraintManager {
    fn create_constraint(
        &self,
        request: CreateConstraintRequest,
    ) -> ConstraintResult<UniqueConstraint> {
        let constraint = request.constraint;

        // Check max constraints per component
        let existing_count = self.component_constraint_count(&constraint.component);
        if existing_count >= self.config.max_constraints_per_component {
            return Err(ConstraintError::Violation(format!(
                "Maximum constraints per component ({}) exceeded",
                self.config.max_constraints_per_component
            )));
        }

        // Store the constraint
        self.storage.store(&constraint)?;

        // Create the index
        self.index_manager.create_index(&constraint);

        // Update component cache
        self.update_component_cache(&constraint, false);

        if self.config.enable_metrics {
            self.metrics.record_created();
        }

        Ok(constraint)
    }

    fn get_constraint(&self, id: ConstraintId) -> ConstraintResult<UniqueConstraint> {
        self.storage.get(id).ok_or(ConstraintError::NotFound(id))
    }

    fn get_constraint_by_name(&self, name: &str) -> ConstraintResult<Option<UniqueConstraint>> {
        Ok(self.storage.get_by_name(name))
    }

    fn list_constraints(&self, filter: ConstraintFilter) -> ConstraintResult<Vec<UniqueConstraint>> {
        let all = self.storage.all();
        Ok(all.into_iter().filter(|c| filter.matches(c)).collect())
    }

    fn get_constraints_for_component(
        &self,
        component: &str,
    ) -> ConstraintResult<Vec<UniqueConstraint>> {
        Ok(self
            .constraints_by_component
            .read()
            .get(component)
            .cloned()
            .unwrap_or_default())
    }

    fn update_constraint(
        &self,
        id: ConstraintId,
        updates: ConstraintUpdates,
    ) -> ConstraintResult<UniqueConstraint> {
        let mut constraint = self.storage.get(id).ok_or(ConstraintError::NotFound(id))?;

        // Check name uniqueness if changing name
        if let Some(ref new_name) = updates.name {
            if *new_name != constraint.name && self.storage.name_exists(new_name) {
                return Err(ConstraintError::AlreadyExists(new_name.clone()));
            }
        }

        // Apply updates
        updates.apply(&mut constraint);

        // Save
        self.storage.update(&constraint)?;

        // Update cache
        self.update_component_cache(&constraint, false);

        Ok(constraint)
    }

    fn delete_constraint(&self, id: ConstraintId) -> ConstraintResult<()> {
        let constraint = self.storage.delete(id)?;

        // Remove index
        self.index_manager.remove_index(id);

        // Update cache
        self.update_component_cache(&constraint, true);

        if self.config.enable_metrics {
            self.metrics.record_deleted();
        }

        Ok(())
    }

    fn enable_constraint(&self, id: ConstraintId) -> ConstraintResult<()> {
        let updates = ConstraintUpdates::new().with_status(ConstraintStatus::Active);
        self.update_constraint(id, updates)?;
        Ok(())
    }

    fn disable_constraint(&self, id: ConstraintId) -> ConstraintResult<()> {
        let updates = ConstraintUpdates::new().with_status(ConstraintStatus::Disabled);
        self.update_constraint(id, updates)?;
        Ok(())
    }

    fn validate_value(
        &self,
        constraint_id: ConstraintId,
        entity_id: Uuid,
        key: &[u8],
    ) -> ConstraintResult<ValidationResult> {
        let constraint = self.get_constraint(constraint_id)?;
        let index = self
            .index_manager
            .get_index(constraint_id)
            .ok_or(ConstraintError::NotFound(constraint_id))?;

        if self.config.enable_metrics {
            self.metrics.record_validation();
            self.metrics.record_index_lookup();
        }

        let extracted = ExtractedKey::new(key.to_vec(), false);

        if let Some(existing) = index.lookup_excluding(&extracted, entity_id) {
            if self.config.enable_metrics {
                self.metrics.record_violation();
            }
            return Ok(ValidationResult::failure(vec![ConstraintViolation::new(
                &constraint,
                entity_id,
                Some(existing),
                key.to_vec(),
            )]));
        }

        Ok(ValidationResult::success())
    }

    fn check_constraints(
        &self,
        component: &str,
        entity_id: Uuid,
        value: &[u8],
    ) -> ConstraintResult<ValidationResult> {
        let constraints = self.get_constraints_for_component(component)?;

        if constraints.is_empty() {
            return Ok(ValidationResult::success());
        }

        // Parse JSON value
        let json_value: serde_json::Value = serde_json::from_slice(value)
            .map_err(|e| ConstraintError::Violation(format!("Invalid JSON: {}", e)))?;

        let mut violations = Vec::new();

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            if let Some(extractor) = self.index_manager.get_extractor(constraint.id) {
                match extractor.extract(&json_value) {
                    Ok(key) => {
                        // Skip null keys if nulls are distinct
                        if key.has_null() && !constraint.nulls_equal {
                            continue;
                        }

                        if self.config.enable_metrics {
                            self.metrics.record_index_lookup();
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
                        violations.push(ConstraintViolation::with_message(
                            constraint,
                            entity_id,
                            None,
                            Vec::new(),
                            format!("Key extraction failed: {}", e),
                        ));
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
    ) -> ConstraintResult<ValidationResult> {
        // This would scan existing data for violations
        // For now, return success (no data to check in-memory)
        Ok(ValidationResult::success())
    }

    fn get_stats(&self) -> ConstraintResult<ConstraintStats> {
        let all = self.storage.all();
        let mut stats = ConstraintStats::new();

        for constraint in all {
            stats.record(&constraint);
        }

        Ok(stats)
    }

    fn constraint_exists(&self, id: ConstraintId) -> bool {
        self.storage.exists(id)
    }

    fn constraint_name_exists(&self, name: &str) -> bool {
        self.storage.name_exists(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constraint::ConstraintManagerExt;

    // ====== ConstraintManagerConfig tests ======

    #[test]
    fn test_config_default() {
        let config = ConstraintManagerConfig::default();
        assert!(config.enable_transactions);
        assert_eq!(config.max_constraints_per_component, 10);
        assert!(config.enable_metrics);
        assert_eq!(config.maintenance_interval_secs, 300);
    }

    #[test]
    fn test_config_builder() {
        let config = ConstraintManagerConfig::new()
            .with_max_constraints_per_component(5)
            .with_transactions(false)
            .with_metrics(false);

        assert!(!config.enable_transactions);
        assert_eq!(config.max_constraints_per_component, 5);
        assert!(!config.enable_metrics);
    }

    // ====== ConstraintMetrics tests ======

    #[test]
    fn test_metrics_new() {
        let metrics = ConstraintMetrics::new();
        assert_eq!(metrics.get_created(), 0);
        assert_eq!(metrics.get_deleted(), 0);
        assert_eq!(metrics.get_validations(), 0);
        assert_eq!(metrics.get_violations(), 0);
    }

    #[test]
    fn test_metrics_record() {
        let metrics = ConstraintMetrics::new();

        metrics.record_created();
        metrics.record_created();
        assert_eq!(metrics.get_created(), 2);

        metrics.record_deleted();
        assert_eq!(metrics.get_deleted(), 1);

        metrics.record_validation();
        metrics.record_validation();
        metrics.record_validation();
        assert_eq!(metrics.get_validations(), 3);

        metrics.record_violation();
        assert_eq!(metrics.get_violations(), 1);
    }

    #[test]
    fn test_metrics_reset() {
        let metrics = ConstraintMetrics::new();

        metrics.record_created();
        metrics.record_validation();
        metrics.record_violation();

        metrics.reset();

        assert_eq!(metrics.get_created(), 0);
        assert_eq!(metrics.get_validations(), 0);
        assert_eq!(metrics.get_violations(), 0);
    }

    // ====== DefaultConstraintManager tests ======

    #[test]
    fn test_manager_new() {
        let manager = DefaultConstraintManager::default();
        assert!(!manager.is_initialized());
        assert_eq!(manager.metrics().get_created(), 0);
    }

    #[test]
    fn test_manager_initialize() {
        let manager = DefaultConstraintManager::default();
        assert!(manager.initialize().is_ok());
        assert!(manager.is_initialized());

        // Second call should be no-op
        assert!(manager.initialize().is_ok());
    }

    #[test]
    fn test_manager_create_constraint() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let constraint = UniqueConstraint::on_field("User", "email");
        let request = CreateConstraintRequest::new(constraint);
        let created = manager.create_constraint(request).unwrap();

        assert_eq!(created.component, "User");
        assert!(manager.constraint_exists(created.id));
        assert_eq!(manager.metrics().get_created(), 1);
    }

    #[test]
    fn test_manager_create_duplicate_name() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let c1 = UniqueConstraint::on_field("User", "email");
        manager
            .create_constraint(CreateConstraintRequest::new(c1))
            .unwrap();

        // Create another with same name
        let mut c2 = UniqueConstraint::on_field("User", "name");
        c2.name = manager.storage.all()[0].name.clone(); // Use same name

        let result = manager.create_constraint(CreateConstraintRequest::new(c2));
        assert!(result.is_err());
    }

    #[test]
    fn test_manager_max_constraints_per_component() {
        let config = ConstraintManagerConfig::new().with_max_constraints_per_component(2);
        let manager = DefaultConstraintManager::new(config);
        manager.initialize().unwrap();

        manager.create_unique("User", "email").unwrap();
        manager.create_unique("User", "name").unwrap();

        // Third should fail
        let result = manager.create_unique("User", "phone");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Maximum"));
    }

    #[test]
    fn test_manager_get_constraint() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let created = manager.create_unique("User", "email").unwrap();
        let retrieved = manager.get_constraint(created.id).unwrap();

        assert_eq!(retrieved.id, created.id);
        assert_eq!(retrieved.name, created.name);
    }

    #[test]
    fn test_manager_get_constraint_not_found() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let result = manager.get_constraint(ConstraintId::new());
        assert!(result.is_err());
        match result.unwrap_err() {
            ConstraintError::NotFound(_) => {}
            other => panic!("Expected NotFound, got {:?}", other),
        }
    }

    #[test]
    fn test_manager_get_constraint_by_name() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let created = manager.create_unique("User", "email").unwrap();
        let found = manager
            .get_constraint_by_name(&created.name)
            .unwrap()
            .unwrap();

        assert_eq!(found.id, created.id);
    }

    #[test]
    fn test_manager_get_constraint_by_name_not_found() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let result = manager.get_constraint_by_name("nonexistent").unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_manager_list_constraints() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        manager.create_unique("User", "email").unwrap();
        manager.create_unique("Order", "number").unwrap();

        let all = manager.list_constraints(ConstraintFilter::new()).unwrap();
        assert_eq!(all.len(), 2);

        let user_only = manager
            .list_constraints(ConstraintFilter::for_component("User"))
            .unwrap();
        assert_eq!(user_only.len(), 1);
        assert_eq!(user_only[0].component, "User");
    }

    #[test]
    fn test_manager_get_constraints_for_component() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        manager.create_unique("User", "email").unwrap();
        manager.create_unique("User", "name").unwrap();
        manager.create_unique("Order", "number").unwrap();

        let user = manager.get_constraints_for_component("User").unwrap();
        assert_eq!(user.len(), 2);

        let order = manager.get_constraints_for_component("Order").unwrap();
        assert_eq!(order.len(), 1);

        let empty = manager.get_constraints_for_component("Unknown").unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn test_manager_update_constraint() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let created = manager.create_unique("User", "email").unwrap();

        let updates = ConstraintUpdates::new()
            .with_name("new_name")
            .with_description(Some("Updated description"));

        let updated = manager.update_constraint(created.id, updates).unwrap();
        assert_eq!(updated.name, "new_name");
        assert_eq!(updated.description, Some("Updated description".to_string()));
    }

    #[test]
    fn test_manager_update_constraint_name_conflict() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let c1 = manager.create_unique("User", "email").unwrap();
        let c2 = manager.create_unique("User", "name").unwrap();

        // Try to rename c2 to c1's name
        let updates = ConstraintUpdates::new().with_name(&c1.name);
        let result = manager.update_constraint(c2.id, updates);
        assert!(result.is_err());
    }

    #[test]
    fn test_manager_delete_constraint() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let created = manager.create_unique("User", "email").unwrap();
        assert!(manager.constraint_exists(created.id));

        manager.delete_constraint(created.id).unwrap();
        assert!(!manager.constraint_exists(created.id));
        assert_eq!(manager.metrics().get_deleted(), 1);
    }

    #[test]
    fn test_manager_delete_constraint_not_found() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let result = manager.delete_constraint(ConstraintId::new());
        assert!(result.is_err());
    }

    #[test]
    fn test_manager_enable_disable_constraint() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let created = manager.create_unique("User", "email").unwrap();
        assert!(created.is_active());

        manager.disable_constraint(created.id).unwrap();
        let disabled = manager.get_constraint(created.id).unwrap();
        assert!(!disabled.is_active());

        manager.enable_constraint(created.id).unwrap();
        let enabled = manager.get_constraint(created.id).unwrap();
        assert!(enabled.is_active());
    }

    #[test]
    fn test_manager_validate_value_success() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let created = manager.create_unique("User", "email").unwrap();
        let entity_id = Uuid::new_v4();

        let result = manager
            .validate_value(created.id, entity_id, b"test@example.com")
            .unwrap();
        assert!(result.is_valid());
    }

    #[test]
    fn test_manager_validate_value_violation() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let created = manager.create_unique("User", "email").unwrap();
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        // Insert first entity
        let key = ExtractedKey::new(b"test@example.com".to_vec(), false);
        manager
            .register_index_entry(created.id, entity1, key, 1)
            .unwrap();

        // Try to validate same value for different entity
        let result = manager
            .validate_value(created.id, entity2, b"test@example.com")
            .unwrap();
        assert!(!result.is_valid());
        assert_eq!(result.violations.len(), 1);
        assert_eq!(result.violations[0].conflicting_entity, Some(entity1));
    }

    #[test]
    fn test_manager_check_constraints() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        manager.create_unique("User", "email").unwrap();
        let entity_id = Uuid::new_v4();

        let value = br#"{"email": "test@example.com", "name": "Test"}"#;
        let result = manager.check_constraints("User", entity_id, value).unwrap();
        assert!(result.is_valid());
    }

    #[test]
    fn test_manager_check_constraints_violation() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let created = manager.create_unique("User", "email").unwrap();
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        // Insert first entity
        let value1 = br#"{"email": "test@example.com"}"#;
        let json1: serde_json::Value = serde_json::from_slice(value1).unwrap();
        let extractor = manager.index_manager.get_extractor(created.id).unwrap();
        let key = extractor.extract(&json1).unwrap();
        manager
            .register_index_entry(created.id, entity1, key, 1)
            .unwrap();

        // Try same email for different entity
        let result = manager
            .check_constraints("User", entity2, value1)
            .unwrap();
        assert!(!result.is_valid());
        assert_eq!(result.violations.len(), 1);
    }

    #[test]
    fn test_manager_check_constraints_no_constraints() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let entity_id = Uuid::new_v4();
        let value = br#"{"field": "value"}"#;

        // No constraints for "Unknown" component
        let result = manager
            .check_constraints("Unknown", entity_id, value)
            .unwrap();
        assert!(result.is_valid());
    }

    #[test]
    fn test_manager_check_constraints_invalid_json() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        manager.create_unique("User", "email").unwrap();

        let entity_id = Uuid::new_v4();
        let invalid_json = b"not valid json";

        let result = manager.check_constraints("User", entity_id, invalid_json);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Invalid JSON"));
    }

    #[test]
    fn test_manager_get_stats() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        manager.create_unique("User", "email").unwrap();
        manager.create_unique("User", "name").unwrap();

        let c = manager.create_unique("Order", "number").unwrap();
        manager.disable_constraint(c.id).unwrap();

        let stats = manager.get_stats().unwrap();
        assert_eq!(stats.total, 3);
        assert_eq!(stats.active, 2);
        assert_eq!(stats.disabled, 1);
        assert_eq!(stats.component_count("User"), 2);
        assert_eq!(stats.component_count("Order"), 1);
    }

    #[test]
    fn test_manager_constraint_exists() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let created = manager.create_unique("User", "email").unwrap();
        assert!(manager.constraint_exists(created.id));
        assert!(!manager.constraint_exists(ConstraintId::new()));
    }

    #[test]
    fn test_manager_constraint_name_exists() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let created = manager.create_unique("User", "email").unwrap();
        assert!(manager.constraint_name_exists(&created.name));
        assert!(!manager.constraint_name_exists("nonexistent"));
    }

    #[test]
    fn test_manager_index_operations() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let created = manager.create_unique("User", "email").unwrap();
        let entity_id = Uuid::new_v4();

        // Register entry
        let key = ExtractedKey::new(b"test@example.com".to_vec(), false);
        manager
            .register_index_entry(created.id, entity_id, key.clone(), 1)
            .unwrap();

        // Verify in index
        let index = manager.index_manager.get_index(created.id).unwrap();
        assert_eq!(index.lookup(&key), Some(entity_id));

        // Update entry
        let new_key = ExtractedKey::new(b"new@example.com".to_vec(), false);
        manager
            .update_index_entry(created.id, entity_id, new_key.clone(), 2)
            .unwrap();
        assert!(index.lookup(&key).is_none());
        assert_eq!(index.lookup(&new_key), Some(entity_id));

        // Remove entry
        let removed = manager.remove_index_entry(created.id, entity_id).unwrap();
        assert!(removed);
        assert!(index.lookup(&new_key).is_none());
    }

    #[test]
    fn test_manager_rebuild_index() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let created = manager.create_unique("User", "email").unwrap();

        // Simulate some existing data
        let data = vec![
            (
                Uuid::new_v4(),
                serde_json::json!({"email": "a@example.com"}),
            ),
            (
                Uuid::new_v4(),
                serde_json::json!({"email": "b@example.com"}),
            ),
            (
                Uuid::new_v4(),
                serde_json::json!({"email": "c@example.com"}),
            ),
        ];

        let count = manager
            .rebuild_index(created.id, || Box::new(data.into_iter()))
            .unwrap();

        assert_eq!(count, 3);

        let index = manager.index_manager.get_index(created.id).unwrap();
        assert_eq!(index.len(), 3);
    }

    #[test]
    fn test_manager_extension_would_violate() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let created = manager.create_unique("User", "email").unwrap();
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        // Initially no violation
        let value = br#"{"email": "test@example.com"}"#;
        assert!(!manager.would_violate("User", entity1, value));

        // Insert first entity
        let json: serde_json::Value = serde_json::from_slice(value).unwrap();
        let extractor = manager.index_manager.get_extractor(created.id).unwrap();
        let key = extractor.extract(&json).unwrap();
        manager
            .register_index_entry(created.id, entity1, key, 1)
            .unwrap();

        // Now second entity would violate
        assert!(manager.would_violate("User", entity2, value));

        // Same entity would not violate (updating itself)
        assert!(!manager.would_violate("User", entity1, value));
    }

    #[test]
    fn test_manager_concurrent_access() {
        use std::sync::Arc;
        use std::thread;

        let manager = Arc::new(DefaultConstraintManager::default());
        manager.initialize().unwrap();

        let handles: Vec<_> = (0..10)
            .map(|i| {
                let m = Arc::clone(&manager);
                thread::spawn(move || {
                    let field = format!("field_{}", i);
                    m.create_unique("User", &field).unwrap()
                })
            })
            .collect();

        for handle in handles {
            handle.join().unwrap();
        }

        let constraints = manager.get_constraints_for_component("User").unwrap();
        assert_eq!(constraints.len(), 10);
    }

    #[test]
    fn test_manager_disabled_constraints_not_checked() {
        let manager = DefaultConstraintManager::default();
        manager.initialize().unwrap();

        let created = manager.create_unique("User", "email").unwrap();
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        // Insert first entity
        let value = br#"{"email": "test@example.com"}"#;
        let json: serde_json::Value = serde_json::from_slice(value).unwrap();
        let extractor = manager.index_manager.get_extractor(created.id).unwrap();
        let key = extractor.extract(&json).unwrap();
        manager
            .register_index_entry(created.id, entity1, key, 1)
            .unwrap();

        // Disable constraint
        manager.disable_constraint(created.id).unwrap();

        // Now no violation (constraint disabled)
        let result = manager.check_constraints("User", entity2, value).unwrap();
        assert!(result.is_valid());
    }
}
