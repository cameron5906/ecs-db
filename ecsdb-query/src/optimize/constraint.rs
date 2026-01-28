//! Query optimization using unique constraint indices.
//!
//! This module provides optimization rules that use unique constraint
//! indices to speed up equality lookups. When a query filters on a
//! unique field with an equality predicate, the optimizer can use
//! the constraint index for O(1) lookup instead of scanning.
//!
//! # Example
//!
//! ```ignore
//! use ecsdb_query::optimize::{UniqueConstraintOptimizer, Optimizer};
//!
//! let optimizer = Optimizer::new()
//!     .with_rule(UniqueConstraintOptimizer::new(constraint_manager, index_manager));
//!
//! // A query like {"User": {"email": {"$eq": "test@example.com"}}}
//! // can use the unique constraint index on email for O(1) lookup
//! let optimized = optimizer.optimize(plan)?;
//! ```

use std::sync::Arc;

use ecsdb_core::constraint::{ConstraintId, ConstraintIndexManager, ConstraintManager};

use crate::plan::{PlanSet, Predicate, PredicateOp, PredicateValue};

use super::{OptimizationRule, OptimizeError};

/// A constraint index lookup found during optimization.
#[derive(Debug, Clone)]
pub struct ConstraintIndexLookup {
    /// The constraint whose index can be used.
    pub constraint_id: ConstraintId,
    /// The component being queried.
    pub component: String,
    /// The field being matched.
    pub field: String,
    /// The value being looked up (as bytes for index lookup).
    pub lookup_bytes: Vec<u8>,
}

/// Optimizer that uses unique constraint indices for equality lookups.
///
/// This optimizer recognizes patterns like `{"User": {"email": {"$eq": "value"}}}`
/// where `email` has a unique constraint, and rewrites the query to use
/// the constraint index for O(1) lookup.
pub struct UniqueConstraintOptimizer {
    constraint_manager: Arc<dyn ConstraintManager>,
    index_manager: Arc<ConstraintIndexManager>,
}

impl UniqueConstraintOptimizer {
    /// Create a new constraint optimizer.
    pub fn new(
        constraint_manager: Arc<dyn ConstraintManager>,
        index_manager: Arc<ConstraintIndexManager>,
    ) -> Self {
        Self {
            constraint_manager,
            index_manager,
        }
    }

    /// Check if a predicate can use a constraint index.
    ///
    /// Returns the lookup information if the predicate is an equality
    /// comparison on a field with a single-field unique constraint.
    pub fn find_constraint_lookup(
        &self,
        component: &str,
        predicate: &Predicate,
    ) -> Option<ConstraintIndexLookup> {
        if predicate.op != PredicateOp::Eq {
            return None;
        }

        let field = predicate.path.to_dotted();

        let constraints = self
            .constraint_manager
            .get_constraints_for_component(component)
            .ok()?;

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            if constraint.is_single_field() {
                let first_field = constraint.fields.fields.first()?.to_string();
                if first_field == field {
                    let lookup_bytes = predicate_value_to_bytes(&predicate.value)?;
                    return Some(ConstraintIndexLookup {
                        constraint_id: constraint.id,
                        component: component.to_string(),
                        field,
                        lookup_bytes,
                    });
                }
            }
        }

        None
    }

    /// Perform a constraint index lookup.
    ///
    /// Returns the entity IDs that match the lookup value.
    pub fn execute_lookup(&self, lookup: &ConstraintIndexLookup) -> Option<Vec<uuid::Uuid>> {
        let index = self.index_manager.get_index(lookup.constraint_id)?;
        let key = ecsdb_core::constraint::ExtractedKey::new(lookup.lookup_bytes.clone(), false);

        if let Some(entity_id) = index.lookup(&key) {
            Some(vec![entity_id])
        } else {
            Some(vec![])
        }
    }

    /// Try to optimize a ComponentFilter using constraint indices.
    fn optimize_component_filter(
        &self,
        component: &crate::plan::ComponentRef,
        predicates: &[Predicate],
    ) -> Option<PlanSet> {
        for predicate in predicates {
            if let Some(lookup) = self.find_constraint_lookup(&component.name, predicate) {
                if let Some(entity_ids) = self.execute_lookup(&lookup) {
                    if entity_ids.is_empty() {
                        return Some(PlanSet::IdScan(vec![]));
                    } else if entity_ids.len() == 1 {
                        let remaining_predicates: Vec<_> = predicates
                            .iter()
                            .filter(|p| *p != predicate)
                            .cloned()
                            .collect();

                        if remaining_predicates.is_empty() {
                            return Some(PlanSet::IdScan(entity_ids));
                        } else {
                            return Some(PlanSet::ComponentFilter {
                                component: component.clone(),
                                predicates: remaining_predicates,
                            });
                        }
                    }
                }
            }
        }
        None
    }
}

