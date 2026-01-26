# TICKET-17-012: Cross-Partition Query Execution

## Summary
Implement cross-partition query execution with scatter-gather pattern and result merging. This enables queries that span multiple partitions in a distributed deployment.

## Priority
High

## Estimated Effort
5 story points

## Technical Details

### Scatter-Gather Executor

```rust
use std::sync::Arc;
use std::time::{Duration, Instant};
use futures::future::join_all;
use tokio::sync::Semaphore;

/// Executes queries across multiple partitions
pub struct CrossPartitionExecutor {
    /// Query router for plan generation
    router: Arc<dyn QueryRouter>,

    /// Partition executors (local or remote)
    partition_executors: Arc<PartitionExecutorMap>,

    /// Configuration
    config: CrossPartitionConfig,

    /// Metrics
    metrics: Arc<CrossPartitionMetrics>,
}

#[derive(Debug, Clone)]
pub struct CrossPartitionConfig {
    /// Maximum concurrent partition queries
    pub max_concurrent: usize,

    /// Timeout for individual partition query
    pub partition_timeout: Duration,

    /// Timeout for entire scatter-gather operation
    pub total_timeout: Duration,

    /// Fail fast if any partition fails
    pub fail_fast: bool,

    /// Minimum partitions required for success
    pub min_success_ratio: f64,
}

impl Default for CrossPartitionConfig {
    fn default() -> Self {
        Self {
            max_concurrent: 32,
            partition_timeout: Duration::from_secs(10),
            total_timeout: Duration::from_secs(30),
            fail_fast: false,
            min_success_ratio: 1.0, // Require all partitions
        }
    }
}

/// Map of partition IDs to their executors
pub struct PartitionExecutorMap {
    local_executor: Arc<LocalPartitionExecutor>,
    remote_executors: HashMap<NodeId, Arc<RemotePartitionExecutor>>,
    partition_map: SharedPartitionMap,
}

impl PartitionExecutorMap {
    pub fn get_executor(&self, target: &PartitionTarget) -> Arc<dyn PartitionExecutor> {
        let map = self.partition_map.read();
        if let Some(config) = map.get_partition(target.partition_id) {
            if config.primary_node == NodeId::local() {
                return self.local_executor.clone();
            }
            if let Some(executor) = self.remote_executors.get(&config.primary_node) {
                return executor.clone();
            }
        }
        // Fallback to local
        self.local_executor.clone()
    }
}
```

### Query Execution

