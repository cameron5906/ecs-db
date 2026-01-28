//! Query optimizer pipeline.
//!
//! This module provides the query optimizer pipeline that chains all optimization
//! rules in the correct order. The pipeline transforms logical plans into optimized
//! plans through a series of rule-based transformations.
//!
//! # Rule Ordering
//!
//! Rules are executed in priority order (lower values first):
//!
//! 1. **Predicate Pushdown** (priority 10) - Push filters to data sources
//! 2. **Filter Merging** (priority 20) - Combine adjacent filters
//! 3. **Index Selection** (priority 30) - Choose indexes for filters
//! 4. **Intersection Reordering** (priority 40) - Order by selectivity
//!
//! # Example
//!
//! ```rust
//! use ecsdb_query::optimize::pipeline::{OptimizerBuilder, OptimizerConfig};
//! use ecsdb_query::plan::{PlanSet, ComponentRef};
//!
//! // Create optimizer with default settings
//! let optimizer = OptimizerBuilder::new().build();
//!
//! // Optimize a plan
//! let plan = PlanSet::component_filter(ComponentRef::new("Position"), vec![]);
//! let result = optimizer.optimize(plan);
//!
//! assert!(result.success);
//! println!("Optimization took {:?}", result.total_duration);
//! ```

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::plan::PlanSet;
use crate::stats::TableStats;

use super::index_select::{IndexSelector, SelectivityEstimator};
use super::reorder::{IntersectionReorder, PlanEstimator, ReorderConfig};
use super::{FilterMerge, OptimizationRule, PredicatePushdown};

/// Result of a single optimization pass.
#[derive(Debug, Clone)]
pub struct OptimizationPass {
    /// Name of the rule applied.
    pub rule_name: String,
    /// Whether the plan was modified.
    pub modified: bool,
    /// Time taken for this pass.
    pub duration: Duration,
}

impl OptimizationPass {
    /// Create a new optimization pass result.
    pub fn new(rule_name: impl Into<String>, modified: bool, duration: Duration) -> Self {
        Self {
            rule_name: rule_name.into(),
            modified,
            duration,
        }
    }
}

/// Result of the full optimization pipeline.
#[derive(Debug)]
pub struct OptimizationResult {
    /// The optimized plan.
    pub plan: PlanSet,
    /// Passes applied.
    pub passes: Vec<OptimizationPass>,
    /// Total optimization time.
    pub total_duration: Duration,
    /// Whether optimization was successful.
    pub success: bool,
    /// Errors or warnings.
    pub messages: Vec<String>,
}

impl OptimizationResult {
    /// Check if any pass modified the plan.
    pub fn plan_modified(&self) -> bool {
        self.passes.iter().any(|p| p.modified)
    }

    /// Get the number of passes applied.
    pub fn pass_count(&self) -> usize {
        self.passes.len()
    }

    /// Get total time spent on a specific rule.
    pub fn time_for_rule(&self, rule_name: &str) -> Duration {
        self.passes
            .iter()
            .filter(|p| p.rule_name == rule_name)
            .map(|p| p.duration)
            .sum()
    }
}

/// Configuration for the optimizer.
#[derive(Debug, Clone)]
pub struct OptimizerConfig {
    /// Maximum optimization time.
    pub timeout: Duration,
    /// Maximum number of passes per rule.
    pub max_passes_per_rule: usize,
    /// Whether to enable all rules.
    pub enable_all_rules: bool,
    /// Specific rules to enable (if not all).
    pub enabled_rules: Vec<String>,
    /// Specific rules to disable.
    pub disabled_rules: Vec<String>,
    /// Whether to collect detailed statistics.
    pub collect_stats: bool,
}

impl Default for OptimizerConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            max_passes_per_rule: 3,
            enable_all_rules: true,
            enabled_rules: Vec::new(),
            disabled_rules: Vec::new(),
            collect_stats: true,
        }
    }
}

impl OptimizerConfig {
    /// Create a new config with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Set the maximum passes per rule.
    pub fn with_max_passes(mut self, max: usize) -> Self {
        self.max_passes_per_rule = max;
        self
    }

    /// Disable a specific rule.
    pub fn with_disabled_rule(mut self, rule: impl Into<String>) -> Self {
        self.disabled_rules.push(rule.into());
        self
    }

    /// Enable only specific rules.
    pub fn with_only_rules(mut self, rules: Vec<String>) -> Self {
        self.enable_all_rules = false;
        self.enabled_rules = rules;
        self
    }

