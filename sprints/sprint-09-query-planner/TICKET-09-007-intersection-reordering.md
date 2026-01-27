# TICKET-09-007: Intersection Reordering

## Status: 🟢 Complete

## Priority: P1 (High)
## Story Points: 3
## Component: Query Optimizer
## Dependencies: TICKET-09-001, TICKET-09-004, TICKET-09-005, TICKET-09-006

## Description

Implement intersection reordering optimization that orders the children of intersection (AND) operations by selectivity, placing the most selective operations first. This reduces intermediate result sizes by filtering out rows as early as possible.

## Technical Details

### Reordering Implementation

```rust
// ecsdb-query/src/optimize/reorder.rs

use std::collections::HashMap;
use std::sync::Arc;

use crate::plan::{PlanSet, ComponentRef, Predicate};
use crate::stats::TableStats;
use crate::optimize::index_select::{IndexSelector, SelectivityEstimator};

/// Result of estimating a plan's selectivity and cost
#[derive(Debug, Clone)]
pub struct PlanEstimate {
    /// Estimated selectivity (0.0 to 1.0)
    pub selectivity: f64,
    /// Estimated output rows
    pub estimated_rows: f64,
    /// Estimated cost
    pub estimated_cost: f64,
    /// Whether this plan uses an index
    pub uses_index: bool,
}

impl PlanEstimate {
    pub fn full_scan(rows: f64) -> Self {
        Self {
            selectivity: 1.0,
            estimated_rows: rows,
            estimated_cost: rows,
            uses_index: false,
        }
    }

    pub fn with_selectivity(mut self, selectivity: f64) -> Self {
        self.selectivity = selectivity;
        self.estimated_rows *= selectivity;
        self
    }
}

/// Comparator for ordering plans by selectivity
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderingStrategy {
    /// Order by selectivity (most selective first)
    MostSelectiveFirst,
    /// Order by estimated cost (cheapest first)
    CheapestFirst,
    /// Order by selectivity/cost ratio
    BestRatio,
    /// Prefer indexed operations first
    IndexFirst,
}

impl Default for OrderingStrategy {
    fn default() -> Self {
        OrderingStrategy::MostSelectiveFirst
    }
}

/// Configuration for intersection reordering
#[derive(Debug, Clone)]
pub struct ReorderConfig {
    /// Ordering strategy to use
    pub strategy: OrderingStrategy,
    /// Minimum selectivity difference to trigger reorder
    pub min_selectivity_diff: f64,
    /// Whether to consider index usage
    pub prefer_indexed: bool,
    /// Default row count for unknown tables
    pub default_row_count: f64,
}

impl Default for ReorderConfig {
    fn default() -> Self {
        Self {
            strategy: OrderingStrategy::MostSelectiveFirst,
            min_selectivity_diff: 0.1,
            prefer_indexed: true,
            default_row_count: 10000.0,
        }
    }
}

/// Plan estimator that calculates selectivity and cost
pub struct PlanEstimator {
    /// Table statistics
    stats: HashMap<String, TableStats>,
    /// Selectivity estimator
    selectivity_estimator: SelectivityEstimator,
    /// Configuration
    config: ReorderConfig,
}

impl PlanEstimator {
    pub fn new(
        stats: HashMap<String, TableStats>,
        selectivity_estimator: SelectivityEstimator,
        config: ReorderConfig,
    ) -> Self {
        Self {
            stats,
            selectivity_estimator,
            config,
        }
    }

    /// Estimate the selectivity and cost of a plan
    pub fn estimate(&self, plan: &PlanSet) -> PlanEstimate {
        match plan {
            PlanSet::ComponentFilter { component, predicates } => {
                self.estimate_component_filter(component, predicates)
            }

            PlanSet::Intersect(children) => {
                self.estimate_intersect(children)
            }

            PlanSet::Union(children) => {
                self.estimate_union(children)
            }

            PlanSet::Except { left, right } => {
                self.estimate_except(left, right)
            }

            PlanSet::HasRelationship { child_set, .. } => {
                // Relationship traversal typically reduces rows
                let child_est = self.estimate(child_set);
                PlanEstimate {
                    selectivity: child_est.selectivity * 0.5,
                    estimated_rows: child_est.estimated_rows * 0.5,
                    estimated_cost: child_est.estimated_cost * 1.5,
                    uses_index: child_est.uses_index,
                }
            }

            PlanSet::AsOf { inner, .. } | PlanSet::During { inner, .. } => {
                self.estimate(inner)
            }

            PlanSet::Base => {
                PlanEstimate::full_scan(self.config.default_row_count)
            }

            PlanSet::IdScan(ids) => {
                PlanEstimate {
                    selectivity: ids.len() as f64 / self.config.default_row_count,
                    estimated_rows: ids.len() as f64,
                    estimated_cost: ids.len() as f64,
                    uses_index: true,
                }
            }

            PlanSet::IndexScan { estimated_cost, .. } => {
                PlanEstimate {
                    selectivity: 0.1, // Default; should be passed through
                    estimated_rows: self.config.default_row_count * 0.1,
                    estimated_cost: *estimated_cost,
                    uses_index: true,
                }
            }

            _ => PlanEstimate::full_scan(self.config.default_row_count),
        }
    }

    fn estimate_component_filter(
        &self,
        component: &ComponentRef,
        predicates: &[Predicate],
    ) -> PlanEstimate {
        let row_count = self.stats
            .get(&component.name)
            .map(|s| s.row_count as f64)
            .unwrap_or(self.config.default_row_count);

        if predicates.is_empty() {
            return PlanEstimate::full_scan(row_count);
        }

        // Calculate combined selectivity (assuming independence)
        let selectivity: f64 = predicates
            .iter()
            .map(|p| self.selectivity_estimator.estimate(p, &component.name))
            .product();

        let estimated_rows = row_count * selectivity;

        PlanEstimate {
            selectivity,
            estimated_rows,
            estimated_cost: estimated_rows + row_count * 0.01, // Base scan + filter cost
            uses_index: false, // Will be updated by index selection
        }
    }

    fn estimate_intersect(&self, children: &[Box<PlanSet>]) -> PlanEstimate {
        if children.is_empty() {
            return PlanEstimate::full_scan(0.0);
        }

        let child_estimates: Vec<_> = children
            .iter()
            .map(|c| self.estimate(c))
            .collect();

        // Intersection selectivity is the product
        let combined_selectivity: f64 = child_estimates
            .iter()
            .map(|e| e.selectivity)
            .product();

        // Output rows is min(child_rows) * combined_selectivity
        let min_rows = child_estimates
            .iter()
            .map(|e| e.estimated_rows)
            .fold(f64::MAX, f64::min);

        // Cost is sum of child costs
        let total_cost: f64 = child_estimates
            .iter()
            .map(|e| e.estimated_cost)
            .sum();

        PlanEstimate {
            selectivity: combined_selectivity,
            estimated_rows: min_rows * combined_selectivity,
            estimated_cost: total_cost,
            uses_index: child_estimates.iter().any(|e| e.uses_index),
        }
    }

    fn estimate_union(&self, children: &[Box<PlanSet>]) -> PlanEstimate {
        if children.is_empty() {
            return PlanEstimate::full_scan(0.0);
        }

        let child_estimates: Vec<_> = children
            .iter()
            .map(|c| self.estimate(c))
            .collect();

        // Union selectivity is sum minus overlap (approximate)
        let combined_selectivity: f64 = child_estimates
            .iter()
            .map(|e| e.selectivity)
            .sum::<f64>()
            .min(1.0);

        let total_rows: f64 = child_estimates
            .iter()
            .map(|e| e.estimated_rows)
            .sum();

        let total_cost: f64 = child_estimates
            .iter()
            .map(|e| e.estimated_cost)
            .sum();

        PlanEstimate {
            selectivity: combined_selectivity,
            estimated_rows: total_rows,
            estimated_cost: total_cost,
            uses_index: child_estimates.iter().all(|e| e.uses_index),
        }
    }

    fn estimate_except(&self, left: &PlanSet, right: &PlanSet) -> PlanEstimate {
        let left_est = self.estimate(left);
        let right_est = self.estimate(right);

        // Except removes matching rows
        let selectivity = left_est.selectivity * (1.0 - right_est.selectivity);

        PlanEstimate {
            selectivity,
            estimated_rows: left_est.estimated_rows * (1.0 - right_est.selectivity),
            estimated_cost: left_est.estimated_cost + right_est.estimated_cost,
            uses_index: left_est.uses_index,
        }
    }
}

/// Intersection reordering optimization rule
pub struct IntersectionReorder {
    estimator: PlanEstimator,
    config: ReorderConfig,
}

impl IntersectionReorder {
    pub fn new(estimator: PlanEstimator) -> Self {
        let config = estimator.config.clone();
        Self { estimator, config }
    }

    pub fn with_strategy(mut self, strategy: OrderingStrategy) -> Self {
        self.config.strategy = strategy;
        self
    }

    /// Apply reordering optimization to a plan
    pub fn optimize(&self, plan: PlanSet) -> PlanSet {
        self.reorder_recursive(plan)
    }

    fn reorder_recursive(&self, plan: PlanSet) -> PlanSet {
        match plan {
            PlanSet::Intersect(children) => {
                // First, recursively optimize children
                let optimized_children: Vec<Box<PlanSet>> = children
                    .into_iter()
                    .map(|c| Box::new(self.reorder_recursive(*c)))
                    .collect();

                // Then reorder based on estimates
                let reordered = self.reorder_children(optimized_children);

                PlanSet::Intersect(reordered)
            }

            PlanSet::Union(children) => {
                // Just optimize children, don't reorder unions
                PlanSet::Union(
                    children
                        .into_iter()
                        .map(|c| Box::new(self.reorder_recursive(*c)))
                        .collect()
                )
            }

            PlanSet::Except { left, right } => {
                PlanSet::Except {
                    left: Box::new(self.reorder_recursive(*left)),
                    right: Box::new(self.reorder_recursive(*right)),
                }
            }

            PlanSet::HasRelationship { direction, relationship_type, child_set } => {
                PlanSet::HasRelationship {
                    direction,
                    relationship_type,
                    child_set: Box::new(self.reorder_recursive(*child_set)),
                }
            }

            PlanSet::AsOf { timestamp, inner } => {
                PlanSet::AsOf {
                    timestamp,
                    inner: Box::new(self.reorder_recursive(*inner)),
                }
            }

            PlanSet::During { from, to, inner } => {
                PlanSet::During {
                    from,
                    to,
                    inner: Box::new(self.reorder_recursive(*inner)),
                }
            }

            PlanSet::Aggregate { source, selections, group_by } => {
                PlanSet::Aggregate {
                    source: Box::new(self.reorder_recursive(*source)),
                    selections,
                    group_by,
                }
            }

            other => other,
        }
    }

    fn reorder_children(&self, mut children: Vec<Box<PlanSet>>) -> Vec<Box<PlanSet>> {
        if children.len() <= 1 {
            return children;
        }

        // Calculate estimates for each child
        let mut estimates: Vec<(usize, PlanEstimate)> = children
            .iter()
            .enumerate()
            .map(|(i, c)| (i, self.estimator.estimate(c)))
            .collect();

        // Sort by strategy
        match self.config.strategy {
            OrderingStrategy::MostSelectiveFirst => {
                estimates.sort_by(|a, b| {
                    a.1.selectivity.partial_cmp(&b.1.selectivity)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            OrderingStrategy::CheapestFirst => {
                estimates.sort_by(|a, b| {
                    a.1.estimated_cost.partial_cmp(&b.1.estimated_cost)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            OrderingStrategy::BestRatio => {
                estimates.sort_by(|a, b| {
                    let ratio_a = a.1.selectivity / a.1.estimated_cost.max(0.001);
                    let ratio_b = b.1.selectivity / b.1.estimated_cost.max(0.001);
                    ratio_a.partial_cmp(&ratio_b)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            OrderingStrategy::IndexFirst => {
                estimates.sort_by(|a, b| {
                    match (a.1.uses_index, b.1.uses_index) {
                        (true, false) => std::cmp::Ordering::Less,
                        (false, true) => std::cmp::Ordering::Greater,
                        _ => a.1.selectivity.partial_cmp(&b.1.selectivity)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    }
                });
            }
        }

        // Check if reordering makes a significant difference
        let original_order: Vec<usize> = (0..children.len()).collect();
        let new_order: Vec<usize> = estimates.iter().map(|(i, _)| *i).collect();

        if original_order == new_order {
            return children;
        }

        // Check selectivity difference threshold
        if estimates.len() >= 2 {
            let first_sel = estimates[0].1.selectivity;
            let last_sel = estimates.last().unwrap().1.selectivity;
            if (last_sel - first_sel).abs() < self.config.min_selectivity_diff {
                return children;
            }
        }

        // Reorder children
        let mut reordered = Vec::with_capacity(children.len());
        for (idx, _) in estimates {
            reordered.push(std::mem::take(&mut children[idx]));
        }

        reordered
    }
}

/// Convenience function to create reorder with default settings
pub fn reorder_intersections(
    plan: PlanSet,
    stats: HashMap<String, TableStats>,
) -> PlanSet {
    let estimator = PlanEstimator::new(
        stats,
        SelectivityEstimator::new(),
        ReorderConfig::default(),
    );

    let reorder = IntersectionReorder::new(estimator);
    reorder.optimize(plan)
}
```

