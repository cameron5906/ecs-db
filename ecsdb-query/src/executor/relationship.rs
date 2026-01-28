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
//! # Traversal Executors
//!
//! This module also provides `PlanExecutor`-based traversal executors:
//!
//! - [`RelationshipTraversalExecutor`]: Single-hop relationship traversal
//! - [`MultiHopTraversalExecutor`]: Multi-hop BFS traversal with depth limits
//! - [`HasRelationshipExecutor`]: Filter entities by relationship existence
//! - [`TraversalBuilder`]: Fluent builder for creating traversal executors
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
use std::time::{Duration, Instant};

use uuid::Uuid;

use ecsdb_core::edge::{
    RelationshipDirection as EdgeDirection, RelationshipFilter, RelationshipManager,
};

use crate::plan::{PlanSet, RelationshipDirection};
use super::plan_executor::{EntityBatch, PlanExecutor};
use super::query::{NodeExecutionStats, QueryError, QueryResult};
use super::vectorized::DEFAULT_BATCH_SIZE;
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

// =============================================================================
// PlanExecutor-based Traversal Types
// =============================================================================

/// Direction of relationship traversal for PlanExecutor-based executors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TraversalDirection {
    /// Traverse to children (outgoing edges).
    #[default]
    Children,
    /// Traverse to parents (incoming edges).
    Parents,
    /// Traverse both directions.
    Both,
}

impl TraversalDirection {
    /// Convert to edge direction for RelationshipManager.
    pub fn to_edge_direction(self) -> EdgeDirection {
        match self {
            TraversalDirection::Children => EdgeDirection::Outgoing,
            TraversalDirection::Parents => EdgeDirection::Incoming,
            TraversalDirection::Both => EdgeDirection::Both,
        }
    }
}

/// Type of relationship to traverse.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum TraversalRelType {
    /// Parent-child hierarchy (default).
    #[default]
    ParentChild,
    /// Custom named relationship.
    Custom(String),
    /// Any relationship type.
    Any,
}

impl TraversalRelType {
    /// Get the relationship type name if specific.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            TraversalRelType::ParentChild => Some("parent_child"),
            TraversalRelType::Custom(s) => Some(s.as_str()),
            TraversalRelType::Any => None,
        }
    }
}

/// Configuration for relationship traversal.
#[derive(Debug, Clone)]
pub struct TraversalConfig {
    /// Direction to traverse.
    pub direction: TraversalDirection,
    /// Type of relationship.
    pub relationship_type: TraversalRelType,
    /// Minimum depth (0 = include source).
    pub min_depth: usize,
    /// Maximum depth (None = unlimited).
    pub max_depth: Option<usize>,
    /// Whether to include the source entities in results.
    pub include_source: bool,
    /// Whether to deduplicate results.
    pub deduplicate: bool,
    /// Batch size for output.
    pub batch_size: usize,
}

impl Default for TraversalConfig {
    fn default() -> Self {
        Self {
            direction: TraversalDirection::Children,
            relationship_type: TraversalRelType::ParentChild,
            min_depth: 1,
            max_depth: Some(1),
            include_source: false,
            deduplicate: true,
            batch_size: DEFAULT_BATCH_SIZE,
        }
    }
}

impl TraversalConfig {
    /// Create a new configuration with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the traversal direction.
    pub fn with_direction(mut self, direction: TraversalDirection) -> Self {
        self.direction = direction;
        self
    }

    /// Set the relationship type.
    pub fn with_relationship_type(mut self, rel_type: TraversalRelType) -> Self {
        self.relationship_type = rel_type;
        self
    }

    /// Set the depth range.
    pub fn with_depth(mut self, min: usize, max: Option<usize>) -> Self {
        self.min_depth = min;
        self.max_depth = max;
        self
    }

    /// Configure for single-hop traversal.
    pub fn single_hop(mut self) -> Self {
        self.min_depth = 1;
        self.max_depth = Some(1);
        self
    }

    /// Configure for multi-hop traversal.
    pub fn multi_hop(mut self, max_depth: usize) -> Self {
        self.min_depth = 1;
        self.max_depth = Some(max_depth);
        self
    }

    /// Set whether to include source entities.
    pub fn with_include_source(mut self, include: bool) -> Self {
        self.include_source = include;
        self
    }

    /// Set whether to deduplicate results.
    pub fn with_deduplicate(mut self, dedupe: bool) -> Self {
        self.deduplicate = dedupe;
        self
    }

    /// Set the batch size.
    pub fn with_batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }

    /// Check if this is a single-hop traversal.
    pub fn is_single_hop(&self) -> bool {
        self.min_depth == 1 && self.max_depth == Some(1)
    }
}

/// Interface for relationship/adjacency lookups.
///
/// This trait abstracts the adjacency index operations needed for
/// relationship traversal, allowing different backend implementations.
pub trait AdjacencyIndex: Send + Sync {
    /// Get children of an entity.
    fn get_children(
        &self,
        entity_id: Uuid,
        relationship_type: &TraversalRelType,
        snapshot_version: u64,
    ) -> QueryResult<Vec<Uuid>>;

    /// Get parents of an entity.
    fn get_parents(
        &self,
        entity_id: Uuid,
        relationship_type: &TraversalRelType,
        snapshot_version: u64,
    ) -> QueryResult<Vec<Uuid>>;

    /// Batch get children for multiple entities.
    fn batch_get_children(
        &self,
        entity_ids: &[Uuid],
        relationship_type: &TraversalRelType,
        snapshot_version: u64,
    ) -> QueryResult<HashMap<Uuid, Vec<Uuid>>>;

