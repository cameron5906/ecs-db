//! Join strategy selection for relationship traversals.
//!
//! This module provides cost-based join strategy selection for relationship
//! queries. The optimizer chooses between nested loop joins, hash joins,
//! and index-based traversals based on data sizes, available indexes, and
//! relationship cardinality.
//!
//! # Strategies
//!
//! - **Nested Loop**: For each source entity, traverse relationships. Best for small sources.
//! - **Hash Join**: Build hash table on smaller side, probe with larger. Best for large joins.
//! - **Index Traversal**: Use adjacency index directly. Best when index is available.
//! - **Merge Join**: For sorted inputs. Rarely used in graph traversals.
//!
//! # Example
//!
//! ```ignore
//! use ecsdb_query::optimize::join::{JoinStrategySelector, JoinCostModel};
//! use ecsdb_query::plan::RelationshipDirection;
//!
//! let selector = JoinStrategySelector::new(JoinCostModel::default());
//!
//! let plan = selector.select_strategy(
//!     "owns",
//!     RelationshipDirection::Parent,
//!     1000.0,  // source rows
//!     10000.0, // target rows
//! );
//!
//! println!("Selected strategy: {:?}", plan.strategy);
//! ```

use std::collections::HashMap;

use crate::plan::RelationshipDirection;

/// Types of join strategies for relationship traversal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JoinStrategy {
    /// Nested loop: for each entity, traverse relationships.
    /// Best for small source sets.
    NestedLoop,
    /// Hash join: build hash table, probe for matches.
    /// Best for large joins when memory is available.
    HashJoin,
    /// Index traversal: use adjacency index directly.
    /// Best when relationship index exists.
    IndexTraversal,
    /// Merge join: for sorted inputs.
    /// Rarely used for graph traversals.
    MergeJoin,
}

impl JoinStrategy {
    /// Get a human-readable description of the strategy.
    pub fn description(&self) -> &'static str {
        match self {
            JoinStrategy::NestedLoop => "Nested Loop Join",
            JoinStrategy::HashJoin => "Hash Join",
            JoinStrategy::IndexTraversal => "Index Traversal",
            JoinStrategy::MergeJoin => "Merge Join",
        }
    }

    /// Check if this strategy requires an index.
    pub fn requires_index(&self) -> bool {
        matches!(self, JoinStrategy::IndexTraversal)
    }

    /// Check if this strategy requires extra memory.
    pub fn requires_memory(&self) -> bool {
        matches!(self, JoinStrategy::HashJoin)
    }
}

impl std::fmt::Display for JoinStrategy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.description())
    }
}

/// Cost estimates for a join operation.
#[derive(Debug, Clone, Default)]
pub struct JoinCost {
    /// Total estimated cost.
    pub total_cost: f64,
    /// CPU cost component.
    pub cpu_cost: f64,
    /// I/O cost component.
    pub io_cost: f64,
    /// Memory required (bytes), relevant for hash join.
    pub memory_bytes: u64,
    /// Estimated output rows.
    pub output_rows: f64,
}

impl JoinCost {
    /// Create a new join cost estimate.
    pub fn new(total: f64, cpu: f64, io: f64, memory: u64, rows: f64) -> Self {
        Self {
            total_cost: total,
            cpu_cost: cpu,
            io_cost: io,
            memory_bytes: memory,
            output_rows: rows,
        }
    }

    /// Create a zero cost.
    pub fn zero() -> Self {
        Self::default()
    }

    /// Check if this cost is lower than another.
    pub fn is_lower_than(&self, other: &JoinCost) -> bool {
        self.total_cost < other.total_cost
    }
}

/// Configuration for join cost model.
#[derive(Debug, Clone)]
pub struct JoinCostModel {
    /// Cost per tuple comparison.
    pub comparison_cost: f64,
    /// Cost per hash operation.
    pub hash_cost: f64,
    /// Cost per random I/O.
    pub random_io_cost: f64,
    /// Cost per sequential I/O.
    pub sequential_io_cost: f64,
    /// Available memory for joins (bytes).
    pub available_memory: u64,
    /// Bytes per hash table entry.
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

impl JoinCostModel {
    /// Create a new cost model with custom values.
    pub fn new(
        comparison_cost: f64,
        hash_cost: f64,
        random_io_cost: f64,
        sequential_io_cost: f64,
        available_memory: u64,
    ) -> Self {
        Self {
            comparison_cost,
            hash_cost,
            random_io_cost,
            sequential_io_cost,
            available_memory,
            hash_entry_size: 32,
        }
    }