## Files to Create/Modify

| File | Action | Description |
|------|--------|-------------|
| `ecsdb-query/src/optimize/reorder.rs` | Create | Intersection reordering logic |
| `ecsdb-query/src/optimize/mod.rs` | Modify | Add reorder module |

## Acceptance Criteria

1. Intersections reordered by selectivity (most selective first)
2. Multiple ordering strategies available
3. Recursive application to nested intersections
4. Threshold-based reordering (skip if minimal difference)
5. Index preference option (indexed operations first)
6. Preserves semantic equivalence

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simple_reorder() {
        let plan = PlanSet::Intersect(vec![
            // Low selectivity (matches many rows)
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Active"),
                predicates: vec![Predicate {
                    expr: IrExpression::compare(
                        IrExpression::field("Active", "is_active"),
                        ComparisonOp::Equal,
                        IrExpression::literal(true),
                    ),
                }],
            }),
            // High selectivity (matches few rows)
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Rare"),
                predicates: vec![Predicate {
                    expr: IrExpression::compare(
                        IrExpression::field("Rare", "type"),
                        ComparisonOp::Equal,
                        IrExpression::literal("legendary"),
                    ),
                }],
            }),
        ]);

        let mut stats = HashMap::new();
        stats.insert("Active".to_string(), TableStats {
            row_count: 10000,
            column_stats: {
                let mut cs = HashMap::new();
                cs.insert("Active.is_active".to_string(), ColumnStats {
                    distinct_values: 2,
                    null_count: 0,
                    histogram: None,
                });
                cs
            },
        });
        stats.insert("Rare".to_string(), TableStats {
            row_count: 10000,
            column_stats: {
                let mut cs = HashMap::new();
                cs.insert("Rare.type".to_string(), ColumnStats {
                    distinct_values: 100,
                    null_count: 0,
                    histogram: None,
                });
                cs
            },
        });

        let reordered = reorder_intersections(plan, stats);

        // Rare should come first (higher selectivity = fewer matches)
        if let PlanSet::Intersect(children) = reordered {
            if let PlanSet::ComponentFilter { component, .. } = children[0].as_ref() {
                assert_eq!(component.name, "Rare");
            }
        }
    }

    #[test]
    fn test_index_first_strategy() {
        let mut stats = HashMap::new();
        stats.insert("Test".to_string(), TableStats {
            row_count: 10000,
            column_stats: HashMap::new(),
        });

        let estimator = PlanEstimator::new(
            stats,
            SelectivityEstimator::new(),
            ReorderConfig::default(),
        );

        let reorder = IntersectionReorder::new(estimator)
            .with_strategy(OrderingStrategy::IndexFirst);

        // Create plan with indexed and non-indexed children
        // Indexed should come first with IndexFirst strategy
    }

    #[test]
    fn test_preserves_semantics() {
        // Reordering should not change query results
        let plan = PlanSet::Intersect(vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("A"),
                predicates: vec![],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("B"),
                predicates: vec![],
            }),
        ]);

        let reordered = reorder_intersections(plan.clone(), HashMap::new());

        // Both should result in same entity set (just different order)
    }

    #[test]
    fn test_nested_intersections() {
        let plan = PlanSet::Intersect(vec![
            Box::new(PlanSet::Intersect(vec![
                Box::new(PlanSet::ComponentFilter {
                    component: ComponentRef::new("A"),
                    predicates: vec![],
                }),
                Box::new(PlanSet::ComponentFilter {
                    component: ComponentRef::new("B"),
                    predicates: vec![],
                }),
            ])),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("C"),
                predicates: vec![],
            }),
        ]);

        let reordered = reorder_intersections(plan, HashMap::new());

        // Should recursively reorder nested intersections
    }
}
```

## Performance Considerations

- Early filtering reduces data passed to subsequent operations
- Consider cost of reordering vs benefit
- Cache estimates for repeated subplans
- Consider correlation between predicates

## Notes

- Applied after index selection (TICKET-09-006)
- Order matters for short-circuit evaluation
- Statistics quality affects reordering decisions
- May interact with executor pipelining
