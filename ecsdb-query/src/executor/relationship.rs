//! Relationship query executor.
//!
//! This module provides execution of relationship traversal queries,
//! enabling queries like "find all entities with children matching X"
//! or "find all parents of entities Y".
//!
//! # Overview
//!
//! The `RelationshipExecutor` takes a `PlanSet::HasRelationship` node and
//! executes it against a `RelationshipManager` to produce entity IDs that
//! match the relationship criteria.
//!
//! # Example
//!
//! ```ignore
//! use ecsdb_query::executor::relationship::{RelationshipExecutor, RelationshipConfig};
//! use ecsdb_query::plan::{PlanSet, RelationshipDirection};
//!
//! // Find all entities that have children with the "Weapon" component
//! let plan = PlanSet::has_relationship(
//!     RelationshipDirection::Parent,
//!     Some("equips".to_string()),
//!     PlanSet::component_filter(ComponentRef::new("Weapon"), vec![]),
//! );
//!
//! let executor = RelationshipExecutor::new(manager);
//! let entity_ids = executor.execute(&plan)?;
//! ```

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use uuid::Uuid;

use ecsdb_core::edge::{
    RelationshipDirection as EdgeDirection, RelationshipFilter, RelationshipManager,
};

use crate::plan::{PlanSet, RelationshipDirection};
use super::{ExecutorError, ExecutorResult};

/// Configuration for relationship query execution.
#[derive(Debug, Clone)]
pub struct RelationshipConfig {
    /// Maximum depth for recursive traversals.
    pub max_depth: usize,
    /// Maximum entities to process in a single traversal.
    pub max_entities: usize,
    /// Batch size for processing source entities.
    pub batch_size: usize,
}

impl Default for RelationshipConfig {
    fn default() -> Self {
        Self {
            max_depth: 10,
            max_entities: 100_000,
            batch_size: 1000,
        }
    }
}

impl RelationshipConfig {
    /// Create a new configuration with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the maximum traversal depth.
    pub fn with_max_depth(mut self, depth: usize) -> Self {
        self.max_depth = depth;
        self
    }

    /// Set the maximum entities to process.
    pub fn with_max_entities(mut self, max: usize) -> Self {
        self.max_entities = max;
        self
    }

    /// Set the batch size.
    pub fn with_batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }
}

/// Result of relationship query execution.
#[derive(Debug, Clone)]
pub struct RelationshipQueryResult {
    /// Entity IDs that match the relationship query.
    pub entity_ids: Vec<Uuid>,
    /// Number of relationships traversed.
    pub traversals: usize,
    /// Maximum depth reached during traversal.
    pub max_depth_reached: usize,
    /// Whether the result was truncated due to limits.
    pub truncated: bool,
}

impl RelationshipQueryResult {
    /// Create a new empty result.
    pub fn empty() -> Self {
        Self {
            entity_ids: Vec::new(),
            traversals: 0,
            max_depth_reached: 0,
            truncated: false,
        }
    }

    /// Create a result with entity IDs.
    pub fn with_entities(entity_ids: Vec<Uuid>) -> Self {
        Self {
            entity_ids,
            traversals: 0,
            max_depth_reached: 0,
            truncated: false,
        }
    }
}

/// Executor for relationship queries.
///
/// Handles execution of `PlanSet::HasRelationship` nodes by traversing
/// the relationship graph and collecting matching entities.
pub struct RelationshipExecutor<M: RelationshipManager> {
    /// The relationship manager to query against.
    manager: Arc<M>,
    /// Execution configuration.
    config: RelationshipConfig,
}

impl<M: RelationshipManager> std::fmt::Debug for RelationshipExecutor<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelationshipExecutor")
            .field("config", &self.config)
            .finish()
    }
}

impl<M: RelationshipManager> RelationshipExecutor<M> {
    /// Create a new relationship executor.
    pub fn new(manager: Arc<M>) -> Self {
        Self {
            manager,
            config: RelationshipConfig::default(),
        }
    }

    /// Create a new relationship executor with custom configuration.
    pub fn with_config(manager: Arc<M>, config: RelationshipConfig) -> Self {
        Self { manager, config }
    }