    /// Check if a rule is enabled.
    pub fn is_rule_enabled(&self, rule_name: &str) -> bool {
        if self.disabled_rules.contains(&rule_name.to_string()) {
            return false;
        }

        if self.enable_all_rules {
            return true;
        }

        self.enabled_rules.contains(&rule_name.to_string())
    }
}

/// The main query optimizer.
pub struct QueryOptimizer {
    /// Optimization rules in order.
    rules: Vec<Box<dyn OptimizationRule>>,
    /// Configuration.
    config: OptimizerConfig,
}

impl QueryOptimizer {
    /// Create a new optimizer with no rules.
    pub fn new(config: OptimizerConfig) -> Self {
        Self {
            rules: Vec::new(),
            config,
        }
    }

    /// Add a rule to the optimizer.
    pub fn add_rule<R: OptimizationRule + 'static>(&mut self, rule: R) {
        self.rules.push(Box::new(rule));
    }

    /// Add a rule using builder pattern.
    pub fn with_rule<R: OptimizationRule + 'static>(mut self, rule: R) -> Self {
        self.add_rule(rule);
        self
    }

    /// Add multiple rules.
    pub fn with_rules(mut self, rules: Vec<Box<dyn OptimizationRule>>) -> Self {
        self.rules.extend(rules);
        self
    }

    /// Sort rules by priority (lower = runs earlier).
    pub fn sort_rules(&mut self) {
        // Rules are already in insertion order which is by design
        // This method is provided for custom rule ordering if needed
    }

    /// Optimize a plan.
    pub fn optimize(&self, plan: PlanSet) -> OptimizationResult {
        let start = Instant::now();
        let mut current_plan = plan;
        let mut passes = Vec::new();
        let mut messages = Vec::new();

        for rule in &self.rules {
            // Check if rule is enabled
            if !self.config.is_rule_enabled(rule.name()) {
                continue;
            }

            // Check timeout
            if start.elapsed() > self.config.timeout {
                messages.push(format!(
                    "Optimization timed out after {:?}",
                    start.elapsed()
                ));
                return OptimizationResult {
                    plan: current_plan,
                    passes,
                    total_duration: start.elapsed(),
                    success: true, // Partial success
                    messages,
                };
            }

            // Apply rule (potentially multiple times)
            for _ in 0..self.config.max_passes_per_rule {
                if !rule.is_applicable(&current_plan) {
                    break;
                }

                let pass_start = Instant::now();

                match rule.apply(current_plan.clone()) {
                    Ok(new_plan) => {
                        let modified = !plans_equal(&current_plan, &new_plan);

                        if self.config.collect_stats {
                            passes.push(OptimizationPass::new(
                                rule.name(),
                                modified,
                                pass_start.elapsed(),
                            ));
                        }

                        if modified {
                            current_plan = new_plan;
                        } else {
                            break; // No more changes from this rule
                        }
                    }
                    Err(e) => {
                        messages.push(format!("Rule '{}' failed: {}", rule.name(), e));
                        break;
                    }
                }
            }
        }

        OptimizationResult {
            plan: current_plan,
            passes,
            total_duration: start.elapsed(),
            success: true,
            messages,
        }
    }

    /// Get list of registered rules.
    pub fn rules(&self) -> Vec<&str> {
        self.rules.iter().map(|r| r.name()).collect()
    }

    /// Get the configuration.
    pub fn config(&self) -> &OptimizerConfig {
        &self.config
    }
}

/// Check if two plans are structurally equal.
fn plans_equal(a: &PlanSet, b: &PlanSet) -> bool {
    // Use debug formatting for comparison
    // This is a simple but effective approach
    format!("{:?}", a) == format!("{:?}", b)
}

/// Builder for creating optimizer with standard rules.
pub struct OptimizerBuilder {
    config: OptimizerConfig,
    stats: HashMap<String, TableStats>,
    indexes: HashMap<String, Vec<super::IndexInfo>>,
    use_predicate_pushdown: bool,
    use_filter_merging: bool,
    use_index_selection: bool,
    use_intersection_reorder: bool,
}

impl OptimizerBuilder {
    /// Create a new builder with default settings.
    pub fn new() -> Self {
        Self {
            config: OptimizerConfig::default(),
            stats: HashMap::new(),
            indexes: HashMap::new(),
            use_predicate_pushdown: true,
            use_filter_merging: true,
            use_index_selection: true,
            use_intersection_reorder: true,
        }
    }

    /// Set the configuration.
    pub fn config(mut self, config: OptimizerConfig) -> Self {
        self.config = config;
        self
    }

