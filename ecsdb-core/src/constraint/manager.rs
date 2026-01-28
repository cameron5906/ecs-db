//! Constraint manager trait and related types.
//!
//! This module defines the `ConstraintManager` trait which provides a high-level
//! interface for managing uniqueness constraints. The trait abstracts constraint
//! operations including creation, validation, enforcement, and lifecycle management.
//!
//! # Overview
//!
//! The constraint manager is responsible for:
//! - Creating and deleting constraints
//! - Validating values against constraints
//! - Managing constraint lifecycle (enable/disable)
//! - Tracking constraint statistics
//!
//! # Example
//!
//! ```ignore
//! use ecsdb_core::constraint::{
//!     ConstraintManager, ConstraintManagerExt, CreateConstraintRequest,
//!     UniqueConstraint,
//! };
//!
//! fn use_manager<M: ConstraintManager>(manager: &M) {
//!     // Create a simple unique constraint
//!     let constraint = manager.create_unique("User", "email").unwrap();
//!
//!     // Check if a value would violate constraints
//!     let entity_id = uuid::Uuid::new_v4();
//!     let value = b"test@example.com";
//!     if manager.would_violate("User", entity_id, value) {
//!         println!("Value would violate a constraint!");
//!     }
//! }
//! ```

use std::collections::HashMap;

use uuid::Uuid;

use super::{ConstraintId, ConstraintResult, ConstraintScope, ConstraintStatus, UniqueConstraint};

/// Filter for querying constraints.
///
/// Provides a builder pattern for constructing constraint queries.
///
/// # Example
///
/// ```
/// use ecsdb_core::constraint::{ConstraintFilter, ConstraintStatus};
///
/// let filter = ConstraintFilter::for_component("User")
///     .with_status(ConstraintStatus::Active);
/// ```
#[derive(Debug, Clone, Default)]
pub struct ConstraintFilter {
    /// Filter by component name.
    pub component: Option<String>,
    /// Filter by status.
    pub status: Option<ConstraintStatus>,
    /// Filter by scope type.
    pub scope: Option<ConstraintScope>,
    /// Include disabled constraints.
    pub include_disabled: bool,
}

impl ConstraintFilter {
    /// Create a new empty filter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a filter for a specific component.
    pub fn for_component(component: impl Into<String>) -> Self {
        Self {
            component: Some(component.into()),
            ..Default::default()
        }
    }

    /// Filter by constraint status.
    pub fn with_status(mut self, status: ConstraintStatus) -> Self {
        self.status = Some(status);
        self
    }

    /// Filter by constraint scope.
    pub fn with_scope(mut self, scope: ConstraintScope) -> Self {
        self.scope = Some(scope);
        self
    }

    /// Include disabled constraints in results.
    pub fn include_disabled(mut self) -> Self {
        self.include_disabled = true;
        self
    }

    /// Check if a constraint matches this filter.
    pub fn matches(&self, constraint: &UniqueConstraint) -> bool {
        if let Some(ref component) = self.component {
            if constraint.component != *component {
                return false;
            }
        }

        if let Some(status) = self.status {
            if constraint.status != status {
                return false;
            }
        }

        if let Some(ref scope) = self.scope {
            if constraint.scope != *scope {
                return false;
            }
        }

        if !self.include_disabled && constraint.status == ConstraintStatus::Disabled {
            return false;
        }

        true
    }
}

/// Statistics about constraints.
#[derive(Debug, Clone, Default)]
pub struct ConstraintStats {
    /// Total number of constraints.
    pub total: usize,
    /// Number of active constraints.
    pub active: usize,
    /// Number of disabled constraints.
    pub disabled: usize,
    /// Number of invalid constraints.
    pub invalid: usize,
    /// Number of constraints being built.
    pub building: usize,
    /// Constraints by component.
    pub by_component: HashMap<String, usize>,
}

impl ConstraintStats {
    /// Create new empty stats.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get the count for a specific component.
    pub fn component_count(&self, component: &str) -> usize {
        self.by_component.get(component).copied().unwrap_or(0)
    }

