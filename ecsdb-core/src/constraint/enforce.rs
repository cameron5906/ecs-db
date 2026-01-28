//! Constraint enforcement for mutation operations.
//!
//! This module provides the `ConstraintEnforcer` type which handles
//! constraint checking during insert and update operations. It supports
//! both immediate and deferred checking modes.
//!
//! # Example
//!
//! ```ignore
//! use ecsdb_core::constraint::{ConstraintEnforcer, ConstraintManager};
//! use std::sync::Arc;
//!
//! let enforcer = ConstraintEnforcer::new(constraint_manager);
//!
//! // Check constraints for an insert
//! enforcer.check_insert(entity_id, "User", value, txn_id)?;
//!
//! // Or use deferred mode
//! let mut enforcer = ConstraintEnforcer::new(constraint_manager)
//!     .with_deferred_mode(true);
//! enforcer.check_insert(entity_id, "User", value, txn_id)?;
//! enforcer.enforce_pending()?; // Check all at commit time
//! ```

use std::sync::Arc;

use uuid::Uuid;

use super::{ConstraintManager, ConstraintViolation};

/// A pending constraint check for deferred mode.
#[derive(Debug, Clone)]
pub struct PendingConstraintCheck {
    /// The entity being validated.
    pub entity_id: Uuid,
    /// The component type.
    pub component: String,
    /// The serialized value.
    pub value: Vec<u8>,
    /// The transaction ID.
    pub txn_id: u64,
}

impl PendingConstraintCheck {
    /// Create a new pending check.
    pub fn new(entity_id: Uuid, component: impl Into<String>, value: Vec<u8>, txn_id: u64) -> Self {
        Self {
            entity_id,
            component: component.into(),
            value,
            txn_id,
        }
    }
}

/// Error type for constraint enforcement.
#[derive(Debug)]
pub enum ConstraintEnforcementError {
    /// One or more constraint violations occurred.
    Violation(Vec<ConstraintViolation>),
    /// An error occurred in the constraint manager.
    ManagerError(String),
}

impl std::fmt::Display for ConstraintEnforcementError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Violation(violations) => {
                writeln!(f, "Constraint violation(s):")?;
                for v in violations {
                    writeln!(f, "  - {}: {}", v.constraint_name, v.message)?;
                }
                Ok(())
            }
            Self::ManagerError(msg) => write!(f, "Constraint manager error: {}", msg),
        }
    }
}

impl std::error::Error for ConstraintEnforcementError {}

impl ConstraintEnforcementError {
    /// Create a violation error from violations.
    pub fn violation(violations: Vec<ConstraintViolation>) -> Self {
        Self::Violation(violations)
    }

    /// Create a manager error.
    pub fn manager_error(msg: impl Into<String>) -> Self {
        Self::ManagerError(msg.into())
    }

    /// Check if this is a violation error.
    pub fn is_violation(&self) -> bool {
        matches!(self, Self::Violation(_))
    }

    /// Get violations if this is a violation error.
    pub fn violations(&self) -> Option<&[ConstraintViolation]> {
        match self {
            Self::Violation(v) => Some(v),
            _ => None,
        }
    }
}

/// Enforces constraints during mutations.
///
/// This type wraps a `ConstraintManager` and provides methods for
/// checking constraints during insert and update operations. It supports
/// both immediate checking (default) and deferred checking modes.
///
/// In deferred mode, constraint checks are accumulated and executed
/// together at commit time via `enforce_pending()`.
pub struct ConstraintEnforcer {
    constraint_manager: Arc<dyn ConstraintManager>,
    deferred_mode: bool,
    pending_checks: Vec<PendingConstraintCheck>,
}

impl ConstraintEnforcer {
    /// Create a new enforcer with immediate checking mode.
    pub fn new(constraint_manager: Arc<dyn ConstraintManager>) -> Self {
        Self {
            constraint_manager,
            deferred_mode: false,
            pending_checks: Vec::new(),
        }
    }

    /// Enable or disable deferred mode.
    ///
    /// In deferred mode, constraint checks are accumulated and executed
    /// together when `enforce_pending()` is called.
    pub fn with_deferred_mode(mut self, deferred: bool) -> Self {
        self.deferred_mode = deferred;
        self
    }

    /// Check if deferred mode is enabled.
    pub fn is_deferred(&self) -> bool {
        self.deferred_mode
    }

    /// Get the number of pending checks.
    pub fn pending_count(&self) -> usize {
        self.pending_checks.len()
    }