    /// Execute a relationship plan and return matching entity IDs.
    ///
    /// This method handles `PlanSet::HasRelationship` nodes by:
    /// 1. Extracting source entity IDs from the child plan
    /// 2. Traversing relationships based on direction
    /// 3. Collecting and returning the related entities
    pub fn execute(
        &self,
        plan: &PlanSet,
        source_entities: &[Uuid],
    ) -> ExecutorResult<RelationshipQueryResult> {
        match plan {
            PlanSet::HasRelationship {
                direction,
                relationship_type,
                child_set: _,
            } => {
                self.execute_relationship_query(source_entities, *direction, relationship_type.as_deref())
            }
            _ => Err(ExecutorError::NotRelationshipPlan),
        }
    }

    /// Execute a relationship query with the given parameters.
    fn execute_relationship_query(
        &self,
        source_entities: &[Uuid],
        direction: RelationshipDirection,
        relationship_type: Option<&str>,
    ) -> ExecutorResult<RelationshipQueryResult> {
        if source_entities.is_empty() {
            return Ok(RelationshipQueryResult::empty());
        }

        let edge_direction = Self::convert_direction(direction);
        let mut result_ids = HashSet::new();
        let mut traversals = 0;

        for &entity_id in source_entities {
            if result_ids.len() >= self.config.max_entities {
                return Ok(RelationshipQueryResult {
                    entity_ids: result_ids.into_iter().collect(),
                    traversals,
                    max_depth_reached: 1,
                    truncated: true,
                });
            }

            let filter = self.build_filter(relationship_type);
            let related = self.get_related_entities(entity_id, edge_direction, &filter)?;
            traversals += related.len();

            for related_id in related {
                result_ids.insert(related_id);
            }
        }

        Ok(RelationshipQueryResult {
            entity_ids: result_ids.into_iter().collect(),
            traversals,
            max_depth_reached: 1,
            truncated: false,
        })
    }

    /// Execute a recursive relationship traversal.
    ///
    /// Performs a breadth-first traversal up to `max_depth` hops from
    /// the source entities.
    pub fn execute_recursive(
        &self,
        source_entities: &[Uuid],
        direction: RelationshipDirection,
        relationship_type: Option<&str>,
        max_depth: usize,
    ) -> ExecutorResult<RelationshipQueryResult> {
        if source_entities.is_empty() {
            return Ok(RelationshipQueryResult::empty());
        }

        let max_depth = max_depth.min(self.config.max_depth);
        let edge_direction = Self::convert_direction(direction);
        let filter = self.build_filter(relationship_type);

        let mut visited: HashSet<Uuid> = HashSet::new();
        let mut queue: VecDeque<(Uuid, usize)> = VecDeque::new();
        let mut result_ids: Vec<Uuid> = Vec::new();
        let mut traversals = 0;
        let mut max_depth_reached = 0;

        for &entity_id in source_entities {
            queue.push_back((entity_id, 0));
            visited.insert(entity_id);
        }

        while let Some((entity_id, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }

            if result_ids.len() >= self.config.max_entities {
                return Ok(RelationshipQueryResult {
                    entity_ids: result_ids,
                    traversals,
                    max_depth_reached,
                    truncated: true,
                });
            }

            let related = self.get_related_entities(entity_id, edge_direction, &filter)?;
            traversals += related.len();

            for related_id in related {
                if !visited.contains(&related_id) {
                    visited.insert(related_id);
                    result_ids.push(related_id);
                    queue.push_back((related_id, depth + 1));
                    max_depth_reached = max_depth_reached.max(depth + 1);
                }
            }
        }

        Ok(RelationshipQueryResult {
            entity_ids: result_ids,
            traversals,
            max_depth_reached,
            truncated: false,
        })
    }

