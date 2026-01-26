# TICKET-10-008: Relationship Traversal Executor

## Overview

Implement the `RelationshipTraversalExecutor` that traverses entity relationships (HasChild, HasParent, and other relationship types) using adjacency lookups. This executor enables graph-like queries on the ECS hierarchy and supports both single-hop and multi-hop traversals.

## Goals

- Implement parent-child relationship traversal
- Support bidirectional traversal (up/down hierarchy)
- Enable multi-hop traversals with depth limits
- Optimize using adjacency indexes
- Handle cyclic relationships safely

## Technical Design

### Core Types

```rust
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

/// Direction of relationship traversal
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraversalDirection {
    /// Traverse to children
    Children,

    /// Traverse to parents
    Parents,

    /// Traverse both directions
    Both,
}

/// Type of relationship to traverse
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelationshipType {
    /// Parent-child hierarchy
    ParentChild,

    /// Custom named relationship
    Custom(String),

    /// Any relationship
    Any,
}

/// Traversal configuration
#[derive(Debug, Clone)]
pub struct TraversalConfig {
    /// Direction to traverse
    pub direction: TraversalDirection,

    /// Type of relationship
    pub relationship_type: RelationshipType,

    /// Minimum depth (0 = include source)
    pub min_depth: usize,

    /// Maximum depth (None = unlimited)
    pub max_depth: Option<usize>,

    /// Whether to include the source entities in results
    pub include_source: bool,

    /// Whether to deduplicate results
    pub deduplicate: bool,

    /// Batch size for output
    pub batch_size: usize,
}

impl Default for TraversalConfig {
    fn default() -> Self {
        Self {
            direction: TraversalDirection::Children,
            relationship_type: RelationshipType::ParentChild,
            min_depth: 1,
            max_depth: Some(1),
            include_source: false,
            deduplicate: true,
            batch_size: DEFAULT_BATCH_SIZE,
        }
    }
}
```

### Adjacency Index Interface

```rust
/// Interface for relationship/adjacency lookups
pub trait AdjacencyIndex: Send + Sync {
    /// Get children of an entity
    fn get_children(
        &self,
        entity_id: EntityId,
        relationship_type: &RelationshipType,
        snapshot_version: u64,
    ) -> Result<Vec<EntityId>, QueryError>;

    /// Get parents of an entity
    fn get_parents(
        &self,
        entity_id: EntityId,
        relationship_type: &RelationshipType,
        snapshot_version: u64,
    ) -> Result<Vec<EntityId>, QueryError>;

    /// Batch get children for multiple entities
    fn batch_get_children(
        &self,
        entity_ids: &[EntityId],
        relationship_type: &RelationshipType,
        snapshot_version: u64,
    ) -> Result<HashMap<EntityId, Vec<EntityId>>, QueryError>;

    /// Batch get parents for multiple entities
    fn batch_get_parents(
        &self,
        entity_ids: &[EntityId],
        relationship_type: &RelationshipType,
        snapshot_version: u64,
    ) -> Result<HashMap<EntityId, Vec<EntityId>>, QueryError>;

    /// Check if relationship exists
    fn has_relationship(
        &self,
        from: EntityId,
        to: EntityId,
        relationship_type: &RelationshipType,
        snapshot_version: u64,
    ) -> Result<bool, QueryError>;
}
```

### RelationshipTraversalExecutor

