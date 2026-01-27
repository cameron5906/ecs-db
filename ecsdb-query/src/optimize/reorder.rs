//! Intersection reordering optimization.
//!
//! This module implements intersection reordering that orders the children
//! of intersection (AND) operations by selectivity, placing the most selective
//! operations first. This reduces intermediate result sizes by filtering out
//! rows as early as possible.
//!
//! # Overview
//!
//! Intersection reordering evaluates the selectivity of each child in an
//! intersection and reorders them so that the most selective operations
//! (those that filter out the most rows) are executed first.
//!
//! # Examples
//!
//! ```rust
//! use ecsdb_query::optimize::reorder::{IntersectionReorder, PlanEstimator, ReorderConfig, OrderingStrategy};
//! use ecsdb_query::optimize::index_select::SelectivityEstimator;
//! use ecsdb_query::plan::{PlanSet, ComponentRef, Predicate};
//! use std::collections::HashMap;
//!
//! // Create a plan estimator
//! let estimator = PlanEstimator::new(
//!     HashMap::new(),
//!     SelectivityEstimator::new(),
//!     ReorderConfig::default(),
//! );
//!
//! // Create the reorder optimizer
//! let reorder = IntersectionReorder::new(estimator);
//!
//! // Optimize a plan
//! let plan = PlanSet::intersect(vec![
//!     PlanSet::component_filter(ComponentRef::new("A"), vec![]),
//!     PlanSet::component_filter(ComponentRef::new("B"), vec![]),
//! ]);
//!
//! let optimized = reorder.optimize(plan);
//! ```

use std::collections::HashMap;

use crate::plan::{ComponentRef, PlanSet, Predicate};
use crate::stats::TableStats;

use super::index_select::SelectivityEstimator;
use super::{OptimizationRule, OptimizeError};

/// Result of estimating a plan's selectivity and cost.
#[derive(Debug, Clone)]
pub struct PlanEstimate {
    /// Estimated selectivity (0.0 to 1.0).
    pub selectivity: f64,
    /// Estimated output rows.
    pub estimated_rows: f64,
    /// Estimated cost.
    pub estimated_cost: f64,
    /// Whether this plan uses an index.
    pub uses_index: bool,
}

impl PlanEstimate {
    /// Create an estimate for a full scan.
    pub fn full_scan(rows: f64) -> Self {
        Self {
            selectivity: 1.0,
            estimated_rows: rows,
            estimated_cost: rows,
            uses_index: false,
        }
    }

    /// Create an estimate with a given selectivity applied.
    pub fn with_selectivity(mut self, selectivity: f64) -> Self {
        self.selectivity = selectivity;
        self.estimated_rows *= selectivity;
        self
    }

    /// Create an estimate with a given cost.
    pub fn with_cost(mut self, cost: f64) -> Self {
        self.estimated_cost = cost;
        self
    }

    /// Mark this estimate as using an index.
    pub fn with_index(mut self) -> Self {
        self.uses_index = true;
        self
    }
}

impl Default for PlanEstimate {
    fn default() -> Self {
        Self::full_scan(10000.0)
    }
}

/// Comparator for ordering plans by selectivity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OrderingStrategy {
    /// Order by selectivity (most selective first).
    #[default]
    MostSelectiveFirst,
    /// Order by estimated cost (cheapest first).
    CheapestFirst,
    /// Order by selectivity/cost ratio.
    BestRatio,
    /// Prefer indexed operations first.
    IndexFirst,
}

/// Configuration for intersection reordering.
#[derive(Debug, Clone)]
pub struct ReorderConfig {
    /// Ordering strategy to use.
    pub strategy: OrderingStrategy,
    /// Minimum selectivity difference to trigger reorder.
    pub min_selectivity_diff: f64,
    /// Whether to consider index usage.
    pub prefer_indexed: bool,
    /// Default row count for unknown tables.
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

impl ReorderConfig {
    /// Create a new reorder config with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the ordering strategy.
    pub fn with_strategy(mut self, strategy: OrderingStrategy) -> Self {
        self.strategy = strategy;
        self
    }

    /// Set the minimum selectivity difference.
    pub fn with_min_selectivity_diff(mut self, diff: f64) -> Self {
        self.min_selectivity_diff = diff;
        self
    }