```rust
impl CrossPartitionExecutor {
    pub fn new(
        router: Arc<dyn QueryRouter>,
        partition_executors: Arc<PartitionExecutorMap>,
        config: CrossPartitionConfig,
    ) -> Self {
        Self {
            router,
            partition_executors,
            config,
            metrics: Arc::new(CrossPartitionMetrics::new()),
        }
    }

    /// Execute a query with automatic routing
    pub async fn execute(&self, query: Query) -> Result<QueryResult, QueryError> {
        let context = RoutingContext::from_query(&query);
        let plan = self.router.route(&context)?;

        match plan {
            QueryPlan::Local => {
                self.execute_local(&query).await
            }
            QueryPlan::SinglePartition { partition_id, node_id } => {
                self.execute_single_partition(&query, partition_id, &node_id).await
            }
            QueryPlan::ScatterGather { partitions, merge_strategy } => {
                self.execute_scatter_gather(&query, &partitions, &merge_strategy).await
            }
            QueryPlan::GlobalQuery { partitions, coordination } => {
                self.execute_global(&query, &partitions, &coordination).await
            }
        }
    }

    /// Execute scatter-gather query
    async fn execute_scatter_gather(
        &self,
        query: &Query,
        partitions: &[PartitionTarget],
        merge_strategy: &MergeStrategy,
    ) -> Result<QueryResult, QueryError> {
        let start = Instant::now();
        self.metrics.scatter_gather_started();

        // Create semaphore for concurrency control
        let semaphore = Arc::new(Semaphore::new(self.config.max_concurrent));

        // Create futures for each partition
        let futures: Vec<_> = partitions.iter().map(|target| {
            let query = query.clone();
            let target = target.clone();
            let executors = self.partition_executors.clone();
            let semaphore = semaphore.clone();
            let timeout = self.config.partition_timeout;

            async move {
                // Acquire semaphore permit
                let _permit = semaphore.acquire().await.unwrap();

                // Execute with timeout
                let result = tokio::time::timeout(
                    timeout,
                    executors.get_executor(&target).execute(target.partition_id, &query)
                ).await;

                match result {
                    Ok(Ok(data)) => PartitionResult::Success {
                        partition: target.partition_id,
                        data,
                    },
                    Ok(Err(e)) => PartitionResult::Failed {
                        partition: target.partition_id,
                        error: e,
                    },
                    Err(_) => PartitionResult::Timeout {
                        partition: target.partition_id,
                    },
                }
            }
        }).collect();

        // Execute all with total timeout
        let all_results = tokio::time::timeout(
            self.config.total_timeout,
            join_all(futures)
        ).await.map_err(|_| QueryError::Timeout)?;

        // Collect successful results
        let mut successes = Vec::new();
        let mut failures = Vec::new();

        for result in all_results {
            match result {
                PartitionResult::Success { partition, data } => {
                    successes.push((partition, data));
                }
                PartitionResult::Failed { partition, error } => {
                    if self.config.fail_fast {
                        return Err(QueryError::PartitionFailed {
                            partition,
                            error: Box::new(error),
                        });
                    }
                    failures.push(partition);
                }
                PartitionResult::Timeout { partition } => {
                    if self.config.fail_fast {
                        return Err(QueryError::PartitionTimeout { partition });
                    }
                    failures.push(partition);
                }
            }
        }

        // Check minimum success ratio
        let success_ratio = successes.len() as f64 / partitions.len() as f64;
        if success_ratio < self.config.min_success_ratio {
            return Err(QueryError::InsufficientPartitions {
                required: (partitions.len() as f64 * self.config.min_success_ratio) as usize,
                succeeded: successes.len(),
                failed: failures,
            });
        }

        // Merge results
        let merged = self.merge_results(successes, merge_strategy)?;

        self.metrics.scatter_gather_completed(
            start.elapsed(),
            partitions.len(),
            successes.len(),
        );

        Ok(merged)
    }
}

/// Result from a single partition
enum PartitionResult {
    Success {
        partition: PartitionId,
        data: PartitionData,
    },
    Failed {
        partition: PartitionId,
        error: QueryError,
    },
    Timeout {
        partition: PartitionId,
    },
}

/// Data returned from a partition query
pub enum PartitionData {
    Entities(Vec<Entity>),
    Aggregation(AggregationResult),
    Count(u64),
}
```

### Result Merging