impl OptimizationRule for UniqueConstraintOptimizer {
    fn name(&self) -> &'static str {
        "unique_constraint_optimizer"
    }

    fn is_applicable(&self, plan: &PlanSet) -> bool {
        matches!(plan, PlanSet::ComponentFilter { .. })
    }

    fn apply(&self, plan: PlanSet) -> Result<PlanSet, OptimizeError> {
        match &plan {
            PlanSet::ComponentFilter {
                component,
                predicates,
            } => {
                if let Some(optimized) = self.optimize_component_filter(component, predicates) {
                    Ok(optimized)
                } else {
                    Ok(plan)
                }
            }
            _ => Ok(plan),
        }
    }
}

/// Convert a predicate value to bytes for constraint key lookup.
fn predicate_value_to_bytes(value: &PredicateValue) -> Option<Vec<u8>> {
    match value {
        PredicateValue::String(s) => Some(s.as_bytes().to_vec()),
        PredicateValue::Integer(i) => Some(i.to_le_bytes().to_vec()),
        PredicateValue::Float(f) => Some(f.to_le_bytes().to_vec()),
        PredicateValue::Bool(b) => Some(if *b { vec![1] } else { vec![0] }),
        PredicateValue::Null | PredicateValue::Array(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{ComponentRef, Predicate, PredicateOp, PredicateValue, PropertyPath};
    use ecsdb_core::constraint::{
        ConstraintError, ConstraintFilter, ConstraintId, ConstraintResult, ConstraintStats,
        ConstraintUpdates, CreateConstraintRequest, ExtractedKey, UniqueConstraint,
        ValidationResult,
    };
    use std::collections::HashMap;
    use std::sync::RwLock;

    struct MockConstraintManager {
        constraints: RwLock<HashMap<ConstraintId, UniqueConstraint>>,
    }

    impl MockConstraintManager {
        fn new() -> Self {
            Self {
                constraints: RwLock::new(HashMap::new()),
            }
        }

        fn add_constraint(&self, constraint: UniqueConstraint) -> ConstraintId {
            let id = constraint.id;
            self.constraints.write().unwrap().insert(id, constraint);
            id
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
            _entity_id: uuid::Uuid,
            _key: &[u8],
        ) -> ConstraintResult<ValidationResult> {
            Ok(ValidationResult::success())
        }

        fn check_constraints(
            &self,
            _component: &str,
            _entity_id: uuid::Uuid,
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
            self.constraints
                .read()
                .unwrap()
                .values()
                .any(|c| c.name == name)
        }
    }

    #[test]
    fn test_optimizer_name() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());
        let optimizer = UniqueConstraintOptimizer::new(manager, index_manager);

        assert_eq!(optimizer.name(), "unique_constraint_optimizer");
    }

    #[test]
    fn test_optimizer_is_applicable() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());
        let optimizer = UniqueConstraintOptimizer::new(manager, index_manager);

        let component_filter = PlanSet::ComponentFilter {
            component: ComponentRef::new("User"),
            predicates: vec![],
        };
        assert!(optimizer.is_applicable(&component_filter));

        let base = PlanSet::base();
        assert!(!optimizer.is_applicable(&base));
    }

    #[test]
    fn test_find_constraint_lookup() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let manager = Arc::new(MockConstraintManager::new());
        manager.add_constraint(constraint);

        let index_manager = Arc::new(ConstraintIndexManager::new());
        let optimizer = UniqueConstraintOptimizer::new(manager, index_manager);

        let predicate = Predicate {
            path: PropertyPath::single("email"),
            op: PredicateOp::Eq,
            value: PredicateValue::String("test@example.com".to_string()),
        };

        let lookup = optimizer.find_constraint_lookup("User", &predicate);
        assert!(lookup.is_some());
        let lookup = lookup.unwrap();
        assert_eq!(lookup.component, "User");
        assert_eq!(lookup.field, "email");
    }

    #[test]
    fn test_find_constraint_lookup_no_constraint() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());
        let optimizer = UniqueConstraintOptimizer::new(manager, index_manager);

        let predicate = Predicate {
            path: PropertyPath::single("email"),
            op: PredicateOp::Eq,
            value: PredicateValue::String("test@example.com".to_string()),
        };

        let lookup = optimizer.find_constraint_lookup("User", &predicate);
        assert!(lookup.is_none());
    }

    #[test]
    fn test_find_constraint_lookup_non_eq() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let manager = Arc::new(MockConstraintManager::new());
        manager.add_constraint(constraint);

        let index_manager = Arc::new(ConstraintIndexManager::new());
        let optimizer = UniqueConstraintOptimizer::new(manager, index_manager);

        let predicate = Predicate {
            path: PropertyPath::single("email"),
            op: PredicateOp::Gt,
            value: PredicateValue::String("a".to_string()),
        };

        let lookup = optimizer.find_constraint_lookup("User", &predicate);
        assert!(lookup.is_none());
    }

    #[test]
    fn test_execute_lookup_found() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let manager = Arc::new(MockConstraintManager::new());
        manager.add_constraint(constraint.clone());

        let index_manager = Arc::new(ConstraintIndexManager::new());
        let index = index_manager.create_index(&constraint);

        let entity_id = uuid::Uuid::new_v4();
        let key = ExtractedKey::new(b"test@example.com".to_vec(), false);
        index.insert(key, entity_id, 1).unwrap();

        let optimizer = UniqueConstraintOptimizer::new(manager, index_manager);

        let lookup = ConstraintIndexLookup {
            constraint_id: constraint.id,
            component: "User".to_string(),
            field: "email".to_string(),
            lookup_bytes: b"test@example.com".to_vec(),
        };

        let result = optimizer.execute_lookup(&lookup);
        assert!(result.is_some());
        let ids = result.unwrap();
        assert_eq!(ids.len(), 1);
        assert_eq!(ids[0], entity_id);
    }

    #[test]
    fn test_execute_lookup_not_found() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let manager = Arc::new(MockConstraintManager::new());
        manager.add_constraint(constraint.clone());

        let index_manager = Arc::new(ConstraintIndexManager::new());
        index_manager.create_index(&constraint);

        let optimizer = UniqueConstraintOptimizer::new(manager, index_manager);

        let lookup = ConstraintIndexLookup {
            constraint_id: constraint.id,
            component: "User".to_string(),
            field: "email".to_string(),
            lookup_bytes: b"notfound@example.com".to_vec(),
        };

        let result = optimizer.execute_lookup(&lookup);
        assert!(result.is_some());
        let ids = result.unwrap();
        assert!(ids.is_empty());
    }

    #[test]
    fn test_apply_optimization_found() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let manager = Arc::new(MockConstraintManager::new());
        manager.add_constraint(constraint.clone());

        let index_manager = Arc::new(ConstraintIndexManager::new());
        let index = index_manager.create_index(&constraint);

        let entity_id = uuid::Uuid::new_v4();
        let key = ExtractedKey::new(b"test@example.com".to_vec(), false);
        index.insert(key, entity_id, 1).unwrap();

        let optimizer = UniqueConstraintOptimizer::new(manager, index_manager);

        let plan = PlanSet::ComponentFilter {
            component: ComponentRef::new("User"),
            predicates: vec![Predicate {
                path: PropertyPath::single("email"),
                op: PredicateOp::Eq,
                value: PredicateValue::String("test@example.com".to_string()),
            }],
        };

        let result = optimizer.apply(plan).unwrap();
        assert!(matches!(result, PlanSet::IdScan(_)));
        if let PlanSet::IdScan(ids) = result {
            assert_eq!(ids.len(), 1);
            assert_eq!(ids[0], entity_id);
        }
    }

    #[test]
    fn test_apply_optimization_not_found() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let manager = Arc::new(MockConstraintManager::new());
        manager.add_constraint(constraint.clone());

        let index_manager = Arc::new(ConstraintIndexManager::new());
        index_manager.create_index(&constraint);

        let optimizer = UniqueConstraintOptimizer::new(manager, index_manager);

        let plan = PlanSet::ComponentFilter {
            component: ComponentRef::new("User"),
            predicates: vec![Predicate {
                path: PropertyPath::single("email"),
                op: PredicateOp::Eq,
                value: PredicateValue::String("notfound@example.com".to_string()),
            }],
        };

        let result = optimizer.apply(plan).unwrap();
        assert!(matches!(result, PlanSet::IdScan(ids) if ids.is_empty()));
    }

    #[test]
    fn test_apply_non_component_filter() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());
        let optimizer = UniqueConstraintOptimizer::new(manager, index_manager);

        let plan = PlanSet::base();
        let result = optimizer.apply(plan.clone()).unwrap();
        assert_eq!(result, plan);
    }

    #[test]
    fn test_predicate_value_to_bytes_string() {
        let value = PredicateValue::String("test".to_string());
        let bytes = predicate_value_to_bytes(&value);
        assert_eq!(bytes, Some(b"test".to_vec()));
    }

    #[test]
    fn test_predicate_value_to_bytes_int() {
        let value = PredicateValue::Integer(42);
        let bytes = predicate_value_to_bytes(&value);
        assert_eq!(bytes, Some(42i64.to_le_bytes().to_vec()));
    }

    #[test]
    fn test_predicate_value_to_bytes_bool() {
        assert_eq!(
            predicate_value_to_bytes(&PredicateValue::Bool(true)),
            Some(vec![1])
        );
        assert_eq!(
            predicate_value_to_bytes(&PredicateValue::Bool(false)),
            Some(vec![0])
        );
    }

    #[test]
    fn test_predicate_value_to_bytes_null() {
        let value = PredicateValue::Null;
        let bytes = predicate_value_to_bytes(&value);
        assert!(bytes.is_none());
    }
}