    /// Set whether to prefer indexed operations.
    pub fn with_prefer_indexed(mut self, prefer: bool) -> Self {
        self.prefer_indexed = prefer;
        self
    }

    /// Set the default row count.
    pub fn with_default_row_count(mut self, count: f64) -> Self {
        self.default_row_count = count;
        self
    }
}

/// Plan estimator that calculates selectivity and cost.
pub struct PlanEstimator {
    /// Table statistics.
    stats: HashMap<String, TableStats>,
    /// Selectivity estimator.
    selectivity_estimator: SelectivityEstimator,
    /// Configuration.
    config: ReorderConfig,
}

impl PlanEstimator {
    /// Create a new plan estimator.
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

    /// Get the configuration.
    pub fn config(&self) -> &ReorderConfig {
        &self.config
    }

    /// Estimate the selectivity and cost of a plan.
    pub fn estimate(&self, plan: &PlanSet) -> PlanEstimate {
        match plan {
            PlanSet::ComponentFilter {
                component,
                predicates,
            } => self.estimate_component_filter(component, predicates),

            PlanSet::Intersect(children) => self.estimate_intersect(children),

            PlanSet::Union(children) => self.estimate_union(children),

            PlanSet::Except { left, right } => self.estimate_except(left, right),

            PlanSet::HasRelationship { child_set, .. } => {
                let child_est = self.estimate(child_set);
                PlanEstimate {
                    selectivity: child_est.selectivity * 0.5,
                    estimated_rows: child_est.estimated_rows * 0.5,
                    estimated_cost: child_est.estimated_cost * 1.5,
                    uses_index: child_est.uses_index,
                }
            }

            PlanSet::AsOf { inner, .. } | PlanSet::During { inner, .. } => self.estimate(inner),

            PlanSet::Base => PlanEstimate::full_scan(self.config.default_row_count),

            PlanSet::IdScan(ids) => PlanEstimate {
                selectivity: ids.len() as f64 / self.config.default_row_count,
                estimated_rows: ids.len() as f64,
                estimated_cost: ids.len() as f64,
                uses_index: true,
            },

            PlanSet::IndexScan { estimated_cost, .. } => PlanEstimate {
                selectivity: 0.1,
                estimated_rows: self.config.default_row_count * 0.1,
                estimated_cost: *estimated_cost,
                uses_index: true,
            },

            PlanSet::Filter { source, condition } => {
                let source_est = self.estimate(source);
                let selectivity =
                    self.selectivity_estimator.estimate_expression(condition, "");
                PlanEstimate {
                    selectivity: source_est.selectivity * selectivity,
                    estimated_rows: source_est.estimated_rows * selectivity,
                    estimated_cost: source_est.estimated_cost + source_est.estimated_rows * 0.01,
                    uses_index: source_est.uses_index,
                }
            }

            PlanSet::Aggregate { source, .. } => {
                let source_est = self.estimate(source);
                PlanEstimate {
                    selectivity: source_est.selectivity,
                    estimated_rows: source_est.estimated_rows * 0.1,
                    estimated_cost: source_est.estimated_cost + source_est.estimated_rows * 0.1,
                    uses_index: source_est.uses_index,
                }
            }

            PlanSet::OwnedBy { inner, .. } | PlanSet::CreatedBy { inner, .. } => {
                let inner_est = self.estimate(inner);
                PlanEstimate {
                    selectivity: inner_est.selectivity * 0.1,
                    estimated_rows: inner_est.estimated_rows * 0.1,
                    estimated_cost: inner_est.estimated_cost + inner_est.estimated_rows * 0.01,
                    uses_index: inner_est.uses_index,
                }
            }

            PlanSet::Changed { .. } => PlanEstimate {
                selectivity: 0.1,
                estimated_rows: self.config.default_row_count * 0.1,
                estimated_cost: self.config.default_row_count * 0.1,
                uses_index: false,
            },
        }
    }

    fn estimate_component_filter(
        &self,
        component: &ComponentRef,
        predicates: &[Predicate],
    ) -> PlanEstimate {
        let row_count = self
            .stats
            .get(&component.name)
            .map(|s| s.row_count as f64)
            .unwrap_or(self.config.default_row_count);

        if predicates.is_empty() {
            return PlanEstimate::full_scan(row_count);
        }

        let selectivity: f64 = predicates
            .iter()
            .map(|p| self.selectivity_estimator.estimate(p, &component.name))
            .product();

        let estimated_rows = row_count * selectivity;

        PlanEstimate {
            selectivity,
            estimated_rows,
            estimated_cost: estimated_rows + row_count * 0.01,
            uses_index: false,
        }
    }

