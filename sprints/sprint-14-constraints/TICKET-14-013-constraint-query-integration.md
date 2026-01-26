# TICKET-14-013: Constraint-Query Integration

## Metadata
- **Sprint:** 14
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-14-011, Sprint 09 (Query Planner), Sprint 10 (Query Executor)
- **Blocks:** Sprint 15 (gRPC Server)

## Description
Integrate the Constraint Manager with the Query execution pipeline to enforce unique constraints during insert and update operations, and to optimize queries using constraint indices. This bridges the constraint system with the query and mutation paths.

## Acceptance Criteria
- [ ] Enforce unique constraints on INSERT operations
- [ ] Enforce unique constraints on UPDATE operations
- [ ] Use constraint indices for equality lookups
- [ ] Report constraint violations with clear messages
- [ ] Support deferred constraint checking
- [ ] Integrate with transaction rollback on violation
- [ ] Query optimization using unique constraint knowledge

## Technical Details

### Constraint Enforcement Layer
```rust
use crate::constraint::{ConstraintManager, ConstraintViolation, ValidationResult};
use crate::mutation::{MutationPlan, MutationResult, MutationError};
use crate::txn::{TransactionHandle, TransactionId};
use std::sync::Arc;
use uuid::Uuid;

/// Enforces constraints during mutations
pub struct ConstraintEnforcer {
    constraint_manager: Arc<dyn ConstraintManager>,
    /// Whether to check constraints immediately or defer to commit
    deferred_mode: bool,
    /// Pending checks for deferred mode
    pending_checks: Vec<PendingConstraintCheck>,
}

#[derive(Debug, Clone)]
struct PendingConstraintCheck {
    entity_id: Uuid,
    component: String,
    value: Vec<u8>,
    txn_id: TransactionId,
}

impl ConstraintEnforcer {
    pub fn new(constraint_manager: Arc<dyn ConstraintManager>) -> Self {
        Self {
            constraint_manager,
            deferred_mode: false,
            pending_checks: Vec::new(),
        }
    }

    pub fn with_deferred_mode(mut self, deferred: bool) -> Self {
        self.deferred_mode = deferred;
        self
    }

    /// Check constraints for an insert operation
    pub fn check_insert(
        &mut self,
        entity_id: Uuid,
        component: &str,
        value: &[u8],
        txn_id: TransactionId,
    ) -> Result<(), ConstraintEnforcementError> {
        if self.deferred_mode {
            self.pending_checks.push(PendingConstraintCheck {
                entity_id,
                component: component.to_string(),
                value: value.to_vec(),
                txn_id,
            });
            return Ok(());
        }

        self.enforce_constraints(entity_id, component, value)
    }

    /// Check constraints for an update operation
    pub fn check_update(
        &mut self,
        entity_id: Uuid,
        component: &str,
        old_value: &[u8],
        new_value: &[u8],
        txn_id: TransactionId,
    ) -> Result<(), ConstraintEnforcementError> {
        if old_value == new_value {
            return Ok(());
        }

        if self.deferred_mode {
            self.pending_checks.push(PendingConstraintCheck {
                entity_id,
                component: component.to_string(),
                value: new_value.to_vec(),
                txn_id,
            });
            return Ok(());
        }

        self.enforce_constraints(entity_id, component, new_value)
    }

    /// Enforce all pending checks (called at commit time)
    pub fn enforce_pending(&mut self) -> Result<(), ConstraintEnforcementError> {
        let pending = std::mem::take(&mut self.pending_checks);

        for check in pending {
            self.enforce_constraints(check.entity_id, &check.component, &check.value)?;
        }

        Ok(())
    }

    /// Clear pending checks (called on rollback)
    pub fn clear_pending(&mut self) {
        self.pending_checks.clear();
    }

    fn enforce_constraints(
        &self,
        entity_id: Uuid,
        component: &str,
        value: &[u8],
    ) -> Result<(), ConstraintEnforcementError> {
        let result = self.constraint_manager
            .check_constraints(component, entity_id, value)
            .map_err(|e| ConstraintEnforcementError::ManagerError(e.to_string()))?;

        if !result.is_valid() {
            return Err(ConstraintEnforcementError::Violation(result.violations));
        }

        Ok(())
    }
}

#[derive(Debug)]
pub enum ConstraintEnforcementError {
    Violation(Vec<ConstraintViolation>),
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
```

