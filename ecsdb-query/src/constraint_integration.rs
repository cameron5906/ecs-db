//! Constraint integration for query execution.
//!
//! This module provides integration between the query execution pipeline and
//! the constraint validation system. It enables automatic constraint checking
//! during INSERT and UPDATE operations with support for immediate, deferred,
//! and disabled checking modes.
//!
//! # Overview
//!
//! The constraint integration works through hooks that are called at specific
//! points during query execution:
//!
//! - `before_insert` / `after_insert` - For INSERT operations
//! - `before_update` / `after_update` - For UPDATE operations
//! - `after_delete` - For DELETE operations (index cleanup)
//!
//! # Checking Modes
//!
//! Three modes are supported:
//!
//! - `Immediate` - Check constraints immediately (default, safest)
//! - `Deferred` - Defer checking until transaction commit
//! - `Disabled` - Skip constraint checking (for bulk loads)
//!
//! # Example
//!
//! ```ignore
//! use ecsdb_query::constraint_integration::{
//!     ConstraintAwareContext, ConstraintAwareQueryBuilder, ConstraintCheckMode,
//! };
//!
//! // Create a constraint-aware context
//! let ctx = ConstraintAwareQueryBuilder::new()
//!     .immediate()
//!     .in_transaction(txn_id)
//!     .build(constraint_manager, index_manager);
//!
//! // Use hooks for insert
//! let mut hook = InsertConstraintHook::new(&mut ctx);
//! hook.before_insert(entity_id, "User", value)?;
//! // ... perform insert ...
//! hook.after_insert(entity_id, "User", value)?;
//! ```

use std::sync::Arc;

use uuid::Uuid;

use ecsdb_core::constraint::{
    ConstraintError, ConstraintId, ConstraintIndexManager, ConstraintManager, ConstraintViolation,
    UniqueConstraint,
};

/// Mode for constraint checking during query execution.
///
/// Controls when constraint validation occurs during mutations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConstraintCheckMode {
    /// Check constraints immediately (default).
    ///
    /// Violations are detected and reported before the operation completes.
    /// This is the safest mode but may be slower for bulk operations.
    #[default]
    Immediate,

    /// Defer constraint checking until transaction commit.
    ///
    /// Allows complex transactions where intermediate states might violate
    /// constraints but the final state is valid. All deferred checks must
    /// pass before the transaction can commit.
    Deferred,

    /// Skip constraint checking entirely.
    ///
    /// **Warning**: This mode is dangerous and should only be used for
    /// trusted bulk loads where data integrity is guaranteed externally.
    /// Using this mode may leave the database in an inconsistent state.
    Disabled,
}

/// A deferred constraint check to be executed at commit time.
#[derive(Debug, Clone)]
pub struct DeferredCheck {
    /// Constraint being checked.
    pub constraint_id: ConstraintId,
    /// Entity being validated.
    pub entity_id: Uuid,
    /// Component type.
    pub component: String,
    /// Serialized value to check.
    pub value: Vec<u8>,
    /// Type of operation.
    pub operation: DeferredOperation,
}

/// Type of deferred operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeferredOperation {
    /// Insert operation.
    Insert,
    /// Update operation.
    Update,
}

/// Query execution context with constraint support.
///
/// Maintains state for constraint checking during query execution,
/// including the checking mode and any deferred checks.
pub struct ConstraintAwareContext {
    /// Constraint manager for validation.
    constraint_manager: Arc<dyn ConstraintManager>,
    /// Index manager for index operations.
    index_manager: Arc<ConstraintIndexManager>,
    /// Current checking mode.
    check_mode: ConstraintCheckMode,
    /// Transaction ID (if in transaction).
    txn_id: Option<u64>,
    /// Deferred checks (when mode is Deferred).
    deferred_checks: Vec<DeferredCheck>,
}

impl ConstraintAwareContext {
    /// Create a new constraint-aware context.
    pub fn new(
        constraint_manager: Arc<dyn ConstraintManager>,
        index_manager: Arc<ConstraintIndexManager>,
    ) -> Self {
        Self {
            constraint_manager,
            index_manager,
            check_mode: ConstraintCheckMode::Immediate,
            txn_id: None,
            deferred_checks: Vec::new(),
        }
    }