```rust
impl CrossPartitionExecutor {
    /// Merge results from multiple partitions
    fn merge_results(
        &self,
        results: Vec<(PartitionId, PartitionData)>,
        strategy: &MergeStrategy,
    ) -> Result<QueryResult, QueryError> {
        match strategy {
            MergeStrategy::Concat => {
                self.merge_concat(results)
            }
            MergeStrategy::UnionById => {
                self.merge_union_by_id(results)
            }
            MergeStrategy::SortBy { field, ascending } => {
                self.merge_sorted(results, field, *ascending)
            }
            MergeStrategy::Aggregate { aggregation } => {
                self.merge_aggregation(results, aggregation)
            }
            MergeStrategy::Limit { count, inner } => {
                let merged = self.merge_results(results, inner)?;
                self.apply_limit(merged, *count)
            }
        }
    }

    /// Simple concatenation of results
    fn merge_concat(
        &self,
        results: Vec<(PartitionId, PartitionData)>,
    ) -> Result<QueryResult, QueryError> {
        let mut all_entities = Vec::new();

        for (_, data) in results {
            match data {
                PartitionData::Entities(entities) => {
                    all_entities.extend(entities);
                }
                _ => return Err(QueryError::IncompatibleMerge),
            }
        }

        Ok(QueryResult::Entities(all_entities))
    }

    /// Union with deduplication by entity ID
    fn merge_union_by_id(
        &self,
        results: Vec<(PartitionId, PartitionData)>,
    ) -> Result<QueryResult, QueryError> {
        let mut seen = HashSet::new();
        let mut all_entities = Vec::new();

        for (_, data) in results {
            match data {
                PartitionData::Entities(entities) => {
                    for entity in entities {
                        if seen.insert(entity.id()) {
                            all_entities.push(entity);
                        }
                    }
                }
                _ => return Err(QueryError::IncompatibleMerge),
            }
        }

        Ok(QueryResult::Entities(all_entities))
    }

    /// Merge and sort by field
    fn merge_sorted(
        &self,
        results: Vec<(PartitionId, PartitionData)>,
        field: &str,
        ascending: bool,
    ) -> Result<QueryResult, QueryError> {
        let mut all_entities = Vec::new();

        for (_, data) in results {
            match data {
                PartitionData::Entities(entities) => {
                    all_entities.extend(entities);
                }
                _ => return Err(QueryError::IncompatibleMerge),
            }
        }

        // Sort by field
        all_entities.sort_by(|a, b| {
            let a_val = a.get_field(field);
            let b_val = b.get_field(field);
            let cmp = a_val.cmp(&b_val);
            if ascending { cmp } else { cmp.reverse() }
        });

        Ok(QueryResult::Entities(all_entities))
    }

    /// Merge aggregation results
    fn merge_aggregation(
        &self,
        results: Vec<(PartitionId, PartitionData)>,
        aggregation: &AggregationType,
    ) -> Result<QueryResult, QueryError> {
        match aggregation {
            AggregationType::Count => {
                let total: u64 = results.iter()
                    .filter_map(|(_, data)| match data {
                        PartitionData::Count(c) => Some(*c),
                        PartitionData::Aggregation(AggregationResult::Count(c)) => Some(*c),
                        _ => None,
                    })
                    .sum();
                Ok(QueryResult::Count(total))
            }
            AggregationType::Sum { field } => {
                let total: f64 = results.iter()
                    .filter_map(|(_, data)| match data {
                        PartitionData::Aggregation(AggregationResult::Sum(v)) => Some(*v),
                        _ => None,
                    })
                    .sum();
                Ok(QueryResult::Aggregation(AggregationResult::Sum(total)))
            }
            AggregationType::Min { field } => {
                let min = results.iter()
                    .filter_map(|(_, data)| match data {
                        PartitionData::Aggregation(AggregationResult::Min(v)) => Some(*v),
                        _ => None,
                    })
                    .min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                Ok(QueryResult::Aggregation(AggregationResult::Min(min.unwrap_or(f64::MAX))))
            }
            AggregationType::Max { field } => {
                let max = results.iter()
                    .filter_map(|(_, data)| match data {
                        PartitionData::Aggregation(AggregationResult::Max(v)) => Some(*v),
                        _ => None,
                    })
                    .max_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                Ok(QueryResult::Aggregation(AggregationResult::Max(max.unwrap_or(f64::MIN))))
            }
            AggregationType::Avg { field } => {
                let mut total_sum = 0.0;
                let mut total_count = 0u64;

                for (_, data) in &results {
                    if let PartitionData::Aggregation(AggregationResult::Avg { sum, count }) = data {
                        total_sum += sum;
                        total_count += count;
                    }
                }

                let avg = if total_count > 0 {
                    total_sum / total_count as f64
                } else {
                    0.0
                };

                Ok(QueryResult::Aggregation(AggregationResult::Avg {
                    sum: total_sum,
                    count: total_count,
                }))
            }
        }
    }

    /// Apply limit to merged results
    fn apply_limit(&self, result: QueryResult, count: usize) -> Result<QueryResult, QueryError> {
        match result {
            QueryResult::Entities(mut entities) => {
                entities.truncate(count);
                Ok(QueryResult::Entities(entities))
            }
            other => Ok(other),
        }
    }
}
```

### Partition Executor Trait

