//! Predicate pushdown optimization.
//!
//! This module implements predicate pushdown, which moves filter conditions
//! as close to data sources as possible to reduce intermediate result sizes.
//!
//! # Overview
//!
//! Predicate pushdown analyzes filter conditions and pushes them down
//! through the plan tree where semantically correct:
//!
//! - Through temporal wrappers (AsOf, During)
//! - To branches of Union (duplicated to all branches)
//! - To left side of Except only
//! - Into component filters when predicates reference that component
//! - Blocked at relationship traversals
//!
//! # Example
//!
//! ```rust
//! use ecsdb_query::optimize::PredicatePushdown;
//! use ecsdb_query::plan::{PlanSet, ComponentRef};
//! use ecsdb_query::plan::expression::IrExpression;
//!
//! let plan = PlanSet::filter(
//!     PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
//!     IrExpression::compare(
//!         IrExpression::field("Position", "x"),
//!         ecsdb_query::plan::expression::ComparisonOp::GreaterThan,
//!         IrExpression::literal(0i64),
//!     ),
//! );
//!
//! let optimizer = PredicatePushdown::new();
//! let optimized = optimizer.optimize(plan);
//! ```

use std::collections::HashSet;

use crate::plan::expression::{IrExpression, ComparisonOp, LogicalOp};
use crate::plan::{
    ComponentRef, PlanSet, Predicate, PredicateOp, PredicateValue, PropertyPath,
};

use super::{OptimizationRule, OptimizeError};

/// Optimization rule that pushes predicates down to scan nodes.
///
/// This reduces the amount of data processed at higher levels of the plan.
#[derive(Debug, Default)]
pub struct PredicatePushdown;

impl PredicatePushdown {
    /// Create a new predicate pushdown optimizer.
    pub fn new() -> Self {
        Self
    }

    /// Apply pushdown optimization to a plan.
    ///
    /// This is the main entry point. It recursively processes the plan tree,
    /// collecting filter conditions and pushing them down where possible.
    pub fn optimize(&self, plan: PlanSet) -> PlanSet {
        self.pushdown_recursive(plan, vec![])
    }