    /// Set the constraint checking mode.
    pub fn with_check_mode(mut self, mode: ConstraintCheckMode) -> Self {
        self.check_mode = mode;
        self
    }

    /// Set the transaction ID.
    pub fn with_transaction(mut self, txn_id: u64) -> Self {
        self.txn_id = Some(txn_id);
        self
    }

    /// Get the current checking mode.
    pub fn check_mode(&self) -> ConstraintCheckMode {
        self.check_mode
    }

    /// Get the transaction ID if in a transaction.
    pub fn txn_id(&self) -> Option<u64> {
        self.txn_id
    }

    /// Add a deferred check.
    pub fn defer_check(&mut self, check: DeferredCheck) {
        self.deferred_checks.push(check);
    }

    /// Get the number of pending deferred checks.
    pub fn deferred_check_count(&self) -> usize {
        self.deferred_checks.len()
    }

    /// Execute all deferred checks.
    ///
    /// Called at transaction commit time when using deferred mode.
    /// Returns an error if any constraint is violated.
    pub fn execute_deferred_checks(&mut self) -> Result<(), ConstraintQueryError> {
        let checks = std::mem::take(&mut self.deferred_checks);

        for check in checks {
            let result = self
                .constraint_manager
                .check_constraints(&check.component, check.entity_id, &check.value)
                .map_err(ConstraintQueryError::from)?;

            if !result.is_valid() {
                return Err(ConstraintQueryError::ValidationFailed(result.violations));
            }
        }

        Ok(())
    }

    /// Clear deferred checks (on abort).
    ///
    /// Called when a transaction is aborted to discard pending checks.
    pub fn clear_deferred_checks(&mut self) {
        self.deferred_checks.clear();
    }

    /// Get the constraint manager.
    pub fn constraint_manager(&self) -> &Arc<dyn ConstraintManager> {
        &self.constraint_manager
    }

    /// Get the index manager.
    pub fn index_manager(&self) -> &Arc<ConstraintIndexManager> {
        &self.index_manager
    }
}

/// Error from constraint-aware query execution.
#[derive(Debug)]
pub enum ConstraintQueryError {
    /// Constraint validation failed with one or more violations.
    ValidationFailed(Vec<ConstraintViolation>),
    /// Constraint system error.
    ConstraintError(ConstraintError),
    /// Query execution error.
    QueryError(String),
}

impl std::fmt::Display for ConstraintQueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConstraintQueryError::ValidationFailed(violations) => {
                write!(
                    f,
                    "Constraint validation failed: {} violation(s)",
                    violations.len()
                )?;
                for v in violations {
                    write!(f, "\n  - {}", v.message)?;
                }
                Ok(())
            }
            ConstraintQueryError::ConstraintError(e) => write!(f, "Constraint error: {}", e),
            ConstraintQueryError::QueryError(e) => write!(f, "Query error: {}", e),
        }
    }
}

impl std::error::Error for ConstraintQueryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConstraintQueryError::ConstraintError(e) => Some(e),
            _ => None,
        }
    }
}

impl From<ConstraintError> for ConstraintQueryError {
    fn from(e: ConstraintError) -> Self {
        ConstraintQueryError::ConstraintError(e)
    }
}

/// Hook for INSERT query execution.
///
/// Provides constraint validation and index updates for insert operations.
pub struct InsertConstraintHook<'a> {
    context: &'a mut ConstraintAwareContext,
}

impl<'a> InsertConstraintHook<'a> {
    /// Create a new insert hook.
    pub fn new(context: &'a mut ConstraintAwareContext) -> Self {
        Self { context }
    }

    /// Validate before insert.
    ///
    /// In immediate mode, checks constraints and returns an error if violated.
    /// In deferred mode, queues the check for later.
    /// In disabled mode, does nothing.
    pub fn before_insert(
        &mut self,
        entity_id: Uuid,
        component: &str,
        value: &[u8],
    ) -> Result<(), ConstraintQueryError> {
        match self.context.check_mode {
            ConstraintCheckMode::Immediate => {
                let result = self
                    .context
                    .constraint_manager
                    .check_constraints(component, entity_id, value)
                    .map_err(ConstraintQueryError::from)?;

                if !result.is_valid() {
                    return Err(ConstraintQueryError::ValidationFailed(result.violations));
                }
            }
            ConstraintCheckMode::Deferred => {
                self.context.defer_check(DeferredCheck {
                    constraint_id: ConstraintId::new(),
                    entity_id,
                    component: component.to_string(),
                    value: value.to_vec(),
                    operation: DeferredOperation::Insert,
                });
            }
            ConstraintCheckMode::Disabled => {}
        }

        Ok(())
    }