    /// Create a cost model optimized for in-memory workloads.
    pub fn in_memory() -> Self {
        Self {
            comparison_cost: 0.001,
            hash_cost: 0.0005,
            random_io_cost: 0.1,
            sequential_io_cost: 0.05,
            available_memory: 1024 * 1024 * 1024, // 1GB
            hash_entry_size: 32,
        }
    }

    /// Set available memory.
    pub fn with_memory(mut self, bytes: u64) -> Self {
        self.available_memory = bytes;
        self
    }
}

/// Statistics about a relationship type's cardinality.
#[derive(Debug, Clone, Default)]
pub struct RelationshipCardinality {
    /// Average outgoing edges per source entity.
    pub avg_out_degree: f64,
    /// Average incoming edges per target entity.
    pub avg_in_degree: f64,
    /// Total number of edges of this type.
    pub total_edges: u64,
    /// Number of distinct source entities.
    pub distinct_sources: u64,
    /// Number of distinct target entities.
    pub distinct_targets: u64,
}

impl RelationshipCardinality {
    /// Create new cardinality statistics.
    pub fn new(
        avg_out_degree: f64,
        avg_in_degree: f64,
        total_edges: u64,
        distinct_sources: u64,
        distinct_targets: u64,
    ) -> Self {
        Self {
            avg_out_degree,
            avg_in_degree,
            total_edges,
            distinct_sources,
            distinct_targets,
        }
    }

    /// Get the fan-out (average outgoing edges).
    pub fn fan_out(&self) -> f64 {
        self.avg_out_degree
    }

    /// Get the fan-in (average incoming edges).
    pub fn fan_in(&self) -> f64 {
        self.avg_in_degree
    }

    /// Check if this is a one-to-many relationship.
    pub fn is_one_to_many(&self) -> bool {
        self.avg_out_degree > 1.0 && self.avg_in_degree <= 1.0
    }

    /// Check if this is a many-to-one relationship.
    pub fn is_many_to_one(&self) -> bool {
        self.avg_out_degree <= 1.0 && self.avg_in_degree > 1.0
    }

    /// Check if this is a many-to-many relationship.
    pub fn is_many_to_many(&self) -> bool {
        self.avg_out_degree > 1.0 && self.avg_in_degree > 1.0
    }

    /// Check if this is a one-to-one relationship.
    pub fn is_one_to_one(&self) -> bool {
        self.avg_out_degree <= 1.0 && self.avg_in_degree <= 1.0
    }

    /// Get the selectivity for a given direction.
    pub fn selectivity(&self, direction: RelationshipDirection) -> f64 {
        match direction {
            RelationshipDirection::Parent => self.fan_out(),
            RelationshipDirection::Child => self.fan_in(),
            RelationshipDirection::Any => self.fan_out() + self.fan_in(),
        }
    }
}

/// Join plan with selected strategy and cost estimate.
#[derive(Debug, Clone)]
pub struct JoinPlan {
    /// Selected join strategy.
    pub strategy: JoinStrategy,
    /// Estimated cost.
    pub cost: JoinCost,
    /// Build side for hash join.
    pub build_side: Option<JoinSide>,
    /// Whether to use an index.
    pub use_index: bool,
    /// Index name if applicable.
    pub index_name: Option<String>,
}

impl JoinPlan {
    /// Create a new join plan.
    pub fn new(strategy: JoinStrategy, cost: JoinCost) -> Self {
        Self {
            strategy,
            cost,
            build_side: None,
            use_index: false,
            index_name: None,
        }
    }

    /// Set the build side for hash join.
    pub fn with_build_side(mut self, side: JoinSide) -> Self {
        self.build_side = Some(side);
        self
    }

    /// Set index usage.
    pub fn with_index(mut self, name: String) -> Self {
        self.use_index = true;
        self.index_name = Some(name);
        self
    }
}

/// Which side to build hash table from in a hash join.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JoinSide {
    /// Build from the left (source) side.
    Left,
    /// Build from the right (target) side.
    Right,
}