```rust
/// Executor for single-hop relationship traversal
pub struct RelationshipTraversalExecutor {
    /// Source executor providing starting entities
    source: Box<dyn PlanExecutor>,

    /// Adjacency index for lookups
    adjacency_index: Arc<dyn AdjacencyIndex>,

    /// Traversal configuration
    config: TraversalConfig,

    /// Snapshot version
    snapshot_version: u64,

    /// Seen entities (for deduplication)
    seen: HashSet<EntityId>,

    /// Output buffer
    output_buffer: Vec<EntityId>,

    /// Statistics
    stats: TraversalStats,
}

#[derive(Debug, Default)]
struct TraversalStats {
    source_entities: usize,
    traversals_performed: usize,
    entities_found: usize,
    duplicates_removed: usize,
    execution_time: Duration,
}

impl RelationshipTraversalExecutor {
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

    pub fn with_snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }

    /// Traverse relationships for a batch of entities
    fn traverse_batch(&mut self, source_ids: &[EntityId]) -> Result<Vec<EntityId>, QueryError> {
        self.stats.source_entities += source_ids.len();

        let related = match self.config.direction {
            TraversalDirection::Children => {
                self.adjacency_index.batch_get_children(
                    source_ids,
                    &self.config.relationship_type,
                    self.snapshot_version,
                )?
            }
            TraversalDirection::Parents => {
                self.adjacency_index.batch_get_parents(
                    source_ids,
                    &self.config.relationship_type,
                    self.snapshot_version,
                )?
            }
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

        // Include source if configured
        if self.config.include_source {
            for &id in source_ids {
                if !self.config.deduplicate || self.seen.insert(id) {
                    results.push(id);
                }
            }
        }

        // Collect traversal results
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
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        let start = Instant::now();

        // Return buffered results first
        if !self.output_buffer.is_empty() {
            let batch_size = self.config.batch_size.min(self.output_buffer.len());
            let batch: Vec<EntityId> = self.output_buffer.drain(..batch_size).collect();
            self.stats.execution_time += start.elapsed();
            return Ok(Some(EntityBatch::new(batch)));
        }

        // Get next source batch and traverse
        loop {
            match self.source.next_batch()? {
                Some(source_batch) => {
                    let traversed = self.traverse_batch(&source_batch.entity_ids)?;

                    if !traversed.is_empty() {
                        self.output_buffer = traversed;
                        let batch_size = self.config.batch_size.min(self.output_buffer.len());
                        let batch: Vec<EntityId> = self.output_buffer.drain(..batch_size).collect();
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

    fn reset(&mut self) -> ExecutorResult<()> {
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
            rows_processed: self.stats.source_entities,
            rows_output: self.stats.entities_found - self.stats.duplicates_removed,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        // Estimate based on average fan-out
        self.source.estimated_cardinality().map(|c| c * 2)
    }
}
```

### Multi-Hop Traversal (BFS)

```rust
/// Executor for multi-hop relationship traversal using BFS
pub struct MultiHopTraversalExecutor {
    /// Source executor
    source: Box<dyn PlanExecutor>,

    /// Adjacency index
    adjacency_index: Arc<dyn AdjacencyIndex>,

    /// Traversal configuration
    config: TraversalConfig,

    /// Snapshot version
    snapshot_version: u64,

    /// BFS queue with (entity_id, depth) pairs
    bfs_queue: VecDeque<(EntityId, usize)>,

    /// Visited entities
    visited: HashSet<EntityId>,

    /// Results pending output
    pending_results: VecDeque<EntityId>,

    /// Whether source has been fully consumed
    source_exhausted: bool,

    /// Statistics
    stats: MultiHopStats,
}

#[derive(Debug, Default)]
struct MultiHopStats {
    source_entities: usize,
    levels_traversed: usize,
    entities_visited: usize,
    entities_output: usize,
    max_depth_reached: usize,
    execution_time: Duration,
}

impl MultiHopTraversalExecutor {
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

    /// Load more source entities into BFS queue
    fn load_source_batch(&mut self) -> ExecutorResult<bool> {
        match self.source.next_batch()? {
            Some(batch) => {
                self.stats.source_entities += batch.len();

                for id in batch.entity_ids {
                    if self.visited.insert(id) {
                        self.bfs_queue.push_back((id, 0));

                        // Include source if min_depth is 0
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

    /// Perform one level of BFS
    fn bfs_step(&mut self) -> ExecutorResult<()> {
        // Collect all entities at current depth
        let current_depth = self.bfs_queue.front().map(|(_, d)| *d).unwrap_or(0);
        let max_depth = self.config.max_depth.unwrap_or(usize::MAX);

        if current_depth >= max_depth {
            return Ok(());
        }

        // Gather entities at current depth
        let mut current_level = Vec::new();
        while let Some(&(id, depth)) = self.bfs_queue.front() {
            if depth != current_depth {
                break;
            }
            current_level.push(self.bfs_queue.pop_front().unwrap().0);
        }

        if current_level.is_empty() {
            return Ok(());
        }

        // Batch lookup adjacent entities
        let adjacent = match self.config.direction {
            TraversalDirection::Children => {
                self.adjacency_index.batch_get_children(
                    &current_level,
                    &self.config.relationship_type,
                    self.snapshot_version,
                )?
            }
            TraversalDirection::Parents => {
                self.adjacency_index.batch_get_parents(
                    &current_level,
                    &self.config.relationship_type,
                    self.snapshot_version,
                )?
            }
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

        // Process adjacent entities
        for ids in adjacent.values() {
            for &id in ids {
                self.stats.entities_visited += 1;

                if self.visited.insert(id) {
                    // Add to BFS queue if not at max depth
                    if next_depth < max_depth {
                        self.bfs_queue.push_back((id, next_depth));
                    }

                    // Add to results if within depth range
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
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        let start = Instant::now();

        loop {
            // Return pending results if we have enough
            if self.pending_results.len() >= self.config.batch_size {
                let batch: Vec<EntityId> = self.pending_results
                    .drain(..self.config.batch_size)
                    .collect();
                self.stats.entities_output += batch.len();
                self.stats.execution_time += start.elapsed();
                return Ok(Some(EntityBatch::new(batch)));
            }

            // Try to do more BFS if queue has items
            if !self.bfs_queue.is_empty() {
                self.bfs_step()?;
                continue;
            }

            // Try to load more source entities
            if !self.source_exhausted {
                if self.load_source_batch()? {
                    continue;
                }
            }

            // All done - return remaining results
            if !self.pending_results.is_empty() {
                let batch: Vec<EntityId> = self.pending_results.drain(..).collect();
                self.stats.entities_output += batch.len();
                self.stats.execution_time += start.elapsed();
                return Ok(Some(EntityBatch::new(batch)));
            }

            self.stats.execution_time += start.elapsed();
            return Ok(None);
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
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
            node_type: format!(
                "MultiHopTraversal(depth={:?})",
                self.config.max_depth
            ),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.entities_visited,
            rows_output: self.stats.entities_output,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        let depth = self.config.max_depth.unwrap_or(3);
        let fan_out = 2; // Estimated average fan-out
        self.source.estimated_cardinality().map(|c| c * fan_out.pow(depth as u32))
    }
}
```