### Mutation Executor Integration
```rust
use crate::mutation::{MutationExecutor, MutationPlan, InsertPlan, UpdatePlan};

/// Mutation executor with constraint checking
pub struct ConstrainedMutationExecutor {
    inner: Arc<dyn MutationExecutor>,
    enforcer: ConstraintEnforcer,
}

impl ConstrainedMutationExecutor {
    pub fn new(
        inner: Arc<dyn MutationExecutor>,
        constraint_manager: Arc<dyn ConstraintManager>,
    ) -> Self {
        Self {
            inner,
            enforcer: ConstraintEnforcer::new(constraint_manager),
        }
    }

    pub fn execute_insert(
        &mut self,
        plan: &InsertPlan,
        txn: &TransactionHandle,
    ) -> Result<MutationResult, MutationError> {
        for (component, value) in &plan.components {
            self.enforcer.check_insert(
                plan.entity_id,
                component,
                value,
                txn.id(),
            ).map_err(|e| MutationError::ConstraintViolation(e.to_string()))?;
        }

        self.inner.execute_insert(plan, txn)
    }

    pub fn execute_update(
        &mut self,
        plan: &UpdatePlan,
        txn: &TransactionHandle,
    ) -> Result<MutationResult, MutationError> {
        for (component, (old_value, new_value)) in &plan.component_changes {
            self.enforcer.check_update(
                plan.entity_id,
                component,
                old_value,
                new_value,
                txn.id(),
            ).map_err(|e| MutationError::ConstraintViolation(e.to_string()))?;
        }

        self.inner.execute_update(plan, txn)
    }
}

impl MutationExecutor for ConstrainedMutationExecutor {
    fn execute(
        &mut self,
        plan: &MutationPlan,
        txn: &TransactionHandle,
    ) -> Result<MutationResult, MutationError> {
        match plan {
            MutationPlan::Insert(insert) => self.execute_insert(insert, txn),
            MutationPlan::Update(update) => self.execute_update(update, txn),
            MutationPlan::Delete(delete) => self.inner.execute_delete(delete, txn),
        }
    }
}
```

### Query Optimization with Constraints
```rust
use crate::plan::{PlanSet, Predicate, IrExpression, ComparisonOp};
use crate::optimizer::{OptimizationRule, OptimizationContext};

/// Optimize equality predicates using unique constraint indices
pub struct UniqueConstraintOptimizer {
    constraint_manager: Arc<dyn ConstraintManager>,
}

impl UniqueConstraintOptimizer {
    pub fn new(constraint_manager: Arc<dyn ConstraintManager>) -> Self {
        Self { constraint_manager }
    }

    /// Check if a predicate can be satisfied by a unique constraint index
    fn can_use_constraint_index(
        &self,
        component: &str,
        predicate: &Predicate,
    ) -> Option<ConstraintIndexLookup> {
        if let IrExpression::Comparison { left, op, right } = &predicate.expr {
            if *op != ComparisonOp::Equal {
                return None;
            }

            if let IrExpression::PropertyRef { component: comp, property } = left.as_ref() {
                if comp == component {
                    if let IrExpression::Literal(value) = right.as_ref() {
                        let constraints = self.constraint_manager
                            .get_constraints_for_component(component)
                            .ok()?;

                        for constraint in constraints {
                            if constraint.fields.len() == 1 && constraint.fields[0] == *property {
                                return Some(ConstraintIndexLookup {
                                    constraint_id: constraint.id,
                                    lookup_value: value.clone(),
                                });
                            }
                        }
                    }
                }
            }
        }
        None
    }
}

#[derive(Debug, Clone)]
struct ConstraintIndexLookup {
    constraint_id: ConstraintId,
    lookup_value: IrLiteral,
}

impl OptimizationRule for UniqueConstraintOptimizer {
    fn apply(&self, plan: &PlanSet, ctx: &OptimizationContext) -> Option<PlanSet> {
        match plan {
            PlanSet::ComponentFilter { component, predicates } => {
                for predicate in predicates {
                    if let Some(lookup) = self.can_use_constraint_index(&component.name, predicate) {
                        let entity_ids = self.constraint_manager
                            .get_index(lookup.constraint_id)
                            .and_then(|index| {
                                let key = lookup.lookup_value.to_constraint_key();
                                index.lookup(&key)
                            });

                        if let Some(ids) = entity_ids {
                            if ids.len() <= 1 {
                                return Some(PlanSet::IdScan(ids));
                            }
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn name(&self) -> &str {
        "unique_constraint_optimizer"
    }
}
```

