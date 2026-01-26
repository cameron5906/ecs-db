# TICKET-10-001: QueryExecutor Trait

## Overview

Define the core `QueryExecutor` trait that provides the primary interface for executing queries against the ECS database. This trait establishes the fundamental contract for query execution, including methods for full result retrieval, counting, and existence checks.

## Goals

- Define the `QueryExecutor` trait with `execute`, `count`, and `exists` methods
- Implement `QueryOptions` for configuring execution behavior
- Design `QueryResult` for returning query results with metadata
- Support both synchronous and streaming result modes
- Provide execution statistics and performance metrics

## Technical Design

### QueryOptions Structure

```rust
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct QueryOptions {
    /// Maximum number of results to return (None = unlimited)
    pub limit: Option<usize>,

    /// Number of results to skip before returning
    pub offset: usize,

    /// Maximum execution time before timeout
    pub timeout: Option<Duration>,

    /// Enable query result caching
    pub enable_cache: bool,

    /// Batch size for vectorized execution
    pub batch_size: usize,

    /// Whether to collect execution statistics
    pub collect_stats: bool,

    /// Read consistency level
    pub consistency: ConsistencyLevel,

    /// Snapshot version for temporal queries (None = latest)
    pub snapshot_version: Option<u64>,
}

impl Default for QueryOptions {
    fn default() -> Self {
        Self {
            limit: None,
            offset: 0,
            timeout: Some(Duration::from_secs(30)),
            enable_cache: true,
            batch_size: 1000,
            collect_stats: false,
            consistency: ConsistencyLevel::Snapshot,
            snapshot_version: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsistencyLevel {
    /// Read from the latest committed snapshot
    Snapshot,
    /// Read uncommitted changes (for same-transaction reads)
    ReadUncommitted,
    /// Ensure linearizable reads
    Linearizable,
}
```

### QueryResult Structure

```rust
use std::sync::Arc;

#[derive(Debug)]
pub struct QueryResult {
    /// The entities matching the query
    pub entities: Vec<EntityResult>,

    /// Total count of matching entities (if computed)
    pub total_count: Option<usize>,

    /// Whether there are more results beyond the limit
    pub has_more: bool,

    /// Execution statistics (if collected)
    pub stats: Option<ExecutionStats>,

    /// The snapshot version used for this query
    pub snapshot_version: u64,
}

#[derive(Debug, Clone)]
pub struct EntityResult {
    /// The entity ID
    pub entity_id: EntityId,

    /// Requested component data (keyed by component type)
    pub components: HashMap<ComponentTypeId, Arc<dyn Component>>,

    /// Entity metadata
    pub metadata: EntityMetadata,
}

#[derive(Debug, Clone, Default)]
pub struct EntityMetadata {
    /// Entity creation version
    pub created_at: u64,

    /// Last modification version
    pub modified_at: u64,

    /// Entity archetype ID
    pub archetype_id: ArchetypeId,
}

#[derive(Debug, Clone, Default)]
pub struct ExecutionStats {
    /// Total execution time
    pub execution_time: Duration,

    /// Number of entities scanned
    pub entities_scanned: usize,

    /// Number of entities matched
    pub entities_matched: usize,

    /// Number of index lookups performed
    pub index_lookups: usize,

    /// Cache hit/miss information
    pub cache_stats: CacheStats,

    /// Breakdown by executor node
    pub node_stats: Vec<NodeExecutionStats>,
}

#[derive(Debug, Clone, Default)]
pub struct CacheStats {
    pub hits: usize,
    pub misses: usize,
    pub evictions: usize,
}

#[derive(Debug, Clone)]
pub struct NodeExecutionStats {
    pub node_type: String,
    pub execution_time: Duration,
    pub rows_processed: usize,
    pub rows_output: usize,
}
```

### QueryExecutor Trait