    /// Batch get parents for multiple entities.
    fn batch_get_parents(
        &self,
        entity_ids: &[Uuid],
        relationship_type: &TraversalRelType,
        snapshot_version: u64,
    ) -> QueryResult<HashMap<Uuid, Vec<Uuid>>>;

    /// Check if a relationship exists between two entities.
    fn has_relationship(
        &self,
        from: Uuid,
        to: Uuid,
        relationship_type: &TraversalRelType,
        snapshot_version: u64,
    ) -> QueryResult<bool>;
}

/// Statistics for single-hop traversal.
#[derive(Debug, Clone, Default)]
pub struct TraversalStats {
    /// Number of source entities processed.
    pub source_entities: usize,
    /// Number of traversals performed.
    pub traversals_performed: usize,
    /// Number of related entities found.
    pub entities_found: usize,
    /// Number of duplicates removed.
    pub duplicates_removed: usize,
    /// Total execution time.
    pub execution_time: Duration,
}

/// Statistics for multi-hop traversal.
#[derive(Debug, Clone, Default)]
pub struct MultiHopStats {
    /// Number of source entities.
    pub source_entities: usize,
    /// Number of BFS levels traversed.
    pub levels_traversed: usize,
    /// Number of entities visited.
    pub entities_visited: usize,
    /// Number of entities output.
    pub entities_output: usize,
    /// Maximum depth reached.
    pub max_depth_reached: usize,
    /// Total execution time.
    pub execution_time: Duration,
}

/// Executor for single-hop relationship traversal.
///
/// This executor traverses one level of relationships from source entities,
/// producing the immediate children or parents based on configuration.
pub struct RelationshipTraversalExecutor {
    /// Source executor providing starting entities.
    source: Box<dyn PlanExecutor>,
    /// Adjacency index for lookups.
    adjacency_index: Arc<dyn AdjacencyIndex>,
    /// Traversal configuration.
    config: TraversalConfig,
    /// Snapshot version.
    snapshot_version: u64,
    /// Seen entities (for deduplication).
    seen: HashSet<Uuid>,
    /// Output buffer.
    output_buffer: Vec<Uuid>,
    /// Statistics.
    stats: TraversalStats,
}

impl RelationshipTraversalExecutor {
    /// Create a new single-hop traversal executor.
    pub fn new(
        source: Box<dyn PlanExecutor>,
        adjacency_index: Arc<dyn AdjacencyIndex>,
        config: TraversalConfig,
    ) -> Self {
        Self {
            source,
            adjacency_index,
            config,
            snapshot_version: 0,
            seen: HashSet::new(),
            output_buffer: Vec::new(),
            stats: TraversalStats::default(),
        }
    }

    /// Set the snapshot version for MVCC.
    pub fn with_snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }

    /// Get the current statistics.
    pub fn traversal_stats(&self) -> &TraversalStats {
        &self.stats
    }

    /// Traverse relationships for a batch of entities.
    fn traverse_batch(&mut self, source_ids: &[Uuid]) -> QueryResult<Vec<Uuid>> {
        self.stats.source_entities += source_ids.len();

        let related = match self.config.direction {
            TraversalDirection::Children => self.adjacency_index.batch_get_children(
                source_ids,
                &self.config.relationship_type,
                self.snapshot_version,
            )?,
            TraversalDirection::Parents => self.adjacency_index.batch_get_parents(
                source_ids,
                &self.config.relationship_type,
                self.snapshot_version,
            )?,
            TraversalDirection::Both => {
                let mut combined = self.adjacency_index.batch_get_children(
                    source_ids,
                    &self.config.relationship_type,
                    self.snapshot_version,
                )?;

                let parents = self.adjacency_index.batch_get_parents(
                    source_ids,
                    &self.config.relationship_type,
                    self.snapshot_version,
                )?;

                for (id, parent_ids) in parents {
                    combined.entry(id).or_default().extend(parent_ids);
                }

                combined
            }
        };

        self.stats.traversals_performed += source_ids.len();

        let mut results = Vec::new();

        if self.config.include_source {
            for &id in source_ids {
                if !self.config.deduplicate || self.seen.insert(id) {
                    results.push(id);
                }
            }
        }

        for ids in related.values() {
            for &id in ids {
                self.stats.entities_found += 1;

                if self.config.deduplicate {
                    if self.seen.insert(id) {
                        results.push(id);
                    } else {
                        self.stats.duplicates_removed += 1;
                    }
                } else {
                    results.push(id);
                }
            }
        }

        Ok(results)
    }
}

impl PlanExecutor for RelationshipTraversalExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        let start = Instant::now();

        if !self.output_buffer.is_empty() {
            let batch_size = self.config.batch_size.min(self.output_buffer.len());
            let batch: Vec<Uuid> = self.output_buffer.drain(..batch_size).collect();
            self.stats.execution_time += start.elapsed();
            return Ok(Some(EntityBatch::new(batch)));
        }

        loop {
            match self.source.next_batch()? {
                Some(source_batch) => {
                    let traversed = self.traverse_batch(&source_batch.entity_ids)?;

                    if !traversed.is_empty() {
                        self.output_buffer = traversed;
                        let batch_size = self.config.batch_size.min(self.output_buffer.len());
                        let batch: Vec<Uuid> = self.output_buffer.drain(..batch_size).collect();
                        self.stats.execution_time += start.elapsed();
                        return Ok(Some(EntityBatch::new(batch)));
                    }
                }
                None => {
                    self.stats.execution_time += start.elapsed();
                    return Ok(None);
                }
            }
        }
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.source.reset()?;
        self.seen.clear();
        self.output_buffer.clear();
        self.stats = TraversalStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: format!("RelationshipTraversal({:?})", self.config.direction),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.source_entities,
            rows_output: self.stats.entities_found.saturating_sub(self.stats.duplicates_removed),
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.source.estimated_cardinality().map(|c| c * 2)
    }
}