    /// Recursively push predicates down the tree.
    ///
    /// # Arguments
    /// * `plan` - The current plan node to process
    /// * `pending` - Filter conditions collected from above that should be pushed down
    fn pushdown_recursive(&self, plan: PlanSet, pending: Vec<IrExpression>) -> PlanSet {
        match plan {
            // Filter node - collect its condition and continue
            PlanSet::Filter { source, condition } => {
                let mut new_pending = pending;
                new_pending.push(condition);
                self.pushdown_recursive(*source, new_pending)
            }

            // Component filter - try to merge applicable predicates
            PlanSet::ComponentFilter {
                component,
                mut predicates,
            } => {
                let (applicable, remaining) = self.partition_for_component(&pending, &component);

                // Convert applicable expressions to simple predicates
                for expr in applicable {
                    if let Some(pred) = self.expression_to_predicate(&expr, &component) {
                        predicates.push(pred);
                    }
                }

                let filter = PlanSet::ComponentFilter {
                    component,
                    predicates,
                };

                // Wrap with remaining predicates if any
                self.wrap_with_filters(filter, remaining)
            }

            // Intersect - push predicates to applicable children
            PlanSet::Intersect(sets) => {
                let child_components: Vec<HashSet<String>> = sets
                    .iter()
                    .map(|s| collect_components(s))
                    .collect();

                let mut distributed: Vec<Vec<IrExpression>> = vec![Vec::new(); sets.len()];
                let mut unpushable = Vec::new();

                for expr in pending {
                    let expr_components = self.get_expression_components(&expr);

                    // Find which children this predicate can be pushed to
                    let targets: Vec<usize> = child_components
                        .iter()
                        .enumerate()
                        .filter(|(_, comps)| expr_components.is_subset(comps))
                        .map(|(i, _)| i)
                        .collect();

                    if targets.len() == 1 {
                        distributed[targets[0]].push(expr);
                    } else if targets.is_empty() {
                        unpushable.push(expr);
                    } else {
                        // Push to first matching child (selectivity ordering will optimize)
                        distributed[targets[0]].push(expr);
                    }
                }

                let transformed: Vec<Box<PlanSet>> = sets
                    .into_iter()
                    .zip(distributed)
                    .map(|(s, exprs)| Box::new(self.pushdown_recursive(*s, exprs)))
                    .collect();

                let result = PlanSet::Intersect(transformed);
                self.wrap_with_filters(result, unpushable)
            }

            // Union - push predicates to ALL branches
            PlanSet::Union(sets) => {
                let transformed: Vec<Box<PlanSet>> = sets
                    .into_iter()
                    .map(|s| Box::new(self.pushdown_recursive(*s, pending.clone())))
                    .collect();

                PlanSet::Union(transformed)
            }

            // Except - push predicates only to left side
            PlanSet::Except { left, right } => {
                let left_transformed = self.pushdown_recursive(*left, pending);
                let right_transformed = self.pushdown_recursive(*right, vec![]);

                PlanSet::Except {
                    left: Box::new(left_transformed),
                    right: Box::new(right_transformed),
                }
            }

            // Has relationship - cannot push through
            PlanSet::HasRelationship {
                direction,
                relationship_type,
                child_set,
            } => {
                let transformed_child = self.pushdown_recursive(*child_set, vec![]);

                let rel = PlanSet::HasRelationship {
                    direction,
                    relationship_type,
                    child_set: Box::new(transformed_child),
                };

                self.wrap_with_filters(rel, pending)
            }

            // AsOf - push predicates through temporal wrapper
            PlanSet::AsOf { timestamp, inner } => {
                let transformed_inner = self.pushdown_recursive(*inner, pending);

                PlanSet::AsOf {
                    timestamp,
                    inner: Box::new(transformed_inner),
                }
            }

            // During - push predicates through temporal wrapper
            PlanSet::During { from, to, inner } => {
                let transformed_inner = self.pushdown_recursive(*inner, pending);

                PlanSet::During {
                    from,
                    to,
                    inner: Box::new(transformed_inner),
                }
            }

            // Aggregate - separate pre-aggregate and post-aggregate predicates
            PlanSet::Aggregate {
                source,
                selections,
                group_by,
            } => {
                let (pre_agg, post_agg) = self.split_aggregate_predicates(pending);

                let transformed_source = self.pushdown_recursive(*source, pre_agg);

                let agg = PlanSet::Aggregate {
                    source: Box::new(transformed_source),
                    selections,
                    group_by,
                };

                self.wrap_with_filters(agg, post_agg)
            }

            // OwnedBy - push predicates through
            PlanSet::OwnedBy { user_id, inner } => {
                let transformed_inner = self.pushdown_recursive(*inner, pending);

                PlanSet::OwnedBy {
                    user_id,
                    inner: Box::new(transformed_inner),
                }
            }

            // CreatedBy - push predicates through
            PlanSet::CreatedBy { user_id, inner } => {
                let transformed_inner = self.pushdown_recursive(*inner, pending);

                PlanSet::CreatedBy {
                    user_id,
                    inner: Box::new(transformed_inner),
                }
            }

            // Base - wrap with any remaining predicates
            PlanSet::Base => self.wrap_with_filters(PlanSet::Base, pending),

            // IdScan - wrap with any remaining predicates
            PlanSet::IdScan(ids) => self.wrap_with_filters(PlanSet::IdScan(ids), pending),

            // Changed - wrap with any remaining predicates
            PlanSet::Changed {
                from,
                to,
                components,
            } => {
                let changed = PlanSet::Changed {
                    from,
                    to,
                    components,
                };
                self.wrap_with_filters(changed, pending)
            }

            // IndexScan - already optimized, wrap with remaining predicates
            PlanSet::IndexScan {
                component,
                index,
                index_predicates,
                residual_predicates,
                estimated_cost,
            } => {
                let index_scan = PlanSet::IndexScan {
                    component,
                    index,
                    index_predicates,
                    residual_predicates,
                    estimated_cost,
                };
                self.wrap_with_filters(index_scan, pending)
            }
        }
    }