    #[allow(clippy::vec_box)]
    fn estimate_intersect(&self, children: &[Box<PlanSet>]) -> PlanEstimate {
        if children.is_empty() {
            return PlanEstimate::full_scan(0.0);
        }

        let child_estimates: Vec<_> = children.iter().map(|c| self.estimate(c)).collect();

        let combined_selectivity: f64 = child_estimates.iter().map(|e| e.selectivity).product();

        let min_rows = child_estimates
            .iter()
            .map(|e| e.estimated_rows)
            .fold(f64::MAX, f64::min);

        let total_cost: f64 = child_estimates.iter().map(|e| e.estimated_cost).sum();

        PlanEstimate {
            selectivity: combined_selectivity,
            estimated_rows: min_rows * combined_selectivity,
            estimated_cost: total_cost,
            uses_index: child_estimates.iter().any(|e| e.uses_index),
        }
    }

    #[allow(clippy::vec_box)]
    fn estimate_union(&self, children: &[Box<PlanSet>]) -> PlanEstimate {
        if children.is_empty() {
            return PlanEstimate::full_scan(0.0);
        }

        let child_estimates: Vec<_> = children.iter().map(|c| self.estimate(c)).collect();

        let combined_selectivity: f64 = child_estimates
            .iter()
            .map(|e| e.selectivity)
            .sum::<f64>()
            .min(1.0);

        let total_rows: f64 = child_estimates.iter().map(|e| e.estimated_rows).sum();

        let total_cost: f64 = child_estimates.iter().map(|e| e.estimated_cost).sum();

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

        let selectivity = left_est.selectivity * (1.0 - right_est.selectivity);

        PlanEstimate {
            selectivity,
            estimated_rows: left_est.estimated_rows * (1.0 - right_est.selectivity),
            estimated_cost: left_est.estimated_cost + right_est.estimated_cost,
            uses_index: left_est.uses_index,
        }
    }
}

/// Intersection reordering optimization rule.
pub struct IntersectionReorder {
    estimator: PlanEstimator,
    config: ReorderConfig,
}

impl IntersectionReorder {
    /// Create a new intersection reorder optimizer.
    pub fn new(estimator: PlanEstimator) -> Self {
        let config = estimator.config.clone();
        Self { estimator, config }
    }

    /// Set the ordering strategy.
    pub fn with_strategy(mut self, strategy: OrderingStrategy) -> Self {
        self.config.strategy = strategy;
        self
    }

    /// Set the minimum selectivity difference.
    pub fn with_min_selectivity_diff(mut self, diff: f64) -> Self {
        self.config.min_selectivity_diff = diff;
        self
    }

    /// Apply reordering optimization to a plan.
    pub fn optimize(&self, plan: PlanSet) -> PlanSet {
        self.reorder_recursive(plan)
    }

    fn reorder_recursive(&self, plan: PlanSet) -> PlanSet {
        match plan {
            PlanSet::Intersect(children) => {
                let optimized_children: Vec<Box<PlanSet>> = children
                    .into_iter()
                    .map(|c| Box::new(self.reorder_recursive(*c)))
                    .collect();

                let reordered = self.reorder_children(optimized_children);

                PlanSet::Intersect(reordered)
            }

            PlanSet::Union(children) => PlanSet::Union(
                children
                    .into_iter()
                    .map(|c| Box::new(self.reorder_recursive(*c)))
                    .collect(),
            ),

            PlanSet::Except { left, right } => PlanSet::Except {
                left: Box::new(self.reorder_recursive(*left)),
                right: Box::new(self.reorder_recursive(*right)),
            },

            PlanSet::HasRelationship {
                direction,
                relationship_type,
                child_set,
            } => PlanSet::HasRelationship {
                direction,
                relationship_type,
                child_set: Box::new(self.reorder_recursive(*child_set)),
            },

            PlanSet::AsOf { timestamp, inner } => PlanSet::AsOf {
                timestamp,
                inner: Box::new(self.reorder_recursive(*inner)),
            },

            PlanSet::During { from, to, inner } => PlanSet::During {
                from,
                to,
                inner: Box::new(self.reorder_recursive(*inner)),
            },

            PlanSet::Aggregate {
                source,
                selections,
                group_by,
            } => PlanSet::Aggregate {
                source: Box::new(self.reorder_recursive(*source)),
                selections,
                group_by,
            },

            PlanSet::OwnedBy { user_id, inner } => PlanSet::OwnedBy {
                user_id,
                inner: Box::new(self.reorder_recursive(*inner)),
            },

            PlanSet::CreatedBy { user_id, inner } => PlanSet::CreatedBy {
                user_id,
                inner: Box::new(self.reorder_recursive(*inner)),
            },

            PlanSet::Filter { source, condition } => PlanSet::Filter {
                source: Box::new(self.reorder_recursive(*source)),
                condition,
            },

            other => other,
        }
    }