```rust
use std::pin::Pin;
use std::future::Future;

pub trait QueryExecutor: Send + Sync {
    /// Execute a query and return all matching results
    fn execute(
        &self,
        plan: &ExecutionPlan,
        options: &QueryOptions,
    ) -> Result<QueryResult, QueryError>;

    /// Count the number of matching entities without fetching data
    fn count(
        &self,
        plan: &ExecutionPlan,
        options: &QueryOptions,
    ) -> Result<usize, QueryError>;

    /// Check if any entities match the query
    fn exists(
        &self,
        plan: &ExecutionPlan,
        options: &QueryOptions,
    ) -> Result<bool, QueryError>;

    /// Execute with streaming results
    fn execute_streaming(
        &self,
        plan: &ExecutionPlan,
        options: &QueryOptions,
    ) -> Result<Box<dyn ResultStream>, QueryError>;

    /// Execute asynchronously
    fn execute_async(
        &self,
        plan: &ExecutionPlan,
        options: &QueryOptions,
    ) -> Pin<Box<dyn Future<Output = Result<QueryResult, QueryError>> + Send + '_>>;
}

/// Streaming result interface
pub trait ResultStream: Send {
    /// Get the next batch of results
    fn next_batch(&mut self) -> Result<Option<Vec<EntityResult>>, QueryError>;

    /// Get current execution statistics
    fn stats(&self) -> Option<&ExecutionStats>;

    /// Cancel the stream
    fn cancel(&mut self);

    /// Check if stream is exhausted
    fn is_exhausted(&self) -> bool;
}
```

### Error Types

```rust
#[derive(Debug, thiserror::Error)]
pub enum QueryError {
    #[error("Query execution timeout after {0:?}")]
    Timeout(Duration),

    #[error("Query cancelled")]
    Cancelled,

    #[error("Invalid query plan: {0}")]
    InvalidPlan(String),

    #[error("Component type not found: {0}")]
    ComponentNotFound(ComponentTypeId),

    #[error("Index not available for query")]
    IndexNotAvailable,

    #[error("Snapshot version {0} not available")]
    SnapshotNotFound(u64),

    #[error("Storage error: {0}")]
    StorageError(#[from] StorageError),

    #[error("Internal error: {0}")]
    Internal(String),
}
```

### Default Implementation