```rust
use async_trait::async_trait;

/// Executor for a single partition
#[async_trait]
pub trait PartitionExecutor: Send + Sync {
    /// Execute a query on this partition
    async fn execute(
        &self,
        partition_id: PartitionId,
        query: &Query,
    ) -> Result<PartitionData, QueryError>;
}

/// Local partition executor
pub struct LocalPartitionExecutor {
    storage: Arc<Storage>,
}

#[async_trait]
impl PartitionExecutor for LocalPartitionExecutor {
    async fn execute(
        &self,
        partition_id: PartitionId,
        query: &Query,
    ) -> Result<PartitionData, QueryError> {
        // Execute against local storage
        // Partition ID can be used to filter if data is partitioned locally
        match query {
            Query::GetEntities { filter } => {
                let entities = self.storage.query(filter)?;
                Ok(PartitionData::Entities(entities))
            }
            Query::Count { filter } => {
                let count = self.storage.count(filter)?;
                Ok(PartitionData::Count(count))
            }
            Query::Aggregate { aggregation, filter } => {
                let result = self.storage.aggregate(aggregation, filter)?;
                Ok(PartitionData::Aggregation(result))
            }
        }
    }
}

/// Remote partition executor (stub)
pub struct RemotePartitionExecutor {
    node_id: NodeId,
    // connection: Arc<Connection>, // Future: network connection
}

#[async_trait]
impl PartitionExecutor for RemotePartitionExecutor {
    async fn execute(
        &self,
        partition_id: PartitionId,
        query: &Query,
    ) -> Result<PartitionData, QueryError> {
        // TODO: Implement RPC to remote node
        Err(QueryError::RemoteExecutionNotImplemented)
    }
}
```

### Metrics

```rust
pub struct CrossPartitionMetrics {
    scatter_gather_count: AtomicU64,
    partitions_queried: AtomicU64,
    partitions_succeeded: AtomicU64,
    partitions_failed: AtomicU64,
    total_duration_ms: AtomicU64,
}

impl CrossPartitionMetrics {
    pub fn new() -> Self {
        Self {
            scatter_gather_count: AtomicU64::new(0),
            partitions_queried: AtomicU64::new(0),
            partitions_succeeded: AtomicU64::new(0),
            partitions_failed: AtomicU64::new(0),
            total_duration_ms: AtomicU64::new(0),
        }
    }

    pub fn scatter_gather_started(&self) {
        self.scatter_gather_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn scatter_gather_completed(
        &self,
        duration: Duration,
        queried: usize,
        succeeded: usize,
    ) {
        self.partitions_queried.fetch_add(queried as u64, Ordering::Relaxed);
        self.partitions_succeeded.fetch_add(succeeded as u64, Ordering::Relaxed);
        self.partitions_failed.fetch_add((queried - succeeded) as u64, Ordering::Relaxed);
        self.total_duration_ms.fetch_add(duration.as_millis() as u64, Ordering::Relaxed);
    }

    pub fn avg_partitions_per_query(&self) -> f64 {
        let queries = self.scatter_gather_count.load(Ordering::Relaxed);
        if queries == 0 {
            return 0.0;
        }
        self.partitions_queried.load(Ordering::Relaxed) as f64 / queries as f64
    }

    pub fn success_rate(&self) -> f64 {
        let queried = self.partitions_queried.load(Ordering::Relaxed);
        if queried == 0 {
            return 1.0;
        }
        self.partitions_succeeded.load(Ordering::Relaxed) as f64 / queried as f64
    }
}
```

## Acceptance Criteria
- [ ] `CrossPartitionExecutor` with scatter-gather execution
- [ ] Concurrent execution with configurable parallelism
- [ ] Per-partition and total timeout handling
- [ ] Configurable failure handling (fail-fast vs. best-effort)
- [ ] Merge strategies: Concat, UnionById, SortBy, Aggregate, Limit
- [ ] Aggregation merging for Count, Sum, Min, Max, Avg
- [ ] `PartitionExecutor` trait for local and remote execution
- [ ] Metrics for monitoring scatter-gather performance
- [ ] Error handling for partial failures
- [ ] Unit tests for all merge strategies

## Dependencies
- TICKET-17-003: QueryRouter Trait
- TICKET-17-005: DistributedQueryRouter Implementation

## Blocked By
- TICKET-17-005

## Notes
- Scatter-gather is the fundamental pattern for distributed queries
- Merge strategies must handle all common ECS query patterns
- Remote executor is stubbed; network layer in future sprint
- Semaphore limits concurrent partition queries to prevent overload