    /// Check constraints for an insert operation.
    ///
    /// In immediate mode, checks constraints immediately and returns
    /// an error if any violations occur.
    ///
    /// In deferred mode, queues the check for later execution.
    pub fn check_insert(
        &mut self,
        entity_id: Uuid,
        component: &str,
        value: &[u8],
        txn_id: u64,
    ) -> Result<(), ConstraintEnforcementError> {
        if self.deferred_mode {
            self.pending_checks.push(PendingConstraintCheck::new(
                entity_id,
                component,
                value.to_vec(),
                txn_id,
            ));
            return Ok(());
        }

        self.enforce_constraints(entity_id, component, value)
    }

    /// Check constraints for an update operation.
    ///
    /// If old and new values are identical, no check is performed.
    ///
    /// In immediate mode, checks constraints immediately and returns
    /// an error if any violations occur.
    ///
    /// In deferred mode, queues the check for later execution.
    pub fn check_update(
        &mut self,
        entity_id: Uuid,
        component: &str,
        old_value: &[u8],
        new_value: &[u8],
        txn_id: u64,
    ) -> Result<(), ConstraintEnforcementError> {
        if old_value == new_value {
            return Ok(());
        }

        if self.deferred_mode {
            self.pending_checks.push(PendingConstraintCheck::new(
                entity_id,
                component,
                new_value.to_vec(),
                txn_id,
            ));
            return Ok(());
        }

        self.enforce_constraints(entity_id, component, new_value)
    }

    /// Enforce all pending checks.
    ///
    /// Called at commit time when using deferred mode.
    /// Returns an error if any constraint is violated.
    pub fn enforce_pending(&mut self) -> Result<(), ConstraintEnforcementError> {
        let pending = std::mem::take(&mut self.pending_checks);

        for check in pending {
            self.enforce_constraints(check.entity_id, &check.component, &check.value)?;
        }

        Ok(())
    }

    /// Clear pending checks.
    ///
    /// Called on transaction rollback to discard accumulated checks.
    pub fn clear_pending(&mut self) {
        self.pending_checks.clear();
    }

    /// Get the pending checks (for inspection/debugging).
    pub fn pending_checks(&self) -> &[PendingConstraintCheck] {
        &self.pending_checks
    }

