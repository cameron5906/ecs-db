# TICKET-09-008: Relationship Join Strategy

## Priority: P1 (High)
## Story Points: 4
## Component: Query Optimizer
## Dependencies: TICKET-09-001, TICKET-09-006, TICKET-09-007, Sprint 13 (Relationships)

## Description

Implement join strategy selection for relationship traversals in queries. The optimizer should choose between nested loop joins, hash joins, and index-based traversals based on data sizes, available indexes, and relationship cardinality.

## Technical Details

### Join Strategy Implementation

```rust
// ecsdb-query/src/optimize/join.rs

use std::collections::HashMap;

use crate::plan::{PlanSet, RelationshipDirection};
use crate::stats::{TableStats, RelationshipStats};

/// Types of join strategies for relationship traversal
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinStrategy {
    /// Nested loop: for each entity, traverse relationships
    NestedLoop,
    /// Hash join: build hash table, probe for matches
    HashJoin,
    /// Index traversal: use adjacency index directly
    IndexTraversal,
    /// Merge join: for sorted inputs
    MergeJoin,
}

impl JoinStrategy {
    pub fn description(&self) -> &'static str {
        match self {
            JoinStrategy::NestedLoop => "Nested Loop Join",
            JoinStrategy::HashJoin => "Hash Join",
            JoinStrategy::IndexTraversal => "Index Traversal",
            JoinStrategy::MergeJoin => "Merge Join",
        }
    }
}

/// Cost estimates for a join operation
#[derive(Debug, Clone)]
pub struct JoinCost {
    /// Total estimated cost
    pub total_cost: f64,
    /// CPU cost
    pub cpu_cost: f64,
    /// I/O cost
    pub io_cost: f64,
    /// Memory required (for hash join)
    pub memory_bytes: u64,
    /// Estimated output rows
    pub output_rows: f64,
}

impl JoinCost {
    pub fn new(total: f64, cpu: f64, io: f64, memory: u64, rows: f64) -> Self {
        Self {
            total_cost: total,
            cpu_cost: cpu,
            io_cost: io,
            memory_bytes: memory,
            output_rows: rows,
        }
    }
}

/// Configuration for join cost model
#[derive(Debug, Clone)]
pub struct JoinCostModel {
    /// Cost per tuple comparison
    pub comparison_cost: f64,
    /// Cost per hash operation
    pub hash_cost: f64,
    /// Cost per random I/O
    pub random_io_cost: f64,
    /// Cost per sequential I/O
    pub sequential_io_cost: f64,
    /// Available memory for joins (bytes)
    pub available_memory: u64,
    /// Bytes per hash table entry
    pub hash_entry_size: u64,
}

impl Default for JoinCostModel {
    fn default() -> Self {
        Self {
            comparison_cost: 0.0025,
            hash_cost: 0.001,
            random_io_cost: 4.0,
            sequential_io_cost: 1.0,
            available_memory: 256 * 1024 * 1024, // 256MB
            hash_entry_size: 32,
        }
    }
}

/// Statistics about a relationship type
#[derive(Debug, Clone, Default)]
pub struct RelationshipCardinality {
    /// Average outgoing edges per source entity
    pub avg_out_degree: f64,
    /// Average incoming edges per target entity
    pub avg_in_degree: f64,
    /// Total number of edges
    pub total_edges: u64,
    /// Number of distinct source entities
    pub distinct_sources: u64,
    /// Number of distinct target entities
    pub distinct_targets: u64,
}

impl RelationshipCardinality {
    pub fn fan_out(&self) -> f64 {
        self.avg_out_degree
    }

    pub fn fan_in(&self) -> f64 {
        self.avg_in_degree
    }

    pub fn is_one_to_many(&self) -> bool {
        self.avg_out_degree > 1.0 && self.avg_in_degree <= 1.0
    }

    pub fn is_many_to_one(&self) -> bool {
        self.avg_out_degree <= 1.0 && self.avg_in_degree > 1.0
    }

    pub fn is_many_to_many(&self) -> bool {
        self.avg_out_degree > 1.0 && self.avg_in_degree > 1.0
    }
}

/// Join plan with strategy and cost
#[derive(Debug, Clone)]
pub struct JoinPlan {
    /// Selected strategy
    pub strategy: JoinStrategy,
    /// Estimated cost
    pub cost: JoinCost,
    /// Build side (for hash join)
    pub build_side: Option<JoinSide>,
    /// Whether to use index
    pub use_index: bool,
    /// Index name if applicable
    pub index_name: Option<String>,
}

/// Which side to build hash table from
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinSide {
    Left,
    Right,
}

/// Join strategy selector
pub struct JoinStrategySelector {
    cost_model: JoinCostModel,
    relationship_stats: HashMap<String, RelationshipCardinality>,
    has_forward_index: HashMap<String, bool>,
    has_reverse_index: HashMap<String, bool>,
}

impl JoinStrategySelector {
    pub fn new(cost_model: JoinCostModel) -> Self {
        Self {
            cost_model,
            relationship_stats: HashMap::new(),
            has_forward_index: HashMap::new(),
            has_reverse_index: HashMap::new(),
        }
    }

    pub fn with_relationship_stats(
        mut self,
        stats: HashMap<String, RelationshipCardinality>,
    ) -> Self {
        self.relationship_stats = stats;
        self
    }

    pub fn with_indexes(
        mut self,
        forward: HashMap<String, bool>,
        reverse: HashMap<String, bool>,
    ) -> Self {
        self.has_forward_index = forward;
        self.has_reverse_index = reverse;
        self
    }

    /// Select the best join strategy for a relationship traversal
    pub fn select_strategy(
        &self,
        relationship_type: &str,
        direction: RelationshipDirection,
        source_rows: f64,
        target_rows: f64,
    ) -> JoinPlan {
        let cardinality = self.relationship_stats
            .get(relationship_type)
            .cloned()
            .unwrap_or_default();

        let has_index = match direction {
            RelationshipDirection::Outgoing => {
                self.has_forward_index.get(relationship_type).copied().unwrap_or(false)
            }
            RelationshipDirection::Incoming => {
                self.has_reverse_index.get(relationship_type).copied().unwrap_or(false)
            }
            RelationshipDirection::Both => {
                self.has_forward_index.get(relationship_type).copied().unwrap_or(false) &&
                self.has_reverse_index.get(relationship_type).copied().unwrap_or(false)
            }
        };

        // Calculate costs for each strategy
        let nested_loop_cost = self.estimate_nested_loop(
            source_rows,
            target_rows,
            &cardinality,
            direction,
        );

        let hash_join_cost = self.estimate_hash_join(
            source_rows,
            target_rows,
            &cardinality,
        );

        let index_cost = if has_index {
            Some(self.estimate_index_traversal(
                source_rows,
                &cardinality,
                direction,
            ))
        } else {
            None
        };

        // Select best strategy
        let mut best_plan = JoinPlan {
            strategy: JoinStrategy::NestedLoop,
            cost: nested_loop_cost.clone(),
            build_side: None,
            use_index: false,
            index_name: None,
        };

        // Compare with hash join
        if hash_join_cost.total_cost < best_plan.cost.total_cost
            && hash_join_cost.memory_bytes <= self.cost_model.available_memory
        {
            let build_side = if source_rows <= target_rows {
                JoinSide::Left
            } else {
                JoinSide::Right
            };

            best_plan = JoinPlan {
                strategy: JoinStrategy::HashJoin,
                cost: hash_join_cost,
                build_side: Some(build_side),
                use_index: false,
                index_name: None,
            };
        }

        // Compare with index traversal
        if let Some(idx_cost) = index_cost {
            if idx_cost.total_cost < best_plan.cost.total_cost {
                best_plan = JoinPlan {
                    strategy: JoinStrategy::IndexTraversal,
                    cost: idx_cost,
                    build_side: None,
                    use_index: true,
                    index_name: Some(format!("idx_{}_{:?}", relationship_type, direction)),
                };
            }
        }

        best_plan
    }

    fn estimate_nested_loop(
        &self,
        source_rows: f64,
        target_rows: f64,
        cardinality: &RelationshipCardinality,
        direction: RelationshipDirection,
    ) -> JoinCost {
        let fan_out = match direction {
            RelationshipDirection::Outgoing => cardinality.fan_out(),
            RelationshipDirection::Incoming => cardinality.fan_in(),
            RelationshipDirection::Both => cardinality.fan_out() + cardinality.fan_in(),
        };

        // For each source row, scan target rows
        let comparisons = source_rows * target_rows;
        let cpu_cost = comparisons * self.cost_model.comparison_cost;

        // I/O: potentially scan target table multiple times
        let io_cost = source_rows * self.cost_model.random_io_cost;

        let output_rows = source_rows * fan_out.max(1.0);

        JoinCost::new(
            cpu_cost + io_cost,
            cpu_cost,
            io_cost,
            0, // No extra memory needed
            output_rows,
        )
    }

    fn estimate_hash_join(
        &self,
        source_rows: f64,
        target_rows: f64,
        cardinality: &RelationshipCardinality,
    ) -> JoinCost {
        // Build hash table on smaller side
        let (build_rows, probe_rows) = if source_rows <= target_rows {
            (source_rows, target_rows)
        } else {
            (target_rows, source_rows)
        };

        // Build phase
        let build_cpu = build_rows * self.cost_model.hash_cost;
        let build_io = (build_rows / 100.0).ceil() * self.cost_model.sequential_io_cost;

        // Probe phase
        let probe_cpu = probe_rows * (self.cost_model.hash_cost + self.cost_model.comparison_cost);
        let probe_io = (probe_rows / 100.0).ceil() * self.cost_model.sequential_io_cost;

        let cpu_cost = build_cpu + probe_cpu;
        let io_cost = build_io + probe_io;

        let memory_bytes = (build_rows as u64) * self.cost_model.hash_entry_size;
        let output_rows = (source_rows * cardinality.fan_out()).min(cardinality.total_edges as f64);

        JoinCost::new(
            cpu_cost + io_cost,
            cpu_cost,
            io_cost,
            memory_bytes,
            output_rows,
        )
    }

    fn estimate_index_traversal(
        &self,
        source_rows: f64,
        cardinality: &RelationshipCardinality,
        direction: RelationshipDirection,
    ) -> JoinCost {
        let fan_out = match direction {
            RelationshipDirection::Outgoing => cardinality.fan_out(),
            RelationshipDirection::Incoming => cardinality.fan_in(),
            RelationshipDirection::Both => cardinality.fan_out() + cardinality.fan_in(),
        };

        // Index lookup per source row
        let lookups = source_rows;
        let cpu_cost = lookups * self.cost_model.hash_cost; // Index is hash-like
        let io_cost = lookups * self.cost_model.random_io_cost * 0.5; // Index is efficient

        let output_rows = source_rows * fan_out.max(1.0);

        JoinCost::new(
            cpu_cost + io_cost,
            cpu_cost,
            io_cost,
            0,
            output_rows,
        )
    }
}

/// Optimization rule that selects join strategies for relationship traversals
pub struct JoinStrategyRule {
    selector: JoinStrategySelector,
    table_stats: HashMap<String, TableStats>,
}

impl JoinStrategyRule {
    pub fn new(
        selector: JoinStrategySelector,
        table_stats: HashMap<String, TableStats>,
    ) -> Self {
        Self {
            selector,
            table_stats,
        }
    }

    pub fn optimize(&self, plan: PlanSet) -> PlanSet {
        self.apply_recursive(plan, None)
    }

    fn apply_recursive(&self, plan: PlanSet, parent_rows: Option<f64>) -> PlanSet {
        match plan {
            PlanSet::HasRelationship {
                direction,
                relationship_type,
                child_set,
            } => {
                // Optimize child first
                let optimized_child = self.apply_recursive(*child_set, parent_rows);

                // Estimate source rows
                let source_rows = parent_rows.unwrap_or(10000.0);

                // Estimate target rows from child
                let target_rows = self.estimate_rows(&optimized_child);

                // Select join strategy
                let join_plan = self.selector.select_strategy(
                    &relationship_type,
                    direction,
                    source_rows,
                    target_rows,
                );

                // Return annotated plan
                PlanSet::RelationshipJoin {
                    direction,
                    relationship_type,
                    child_set: Box::new(optimized_child),
                    strategy: join_plan.strategy,
                    use_index: join_plan.use_index,
                    estimated_cost: join_plan.cost.total_cost,
                }
            }

            PlanSet::Intersect(children) => {
                PlanSet::Intersect(
                    children
                        .into_iter()
                        .map(|c| Box::new(self.apply_recursive(*c, parent_rows)))
                        .collect()
                )
            }

            PlanSet::Union(children) => {
                PlanSet::Union(
                    children
                        .into_iter()
                        .map(|c| Box::new(self.apply_recursive(*c, parent_rows)))
                        .collect()
                )
            }

            PlanSet::ComponentFilter { component, predicates } => {
                let rows = self.table_stats
                    .get(&component.name)
                    .map(|s| s.row_count as f64)
                    .unwrap_or(10000.0);

                // Pass estimated rows to children
                PlanSet::ComponentFilter { component, predicates }
            }

            other => other,
        }
    }

    fn estimate_rows(&self, plan: &PlanSet) -> f64 {
        match plan {
            PlanSet::ComponentFilter { component, .. } => {
                self.table_stats
                    .get(&component.name)
                    .map(|s| s.row_count as f64)
                    .unwrap_or(10000.0)
            }
            PlanSet::Intersect(children) => {
                children
                    .iter()
                    .map(|c| self.estimate_rows(c))
                    .fold(f64::MAX, f64::min)
            }
            PlanSet::Union(children) => {
                children
                    .iter()
                    .map(|c| self.estimate_rows(c))
                    .sum()
            }
            _ => 10000.0,
        }
    }
}
```

