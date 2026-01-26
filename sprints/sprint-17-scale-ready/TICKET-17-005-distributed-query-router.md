# TICKET-17-005: DistributedQueryRouter Implementation

## Summary
Implement `DistributedQueryRouter` that routes queries to appropriate partitions across a cluster. Supports SinglePartition routing for point lookups and ScatterGather for broad queries.

## Priority
High

## Estimated Effort
5 story points

## Technical Details

### Implementation

```rust
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use parking_lot::RwLock;

/// Query router for distributed/multi-node deployments
pub struct DistributedQueryRouter {
    /// Partition map for routing decisions
    partition_map: SharedPartitionMap,

    /// Consistent hashing ring for node assignment
    hash_ring: Arc<RwLock<ConsistentHashRing>>,

    /// Local node identifier
    local_node: NodeId,

    /// Configuration
    config: DistributedRouterConfig,

    /// Statistics
    stats: DistributedRouterStats,
}

#[derive(Debug, Clone)]
pub struct DistributedRouterConfig {
    /// Maximum partitions for scatter-gather before requiring optimization
    pub max_scatter_partitions: usize,

    /// Enable query optimization for cross-partition queries
    pub enable_query_optimization: bool,

    /// Prefer local partitions when available
    pub prefer_local: bool,

    /// Default consistency level
    pub default_consistency: ConsistencyLevel,
}

impl Default for DistributedRouterConfig {
    fn default() -> Self {
        Self {
            max_scatter_partitions: 64,
            enable_query_optimization: true,
            prefer_local: true,
            default_consistency: ConsistencyLevel::ReadPrimary,
        }
    }
}

struct DistributedRouterStats {
    local_queries: AtomicU64,
    single_partition_queries: AtomicU64,
    scatter_gather_queries: AtomicU64,
    global_queries: AtomicU64,
    routing_errors: AtomicU64,
    partitions_contacted: AtomicU64,
}

impl DistributedQueryRouter {
    pub fn new(
        partition_map: SharedPartitionMap,
        hash_ring: Arc<RwLock<ConsistentHashRing>>,
        local_node: NodeId,
        config: DistributedRouterConfig,
    ) -> Self {
        Self {
            partition_map,
            hash_ring,
            local_node,
            config,
            stats: DistributedRouterStats {
                local_queries: AtomicU64::new(0),
                single_partition_queries: AtomicU64::new(0),
                scatter_gather_queries: AtomicU64::new(0),
                global_queries: AtomicU64::new(0),
                routing_errors: AtomicU64::new(0),
                partitions_contacted: AtomicU64::new(0),
            },
        }
    }

    /// Route a point query (single entity lookup)
    fn route_point_query(&self, entity_id: EntityId) -> Result<QueryPlan, RoutingError> {
        let partition_id = self.partition_for_entity(entity_id);
        let map = self.partition_map.read();

        let config = map.get_partition(partition_id)
            .ok_or(RoutingError::NoPartitionFound(entity_id))?;

        if config.state != PartitionState::Active {
            return Err(RoutingError::PartitionUnavailable(partition_id));
        }

        // Check if this is a local partition
        if config.primary_node == self.local_node {
            self.stats.local_queries.fetch_add(1, Ordering::Relaxed);
            return Ok(QueryPlan::Local);
        }

        self.stats.single_partition_queries.fetch_add(1, Ordering::Relaxed);
        self.stats.partitions_contacted.fetch_add(1, Ordering::Relaxed);

        Ok(QueryPlan::SinglePartition {
            partition_id,
            node_id: config.primary_node.clone(),
        })
    }

    /// Route a scatter-gather query
    fn route_scatter_gather(
        &self,
        partitions: Vec<PartitionId>,
        merge_strategy: MergeStrategy,
    ) -> Result<QueryPlan, RoutingError> {
        let map = self.partition_map.read();
        let mut targets = Vec::with_capacity(partitions.len());
        let mut local_count = 0;

        for partition_id in partitions {
            let config = map.get_partition(partition_id)
                .ok_or(RoutingError::PartitionUnavailable(partition_id))?;

            if config.state != PartitionState::Active {
                return Err(RoutingError::PartitionUnavailable(partition_id));
            }

            if config.primary_node == self.local_node {
                local_count += 1;
            }

            targets.push(PartitionTarget {
                partition_id,
                primary_node: config.primary_node.clone(),
                replica_nodes: config.replica_nodes.clone(),
            });
        }

        self.stats.partitions_contacted.fetch_add(targets.len() as u64, Ordering::Relaxed);

        // If all partitions are local, use Local plan
        if local_count == targets.len() {
            self.stats.local_queries.fetch_add(1, Ordering::Relaxed);
            return Ok(QueryPlan::Local);
        }

        self.stats.scatter_gather_queries.fetch_add(1, Ordering::Relaxed);

        Ok(QueryPlan::ScatterGather {
            partitions: targets,
            merge_strategy,
        })
    }

    /// Determine partitions for an archetype filter
    fn partitions_for_archetype(
        &self,
        filter: &ArchetypeFilter,
    ) -> Vec<PartitionId> {
        // If filter specifies entity IDs, route to specific partitions
        if let Some(entity_ids) = filter.entity_ids() {
            let mut partitions: HashSet<PartitionId> = HashSet::new();
            for entity_id in entity_ids {
                partitions.insert(self.partition_for_entity(*entity_id));
            }
            return partitions.into_iter().collect();
        }

        // If filter has partition hints, use them
        if let Some(hints) = filter.partition_hints() {
            return hints.to_vec();
        }

        // Otherwise, must query all partitions
        let map = self.partition_map.read();
        (0..map.num_partitions())
            .map(PartitionId)
            .collect()
    }

    /// Optimize a query plan by combining local partitions
    fn optimize_plan(&self, plan: QueryPlan) -> QueryPlan {
        if !self.config.enable_query_optimization {
            return plan;
        }

        match plan {
            QueryPlan::ScatterGather { partitions, merge_strategy } => {
                // Separate local and remote partitions
                let (local, remote): (Vec<_>, Vec<_>) = partitions
                    .into_iter()
                    .partition(|p| p.primary_node == self.local_node);

                if remote.is_empty() {
                    // All local, convert to Local plan
                    QueryPlan::Local
                } else if local.is_empty() {
                    // All remote, keep as scatter-gather
                    QueryPlan::ScatterGather {
                        partitions: remote,
                        merge_strategy,
                    }
                } else {
                    // Mixed: could potentially optimize by grouping by node
                    // For now, keep as scatter-gather with all partitions
                    let mut all = local;
                    all.extend(remote);
                    QueryPlan::ScatterGather {
                        partitions: all,
                        merge_strategy,
                    }
                }
            }
            other => other,
        }
    }
}

#[async_trait]
impl QueryRouter for DistributedQueryRouter {
    fn route(&self, context: &RoutingContext) -> Result<QueryPlan, RoutingError> {
        let plan = match &context.query {
            // Point lookups go to single partition
            QuerySpec::GetEntity { entity_id } => {
                self.route_point_query(*entity_id)?
            }

            // Multi-entity queries with known IDs
            QuerySpec::QueryArchetype { archetype_filter, .. }
            | QuerySpec::QueryComponents { .. } => {
                let partitions = if let Some(entities) = &context.target_entities {
                    // Route to partitions containing these entities
                    let mut parts: HashSet<PartitionId> = HashSet::new();
                    for entity_id in entities {
                        parts.insert(self.partition_for_entity(*entity_id));
                    }
                    parts.into_iter().collect()
                } else if let QuerySpec::QueryArchetype { archetype_filter, .. } = &context.query {
                    self.partitions_for_archetype(archetype_filter)
                } else {
                    // Must query all partitions
                    self.partitions_for_filter(&ArchetypeFilter::all())
                };

                let merge_strategy = if partitions.len() == 1 {
                    MergeStrategy::Concat
                } else {
                    MergeStrategy::UnionById
                };

                if partitions.len() == 1 {
                    let partition_id = partitions[0];
                    let map = self.partition_map.read();
                    let config = map.get_partition(partition_id)
                        .ok_or(RoutingError::PartitionUnavailable(partition_id))?;

                    if config.primary_node == self.local_node {
                        self.stats.local_queries.fetch_add(1, Ordering::Relaxed);
                        QueryPlan::Local
                    } else {
                        self.stats.single_partition_queries.fetch_add(1, Ordering::Relaxed);
                        QueryPlan::SinglePartition {
                            partition_id,
                            node_id: config.primary_node.clone(),
                        }
                    }
                } else {
                    self.route_scatter_gather(partitions, merge_strategy)?
                }
            }

            // Aggregates always scatter-gather
            QuerySpec::Aggregate { aggregation, filter } => {
                let partitions = filter
                    .as_ref()
                    .map(|f| self.partitions_for_archetype(f))
                    .unwrap_or_else(|| self.partitions_for_filter(&ArchetypeFilter::all()));

                let merge_strategy = MergeStrategy::Aggregate {
                    aggregation: aggregation.clone(),
                };

                self.route_scatter_gather(partitions, merge_strategy)?
            }

            // Count queries scatter-gather with sum merge
            QuerySpec::Count { filter } => {
                let partitions = filter
                    .as_ref()
                    .map(|f| self.partitions_for_archetype(f))
                    .unwrap_or_else(|| self.partitions_for_filter(&ArchetypeFilter::all()));

                self.route_scatter_gather(
                    partitions,
                    MergeStrategy::Aggregate {
                        aggregation: AggregationType::Count,
                    },
                )?
            }
        };

        Ok(self.optimize_plan(plan))
    }

    fn partition_for_entity(&self, entity_id: EntityId) -> PartitionId {
        let hash = hash_entity_id(entity_id);
        let map = self.partition_map.read();
        map.partition_for_hash(hash)
    }

    fn partitions_for_filter(&self, _filter: &ArchetypeFilter) -> Vec<PartitionId> {
        let map = self.partition_map.read();
        (0..map.num_partitions())
            .map(PartitionId)
            .collect()
    }

    fn is_local(&self, plan: &QueryPlan) -> bool {
        match plan {
            QueryPlan::Local => true,
            QueryPlan::SinglePartition { node_id, .. } => node_id == &self.local_node,
            _ => false,
        }
    }

    fn stats(&self) -> RouterStats {
        RouterStats {
            local_queries: self.stats.local_queries.load(Ordering::Relaxed),
            single_partition_queries: self.stats.single_partition_queries.load(Ordering::Relaxed),
            scatter_gather_queries: self.stats.scatter_gather_queries.load(Ordering::Relaxed),
            global_queries: self.stats.global_queries.load(Ordering::Relaxed),
            routing_errors: self.stats.routing_errors.load(Ordering::Relaxed),
        }
    }
}

impl DistributedQueryRouter {
    /// Get the average number of partitions contacted per query
    pub fn avg_partitions_per_query(&self) -> f64 {
        let total_queries = self.stats.local_queries.load(Ordering::Relaxed)
            + self.stats.single_partition_queries.load(Ordering::Relaxed)
            + self.stats.scatter_gather_queries.load(Ordering::Relaxed)
            + self.stats.global_queries.load(Ordering::Relaxed);

        if total_queries == 0 {
            return 0.0;
        }

        self.stats.partitions_contacted.load(Ordering::Relaxed) as f64 / total_queries as f64
    }
}
```

## Acceptance Criteria
- [ ] `DistributedQueryRouter` implements `QueryRouter` trait
- [ ] Point lookups (GetEntity) route to single partition
- [ ] Archetype queries with entity hints route to specific partitions
- [ ] Broad queries scatter to all partitions
- [ ] Aggregates use appropriate merge strategies
- [ ] Local partitions detected and optimized to `QueryPlan::Local`
- [ ] Statistics track query types and partitions contacted
- [ ] Handles unavailable partitions with appropriate errors
- [ ] Query plan optimization groups local partitions
- [ ] Unit tests for all routing scenarios

## Dependencies
- TICKET-17-001: PartitionMap Structure
- TICKET-17-002: Consistent Hashing Ring
- TICKET-17-003: QueryRouter Trait

## Blocked By
- TICKET-17-003

## Notes
- SinglePartition is optimal for point lookups
- ScatterGather required for queries without partition hints
- Future optimization: partition pruning based on component predicates
- Consider caching routing decisions for repeated queries