    /// Update indices after successful insert.
    ///
    /// Should be called after the insert is committed to update constraint indices.
    pub fn after_insert(
        &self,
        entity_id: Uuid,
        component: &str,
        value: &[u8],
    ) -> Result<(), ConstraintQueryError> {
        if self.context.check_mode == ConstraintCheckMode::Disabled {
            return Ok(());
        }

        let constraints = self
            .context
            .constraint_manager
            .get_constraints_for_component(component)
            .map_err(ConstraintQueryError::from)?;

        let json_value: serde_json::Value = serde_json::from_slice(value)
            .map_err(|e| ConstraintQueryError::QueryError(e.to_string()))?;

        let txn_id = self.context.txn_id.unwrap_or(0);

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            self.update_index_for_constraint(constraint, entity_id, &json_value, txn_id)?;
        }

        Ok(())
    }

    /// Helper to update index for a single constraint.
    fn update_index_for_constraint(
        &self,
        constraint: &UniqueConstraint,
        entity_id: Uuid,
        json_value: &serde_json::Value,
        txn_id: u64,
    ) -> Result<(), ConstraintQueryError> {
        if let Some(extractor) = self.context.index_manager.get_extractor(constraint.id) {
            if let Ok(key) = extractor.extract(json_value) {
                if !key.has_null() || constraint.nulls_equal {
                    if let Some(index) = self.context.index_manager.get_index(constraint.id) {
                        index
                            .insert(key, entity_id, txn_id)
                            .map_err(ConstraintQueryError::from)?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Hook for UPDATE query execution.
///
/// Provides constraint validation and index updates for update operations.
pub struct UpdateConstraintHook<'a> {
    context: &'a mut ConstraintAwareContext,
}

impl<'a> UpdateConstraintHook<'a> {
    /// Create a new update hook.
    pub fn new(context: &'a mut ConstraintAwareContext) -> Self {
        Self { context }
    }

    /// Validate before update.
    ///
    /// In immediate mode, checks constraints and returns an error if violated.
    /// In deferred mode, queues the check for later.
    /// In disabled mode, does nothing.
    pub fn before_update(
        &mut self,
        entity_id: Uuid,
        component: &str,
        _old_value: Option<&[u8]>,
        new_value: &[u8],
    ) -> Result<(), ConstraintQueryError> {
        match self.context.check_mode {
            ConstraintCheckMode::Immediate => {
                let result = self
                    .context
                    .constraint_manager
                    .check_constraints(component, entity_id, new_value)
                    .map_err(ConstraintQueryError::from)?;

                if !result.is_valid() {
                    return Err(ConstraintQueryError::ValidationFailed(result.violations));
                }
            }
            ConstraintCheckMode::Deferred => {
                self.context.defer_check(DeferredCheck {
                    constraint_id: ConstraintId::new(),
                    entity_id,
                    component: component.to_string(),
                    value: new_value.to_vec(),
                    operation: DeferredOperation::Update,
                });
            }
            ConstraintCheckMode::Disabled => {}
        }

        Ok(())
    }

    /// Update indices after successful update.
    ///
    /// Should be called after the update is committed to update constraint indices.
    pub fn after_update(
        &self,
        entity_id: Uuid,
        component: &str,
        new_value: &[u8],
    ) -> Result<(), ConstraintQueryError> {
        if self.context.check_mode == ConstraintCheckMode::Disabled {
            return Ok(());
        }

        let constraints = self
            .context
            .constraint_manager
            .get_constraints_for_component(component)
            .map_err(ConstraintQueryError::from)?;

        let json_value: serde_json::Value = serde_json::from_slice(new_value)
            .map_err(|e| ConstraintQueryError::QueryError(e.to_string()))?;

        let txn_id = self.context.txn_id.unwrap_or(0);

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            self.update_index_for_constraint(constraint, entity_id, &json_value, txn_id)?;
        }

        Ok(())
    }

    /// Helper to update index for a single constraint.
    fn update_index_for_constraint(
        &self,
        constraint: &UniqueConstraint,
        entity_id: Uuid,
        json_value: &serde_json::Value,
        txn_id: u64,
    ) -> Result<(), ConstraintQueryError> {
        if let Some(extractor) = self.context.index_manager.get_extractor(constraint.id) {
            if let Ok(key) = extractor.extract(json_value) {
                if !key.has_null() || constraint.nulls_equal {
                    if let Some(index) = self.context.index_manager.get_index(constraint.id) {
                        index
                            .update(entity_id, key, txn_id)
                            .map_err(ConstraintQueryError::from)?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Hook for DELETE query execution.
///
/// Provides index cleanup for delete operations.
pub struct DeleteConstraintHook<'a> {
    context: &'a ConstraintAwareContext,
}

impl<'a> DeleteConstraintHook<'a> {
    /// Create a new delete hook.
    pub fn new(context: &'a ConstraintAwareContext) -> Self {
        Self { context }
    }

    /// Update indices after delete.
    ///
    /// Removes the entity from all constraint indices for the component.
    pub fn after_delete(
        &self,
        entity_id: Uuid,
        component: &str,
    ) -> Result<(), ConstraintQueryError> {
        if self.context.check_mode == ConstraintCheckMode::Disabled {
            return Ok(());
        }

        let constraints = self
            .context
            .constraint_manager
            .get_constraints_for_component(component)
            .map_err(ConstraintQueryError::from)?;

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            if let Some(index) = self.context.index_manager.get_index(constraint.id) {
                index.remove(entity_id);
            }
        }

        Ok(())
    }
}

/// Query result with constraint violation details.
///
/// Generic wrapper for query results that may have constraint violations.
#[derive(Debug)]
pub struct ConstraintAwareQueryResult<T> {
    /// The result value (if successful).
    pub result: Option<T>,
    /// Constraint violations (if any).
    pub violations: Vec<ConstraintViolation>,
    /// Whether the operation succeeded.
    pub success: bool,
}

impl<T> ConstraintAwareQueryResult<T> {
    /// Create a successful result.
    pub fn success(result: T) -> Self {
        Self {
            result: Some(result),
            violations: Vec::new(),
            success: true,
        }
    }

    /// Create a failed result with violations.
    pub fn failure(violations: Vec<ConstraintViolation>) -> Self {
        Self {
            result: None,
            violations,
            success: false,
        }
    }

    /// Check if the operation succeeded.
    pub fn is_success(&self) -> bool {
        self.success
    }

    /// Convert to a standard Result.
    pub fn into_result(self) -> Result<T, Vec<ConstraintViolation>> {
        if self.success {
            Ok(self.result.unwrap())
        } else {
            Err(self.violations)
        }
    }

    /// Map the success value.
    pub fn map<U, F: FnOnce(T) -> U>(self, f: F) -> ConstraintAwareQueryResult<U> {
        ConstraintAwareQueryResult {
            result: self.result.map(f),
            violations: self.violations,
            success: self.success,
        }
    }
}

impl<T> Default for ConstraintAwareQueryResult<T> {
    fn default() -> Self {
        Self {
            result: None,
            violations: Vec::new(),
            success: false,
        }
    }
}

/// Builder for constraint-aware queries.
///
/// Provides a fluent API for configuring constraint-aware query execution.
#[derive(Debug, Clone, Default)]
pub struct ConstraintAwareQueryBuilder {
    check_mode: ConstraintCheckMode,
    txn_id: Option<u64>,
}

impl ConstraintAwareQueryBuilder {
    /// Create a new builder with default settings.
    pub fn new() -> Self {
        Self {
            check_mode: ConstraintCheckMode::Immediate,
            txn_id: None,
        }
    }

    /// Set immediate constraint checking mode.
    pub fn immediate(mut self) -> Self {
        self.check_mode = ConstraintCheckMode::Immediate;
        self
    }

    /// Set deferred constraint checking mode.
    pub fn deferred(mut self) -> Self {
        self.check_mode = ConstraintCheckMode::Deferred;
        self
    }

    /// Disable constraint checking.
    ///
    /// **Warning**: This is dangerous and should only be used for
    /// trusted bulk loads.
    pub fn disabled(mut self) -> Self {
        self.check_mode = ConstraintCheckMode::Disabled;
        self
    }

    /// Set the transaction ID.
    pub fn in_transaction(mut self, txn_id: u64) -> Self {
        self.txn_id = Some(txn_id);
        self
    }

    /// Get the configured check mode.
    pub fn check_mode(&self) -> ConstraintCheckMode {
        self.check_mode
    }

    /// Get the configured transaction ID.
    pub fn txn_id(&self) -> Option<u64> {
        self.txn_id
    }

    /// Build the constraint-aware context.
    pub fn build(
        self,
        constraint_manager: Arc<dyn ConstraintManager>,
        index_manager: Arc<ConstraintIndexManager>,
    ) -> ConstraintAwareContext {
        let mut ctx =
            ConstraintAwareContext::new(constraint_manager, index_manager).with_check_mode(self.check_mode);

        if let Some(txn_id) = self.txn_id {
            ctx = ctx.with_transaction(txn_id);
        }

        ctx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecsdb_core::constraint::{
        ConstraintFilter, ConstraintResult, ConstraintStats, ConstraintUpdates,
        CreateConstraintRequest, UniqueConstraint, ValidationResult,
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

        fn with_constraint(self, constraint: UniqueConstraint) -> Self {
            self.constraints
                .write()
                .unwrap()
                .insert(constraint.id, constraint);
            self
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
    fn test_constraint_check_mode_default() {
        let mode = ConstraintCheckMode::default();
        assert_eq!(mode, ConstraintCheckMode::Immediate);
    }

    #[test]
    fn test_constraint_check_mode_equality() {
        assert_eq!(ConstraintCheckMode::Immediate, ConstraintCheckMode::Immediate);
        assert_eq!(ConstraintCheckMode::Deferred, ConstraintCheckMode::Deferred);
        assert_eq!(ConstraintCheckMode::Disabled, ConstraintCheckMode::Disabled);
        assert_ne!(ConstraintCheckMode::Immediate, ConstraintCheckMode::Deferred);
    }

    #[test]
    fn test_deferred_check_creation() {
        let check = DeferredCheck {
            constraint_id: ConstraintId::new(),
            entity_id: Uuid::new_v4(),
            component: "User".to_string(),
            value: b"test".to_vec(),
            operation: DeferredOperation::Insert,
        };

        assert_eq!(check.component, "User");
        assert_eq!(check.operation, DeferredOperation::Insert);
    }

    #[test]
    fn test_deferred_operation_equality() {
        assert_eq!(DeferredOperation::Insert, DeferredOperation::Insert);
        assert_eq!(DeferredOperation::Update, DeferredOperation::Update);
        assert_ne!(DeferredOperation::Insert, DeferredOperation::Update);
    }

    #[test]
    fn test_constraint_aware_context_new() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let ctx = ConstraintAwareContext::new(manager, index_manager);

        assert_eq!(ctx.check_mode(), ConstraintCheckMode::Immediate);
        assert!(ctx.txn_id().is_none());
        assert_eq!(ctx.deferred_check_count(), 0);
    }

    #[test]
    fn test_constraint_aware_context_with_check_mode() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let ctx = ConstraintAwareContext::new(manager, index_manager)
            .with_check_mode(ConstraintCheckMode::Deferred);

        assert_eq!(ctx.check_mode(), ConstraintCheckMode::Deferred);
    }

    #[test]
    fn test_constraint_aware_context_with_transaction() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let ctx = ConstraintAwareContext::new(manager, index_manager).with_transaction(42);

        assert_eq!(ctx.txn_id(), Some(42));
    }

    #[test]
    fn test_constraint_aware_context_defer_check() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let mut ctx = ConstraintAwareContext::new(manager, index_manager);

        ctx.defer_check(DeferredCheck {
            constraint_id: ConstraintId::new(),
            entity_id: Uuid::new_v4(),
            component: "User".to_string(),
            value: vec![],
            operation: DeferredOperation::Insert,
        });

        assert_eq!(ctx.deferred_check_count(), 1);
    }

    #[test]
    fn test_constraint_aware_context_clear_deferred_checks() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let mut ctx = ConstraintAwareContext::new(manager, index_manager);

        ctx.defer_check(DeferredCheck {
            constraint_id: ConstraintId::new(),
            entity_id: Uuid::new_v4(),
            component: "User".to_string(),
            value: vec![],
            operation: DeferredOperation::Insert,
        });

        ctx.clear_deferred_checks();

        assert_eq!(ctx.deferred_check_count(), 0);
    }

    #[test]
    fn test_constraint_aware_context_execute_deferred_checks_success() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let mut ctx = ConstraintAwareContext::new(manager, index_manager);

        ctx.defer_check(DeferredCheck {
            constraint_id: ConstraintId::new(),
            entity_id: Uuid::new_v4(),
            component: "User".to_string(),
            value: b"{}".to_vec(),
            operation: DeferredOperation::Insert,
        });

        let result = ctx.execute_deferred_checks();
        assert!(result.is_ok());
        assert_eq!(ctx.deferred_check_count(), 0);
    }

    #[test]
    fn test_constraint_aware_context_execute_deferred_checks_failure() {
        let manager = Arc::new(MockConstraintManager::new());
        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = ConstraintViolation::new(&constraint, Uuid::new_v4(), None, vec![]);
        manager.set_validation_result(ValidationResult::failure(vec![violation]));

        let index_manager = Arc::new(ConstraintIndexManager::new());

        let mut ctx = ConstraintAwareContext::new(manager, index_manager);

        ctx.defer_check(DeferredCheck {
            constraint_id: ConstraintId::new(),
            entity_id: Uuid::new_v4(),
            component: "User".to_string(),
            value: b"{}".to_vec(),
            operation: DeferredOperation::Insert,
        });

        let result = ctx.execute_deferred_checks();
        assert!(result.is_err());
        assert!(matches!(
            result,
            Err(ConstraintQueryError::ValidationFailed(_))
        ));
    }

    #[test]
    fn test_constraint_query_error_display() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = ConstraintViolation::new(&constraint, Uuid::new_v4(), None, vec![]);
        let err = ConstraintQueryError::ValidationFailed(vec![violation]);

        let display = format!("{}", err);
        assert!(display.contains("Constraint validation failed"));
        assert!(display.contains("1 violation"));
    }

    #[test]
    fn test_constraint_query_error_constraint_error() {
        let err = ConstraintQueryError::ConstraintError(ConstraintError::EmptyFields);
        let display = format!("{}", err);
        assert!(display.contains("Constraint error"));
    }

    #[test]
    fn test_constraint_query_error_query_error() {
        let err = ConstraintQueryError::QueryError("invalid JSON".to_string());
        let display = format!("{}", err);
        assert!(display.contains("Query error"));
        assert!(display.contains("invalid JSON"));
    }

    #[test]
    fn test_constraint_query_error_from_constraint_error() {
        let err: ConstraintQueryError = ConstraintError::EmptyFields.into();
        assert!(matches!(err, ConstraintQueryError::ConstraintError(_)));
    }

    #[test]
    fn test_insert_hook_before_insert_immediate_success() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let mut ctx = ConstraintAwareContext::new(manager, index_manager);
        let mut hook = InsertConstraintHook::new(&mut ctx);

        let result = hook.before_insert(Uuid::new_v4(), "User", b"{}");
        assert!(result.is_ok());
    }

    #[test]
    fn test_insert_hook_before_insert_immediate_failure() {
        let manager = Arc::new(MockConstraintManager::new());
        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = ConstraintViolation::new(&constraint, Uuid::new_v4(), None, vec![]);
        manager.set_validation_result(ValidationResult::failure(vec![violation]));

        let index_manager = Arc::new(ConstraintIndexManager::new());

        let mut ctx = ConstraintAwareContext::new(manager, index_manager);
        let mut hook = InsertConstraintHook::new(&mut ctx);

        let result = hook.before_insert(Uuid::new_v4(), "User", b"{}");
        assert!(result.is_err());
    }

    #[test]
    fn test_insert_hook_before_insert_deferred() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let mut ctx = ConstraintAwareContext::new(manager, index_manager)
            .with_check_mode(ConstraintCheckMode::Deferred);
        let mut hook = InsertConstraintHook::new(&mut ctx);

        let result = hook.before_insert(Uuid::new_v4(), "User", b"{}");
        assert!(result.is_ok());
        assert_eq!(ctx.deferred_check_count(), 1);
    }

    #[test]
    fn test_insert_hook_before_insert_disabled() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let mut ctx = ConstraintAwareContext::new(manager, index_manager)
            .with_check_mode(ConstraintCheckMode::Disabled);
        let mut hook = InsertConstraintHook::new(&mut ctx);

        let result = hook.before_insert(Uuid::new_v4(), "User", b"{}");
        assert!(result.is_ok());
        assert_eq!(ctx.deferred_check_count(), 0);
    }

    #[test]
    fn test_insert_hook_after_insert_disabled() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let mut ctx = ConstraintAwareContext::new(manager, index_manager)
            .with_check_mode(ConstraintCheckMode::Disabled);
        let hook = InsertConstraintHook::new(&mut ctx);

        let result = hook.after_insert(Uuid::new_v4(), "User", b"{}");
        assert!(result.is_ok());
    }

    #[test]
    fn test_insert_hook_after_insert_with_constraint() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let manager = Arc::new(MockConstraintManager::new().with_constraint(constraint.clone()));
        let index_manager = Arc::new(ConstraintIndexManager::new());
        index_manager.create_index(&constraint);

        let mut ctx = ConstraintAwareContext::new(manager, index_manager);
        let hook = InsertConstraintHook::new(&mut ctx);

        let entity_id = Uuid::new_v4();
        let value = br#"{"email": "test@example.com"}"#;

        let result = hook.after_insert(entity_id, "User", value);
        assert!(result.is_ok());
    }

    #[test]
    fn test_update_hook_before_update_immediate_success() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let mut ctx = ConstraintAwareContext::new(manager, index_manager);
        let mut hook = UpdateConstraintHook::new(&mut ctx);

        let result = hook.before_update(Uuid::new_v4(), "User", None, b"{}");
        assert!(result.is_ok());
    }

    #[test]
    fn test_update_hook_before_update_immediate_failure() {
        let manager = Arc::new(MockConstraintManager::new());
        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = ConstraintViolation::new(&constraint, Uuid::new_v4(), None, vec![]);
        manager.set_validation_result(ValidationResult::failure(vec![violation]));

        let index_manager = Arc::new(ConstraintIndexManager::new());

        let mut ctx = ConstraintAwareContext::new(manager, index_manager);
        let mut hook = UpdateConstraintHook::new(&mut ctx);

        let result = hook.before_update(Uuid::new_v4(), "User", None, b"{}");
        assert!(result.is_err());
    }

    #[test]
    fn test_update_hook_before_update_deferred() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let mut ctx = ConstraintAwareContext::new(manager, index_manager)
            .with_check_mode(ConstraintCheckMode::Deferred);
        let mut hook = UpdateConstraintHook::new(&mut ctx);

        let result = hook.before_update(Uuid::new_v4(), "User", None, b"{}");
        assert!(result.is_ok());
        assert_eq!(ctx.deferred_check_count(), 1);
    }

    #[test]
    fn test_update_hook_after_update_disabled() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let mut ctx = ConstraintAwareContext::new(manager, index_manager)
            .with_check_mode(ConstraintCheckMode::Disabled);
        let hook = UpdateConstraintHook::new(&mut ctx);

        let result = hook.after_update(Uuid::new_v4(), "User", b"{}");
        assert!(result.is_ok());
    }

    #[test]
    fn test_delete_hook_after_delete_disabled() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let ctx = ConstraintAwareContext::new(manager, index_manager)
            .with_check_mode(ConstraintCheckMode::Disabled);
        let hook = DeleteConstraintHook::new(&ctx);

        let result = hook.after_delete(Uuid::new_v4(), "User");
        assert!(result.is_ok());
    }

    #[test]
    fn test_delete_hook_after_delete_with_constraint() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let manager = Arc::new(MockConstraintManager::new().with_constraint(constraint.clone()));
        let index_manager = Arc::new(ConstraintIndexManager::new());
        let index = index_manager.create_index(&constraint);

        let entity_id = Uuid::new_v4();
        let key = ecsdb_core::constraint::ExtractedKey::new(b"test@example.com".to_vec(), false);
        index.insert(key, entity_id, 1).unwrap();

        let ctx = ConstraintAwareContext::new(manager, index_manager.clone());
        let hook = DeleteConstraintHook::new(&ctx);

        let result = hook.after_delete(entity_id, "User");
        assert!(result.is_ok());

        assert!(!index.contains_entity(entity_id));
    }

    #[test]
    fn test_constraint_aware_query_result_success() {
        let result = ConstraintAwareQueryResult::success(42);

        assert!(result.is_success());
        assert_eq!(result.result, Some(42));
        assert!(result.violations.is_empty());
    }

    #[test]
    fn test_constraint_aware_query_result_failure() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = ConstraintViolation::new(&constraint, Uuid::new_v4(), None, vec![]);
        let result: ConstraintAwareQueryResult<i32> =
            ConstraintAwareQueryResult::failure(vec![violation]);

        assert!(!result.is_success());
        assert!(result.result.is_none());
        assert_eq!(result.violations.len(), 1);
    }

    #[test]
    fn test_constraint_aware_query_result_into_result_success() {
        let result = ConstraintAwareQueryResult::success(42);
        let r = result.into_result();

        assert!(r.is_ok());
        assert_eq!(r.unwrap(), 42);
    }

    #[test]
    fn test_constraint_aware_query_result_into_result_failure() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let violation = ConstraintViolation::new(&constraint, Uuid::new_v4(), None, vec![]);
        let result: ConstraintAwareQueryResult<i32> =
            ConstraintAwareQueryResult::failure(vec![violation]);
        let r = result.into_result();

        assert!(r.is_err());
        assert_eq!(r.unwrap_err().len(), 1);
    }

    #[test]
    fn test_constraint_aware_query_result_map() {
        let result = ConstraintAwareQueryResult::success(42);
        let mapped = result.map(|x| x * 2);

        assert!(mapped.is_success());
        assert_eq!(mapped.result, Some(84));
    }

    #[test]
    fn test_constraint_aware_query_result_default() {
        let result: ConstraintAwareQueryResult<i32> = ConstraintAwareQueryResult::default();

        assert!(!result.is_success());
        assert!(result.result.is_none());
    }

    #[test]
    fn test_constraint_aware_query_builder_new() {
        let builder = ConstraintAwareQueryBuilder::new();

        assert_eq!(builder.check_mode(), ConstraintCheckMode::Immediate);
        assert!(builder.txn_id().is_none());
    }

    #[test]
    fn test_constraint_aware_query_builder_immediate() {
        let builder = ConstraintAwareQueryBuilder::new().deferred().immediate();

        assert_eq!(builder.check_mode(), ConstraintCheckMode::Immediate);
    }

    #[test]
    fn test_constraint_aware_query_builder_deferred() {
        let builder = ConstraintAwareQueryBuilder::new().deferred();

        assert_eq!(builder.check_mode(), ConstraintCheckMode::Deferred);
    }

    #[test]
    fn test_constraint_aware_query_builder_disabled() {
        let builder = ConstraintAwareQueryBuilder::new().disabled();

        assert_eq!(builder.check_mode(), ConstraintCheckMode::Disabled);
    }

    #[test]
    fn test_constraint_aware_query_builder_in_transaction() {
        let builder = ConstraintAwareQueryBuilder::new().in_transaction(42);

        assert_eq!(builder.txn_id(), Some(42));
    }

    #[test]
    fn test_constraint_aware_query_builder_build() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let ctx = ConstraintAwareQueryBuilder::new()
            .deferred()
            .in_transaction(42)
            .build(manager, index_manager);

        assert_eq!(ctx.check_mode(), ConstraintCheckMode::Deferred);
        assert_eq!(ctx.txn_id(), Some(42));
    }

    #[test]
    fn test_constraint_aware_query_builder_default() {
        let builder = ConstraintAwareQueryBuilder::default();

        assert_eq!(builder.check_mode(), ConstraintCheckMode::Immediate);
    }
}