    /// Enforce constraints for a single entity-component-value tuple.
    fn enforce_constraints(
        &self,
        entity_id: Uuid,
        component: &str,
        value: &[u8],
    ) -> Result<(), ConstraintEnforcementError> {
        let result = self
            .constraint_manager
            .check_constraints(component, entity_id, value)
            .map_err(|e| ConstraintEnforcementError::ManagerError(e.to_string()))?;

        if !result.is_valid() {
            return Err(ConstraintEnforcementError::Violation(result.violations));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constraint::{
        ConstraintError, ConstraintFilter, ConstraintId, ConstraintResult, ConstraintStats,
        ConstraintUpdates, CreateConstraintRequest, UniqueConstraint, ValidationResult,
    };
    use std::collections::HashMap;
    use std::sync::RwLock;

    struct MockConstraintManager {
        constraints: RwLock<HashMap<ConstraintId, UniqueConstraint>>,
        validation_result: RwLock<ValidationResult>,
    }

    impl MockConstraintManager {
        fn new() -> Self {
            Self {
                constraints: RwLock::new(HashMap::new()),
                validation_result: RwLock::new(ValidationResult::success()),
            }
        }

        fn set_validation_result(&self, result: ValidationResult) {
            *self.validation_result.write().unwrap() = result;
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
            constraints
                .get(&id)
                .cloned()
                .ok_or(ConstraintError::NotFound(id))
        }

        fn get_constraint_by_name(&self, name: &str) -> ConstraintResult<Option<UniqueConstraint>> {
            let constraints = self.constraints.read().unwrap();
            Ok(constraints.values().find(|c| c.name == name).cloned())
        }

        fn list_constraints(
            &self,
            filter: ConstraintFilter,
        ) -> ConstraintResult<Vec<UniqueConstraint>> {
            let constraints = self.constraints.read().unwrap();
            Ok(constraints
                .values()
                .filter(|c| filter.matches(c))
                .cloned()
                .collect())
        }

        fn get_constraints_for_component(
            &self,
            component: &str,
        ) -> ConstraintResult<Vec<UniqueConstraint>> {
            let constraints = self.constraints.read().unwrap();
            Ok(constraints
                .values()
                .filter(|c| c.component == component)
                .cloned()
                .collect())
        }

        fn update_constraint(
            &self,
            id: ConstraintId,
            updates: ConstraintUpdates,
        ) -> ConstraintResult<UniqueConstraint> {
            let mut constraints = self.constraints.write().unwrap();
            let constraint = constraints
                .get_mut(&id)
                .ok_or(ConstraintError::NotFound(id))?;
            updates.apply(constraint);
            Ok(constraint.clone())
        }

        fn delete_constraint(&self, id: ConstraintId) -> ConstraintResult<()> {
            let mut constraints = self.constraints.write().unwrap();
            constraints
                .remove(&id)
                .ok_or(ConstraintError::NotFound(id))?;
            Ok(())
        }

        fn enable_constraint(&self, id: ConstraintId) -> ConstraintResult<()> {
            let mut constraints = self.constraints.write().unwrap();
            let constraint = constraints
                .get_mut(&id)
                .ok_or(ConstraintError::NotFound(id))?;
            constraint.enable();
            Ok(())
        }

        fn disable_constraint(&self, id: ConstraintId) -> ConstraintResult<()> {
            let mut constraints = self.constraints.write().unwrap();
            let constraint = constraints
                .get_mut(&id)
                .ok_or(ConstraintError::NotFound(id))?;
            constraint.disable();
            Ok(())
        }

        fn validate_value(
            &self,
            _constraint_id: ConstraintId,
            _entity_id: Uuid,
            _key: &[u8],
        ) -> ConstraintResult<ValidationResult> {
            Ok(self.validation_result.read().unwrap().clone())
        }

        fn check_constraints(
            &self,
            _component: &str,
            _entity_id: Uuid,
            _value: &[u8],
        ) -> ConstraintResult<ValidationResult> {
            Ok(self.validation_result.read().unwrap().clone())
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
            self.constraints
                .read()
                .unwrap()
                .values()
                .any(|c| c.name == name)
        }
    }

    #[test]
    fn test_enforcer_new() {
        let manager = Arc::new(MockConstraintManager::new());
        let enforcer = ConstraintEnforcer::new(manager);

        assert!(!enforcer.is_deferred());
        assert_eq!(enforcer.pending_count(), 0);
    }

    #[test]
    fn test_enforcer_with_deferred_mode() {
        let manager = Arc::new(MockConstraintManager::new());
        let enforcer = ConstraintEnforcer::new(manager).with_deferred_mode(true);

        assert!(enforcer.is_deferred());
    }

    #[test]
    fn test_enforcer_check_insert_immediate_success() {
        let manager = Arc::new(MockConstraintManager::new());
        let mut enforcer = ConstraintEnforcer::new(manager);

        let result = enforcer.check_insert(Uuid::new_v4(), "User", b"{}", 1);
        assert!(result.is_ok());
    }

    #[test]
    fn test_enforcer_check_insert_immediate_failure() {
        let manager = Arc::new(MockConstraintManager::new());
        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = super::super::ConstraintViolation::new(&constraint, Uuid::new_v4(), None, vec![]);
        manager.set_validation_result(ValidationResult::failure(vec![violation]));

        let mut enforcer = ConstraintEnforcer::new(manager);

        let result = enforcer.check_insert(Uuid::new_v4(), "User", b"{}", 1);
        assert!(result.is_err());
        assert!(result.unwrap_err().is_violation());
    }

    #[test]
    fn test_enforcer_check_insert_deferred() {
        let manager = Arc::new(MockConstraintManager::new());
        let mut enforcer = ConstraintEnforcer::new(manager).with_deferred_mode(true);

        let result = enforcer.check_insert(Uuid::new_v4(), "User", b"{}", 1);
        assert!(result.is_ok());
        assert_eq!(enforcer.pending_count(), 1);
    }

    #[test]
    fn test_enforcer_check_update_immediate_success() {
        let manager = Arc::new(MockConstraintManager::new());
        let mut enforcer = ConstraintEnforcer::new(manager);

        let result = enforcer.check_update(Uuid::new_v4(), "User", b"{}", b"{}2", 1);
        assert!(result.is_ok());
    }

    #[test]
    fn test_enforcer_check_update_same_value() {
        let manager = Arc::new(MockConstraintManager::new());
        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = super::super::ConstraintViolation::new(&constraint, Uuid::new_v4(), None, vec![]);
        manager.set_validation_result(ValidationResult::failure(vec![violation]));

        let mut enforcer = ConstraintEnforcer::new(manager);

        let result = enforcer.check_update(Uuid::new_v4(), "User", b"{}", b"{}", 1);
        assert!(result.is_ok());
    }

    #[test]
    fn test_enforcer_check_update_deferred() {
        let manager = Arc::new(MockConstraintManager::new());
        let mut enforcer = ConstraintEnforcer::new(manager).with_deferred_mode(true);

        let result = enforcer.check_update(Uuid::new_v4(), "User", b"{}", b"{}2", 1);
        assert!(result.is_ok());
        assert_eq!(enforcer.pending_count(), 1);
    }

    #[test]
    fn test_enforcer_enforce_pending_success() {
        let manager = Arc::new(MockConstraintManager::new());
        let mut enforcer = ConstraintEnforcer::new(manager).with_deferred_mode(true);

        enforcer.check_insert(Uuid::new_v4(), "User", b"{}", 1).unwrap();
        enforcer.check_insert(Uuid::new_v4(), "User", b"{}", 2).unwrap();

        assert_eq!(enforcer.pending_count(), 2);

        let result = enforcer.enforce_pending();
        assert!(result.is_ok());
        assert_eq!(enforcer.pending_count(), 0);
    }

    #[test]
    fn test_enforcer_enforce_pending_failure() {
        let manager = Arc::new(MockConstraintManager::new());
        let mut enforcer = ConstraintEnforcer::new(manager.clone()).with_deferred_mode(true);

        enforcer.check_insert(Uuid::new_v4(), "User", b"{}", 1).unwrap();

        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = super::super::ConstraintViolation::new(&constraint, Uuid::new_v4(), None, vec![]);
        manager.set_validation_result(ValidationResult::failure(vec![violation]));

        let result = enforcer.enforce_pending();
        assert!(result.is_err());
    }

    #[test]
    fn test_enforcer_clear_pending() {
        let manager = Arc::new(MockConstraintManager::new());
        let mut enforcer = ConstraintEnforcer::new(manager).with_deferred_mode(true);

        enforcer.check_insert(Uuid::new_v4(), "User", b"{}", 1).unwrap();
        enforcer.check_insert(Uuid::new_v4(), "User", b"{}", 2).unwrap();

        assert_eq!(enforcer.pending_count(), 2);

        enforcer.clear_pending();
        assert_eq!(enforcer.pending_count(), 0);
    }

    #[test]
    fn test_enforcer_pending_checks() {
        let manager = Arc::new(MockConstraintManager::new());
        let mut enforcer = ConstraintEnforcer::new(manager).with_deferred_mode(true);

        let entity_id = Uuid::new_v4();
        enforcer.check_insert(entity_id, "User", b"{}", 1).unwrap();

        let pending = enforcer.pending_checks();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].entity_id, entity_id);
        assert_eq!(pending[0].component, "User");
    }

