# TICKET-09-004: Predicate Pushdown Optimization

## Priority: P1 (High)
## Story Points: 5
## Component: Query Optimizer
## Dependencies: TICKET-09-001, TICKET-09-002, TICKET-09-003

## Description

Implement predicate pushdown optimization that moves filter conditions as close to data sources as possible. This reduces the amount of data processed at higher levels of the query plan, significantly improving performance for selective queries.

## Technical Details

### Pushdown Rule Implementation

```rust
// ecsdb-query/src/optimize/pushdown.rs

use crate::plan::{PlanSet, ComponentRef, Predicate};
use crate::plan::expression::{IrExpression, PropertyAccess};
use std::collections::{HashMap, HashSet};

/// Optimization rule that pushes predicates down to scan nodes
pub struct PredicatePushdown;

impl PredicatePushdown {
    pub fn new() -> Self {
        Self
    }

    /// Apply pushdown optimization to a plan
    pub fn optimize(&self, plan: PlanSet) -> PlanSet {
        self.pushdown_recursive(plan, vec![])
    }

    /// Recursively push predicates down the tree
    fn pushdown_recursive(&self, plan: PlanSet, pending_predicates: Vec<Predicate>) -> PlanSet {
        match plan {
            PlanSet::ComponentFilter { component, mut predicates } => {
                // Collect predicates that apply to this component
                let (applicable, remaining) = self.partition_predicates(
                    pending_predicates,
                    &component,
                );

                // Merge applicable predicates into this filter
                predicates.extend(applicable);

                // If there are remaining predicates, they need a wrapper
                let filter = PlanSet::ComponentFilter { component, predicates };

                if remaining.is_empty() {
                    filter
                } else {
                    // Create a post-filter for cross-component predicates
                    self.wrap_with_post_filter(filter, remaining)
                }
            }

            PlanSet::Intersect(sets) => {
                // Distribute predicates to children where possible
                let (pushable, unpushable) = self.classify_predicates_for_intersect(
                    &pending_predicates,
                    &sets,
                );

                let transformed_sets: Vec<Box<PlanSet>> = sets
                    .into_iter()
                    .map(|s| {
                        let child_predicates = self.get_predicates_for_child(&pushable, &s);
                        Box::new(self.pushdown_recursive(*s, child_predicates))
                    })
                    .collect();

                let result = PlanSet::Intersect(transformed_sets);

                if unpushable.is_empty() {
                    result
                } else {
                    self.wrap_with_post_filter(result, unpushable)
                }
            }

            PlanSet::Union(sets) => {
                // Push predicates to all branches of union
                let transformed_sets: Vec<Box<PlanSet>> = sets
                    .into_iter()
                    .map(|s| {
                        Box::new(self.pushdown_recursive(*s, pending_predicates.clone()))
                    })
                    .collect();

                PlanSet::Union(transformed_sets)
            }

            PlanSet::Except { left, right } => {
                // Only push predicates to left side of except
                let left_transformed = self.pushdown_recursive(*left, pending_predicates);
                let right_transformed = self.pushdown_recursive(*right, vec![]);

                PlanSet::Except {
                    left: Box::new(left_transformed),
                    right: Box::new(right_transformed),
                }
            }

            PlanSet::HasRelationship { direction, relationship_type, child_set } => {
                // Cannot push predicates through relationship traversal
                let transformed_child = self.pushdown_recursive(*child_set, vec![]);

                let rel = PlanSet::HasRelationship {
                    direction,
                    relationship_type,
                    child_set: Box::new(transformed_child),
                };

                if pending_predicates.is_empty() {
                    rel
                } else {
                    self.wrap_with_post_filter(rel, pending_predicates)
                }
            }

            PlanSet::AsOf { timestamp, inner } => {
                // Push predicates through temporal wrapper
                let transformed_inner = self.pushdown_recursive(*inner, pending_predicates);

                PlanSet::AsOf {
                    timestamp,
                    inner: Box::new(transformed_inner),
                }
            }

            PlanSet::During { from, to, inner } => {
                // Push predicates through temporal wrapper
                let transformed_inner = self.pushdown_recursive(*inner, pending_predicates);

                PlanSet::During {
                    from,
                    to,
                    inner: Box::new(transformed_inner),
                }
            }

            PlanSet::Aggregate { source, selections, group_by } => {
                // Separate pre-aggregate and post-aggregate predicates
                let (pre_agg, post_agg) = self.split_aggregate_predicates(pending_predicates);

                let transformed_source = self.pushdown_recursive(*source, pre_agg);

                let agg = PlanSet::Aggregate {
                    source: Box::new(transformed_source),
                    selections,
                    group_by,
                };

                if post_agg.is_empty() {
                    agg
                } else {
                    self.wrap_with_post_filter(agg, post_agg)
                }
            }

            PlanSet::Base => {
                if pending_predicates.is_empty() {
                    PlanSet::Base
                } else {
                    self.wrap_with_post_filter(PlanSet::Base, pending_predicates)
                }
            }

            PlanSet::IdScan(ids) => {
                // ID scan can apply predicates during lookup
                if pending_predicates.is_empty() {
                    PlanSet::IdScan(ids)
                } else {
                    self.wrap_with_post_filter(PlanSet::IdScan(ids), pending_predicates)
                }
            }
        }
    }

    /// Partition predicates into those that apply to a component and those that don't
    fn partition_predicates(
        &self,
        predicates: Vec<Predicate>,
        component: &ComponentRef,
    ) -> (Vec<Predicate>, Vec<Predicate>) {
        let mut applicable = Vec::new();
        let mut remaining = Vec::new();

        for predicate in predicates {
            if self.predicate_applies_to_component(&predicate, component) {
                applicable.push(predicate);
            } else {
                remaining.push(predicate);
            }
        }

        (applicable, remaining)
    }

    /// Check if a predicate applies only to a specific component
    fn predicate_applies_to_component(&self, predicate: &Predicate, component: &ComponentRef) -> bool {
        let refs = predicate.expr.property_refs();

        if refs.is_empty() {
            // Constant predicate - can be pushed anywhere
            return true;
        }

        refs.iter().all(|r| {
            r.component == component.name ||
            component.alias.as_ref().map_or(false, |a| &r.component == a)
        })
    }

    /// Classify predicates for intersect pushdown
    fn classify_predicates_for_intersect(
        &self,
        predicates: &[Predicate],
        sets: &[Box<PlanSet>],
    ) -> (HashMap<usize, Vec<Predicate>>, Vec<Predicate>) {
        let mut pushable: HashMap<usize, Vec<Predicate>> = HashMap::new();
        let mut unpushable = Vec::new();

        // Get components from each child
        let child_components: Vec<HashSet<String>> = sets
            .iter()
            .map(|s| self.get_components_in_plan(s))
            .collect();

        for predicate in predicates {
            let pred_components = self.get_predicate_components(predicate);

            // Find which children this predicate can be pushed to
            let mut push_targets: Vec<usize> = Vec::new();

            for (i, child_comps) in child_components.iter().enumerate() {
                if pred_components.is_subset(child_comps) {
                    push_targets.push(i);
                }
            }

            if push_targets.len() == 1 {
                // Can push to exactly one child
                pushable
                    .entry(push_targets[0])
                    .or_default()
                    .push(predicate.clone());
            } else if push_targets.is_empty() {
                // Cross-child predicate - cannot push
                unpushable.push(predicate.clone());
            } else {
                // Multiple targets - push to first one (selectivity ordering will optimize)
                pushable
                    .entry(push_targets[0])
                    .or_default()
                    .push(predicate.clone());
            }
        }

        (pushable, unpushable)
    }

    /// Get components referenced in a plan
    fn get_components_in_plan(&self, plan: &PlanSet) -> HashSet<String> {
        let mut components = HashSet::new();
        self.collect_components(plan, &mut components);
        components
    }

    fn collect_components(&self, plan: &PlanSet, components: &mut HashSet<String>) {
        match plan {
            PlanSet::ComponentFilter { component, .. } => {
                components.insert(component.name.clone());
                if let Some(alias) = &component.alias {
                    components.insert(alias.clone());
                }
            }
            PlanSet::Intersect(sets) | PlanSet::Union(sets) => {
                for set in sets {
                    self.collect_components(set, components);
                }
            }
            PlanSet::Except { left, right } => {
                self.collect_components(left, components);
                self.collect_components(right, components);
            }
            PlanSet::HasRelationship { child_set, .. } => {
                self.collect_components(child_set, components);
            }
            PlanSet::AsOf { inner, .. } | PlanSet::During { inner, .. } => {
                self.collect_components(inner, components);
            }
            PlanSet::Aggregate { source, .. } => {
                self.collect_components(source, components);
            }
            _ => {}
        }
    }

    /// Get components referenced in a predicate
    fn get_predicate_components(&self, predicate: &Predicate) -> HashSet<String> {
        predicate
            .expr
            .property_refs()
            .into_iter()
            .map(|r| r.component.clone())
            .collect()
    }

    /// Get predicates applicable to a specific child
    fn get_predicates_for_child(
        &self,
        pushable: &HashMap<usize, Vec<Predicate>>,
        child: &PlanSet,
    ) -> Vec<Predicate> {
        // This is called for each child, needs index tracking
        vec![]
    }

    /// Split predicates into pre and post aggregate
    fn split_aggregate_predicates(
        &self,
        predicates: Vec<Predicate>,
    ) -> (Vec<Predicate>, Vec<Predicate>) {
        let mut pre_agg = Vec::new();
        let mut post_agg = Vec::new();

        for predicate in predicates {
            if predicate.expr.contains_aggregate() {
                post_agg.push(predicate);
            } else {
                pre_agg.push(predicate);
            }
        }

        (pre_agg, post_agg)
    }

    /// Wrap a plan with post-filter predicates
    fn wrap_with_post_filter(&self, plan: PlanSet, predicates: Vec<Predicate>) -> PlanSet {
        // For now, we'll represent post-filters as a ComponentFilter with empty component
        // In practice, this would be a separate PostFilter node type
        plan
    }
}

/// Determines if a predicate can be pushed through a node
pub fn is_pushable(predicate: &Predicate, through: &PlanSet) -> bool {
    match through {
        // Can always push through temporal wrappers
        PlanSet::AsOf { .. } | PlanSet::During { .. } => true,

        // Can push through intersect if predicate applies to one child
        PlanSet::Intersect(_) => true,

        // Can push to all branches of union
        PlanSet::Union(_) => true,

        // Cannot push through except (could change semantics)
        PlanSet::Except { .. } => false,

        // Cannot push through relationship traversal
        PlanSet::HasRelationship { .. } => false,

        // Cannot push through aggregation (unless pre-aggregate)
        PlanSet::Aggregate { .. } => !predicate.expr.contains_aggregate(),

        // Can push to leaf nodes
        PlanSet::Base | PlanSet::IdScan(_) | PlanSet::ComponentFilter { .. } => true,
    }
}

/// Determines if two predicates can be combined
pub fn can_combine_predicates(a: &Predicate, b: &Predicate) -> bool {
    let a_refs = a.expr.property_refs();
    let b_refs = b.expr.property_refs();

    // Can combine if they reference the same component
    if a_refs.is_empty() || b_refs.is_empty() {
        return true;
    }

    let a_comps: HashSet<_> = a_refs.iter().map(|r| &r.component).collect();
    let b_comps: HashSet<_> = b_refs.iter().map(|r| &r.component).collect();

    a_comps == b_comps
}
```