    /// Find entities that have relationships to entities in the target set.
    ///
    /// This is useful for queries like "find all players that own items with value > 100".
    pub fn find_with_related_in_set(
        &self,
        direction: RelationshipDirection,
        relationship_type: Option<&str>,
        target_set: &HashSet<Uuid>,
    ) -> ExecutorResult<RelationshipQueryResult> {
        if target_set.is_empty() {
            return Ok(RelationshipQueryResult::empty());
        }

        let inverse_direction = Self::convert_direction(Self::invert_direction(direction));
        let filter = self.build_filter(relationship_type);

        let mut result_ids = HashSet::new();
        let mut traversals = 0;

        for &target_id in target_set {
            if result_ids.len() >= self.config.max_entities {
                return Ok(RelationshipQueryResult {
                    entity_ids: result_ids.into_iter().collect(),
                    traversals,
                    max_depth_reached: 1,
                    truncated: true,
                });
            }

            let related = self.get_related_entities(target_id, inverse_direction, &filter)?;
            traversals += related.len();

            for related_id in related {
                result_ids.insert(related_id);
            }
        }

        Ok(RelationshipQueryResult {
            entity_ids: result_ids.into_iter().collect(),
            traversals,
            max_depth_reached: 1,
            truncated: false,
        })
    }

    /// Check if a path exists between two entities.
    pub fn has_path(
        &self,
        from: Uuid,
        to: Uuid,
        direction: RelationshipDirection,
        relationship_type: Option<&str>,
        max_depth: usize,
    ) -> ExecutorResult<bool> {
        if from == to {
            return Ok(true);
        }

        let max_depth = max_depth.min(self.config.max_depth);
        let edge_direction = Self::convert_direction(direction);
        let filter = self.build_filter(relationship_type);

        let mut visited: HashSet<Uuid> = HashSet::new();
        let mut queue: VecDeque<(Uuid, usize)> = VecDeque::new();

        queue.push_back((from, 0));
        visited.insert(from);

        while let Some((entity_id, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }

            let related = self.get_related_entities(entity_id, edge_direction, &filter)?;

            for related_id in related {
                if related_id == to {
                    return Ok(true);
                }

                if !visited.contains(&related_id) {
                    visited.insert(related_id);
                    queue.push_back((related_id, depth + 1));
                }
            }
        }

        Ok(false)
    }

    /// Get shortest path between two entities.
    pub fn shortest_path(
        &self,
        from: Uuid,
        to: Uuid,
        direction: RelationshipDirection,
        relationship_type: Option<&str>,
        max_depth: usize,
    ) -> ExecutorResult<Option<Vec<Uuid>>> {
        if from == to {
            return Ok(Some(vec![from]));
        }

        let max_depth = max_depth.min(self.config.max_depth);
        let edge_direction = Self::convert_direction(direction);
        let filter = self.build_filter(relationship_type);

        let mut visited: HashSet<Uuid> = HashSet::new();
        let mut queue: VecDeque<(Uuid, usize)> = VecDeque::new();
        let mut parent: HashMap<Uuid, Uuid> = HashMap::new();

        queue.push_back((from, 0));
        visited.insert(from);

        while let Some((entity_id, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }

            let related = self.get_related_entities(entity_id, edge_direction, &filter)?;

            for related_id in related {
                if related_id == to {
                    let mut path = vec![to];
                    let mut current = entity_id;
                    while current != from {
                        path.push(current);
                        current = *parent.get(&current).unwrap();
                    }
                    path.push(from);
                    path.reverse();
                    return Ok(Some(path));
                }

                if !visited.contains(&related_id) {
                    visited.insert(related_id);
                    parent.insert(related_id, entity_id);
                    queue.push_back((related_id, depth + 1));
                }
            }
        }

        Ok(None)
    }

    /// Get related entities using the relationship manager.
    fn get_related_entities(
        &self,
        entity_id: Uuid,
        direction: EdgeDirection,
        filter: &RelationshipFilter,
    ) -> ExecutorResult<Vec<Uuid>> {
        self.manager
            .get_relationships(entity_id, direction, filter.clone())
            .map(|edges| {
                edges
                    .iter()
                    .map(|e| {
                        match direction {
                            EdgeDirection::Outgoing => e.target,
                            EdgeDirection::Incoming => e.source,
                            EdgeDirection::Both => {
                                if e.source == entity_id {
                                    e.target
                                } else {
                                    e.source
                                }
                            }
                        }
                    })
                    .collect()
            })
            .map_err(|e| ExecutorError::RelationshipFailed(e.to_string()))
    }