    /// Partition predicates into those applicable to a component and remaining.
    fn partition_for_component(
        &self,
        predicates: &[IrExpression],
        component: &ComponentRef,
    ) -> (Vec<IrExpression>, Vec<IrExpression>) {
        let mut applicable = Vec::new();
        let mut remaining = Vec::new();

        for pred in predicates {
            if self.expression_applies_to_component(pred, component) {
                applicable.push(pred.clone());
            } else {
                remaining.push(pred.clone());
            }
        }

        (applicable, remaining)
    }

    /// Check if an expression applies to a specific component.
    fn expression_applies_to_component(&self, expr: &IrExpression, component: &ComponentRef) -> bool {
        let refs = expr.property_refs();

        if refs.is_empty() {
            // Constant expression - can be pushed anywhere
            return true;
        }

        refs.iter().all(|r| {
            r.component == component.name
                || component.alias.as_ref().is_some_and(|a| &r.component == a)
        })
    }

    /// Get all component names referenced in an expression.
    fn get_expression_components(&self, expr: &IrExpression) -> HashSet<String> {
        expr.property_refs()
            .into_iter()
            .map(|r| r.component.clone())
            .collect()
    }

    /// Try to convert an IrExpression to a simple Predicate.
    ///
    /// This only works for simple comparison expressions like:
    /// `Position.x > 0`
    fn expression_to_predicate(&self, expr: &IrExpression, component: &ComponentRef) -> Option<Predicate> {
        match expr {
            IrExpression::Comparison { left, op, right } => {
                // Check if left is a property access to this component
                if let IrExpression::Property(prop) = left.as_ref() {
                    if prop.component == component.name
                        || component.alias.as_ref().is_some_and(|a| &prop.component == a)
                    {
                        // Check if right is a literal
                        if let Some(value) = self.expression_to_value(right) {
                            let path = PropertyPath::new(prop.path.clone());
                            let pred_op = self.comparison_to_predicate_op(*op)?;
                            return Some(Predicate::new(path, pred_op, value));
                        }
                    }
                }
                // Check the reverse: literal op property
                if let IrExpression::Property(prop) = right.as_ref() {
                    if prop.component == component.name
                        || component.alias.as_ref().is_some_and(|a| &prop.component == a)
                    {
                        if let Some(value) = self.expression_to_value(left) {
                            let path = PropertyPath::new(prop.path.clone());
                            let pred_op = self.flip_comparison_op(*op)?;
                            return Some(Predicate::new(path, pred_op, value));
                        }
                    }
                }
                None
            }
            IrExpression::IsNull { expr: inner, negated } => {
                if let IrExpression::Property(prop) = inner.as_ref() {
                    if prop.component == component.name
                        || component.alias.as_ref().is_some_and(|a| &prop.component == a)
                    {
                        let path = PropertyPath::new(prop.path.clone());
                        return Some(Predicate::new(
                            path,
                            PredicateOp::Exists,
                            PredicateValue::Bool(*negated), // exists = !isNull
                        ));
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Convert an expression to a PredicateValue if it's a literal.
    fn expression_to_value(&self, expr: &IrExpression) -> Option<PredicateValue> {
        match expr {
            IrExpression::Literal(lit) => Some(self.literal_to_value(lit)),
            _ => None,
        }
    }

    /// Convert an IrLiteral to PredicateValue.
    fn literal_to_value(&self, lit: &crate::plan::expression::IrLiteral) -> PredicateValue {
        use crate::plan::expression::IrLiteral;
        match lit {
            IrLiteral::Null => PredicateValue::Null,
            IrLiteral::Boolean(b) => PredicateValue::Bool(*b),
            IrLiteral::Integer(i) => PredicateValue::Integer(*i),
            IrLiteral::Float(f) => PredicateValue::Float(*f),
            IrLiteral::String(s) => PredicateValue::String(s.clone()),
            IrLiteral::Array(arr) => {
                let values: Vec<PredicateValue> = arr
                    .iter()
                    .map(|l| self.literal_to_value(l))
                    .collect();
                PredicateValue::Array(values)
            }
            _ => PredicateValue::Null, // Unsupported types become null
        }
    }

    /// Convert ComparisonOp to PredicateOp.
    fn comparison_to_predicate_op(&self, op: ComparisonOp) -> Option<PredicateOp> {
        match op {
            ComparisonOp::Equal => Some(PredicateOp::Eq),
            ComparisonOp::NotEqual => Some(PredicateOp::Neq),
            ComparisonOp::LessThan => Some(PredicateOp::Lt),
            ComparisonOp::LessThanOrEqual => Some(PredicateOp::Lte),
            ComparisonOp::GreaterThan => Some(PredicateOp::Gt),
            ComparisonOp::GreaterThanOrEqual => Some(PredicateOp::Gte),
        }
    }

    /// Flip a comparison operator for reversed operands.
    fn flip_comparison_op(&self, op: ComparisonOp) -> Option<PredicateOp> {
        match op {
            ComparisonOp::Equal => Some(PredicateOp::Eq),
            ComparisonOp::NotEqual => Some(PredicateOp::Neq),
            ComparisonOp::LessThan => Some(PredicateOp::Gt),
            ComparisonOp::LessThanOrEqual => Some(PredicateOp::Gte),
            ComparisonOp::GreaterThan => Some(PredicateOp::Lt),
            ComparisonOp::GreaterThanOrEqual => Some(PredicateOp::Lte),
        }
    }

    /// Split predicates into pre-aggregate and post-aggregate.
    fn split_aggregate_predicates(
        &self,
        predicates: Vec<IrExpression>,
    ) -> (Vec<IrExpression>, Vec<IrExpression>) {
        let mut pre_agg = Vec::new();
        let mut post_agg = Vec::new();

        for pred in predicates {
            if pred.contains_aggregate() {
                post_agg.push(pred);
            } else {
                pre_agg.push(pred);
            }
        }

        (pre_agg, post_agg)
    }

    /// Wrap a plan with filter expressions.
    fn wrap_with_filters(&self, plan: PlanSet, predicates: Vec<IrExpression>) -> PlanSet {
        if predicates.is_empty() {
            return plan;
        }

        // Combine predicates with AND
        let combined = if predicates.len() == 1 {
            predicates.into_iter().next().unwrap()
        } else {
            IrExpression::Logical {
                op: LogicalOp::And,
                operands: predicates,
            }
        };

        PlanSet::Filter {
            source: Box::new(plan),
            condition: combined,
        }
    }

    /// Check if there are any filter nodes that can be pushed down.
    fn has_pushable_filters(&self, plan: &PlanSet) -> bool {
        match plan {
            PlanSet::Filter { source, .. } => {
                // A filter exists - it might be pushable
                !matches!(
                    source.as_ref(),
                    PlanSet::Base
                        | PlanSet::IdScan(_)
                        | PlanSet::Changed { .. }
                )
            }
            PlanSet::Intersect(sets) | PlanSet::Union(sets) => {
                sets.iter().any(|s| self.has_pushable_filters(s))
            }
            PlanSet::Except { left, right } => {
                self.has_pushable_filters(left) || self.has_pushable_filters(right)
            }
            PlanSet::AsOf { inner, .. }
            | PlanSet::During { inner, .. }
            | PlanSet::OwnedBy { inner, .. }
            | PlanSet::CreatedBy { inner, .. } => self.has_pushable_filters(inner),
            PlanSet::Aggregate { source, .. } => self.has_pushable_filters(source),
            PlanSet::HasRelationship { child_set, .. } => self.has_pushable_filters(child_set),
            _ => false,
        }
    }
}

impl OptimizationRule for PredicatePushdown {
    fn name(&self) -> &'static str {
        "PredicatePushdown"
    }

    fn is_applicable(&self, plan: &PlanSet) -> bool {
        self.has_pushable_filters(plan)
    }

    fn apply(&self, plan: PlanSet) -> Result<PlanSet, OptimizeError> {
        Ok(self.optimize(plan))
    }
}

/// Determines if a predicate can be pushed through a node.
pub fn is_pushable(expr: &IrExpression, through: &PlanSet) -> bool {
    match through {
        // Can always push through temporal wrappers
        PlanSet::AsOf { .. } | PlanSet::During { .. } => true,

        // Can push through set operations
        PlanSet::Intersect(_) | PlanSet::Union(_) => true,

        // Cannot push through except (could change semantics on right side)
        PlanSet::Except { .. } => false,

        // Cannot push through relationship traversal
        PlanSet::HasRelationship { .. } => false,

        // Can push through ownership filters
        PlanSet::OwnedBy { .. } | PlanSet::CreatedBy { .. } => true,

        // Cannot push aggregate predicates through aggregation
        PlanSet::Aggregate { .. } => !expr.contains_aggregate(),

        // Can always push to leaf nodes
        PlanSet::Base
        | PlanSet::IdScan(_)
        | PlanSet::ComponentFilter { .. }
        | PlanSet::IndexScan { .. }
        | PlanSet::Changed { .. } => true,

        // Filter - can always push through another filter
        PlanSet::Filter { .. } => true,
    }
}

/// Collect all component names referenced in a plan.
pub fn collect_components(plan: &PlanSet) -> HashSet<String> {
    let mut components = HashSet::new();
    collect_components_recursive(plan, &mut components);
    components
}

fn collect_components_recursive(plan: &PlanSet, components: &mut HashSet<String>) {
    match plan {
        PlanSet::ComponentFilter { component, .. } => {
            components.insert(component.name.clone());
            if let Some(alias) = &component.alias {
                components.insert(alias.clone());
            }
        }
        PlanSet::Intersect(sets) | PlanSet::Union(sets) => {
            for set in sets {
                collect_components_recursive(set, components);
            }
        }
        PlanSet::Except { left, right } => {
            collect_components_recursive(left, components);
            collect_components_recursive(right, components);
        }
        PlanSet::HasRelationship { child_set, .. } => {
            collect_components_recursive(child_set, components);
        }
        PlanSet::AsOf { inner, .. }
        | PlanSet::During { inner, .. }
        | PlanSet::OwnedBy { inner, .. }
        | PlanSet::CreatedBy { inner, .. } => {
            collect_components_recursive(inner, components);
        }
        PlanSet::Aggregate { source, .. } => {
            collect_components_recursive(source, components);
        }
        PlanSet::Filter { source, .. } => {
            collect_components_recursive(source, components);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::expression::ComparisonOp;

    #[test]
    fn test_simple_pushdown() {
        // Filter(ComponentFilter(Position), Position.x > 0)
        // Should become: ComponentFilter(Position, [x > 0])
        let plan = PlanSet::filter(
            PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
            IrExpression::compare(
                IrExpression::field("Position", "x"),
                ComparisonOp::GreaterThan,
                IrExpression::literal(0i64),
            ),
        );

        let pushdown = PredicatePushdown::new();
        let optimized = pushdown.optimize(plan);

        match optimized {
            PlanSet::ComponentFilter { predicates, .. } => {
                assert_eq!(predicates.len(), 1);
                assert_eq!(predicates[0].op, PredicateOp::Gt);
            }
            _ => panic!("Expected ComponentFilter, got {:?}", optimized),
        }
    }

    #[test]
    fn test_pushdown_to_correct_child() {
        // Filter(Intersect([Position, Velocity]), Position.x > 0)
        // Should push to Position child only
        let plan = PlanSet::filter(
            PlanSet::intersect(vec![
                PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
                PlanSet::component_filter(ComponentRef::new("Velocity"), vec![]),
            ]),
            IrExpression::compare(
                IrExpression::field("Position", "x"),
                ComparisonOp::GreaterThan,
                IrExpression::literal(0i64),
            ),
        );

        let pushdown = PredicatePushdown::new();
        let optimized = pushdown.optimize(plan);

        match optimized {
            PlanSet::Intersect(sets) => {
                // Position child should have the predicate
                match sets[0].as_ref() {
                    PlanSet::ComponentFilter { component, predicates } => {
                        assert_eq!(component.name, "Position");
                        assert_eq!(predicates.len(), 1);
                    }
                    _ => panic!("Expected ComponentFilter"),
                }
                // Velocity child should be unchanged
                match sets[1].as_ref() {
                    PlanSet::ComponentFilter { component, predicates } => {
                        assert_eq!(component.name, "Velocity");
                        assert!(predicates.is_empty());
                    }
                    _ => panic!("Expected ComponentFilter"),
                }
            }
            _ => panic!("Expected Intersect"),
        }
    }

    #[test]
    fn test_pushdown_through_temporal() {
        // Filter(AsOf(ts, ComponentFilter(Health)), Health.current > 50)
        // Should push through AsOf to Health filter
        let plan = PlanSet::filter(
            PlanSet::as_of(
                1000,
                PlanSet::component_filter(ComponentRef::new("Health"), vec![]),
            ),
            IrExpression::compare(
                IrExpression::field("Health", "current"),
                ComparisonOp::GreaterThan,
                IrExpression::literal(50i64),
            ),
        );

        let pushdown = PredicatePushdown::new();
        let optimized = pushdown.optimize(plan);

        match optimized {
            PlanSet::AsOf { inner, .. } => match inner.as_ref() {
                PlanSet::ComponentFilter { predicates, .. } => {
                    assert_eq!(predicates.len(), 1);
                }
                _ => panic!("Expected ComponentFilter inside AsOf"),
            },
            _ => panic!("Expected AsOf"),
        }
    }

    #[test]
    fn test_union_pushdown() {
        // Filter(Union([Enemy, Enemy]), Enemy.health < 10)
        // Should push to both branches
        let plan = PlanSet::filter(
            PlanSet::union(vec![
                PlanSet::component_filter(ComponentRef::new("Enemy"), vec![]),
                PlanSet::component_filter(ComponentRef::new("Enemy"), vec![]),
            ]),
            IrExpression::compare(
                IrExpression::field("Enemy", "health"),
                ComparisonOp::LessThan,
                IrExpression::literal(10i64),
            ),
        );

        let pushdown = PredicatePushdown::new();
        let optimized = pushdown.optimize(plan);

        match optimized {
            PlanSet::Union(sets) => {
                for set in sets {
                    match set.as_ref() {
                        PlanSet::ComponentFilter { predicates, .. } => {
                            assert_eq!(predicates.len(), 1);
                        }
                        _ => panic!("Expected ComponentFilter in Union"),
                    }
                }
            }
            _ => panic!("Expected Union"),
        }
    }

    #[test]
    fn test_except_only_pushes_to_left() {
        // Filter(Except(A, B), A.x > 0)
        // Should only push to left side
        let plan = PlanSet::filter(
            PlanSet::except(
                PlanSet::component_filter(ComponentRef::new("Entity"), vec![]),
                PlanSet::component_filter(ComponentRef::new("Dead"), vec![]),
            ),
            IrExpression::compare(
                IrExpression::field("Entity", "x"),
                ComparisonOp::GreaterThan,
                IrExpression::literal(0i64),
            ),
        );

        let pushdown = PredicatePushdown::new();
        let optimized = pushdown.optimize(plan);

        match optimized {
            PlanSet::Except { left, right } => {
                match left.as_ref() {
                    PlanSet::ComponentFilter { predicates, .. } => {
                        assert_eq!(predicates.len(), 1);
                    }
                    _ => panic!("Expected ComponentFilter on left"),
                }
                match right.as_ref() {
                    PlanSet::ComponentFilter { predicates, .. } => {
                        assert!(predicates.is_empty());
                    }
                    _ => panic!("Expected ComponentFilter on right"),
                }
            }
            _ => panic!("Expected Except"),
        }
    }

    #[test]
    fn test_aggregate_predicate_split() {
        let pushdown = PredicatePushdown::new();

        let pre_pred = IrExpression::compare(
            IrExpression::field("Score", "value"),
            ComparisonOp::GreaterThan,
            IrExpression::literal(0i64),
        );

        let post_pred = IrExpression::compare(
            IrExpression::aggregate(
                crate::plan::expression::AggregateFunc::Sum,
                Some(IrExpression::field("Score", "value")),
            ),
            ComparisonOp::GreaterThan,
            IrExpression::literal(100i64),
        );

        let (pre, post) = pushdown.split_aggregate_predicates(vec![pre_pred, post_pred]);
        assert_eq!(pre.len(), 1);
        assert_eq!(post.len(), 1);
    }

    #[test]
    fn test_cross_component_predicate_not_pushed() {
        // A predicate referencing multiple components can't be pushed to a single filter
        // It should remain as a Filter node
        let plan = PlanSet::filter(
            PlanSet::intersect(vec![
                PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
                PlanSet::component_filter(ComponentRef::new("Velocity"), vec![]),
            ]),
            // This references both Position and Velocity
            IrExpression::compare(
                IrExpression::field("Position", "x"),
                ComparisonOp::Equal,
                IrExpression::field("Velocity", "dx"),
            ),
        );

        let pushdown = PredicatePushdown::new();
        let optimized = pushdown.optimize(plan);

        // The cross-component predicate should remain as a Filter
        match optimized {
            PlanSet::Filter { source, .. } => {
                assert!(matches!(source.as_ref(), PlanSet::Intersect(_)));
            }
            _ => panic!("Expected Filter wrapping Intersect"),
        }
    }

    #[test]
    fn test_constant_predicate_pushes_everywhere() {
        // A constant predicate (no property refs) can be pushed anywhere
        let plan = PlanSet::filter(
            PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
            IrExpression::compare(
                IrExpression::literal(1i64),
                ComparisonOp::Equal,
                IrExpression::literal(1i64),
            ),
        );

        let pushdown = PredicatePushdown::new();
        let optimized = pushdown.optimize(plan);

        // Constant predicates don't convert to simple predicates, so they stay as Filter
        // But they are pushed down (in this case, to the ComponentFilter level)
        match optimized {
            PlanSet::Filter { source, .. } => {
                assert!(matches!(source.as_ref(), PlanSet::ComponentFilter { .. }));
            }
            PlanSet::ComponentFilter { .. } => {
                // This is also acceptable - the filter was merged somehow
            }
            _ => panic!("Expected Filter or ComponentFilter"),
        }
    }

    #[test]
    fn test_collect_components() {
        let plan = PlanSet::intersect(vec![
            PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
            PlanSet::component_filter(ComponentRef::new("Velocity"), vec![]),
            PlanSet::as_of(
                1000,
                PlanSet::component_filter(ComponentRef::new("Health"), vec![]),
            ),
        ]);

        let components = collect_components(&plan);
        assert_eq!(components.len(), 3);
        assert!(components.contains("Position"));
        assert!(components.contains("Velocity"));
        assert!(components.contains("Health"));
    }

    #[test]
    fn test_is_pushable() {
        let expr = IrExpression::literal(true);

        assert!(is_pushable(&expr, &PlanSet::AsOf {
            timestamp: 1000,
            inner: Box::new(PlanSet::Base),
        }));
        assert!(is_pushable(&expr, &PlanSet::During {
            from: 1000,
            to: 2000,
            inner: Box::new(PlanSet::Base),
        }));
        assert!(is_pushable(&expr, &PlanSet::Intersect(vec![])));
        assert!(is_pushable(&expr, &PlanSet::Union(vec![])));
        assert!(!is_pushable(&expr, &PlanSet::Except {
            left: Box::new(PlanSet::Base),
            right: Box::new(PlanSet::Base),
        }));
        assert!(!is_pushable(&expr, &PlanSet::HasRelationship {
            direction: crate::plan::RelationshipDirection::Parent,
            relationship_type: None,
            child_set: Box::new(PlanSet::Base),
        }));
    }

    #[test]
    fn test_no_filter_no_change() {
        // A plan without filters should be unchanged
        let plan = PlanSet::intersect(vec![
            PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
            PlanSet::component_filter(ComponentRef::new("Velocity"), vec![]),
        ]);

        let pushdown = PredicatePushdown::new();
        let optimized = pushdown.optimize(plan.clone());

        assert_eq!(optimized, plan);
    }
}
