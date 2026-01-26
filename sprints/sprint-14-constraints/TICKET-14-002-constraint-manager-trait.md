# TICKET-14-002: ConstraintManager Trait

## Metadata
- **Sprint:** 14
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-14-001
- **Blocks:** TICKET-14-006, TICKET-14-007, TICKET-14-011

## Description
Define the `ConstraintManager` trait that provides a high-level interface for managing uniqueness constraints. This trait abstracts constraint operations including creation, validation, enforcement, and lifecycle management. The trait design enables different storage backends and caching strategies.

## Acceptance Criteria
- [ ] `ConstraintManager` trait with complete CRUD operations
- [ ] Constraint validation methods
- [ ] Constraint enforcement hooks
- [ ] Bulk constraint checking support
- [ ] Constraint metadata queries
- [ ] Error handling contract
- [ ] Thread-safe operation guarantees

## Technical Details

### Data Structures
```rust
use std::collections::HashMap;
use uuid::Uuid;

use crate::constraint::{
    ConstraintError, ConstraintId, ConstraintScope, ConstraintStatus, UniqueConstraint,
};

/// Result type for constraint operations
pub type ConstraintResult<T> = Result<T, ConstraintError>;

/// Filter for querying constraints
#[derive(Debug, Clone, Default)]
pub struct ConstraintFilter {
    /// Filter by component name
    pub component: Option<String>,
    /// Filter by status
    pub status: Option<ConstraintStatus>,
    /// Filter by scope type
    pub scope: Option<ConstraintScope>,
    /// Include disabled constraints
    pub include_disabled: bool,
}

impl ConstraintFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn for_component(component: impl Into<String>) -> Self {
        Self {
            component: Some(component.into()),
            ..Default::default()
        }
    }

    pub fn with_status(mut self, status: ConstraintStatus) -> Self {
        self.status = Some(status);
        self
    }

    pub fn include_disabled(mut self) -> Self {
        self.include_disabled = true;
        self
    }
}

/// Statistics about constraints
#[derive(Debug, Clone, Default)]
pub struct ConstraintStats {
    /// Total number of constraints
    pub total: usize,
    /// Number of active constraints
    pub active: usize,
    /// Number of disabled constraints
    pub disabled: usize,
    /// Number of invalid constraints
    pub invalid: usize,
    /// Constraints by component
    pub by_component: HashMap<String, usize>,
}

/// Request to create a constraint
#[derive(Debug, Clone)]
pub struct CreateConstraintRequest {
    pub constraint: UniqueConstraint,
    /// Whether to validate against existing data
    pub validate_existing: bool,
    /// Whether to fail if violations exist
    pub fail_on_violation: bool,
}

impl CreateConstraintRequest {
    pub fn new(constraint: UniqueConstraint) -> Self {
        Self {
            constraint,
            validate_existing: true,
            fail_on_violation: true,
        }
    }

    pub fn skip_validation(mut self) -> Self {
        self.validate_existing = false;
        self
    }

    pub fn allow_violations(mut self) -> Self {
        self.fail_on_violation = false;
        self
    }
}

/// Result of constraint validation
#[derive(Debug, Clone)]
pub struct ValidationResult {
    /// Whether validation passed
    pub valid: bool,
    /// Violations found (if any)
    pub violations: Vec<ConstraintViolation>,
}

impl ValidationResult {
    pub fn success() -> Self {
        Self {
            valid: true,
            violations: Vec::new(),
        }
    }

    pub fn failure(violations: Vec<ConstraintViolation>) -> Self {
        Self {
            valid: false,
            violations,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.valid && self.violations.is_empty()
    }
}

/// A constraint violation
#[derive(Debug, Clone)]
pub struct ConstraintViolation {
    /// The constraint that was violated
    pub constraint_id: ConstraintId,
    /// The constraint name
    pub constraint_name: String,
    /// Entity that caused the violation
    pub entity_id: Uuid,
    /// Conflicting entity (if known)
    pub conflicting_entity: Option<Uuid>,
    /// The duplicate key value
    pub duplicate_key: Vec<u8>,
    /// Human-readable description
    pub message: String,
}

impl ConstraintViolation {
    pub fn new(
        constraint: &UniqueConstraint,
        entity_id: Uuid,
        conflicting_entity: Option<Uuid>,
        duplicate_key: Vec<u8>,
    ) -> Self {
        let message = format!(
            "Unique constraint '{}' violated on component '{}' for entity {}",
            constraint.name, constraint.component, entity_id
        );

        Self {
            constraint_id: constraint.id,
            constraint_name: constraint.name.clone(),
            entity_id,
            conflicting_entity,
            duplicate_key,
            message,
        }
    }
}

/// Core trait for managing constraints
pub trait ConstraintManager: Send + Sync {
    /// Create a new constraint
    fn create_constraint(
        &self,
        request: CreateConstraintRequest,
    ) -> ConstraintResult<UniqueConstraint>;

    /// Get a constraint by ID
    fn get_constraint(&self, id: ConstraintId) -> ConstraintResult<UniqueConstraint>;

    /// Get a constraint by name
    fn get_constraint_by_name(&self, name: &str) -> ConstraintResult<Option<UniqueConstraint>>;

    /// List constraints matching a filter
    fn list_constraints(&self, filter: ConstraintFilter) -> ConstraintResult<Vec<UniqueConstraint>>;

    /// Get all constraints for a component
    fn get_constraints_for_component(
        &self,
        component: &str,
    ) -> ConstraintResult<Vec<UniqueConstraint>>;

    /// Update a constraint (limited to certain fields)
    fn update_constraint(
        &self,
        id: ConstraintId,
        updates: ConstraintUpdates,
    ) -> ConstraintResult<UniqueConstraint>;

    /// Delete a constraint
    fn delete_constraint(&self, id: ConstraintId) -> ConstraintResult<()>;

    /// Enable a constraint
    fn enable_constraint(&self, id: ConstraintId) -> ConstraintResult<()>;

    /// Disable a constraint
    fn disable_constraint(&self, id: ConstraintId) -> ConstraintResult<()>;

    /// Validate a value against a constraint
    fn validate_value(
        &self,
        constraint_id: ConstraintId,
        entity_id: Uuid,
        key: &[u8],
    ) -> ConstraintResult<ValidationResult>;

    /// Check all constraints for a component value
    fn check_constraints(
        &self,
        component: &str,
        entity_id: Uuid,
        value: &[u8],
    ) -> ConstraintResult<ValidationResult>;

    /// Validate existing data against a constraint
    fn validate_existing_data(
        &self,
        constraint: &UniqueConstraint,
    ) -> ConstraintResult<ValidationResult>;

    /// Get constraint statistics
    fn get_stats(&self) -> ConstraintResult<ConstraintStats>;

    /// Check if a constraint exists
    fn constraint_exists(&self, id: ConstraintId) -> bool;

    /// Check if a constraint with the given name exists
    fn constraint_name_exists(&self, name: &str) -> bool;
}

/// Updates that can be applied to a constraint
#[derive(Debug, Clone, Default)]
pub struct ConstraintUpdates {
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub status: Option<ConstraintStatus>,
}

impl ConstraintUpdates {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn with_description(mut self, description: Option<impl Into<String>>) -> Self {
        self.description = Some(description.map(|d| d.into()));
        self
    }

    pub fn with_status(mut self, status: ConstraintStatus) -> Self {
        self.status = Some(status);
        self
    }
}

/// Extension trait for convenience methods
pub trait ConstraintManagerExt: ConstraintManager {
    /// Create a simple single-field constraint
    fn create_unique(
        &self,
        component: &str,
        field: &str,
    ) -> ConstraintResult<UniqueConstraint> {
        let constraint = UniqueConstraint::on_field(component, field);
        self.create_constraint(CreateConstraintRequest::new(constraint))
    }

    /// Create a compound constraint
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

    /// Check if a value would violate any constraint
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

    /// Get all active constraints for a component
    fn get_active_constraints_for_component(
        &self,
        component: &str,
    ) -> ConstraintResult<Vec<UniqueConstraint>> {
        let filter = ConstraintFilter::for_component(component)
            .with_status(ConstraintStatus::Active);
        self.list_constraints(filter)
    }

    /// Disable all constraints for a component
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

    /// Enable all constraints for a component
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

/// Observer for constraint events
pub trait ConstraintObserver: Send + Sync {
    /// Called when a constraint is created
    fn on_constraint_created(&self, constraint: &UniqueConstraint) {}

    /// Called when a constraint is deleted
    fn on_constraint_deleted(&self, constraint: &UniqueConstraint) {}

    /// Called when a constraint is enabled
    fn on_constraint_enabled(&self, constraint: &UniqueConstraint) {}

    /// Called when a constraint is disabled
    fn on_constraint_disabled(&self, constraint: &UniqueConstraint) {}

    /// Called when a constraint is violated
    fn on_constraint_violation(&self, violation: &ConstraintViolation) {}
}

/// No-op observer implementation
pub struct NoOpConstraintObserver;

impl ConstraintObserver for NoOpConstraintObserver {}
```

### Implementation Notes
- Trait is object-safe for dynamic dispatch
- Extension trait provides common patterns
- Observer pattern enables event-driven integrations
- Filter struct uses builder pattern for ergonomic API
- ValidationResult collects all violations for batch reporting
- Updates struct allows partial constraint modification
- Thread-safety required for concurrent access

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/constraint/manager.rs` | Create | ConstraintManager trait and types |
| `ecsdb-core/src/constraint/mod.rs` | Modify | Add manager module export |

## Testing Requirements
- [ ] Unit tests for ConstraintFilter builder
- [ ] Unit tests for CreateConstraintRequest options
- [ ] Unit tests for ValidationResult construction
- [ ] Unit tests for ConstraintViolation formatting
- [ ] Unit tests for ConstraintUpdates builder
- [ ] Integration tests with mock implementation
- [ ] Tests for extension trait methods

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