    /// Build a relationship filter from optional type.
    fn build_filter(&self, relationship_type: Option<&str>) -> RelationshipFilter {
        let mut filter = RelationshipFilter::new();
        if let Some(rel_type) = relationship_type {
            filter = filter.with_type(rel_type);
        }
        filter
    }

    /// Convert plan direction to edge direction.
    fn convert_direction(direction: RelationshipDirection) -> EdgeDirection {
        match direction {
            RelationshipDirection::Parent => EdgeDirection::Outgoing,
            RelationshipDirection::Child => EdgeDirection::Incoming,
            RelationshipDirection::Any => EdgeDirection::Both,
        }
    }

    /// Invert a relationship direction.
    fn invert_direction(direction: RelationshipDirection) -> RelationshipDirection {
        match direction {
            RelationshipDirection::Parent => RelationshipDirection::Child,
            RelationshipDirection::Child => RelationshipDirection::Parent,
            RelationshipDirection::Any => RelationshipDirection::Any,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecsdb_core::edge::{
        CreateEdgeRequest, Edge, EdgeId, RelationshipResult,
        RelationshipStats, RelationshipType,
    };

    struct MockRelationshipManager {
        edges: Vec<Edge>,
    }

    impl MockRelationshipManager {
        fn new() -> Self {
            Self { edges: Vec::new() }
        }

        fn with_edges(edges: Vec<Edge>) -> Self {
            Self { edges }
        }
    }

    impl RelationshipManager for MockRelationshipManager {
        fn create_relationship(
            &self,
            _source: Uuid,
            _target: Uuid,
            _relationship_type: RelationshipType,
            _payload: Option<Vec<u8>>,
            _txn_id: u64,
        ) -> RelationshipResult<Edge> {
            unimplemented!("not needed for tests")
        }

        fn create_relationships_batch(
            &self,
            _requests: Vec<CreateEdgeRequest>,
            _txn_id: u64,
        ) -> Vec<RelationshipResult<Edge>> {
            unimplemented!("not needed for tests")
        }

        fn get_relationship(&self, _edge_id: EdgeId) -> RelationshipResult<Edge> {
            unimplemented!("not needed for tests")
        }

        fn get_relationships(
            &self,
            entity_id: Uuid,
            direction: EdgeDirection,
            filter: RelationshipFilter,
        ) -> RelationshipResult<Vec<Edge>> {
            let matching: Vec<Edge> = self
                .edges
                .iter()
                .filter(|e| {
                    let dir_match = match direction {
                        EdgeDirection::Outgoing => e.source == entity_id,
                        EdgeDirection::Incoming => e.target == entity_id,
                        EdgeDirection::Both => e.source == entity_id || e.target == entity_id,
                    };

                    let type_match = filter
                        .relationship_type
                        .as_ref()
                        .map(|t| e.relationship_type.name == *t)
                        .unwrap_or(true);

                    dir_match && type_match
                })
                .cloned()
                .collect();

            Ok(matching)
        }

        fn get_neighbors(
            &self,
            _entity: Uuid,
            _direction: EdgeDirection,
            _relationship_type: Option<&str>,
        ) -> RelationshipResult<Vec<Uuid>> {
            unimplemented!("not needed for tests")
        }

        fn has_relationship(
            &self,
            _source: Uuid,
            _target: Uuid,
            _relationship_type: Option<&str>,
        ) -> bool {
            unimplemented!("not needed for tests")
        }

        fn get_relationship_between(
            &self,
            _source: Uuid,
            _target: Uuid,
            _relationship_type: Option<&str>,
        ) -> RelationshipResult<Option<Edge>> {
            unimplemented!("not needed for tests")
        }

        fn update_relationship(
            &self,
            _edge_id: EdgeId,
            _payload: Option<Vec<u8>>,
            _txn_id: u64,
        ) -> RelationshipResult<Edge> {
            unimplemented!("not needed for tests")
        }

        fn delete_relationship(&self, _edge_id: EdgeId, _txn_id: u64) -> RelationshipResult<()> {
            unimplemented!("not needed for tests")
        }

        fn delete_relationships_for_entity(
            &self,
            _entity: Uuid,
            _direction: EdgeDirection,
            _txn_id: u64,
        ) -> RelationshipResult<usize> {
            unimplemented!("not needed for tests")
        }

        fn count_relationships(
            &self,
            _entity: Uuid,
            _direction: EdgeDirection,
            _relationship_type: Option<&str>,
        ) -> usize {
            unimplemented!("not needed for tests")
        }

        fn get_stats(&self) -> RelationshipStats {
            RelationshipStats::default()
        }

        fn has_any_relationships(&self, _entity: Uuid) -> bool {
            unimplemented!("not needed for tests")
        }
    }

    fn make_edge(source: Uuid, target: Uuid, rel_type: &str) -> Edge {
        Edge::new(source, target, RelationshipType::new(rel_type), 1)
    }

    #[test]
    fn test_config_default() {
        let config = RelationshipConfig::default();
        assert_eq!(config.max_depth, 10);
        assert_eq!(config.max_entities, 100_000);
        assert_eq!(config.batch_size, 1000);
    }

    #[test]
    fn test_config_builder() {
        let config = RelationshipConfig::new()
            .with_max_depth(5)
            .with_max_entities(1000)
            .with_batch_size(100);

        assert_eq!(config.max_depth, 5);
        assert_eq!(config.max_entities, 1000);
        assert_eq!(config.batch_size, 100);
    }

    #[test]
    fn test_query_result_empty() {
        let result = RelationshipQueryResult::empty();
        assert!(result.entity_ids.is_empty());
        assert_eq!(result.traversals, 0);
        assert!(!result.truncated);
    }

    #[test]
    fn test_query_result_with_entities() {
        let ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        let result = RelationshipQueryResult::with_entities(ids.clone());
        assert_eq!(result.entity_ids.len(), 2);
    }

    #[test]
    fn test_execute_empty_sources() {
        let manager = Arc::new(MockRelationshipManager::new());
        let executor = RelationshipExecutor::new(manager);

        let plan = PlanSet::has_relationship(
            RelationshipDirection::Parent,
            None,
            PlanSet::base(),
        );

        let result = executor.execute(&plan, &[]).unwrap();
        assert!(result.entity_ids.is_empty());
    }

    #[test]
    fn test_execute_non_relationship_plan() {
        let manager = Arc::new(MockRelationshipManager::new());
        let executor = RelationshipExecutor::new(manager);

        let plan = PlanSet::base();
        let result = executor.execute(&plan, &[Uuid::new_v4()]);

        assert!(matches!(result, Err(ExecutorError::NotRelationshipPlan)));
    }

    #[test]
    fn test_execute_find_children() {
        let parent = Uuid::new_v4();
        let child1 = Uuid::new_v4();
        let child2 = Uuid::new_v4();

        let edges = vec![
            make_edge(parent, child1, "contains"),
            make_edge(parent, child2, "contains"),
        ];

        let manager = Arc::new(MockRelationshipManager::with_edges(edges));
        let executor = RelationshipExecutor::new(manager);

        let plan = PlanSet::has_relationship(
            RelationshipDirection::Parent,
            None,
            PlanSet::base(),
        );

        let result = executor.execute(&plan, &[parent]).unwrap();
        assert_eq!(result.entity_ids.len(), 2);
        assert!(result.entity_ids.contains(&child1));
        assert!(result.entity_ids.contains(&child2));
    }

    #[test]
    fn test_execute_find_parents() {
        let parent1 = Uuid::new_v4();
        let parent2 = Uuid::new_v4();
        let child = Uuid::new_v4();

        let edges = vec![
            make_edge(parent1, child, "contains"),
            make_edge(parent2, child, "contains"),
        ];

        let manager = Arc::new(MockRelationshipManager::with_edges(edges));
        let executor = RelationshipExecutor::new(manager);

        let plan = PlanSet::has_relationship(
            RelationshipDirection::Child,
            None,
            PlanSet::base(),
        );

        let result = executor.execute(&plan, &[child]).unwrap();
        assert_eq!(result.entity_ids.len(), 2);
        assert!(result.entity_ids.contains(&parent1));
        assert!(result.entity_ids.contains(&parent2));
    }

    #[test]
    fn test_execute_with_relationship_type() {
        let parent = Uuid::new_v4();
        let child1 = Uuid::new_v4();
        let child2 = Uuid::new_v4();

        let edges = vec![
            make_edge(parent, child1, "owns"),
            make_edge(parent, child2, "contains"),
        ];

        let manager = Arc::new(MockRelationshipManager::with_edges(edges));
        let executor = RelationshipExecutor::new(manager);

        let plan = PlanSet::has_relationship(
            RelationshipDirection::Parent,
            Some("owns".to_string()),
            PlanSet::base(),
        );

        let result = executor.execute(&plan, &[parent]).unwrap();
        assert_eq!(result.entity_ids.len(), 1);
        assert!(result.entity_ids.contains(&child1));
    }

    #[test]
    fn test_execute_recursive() {
        let root = Uuid::new_v4();
        let level1_a = Uuid::new_v4();
        let level1_b = Uuid::new_v4();
        let level2 = Uuid::new_v4();

        let edges = vec![
            make_edge(root, level1_a, "contains"),
            make_edge(root, level1_b, "contains"),
            make_edge(level1_a, level2, "contains"),
        ];

        let manager = Arc::new(MockRelationshipManager::with_edges(edges));
        let executor = RelationshipExecutor::new(manager);

        let result = executor
            .execute_recursive(&[root], RelationshipDirection::Parent, None, 2)
            .unwrap();

        assert_eq!(result.entity_ids.len(), 3);
        assert!(result.entity_ids.contains(&level1_a));
        assert!(result.entity_ids.contains(&level1_b));
        assert!(result.entity_ids.contains(&level2));
        assert_eq!(result.max_depth_reached, 2);
    }

    #[test]
    fn test_execute_recursive_max_depth() {
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();
        let e3 = Uuid::new_v4();
        let e4 = Uuid::new_v4();

        let edges = vec![
            make_edge(e1, e2, "contains"),
            make_edge(e2, e3, "contains"),
            make_edge(e3, e4, "contains"),
        ];

        let manager = Arc::new(MockRelationshipManager::with_edges(edges));
        let executor = RelationshipExecutor::new(manager);

        let result = executor
            .execute_recursive(&[e1], RelationshipDirection::Parent, None, 2)
            .unwrap();

        assert_eq!(result.entity_ids.len(), 2);
        assert!(result.entity_ids.contains(&e2));
        assert!(result.entity_ids.contains(&e3));
        assert!(!result.entity_ids.contains(&e4));
    }

    #[test]
    fn test_has_path_same_entity() {
        let manager = Arc::new(MockRelationshipManager::new());
        let executor = RelationshipExecutor::new(manager);

        let entity = Uuid::new_v4();
        let result = executor.has_path(entity, entity, RelationshipDirection::Any, None, 10).unwrap();
        assert!(result);
    }

    #[test]
    fn test_has_path_direct() {
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();

        let edges = vec![make_edge(e1, e2, "contains")];
        let manager = Arc::new(MockRelationshipManager::with_edges(edges));
        let executor = RelationshipExecutor::new(manager);

        let result = executor.has_path(e1, e2, RelationshipDirection::Parent, None, 10).unwrap();
        assert!(result);
    }

    #[test]
    fn test_has_path_indirect() {
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();
        let e3 = Uuid::new_v4();

        let edges = vec![
            make_edge(e1, e2, "contains"),
            make_edge(e2, e3, "contains"),
        ];
        let manager = Arc::new(MockRelationshipManager::with_edges(edges));
        let executor = RelationshipExecutor::new(manager);

        let result = executor.has_path(e1, e3, RelationshipDirection::Parent, None, 10).unwrap();
        assert!(result);
    }

    #[test]
    fn test_has_path_no_path() {
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();

        let manager = Arc::new(MockRelationshipManager::new());
        let executor = RelationshipExecutor::new(manager);

        let result = executor.has_path(e1, e2, RelationshipDirection::Parent, None, 10).unwrap();
        assert!(!result);
    }

    #[test]
    fn test_shortest_path_same_entity() {
        let manager = Arc::new(MockRelationshipManager::new());
        let executor = RelationshipExecutor::new(manager);

        let entity = Uuid::new_v4();
        let result = executor.shortest_path(entity, entity, RelationshipDirection::Any, None, 10).unwrap();
        assert_eq!(result, Some(vec![entity]));
    }

    #[test]
    fn test_shortest_path_direct() {
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();

        let edges = vec![make_edge(e1, e2, "contains")];
        let manager = Arc::new(MockRelationshipManager::with_edges(edges));
        let executor = RelationshipExecutor::new(manager);

        let result = executor.shortest_path(e1, e2, RelationshipDirection::Parent, None, 10).unwrap();
        assert_eq!(result, Some(vec![e1, e2]));
    }

    #[test]
    fn test_shortest_path_indirect() {
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();
        let e3 = Uuid::new_v4();

        let edges = vec![
            make_edge(e1, e2, "contains"),
            make_edge(e2, e3, "contains"),
        ];
        let manager = Arc::new(MockRelationshipManager::with_edges(edges));
        let executor = RelationshipExecutor::new(manager);

        let result = executor.shortest_path(e1, e3, RelationshipDirection::Parent, None, 10).unwrap();
        assert_eq!(result, Some(vec![e1, e2, e3]));
    }

    #[test]
    fn test_shortest_path_no_path() {
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();

        let manager = Arc::new(MockRelationshipManager::new());
        let executor = RelationshipExecutor::new(manager);

        let result = executor.shortest_path(e1, e2, RelationshipDirection::Parent, None, 10).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_find_with_related_in_set() {
        let parent1 = Uuid::new_v4();
        let parent2 = Uuid::new_v4();
        let child1 = Uuid::new_v4();
        let child2 = Uuid::new_v4();

        let edges = vec![
            make_edge(parent1, child1, "contains"),
            make_edge(parent2, child2, "contains"),
        ];

        let manager = Arc::new(MockRelationshipManager::with_edges(edges));
        let executor = RelationshipExecutor::new(manager);

        let target_set: HashSet<Uuid> = vec![child1].into_iter().collect();
        let result = executor
            .find_with_related_in_set(RelationshipDirection::Parent, None, &target_set)
            .unwrap();

        assert_eq!(result.entity_ids.len(), 1);
        assert!(result.entity_ids.contains(&parent1));
    }

    #[test]
    fn test_find_with_related_in_set_empty() {
        let manager = Arc::new(MockRelationshipManager::new());
        let executor = RelationshipExecutor::new(manager);

        let target_set: HashSet<Uuid> = HashSet::new();
        let result = executor
            .find_with_related_in_set(RelationshipDirection::Parent, None, &target_set)
            .unwrap();

        assert!(result.entity_ids.is_empty());
    }

    #[test]
    fn test_executor_debug() {
        let manager = Arc::new(MockRelationshipManager::new());
        let executor = RelationshipExecutor::new(manager);
        let debug = format!("{:?}", executor);
        assert!(debug.contains("RelationshipExecutor"));
    }

    #[test]
    fn test_convert_direction() {
        assert!(matches!(
            RelationshipExecutor::<MockRelationshipManager>::convert_direction(RelationshipDirection::Parent),
            EdgeDirection::Outgoing
        ));
        assert!(matches!(
            RelationshipExecutor::<MockRelationshipManager>::convert_direction(RelationshipDirection::Child),
            EdgeDirection::Incoming
        ));
        assert!(matches!(
            RelationshipExecutor::<MockRelationshipManager>::convert_direction(RelationshipDirection::Any),
            EdgeDirection::Both
        ));
    }

    #[test]
    fn test_invert_direction() {
        assert_eq!(
            RelationshipExecutor::<MockRelationshipManager>::invert_direction(RelationshipDirection::Parent),
            RelationshipDirection::Child
        );
        assert_eq!(
            RelationshipExecutor::<MockRelationshipManager>::invert_direction(RelationshipDirection::Child),
            RelationshipDirection::Parent
        );
        assert_eq!(
            RelationshipExecutor::<MockRelationshipManager>::invert_direction(RelationshipDirection::Any),
            RelationshipDirection::Any
        );
    }
}