```rust
pub struct DefaultQueryExecutor {
    storage: Arc<dyn StorageEngine>,
    index_manager: Arc<IndexManager>,
    cache: Arc<QueryCache>,
    executor_pool: Arc<ExecutorPool>,
}

impl DefaultQueryExecutor {
    pub fn new(
        storage: Arc<dyn StorageEngine>,
        index_manager: Arc<IndexManager>,
        cache: Arc<QueryCache>,
    ) -> Self {
        Self {
            storage,
            index_manager,
            cache,
            executor_pool: Arc::new(ExecutorPool::new(num_cpus::get())),
        }
    }

    fn build_executor_tree(&self, plan: &ExecutionPlan) -> Result<Box<dyn PlanExecutor>, QueryError> {
        match plan {
            ExecutionPlan::IdScan(ids) => {
                Ok(Box::new(IdScanExecutor::new(ids.clone(), self.storage.clone())))
            }
            ExecutionPlan::ComponentFilter { source, predicate } => {
                let source_executor = self.build_executor_tree(source)?;
                Ok(Box::new(ComponentFilterExecutor::new(source_executor, predicate.clone())))
            }
            ExecutionPlan::Union(plans) => {
                let executors: Result<Vec<_>, _> = plans
                    .iter()
                    .map(|p| self.build_executor_tree(p))
                    .collect();
                Ok(Box::new(UnionExecutor::new(executors?)))
            }
            ExecutionPlan::Intersect(plans) => {
                let executors: Result<Vec<_>, _> = plans
                    .iter()
                    .map(|p| self.build_executor_tree(p))
                    .collect();
                Ok(Box::new(IntersectExecutor::new(executors?)))
            }
            // ... other plan types
        }
    }
}

impl QueryExecutor for DefaultQueryExecutor {
    fn execute(
        &self,
        plan: &ExecutionPlan,
        options: &QueryOptions,
    ) -> Result<QueryResult, QueryError> {
        // Check cache first
        if options.enable_cache {
            if let Some(cached) = self.cache.get(plan, options) {
                return Ok(cached);
            }
        }

        let start = std::time::Instant::now();
        let executor = self.build_executor_tree(plan)?;

        let mut entities = Vec::new();
        let mut stats = if options.collect_stats {
            Some(ExecutionStats::default())
        } else {
            None
        };

        let mut skipped = 0;
        let mut batch_iter = executor.execute_batched(options.batch_size)?;

        'outer: while let Some(batch) = batch_iter.next_batch()? {
            for entity in batch {
                if let Some(ref mut s) = stats {
                    s.entities_scanned += 1;
                }

                // Handle offset
                if skipped < options.offset {
                    skipped += 1;
                    continue;
                }

                // Handle limit
                if let Some(limit) = options.limit {
                    if entities.len() >= limit {
                        break 'outer;
                    }
                }

                entities.push(entity);

                if let Some(ref mut s) = stats {
                    s.entities_matched += 1;
                }
            }

            // Check timeout
            if let Some(timeout) = options.timeout {
                if start.elapsed() > timeout {
                    return Err(QueryError::Timeout(timeout));
                }
            }
        }

        if let Some(ref mut s) = stats {
            s.execution_time = start.elapsed();
        }

        let has_more = options.limit.map_or(false, |l| entities.len() >= l);

        let result = QueryResult {
            entities,
            total_count: None,
            has_more,
            stats,
            snapshot_version: self.storage.current_version(),
        };

        // Cache result
        if options.enable_cache {
            self.cache.insert(plan.clone(), options.clone(), result.clone());
        }

        Ok(result)
    }

    fn count(
        &self,
        plan: &ExecutionPlan,
        options: &QueryOptions,
    ) -> Result<usize, QueryError> {
        let executor = self.build_executor_tree(plan)?;
        let mut count = 0;
        let start = std::time::Instant::now();

        let mut batch_iter = executor.execute_batched(options.batch_size)?;

        while let Some(batch) = batch_iter.next_batch()? {
            count += batch.len();

            if let Some(timeout) = options.timeout {
                if start.elapsed() > timeout {
                    return Err(QueryError::Timeout(timeout));
                }
            }
        }

        Ok(count)
    }

    fn exists(
        &self,
        plan: &ExecutionPlan,
        options: &QueryOptions,
    ) -> Result<bool, QueryError> {
        let executor = self.build_executor_tree(plan)?;
        let mut batch_iter = executor.execute_batched(1)?;

        Ok(batch_iter.next_batch()?.map_or(false, |b| !b.is_empty()))
    }

    fn execute_streaming(
        &self,
        plan: &ExecutionPlan,
        options: &QueryOptions,
    ) -> Result<Box<dyn ResultStream>, QueryError> {
        let executor = self.build_executor_tree(plan)?;
        Ok(Box::new(StreamingResultIterator::new(
            executor,
            options.clone(),
        )))
    }

    fn execute_async(
        &self,
        plan: &ExecutionPlan,
        options: &QueryOptions,
    ) -> Pin<Box<dyn Future<Output = Result<QueryResult, QueryError>> + Send + '_>> {
        let plan = plan.clone();
        let options = options.clone();

        Box::pin(async move {
            // Execute on thread pool to avoid blocking
            let executor = self.clone();
            tokio::task::spawn_blocking(move || {
                executor.execute(&plan, &options)
            })
            .await
            .map_err(|e| QueryError::Internal(e.to_string()))?
        })
    }
}
```

## Implementation Tasks

1. **Define Core Types** (2 hours)
   - Implement `QueryOptions` with builder pattern
   - Implement `QueryResult` and related structs
   - Implement `ExecutionStats` and metrics types

2. **Define QueryExecutor Trait** (1 hour)
   - Define trait with all required methods
   - Add documentation for each method
   - Define `ResultStream` trait for streaming

3. **Implement Error Handling** (1 hour)
   - Define `QueryError` enum with all variants
   - Implement error conversion traits
   - Add error context propagation

4. **Implement DefaultQueryExecutor** (4 hours)
   - Build executor tree from plan
   - Implement execute with caching
   - Implement count optimization
   - Implement exists with early termination

5. **Implement Streaming** (2 hours)
   - Implement `StreamingResultIterator`
   - Add backpressure support
   - Handle cancellation properly

6. **Testing** (2 hours)
   - Unit tests for all methods
   - Integration tests with mock storage
   - Performance benchmarks

## Acceptance Criteria

- [ ] `QueryExecutor` trait is defined with all methods
- [ ] `QueryOptions` supports all configuration options
- [ ] `QueryResult` includes entities, metadata, and stats
- [ ] `DefaultQueryExecutor` implements the trait correctly
- [ ] Timeout handling works correctly
- [ ] Cache integration is functional
- [ ] Streaming mode returns results incrementally
- [ ] All tests pass with >90% coverage

## Dependencies

- Sprint 9: Query Planner (ExecutionPlan types)
- Sprint 7: Index Manager
- Sprint 5: Storage Engine

## Estimated Effort

**Total: 12 hours**

## Labels

`sprint-10` `query-executor` `core` `trait-definition`