/// Executor for multi-hop relationship traversal using BFS.
///
/// This executor performs breadth-first traversal through the relationship
/// graph, supporting configurable depth limits and cycle detection.
pub struct MultiHopTraversalExecutor {
    /// Source executor.
    source: Box<dyn PlanExecutor>,
    /// Adjacency index.
    adjacency_index: Arc<dyn AdjacencyIndex>,
    /// Traversal configuration.
    config: TraversalConfig,
    /// Snapshot version.
    snapshot_version: u64,
    /// BFS queue with (entity_id, depth) pairs.
    bfs_queue: VecDeque<(Uuid, usize)>,
    /// Visited entities (for cycle detection).
    visited: HashSet<Uuid>,
    /// Results pending output.
    pending_results: VecDeque<Uuid>,
    /// Whether source has been fully consumed.
    source_exhausted: bool,
    /// Statistics.
    stats: MultiHopStats,
}

impl MultiHopTraversalExecutor {
    /// Create a new multi-hop traversal executor.
    pub fn new(
        source: Box<dyn PlanExecutor>,
        adjacency_index: Arc<dyn AdjacencyIndex>,
        config: TraversalConfig,
    ) -> Self {
        Self {
            source,
            adjacency_index,
            config,
            snapshot_version: 0,
            bfs_queue: VecDeque::new(),
            visited: HashSet::new(),
            pending_results: VecDeque::new(),
            source_exhausted: false,
            stats: MultiHopStats::default(),
        }
    }

    /// Set the snapshot version for MVCC.
    pub fn with_snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }

    /// Get the current statistics.
    pub fn multi_hop_stats(&self) -> &MultiHopStats {
        &self.stats
    }

    /// Load more source entities into BFS queue.
    fn load_source_batch(&mut self) -> QueryResult<bool> {
        match self.source.next_batch()? {
            Some(batch) => {
                self.stats.source_entities += batch.len();

                for id in batch.entity_ids {
                    if self.visited.insert(id) {
                        self.bfs_queue.push_back((id, 0));

                        if self.config.min_depth == 0 {
                            self.pending_results.push_back(id);
                        }
                    }
                }

                Ok(true)
            }
            None => {
                self.source_exhausted = true;
                Ok(false)
            }
        }
    }

    /// Perform one level of BFS.
    fn bfs_step(&mut self) -> QueryResult<()> {
        let current_depth = match self.bfs_queue.front() {
            Some(&(_, d)) => d,
            None => return Ok(()),
        };

        let max_depth = self.config.max_depth.unwrap_or(usize::MAX);

        if current_depth >= max_depth {
            self.bfs_queue.clear();
            return Ok(());
        }

        let mut current_level = Vec::new();
        while let Some(&(_, depth)) = self.bfs_queue.front() {
            if depth != current_depth {
                break;
            }
            current_level.push(self.bfs_queue.pop_front().unwrap().0);
        }

        if current_level.is_empty() {
            return Ok(());
        }

        let adjacent = match self.config.direction {
            TraversalDirection::Children => self.adjacency_index.batch_get_children(
                &current_level,
                &self.config.relationship_type,
                self.snapshot_version,
            )?,
            TraversalDirection::Parents => self.adjacency_index.batch_get_parents(
                &current_level,
                &self.config.relationship_type,
                self.snapshot_version,
            )?,
            TraversalDirection::Both => {
                let mut combined = self.adjacency_index.batch_get_children(
                    &current_level,
                    &self.config.relationship_type,
                    self.snapshot_version,
                )?;

                let parents = self.adjacency_index.batch_get_parents(
                    &current_level,
                    &self.config.relationship_type,
                    self.snapshot_version,
                )?;

                for (id, parent_ids) in parents {
                    combined.entry(id).or_default().extend(parent_ids);
                }

                combined
            }
        };

        let next_depth = current_depth + 1;
        self.stats.levels_traversed += 1;
        self.stats.max_depth_reached = self.stats.max_depth_reached.max(next_depth);

        for ids in adjacent.values() {
            for &id in ids {
                self.stats.entities_visited += 1;

                if self.visited.insert(id) {
                    if next_depth < max_depth {
                        self.bfs_queue.push_back((id, next_depth));
                    }

                    if next_depth >= self.config.min_depth {
                        self.pending_results.push_back(id);
                    }
                }
            }
        }

        Ok(())
    }
}

impl PlanExecutor for MultiHopTraversalExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        let start = Instant::now();

        loop {
            if self.pending_results.len() >= self.config.batch_size {
                let batch: Vec<Uuid> = self
                    .pending_results
                    .drain(..self.config.batch_size)
                    .collect();
                self.stats.entities_output += batch.len();
                self.stats.execution_time += start.elapsed();
                return Ok(Some(EntityBatch::new(batch)));
            }

            if !self.bfs_queue.is_empty() {
                self.bfs_step()?;
                continue;
            }

            if !self.source_exhausted && self.load_source_batch()? {
                continue;
            }

            if !self.pending_results.is_empty() {
                let batch: Vec<Uuid> = self.pending_results.drain(..).collect();
                self.stats.entities_output += batch.len();
                self.stats.execution_time += start.elapsed();
                return Ok(Some(EntityBatch::new(batch)));
            }

            self.stats.execution_time += start.elapsed();
            return Ok(None);
        }
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.source.reset()?;
        self.bfs_queue.clear();
        self.visited.clear();
        self.pending_results.clear();
        self.source_exhausted = false;
        self.stats = MultiHopStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: format!("MultiHopTraversal(depth={:?})", self.config.max_depth),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.entities_visited,
            rows_output: self.stats.entities_output,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        let depth = self.config.max_depth.unwrap_or(3);
        let fan_out: usize = 2;
        self.source
            .estimated_cardinality()
            .map(|c| c.saturating_mul(fan_out.saturating_pow(depth as u32)))
    }
}

