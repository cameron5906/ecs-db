# TICKET-17-004: LocalQueryRouter Implementation

## Summary
Implement `LocalQueryRouter` that always returns a `Local` query plan. This implementation is used in standalone mode where all data resides on a single node.

## Priority
High

## Estimated Effort
2 story points

## Technical Details

### Implementation

```rust
use std::sync::atomic::{AtomicU64, Ordering};

/// Query router for standalone/single-node deployments
/// Always routes all queries locally
pub struct LocalQueryRouter {
    /// Partition map (still used for entity ID hashing)
    partition_map: SharedPartitionMap,

    /// Statistics
    stats: LocalRouterStats,
}

struct LocalRouterStats {
    local_queries: AtomicU64,
    entity_lookups: AtomicU64,
    archetype_queries: AtomicU64,
    aggregate_queries: AtomicU64,
}

impl LocalQueryRouter {
    pub fn new(partition_map: SharedPartitionMap) -> Self {
        Self {
            partition_map,
            stats: LocalRouterStats {
                local_queries: AtomicU64::new(0),
                entity_lookups: AtomicU64::new(0),
                archetype_queries: AtomicU64::new(0),
                aggregate_queries: AtomicU64::new(0),
            },
        }
    }

    /// Create with default standalone partition map
    pub fn standalone() -> Self {
        let partition_map = create_shared_partition_map(DEFAULT_NUM_PARTITIONS);
        partition_map.write().initialize_standalone();
        Self::new(partition_map)
    }
}

#[async_trait]
impl QueryRouter for LocalQueryRouter {
    fn route(&self, context: &RoutingContext) -> Result<QueryPlan, RoutingError> {
        // Track statistics based on query type
        match &context.query {
            QuerySpec::GetEntity { .. } => {
                self.stats.entity_lookups.fetch_add(1, Ordering::Relaxed);
            }
            QuerySpec::QueryArchetype { .. } | QuerySpec::QueryComponents { .. } => {
                self.stats.archetype_queries.fetch_add(1, Ordering::Relaxed);
            }
            QuerySpec::Aggregate { .. } | QuerySpec::Count { .. } => {
                self.stats.aggregate_queries.fetch_add(1, Ordering::Relaxed);
            }
        }

        self.stats.local_queries.fetch_add(1, Ordering::Relaxed);

        // Always return Local plan in standalone mode
        Ok(QueryPlan::Local)
    }

    fn partition_for_entity(&self, entity_id: EntityId) -> PartitionId {
        // Hash entity ID to get partition
        // Even in local mode, we track which partition an entity belongs to
        // for future migration capability
        let hash = hash_entity_id(entity_id);
        let map = self.partition_map.read();
        map.partition_for_hash(hash)
    }

    fn partitions_for_filter(&self, _filter: &ArchetypeFilter) -> Vec<PartitionId> {
        // In local mode, return all partitions (they're all local anyway)
        let map = self.partition_map.read();
        (0..map.num_partitions())
            .map(PartitionId)
            .collect()
    }

    fn is_local(&self, _plan: &QueryPlan) -> bool {
        // Everything is local in standalone mode
        true
    }

    fn stats(&self) -> RouterStats {
        RouterStats {
            local_queries: self.stats.local_queries.load(Ordering::Relaxed),
            single_partition_queries: 0,
            scatter_gather_queries: 0,
            global_queries: 0,
            routing_errors: 0,
        }
    }
}

/// Hash an entity ID to a u64 for partition assignment
fn hash_entity_id(entity_id: EntityId) -> u64 {
    use xxhash_rust::xxh3::xxh3_64;

    // EntityId is typically (generation, index) or similar
    // Hash the raw bytes
    let bytes = entity_id.to_bytes();
    xxh3_64(&bytes)
}

impl LocalQueryRouter {
    /// Get detailed local statistics
    pub fn detailed_stats(&self) -> LocalRouterDetailedStats {
        LocalRouterDetailedStats {
            total_queries: self.stats.local_queries.load(Ordering::Relaxed),
            entity_lookups: self.stats.entity_lookups.load(Ordering::Relaxed),
            archetype_queries: self.stats.archetype_queries.load(Ordering::Relaxed),
            aggregate_queries: self.stats.aggregate_queries.load(Ordering::Relaxed),
        }
    }

    /// Reset statistics
    pub fn reset_stats(&self) {
        self.stats.local_queries.store(0, Ordering::Relaxed);
        self.stats.entity_lookups.store(0, Ordering::Relaxed);
        self.stats.archetype_queries.store(0, Ordering::Relaxed);
        self.stats.aggregate_queries.store(0, Ordering::Relaxed);
    }
}

#[derive(Debug, Clone)]
pub struct LocalRouterDetailedStats {
    pub total_queries: u64,
    pub entity_lookups: u64,
    pub archetype_queries: u64,
    pub aggregate_queries: u64,
}
```