### Index Update Integration
```rust
/// Updates constraint indices when data changes
pub struct ConstraintIndexUpdater {
    constraint_manager: Arc<dyn ConstraintManager>,
}

impl ConstraintIndexUpdater {
    pub fn new(constraint_manager: Arc<dyn ConstraintManager>) -> Self {
        Self { constraint_manager }
    }

    /// Called after successful insert
    pub fn on_insert(
        &self,
        entity_id: Uuid,
        component: &str,
        value: &[u8],
        txn_id: TransactionId,
    ) -> Result<(), ConstraintError> {
        let constraints = self.constraint_manager.get_constraints_for_component(component)?;

        let json_value: serde_json::Value = serde_json::from_slice(value)?;

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            if let Some(index) = self.constraint_manager.get_index(constraint.id) {
                let extractor = KeyExtractor::new(constraint);
                if let Ok(key) = extractor.extract(&json_value) {
                    index.insert(key, entity_id, txn_id.value())?;
                }
            }
        }

        Ok(())
    }

    /// Called after successful update
    pub fn on_update(
        &self,
        entity_id: Uuid,
        component: &str,
        old_value: &[u8],
        new_value: &[u8],
        txn_id: TransactionId,
    ) -> Result<(), ConstraintError> {
        let constraints = self.constraint_manager.get_constraints_for_component(component)?;

        let old_json: serde_json::Value = serde_json::from_slice(old_value)?;
        let new_json: serde_json::Value = serde_json::from_slice(new_value)?;

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            if let Some(index) = self.constraint_manager.get_index(constraint.id) {
                let extractor = KeyExtractor::new(constraint);

                if let Ok(old_key) = extractor.extract(&old_json) {
                    index.remove(&old_key, entity_id)?;
                }

                if let Ok(new_key) = extractor.extract(&new_json) {
                    index.insert(new_key, entity_id, txn_id.value())?;
                }
            }
        }

        Ok(())
    }

    /// Called after successful delete
    pub fn on_delete(
        &self,
        entity_id: Uuid,
        component: &str,
        value: &[u8],
    ) -> Result<(), ConstraintError> {
        let constraints = self.constraint_manager.get_constraints_for_component(component)?;

        let json_value: serde_json::Value = serde_json::from_slice(value)?;

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            if let Some(index) = self.constraint_manager.get_index(constraint.id) {
                let extractor = KeyExtractor::new(constraint);
                if let Ok(key) = extractor.extract(&json_value) {
                    index.remove(&key, entity_id)?;
                }
            }
        }

        Ok(())
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/constraint/enforce.rs` | Create | Constraint enforcement |
| `ecsdb-core/src/constraint/optimizer.rs` | Create | Query optimization |
| `ecsdb-core/src/constraint/updater.rs` | Create | Index updates |
| `ecsdb-query/src/mutation/constrained.rs` | Create | Constrained mutation executor |
| `ecsdb-query/src/optimizer/rules/mod.rs` | Modify | Add constraint optimizer rule |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_unique_constraint_on_insert() {
        let (storage, constraint_manager) = setup_test_env();

        constraint_manager.create_constraint(
            CreateConstraintRequest::unique("Player", vec!["name"]).build()
        ).unwrap();

        let executor = ConstrainedMutationExecutor::new(
            create_mutation_executor(storage),
            constraint_manager,
        );

        let plan1 = InsertPlan::new(entity1)
            .component("Player", json!({"name": "alice"}));

        let txn = txn_manager.begin().unwrap();
        executor.execute_insert(&plan1, &txn).unwrap();
        txn.commit().unwrap();

        let plan2 = InsertPlan::new(entity2)
            .component("Player", json!({"name": "alice"}));

        let txn2 = txn_manager.begin().unwrap();
        assert!(executor.execute_insert(&plan2, &txn2).is_err());
    }

    #[test]
    fn test_constraint_index_optimization() {
        let (storage, constraint_manager) = setup_test_env();

        constraint_manager.create_constraint(
            CreateConstraintRequest::unique("Player", vec!["name"]).build()
        ).unwrap();

        let optimizer = UniqueConstraintOptimizer::new(constraint_manager);

        let plan = PlanSet::component_filter(
            ComponentRef::new("Player"),
            vec![Predicate::eq("name", "alice")],
        );

        let optimized = optimizer.apply(&plan, &OptimizationContext::default());

        assert!(matches!(optimized, Some(PlanSet::IdScan(_))));
    }

    #[test]
    fn test_deferred_constraint_checking() {
        let (storage, constraint_manager) = setup_test_env();

        let mut enforcer = ConstraintEnforcer::new(constraint_manager)
            .with_deferred_mode(true);

        enforcer.check_insert(entity1, "Player", value1, txn_id).unwrap();
        enforcer.check_insert(entity2, "Player", value2, txn_id).unwrap();

        let result = enforcer.enforce_pending();
    }
}
```

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] INSERT constraint checking working
- [ ] UPDATE constraint checking working
- [ ] Query optimization with constraints working
- [ ] Index updates on mutations working
- [ ] Deferred mode working
- [ ] Documentation added for public types