    #[allow(clippy::vec_box)]
    fn reorder_children(&self, children: Vec<Box<PlanSet>>) -> Vec<Box<PlanSet>> {
        if children.len() <= 1 {
            return children;
        }

        let mut estimates: Vec<(usize, PlanEstimate)> = children
            .iter()
            .enumerate()
            .map(|(i, c)| (i, self.estimator.estimate(c)))
            .collect();

        match self.config.strategy {
            OrderingStrategy::MostSelectiveFirst => {
                estimates.sort_by(|a, b| {
                    a.1.selectivity
                        .partial_cmp(&b.1.selectivity)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            OrderingStrategy::CheapestFirst => {
                estimates.sort_by(|a, b| {
                    a.1.estimated_cost
                        .partial_cmp(&b.1.estimated_cost)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            OrderingStrategy::BestRatio => {
                estimates.sort_by(|a, b| {
                    let ratio_a = a.1.selectivity / a.1.estimated_cost.max(0.001);
                    let ratio_b = b.1.selectivity / b.1.estimated_cost.max(0.001);
                    ratio_a
                        .partial_cmp(&ratio_b)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            OrderingStrategy::IndexFirst => {
                estimates.sort_by(|a, b| {
                    match (a.1.uses_index, b.1.uses_index) {
                        (true, false) => std::cmp::Ordering::Less,
                        (false, true) => std::cmp::Ordering::Greater,
                        _ => a
                            .1
                            .selectivity
                            .partial_cmp(&b.1.selectivity)
                            .unwrap_or(std::cmp::Ordering::Equal),
                    }
                });
            }
        }

        let original_order: Vec<usize> = (0..children.len()).collect();
        let new_order: Vec<usize> = estimates.iter().map(|(i, _)| *i).collect();

        if original_order == new_order {
            return children;
        }

        if estimates.len() >= 2 {
            let first_sel = estimates[0].1.selectivity;
            let last_sel = estimates.last().unwrap().1.selectivity;
            if (last_sel - first_sel).abs() < self.config.min_selectivity_diff {
                return children;
            }
        }

        // Reorder children by creating a new vec with the sorted order
        let indices: Vec<usize> = estimates.iter().map(|(i, _)| *i).collect();
        let mut indexed_children: Vec<(usize, Box<PlanSet>)> =
            children.into_iter().enumerate().collect();

        let mut reordered = Vec::with_capacity(indexed_children.len());
        for target_idx in indices {
            let pos = indexed_children
                .iter()
                .position(|(i, _)| *i == target_idx)
                .unwrap();
            let (_, child) = indexed_children.remove(pos);
            reordered.push(child);
        }

        reordered
    }
}

impl OptimizationRule for IntersectionReorder {
    fn name(&self) -> &'static str {
        "IntersectionReorder"
    }

    fn is_applicable(&self, plan: &PlanSet) -> bool {
        has_intersect(plan)
    }

    fn apply(&self, plan: PlanSet) -> Result<PlanSet, OptimizeError> {
        Ok(self.optimize(plan))
    }
}

/// Check if a plan contains any Intersect nodes.
fn has_intersect(plan: &PlanSet) -> bool {
    match plan {
        PlanSet::Intersect(_) => true,
        PlanSet::Union(sets) => sets.iter().any(|s| has_intersect(s)),
        PlanSet::Except { left, right } => has_intersect(left) || has_intersect(right),
        PlanSet::HasRelationship { child_set, .. } => has_intersect(child_set),
        PlanSet::AsOf { inner, .. }
        | PlanSet::During { inner, .. }
        | PlanSet::OwnedBy { inner, .. }
        | PlanSet::CreatedBy { inner, .. } => has_intersect(inner),
        PlanSet::Aggregate { source, .. } | PlanSet::Filter { source, .. } => has_intersect(source),
        _ => false,
    }
}

/// Convenience function to create reorder with default settings.
pub fn reorder_intersections(plan: PlanSet, stats: HashMap<String, TableStats>) -> PlanSet {
    let estimator = PlanEstimator::new(stats, SelectivityEstimator::new(), ReorderConfig::default());

    let reorder = IntersectionReorder::new(estimator);
    reorder.optimize(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::expression::{ComparisonOp, IrExpression};
    use crate::stats::ColumnStats;

    #[test]
    fn test_plan_estimate_full_scan() {
        let est = PlanEstimate::full_scan(10000.0);
        assert!((est.selectivity - 1.0).abs() < 0.001);
        assert!((est.estimated_rows - 10000.0).abs() < 0.001);
        assert!(!est.uses_index);
    }

    #[test]
    fn test_plan_estimate_with_selectivity() {
        let est = PlanEstimate::full_scan(10000.0).with_selectivity(0.1);
        assert!((est.selectivity - 0.1).abs() < 0.001);
        assert!((est.estimated_rows - 1000.0).abs() < 0.001);
    }

    #[test]
    fn test_plan_estimate_with_index() {
        let est = PlanEstimate::full_scan(10000.0).with_index();
        assert!(est.uses_index);
    }

    #[test]
    fn test_ordering_strategy_default() {
        let strategy = OrderingStrategy::default();
        assert_eq!(strategy, OrderingStrategy::MostSelectiveFirst);
    }

    #[test]
    fn test_reorder_config_default() {
        let config = ReorderConfig::default();
        assert_eq!(config.strategy, OrderingStrategy::MostSelectiveFirst);
        assert!((config.min_selectivity_diff - 0.1).abs() < 0.001);
        assert!(config.prefer_indexed);
        assert!((config.default_row_count - 10000.0).abs() < 0.001);
    }

    #[test]
    fn test_reorder_config_builder() {
        let config = ReorderConfig::new()
            .with_strategy(OrderingStrategy::CheapestFirst)
            .with_min_selectivity_diff(0.05)
            .with_prefer_indexed(false)
            .with_default_row_count(5000.0);

        assert_eq!(config.strategy, OrderingStrategy::CheapestFirst);
        assert!((config.min_selectivity_diff - 0.05).abs() < 0.001);
        assert!(!config.prefer_indexed);
        assert!((config.default_row_count - 5000.0).abs() < 0.001);
    }

    #[test]
    fn test_plan_estimator_base() {
        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::default(),
        );

        let plan = PlanSet::Base;
        let est = estimator.estimate(&plan);

        assert!((est.selectivity - 1.0).abs() < 0.001);
        assert!((est.estimated_rows - 10000.0).abs() < 0.001);
    }

    #[test]
    fn test_plan_estimator_id_scan() {
        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::default(),
        );

        let ids = vec![uuid::Uuid::new_v4(), uuid::Uuid::new_v4()];
        let plan = PlanSet::IdScan(ids);
        let est = estimator.estimate(&plan);

        assert!((est.estimated_rows - 2.0).abs() < 0.001);
        assert!(est.uses_index);
    }

    #[test]
    fn test_plan_estimator_component_filter_no_predicates() {
        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::default(),
        );

        let plan = PlanSet::component_filter(ComponentRef::new("Position"), vec![]);
        let est = estimator.estimate(&plan);

        assert!((est.selectivity - 1.0).abs() < 0.001);
    }

    #[test]
    fn test_plan_estimator_component_filter_with_predicates() {
        let mut stats = HashMap::new();
        let mut col_stats = HashMap::new();
        col_stats.insert("x".to_string(), ColumnStats::new(100, 0));
        stats.insert(
            "Position".to_string(),
            TableStats::new(10000).with_column_stats(col_stats),
        );

        let estimator = PlanEstimator::new(
            stats,
            SelectivityEstimator::with_stats(HashMap::new()),
            ReorderConfig::default(),
        );

        let plan = PlanSet::component_filter(
            ComponentRef::new("Position"),
            vec![Predicate::eq("x", 50i64)],
        );
        let est = estimator.estimate(&plan);

        assert!(est.selectivity < 1.0);
    }

    #[test]
    fn test_plan_estimator_intersect() {
        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::default(),
        );

        let plan = PlanSet::intersect(vec![
            PlanSet::component_filter(ComponentRef::new("A"), vec![Predicate::eq("x", 1i64)]),
            PlanSet::component_filter(ComponentRef::new("B"), vec![Predicate::eq("y", 2i64)]),
        ]);

        let est = estimator.estimate(&plan);

        assert!(est.selectivity < 1.0);
    }

    #[test]
    fn test_plan_estimator_union() {
        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::default(),
        );

        let plan = PlanSet::union(vec![
            PlanSet::component_filter(ComponentRef::new("A"), vec![Predicate::eq("x", 1i64)]),
            PlanSet::component_filter(ComponentRef::new("B"), vec![Predicate::eq("y", 2i64)]),
        ]);

        let est = estimator.estimate(&plan);

        assert!(est.selectivity <= 1.0);
        assert!(est.selectivity > 0.0);
    }

    #[test]
    fn test_plan_estimator_except() {
        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::default(),
        );

        let plan = PlanSet::except(
            PlanSet::component_filter(ComponentRef::new("Entity"), vec![]),
            PlanSet::component_filter(ComponentRef::new("Dead"), vec![Predicate::eq("x", 1i64)]),
        );

        let est = estimator.estimate(&plan);

        assert!(est.selectivity > 0.0);
    }

    #[test]
    fn test_simple_reorder() {
        let plan = PlanSet::Intersect(vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Active"),
                predicates: vec![Predicate::eq("is_active", true)],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Rare"),
                predicates: vec![Predicate::eq("type", "legendary")],
            }),
        ]);

        let mut stats = HashMap::new();
        let mut active_col_stats = HashMap::new();
        active_col_stats.insert("is_active".to_string(), ColumnStats::new(2, 0));
        stats.insert(
            "Active".to_string(),
            TableStats::new(10000).with_column_stats(active_col_stats),
        );

        let mut rare_col_stats = HashMap::new();
        rare_col_stats.insert("type".to_string(), ColumnStats::new(100, 0));
        stats.insert(
            "Rare".to_string(),
            TableStats::new(10000).with_column_stats(rare_col_stats),
        );

        let sel_stats = stats.clone();
        let estimator = PlanEstimator::new(
            stats,
            SelectivityEstimator::with_stats(sel_stats),
            ReorderConfig::default(),
        );

        let reorder = IntersectionReorder::new(estimator);
        let reordered = reorder.optimize(plan);

        if let PlanSet::Intersect(children) = reordered {
            if let PlanSet::ComponentFilter { component, .. } = children[0].as_ref() {
                assert_eq!(component.name, "Rare");
            } else {
                panic!("Expected ComponentFilter");
            }
        } else {
            panic!("Expected Intersect");
        }
    }

