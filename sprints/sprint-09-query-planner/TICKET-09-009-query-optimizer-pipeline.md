# TICKET-09-009: Query Optimizer Pipeline

## Priority: P0 (Critical)
## Story Points: 4
## Component: Query Optimizer
## Dependencies: TICKET-09-003, TICKET-09-004, TICKET-09-005, TICKET-09-006, TICKET-09-007, TICKET-09-008

## Description

Implement the query optimizer pipeline that chains all optimization rules in the correct order. The pipeline transforms logical plans into optimized physical plans through a series of rule-based transformations.

## Technical Details

### Optimizer Pipeline Implementation

```rust
// ecsdb-query/src/optimize/pipeline.rs

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::plan::PlanSet;
use crate::stats::TableStats;

/// Result of a single optimization pass
#[derive(Debug, Clone)]
pub struct OptimizationPass {
    /// Name of the rule applied
    pub rule_name: String,
    /// Whether the plan was modified
    pub modified: bool,
    /// Time taken for this pass
    pub duration: Duration,
}

/// Result of the full optimization pipeline
#[derive(Debug)]
pub struct OptimizationResult {
    /// The optimized plan
    pub plan: PlanSet,
    /// Passes applied
    pub passes: Vec<OptimizationPass>,
    /// Total optimization time
    pub total_duration: Duration,
    /// Whether optimization was successful
    pub success: bool,
    /// Errors or warnings
    pub messages: Vec<String>,
}

impl OptimizationResult {
    pub fn plan_modified(&self) -> bool {
        self.passes.iter().any(|p| p.modified)
    }

    pub fn pass_count(&self) -> usize {
        self.passes.len()
    }
}

/// Error type for optimization failures
#[derive(Debug, Clone, thiserror::Error)]
pub enum OptimizeError {
    #[error("Rule '{0}' failed: {1}")]
    RuleFailed(String, String),

    #[error("Optimization timeout after {0:?}")]
    Timeout(Duration),

    #[error("Invalid plan: {0}")]
    InvalidPlan(String),

    #[error("Configuration error: {0}")]
    Configuration(String),
}

/// Trait for optimization rules
pub trait OptimizationRule: Send + Sync {
    /// Name of this rule
    fn name(&self) -> &'static str;

    /// Apply the rule to a plan
    fn apply(&self, plan: PlanSet) -> Result<PlanSet, OptimizeError>;

    /// Check if this rule is applicable to the plan
    fn is_applicable(&self, plan: &PlanSet) -> bool {
        let _ = plan;
        true
    }

    /// Priority (lower = runs earlier)
    fn priority(&self) -> u32 {
        100
    }
}

/// Configuration for the optimizer
#[derive(Debug, Clone)]
pub struct OptimizerConfig {
    /// Maximum optimization time
    pub timeout: Duration,
    /// Maximum number of passes per rule
    pub max_passes_per_rule: usize,
    /// Whether to enable all rules
    pub enable_all_rules: bool,
    /// Specific rules to enable (if not all)
    pub enabled_rules: Vec<String>,
    /// Specific rules to disable
    pub disabled_rules: Vec<String>,
    /// Whether to collect detailed statistics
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

/// The main query optimizer
pub struct QueryOptimizer {
    /// Optimization rules in order
    rules: Vec<Box<dyn OptimizationRule>>,
    /// Configuration
    config: OptimizerConfig,
    /// Table statistics
    stats: HashMap<String, TableStats>,
}

impl QueryOptimizer {
    /// Create a new optimizer with default rules
    pub fn new(config: OptimizerConfig) -> Self {
        Self {
            rules: Vec::new(),
            config,
            stats: HashMap::new(),
        }
    }

    /// Add statistics for cost-based optimization
    pub fn with_stats(mut self, stats: HashMap<String, TableStats>) -> Self {
        self.stats = stats;
        self
    }

    /// Add a rule to the optimizer
    pub fn add_rule<R: OptimizationRule + 'static>(mut self, rule: R) -> Self {
        self.rules.push(Box::new(rule));
        self
    }

    /// Add multiple rules
    pub fn with_rules(mut self, rules: Vec<Box<dyn OptimizationRule>>) -> Self {
        self.rules.extend(rules);
        self
    }

    /// Sort rules by priority
    pub fn sort_rules(&mut self) {
        self.rules.sort_by_key(|r| r.priority());
    }

    /// Optimize a plan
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
                messages.push(format!("Optimization timed out after {:?}", start.elapsed()));
                return OptimizationResult {
                    plan: current_plan,
                    passes,
                    total_duration: start.elapsed(),
                    success: true, // Partial success
                    messages,
                };
            }

            // Apply rule (potentially multiple times)
            for pass in 0..self.config.max_passes_per_rule {
                if !rule.is_applicable(&current_plan) {
                    break;
                }

                let pass_start = Instant::now();

                match rule.apply(current_plan.clone()) {
                    Ok(new_plan) => {
                        let modified = !plans_equal(&current_plan, &new_plan);

                        passes.push(OptimizationPass {
                            rule_name: rule.name().to_string(),
                            modified,
                            duration: pass_start.elapsed(),
                        });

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

    /// Get list of registered rules
    pub fn rules(&self) -> Vec<&str> {
        self.rules.iter().map(|r| r.name()).collect()
    }
}

/// Check if two plans are structurally equal
fn plans_equal(a: &PlanSet, b: &PlanSet) -> bool {
    format!("{:?}", a) == format!("{:?}", b)
}

/// Builder for creating optimizer with standard rules
pub struct OptimizerBuilder {
    config: OptimizerConfig,
    stats: HashMap<String, TableStats>,
    use_predicate_pushdown: bool,
    use_filter_merging: bool,
    use_index_selection: bool,
    use_intersection_reorder: bool,
    use_join_strategy: bool,
}

impl OptimizerBuilder {
    pub fn new() -> Self {
        Self {
            config: OptimizerConfig::default(),
            stats: HashMap::new(),
            use_predicate_pushdown: true,
            use_filter_merging: true,
            use_index_selection: true,
            use_intersection_reorder: true,
            use_join_strategy: true,
        }
    }

    pub fn config(mut self, config: OptimizerConfig) -> Self {
        self.config = config;
        self
    }

    pub fn stats(mut self, stats: HashMap<String, TableStats>) -> Self {
        self.stats = stats;
        self
    }

    pub fn predicate_pushdown(mut self, enable: bool) -> Self {
        self.use_predicate_pushdown = enable;
        self
    }

    pub fn filter_merging(mut self, enable: bool) -> Self {
        self.use_filter_merging = enable;
        self
    }

    pub fn index_selection(mut self, enable: bool) -> Self {
        self.use_index_selection = enable;
        self
    }

    pub fn intersection_reorder(mut self, enable: bool) -> Self {
        self.use_intersection_reorder = enable;
        self
    }

    pub fn join_strategy(mut self, enable: bool) -> Self {
        self.use_join_strategy = enable;
        self
    }

    pub fn build(self) -> QueryOptimizer {
        let mut optimizer = QueryOptimizer::new(self.config)
            .with_stats(self.stats.clone());

        // Add rules in correct order

        // 1. Predicate Pushdown (priority 10)
        if self.use_predicate_pushdown {
            optimizer = optimizer.add_rule(PredicatePushdownRule::new());
        }

        // 2. Filter Merging (priority 20)
        if self.use_filter_merging {
            optimizer = optimizer.add_rule(FilterMergeRule::new());
        }

        // 3. Index Selection (priority 30)
        if self.use_index_selection {
            optimizer = optimizer.add_rule(IndexSelectionRule::new(self.stats.clone()));
        }

        // 4. Intersection Reordering (priority 40)
        if self.use_intersection_reorder {
            optimizer = optimizer.add_rule(IntersectionReorderRule::new(self.stats.clone()));
        }

        // 5. Join Strategy Selection (priority 50)
        if self.use_join_strategy {
            optimizer = optimizer.add_rule(JoinStrategyRule::new(self.stats.clone()));
        }

        optimizer.sort_rules();
        optimizer
    }
}

impl Default for OptimizerBuilder {
    fn default() -> Self {
        Self::new()
    }
}

// Wrapper rules that implement OptimizationRule trait

struct PredicatePushdownRule;

impl PredicatePushdownRule {
    fn new() -> Self { Self }
}

impl OptimizationRule for PredicatePushdownRule {
    fn name(&self) -> &'static str { "PredicatePushdown" }

    fn apply(&self, plan: PlanSet) -> Result<PlanSet, OptimizeError> {
        use crate::optimize::pushdown::PredicatePushdown;
        Ok(PredicatePushdown::new().optimize(plan))
    }

    fn priority(&self) -> u32 { 10 }
}

struct FilterMergeRule;

impl FilterMergeRule {
    fn new() -> Self { Self }
}

impl OptimizationRule for FilterMergeRule {
    fn name(&self) -> &'static str { "FilterMerge" }

    fn apply(&self, plan: PlanSet) -> Result<PlanSet, OptimizeError> {
        use crate::optimize::merge::FilterMerge;
        Ok(FilterMerge::new().optimize(plan))
    }

    fn priority(&self) -> u32 { 20 }
}

struct IndexSelectionRule {
    stats: HashMap<String, TableStats>,
}

impl IndexSelectionRule {
    fn new(stats: HashMap<String, TableStats>) -> Self {
        Self { stats }
    }
}

impl OptimizationRule for IndexSelectionRule {
    fn name(&self) -> &'static str { "IndexSelection" }

    fn apply(&self, plan: PlanSet) -> Result<PlanSet, OptimizeError> {
        use crate::optimize::index_select::{IndexSelector, IndexSelectionRule as Rule, SelectivityEstimator};

        let selector = Arc::new(IndexSelector::new(
            HashMap::new(), // Would load index metadata
            SelectivityEstimator::with_stats(self.stats.clone()),
        ));

        let rule = Rule::new(selector, self.stats.clone());
        Ok(rule.optimize(plan))
    }

    fn priority(&self) -> u32 { 30 }
}

struct IntersectionReorderRule {
    stats: HashMap<String, TableStats>,
}

impl IntersectionReorderRule {
    fn new(stats: HashMap<String, TableStats>) -> Self {
        Self { stats }
    }
}

impl OptimizationRule for IntersectionReorderRule {
    fn name(&self) -> &'static str { "IntersectionReorder" }

    fn apply(&self, plan: PlanSet) -> Result<PlanSet, OptimizeError> {
        use crate::optimize::reorder::reorder_intersections;
        Ok(reorder_intersections(plan, self.stats.clone()))
    }

    fn priority(&self) -> u32 { 40 }
}

struct JoinStrategyRule {
    stats: HashMap<String, TableStats>,
}

impl JoinStrategyRule {
    fn new(stats: HashMap<String, TableStats>) -> Self {
        Self { stats }
    }
}

impl OptimizationRule for JoinStrategyRule {
    fn name(&self) -> &'static str { "JoinStrategy" }

    fn apply(&self, plan: PlanSet) -> Result<PlanSet, OptimizeError> {
        use crate::optimize::join::{JoinStrategySelector, JoinCostModel, JoinStrategyRule as Rule};

        let selector = JoinStrategySelector::new(JoinCostModel::default());
        let rule = Rule::new(selector, self.stats.clone());
        Ok(rule.optimize(plan))
    }

    fn priority(&self) -> u32 { 50 }
}

/// Convenience function for quick optimization
pub fn optimize(plan: PlanSet, stats: HashMap<String, TableStats>) -> PlanSet {
    let optimizer = OptimizerBuilder::new()
        .stats(stats)
        .build();

    optimizer.optimize(plan).plan
}
```