    /// Get all components with constraints.
    pub fn components(&self) -> impl Iterator<Item = &str> {
        self.by_component.keys().map(|s| s.as_str())
    }

    /// Record a constraint in the statistics.
    pub fn record(&mut self, constraint: &UniqueConstraint) {
        self.total += 1;

        match constraint.status {
            ConstraintStatus::Active => self.active += 1,
            ConstraintStatus::Disabled => self.disabled += 1,
            ConstraintStatus::Invalid => self.invalid += 1,
            ConstraintStatus::Building => self.building += 1,
        }

        *self.by_component.entry(constraint.component.clone()).or_insert(0) += 1;
    }
}

/// Request to create a constraint.
#[derive(Debug, Clone)]
pub struct CreateConstraintRequest {
    /// The constraint to create.
    pub constraint: UniqueConstraint,
    /// Whether to validate against existing data.
    pub validate_existing: bool,
    /// Whether to fail if violations exist.
    pub fail_on_violation: bool,
}

impl CreateConstraintRequest {
    /// Create a new request with default options.
    ///
    /// By default, validates against existing data and fails on violations.
    pub fn new(constraint: UniqueConstraint) -> Self {
        Self {
            constraint,
            validate_existing: true,
            fail_on_violation: true,
        }
    }

    /// Skip validation against existing data.
    pub fn skip_validation(mut self) -> Self {
        self.validate_existing = false;
        self
    }

    /// Allow existing violations (constraint created but marked as building).
    pub fn allow_violations(mut self) -> Self {
        self.fail_on_violation = false;
        self
    }
}

/// Result of constraint validation.
#[derive(Debug, Clone)]
pub struct ValidationResult {
    /// Whether validation passed.
    pub valid: bool,
    /// Violations found (if any).
    pub violations: Vec<ConstraintViolation>,
}

impl ValidationResult {
    /// Create a successful validation result.
    pub fn success() -> Self {
        Self {
            valid: true,
            violations: Vec::new(),
        }
    }

    /// Create a failed validation result.
    pub fn failure(violations: Vec<ConstraintViolation>) -> Self {
        Self {
            valid: false,
            violations,
        }
    }

    /// Create a result from a single violation.
    pub fn single_violation(violation: ConstraintViolation) -> Self {
        Self {
            valid: false,
            violations: vec![violation],
        }
    }

    /// Check if validation passed.
    pub fn is_valid(&self) -> bool {
        self.valid && self.violations.is_empty()
    }

    /// Get the number of violations.
    pub fn violation_count(&self) -> usize {
        self.violations.len()
    }

    /// Merge another validation result into this one.
    pub fn merge(&mut self, other: ValidationResult) {
        if !other.valid {
            self.valid = false;
        }
        self.violations.extend(other.violations);
    }
}

impl Default for ValidationResult {
    fn default() -> Self {
        Self::success()
    }
}

/// A constraint violation.
///
/// Contains detailed information about a constraint violation including
/// the entities involved and the duplicate key value.
#[derive(Debug, Clone)]
pub struct ConstraintViolation {
    /// The constraint that was violated.
    pub constraint_id: ConstraintId,
    /// The constraint name.
    pub constraint_name: String,
    /// Entity that caused the violation.
    pub entity_id: Uuid,
    /// Conflicting entity (if known).
    pub conflicting_entity: Option<Uuid>,
    /// The duplicate key value.
    pub duplicate_key: Vec<u8>,
    /// Human-readable description.
    pub message: String,
}

impl ConstraintViolation {
    /// Create a new constraint violation.
    pub fn new(
        constraint: &UniqueConstraint,
        entity_id: Uuid,
        conflicting_entity: Option<Uuid>,
        duplicate_key: Vec<u8>,
    ) -> Self {
        let message = if let Some(conflicting) = conflicting_entity {
            format!(
                "Unique constraint '{}' violated on component '{}': entity {} conflicts with {}",
                constraint.name, constraint.component, entity_id, conflicting
            )
        } else {
            format!(
                "Unique constraint '{}' violated on component '{}' for entity {}",
                constraint.name, constraint.component, entity_id
            )
        };

        Self {
            constraint_id: constraint.id,
            constraint_name: constraint.name.clone(),
            entity_id,
            conflicting_entity,
            duplicate_key,
            message,
        }
    }