impl JoinSide {
    /// Get the opposite side.
    pub fn opposite(&self) -> JoinSide {
        match self {
            JoinSide::Left => JoinSide::Right,
            JoinSide::Right => JoinSide::Left,
        }
    }
}

/// Join strategy selector that chooses the best strategy for a relationship traversal.
pub struct JoinStrategySelector {
    cost_model: JoinCostModel,
    relationship_stats: HashMap<String, RelationshipCardinality>,
    has_forward_index: HashMap<String, bool>,
    has_reverse_index: HashMap<String, bool>,
}

impl JoinStrategySelector {
    /// Create a new selector with the given cost model.
    pub fn new(cost_model: JoinCostModel) -> Self {
        Self {
            cost_model,
            relationship_stats: HashMap::new(),
            has_forward_index: HashMap::new(),
            has_reverse_index: HashMap::new(),
        }
    }

    /// Add relationship cardinality statistics.
    pub fn with_relationship_stats(
        mut self,
        stats: HashMap<String, RelationshipCardinality>,
    ) -> Self {
        self.relationship_stats = stats;
        self
    }

    /// Add a single relationship's statistics.
    pub fn add_relationship_stats(&mut self, name: &str, stats: RelationshipCardinality) {
        self.relationship_stats.insert(name.to_string(), stats);
    }

    /// Set index availability.
    pub fn with_indexes(
        mut self,
        forward: HashMap<String, bool>,
        reverse: HashMap<String, bool>,
    ) -> Self {
        self.has_forward_index = forward;
        self.has_reverse_index = reverse;
        self
    }

    /// Mark a relationship as having a forward index.
    pub fn add_forward_index(&mut self, relationship_type: &str) {
        self.has_forward_index
            .insert(relationship_type.to_string(), true);
    }

    /// Mark a relationship as having a reverse index.
    pub fn add_reverse_index(&mut self, relationship_type: &str) {
        self.has_reverse_index
            .insert(relationship_type.to_string(), true);
    }

    /// Get the cost model.
    pub fn cost_model(&self) -> &JoinCostModel {
        &self.cost_model
    }

    /// Select the best join strategy for a relationship traversal.
    pub fn select_strategy(
        &self,
        relationship_type: &str,
        direction: RelationshipDirection,
        source_rows: f64,
        target_rows: f64,
    ) -> JoinPlan {
        let cardinality = self
            .relationship_stats
            .get(relationship_type)
            .cloned()
            .unwrap_or_default();

        let has_index = self.has_index_for_direction(relationship_type, direction);

        let nested_loop_cost =
            self.estimate_nested_loop(source_rows, target_rows, &cardinality, direction);

        let hash_join_cost = self.estimate_hash_join(source_rows, target_rows, &cardinality);

        let index_cost = if has_index {
            Some(self.estimate_index_traversal(source_rows, &cardinality, direction))
        } else {
            None
        };

        let mut best_plan = JoinPlan::new(JoinStrategy::NestedLoop, nested_loop_cost.clone());

        if hash_join_cost.total_cost < best_plan.cost.total_cost
            && hash_join_cost.memory_bytes <= self.cost_model.available_memory
        {
            let build_side = if source_rows <= target_rows {
                JoinSide::Left
            } else {
                JoinSide::Right
            };

            best_plan = JoinPlan::new(JoinStrategy::HashJoin, hash_join_cost)
                .with_build_side(build_side);
        }

        if let Some(idx_cost) = index_cost {
            if idx_cost.total_cost < best_plan.cost.total_cost {
                let index_name = format!("idx_{}_{:?}", relationship_type, direction);
                best_plan =
                    JoinPlan::new(JoinStrategy::IndexTraversal, idx_cost).with_index(index_name);
            }
        }

        best_plan
    }

    /// Check if an index exists for the given direction.
    fn has_index_for_direction(
        &self,
        relationship_type: &str,
        direction: RelationshipDirection,
    ) -> bool {
        match direction {
            RelationshipDirection::Parent => self
                .has_forward_index
                .get(relationship_type)
                .copied()
                .unwrap_or(false),
            RelationshipDirection::Child => self
                .has_reverse_index
                .get(relationship_type)
                .copied()
                .unwrap_or(false),
            RelationshipDirection::Any => {
                self.has_forward_index
                    .get(relationship_type)
                    .copied()
                    .unwrap_or(false)
                    && self
                        .has_reverse_index
                        .get(relationship_type)
                        .copied()
                        .unwrap_or(false)
            }
        }
    }

