//! Query optimization module.
//!
//! This module provides optimization rules for query plans, transforming
//! logical plans into more efficient forms without changing semantics.
//!
//! # Optimization Rules
//!
//! The following optimizations are implemented:
//!
//! - **Predicate Pushdown**: Move filter conditions closer to data sources
//! - **Filter Merging**: Combine and simplify predicates on same component
//! - **Index Selection**: Choose optimal indexes for scans based on cost
//!
//! # Usage
//!
//! ```rust
//! use ecsdb_query::optimize::{PredicatePushdown, FilterMerge, OptimizationRule};
//! use ecsdb_query::plan::PlanSet;
//!
//! let plan = PlanSet::base();
//!
//! // Apply individual rules
//! let pushdown = PredicatePushdown::new();
//! let merge = FilterMerge::new();
//!
//! // Or use the standard optimizer
//! use ecsdb_query::optimize::Optimizer;
//! let optimizer = Optimizer::standard();
//! let optimized = optimizer.optimize(plan).unwrap();
//! ```

pub mod constraint;
pub mod index_select;
pub mod join;
mod merge;
pub mod pipeline;
mod pushdown;
pub mod reorder;

pub use constraint::{ConstraintIndexLookup, UniqueConstraintOptimizer};
pub use index_select::{
    AccessCost, CostModel, IndexInfo, IndexSelection, IndexSelectionRule, IndexSelector,
    IndexType, SelectivityEstimator,
};
pub use join::{
    JoinCost, JoinCostModel, JoinPlan, JoinSide, JoinStrategy, JoinStrategySelector,
    RelationshipCardinality,
};
pub use pipeline::{
    OptimizationPass, OptimizationResult, OptimizerBuilder, OptimizerConfig, QueryOptimizer,
    optimize, optimize_with_stats,
};
pub use merge::FilterMerge;
pub use pushdown::{PredicatePushdown, is_pushable, collect_components};
pub use reorder::{
    IntersectionReorder, OrderingStrategy, PlanEstimate, PlanEstimator, ReorderConfig,
    reorder_intersections,
};

use thiserror::Error;

use crate::plan::PlanSet;

/// Errors that can occur during optimization.
#[derive(Debug, Error)]
pub enum OptimizeError {
    /// The optimization could not be applied.
    #[error("optimization failed: {0}")]
    Failed(String),

    /// The plan is invalid for this optimization.
    #[error("invalid plan for optimization: {0}")]
    InvalidPlan(String),
}

/// Trait for optimization rules.
///
/// Each optimization rule can check if it applies to a plan and
/// transform the plan if applicable.
pub trait OptimizationRule {
    /// Get the name of this optimization rule.
    fn name(&self) -> &'static str;

    /// Check if this optimization is applicable to the given plan.
    fn is_applicable(&self, plan: &PlanSet) -> bool;

    /// Apply this optimization to the plan.
    fn apply(&self, plan: PlanSet) -> Result<PlanSet, OptimizeError>;
}

/// An optimizer that applies multiple rules in sequence.
#[derive(Default)]
pub struct Optimizer {
    rules: Vec<Box<dyn OptimizationRule>>,
}

impl Optimizer {
    /// Create a new optimizer with no rules.
    pub fn new() -> Self {
        Self { rules: Vec::new() }
    }

    /// Add a rule to the optimizer.
    pub fn with_rule<R: OptimizationRule + 'static>(mut self, rule: R) -> Self {
        self.rules.push(Box::new(rule));
        self
    }

    /// Create an optimizer with standard optimization rules.
    ///
    /// Rules are applied in order:
    /// 1. Predicate pushdown - move filters closer to data sources
    /// 2. Filter merging - combine and simplify predicates
    pub fn standard() -> Self {
        Self::new()
            .with_rule(PredicatePushdown::new())
            .with_rule(FilterMerge::new())
    }

    /// Optimize a plan by applying all rules.
    ///
    /// Rules are applied in order. If a rule changes the plan,
    /// subsequent rules see the transformed plan.
    pub fn optimize(&self, mut plan: PlanSet) -> Result<PlanSet, OptimizeError> {
        for rule in &self.rules {
            if rule.is_applicable(&plan) {
                plan = rule.apply(plan)?;
            }
        }
        Ok(plan)
    }

    /// Optimize a plan repeatedly until no rules apply.
    ///
    /// This continues applying rules until a fixed point is reached
    /// (no rule changes the plan).
    pub fn optimize_to_fixpoint(&self, mut plan: PlanSet) -> Result<PlanSet, OptimizeError> {
        let max_iterations = 100;
        for _ in 0..max_iterations {
            let mut changed = false;
            for rule in &self.rules {
                if rule.is_applicable(&plan) {
                    let new_plan = rule.apply(plan.clone())?;
                    if new_plan != plan {
                        plan = new_plan;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{ComponentRef, Predicate};

    #[test]
    fn test_optimizer_standard() {
        let optimizer = Optimizer::standard();
        let plan = PlanSet::component_filter(ComponentRef::new("Position"), vec![]);
        let result = optimizer.optimize(plan.clone());
        assert!(result.is_ok());
    }

    #[test]
    fn test_optimizer_empty() {
        let optimizer = Optimizer::new();
        let plan = PlanSet::base();
        let result = optimizer.optimize(plan.clone()).unwrap();
        assert_eq!(result, plan);
    }

    #[test]
    fn test_optimizer_standard_merges_filters() {
        let optimizer = Optimizer::standard();

        // Create plan with multiple filters on same component in Intersect
        let plan = PlanSet::Intersect(vec![
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Position"),
                predicates: vec![Predicate::gt("x", 0i64)],
            }),
            Box::new(PlanSet::ComponentFilter {
                component: ComponentRef::new("Position"),
                predicates: vec![Predicate::gt("y", 0i64)],
            }),
        ]);

        let result = optimizer.optimize(plan).unwrap();

        // Should merge into single ComponentFilter
        match result {
            PlanSet::ComponentFilter {
                component,
                predicates,
            } => {
                assert_eq!(component.name, "Position");
                assert_eq!(predicates.len(), 2);
            }
            _ => panic!("Expected merged ComponentFilter"),
        }
    }
}