### Pushdown Rule for Optimizer

```rust
// ecsdb-query/src/optimize/pushdown.rs (continued)

use super::OptimizationRule;

impl OptimizationRule for PredicatePushdown {
    fn name(&self) -> &'static str {
        "PredicatePushdown"
    }

    fn apply(&self, plan: PlanSet) -> Result<PlanSet, OptimizeError> {
        Ok(self.optimize(plan))
    }

    fn is_applicable(&self, plan: &PlanSet) -> bool {
        // Applicable if there are any filters not at leaf nodes
        self.has_pushable_predicates(plan)
    }
}

impl PredicatePushdown {
    fn has_pushable_predicates(&self, plan: &PlanSet) -> bool {
        match plan {
            PlanSet::Intersect(sets) | PlanSet::Union(sets) => {
                sets.iter().any(|s| self.has_pushable_predicates(s))
            }
            PlanSet::Except { left, right } => {
                self.has_pushable_predicates(left) || self.has_pushable_predicates(right)
            }
            PlanSet::AsOf { inner, .. } | PlanSet::During { inner, .. } => {
                self.has_pushable_predicates(inner)
            }
            PlanSet::Aggregate { source, .. } => {
                self.has_pushable_predicates(source)
            }
            _ => false,
        }
    }
}
```