/// Statistics for has-relationship filter.
#[derive(Debug, Clone, Default)]
pub struct HasRelationshipStats {
    /// Number of entities evaluated.
    pub entities_evaluated: usize,
    /// Number of entities that passed the filter.
    pub entities_passed: usize,
    /// Total execution time.
    pub execution_time: Duration,
}

/// Executor that filters entities based on having children/parents.
///
/// This executor checks each entity for the existence of relationships
/// and filters accordingly.
pub struct HasRelationshipExecutor {
    /// Source executor.
    source: Box<dyn PlanExecutor>,
    /// Adjacency index.
    adjacency_index: Arc<dyn AdjacencyIndex>,
    /// Direction to check.
    direction: TraversalDirection,
    /// Relationship type.
    relationship_type: TraversalRelType,
    /// Whether to require (true) or exclude (false) relationships.
    require_relationship: bool,
    /// Snapshot version.
    snapshot_version: u64,
    /// Statistics.
    stats: HasRelationshipStats,
}

impl HasRelationshipExecutor {
    /// Create a filter for entities that have children.
    pub fn has_children(
        source: Box<dyn PlanExecutor>,
        adjacency_index: Arc<dyn AdjacencyIndex>,
    ) -> Self {
        Self {
            source,
            adjacency_index,
            direction: TraversalDirection::Children,
            relationship_type: TraversalRelType::ParentChild,
            require_relationship: true,
            snapshot_version: 0,
            stats: HasRelationshipStats::default(),
        }
    }

    /// Create a filter for entities that have parents.
    pub fn has_parents(
        source: Box<dyn PlanExecutor>,
        adjacency_index: Arc<dyn AdjacencyIndex>,
    ) -> Self {
        Self {
            source,
            adjacency_index,
            direction: TraversalDirection::Parents,
            relationship_type: TraversalRelType::ParentChild,
            require_relationship: true,
            snapshot_version: 0,
            stats: HasRelationshipStats::default(),
        }
    }

    /// Create a filter for leaf entities (no children).
    pub fn is_leaf(
        source: Box<dyn PlanExecutor>,
        adjacency_index: Arc<dyn AdjacencyIndex>,
    ) -> Self {
        Self {
            source,
            adjacency_index,
            direction: TraversalDirection::Children,
            relationship_type: TraversalRelType::ParentChild,
            require_relationship: false,
            snapshot_version: 0,
            stats: HasRelationshipStats::default(),
        }
    }

    /// Create a filter for root entities (no parents).
    pub fn is_root(
        source: Box<dyn PlanExecutor>,
        adjacency_index: Arc<dyn AdjacencyIndex>,
    ) -> Self {
        Self {
            source,
            adjacency_index,
            direction: TraversalDirection::Parents,
            relationship_type: TraversalRelType::ParentChild,
            require_relationship: false,
            snapshot_version: 0,
            stats: HasRelationshipStats::default(),
        }
    }

    /// Create a custom has-relationship filter.
    pub fn custom(
        source: Box<dyn PlanExecutor>,
        adjacency_index: Arc<dyn AdjacencyIndex>,
        direction: TraversalDirection,
        relationship_type: TraversalRelType,
        require_relationship: bool,
    ) -> Self {
        Self {
            source,
            adjacency_index,
            direction,
            relationship_type,
            require_relationship,
            snapshot_version: 0,
            stats: HasRelationshipStats::default(),
        }
    }

    /// Set the snapshot version for MVCC.
    pub fn with_snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }

    /// Get the current statistics.
    pub fn has_relationship_stats(&self) -> &HasRelationshipStats {
        &self.stats
    }

    /// Check if an entity has the required relationship.
    fn check_relationship(&self, entity_id: Uuid) -> QueryResult<bool> {
        let has_rel = match self.direction {
            TraversalDirection::Children => {
                let children = self.adjacency_index.get_children(
                    entity_id,
                    &self.relationship_type,
                    self.snapshot_version,
                )?;
                !children.is_empty()
            }
            TraversalDirection::Parents => {
                let parents = self.adjacency_index.get_parents(
                    entity_id,
                    &self.relationship_type,
                    self.snapshot_version,
                )?;
                !parents.is_empty()
            }
            TraversalDirection::Both => {
                let children = self.adjacency_index.get_children(
                    entity_id,
                    &self.relationship_type,
                    self.snapshot_version,
                )?;
                if !children.is_empty() {
                    true
                } else {
                    let parents = self.adjacency_index.get_parents(
                        entity_id,
                        &self.relationship_type,
                        self.snapshot_version,
                    )?;
                    !parents.is_empty()
                }
            }
        };

        Ok(if self.require_relationship {
            has_rel
        } else {
            !has_rel
        })
    }
}

