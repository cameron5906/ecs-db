# TICKET-14-012: Constraint Query Integration

## Metadata
- **Sprint:** 14
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-14-006, TICKET-14-007, TICKET-14-011
- **Blocks:** None

## Description
Integrate constraint validation into the query execution pipeline. INSERT and UPDATE queries must automatically validate against applicable constraints before committing changes. The integration should be transparent to query authors while providing clear error messages when constraints are violated. Support for deferred constraint checking (within transaction) should be considered.

## Acceptance Criteria
- [ ] INSERT queries validate against constraints
- [ ] UPDATE queries validate against constraints
- [ ] Clear error messages in query results
- [ ] Support for constraint checking modes
- [ ] Performance optimization for bulk operations
- [ ] Query plan awareness of constraints
- [ ] Deferred constraint checking option

## Technical Details

### Data Structures
```rust
use std::sync::Arc;
use uuid::Uuid;

use crate::constraint::{
    ConstraintError, ConstraintId, ConstraintManager, ConstraintViolation,
    InsertConstraintChecker, UpdateConstraintChecker, ConstraintIndexManager,
    InsertRequest, UpdateRequest, ValidationResult,
};

/// Mode for constraint checking during query execution
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstraintCheckMode {
    /// Check constraints immediately (default)
    Immediate,
    /// Defer constraint checking until transaction commit
    Deferred,
    /// Skip constraint checking (dangerous, for bulk loads)
    Disabled,
}

impl Default for ConstraintCheckMode {
    fn default() -> Self {
        ConstraintCheckMode::Immediate
    }
}

/// Query execution context with constraint support
pub struct ConstraintAwareContext {
    /// Constraint manager
    constraint_manager: Arc<dyn ConstraintManager>,
    /// Index manager
    index_manager: Arc<ConstraintIndexManager>,
    /// Current checking mode
    check_mode: ConstraintCheckMode,
    /// Transaction ID (if in transaction)
    txn_id: Option<u64>,
    /// Deferred checks (when mode is Deferred)
    deferred_checks: Vec<DeferredCheck>,
}

/// A deferred constraint check
#[derive(Debug, Clone)]
pub struct DeferredCheck {
    pub constraint_id: ConstraintId,
    pub entity_id: Uuid,
    pub component: String,
    pub value: Vec<u8>,
    pub operation: DeferredOperation,
}

#[derive(Debug, Clone, Copy)]
pub enum DeferredOperation {
    Insert,
    Update,
}

impl ConstraintAwareContext {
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

    pub fn with_check_mode(mut self, mode: ConstraintCheckMode) -> Self {
        self.check_mode = mode;
        self
    }

    pub fn with_transaction(mut self, txn_id: u64) -> Self {
        self.txn_id = Some(txn_id);
        self
    }

    pub fn check_mode(&self) -> ConstraintCheckMode {
        self.check_mode
    }

    /// Add a deferred check
    pub fn defer_check(&mut self, check: DeferredCheck) {
        self.deferred_checks.push(check);
    }

    /// Execute all deferred checks
    pub fn execute_deferred_checks(&mut self) -> Result<(), ConstraintQueryError> {
        let checks = std::mem::take(&mut self.deferred_checks);

        for check in checks {
            match check.operation {
                DeferredOperation::Insert => {
                    let result = self.constraint_manager.check_constraints(
                        &check.component,
                        check.entity_id,
                        &check.value,
                    )?;

                    if !result.is_valid() {
                        return Err(ConstraintQueryError::ValidationFailed(result.violations));
                    }
                }
                DeferredOperation::Update => {
                    let result = self.constraint_manager.check_constraints(
                        &check.component,
                        check.entity_id,
                        &check.value,
                    )?;

                    if !result.is_valid() {
                        return Err(ConstraintQueryError::ValidationFailed(result.violations));
                    }
                }
            }
        }

        Ok(())
    }

    /// Clear deferred checks (on abort)
    pub fn clear_deferred_checks(&mut self) {
        self.deferred_checks.clear();
    }
}

/// Error from constraint-aware query execution
#[derive(Debug)]
pub enum ConstraintQueryError {
    /// Constraint validation failed
    ValidationFailed(Vec<ConstraintViolation>),
    /// Constraint system error
    ConstraintError(ConstraintError),
    /// Query execution error
    QueryError(String),
}

impl std::fmt::Display for ConstraintQueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConstraintQueryError::ValidationFailed(violations) => {
                write!(f, "Constraint validation failed: {} violation(s)", violations.len())?;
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

impl std::error::Error for ConstraintQueryError {}

impl From<ConstraintError> for ConstraintQueryError {
    fn from(e: ConstraintError) -> Self {
        ConstraintQueryError::ConstraintError(e)
    }
}

/// Hook for INSERT query execution
pub struct InsertConstraintHook<'a> {
    context: &'a mut ConstraintAwareContext,
}

impl<'a> InsertConstraintHook<'a> {
    pub fn new(context: &'a mut ConstraintAwareContext) -> Self {
        Self { context }
    }

    /// Validate before insert
    pub fn before_insert(
        &mut self,
        entity_id: Uuid,
        component: &str,
        value: &[u8],
    ) -> Result<(), ConstraintQueryError> {
        match self.context.check_mode {
            ConstraintCheckMode::Immediate => {
                let result = self.context.constraint_manager.check_constraints(
                    component,
                    entity_id,
                    value,
                )?;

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

    /// Update indices after successful insert
    pub fn after_insert(
        &self,
        entity_id: Uuid,
        component: &str,
        value: &[u8],
    ) -> Result<(), ConstraintQueryError> {
        if self.context.check_mode == ConstraintCheckMode::Disabled {
            return Ok(());
        }

        let constraints = self.context.constraint_manager
            .get_constraints_for_component(component)?;

        let json_value: serde_json::Value = serde_json::from_slice(value)
            .map_err(|e| ConstraintQueryError::QueryError(e.to_string()))?;

        let txn_id = self.context.txn_id.unwrap_or(0);

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            if let Some(extractor) = self.context.index_manager.get_extractor(constraint.id) {
                if let Ok(key) = extractor.extract(&json_value) {
                    if !key.has_null() || constraint.nulls_equal {
                        if let Some(index) = self.context.index_manager.get_index(constraint.id) {
                            index.insert(key, entity_id, txn_id)?;
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

/// Hook for UPDATE query execution
pub struct UpdateConstraintHook<'a> {
    context: &'a mut ConstraintAwareContext,
}

impl<'a> UpdateConstraintHook<'a> {
    pub fn new(context: &'a mut ConstraintAwareContext) -> Self {
        Self { context }
    }

    /// Validate before update
    pub fn before_update(
        &mut self,
        entity_id: Uuid,
        component: &str,
        _old_value: Option<&[u8]>,
        new_value: &[u8],
    ) -> Result<(), ConstraintQueryError> {
        match self.context.check_mode {
            ConstraintCheckMode::Immediate => {
                let result = self.context.constraint_manager.check_constraints(
                    component,
                    entity_id,
                    new_value,
                )?;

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

    /// Update indices after successful update
    pub fn after_update(
        &self,
        entity_id: Uuid,
        component: &str,
        new_value: &[u8],
    ) -> Result<(), ConstraintQueryError> {
        if self.context.check_mode == ConstraintCheckMode::Disabled {
            return Ok(());
        }

        let constraints = self.context.constraint_manager
            .get_constraints_for_component(component)?;

        let json_value: serde_json::Value = serde_json::from_slice(new_value)
            .map_err(|e| ConstraintQueryError::QueryError(e.to_string()))?;

        let txn_id = self.context.txn_id.unwrap_or(0);

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            if let Some(extractor) = self.context.index_manager.get_extractor(constraint.id) {
                if let Ok(key) = extractor.extract(&json_value) {
                    if !key.has_null() || constraint.nulls_equal {
                        if let Some(index) = self.context.index_manager.get_index(constraint.id) {
                            index.update(entity_id, key, txn_id)?;
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

/// Hook for DELETE query execution
pub struct DeleteConstraintHook<'a> {
    context: &'a ConstraintAwareContext,
}

impl<'a> DeleteConstraintHook<'a> {
    pub fn new(context: &'a ConstraintAwareContext) -> Self {
        Self { context }
    }

    /// Update indices after delete
    pub fn after_delete(
        &self,
        entity_id: Uuid,
        component: &str,
    ) -> Result<(), ConstraintQueryError> {
        if self.context.check_mode == ConstraintCheckMode::Disabled {
            return Ok(());
        }

        let constraints = self.context.constraint_manager
            .get_constraints_for_component(component)?;

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            if let Some(index) = self.context.index_manager.get_index(constraint.id) {
                index.remove(entity_id);
            }
        }

        Ok(())
    }
}

/// Query result with constraint violation details
#[derive(Debug)]
pub struct ConstraintAwareQueryResult<T> {
    pub result: Option<T>,
    pub violations: Vec<ConstraintViolation>,
    pub success: bool,
}

impl<T> ConstraintAwareQueryResult<T> {
    pub fn success(result: T) -> Self {
        Self {
            result: Some(result),
            violations: Vec::new(),
            success: true,
        }
    }

    pub fn failure(violations: Vec<ConstraintViolation>) -> Self {
        Self {
            result: None,
            violations,
            success: false,
        }
    }

    pub fn is_success(&self) -> bool {
        self.success
    }

    pub fn into_result(self) -> Result<T, Vec<ConstraintViolation>> {
        if self.success {
            Ok(self.result.unwrap())
        } else {
            Err(self.violations)
        }
    }
}

/// Builder for constraint-aware queries
pub struct ConstraintAwareQueryBuilder {
    check_mode: ConstraintCheckMode,
    txn_id: Option<u64>,
}

impl ConstraintAwareQueryBuilder {
    pub fn new() -> Self {
        Self {
            check_mode: ConstraintCheckMode::Immediate,
            txn_id: None,
        }
    }

    pub fn immediate(mut self) -> Self {
        self.check_mode = ConstraintCheckMode::Immediate;
        self
    }

    pub fn deferred(mut self) -> Self {
        self.check_mode = ConstraintCheckMode::Deferred;
        self
    }

    pub fn disabled(mut self) -> Self {
        self.check_mode = ConstraintCheckMode::Disabled;
        self
    }

    pub fn in_transaction(mut self, txn_id: u64) -> Self {
        self.txn_id = Some(txn_id);
        self
    }

    pub fn build(
        self,
        constraint_manager: Arc<dyn ConstraintManager>,
        index_manager: Arc<ConstraintIndexManager>,
    ) -> ConstraintAwareContext {
        let mut ctx = ConstraintAwareContext::new(constraint_manager, index_manager)
            .with_check_mode(self.check_mode);

        if let Some(txn_id) = self.txn_id {
            ctx = ctx.with_transaction(txn_id);
        }

        ctx
    }
}

impl Default for ConstraintAwareQueryBuilder {
    fn default() -> Self {
        Self::new()
    }
}
```

### Implementation Notes
- Hooks integrate transparently with query execution
- Immediate mode catches violations before commit
- Deferred mode allows complex transactions
- Disabled mode supports bulk loading
- Index updates must succeed after validation
- Consider parallel constraint checking for multiple components
- Error messages include all violation details

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/constraint_integration.rs` | Create | Query constraint integration |
| `ecsdb-query/src/lib.rs` | Modify | Add constraint_integration module |

## Testing Requirements
- [ ] Unit tests for INSERT constraint checking
- [ ] Unit tests for UPDATE constraint checking
- [ ] Unit tests for DELETE index cleanup
- [ ] Unit tests for immediate mode
- [ ] Unit tests for deferred mode
- [ ] Unit tests for disabled mode
- [ ] Integration tests with query executor
- [ ] Performance tests for bulk operations

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
