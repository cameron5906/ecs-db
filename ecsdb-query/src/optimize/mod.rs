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
//! - **Filter Merging** (future): Combine adjacent filters
//! - **Index Selection** (future): Choose optimal indexes for scans
//!
//! # Usage
//!
//! ```rust
//! use ecsdb_query::optimize::{PredicatePushdown, OptimizationRule};
//! use ecsdb_query::plan::PlanSet;
//!
//! let plan = PlanSet::base();
//! let optimizer = PredicatePushdown::new();
//! let optimized = optimizer.apply(plan).unwrap();
//! ```

mod pushdown;

pub use pushdown::{PredicatePushdown, is_pushable, collect_components};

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
    pub fn standard() -> Self {
        Self::new()
            .with_rule(PredicatePushdown::new())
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
    use crate::plan::ComponentRef;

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
}