    #[test]
    fn test_index_first_strategy() {
        let plan = PlanSet::Intersect(vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("NonIndexed"),
                predicates: vec![],
            }),
            Box::new(PlanSet::IndexScan {
                component: ComponentRef::new("Indexed"),
                index: Some("idx_test".to_string()),
                index_predicates: vec![],
                residual_predicates: vec![],
                estimated_cost: 10.0,
            }),
        ]);

        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::new().with_min_selectivity_diff(0.0),
        );

        let reorder =
            IntersectionReorder::new(estimator).with_strategy(OrderingStrategy::IndexFirst);

        let reordered = reorder.optimize(plan);

        if let PlanSet::Intersect(children) = reordered {
            assert!(matches!(children[0].as_ref(), PlanSet::IndexScan { .. }));
        } else {
            panic!("Expected Intersect");
        }
    }

    #[test]
    fn test_cheapest_first_strategy() {
        let plan = PlanSet::Intersect(vec![
            Box::new(PlanSet::IndexScan {
                component: ComponentRef::new("Expensive"),
                index: Some("idx_expensive".to_string()),
                index_predicates: vec![],
                residual_predicates: vec![],
                estimated_cost: 1000.0,
            }),
            Box::new(PlanSet::IndexScan {
                component: ComponentRef::new("Cheap"),
                index: Some("idx_cheap".to_string()),
                index_predicates: vec![],
                residual_predicates: vec![],
                estimated_cost: 10.0,
            }),
        ]);

        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::new().with_min_selectivity_diff(0.0),
        );

        let reorder =
            IntersectionReorder::new(estimator).with_strategy(OrderingStrategy::CheapestFirst);

        let reordered = reorder.optimize(plan);

        if let PlanSet::Intersect(children) = reordered {
            if let PlanSet::IndexScan { component, .. } = children[0].as_ref() {
                assert_eq!(component.name, "Cheap");
            } else {
                panic!("Expected IndexScan");
            }
        } else {
            panic!("Expected Intersect");
        }
    }

    #[test]
    fn test_preserves_semantics_single_child() {
        let plan = PlanSet::Intersect(vec![Box::new(PlanSet::ComponentFilter {
            component: ComponentRef::new("A"),
            predicates: vec![],
        })]);

        let reordered = reorder_intersections(plan.clone(), HashMap::new());

        match reordered {
            PlanSet::Intersect(children) => {
                assert_eq!(children.len(), 1);
            }
            _ => panic!("Expected Intersect"),
        }
    }

    #[test]
    fn test_no_reorder_when_below_threshold() {
        let plan = PlanSet::Intersect(vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("A"),
                predicates: vec![Predicate::eq("x", 1i64)],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("B"),
                predicates: vec![Predicate::eq("y", 2i64)],
            }),
        ]);

        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::new().with_min_selectivity_diff(0.9),
        );

        let reorder = IntersectionReorder::new(estimator);
        let reordered = reorder.optimize(plan.clone());

        if let (PlanSet::Intersect(orig), PlanSet::Intersect(new)) = (&plan, &reordered) {
            if let (
                PlanSet::ComponentFilter {
                    component: orig_first,
                    ..
                },
                PlanSet::ComponentFilter {
                    component: new_first,
                    ..
                },
            ) = (orig[0].as_ref(), new[0].as_ref())
            {
                assert_eq!(orig_first.name, new_first.name);
            }
        }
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
                    predicates: vec![Predicate::eq("x", 1i64)],
                }),
            ])),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("C"),
                predicates: vec![Predicate::eq("y", 2i64)],
            }),
        ]);

        let reordered = reorder_intersections(plan, HashMap::new());

        if let PlanSet::Intersect(children) = reordered {
            assert_eq!(children.len(), 2);
            let has_nested_intersect = children.iter().any(|c| matches!(c.as_ref(), PlanSet::Intersect(_)));
            assert!(has_nested_intersect);
        } else {
            panic!("Expected Intersect");
        }
    }

    #[test]
    fn test_reorder_through_as_of() {
        let plan = PlanSet::AsOf {
            timestamp: 1000,
            inner: Box::new(PlanSet::Intersect(vec![
                Box::new(PlanSet::ComponentFilter {
                    component: ComponentRef::new("A"),
                    predicates: vec![],
                }),
                Box::new(PlanSet::ComponentFilter {
                    component: ComponentRef::new("B"),
                    predicates: vec![Predicate::eq("x", 1i64)],
                }),
            ])),
        };

        let reordered = reorder_intersections(plan, HashMap::new());

        if let PlanSet::AsOf { inner, .. } = reordered {
            assert!(matches!(inner.as_ref(), PlanSet::Intersect(_)));
        } else {
            panic!("Expected AsOf");
        }
    }

    #[test]
    fn test_reorder_through_union() {
        let plan = PlanSet::Union(vec![
            Box::new(PlanSet::Intersect(vec![
                Box::new(PlanSet::ComponentFilter {
                    component: ComponentRef::new("A"),
                    predicates: vec![],
                }),
                Box::new(PlanSet::ComponentFilter {
                    component: ComponentRef::new("B"),
                    predicates: vec![Predicate::eq("x", 1i64)],
                }),
            ])),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("C"),
                predicates: vec![],
            }),
        ]);

        let reordered = reorder_intersections(plan, HashMap::new());

        if let PlanSet::Union(children) = reordered {
            assert_eq!(children.len(), 2);
            assert!(matches!(children[0].as_ref(), PlanSet::Intersect(_)));
        } else {
            panic!("Expected Union");
        }
    }

    #[test]
    fn test_optimization_rule_trait() {
        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::default(),
        );

        let rule = IntersectionReorder::new(estimator);

        assert_eq!(rule.name(), "IntersectionReorder");

        let plan_with_intersect = PlanSet::Intersect(vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("A"),
                predicates: vec![],
            }),
        ]);

        let plan_without_intersect = PlanSet::ComponentFilter {
            component: ComponentRef::new("A"),
            predicates: vec![],
        };

        assert!(rule.is_applicable(&plan_with_intersect));
        assert!(!rule.is_applicable(&plan_without_intersect));
    }

    #[test]
    fn test_convenience_function() {
        let plan = PlanSet::Intersect(vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("A"),
                predicates: vec![],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("B"),
                predicates: vec![Predicate::eq("x", 1i64)],
            }),
        ]);

        let reordered = reorder_intersections(plan, HashMap::new());

        assert!(matches!(reordered, PlanSet::Intersect(_)));
    }

    #[test]
    fn test_filter_estimation() {
        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::default(),
        );

        let plan = PlanSet::Filter {
            source: Box::new(PlanSet::component_filter(
                ComponentRef::new("Position"),
                vec![],
            )),
            condition: IrExpression::compare(
                IrExpression::field("Position", "x"),
                ComparisonOp::GreaterThan,
                IrExpression::literal(0i64),
            ),
        };

        let est = estimator.estimate(&plan);

        assert!(est.selectivity < 1.0);
    }

    #[test]
    fn test_has_intersect() {
        assert!(has_intersect(&PlanSet::Intersect(vec![])));
        assert!(!has_intersect(&PlanSet::Base));
        assert!(!has_intersect(&PlanSet::component_filter(
            ComponentRef::new("A"),
            vec![]
        )));

        let nested = PlanSet::AsOf {
            timestamp: 1000,
            inner: Box::new(PlanSet::Intersect(vec![])),
        };
        assert!(has_intersect(&nested));
    }

    #[test]
    fn test_best_ratio_strategy() {
        let plan = PlanSet::Intersect(vec![
            Box::new(PlanSet::IndexScan {
                component: ComponentRef::new("HighSelectivityHighCost"),
                index: Some("idx1".to_string()),
                index_predicates: vec![],
                residual_predicates: vec![],
                estimated_cost: 100.0,
            }),
            Box::new(PlanSet::IndexScan {
                component: ComponentRef::new("LowSelectivityLowCost"),
                index: Some("idx2".to_string()),
                index_predicates: vec![],
                residual_predicates: vec![],
                estimated_cost: 1.0,
            }),
        ]);

        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::new().with_min_selectivity_diff(0.0),
        );

        let reorder =
            IntersectionReorder::new(estimator).with_strategy(OrderingStrategy::BestRatio);

        let reordered = reorder.optimize(plan);

        assert!(matches!(reordered, PlanSet::Intersect(_)));
    }

    #[test]
    fn test_aggregate_estimation() {
        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::default(),
        );

        let plan = PlanSet::aggregate(
            PlanSet::component_filter(ComponentRef::new("Score"), vec![]),
            vec![],
            vec![],
        );

        let est = estimator.estimate(&plan);

        assert!(est.estimated_rows < 10000.0);
    }

    #[test]
    fn test_owned_by_estimation() {
        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::default(),
        );

        let plan = PlanSet::owned_by(uuid::Uuid::new_v4(), PlanSet::Base);

        let est = estimator.estimate(&plan);

        assert!(est.selectivity < 1.0);
    }

    #[test]
    fn test_changed_estimation() {
        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::default(),
        );

        let plan = PlanSet::changed(1000, 2000, None);

        let est = estimator.estimate(&plan);

        assert!(est.selectivity < 1.0);
    }

    #[test]
    fn test_relationship_estimation() {
        let estimator = PlanEstimator::new(
            HashMap::new(),
            SelectivityEstimator::new(),
            ReorderConfig::default(),
        );

        let plan = PlanSet::has_relationship(
            crate::plan::RelationshipDirection::Parent,
            None,
            PlanSet::component_filter(ComponentRef::new("Item"), vec![]),
        );

        let est = estimator.estimate(&plan);

        assert!(est.selectivity < 1.0);
        assert!(est.estimated_cost > 0.0);
    }
}