### Query Executor Integration

```rust
/// Local query executor that works with LocalQueryRouter
pub struct LocalQueryExecutor {
    router: Arc<LocalQueryRouter>,
    storage: Arc<Storage>,
}

impl LocalQueryExecutor {
    pub fn new(router: Arc<LocalQueryRouter>, storage: Arc<Storage>) -> Self {
        Self { router, storage }
    }

    /// Execute a query using the local router
    pub async fn execute(&self, context: RoutingContext) -> Result<QueryResult, QueryError> {
        let plan = self.router.route(&context)?;

        match plan {
            QueryPlan::Local => {
                // Execute directly against local storage
                self.execute_local(&context.query).await
            }
            _ => {
                // LocalQueryRouter should never return non-local plans
                unreachable!("LocalQueryRouter returned non-local plan")
            }
        }
    }

    async fn execute_local(&self, query: &QuerySpec) -> Result<QueryResult, QueryError> {
        match query {
            QuerySpec::GetEntity { entity_id } => {
                let entity = self.storage.get_entity(*entity_id)?;
                Ok(QueryResult::Single(entity))
            }
            QuerySpec::QueryArchetype { archetype_filter, component_filter } => {
                let entities = self.storage.query_archetype(
                    archetype_filter,
                    component_filter.as_ref(),
                )?;
                Ok(QueryResult::Multiple(entities))
            }
            QuerySpec::QueryComponents { required_components, predicates } => {
                let entities = self.storage.query_components(
                    required_components,
                    predicates,
                )?;
                Ok(QueryResult::Multiple(entities))
            }
            QuerySpec::Aggregate { aggregation, filter } => {
                let result = self.storage.aggregate(aggregation, filter.as_ref())?;
                Ok(QueryResult::Aggregation(result))
            }
            QuerySpec::Count { filter } => {
                let count = self.storage.count(filter.as_ref())?;
                Ok(QueryResult::Count(count))
            }
        }
    }
}

/// Result from query execution
pub enum QueryResult {
    Single(Option<Entity>),
    Multiple(Vec<Entity>),
    Aggregation(AggregationResult),
    Count(u64),
}
```

### Factory Function

```rust
/// Create a standalone database instance with local routing
pub fn create_standalone_instance(config: StandaloneConfig) -> DatabaseInstance {
    let partition_map = create_shared_partition_map(config.num_partitions);
    partition_map.write().initialize_standalone();

    let router = Arc::new(LocalQueryRouter::new(partition_map.clone()));
    let storage = Arc::new(Storage::new(config.storage_config));
    let executor = Arc::new(LocalQueryExecutor::new(router.clone(), storage.clone()));

    DatabaseInstance {
        mode: ClusterMode::Standalone,
        router: router as Arc<dyn QueryRouter>,
        executor,
        storage,
        partition_map,
    }
}

pub struct StandaloneConfig {
    pub num_partitions: u32,
    pub storage_config: StorageConfig,
}

impl Default for StandaloneConfig {
    fn default() -> Self {
        Self {
            num_partitions: DEFAULT_NUM_PARTITIONS,
            storage_config: StorageConfig::default(),
        }
    }
}
```

## Acceptance Criteria
- [ ] `LocalQueryRouter` implements `QueryRouter` trait
- [ ] `route()` always returns `QueryPlan::Local`
- [ ] `partition_for_entity()` correctly hashes entity IDs
- [ ] `is_local()` always returns true
- [ ] Statistics track query types (entity lookups, archetype queries, aggregates)
- [ ] Factory function creates standalone instance with local routing
- [ ] Integration with query executor for local execution
- [ ] Unit tests for all routing scenarios

## Dependencies
- TICKET-17-001: PartitionMap Structure
- TICKET-17-003: QueryRouter Trait

## Blocked By
- TICKET-17-003

## Notes
- This is the default router for single-node deployments
- Even in standalone mode, entities are assigned to virtual partitions
- Virtual partition assignment enables future migration to distributed mode
- Statistics help monitor query patterns for optimization