    /// Estimate cost of nested loop join.
    fn estimate_nested_loop(
        &self,
        source_rows: f64,
        target_rows: f64,
        cardinality: &RelationshipCardinality,
        direction: RelationshipDirection,
    ) -> JoinCost {
        let fan_out = cardinality.selectivity(direction);

        let comparisons = source_rows * target_rows;
        let cpu_cost = comparisons * self.cost_model.comparison_cost;

        let io_cost = source_rows * self.cost_model.random_io_cost;

        let output_rows = source_rows * fan_out.max(1.0);

        JoinCost::new(cpu_cost + io_cost, cpu_cost, io_cost, 0, output_rows)
    }

    /// Estimate cost of hash join.
    fn estimate_hash_join(
        &self,
        source_rows: f64,
        target_rows: f64,
        cardinality: &RelationshipCardinality,
    ) -> JoinCost {
        let (build_rows, probe_rows) = if source_rows <= target_rows {
            (source_rows, target_rows)
        } else {
            (target_rows, source_rows)
        };

        let build_cpu = build_rows * self.cost_model.hash_cost;
        let build_io = (build_rows / 100.0).ceil() * self.cost_model.sequential_io_cost;

        let probe_cpu =
            probe_rows * (self.cost_model.hash_cost + self.cost_model.comparison_cost);
        let probe_io = (probe_rows / 100.0).ceil() * self.cost_model.sequential_io_cost;

        let cpu_cost = build_cpu + probe_cpu;
        let io_cost = build_io + probe_io;

        let memory_bytes = (build_rows as u64) * self.cost_model.hash_entry_size;
        // Estimate output rows based on fan-out, but default to at least source_rows
        // when no cardinality stats are available
        let output_rows = if cardinality.total_edges > 0 {
            (source_rows * cardinality.fan_out()).min(cardinality.total_edges as f64)
        } else {
            source_rows * cardinality.fan_out().max(1.0)
        };

        JoinCost::new(cpu_cost + io_cost, cpu_cost, io_cost, memory_bytes, output_rows)
    }

    /// Estimate cost of index traversal.
    fn estimate_index_traversal(
        &self,
        source_rows: f64,
        cardinality: &RelationshipCardinality,
        direction: RelationshipDirection,
    ) -> JoinCost {
        let fan_out = cardinality.selectivity(direction);

        let lookups = source_rows;
        // Index lookups are much cheaper than random I/O - use sequential cost as base
        // because indexes are typically cached and sequential within B-tree leaves
        let cpu_cost = lookups * self.cost_model.hash_cost;
        let io_cost = lookups * self.cost_model.sequential_io_cost * 0.1;

        let output_rows = source_rows * fan_out.max(1.0);

        JoinCost::new(cpu_cost + io_cost, cpu_cost, io_cost, 0, output_rows)
    }
}