### Has Child/Parent Filter

```rust
/// Executor that filters entities based on having children/parents
pub struct HasRelationshipExecutor {
    /// Source executor
    source: Box<dyn PlanExecutor>,

    /// Adjacency index
    adjacency_index: Arc<dyn AdjacencyIndex>,

    /// Direction to check
    direction: TraversalDirection,

    /// Relationship type
    relationship_type: RelationshipType,

    /// Whether to require (true) or exclude (false) relationships
    require_relationship: bool,

    /// Snapshot version
    snapshot_version: u64,

    /// Statistics
    stats: FilterStats,
}

impl HasRelationshipExecutor {
    pub fn has_children(
        source: Box<dyn PlanExecutor>,
        adjacency_index: Arc<dyn AdjacencyIndex>,
    ) -> Self {
        Self {
            source,
            adjacency_index,
            direction: TraversalDirection::Children,
            relationship_type: RelationshipType::ParentChild,
            require_relationship: true,
            snapshot_version: 0,
            stats: FilterStats::default(),
        }
    }

    pub fn has_parents(
        source: Box<dyn PlanExecutor>,
        adjacency_index: Arc<dyn AdjacencyIndex>,
    ) -> Self {
        Self {
            source,
            adjacency_index,
            direction: TraversalDirection::Parents,
            relationship_type: RelationshipType::ParentChild,
            require_relationship: true,
            snapshot_version: 0,
            stats: FilterStats::default(),
        }
    }

    pub fn is_leaf(
        source: Box<dyn PlanExecutor>,
        adjacency_index: Arc<dyn AdjacencyIndex>,
    ) -> Self {
        Self {
            source,
            adjacency_index,
            direction: TraversalDirection::Children,
            relationship_type: RelationshipType::ParentChild,
            require_relationship: false, // NOT has children = is leaf
            snapshot_version: 0,
            stats: FilterStats::default(),
        }
    }

    pub fn is_root(
        source: Box<dyn PlanExecutor>,
        adjacency_index: Arc<dyn AdjacencyIndex>,
    ) -> Self {
        Self {
            source,
            adjacency_index,
            direction: TraversalDirection::Parents,
            relationship_type: RelationshipType::ParentChild,
            require_relationship: false, // NOT has parents = is root
            snapshot_version: 0,
            stats: FilterStats::default(),
        }
    }

    fn check_relationship(&self, entity_id: EntityId) -> Result<bool, QueryError> {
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

        Ok(if self.require_relationship { has_rel } else { !has_rel })
    }
}

impl PlanExecutor for HasRelationshipExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        loop {
            match self.source.next_batch()? {
                Some(batch) => {
                    self.stats.entities_evaluated += batch.len();

                    let filtered: Vec<EntityId> = batch
                        .entity_ids
                        .into_iter()
                        .filter(|&id| self.check_relationship(id).unwrap_or(false))
                        .collect();

                    self.stats.entities_passed += filtered.len();

                    if !filtered.is_empty() {
                        return Ok(Some(EntityBatch::new(filtered)));
                    }
                }
                None => return Ok(None),
            }
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.source.reset()?;
        self.stats = FilterStats::default();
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
            rows_processed: self.stats.entities_evaluated,
            rows_output: self.stats.entities_passed,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.source.estimated_cardinality().map(|c| c / 2)
    }
}
```