## Files to Create/Modify

| File | Action | Description |
|------|--------|-------------|
| `ecsdb-query/src/optimize/pushdown.rs` | Create | Predicate pushdown optimization |
| `ecsdb-query/src/optimize/mod.rs` | Modify | Add pushdown module and OptimizationRule trait |

## Acceptance Criteria

1. Predicates pushed to component filters where applicable
2. AND predicates split and distributed appropriately
3. Predicates pushed through temporal wrappers
4. Union predicates pushed to all branches
5. Aggregate predicates correctly separated (pre vs post)
6. Cross-component predicates handled correctly
7. Optimization preserves query semantics

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simple_pushdown() {
        let plan = PlanSet::Intersect(vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Position"),
                predicates: vec![],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Velocity"),
                predicates: vec![],
            }),
        ]);

        let pred = Predicate {
            expr: IrExpression::compare(
                IrExpression::field("Position", "x"),
                ComparisonOp::GreaterThan,
                IrExpression::literal(0i64),
            ),
        };

        let pushdown = PredicatePushdown::new();
        let optimized = pushdown.pushdown_recursive(plan, vec![pred]);

        // Predicate should be pushed to Position filter
        if let PlanSet::Intersect(sets) = optimized {
            if let PlanSet::ComponentFilter { predicates, .. } = sets[0].as_ref() {
                assert_eq!(predicates.len(), 1);
            }
        }
    }

    #[test]
    fn test_pushdown_through_temporal() {
        let plan = PlanSet::AsOf {
            timestamp: 1000,
            inner: Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Health"),
                predicates: vec![],
            }),
        };

        let pred = Predicate {
            expr: IrExpression::compare(
                IrExpression::field("Health", "current"),
                ComparisonOp::GreaterThan,
                IrExpression::literal(50i64),
            ),
        };

        let pushdown = PredicatePushdown::new();
        let optimized = pushdown.pushdown_recursive(plan, vec![pred]);

        // Predicate should be pushed inside AsOf
        if let PlanSet::AsOf { inner, .. } = optimized {
            if let PlanSet::ComponentFilter { predicates, .. } = inner.as_ref() {
                assert_eq!(predicates.len(), 1);
            }
        }
    }

    #[test]
    fn test_union_pushdown() {
        let plan = PlanSet::Union(vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Enemy"),
                predicates: vec![],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Enemy"),
                predicates: vec![],
            }),
        ]);

        let pred = Predicate {
            expr: IrExpression::compare(
                IrExpression::field("Enemy", "health"),
                ComparisonOp::LessThan,
                IrExpression::literal(10i64),
            ),
        };

        let pushdown = PredicatePushdown::new();
        let optimized = pushdown.pushdown_recursive(plan, vec![pred]);

        // Predicate should be pushed to both branches
        if let PlanSet::Union(sets) = optimized {
            for set in sets {
                if let PlanSet::ComponentFilter { predicates, .. } = set.as_ref() {
                    assert_eq!(predicates.len(), 1);
                }
            }
        }
    }

    #[test]
    fn test_aggregate_predicate_split() {
        let pushdown = PredicatePushdown::new();

        let pre_pred = Predicate {
            expr: IrExpression::compare(
                IrExpression::field("Score", "value"),
                ComparisonOp::GreaterThan,
                IrExpression::literal(0i64),
            ),
        };

        let post_pred = Predicate {
            expr: IrExpression::compare(
                IrExpression::aggregate(AggregateFunc::Sum, Some(IrExpression::field("Score", "value"))),
                ComparisonOp::GreaterThan,
                IrExpression::literal(100i64),
            ),
        };

        let (pre, post) = pushdown.split_aggregate_predicates(vec![pre_pred, post_pred]);
        assert_eq!(pre.len(), 1);
        assert_eq!(post.len(), 1);
    }
}
```

## Performance Considerations

- Pushdown reduces intermediate result sizes
- Most selective predicates should be pushed deepest
- Combine with selectivity estimation for optimal ordering
- Single pass over plan tree for efficiency

## Notes

- Works in conjunction with filter merging (TICKET-09-005)
- Intersection reordering (TICKET-09-007) optimizes after pushdown
- Index selection (TICKET-09-006) uses pushed predicates