## Files to Create/Modify

| File | Action | Description |
|------|--------|-------------|
| `ecsdb-query/src/optimize/join.rs` | Create | Join strategy selection |
| `ecsdb-query/src/optimize/mod.rs` | Modify | Add join module |
| `ecsdb-query/src/plan/mod.rs` | Modify | Add RelationshipJoin variant |

## Acceptance Criteria

1. Nested loop join cost estimation
2. Hash join cost estimation with memory constraint
3. Index traversal cost estimation
4. Strategy selection based on lowest cost
5. Build side selection for hash join
6. Recursive optimization of nested traversals
7. Integration with plan nodes

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_nested_loop_for_small_source() {
        let selector = JoinStrategySelector::new(JoinCostModel::default());

        let plan = selector.select_strategy(
            "owns",
            RelationshipDirection::Outgoing,
            10.0,   // Small source
            10000.0, // Large target
        );

        // Nested loop might be best for very small source
    }

    #[test]
    fn test_hash_join_for_large_tables() {
        let selector = JoinStrategySelector::new(JoinCostModel::default());

        let plan = selector.select_strategy(
            "follows",
            RelationshipDirection::Outgoing,
            10000.0,
            10000.0,
        );

        // Hash join should be preferred for larger tables
        assert!(matches!(plan.strategy, JoinStrategy::HashJoin));
    }

    #[test]
    fn test_index_preferred_when_available() {
        let mut forward = HashMap::new();
        forward.insert("owns".to_string(), true);

        let selector = JoinStrategySelector::new(JoinCostModel::default())
            .with_indexes(forward, HashMap::new());

        let plan = selector.select_strategy(
            "owns",
            RelationshipDirection::Outgoing,
            1000.0,
            10000.0,
        );

        assert_eq!(plan.strategy, JoinStrategy::IndexTraversal);
        assert!(plan.use_index);
    }

    #[test]
    fn test_build_side_selection() {
        let selector = JoinStrategySelector::new(JoinCostModel::default());

        let plan = selector.select_strategy(
            "relates",
            RelationshipDirection::Outgoing,
            100.0,  // Smaller
            10000.0, // Larger
        );

        if plan.strategy == JoinStrategy::HashJoin {
            assert_eq!(plan.build_side, Some(JoinSide::Left));
        }
    }

    #[test]
    fn test_memory_constraint() {
        let cost_model = JoinCostModel {
            available_memory: 1024, // Very small
            ..Default::default()
        };

        let selector = JoinStrategySelector::new(cost_model);

        let plan = selector.select_strategy(
            "relates",
            RelationshipDirection::Outgoing,
            1000000.0, // Would need lots of memory
            1000000.0,
        );

        // Should not use hash join if memory insufficient
        assert_ne!(plan.strategy, JoinStrategy::HashJoin);
    }
}
```

## Performance Considerations

- Index traversal is usually fastest when available
- Hash join requires memory but handles large joins well
- Nested loop good for small outer tables
- Consider pipeline-friendly strategies

## Notes

- Depends on relationship index implementation (Sprint 13)
- Statistics improve strategy selection
- Memory constraints affect hash join viability
- Consider bidirectional traversals specially