### Builder

```rust
pub struct TraversalBuilder {
    source: Option<Box<dyn PlanExecutor>>,
    adjacency_index: Arc<dyn AdjacencyIndex>,
    config: TraversalConfig,
    snapshot_version: u64,
}

impl TraversalBuilder {
    pub fn new(adjacency_index: Arc<dyn AdjacencyIndex>) -> Self {
        Self {
            source: None,
            adjacency_index,
            config: TraversalConfig::default(),
            snapshot_version: 0,
        }
    }

    pub fn source(mut self, source: Box<dyn PlanExecutor>) -> Self {
        self.source = Some(source);
        self
    }

    pub fn children(mut self) -> Self {
        self.config.direction = TraversalDirection::Children;
        self
    }

    pub fn parents(mut self) -> Self {
        self.config.direction = TraversalDirection::Parents;
        self
    }

    pub fn both_directions(mut self) -> Self {
        self.config.direction = TraversalDirection::Both;
        self
    }

    pub fn depth(mut self, min: usize, max: Option<usize>) -> Self {
        self.config.min_depth = min;
        self.config.max_depth = max;
        self
    }

    pub fn single_hop(mut self) -> Self {
        self.config.min_depth = 1;
        self.config.max_depth = Some(1);
        self
    }

    pub fn include_source(mut self, include: bool) -> Self {
        self.config.include_source = include;
        self
    }

    pub fn snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }

    pub fn build(self) -> Result<Box<dyn PlanExecutor>, QueryError> {
        let source = self.source.ok_or_else(|| {
            QueryError::InvalidPlan("Source executor required".into())
        })?;

        let executor: Box<dyn PlanExecutor> = if self.config.max_depth == Some(1) && self.config.min_depth == 1 {
            Box::new(
                RelationshipTraversalExecutor::new(source, self.adjacency_index, self.config)
                    .with_snapshot(self.snapshot_version)
            )
        } else {
            Box::new(
                MultiHopTraversalExecutor::new(source, self.adjacency_index, self.config)
            )
        };

        Ok(executor)
    }
}
```

## Implementation Tasks

1. **Core Types & Interface** (1 hour)
   - Define traversal types
   - Define `AdjacencyIndex` trait

2. **Single-Hop Traversal** (2 hours)
   - Implement `RelationshipTraversalExecutor`
   - Add batch processing
   - Add deduplication

3. **Multi-Hop Traversal** (3 hours)
   - Implement BFS-based traversal
   - Handle depth limits
   - Add cycle detection

4. **Has Relationship Filter** (2 hours)
   - Implement `HasRelationshipExecutor`
   - Add convenience constructors
   - Optimize batch checking

5. **Builder Pattern** (1 hour)
   - Implement fluent builder
   - Auto-select single vs multi-hop

6. **Testing** (2 hours)
   - Test various traversal patterns
   - Test cycle handling
   - Performance benchmarks

## Acceptance Criteria

- [ ] Single-hop traversal works correctly
- [ ] Multi-hop BFS traversal works correctly
- [ ] Depth limits are respected
- [ ] Cycles are handled without infinite loops
- [ ] Has-child/parent filters work
- [ ] All tests pass with >90% coverage

## Dependencies

- TICKET-10-002: Iterator-Based Execution Model
- Sprint 6: Relationship storage

## Estimated Effort

**Total: 11 hours**

## Labels

`sprint-10` `query-executor` `relationship` `traversal` `graph`