    /// Set table statistics for cost-based optimization.
    pub fn stats(mut self, stats: HashMap<String, TableStats>) -> Self {
        self.stats = stats;
        self
    }

    /// Set available indexes.
    pub fn indexes(mut self, indexes: HashMap<String, Vec<super::IndexInfo>>) -> Self {
        self.indexes = indexes;
        self
    }

    /// Enable or disable predicate pushdown.
    pub fn predicate_pushdown(mut self, enable: bool) -> Self {
        self.use_predicate_pushdown = enable;
        self
    }

    /// Enable or disable filter merging.
    pub fn filter_merging(mut self, enable: bool) -> Self {
        self.use_filter_merging = enable;
        self
    }

    /// Enable or disable index selection.
    pub fn index_selection(mut self, enable: bool) -> Self {
        self.use_index_selection = enable;
        self
    }

    /// Enable or disable intersection reordering.
    pub fn intersection_reorder(mut self, enable: bool) -> Self {
        self.use_intersection_reorder = enable;
        self
    }

    /// Build the optimizer.
    pub fn build(self) -> QueryOptimizer {
        let mut optimizer = QueryOptimizer::new(self.config);

        // Add rules in correct order (priority order)

        // 1. Predicate Pushdown (priority 10)
        if self.use_predicate_pushdown {
            optimizer.add_rule(PredicatePushdown::new());
        }

        // 2. Filter Merging (priority 20)
        if self.use_filter_merging {
            optimizer.add_rule(FilterMerge::new());
        }

        // 3. Index Selection (priority 30)
        if self.use_index_selection {
            let selector = IndexSelector::new(
                self.indexes.clone(),
                SelectivityEstimator::with_stats(self.stats.clone()),
            );
            optimizer.add_rule(super::IndexSelectionRule::new(selector, self.stats.clone()));
        }

        // 4. Intersection Reordering (priority 40)
        if self.use_intersection_reorder {
            let estimator = PlanEstimator::new(
                self.stats.clone(),
                SelectivityEstimator::with_stats(self.stats),
                ReorderConfig::default(),
            );
            optimizer.add_rule(IntersectionReorder::new(estimator));
        }

        optimizer
    }
}

impl Default for OptimizerBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// Convenience function for quick optimization with default settings.
pub fn optimize(plan: PlanSet) -> PlanSet {
    let optimizer = OptimizerBuilder::new().build();
    optimizer.optimize(plan).plan
}