impl PlanExecutor for HasRelationshipExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        let start = Instant::now();

        loop {
            match self.source.next_batch()? {
                Some(batch) => {
                    self.stats.entities_evaluated += batch.len();

                    let mut filtered = Vec::new();
                    for id in batch.entity_ids {
                        if self.check_relationship(id)? {
                            filtered.push(id);
                        }
                    }

                    self.stats.entities_passed += filtered.len();
                    self.stats.execution_time += start.elapsed();

                    if !filtered.is_empty() {
                        return Ok(Some(EntityBatch::new(filtered)));
                    }
                }
                None => {
                    self.stats.execution_time += start.elapsed();
                    return Ok(None);
                }
            }
        }
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.source.reset()?;
        self.stats = HasRelationshipStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        let node_type = match (self.direction, self.require_relationship) {
            (TraversalDirection::Children, true) => "HasChildren",
            (TraversalDirection::Children, false) => "IsLeaf",
            (TraversalDirection::Parents, true) => "HasParent",
            (TraversalDirection::Parents, false) => "IsRoot",
            _ => "HasRelationship",
        };

        NodeExecutionStats {
            node_type: node_type.to_string(),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.entities_evaluated,
            rows_output: self.stats.entities_passed,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.source.estimated_cardinality().map(|c| c / 2)
    }
}

/// Builder for creating traversal executors.
///
/// Provides a fluent interface for configuring and building traversal
/// executors, automatically selecting between single-hop and multi-hop
/// implementations based on configuration.
pub struct TraversalBuilder {
    source: Option<Box<dyn PlanExecutor>>,
    adjacency_index: Arc<dyn AdjacencyIndex>,
    config: TraversalConfig,
    snapshot_version: u64,
}

impl TraversalBuilder {
    /// Create a new traversal builder.
    pub fn new(adjacency_index: Arc<dyn AdjacencyIndex>) -> Self {
        Self {
            source: None,
            adjacency_index,
            config: TraversalConfig::default(),
            snapshot_version: 0,
        }
    }

    /// Set the source executor.
    pub fn source(mut self, source: Box<dyn PlanExecutor>) -> Self {
        self.source = Some(source);
        self
    }

    /// Configure for children traversal.
    pub fn children(mut self) -> Self {
        self.config.direction = TraversalDirection::Children;
        self
    }

    /// Configure for parents traversal.
    pub fn parents(mut self) -> Self {
        self.config.direction = TraversalDirection::Parents;
        self
    }

    /// Configure for bidirectional traversal.
    pub fn both_directions(mut self) -> Self {
        self.config.direction = TraversalDirection::Both;
        self
    }

    /// Set the depth range.
    pub fn depth(mut self, min: usize, max: Option<usize>) -> Self {
        self.config.min_depth = min;
        self.config.max_depth = max;
        self
    }

    /// Configure for single-hop traversal.
    pub fn single_hop(mut self) -> Self {
        self.config.min_depth = 1;
        self.config.max_depth = Some(1);
        self
    }

    /// Configure for multi-hop traversal with maximum depth.
    pub fn multi_hop(mut self, max_depth: usize) -> Self {
        self.config.min_depth = 1;
        self.config.max_depth = Some(max_depth);
        self
    }

    /// Set the relationship type.
    pub fn relationship_type(mut self, rel_type: TraversalRelType) -> Self {
        self.config.relationship_type = rel_type;
        self
    }

    /// Set whether to include source entities in results.
    pub fn include_source(mut self, include: bool) -> Self {
        self.config.include_source = include;
        self
    }

    /// Set whether to deduplicate results.
    pub fn deduplicate(mut self, dedupe: bool) -> Self {
        self.config.deduplicate = dedupe;
        self
    }

    /// Set the batch size.
    pub fn batch_size(mut self, size: usize) -> Self {
        self.config.batch_size = size;
        self
    }