    /// Create a violation with a custom message.
    pub fn with_message(
        constraint: &UniqueConstraint,
        entity_id: Uuid,
        conflicting_entity: Option<Uuid>,
        duplicate_key: Vec<u8>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            constraint_id: constraint.id,
            constraint_name: constraint.name.clone(),
            entity_id,
            conflicting_entity,
            duplicate_key,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ConstraintViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

/// Updates that can be applied to a constraint.
///
/// Only certain fields can be updated after constraint creation.
#[derive(Debug, Clone, Default)]
pub struct ConstraintUpdates {
    /// New name (if changing).
    pub name: Option<String>,
    /// New description (if changing). Use Some(None) to clear.
    pub description: Option<Option<String>>,
    /// New status (if changing).
    pub status: Option<ConstraintStatus>,
}

impl ConstraintUpdates {
    /// Create a new empty updates struct.
    pub fn new() -> Self {
        Self::default()
    }

    /// Update the constraint name.
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Update the description.
    pub fn with_description(mut self, description: Option<impl Into<String>>) -> Self {
        self.description = Some(description.map(|d| d.into()));
        self
    }

    /// Clear the description.
    pub fn clear_description(mut self) -> Self {
        self.description = Some(None);
        self
    }

    /// Update the status.
    pub fn with_status(mut self, status: ConstraintStatus) -> Self {
        self.status = Some(status);
        self
    }

    /// Check if any updates are specified.
    pub fn has_updates(&self) -> bool {
        self.name.is_some() || self.description.is_some() || self.status.is_some()
    }

    /// Apply updates to a constraint.
    pub fn apply(&self, constraint: &mut UniqueConstraint) {
        if let Some(ref name) = self.name {
            constraint.name = name.clone();
        }
        if let Some(ref description) = self.description {
            constraint.description = description.clone();
        }
        if let Some(status) = self.status {
            constraint.status = status;
        }
        constraint.modified_at = chrono::Utc::now();
    }
}

/// Core trait for managing constraints.
///
/// This trait provides a complete interface for constraint lifecycle management.
/// Implementations must be thread-safe (Send + Sync).
///
/// # Implementation Notes
///
/// - All methods return `ConstraintResult<T>` for consistent error handling
/// - The trait is object-safe for dynamic dispatch
/// - Implementations should ensure transactional consistency where appropriate
pub trait ConstraintManager: Send + Sync {
    /// Create a new constraint.
    ///
    /// If `validate_existing` is true, validates against existing data.
    /// If violations are found and `fail_on_violation` is true, returns an error.
    fn create_constraint(
        &self,
        request: CreateConstraintRequest,
    ) -> ConstraintResult<UniqueConstraint>;

    /// Get a constraint by ID.
    fn get_constraint(&self, id: ConstraintId) -> ConstraintResult<UniqueConstraint>;

    /// Get a constraint by name.
    fn get_constraint_by_name(&self, name: &str) -> ConstraintResult<Option<UniqueConstraint>>;

    /// List constraints matching a filter.
    fn list_constraints(&self, filter: ConstraintFilter) -> ConstraintResult<Vec<UniqueConstraint>>;

    /// Get all constraints for a component.
    fn get_constraints_for_component(
        &self,
        component: &str,
    ) -> ConstraintResult<Vec<UniqueConstraint>>;

    /// Update a constraint.
    ///
    /// Only name, description, and status can be updated.
    fn update_constraint(
        &self,
        id: ConstraintId,
        updates: ConstraintUpdates,
    ) -> ConstraintResult<UniqueConstraint>;

    /// Delete a constraint.
    fn delete_constraint(&self, id: ConstraintId) -> ConstraintResult<()>;

    /// Enable a constraint.
    fn enable_constraint(&self, id: ConstraintId) -> ConstraintResult<()>;

    /// Disable a constraint.
    fn disable_constraint(&self, id: ConstraintId) -> ConstraintResult<()>;

    /// Validate a value against a specific constraint.
    ///
    /// Returns whether the value would violate the constraint.
    fn validate_value(
        &self,
        constraint_id: ConstraintId,
        entity_id: Uuid,
        key: &[u8],
    ) -> ConstraintResult<ValidationResult>;

    /// Check all constraints for a component value.
    ///
    /// Validates against all active constraints for the component.
    fn check_constraints(
        &self,
        component: &str,
        entity_id: Uuid,
        value: &[u8],
    ) -> ConstraintResult<ValidationResult>;

    /// Validate existing data against a constraint.
    ///
    /// Used when creating a constraint to check for existing violations.
    fn validate_existing_data(
        &self,
        constraint: &UniqueConstraint,
    ) -> ConstraintResult<ValidationResult>;

    /// Get constraint statistics.
    fn get_stats(&self) -> ConstraintResult<ConstraintStats>;

    /// Check if a constraint exists.
    fn constraint_exists(&self, id: ConstraintId) -> bool;

    /// Check if a constraint with the given name exists.
    fn constraint_name_exists(&self, name: &str) -> bool;
}

/// Extension trait for convenience methods.
///
/// Provides common patterns built on top of the core `ConstraintManager` methods.
pub trait ConstraintManagerExt: ConstraintManager {
    /// Create a simple single-field constraint.
    fn create_unique(
        &self,
        component: &str,
        field: &str,
    ) -> ConstraintResult<UniqueConstraint> {
        let constraint = UniqueConstraint::on_field(component, field);
        self.create_constraint(CreateConstraintRequest::new(constraint))
    }

    /// Create a compound constraint on multiple fields.
    fn create_compound_unique(
        &self,
        component: &str,
        fields: Vec<&str>,
    ) -> ConstraintResult<UniqueConstraint> {
        let constraint = UniqueConstraint::on_fields(
            component,
            fields.into_iter().map(|s| s.to_string()).collect(),
        );
        self.create_constraint(CreateConstraintRequest::new(constraint))
    }

    /// Check if a value would violate any constraint.
    fn would_violate(
        &self,
        component: &str,
        entity_id: Uuid,
        value: &[u8],
    ) -> bool {
        match self.check_constraints(component, entity_id, value) {
            Ok(result) => !result.is_valid(),
            Err(_) => true,
        }
    }

    /// Get all active constraints for a component.
    fn get_active_constraints_for_component(
        &self,
        component: &str,
    ) -> ConstraintResult<Vec<UniqueConstraint>> {
        let filter = ConstraintFilter::for_component(component)
            .with_status(ConstraintStatus::Active);
        self.list_constraints(filter)
    }

    /// Disable all constraints for a component.
    fn disable_all_for_component(&self, component: &str) -> ConstraintResult<usize> {
        let constraints = self.get_constraints_for_component(component)?;
        let mut count = 0;
        for constraint in constraints {
            if constraint.is_active() {
                self.disable_constraint(constraint.id)?;
                count += 1;
            }
        }
        Ok(count)
    }

    /// Enable all constraints for a component.
    fn enable_all_for_component(&self, component: &str) -> ConstraintResult<usize> {
        let constraints = self.get_constraints_for_component(component)?;
        let mut count = 0;
        for constraint in constraints {
            if constraint.status == ConstraintStatus::Disabled {
                self.enable_constraint(constraint.id)?;
                count += 1;
            }
        }
        Ok(count)
    }
}

impl<T: ConstraintManager> ConstraintManagerExt for T {}

/// Observer for constraint events.
///
/// Implement this trait to receive notifications about constraint lifecycle events.
/// All methods have default no-op implementations.
#[allow(unused_variables)]
pub trait ConstraintObserver: Send + Sync {
    /// Called when a constraint is created.
    fn on_constraint_created(&self, constraint: &UniqueConstraint) {}

    /// Called when a constraint is deleted.
    fn on_constraint_deleted(&self, constraint: &UniqueConstraint) {}

    /// Called when a constraint is enabled.
    fn on_constraint_enabled(&self, constraint: &UniqueConstraint) {}

    /// Called when a constraint is disabled.
    fn on_constraint_disabled(&self, constraint: &UniqueConstraint) {}

    /// Called when a constraint is violated.
    fn on_constraint_violation(&self, violation: &ConstraintViolation) {}

    /// Called when a constraint is updated.
    fn on_constraint_updated(&self, constraint: &UniqueConstraint, updates: &ConstraintUpdates) {}
}

/// No-op observer implementation.
///
/// Use this when no observer is needed.
pub struct NoOpConstraintObserver;

impl ConstraintObserver for NoOpConstraintObserver {}

#[cfg(test)]
mod tests {
    use super::super::ConstraintError;
    use super::*;

    #[test]
    fn test_constraint_filter_new() {
        let filter = ConstraintFilter::new();
        assert!(filter.component.is_none());
        assert!(filter.status.is_none());
        assert!(filter.scope.is_none());
        assert!(!filter.include_disabled);
    }

    #[test]
    fn test_constraint_filter_for_component() {
        let filter = ConstraintFilter::for_component("User");
        assert_eq!(filter.component, Some("User".to_string()));
    }

    #[test]
    fn test_constraint_filter_with_status() {
        let filter = ConstraintFilter::new().with_status(ConstraintStatus::Active);
        assert_eq!(filter.status, Some(ConstraintStatus::Active));
    }

    #[test]
    fn test_constraint_filter_with_scope() {
        let filter = ConstraintFilter::new().with_scope(ConstraintScope::Global);
        assert_eq!(filter.scope, Some(ConstraintScope::Global));
    }

    #[test]
    fn test_constraint_filter_include_disabled() {
        let filter = ConstraintFilter::new().include_disabled();
        assert!(filter.include_disabled);
    }

    #[test]
    fn test_constraint_filter_matches() {
        let constraint = UniqueConstraint::on_field("User", "email");

        let filter = ConstraintFilter::new();
        assert!(filter.matches(&constraint));

        let filter = ConstraintFilter::for_component("User");
        assert!(filter.matches(&constraint));

        let filter = ConstraintFilter::for_component("Order");
        assert!(!filter.matches(&constraint));

        let filter = ConstraintFilter::new().with_status(ConstraintStatus::Active);
        assert!(filter.matches(&constraint));

        let filter = ConstraintFilter::new().with_status(ConstraintStatus::Disabled);
        assert!(!filter.matches(&constraint));
    }

    #[test]
    fn test_constraint_filter_matches_disabled() {
        let mut constraint = UniqueConstraint::on_field("User", "email");
        constraint.disable();

        // Default filter excludes disabled
        let filter = ConstraintFilter::new();
        assert!(!filter.matches(&constraint));

        // With include_disabled
        let filter = ConstraintFilter::new().include_disabled();
        assert!(filter.matches(&constraint));
    }

    #[test]
    fn test_constraint_stats_new() {
        let stats = ConstraintStats::new();
        assert_eq!(stats.total, 0);
        assert_eq!(stats.active, 0);
        assert_eq!(stats.disabled, 0);
        assert_eq!(stats.invalid, 0);
        assert!(stats.by_component.is_empty());
    }

    #[test]
    fn test_constraint_stats_record() {
        let mut stats = ConstraintStats::new();

        let c1 = UniqueConstraint::on_field("User", "email");
        stats.record(&c1);

        assert_eq!(stats.total, 1);
        assert_eq!(stats.active, 1);
        assert_eq!(stats.component_count("User"), 1);

        let mut c2 = UniqueConstraint::on_field("User", "name");
        c2.disable();
        stats.record(&c2);

        assert_eq!(stats.total, 2);
        assert_eq!(stats.active, 1);
        assert_eq!(stats.disabled, 1);
        assert_eq!(stats.component_count("User"), 2);
    }

    #[test]
    fn test_constraint_stats_components() {
        let mut stats = ConstraintStats::new();

        stats.record(&UniqueConstraint::on_field("User", "email"));
        stats.record(&UniqueConstraint::on_field("Order", "num"));

        let components: Vec<&str> = stats.components().collect();
        assert_eq!(components.len(), 2);
        assert!(components.contains(&"User"));
        assert!(components.contains(&"Order"));
    }

    #[test]
    fn test_create_constraint_request_new() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let request = CreateConstraintRequest::new(constraint);

        assert!(request.validate_existing);
        assert!(request.fail_on_violation);
    }

    #[test]
    fn test_create_constraint_request_skip_validation() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let request = CreateConstraintRequest::new(constraint).skip_validation();

        assert!(!request.validate_existing);
    }