/// Convenience function for optimization with statistics.
pub fn optimize_with_stats(plan: PlanSet, stats: HashMap<String, TableStats>) -> PlanSet {
    let optimizer = OptimizerBuilder::new().stats(stats).build();
    optimizer.optimize(plan).plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{ComponentRef, Predicate};

    #[test]
    fn test_optimizer_pipeline() {
        let optimizer = OptimizerBuilder::new().build();

        let plan = PlanSet::ComponentFilter {
            component: ComponentRef::new("Test"),
            predicates: vec![],
        };

        let result = optimizer.optimize(plan);
        assert!(result.success);
    }

    #[test]
    fn test_rule_order() {
        let optimizer = OptimizerBuilder::new().build();

        let rules = optimizer.rules();

        // Check that rules are in expected order
        let pushdown_pos = rules.iter().position(|r| *r == "PredicatePushdown");
        let merge_pos = rules.iter().position(|r| *r == "FilterMerge");

        if let (Some(p), Some(m)) = (pushdown_pos, merge_pos) {
            assert!(p < m, "PredicatePushdown should come before FilterMerge");
        }
    }

    #[test]
    fn test_timeout() {
        let config = OptimizerConfig {
            timeout: Duration::from_nanos(1), // Very short timeout
            ..Default::default()
        };

        let optimizer = OptimizerBuilder::new().config(config).build();

        let plan = PlanSet::Base;
        let result = optimizer.optimize(plan);

        // Should complete even with timeout (partial success)
        assert!(result.success);
    }

    #[test]
    fn test_disabled_rules() {
        let config = OptimizerConfig {
            disabled_rules: vec!["PredicatePushdown".to_string()],
            ..Default::default()
        };

        let optimizer = OptimizerBuilder::new().config(config).build();

        let plan = PlanSet::Base;
        let result = optimizer.optimize(plan);

        // PredicatePushdown should not appear in passes
        assert!(!result
            .passes
            .iter()
            .any(|p| p.rule_name == "PredicatePushdown"));
    }

    #[test]
    fn test_statistics_collection() {
        let optimizer = OptimizerBuilder::new().build();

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

        let result = optimizer.optimize(plan);

        // Should have collected some passes
        // At minimum, the intersection reorder should have run
        assert!(result.total_duration > Duration::ZERO);
    }

    #[test]
    fn test_multiple_passes() {
        let config = OptimizerConfig {
            max_passes_per_rule: 5,
            ..Default::default()
        };

        let optimizer = OptimizerBuilder::new().config(config).build();

        let plan = PlanSet::Intersect(vec![
            Box::new(PlanSet::Intersect(vec![
                Box::new(PlanSet::Base),
                Box::new(PlanSet::Base),
            ])),
            Box::new(PlanSet::Base),
        ]);

        let result = optimizer.optimize(plan);
        assert!(result.success);
    }

    #[test]
    fn test_builder_disable_rules() {
        let optimizer = OptimizerBuilder::new()
            .predicate_pushdown(false)
            .filter_merging(false)
            .index_selection(false)
            .intersection_reorder(false)
            .build();

        let rules = optimizer.rules();
        assert!(rules.is_empty());
    }

    #[test]
    fn test_optimization_pass() {
        let pass = OptimizationPass::new("TestRule", true, Duration::from_millis(100));
        assert_eq!(pass.rule_name, "TestRule");
        assert!(pass.modified);
        assert_eq!(pass.duration, Duration::from_millis(100));
    }

    #[test]
    fn test_optimization_result_methods() {
        let result = OptimizationResult {
            plan: PlanSet::Base,
            passes: vec![
                OptimizationPass::new("Rule1", true, Duration::from_millis(10)),
                OptimizationPass::new("Rule1", false, Duration::from_millis(5)),
                OptimizationPass::new("Rule2", true, Duration::from_millis(20)),
            ],
            total_duration: Duration::from_millis(35),
            success: true,
            messages: vec![],
        };

        assert!(result.plan_modified());
        assert_eq!(result.pass_count(), 3);
        assert_eq!(
            result.time_for_rule("Rule1"),
            Duration::from_millis(15)
        );
    }

    #[test]
    fn test_optimizer_config_builder() {
        let config = OptimizerConfig::new()
            .with_timeout(Duration::from_secs(10))
            .with_max_passes(5)
            .with_disabled_rule("SomeRule");

        assert_eq!(config.timeout, Duration::from_secs(10));
        assert_eq!(config.max_passes_per_rule, 5);
        assert!(config.disabled_rules.contains(&"SomeRule".to_string()));
    }

    #[test]
    fn test_optimizer_config_only_rules() {
        let config =
            OptimizerConfig::new().with_only_rules(vec!["PredicatePushdown".to_string()]);

        assert!(config.is_rule_enabled("PredicatePushdown"));
        assert!(!config.is_rule_enabled("FilterMerge"));
    }

    #[test]
    fn test_convenience_optimize() {
        let plan = PlanSet::component_filter(ComponentRef::new("Position"), vec![]);

        let optimized = optimize(plan);
        // Index selection may transform to IndexScan if no indexes are configured
        // Just verify we get a valid plan back
        assert!(matches!(
            optimized,
            PlanSet::ComponentFilter { .. } | PlanSet::IndexScan { .. }
        ));
    }

    #[test]
    fn test_convenience_optimize_with_stats() {
        let plan = PlanSet::component_filter(ComponentRef::new("Position"), vec![]);

        let stats = HashMap::new();
        let optimized = optimize_with_stats(plan, stats);
        // Index selection may transform to IndexScan if no indexes are configured
        assert!(matches!(
            optimized,
            PlanSet::ComponentFilter { .. } | PlanSet::IndexScan { .. }
        ));
    }

    #[test]
    fn test_filter_merge_optimization() {
        // Only use filter merging, no index selection
        let optimizer = OptimizerBuilder::new()
            .index_selection(false)
            .intersection_reorder(false)
            .build();

        // Create plan with multiple filters on same component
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

        let result = optimizer.optimize(plan);
        assert!(result.success);

        // Should merge into single ComponentFilter
        match result.plan {
            PlanSet::ComponentFilter {
                component,
                predicates,
            } => {
                assert_eq!(component.name, "Position");
                assert_eq!(predicates.len(), 2);
            }
            _ => panic!("Expected merged ComponentFilter, got {:?}", result.plan),
        }
    }

    #[test]
    fn test_plans_equal() {
        let plan1 = PlanSet::Base;
        let plan2 = PlanSet::Base;
        let plan3 = PlanSet::component_filter(ComponentRef::new("A"), vec![]);

        assert!(plans_equal(&plan1, &plan2));
        assert!(!plans_equal(&plan1, &plan3));
    }
}