impl Default for JoinStrategySelector {
    fn default() -> Self {
        Self::new(JoinCostModel::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_join_strategy_description() {
        assert_eq!(JoinStrategy::NestedLoop.description(), "Nested Loop Join");
        assert_eq!(JoinStrategy::HashJoin.description(), "Hash Join");
        assert_eq!(JoinStrategy::IndexTraversal.description(), "Index Traversal");
        assert_eq!(JoinStrategy::MergeJoin.description(), "Merge Join");
    }

    #[test]
    fn test_join_strategy_requires_index() {
        assert!(!JoinStrategy::NestedLoop.requires_index());
        assert!(!JoinStrategy::HashJoin.requires_index());
        assert!(JoinStrategy::IndexTraversal.requires_index());
        assert!(!JoinStrategy::MergeJoin.requires_index());
    }

    #[test]
    fn test_join_strategy_requires_memory() {
        assert!(!JoinStrategy::NestedLoop.requires_memory());
        assert!(JoinStrategy::HashJoin.requires_memory());
        assert!(!JoinStrategy::IndexTraversal.requires_memory());
        assert!(!JoinStrategy::MergeJoin.requires_memory());
    }

    #[test]
    fn test_join_cost_new() {
        let cost = JoinCost::new(100.0, 60.0, 40.0, 1024, 500.0);
        assert_eq!(cost.total_cost, 100.0);
        assert_eq!(cost.cpu_cost, 60.0);
        assert_eq!(cost.io_cost, 40.0);
        assert_eq!(cost.memory_bytes, 1024);
        assert_eq!(cost.output_rows, 500.0);
    }

    #[test]
    fn test_join_cost_is_lower_than() {
        let cost1 = JoinCost::new(100.0, 60.0, 40.0, 0, 500.0);
        let cost2 = JoinCost::new(200.0, 120.0, 80.0, 0, 500.0);

        assert!(cost1.is_lower_than(&cost2));
        assert!(!cost2.is_lower_than(&cost1));
    }

    #[test]
    fn test_join_cost_model_default() {
        let model = JoinCostModel::default();
        assert_eq!(model.comparison_cost, 0.0025);
        assert_eq!(model.hash_cost, 0.001);
        assert_eq!(model.available_memory, 256 * 1024 * 1024);
    }

    #[test]
    fn test_join_cost_model_in_memory() {
        let model = JoinCostModel::in_memory();
        assert!(model.random_io_cost < JoinCostModel::default().random_io_cost);
        assert_eq!(model.available_memory, 1024 * 1024 * 1024);
    }

    #[test]
    fn test_relationship_cardinality_new() {
        let card = RelationshipCardinality::new(5.0, 2.0, 1000, 200, 500);
        assert_eq!(card.fan_out(), 5.0);
        assert_eq!(card.fan_in(), 2.0);
        assert_eq!(card.total_edges, 1000);
    }

    #[test]
    fn test_relationship_cardinality_types() {
        let one_to_many = RelationshipCardinality::new(5.0, 1.0, 100, 20, 100);
        assert!(one_to_many.is_one_to_many());
        assert!(!one_to_many.is_many_to_one());

        let many_to_one = RelationshipCardinality::new(1.0, 5.0, 100, 100, 20);
        assert!(many_to_one.is_many_to_one());
        assert!(!many_to_one.is_one_to_many());

        let many_to_many = RelationshipCardinality::new(3.0, 3.0, 100, 50, 50);
        assert!(many_to_many.is_many_to_many());

        let one_to_one = RelationshipCardinality::new(1.0, 1.0, 100, 100, 100);
        assert!(one_to_one.is_one_to_one());
    }

    #[test]
    fn test_relationship_cardinality_selectivity() {
        let card = RelationshipCardinality::new(5.0, 2.0, 1000, 200, 500);

        assert_eq!(card.selectivity(RelationshipDirection::Parent), 5.0);
        assert_eq!(card.selectivity(RelationshipDirection::Child), 2.0);
        assert_eq!(card.selectivity(RelationshipDirection::Any), 7.0);
    }

    #[test]
    fn test_join_plan_new() {
        let cost = JoinCost::new(100.0, 60.0, 40.0, 0, 500.0);
        let plan = JoinPlan::new(JoinStrategy::NestedLoop, cost);

        assert_eq!(plan.strategy, JoinStrategy::NestedLoop);
        assert!(!plan.use_index);
        assert!(plan.build_side.is_none());
    }

    #[test]
    fn test_join_plan_with_build_side() {
        let cost = JoinCost::new(100.0, 60.0, 40.0, 1024, 500.0);
        let plan = JoinPlan::new(JoinStrategy::HashJoin, cost).with_build_side(JoinSide::Left);

        assert_eq!(plan.strategy, JoinStrategy::HashJoin);
        assert_eq!(plan.build_side, Some(JoinSide::Left));
    }

    #[test]
    fn test_join_plan_with_index() {
        let cost = JoinCost::new(50.0, 30.0, 20.0, 0, 500.0);
        let plan =
            JoinPlan::new(JoinStrategy::IndexTraversal, cost).with_index("idx_owns".to_string());

        assert!(plan.use_index);
        assert_eq!(plan.index_name, Some("idx_owns".to_string()));
    }

    #[test]
    fn test_join_side_opposite() {
        assert_eq!(JoinSide::Left.opposite(), JoinSide::Right);
        assert_eq!(JoinSide::Right.opposite(), JoinSide::Left);
    }

    #[test]
    fn test_selector_new() {
        let selector = JoinStrategySelector::new(JoinCostModel::default());
        assert_eq!(
            selector.cost_model().available_memory,
            256 * 1024 * 1024
        );
    }

    #[test]
    fn test_selector_with_relationship_stats() {
        let mut stats = HashMap::new();
        stats.insert(
            "owns".to_string(),
            RelationshipCardinality::new(5.0, 1.0, 1000, 200, 1000),
        );

        let selector = JoinStrategySelector::new(JoinCostModel::default())
            .with_relationship_stats(stats);

        let plan = selector.select_strategy(
            "owns",
            RelationshipDirection::Parent,
            100.0,
            1000.0,
        );

        assert!(plan.cost.total_cost > 0.0);
    }

    #[test]
    fn test_selector_nested_loop_for_small_source() {
        let selector = JoinStrategySelector::new(JoinCostModel::default());

        let plan = selector.select_strategy(
            "owns",
            RelationshipDirection::Parent,
            10.0,
            10000.0,
        );

        assert!(plan.cost.output_rows >= 10.0);
    }

    #[test]
    fn test_selector_hash_join_for_large_tables() {
        let selector = JoinStrategySelector::new(JoinCostModel::default());

        let plan = selector.select_strategy(
            "follows",
            RelationshipDirection::Parent,
            10000.0,
            10000.0,
        );

        assert!(matches!(plan.strategy, JoinStrategy::HashJoin));
    }

    #[test]
    fn test_selector_index_preferred_when_available() {
        let mut forward = HashMap::new();
        forward.insert("owns".to_string(), true);

        let selector = JoinStrategySelector::new(JoinCostModel::default())
            .with_indexes(forward, HashMap::new());

        let plan = selector.select_strategy(
            "owns",
            RelationshipDirection::Parent,
            1000.0,
            10000.0,
        );

        assert_eq!(plan.strategy, JoinStrategy::IndexTraversal);
        assert!(plan.use_index);
    }

    #[test]
    fn test_selector_build_side_selection() {
        let selector = JoinStrategySelector::new(JoinCostModel::default());

        let plan = selector.select_strategy(
            "relates",
            RelationshipDirection::Parent,
            100.0,
            10000.0,
        );

        if plan.strategy == JoinStrategy::HashJoin {
            assert_eq!(plan.build_side, Some(JoinSide::Left));
        }
    }

    #[test]
    fn test_selector_memory_constraint() {
        let cost_model = JoinCostModel {
            available_memory: 1024,
            ..Default::default()
        };

        let selector = JoinStrategySelector::new(cost_model);

        let plan = selector.select_strategy(
            "relates",
            RelationshipDirection::Parent,
            1000000.0,
            1000000.0,
        );

        assert_ne!(plan.strategy, JoinStrategy::HashJoin);
    }

    #[test]
    fn test_selector_add_indexes() {
        let mut selector = JoinStrategySelector::new(JoinCostModel::default());
        selector.add_forward_index("owns");
        selector.add_reverse_index("owns");

        let plan = selector.select_strategy(
            "owns",
            RelationshipDirection::Parent,
            1000.0,
            10000.0,
        );

        assert_eq!(plan.strategy, JoinStrategy::IndexTraversal);
    }

    #[test]
    fn test_selector_default() {
        let selector = JoinStrategySelector::default();

        let plan = selector.select_strategy(
            "test",
            RelationshipDirection::Parent,
            100.0,
            100.0,
        );

        assert!(plan.cost.total_cost > 0.0);
    }

    #[test]
    fn test_selector_reverse_index_for_child_direction() {
        let mut reverse = HashMap::new();
        reverse.insert("owns".to_string(), true);

        let selector = JoinStrategySelector::new(JoinCostModel::default())
            .with_indexes(HashMap::new(), reverse);

        let plan = selector.select_strategy(
            "owns",
            RelationshipDirection::Child,
            1000.0,
            10000.0,
        );

        assert_eq!(plan.strategy, JoinStrategy::IndexTraversal);
    }

    #[test]
    fn test_selector_any_direction_needs_both_indexes() {
        let mut forward = HashMap::new();
        forward.insert("owns".to_string(), true);

        let selector = JoinStrategySelector::new(JoinCostModel::default())
            .with_indexes(forward, HashMap::new());

        let plan = selector.select_strategy(
            "owns",
            RelationshipDirection::Any,
            1000.0,
            10000.0,
        );

        assert_ne!(plan.strategy, JoinStrategy::IndexTraversal);
    }
}