    #[test]
    fn test_create_constraint_request_allow_violations() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let request = CreateConstraintRequest::new(constraint).allow_violations();

        assert!(!request.fail_on_violation);
    }

    #[test]
    fn test_validation_result_success() {
        let result = ValidationResult::success();
        assert!(result.is_valid());
        assert_eq!(result.violation_count(), 0);
    }

    #[test]
    fn test_validation_result_failure() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = ConstraintViolation::new(
            &constraint,
            Uuid::new_v4(),
            None,
            b"test@example.com".to_vec(),
        );

        let result = ValidationResult::failure(vec![violation]);
        assert!(!result.is_valid());
        assert_eq!(result.violation_count(), 1);
    }

    #[test]
    fn test_validation_result_single_violation() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = ConstraintViolation::new(
            &constraint,
            Uuid::new_v4(),
            None,
            b"test".to_vec(),
        );

        let result = ValidationResult::single_violation(violation);
        assert!(!result.is_valid());
        assert_eq!(result.violation_count(), 1);
    }

    #[test]
    fn test_validation_result_merge() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let v1 = ConstraintViolation::new(&constraint, Uuid::new_v4(), None, b"a".to_vec());
        let v2 = ConstraintViolation::new(&constraint, Uuid::new_v4(), None, b"b".to_vec());

        let mut result1 = ValidationResult::single_violation(v1);
        let result2 = ValidationResult::single_violation(v2);

        result1.merge(result2);

        assert!(!result1.is_valid());
        assert_eq!(result1.violation_count(), 2);
    }

    #[test]
    fn test_validation_result_merge_success() {
        let mut result1 = ValidationResult::success();
        let result2 = ValidationResult::success();

        result1.merge(result2);
        assert!(result1.is_valid());
    }

    #[test]
    fn test_constraint_violation_new() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let entity_id = Uuid::new_v4();
        let conflicting = Uuid::new_v4();

        let violation = ConstraintViolation::new(
            &constraint,
            entity_id,
            Some(conflicting),
            b"test@example.com".to_vec(),
        );

        assert_eq!(violation.constraint_id, constraint.id);
        assert_eq!(violation.constraint_name, constraint.name);
        assert_eq!(violation.entity_id, entity_id);
        assert_eq!(violation.conflicting_entity, Some(conflicting));
        assert!(violation.message.contains("User"));
        assert!(violation.message.contains(&entity_id.to_string()));
        assert!(violation.message.contains(&conflicting.to_string()));
    }

    #[test]
    fn test_constraint_violation_no_conflicting() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let entity_id = Uuid::new_v4();

        let violation = ConstraintViolation::new(
            &constraint,
            entity_id,
            None,
            b"test".to_vec(),
        );

        assert!(violation.conflicting_entity.is_none());
        assert!(violation.message.contains(&entity_id.to_string()));
    }

    #[test]
    fn test_constraint_violation_display() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = ConstraintViolation::new(
            &constraint,
            Uuid::new_v4(),
            None,
            b"test".to_vec(),
        );

        let display = format!("{}", violation);
        assert_eq!(display, violation.message);
    }

    #[test]
    fn test_constraint_updates_new() {
        let updates = ConstraintUpdates::new();
        assert!(updates.name.is_none());
        assert!(updates.description.is_none());
        assert!(updates.status.is_none());
        assert!(!updates.has_updates());
    }

    #[test]
    fn test_constraint_updates_with_name() {
        let updates = ConstraintUpdates::new().with_name("new_name");
        assert_eq!(updates.name, Some("new_name".to_string()));
        assert!(updates.has_updates());
    }

    #[test]
    fn test_constraint_updates_with_description() {
        let updates = ConstraintUpdates::new().with_description(Some("desc"));
        assert_eq!(updates.description, Some(Some("desc".to_string())));
    }

    #[test]
    fn test_constraint_updates_clear_description() {
        let updates = ConstraintUpdates::new().clear_description();
        assert_eq!(updates.description, Some(None));
    }

    #[test]
    fn test_constraint_updates_with_status() {
        let updates = ConstraintUpdates::new().with_status(ConstraintStatus::Disabled);
        assert_eq!(updates.status, Some(ConstraintStatus::Disabled));
    }

    #[test]
    fn test_constraint_updates_apply() {
        let mut constraint = UniqueConstraint::on_field("User", "email")
            .with_description("old description");

        let updates = ConstraintUpdates::new()
            .with_name("new_name")
            .clear_description()
            .with_status(ConstraintStatus::Disabled);

        updates.apply(&mut constraint);

        assert_eq!(constraint.name, "new_name");
        assert!(constraint.description.is_none());
        assert_eq!(constraint.status, ConstraintStatus::Disabled);
    }

    #[test]
    fn test_noop_constraint_observer() {
        let observer = NoOpConstraintObserver;
        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = ConstraintViolation::new(&constraint, Uuid::new_v4(), None, vec![]);
        let updates = ConstraintUpdates::new();

        // These should not panic
        observer.on_constraint_created(&constraint);
        observer.on_constraint_deleted(&constraint);
        observer.on_constraint_enabled(&constraint);
        observer.on_constraint_disabled(&constraint);
        observer.on_constraint_violation(&violation);
        observer.on_constraint_updated(&constraint, &updates);
    }

    // Mock implementation for testing extension trait
    struct MockConstraintManager {
        constraints: std::sync::RwLock<HashMap<ConstraintId, UniqueConstraint>>,
    }

    impl MockConstraintManager {
        fn new() -> Self {
            Self {
                constraints: std::sync::RwLock::new(HashMap::new()),
            }
        }
    }

    impl ConstraintManager for MockConstraintManager {
        fn create_constraint(
            &self,
            request: CreateConstraintRequest,
        ) -> ConstraintResult<UniqueConstraint> {
            let mut constraints = self.constraints.write().unwrap();
            constraints.insert(request.constraint.id, request.constraint.clone());
            Ok(request.constraint)
        }

        fn get_constraint(&self, id: ConstraintId) -> ConstraintResult<UniqueConstraint> {
            let constraints = self.constraints.read().unwrap();
            constraints.get(&id).cloned().ok_or(ConstraintError::NotFound(id))
        }

        fn get_constraint_by_name(&self, name: &str) -> ConstraintResult<Option<UniqueConstraint>> {
            let constraints = self.constraints.read().unwrap();
            Ok(constraints.values().find(|c| c.name == name).cloned())
        }

        fn list_constraints(&self, filter: ConstraintFilter) -> ConstraintResult<Vec<UniqueConstraint>> {
            let constraints = self.constraints.read().unwrap();
            Ok(constraints.values().filter(|c| filter.matches(c)).cloned().collect())
        }

        fn get_constraints_for_component(
            &self,
            component: &str,
        ) -> ConstraintResult<Vec<UniqueConstraint>> {
            let constraints = self.constraints.read().unwrap();
            Ok(constraints.values().filter(|c| c.component == component).cloned().collect())
        }

        fn update_constraint(
            &self,
            id: ConstraintId,
            updates: ConstraintUpdates,
        ) -> ConstraintResult<UniqueConstraint> {
            let mut constraints = self.constraints.write().unwrap();
            let constraint = constraints.get_mut(&id).ok_or(ConstraintError::NotFound(id))?;
            updates.apply(constraint);
            Ok(constraint.clone())
        }

        fn delete_constraint(&self, id: ConstraintId) -> ConstraintResult<()> {
            let mut constraints = self.constraints.write().unwrap();
            constraints.remove(&id).ok_or(ConstraintError::NotFound(id))?;
            Ok(())
        }

        fn enable_constraint(&self, id: ConstraintId) -> ConstraintResult<()> {
            let mut constraints = self.constraints.write().unwrap();
            let constraint = constraints.get_mut(&id).ok_or(ConstraintError::NotFound(id))?;
            constraint.enable();
            Ok(())
        }

        fn disable_constraint(&self, id: ConstraintId) -> ConstraintResult<()> {
            let mut constraints = self.constraints.write().unwrap();
            let constraint = constraints.get_mut(&id).ok_or(ConstraintError::NotFound(id))?;
            constraint.disable();
            Ok(())
        }

        fn validate_value(
            &self,
            _constraint_id: ConstraintId,
            _entity_id: Uuid,
            _key: &[u8],
        ) -> ConstraintResult<ValidationResult> {
            Ok(ValidationResult::success())
        }

        fn check_constraints(
            &self,
            _component: &str,
            _entity_id: Uuid,
            _value: &[u8],
        ) -> ConstraintResult<ValidationResult> {
            Ok(ValidationResult::success())
        }

        fn validate_existing_data(
            &self,
            _constraint: &UniqueConstraint,
        ) -> ConstraintResult<ValidationResult> {
            Ok(ValidationResult::success())
        }

        fn get_stats(&self) -> ConstraintResult<ConstraintStats> {
            let constraints = self.constraints.read().unwrap();
            let mut stats = ConstraintStats::new();
            for constraint in constraints.values() {
                stats.record(constraint);
            }
            Ok(stats)
        }

        fn constraint_exists(&self, id: ConstraintId) -> bool {
            self.constraints.read().unwrap().contains_key(&id)
        }

        fn constraint_name_exists(&self, name: &str) -> bool {
            self.constraints.read().unwrap().values().any(|c| c.name == name)
        }
    }

    #[test]
    fn test_extension_create_unique() {
        let manager = MockConstraintManager::new();
        let constraint = manager.create_unique("User", "email").unwrap();

        assert_eq!(constraint.component, "User");
        assert!(constraint.is_single_field());
    }

    #[test]
    fn test_extension_create_compound_unique() {
        let manager = MockConstraintManager::new();
        let constraint = manager.create_compound_unique("Order", vec!["customer", "num"]).unwrap();

        assert_eq!(constraint.component, "Order");
        assert!(!constraint.is_single_field());
    }

    #[test]
    fn test_extension_would_violate() {
        let manager = MockConstraintManager::new();

        // Mock always returns success, so would_violate should be false
        let result = manager.would_violate("User", Uuid::new_v4(), b"test");
        assert!(!result);
    }

    #[test]
    fn test_extension_get_active_constraints() {
        let manager = MockConstraintManager::new();
        manager.create_unique("User", "email").unwrap();
        manager.create_unique("User", "name").unwrap();

        let active = manager.get_active_constraints_for_component("User").unwrap();
        assert_eq!(active.len(), 2);
    }

    #[test]
    fn test_extension_disable_all_for_component() {
        let manager = MockConstraintManager::new();
        manager.create_unique("User", "email").unwrap();
        manager.create_unique("User", "name").unwrap();

        let count = manager.disable_all_for_component("User").unwrap();
        assert_eq!(count, 2);

        let active = manager.get_active_constraints_for_component("User").unwrap();
        assert_eq!(active.len(), 0);
    }

    #[test]
    fn test_extension_enable_all_for_component() {
        let manager = MockConstraintManager::new();
        let c1 = manager.create_unique("User", "email").unwrap();
        let c2 = manager.create_unique("User", "name").unwrap();

        manager.disable_constraint(c1.id).unwrap();
        manager.disable_constraint(c2.id).unwrap();

        let count = manager.enable_all_for_component("User").unwrap();
        assert_eq!(count, 2);

        let active = manager.get_active_constraints_for_component("User").unwrap();
        assert_eq!(active.len(), 2);
    }
}