    #[test]
    fn test_enforcement_error_display_violation() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = super::super::ConstraintViolation::new(&constraint, Uuid::new_v4(), None, vec![]);
        let err = ConstraintEnforcementError::Violation(vec![violation]);

        let display = format!("{}", err);
        assert!(display.contains("Constraint violation"));
    }

    #[test]
    fn test_enforcement_error_display_manager() {
        let err = ConstraintEnforcementError::ManagerError("test error".to_string());
        let display = format!("{}", err);
        assert!(display.contains("Constraint manager error"));
        assert!(display.contains("test error"));
    }

    #[test]
    fn test_enforcement_error_is_violation() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = super::super::ConstraintViolation::new(&constraint, Uuid::new_v4(), None, vec![]);
        let err = ConstraintEnforcementError::Violation(vec![violation]);

        assert!(err.is_violation());
        assert!(err.violations().is_some());
    }

    #[test]
    fn test_enforcement_error_not_violation() {
        let err = ConstraintEnforcementError::ManagerError("test".to_string());

        assert!(!err.is_violation());
        assert!(err.violations().is_none());
    }

    #[test]
    fn test_pending_constraint_check_new() {
        let entity_id = Uuid::new_v4();
        let check = PendingConstraintCheck::new(entity_id, "User", b"{}".to_vec(), 42);

        assert_eq!(check.entity_id, entity_id);
        assert_eq!(check.component, "User");
        assert_eq!(check.value, b"{}");
        assert_eq!(check.txn_id, 42);
    }
}