    /// Set the snapshot version.
    pub fn snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }

    /// Build the traversal executor.
    ///
    /// Automatically selects between `RelationshipTraversalExecutor` and
    /// `MultiHopTraversalExecutor` based on the configured depth.
    pub fn build(self) -> QueryResult<Box<dyn PlanExecutor>> {
        let source = self.source.ok_or_else(|| {
            QueryError::InvalidPlan("Source executor required for traversal".into())
        })?;

        let executor: Box<dyn PlanExecutor> = if self.config.is_single_hop() {
            Box::new(
                RelationshipTraversalExecutor::new(source, self.adjacency_index, self.config)
                    .with_snapshot(self.snapshot_version),
            )
        } else {
            Box::new(
                MultiHopTraversalExecutor::new(source, self.adjacency_index, self.config)
                    .with_snapshot(self.snapshot_version),
            )
        };

        Ok(executor)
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

    // =========================================================================
    // PlanExecutor-based Traversal Tests
    // =========================================================================

    use crate::executor::plan_executor::VecExecutor;

    /// Mock adjacency index for testing PlanExecutor-based traversals.
    struct MockAdjacencyIndex {
        /// Map from parent to children.
        children: HashMap<Uuid, Vec<Uuid>>,
        /// Map from child to parents.
        parents: HashMap<Uuid, Vec<Uuid>>,
    }

    impl MockAdjacencyIndex {
        fn new() -> Self {
            Self {
                children: HashMap::new(),
                parents: HashMap::new(),
            }
        }

        fn add_edge(&mut self, parent: Uuid, child: Uuid) {
            self.children.entry(parent).or_default().push(child);
            self.parents.entry(child).or_default().push(parent);
        }

        fn with_tree(root: Uuid, children_per_node: usize, depth: usize) -> (Self, Vec<Vec<Uuid>>) {
            let mut index = Self::new();
            let mut levels = vec![vec![root]];

            for d in 0..depth {
                let mut next_level = Vec::new();
                for &parent in &levels[d] {
                    for _ in 0..children_per_node {
                        let child = Uuid::new_v4();
                        index.add_edge(parent, child);
                        next_level.push(child);
                    }
                }
                levels.push(next_level);
            }

            (index, levels)
        }
    }

    impl AdjacencyIndex for MockAdjacencyIndex {
        fn get_children(
            &self,
            entity_id: Uuid,
            _relationship_type: &TraversalRelType,
            _snapshot_version: u64,
        ) -> QueryResult<Vec<Uuid>> {
            Ok(self.children.get(&entity_id).cloned().unwrap_or_default())
        }

        fn get_parents(
            &self,
            entity_id: Uuid,
            _relationship_type: &TraversalRelType,
            _snapshot_version: u64,
        ) -> QueryResult<Vec<Uuid>> {
            Ok(self.parents.get(&entity_id).cloned().unwrap_or_default())
        }

        fn batch_get_children(
            &self,
            entity_ids: &[Uuid],
            relationship_type: &TraversalRelType,
            snapshot_version: u64,
        ) -> QueryResult<HashMap<Uuid, Vec<Uuid>>> {
            let mut result = HashMap::new();
            for &id in entity_ids {
                let children = self.get_children(id, relationship_type, snapshot_version)?;
                if !children.is_empty() {
                    result.insert(id, children);
                }
            }
            Ok(result)
        }

        fn batch_get_parents(
            &self,
            entity_ids: &[Uuid],
            relationship_type: &TraversalRelType,
            snapshot_version: u64,
        ) -> QueryResult<HashMap<Uuid, Vec<Uuid>>> {
            let mut result = HashMap::new();
            for &id in entity_ids {
                let parents = self.get_parents(id, relationship_type, snapshot_version)?;
                if !parents.is_empty() {
                    result.insert(id, parents);
                }
            }
            Ok(result)
        }

        fn has_relationship(
            &self,
            from: Uuid,
            to: Uuid,
            _relationship_type: &TraversalRelType,
            _snapshot_version: u64,
        ) -> QueryResult<bool> {
            if let Some(children) = self.children.get(&from) {
                if children.contains(&to) {
                    return Ok(true);
                }
            }
            Ok(false)
        }
    }

    #[test]
    fn test_traversal_direction_default() {
        let dir = TraversalDirection::default();
        assert_eq!(dir, TraversalDirection::Children);
    }

    #[test]
    fn test_traversal_direction_to_edge_direction() {
        assert!(matches!(
            TraversalDirection::Children.to_edge_direction(),
            EdgeDirection::Outgoing
        ));
        assert!(matches!(
            TraversalDirection::Parents.to_edge_direction(),
            EdgeDirection::Incoming
        ));
        assert!(matches!(
            TraversalDirection::Both.to_edge_direction(),
            EdgeDirection::Both
        ));
    }

    #[test]
    fn test_traversal_rel_type_default() {
        let rel_type = TraversalRelType::default();
        assert_eq!(rel_type, TraversalRelType::ParentChild);
    }

    #[test]
    fn test_traversal_rel_type_as_str() {
        assert_eq!(TraversalRelType::ParentChild.as_str(), Some("parent_child"));
        assert_eq!(
            TraversalRelType::Custom("owns".to_string()).as_str(),
            Some("owns")
        );
        assert_eq!(TraversalRelType::Any.as_str(), None);
    }

    #[test]
    fn test_traversal_config_default() {
        let config = TraversalConfig::default();
        assert_eq!(config.direction, TraversalDirection::Children);
        assert_eq!(config.relationship_type, TraversalRelType::ParentChild);
        assert_eq!(config.min_depth, 1);
        assert_eq!(config.max_depth, Some(1));
        assert!(!config.include_source);
        assert!(config.deduplicate);
        assert_eq!(config.batch_size, DEFAULT_BATCH_SIZE);
    }

    #[test]
    fn test_traversal_config_builder() {
        let config = TraversalConfig::new()
            .with_direction(TraversalDirection::Parents)
            .with_relationship_type(TraversalRelType::Custom("owns".to_string()))
            .with_depth(0, Some(5))
            .with_include_source(true)
            .with_deduplicate(false)
            .with_batch_size(100);

        assert_eq!(config.direction, TraversalDirection::Parents);
        assert_eq!(config.relationship_type, TraversalRelType::Custom("owns".to_string()));
        assert_eq!(config.min_depth, 0);
        assert_eq!(config.max_depth, Some(5));
        assert!(config.include_source);
        assert!(!config.deduplicate);
        assert_eq!(config.batch_size, 100);
    }

    #[test]
    fn test_traversal_config_is_single_hop() {
        let single = TraversalConfig::default().single_hop();
        assert!(single.is_single_hop());

        let multi = TraversalConfig::default().multi_hop(3);
        assert!(!multi.is_single_hop());
    }

    #[test]
    fn test_single_hop_traversal_children() {
        let root = Uuid::new_v4();
        let child1 = Uuid::new_v4();
        let child2 = Uuid::new_v4();

        let mut index = MockAdjacencyIndex::new();
        index.add_edge(root, child1);
        index.add_edge(root, child2);

        let source = Box::new(VecExecutor::new(vec![root], 100));
        let config = TraversalConfig::default().with_direction(TraversalDirection::Children);

        let mut executor = RelationshipTraversalExecutor::new(
            source,
            Arc::new(index),
            config,
        );

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 2);
        assert!(batch.entity_ids.contains(&child1));
        assert!(batch.entity_ids.contains(&child2));

        assert!(executor.next_batch().unwrap().is_none());
    }

    #[test]
    fn test_single_hop_traversal_parents() {
        let parent1 = Uuid::new_v4();
        let parent2 = Uuid::new_v4();
        let child = Uuid::new_v4();

        let mut index = MockAdjacencyIndex::new();
        index.add_edge(parent1, child);
        index.add_edge(parent2, child);

        let source = Box::new(VecExecutor::new(vec![child], 100));
        let config = TraversalConfig::default().with_direction(TraversalDirection::Parents);

        let mut executor = RelationshipTraversalExecutor::new(
            source,
            Arc::new(index),
            config,
        );

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 2);
        assert!(batch.entity_ids.contains(&parent1));
        assert!(batch.entity_ids.contains(&parent2));
    }

    #[test]
    fn test_single_hop_deduplication() {
        let root1 = Uuid::new_v4();
        let root2 = Uuid::new_v4();
        let shared_child = Uuid::new_v4();

        let mut index = MockAdjacencyIndex::new();
        index.add_edge(root1, shared_child);
        index.add_edge(root2, shared_child);

        let source = Box::new(VecExecutor::new(vec![root1, root2], 100));
        let config = TraversalConfig::default()
            .with_direction(TraversalDirection::Children)
            .with_deduplicate(true);

        let mut executor = RelationshipTraversalExecutor::new(
            source,
            Arc::new(index),
            config,
        );

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch.entity_ids[0], shared_child);

        let stats = executor.traversal_stats();
        assert_eq!(stats.duplicates_removed, 1);
    }

    #[test]
    fn test_single_hop_include_source() {
        let root = Uuid::new_v4();
        let child = Uuid::new_v4();

        let mut index = MockAdjacencyIndex::new();
        index.add_edge(root, child);

        let source = Box::new(VecExecutor::new(vec![root], 100));
        let config = TraversalConfig::default()
            .with_direction(TraversalDirection::Children)
            .with_include_source(true);

        let mut executor = RelationshipTraversalExecutor::new(
            source,
            Arc::new(index),
            config,
        );

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 2);
        assert!(batch.entity_ids.contains(&root));
        assert!(batch.entity_ids.contains(&child));
    }

    #[test]
    fn test_single_hop_reset() {
        let root = Uuid::new_v4();
        let child = Uuid::new_v4();

        let mut index = MockAdjacencyIndex::new();
        index.add_edge(root, child);

        let source = Box::new(VecExecutor::new(vec![root], 100));
        let config = TraversalConfig::default();

        let mut executor = RelationshipTraversalExecutor::new(
            source,
            Arc::new(index),
            config,
        );

        let batch1 = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch1.len(), 1);
        assert!(executor.next_batch().unwrap().is_none());

        executor.reset().unwrap();

        let batch2 = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch2.len(), 1);
    }

    #[test]
    fn test_multi_hop_traversal() {
        let root = Uuid::new_v4();
        let (index, levels) = MockAdjacencyIndex::with_tree(root, 2, 3);

        let source = Box::new(VecExecutor::new(vec![root], 100));
        let config = TraversalConfig::default()
            .with_direction(TraversalDirection::Children)
            .with_depth(1, Some(3));

        let mut executor = MultiHopTraversalExecutor::new(
            source,
            Arc::new(index),
            config,
        );

        let mut all_results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            all_results.extend(batch.entity_ids);
        }

        let expected_count = levels[1].len() + levels[2].len() + levels[3].len();
        assert_eq!(all_results.len(), expected_count);

        for child in &levels[1] {
            assert!(all_results.contains(child));
        }
    }

    #[test]
    fn test_multi_hop_depth_limit() {
        let root = Uuid::new_v4();
        let (index, levels) = MockAdjacencyIndex::with_tree(root, 2, 3);

        let source = Box::new(VecExecutor::new(vec![root], 100));
        let config = TraversalConfig::default()
            .with_direction(TraversalDirection::Children)
            .with_depth(1, Some(2));

        let mut executor = MultiHopTraversalExecutor::new(
            source,
            Arc::new(index),
            config,
        );

        let mut all_results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            all_results.extend(batch.entity_ids);
        }

        let expected_count = levels[1].len() + levels[2].len();
        assert_eq!(all_results.len(), expected_count);

        for deep_child in &levels[3] {
            assert!(!all_results.contains(deep_child));
        }
    }

    #[test]
    fn test_multi_hop_cycle_detection() {
        let node1 = Uuid::new_v4();
        let node2 = Uuid::new_v4();
        let node3 = Uuid::new_v4();

        let mut index = MockAdjacencyIndex::new();
        index.add_edge(node1, node2);
        index.add_edge(node2, node3);
        index.add_edge(node3, node1);

        let source = Box::new(VecExecutor::new(vec![node1], 100));
        let config = TraversalConfig::default()
            .with_direction(TraversalDirection::Children)
            .with_depth(1, Some(10));

        let mut executor = MultiHopTraversalExecutor::new(
            source,
            Arc::new(index),
            config,
        );

        let mut all_results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            all_results.extend(batch.entity_ids);
        }

        assert_eq!(all_results.len(), 2);
        assert!(all_results.contains(&node2));
        assert!(all_results.contains(&node3));
    }

    #[test]
    fn test_multi_hop_include_source_min_depth_zero() {
        let root = Uuid::new_v4();
        let child = Uuid::new_v4();

        let mut index = MockAdjacencyIndex::new();
        index.add_edge(root, child);

        let source = Box::new(VecExecutor::new(vec![root], 100));
        let config = TraversalConfig::default()
            .with_direction(TraversalDirection::Children)
            .with_depth(0, Some(1));

        let mut executor = MultiHopTraversalExecutor::new(
            source,
            Arc::new(index),
            config,
        );

        let mut all_results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            all_results.extend(batch.entity_ids);
        }

        assert_eq!(all_results.len(), 2);
        assert!(all_results.contains(&root));
        assert!(all_results.contains(&child));
    }

    #[test]
    fn test_has_relationship_has_children() {
        let parent = Uuid::new_v4();
        let child = Uuid::new_v4();
        let leaf = Uuid::new_v4();

        let mut index = MockAdjacencyIndex::new();
        index.add_edge(parent, child);

        let source = Box::new(VecExecutor::new(vec![parent, leaf], 100));
        let mut executor = HasRelationshipExecutor::has_children(source, Arc::new(index));

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch.entity_ids[0], parent);

        let stats = executor.has_relationship_stats();
        assert_eq!(stats.entities_evaluated, 2);
        assert_eq!(stats.entities_passed, 1);
    }

    #[test]
    fn test_has_relationship_has_parents() {
        let parent = Uuid::new_v4();
        let child = Uuid::new_v4();
        let orphan = Uuid::new_v4();

        let mut index = MockAdjacencyIndex::new();
        index.add_edge(parent, child);

        let source = Box::new(VecExecutor::new(vec![child, orphan], 100));
        let mut executor = HasRelationshipExecutor::has_parents(source, Arc::new(index));

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch.entity_ids[0], child);
    }

    #[test]
    fn test_has_relationship_is_leaf() {
        let parent = Uuid::new_v4();
        let child = Uuid::new_v4();

        let mut index = MockAdjacencyIndex::new();
        index.add_edge(parent, child);

        let source = Box::new(VecExecutor::new(vec![parent, child], 100));
        let mut executor = HasRelationshipExecutor::is_leaf(source, Arc::new(index));

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch.entity_ids[0], child);
    }

    #[test]
    fn test_has_relationship_is_root() {
        let parent = Uuid::new_v4();
        let child = Uuid::new_v4();

        let mut index = MockAdjacencyIndex::new();
        index.add_edge(parent, child);

        let source = Box::new(VecExecutor::new(vec![parent, child], 100));
        let mut executor = HasRelationshipExecutor::is_root(source, Arc::new(index));

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch.entity_ids[0], parent);
    }

    #[test]
    fn test_traversal_builder_single_hop() {
        let root = Uuid::new_v4();
        let child = Uuid::new_v4();

        let mut index = MockAdjacencyIndex::new();
        index.add_edge(root, child);

        let source = Box::new(VecExecutor::new(vec![root], 100));

        let mut executor = TraversalBuilder::new(Arc::new(index))
            .source(source)
            .children()
            .single_hop()
            .build()
            .unwrap();

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch.entity_ids[0], child);
    }

    #[test]
    fn test_traversal_builder_multi_hop() {
        let root = Uuid::new_v4();
        let (index, levels) = MockAdjacencyIndex::with_tree(root, 2, 2);

        let source = Box::new(VecExecutor::new(vec![root], 100));

        let mut executor = TraversalBuilder::new(Arc::new(index))
            .source(source)
            .children()
            .multi_hop(2)
            .build()
            .unwrap();

        let mut all_results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            all_results.extend(batch.entity_ids);
        }

        let expected_count = levels[1].len() + levels[2].len();
        assert_eq!(all_results.len(), expected_count);
    }

    #[test]
    fn test_traversal_builder_missing_source() {
        let index = MockAdjacencyIndex::new();

        let result = TraversalBuilder::new(Arc::new(index))
            .children()
            .single_hop()
            .build();

        assert!(result.is_err());
    }

    #[test]
    fn test_executor_stats() {
        let root = Uuid::new_v4();
        let child = Uuid::new_v4();

        let mut index = MockAdjacencyIndex::new();
        index.add_edge(root, child);

        let source = Box::new(VecExecutor::new(vec![root], 100));
        let config = TraversalConfig::default();

        let mut executor = RelationshipTraversalExecutor::new(
            source,
            Arc::new(index),
            config,
        );

        executor.next_batch().unwrap();

        let stats = executor.stats();
        assert!(stats.node_type.contains("RelationshipTraversal"));
        assert_eq!(stats.rows_input, 1);
        assert_eq!(stats.rows_output, 1);
    }

    #[test]
    fn test_multi_hop_executor_stats() {
        let root = Uuid::new_v4();
        let (index, _) = MockAdjacencyIndex::with_tree(root, 2, 2);

        let source = Box::new(VecExecutor::new(vec![root], 100));
        let config = TraversalConfig::default().multi_hop(2);

        let mut executor = MultiHopTraversalExecutor::new(
            source,
            Arc::new(index),
            config,
        );

        while executor.next_batch().unwrap().is_some() {}

        let stats = executor.stats();
        assert!(stats.node_type.contains("MultiHopTraversal"));
        assert!(stats.rows_output > 0);
    }

    #[test]
    fn test_estimated_cardinality() {
        let index = MockAdjacencyIndex::new();
        let source = Box::new(VecExecutor::new(vec![Uuid::new_v4(); 10], 100));
        let config = TraversalConfig::default();

        let executor = RelationshipTraversalExecutor::new(
            source,
            Arc::new(index),
            config,
        );

        assert_eq!(executor.estimated_cardinality(), Some(20));
    }

    #[test]
    fn test_bidirectional_traversal() {
        let node1 = Uuid::new_v4();
        let node2 = Uuid::new_v4();
        let node3 = Uuid::new_v4();

        let mut index = MockAdjacencyIndex::new();
        index.add_edge(node1, node2);
        index.add_edge(node3, node2);

        let source = Box::new(VecExecutor::new(vec![node2], 100));
        let config = TraversalConfig::default()
            .with_direction(TraversalDirection::Both);

        let mut executor = RelationshipTraversalExecutor::new(
            source,
            Arc::new(index),
            config,
        );

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 2);
        assert!(batch.entity_ids.contains(&node1));
        assert!(batch.entity_ids.contains(&node3));
    }
}