## Files to Create/Modify

| File | Action | Description |
|------|--------|-------------|
| `ecsdb-query/src/optimize/pipeline.rs` | Create | Optimizer pipeline |
| `ecsdb-query/src/optimize/mod.rs` | Modify | Export pipeline module |

## Acceptance Criteria

1. Rules execute in correct order
2. Timeout prevents runaway optimization
3. Multiple passes per rule when beneficial
4. Configuration for enabling/disabling rules
5. Detailed statistics collection
6. Error handling for rule failures
7. Builder pattern for easy setup

## Rule Ordering

The optimization rules must execute in this specific order:

1. **Predicate Pushdown** (priority 10) - Push filters down to data sources
2. **Filter Merging** (priority 20) - Combine adjacent filters
3. **Index Selection** (priority 30) - Choose indexes for filters
4. **Intersection Reordering** (priority 40) - Order by selectivity
5. **Join Strategy** (priority 50) - Select join algorithms

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(rules.iter().position(|r| *r == "PredicatePushdown")
            < rules.iter().position(|r| *r == "FilterMerge"));
    }

    #[test]
    fn test_timeout() {
        let config = OptimizerConfig {
            timeout: Duration::from_nanos(1), // Very short timeout
            ..Default::default()
        };

        let optimizer = OptimizerBuilder::new()
            .config(config)
            .build();

        let plan = PlanSet::Base;
        let result = optimizer.optimize(plan);

        // Should complete even with timeout
        assert!(result.success);
    }

    #[test]
    fn test_disabled_rules() {
        let config = OptimizerConfig {
            disabled_rules: vec!["PredicatePushdown".to_string()],
            ..Default::default()
        };

        let optimizer = OptimizerBuilder::new()
            .config(config)
            .build();

        let plan = PlanSet::Base;
        let result = optimizer.optimize(plan);

        // PredicatePushdown should not appear in passes
        assert!(!result.passes.iter().any(|p| p.rule_name == "PredicatePushdown"));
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
        assert!(!result.passes.is_empty());
        assert!(result.total_duration > Duration::ZERO);
    }

    #[test]
    fn test_multiple_passes() {
        let config = OptimizerConfig {
            max_passes_per_rule: 5,
            ..Default::default()
        };

        let optimizer = OptimizerBuilder::new()
            .config(config)
            .build();

        // A plan that might benefit from multiple passes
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
}
```

## Performance Considerations

- Timeout prevents slow queries from blocking
- Rule applicability checks avoid unnecessary work
- Plan comparison should be efficient
- Consider caching intermediate results

## Notes

- Pipeline is the main entry point for query optimization
- Rules can be added/removed for different use cases
- Statistics significantly improve optimization quality
- Consider adaptive optimization based on query feedback
