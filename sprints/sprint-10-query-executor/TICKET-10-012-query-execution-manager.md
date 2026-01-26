# TICKET-10-012: Query Execution Manager

## Overview

Implement the `QueryExecutionManager` that orchestrates query execution with snapshot consistency. This component manages the lifecycle of query execution, coordinates between the query planner and executors, and ensures consistent reads across the query duration.

## Goals

- Manage query execution lifecycle
- Ensure snapshot isolation for consistent reads
- Coordinate executor tree construction
- Handle execution context and resources
- Provide execution monitoring and cancellation

## Technical Design

### Execution Context

```rust
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Context for a single query execution
#[derive(Debug)]
pub struct ExecutionContext {
    /// Unique execution ID
    pub execution_id: ExecutionId,

    /// Snapshot version for this execution
    pub snapshot_version: u64,

    /// Transaction ID (if executing within a transaction)
    pub transaction_id: Option<TransactionId>,

    /// Query options
    pub options: QueryOptions,

    /// Cancellation flag
    cancelled: AtomicBool,

    /// Start timestamp
    pub start_time: Instant,

    /// Deadline (if timeout set)
    pub deadline: Option<Instant>,

    /// Statistics collector
    stats: ExecutionStatsCollector,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExecutionId(pub u64);

impl ExecutionContext {
    pub fn new(
        execution_id: ExecutionId,
        snapshot_version: u64,
        options: QueryOptions,
    ) -> Self {
        let deadline = options.timeout.map(|t| Instant::now() + t);

        Self {
            execution_id,
            snapshot_version,
            transaction_id: None,
            options,
            cancelled: AtomicBool::new(false),
            start_time: Instant::now(),
            deadline,
            stats: ExecutionStatsCollector::new(),
        }
    }

    pub fn with_transaction(mut self, tx_id: TransactionId) -> Self {
        self.transaction_id = Some(tx_id);
        self
    }

    /// Check if execution should stop
    pub fn should_stop(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed) || self.is_timed_out()
    }

    /// Check if timed out
    pub fn is_timed_out(&self) -> bool {
        self.deadline.map_or(false, |d| Instant::now() > d)
    }

    /// Cancel execution
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    /// Get elapsed time
    pub fn elapsed(&self) -> Duration {
        self.start_time.elapsed()
    }

    /// Get remaining time before deadline
    pub fn remaining(&self) -> Option<Duration> {
        self.deadline.map(|d| d.saturating_duration_since(Instant::now()))
    }
}

/// Collects execution statistics
#[derive(Debug)]
struct ExecutionStatsCollector {
    entities_scanned: AtomicU64,
    entities_matched: AtomicU64,
    index_lookups: AtomicU64,
    component_loads: AtomicU64,
}

impl ExecutionStatsCollector {
    fn new() -> Self {
        Self {
            entities_scanned: AtomicU64::new(0),
            entities_matched: AtomicU64::new(0),
            index_lookups: AtomicU64::new(0),
            component_loads: AtomicU64::new(0),
        }
    }

    fn record_scan(&self, count: u64) {
        self.entities_scanned.fetch_add(count, Ordering::Relaxed);
    }

    fn record_match(&self, count: u64) {
        self.entities_matched.fetch_add(count, Ordering::Relaxed);
    }

    fn record_index_lookup(&self) {
        self.index_lookups.fetch_add(1, Ordering::Relaxed);
    }

    fn to_stats(&self, execution_time: Duration) -> ExecutionStats {
        ExecutionStats {
            execution_time,
            entities_scanned: self.entities_scanned.load(Ordering::Relaxed) as usize,
            entities_matched: self.entities_matched.load(Ordering::Relaxed) as usize,
            index_lookups: self.index_lookups.load(Ordering::Relaxed) as usize,
            cache_stats: CacheStats::default(),
            node_stats: Vec::new(),
        }
    }
}
```

### Snapshot Manager Integration

```rust
/// Interface for snapshot management
pub trait SnapshotManager: Send + Sync {
    /// Get the current latest version
    fn current_version(&self) -> u64;

    /// Acquire a snapshot at a specific version
    fn acquire_snapshot(&self, version: u64) -> Result<SnapshotHandle, QueryError>;

    /// Acquire the latest snapshot
    fn acquire_latest(&self) -> Result<SnapshotHandle, QueryError>;

    /// Get snapshot for a specific timestamp
    fn snapshot_at_timestamp(&self, timestamp: SystemTime) -> Result<u64, QueryError>;
}

/// Handle to an acquired snapshot (keeps it alive)
pub struct SnapshotHandle {
    version: u64,
    release_fn: Box<dyn FnOnce() + Send>,
}

impl SnapshotHandle {
    pub fn version(&self) -> u64 {
        self.version
    }
}

impl Drop for SnapshotHandle {
    fn drop(&mut self) {
        // Release snapshot reference
        // (actual release handled by release_fn)
    }
}
```

### Query Execution Manager

```rust
/// Manages query execution lifecycle
pub struct QueryExecutionManager {
    /// Storage engine
    storage: Arc<dyn StorageEngine>,

    /// Index manager
    index_manager: Arc<IndexManager>,

    /// Component storage
    component_storage: Arc<ComponentStorage>,

    /// Snapshot manager
    snapshot_manager: Arc<dyn SnapshotManager>,

    /// Query cache
    cache: Arc<QueryCache>,

    /// Executor factory
    executor_factory: ExecutorFactory,

    /// Active executions
    active_executions: DashMap<ExecutionId, Arc<ExecutionContext>>,

    /// Next execution ID
    next_execution_id: AtomicU64,

    /// Resource limits
    limits: ExecutionLimits,
}

#[derive(Debug, Clone)]
pub struct ExecutionLimits {
    /// Maximum concurrent queries
    pub max_concurrent: usize,

    /// Maximum memory per query
    pub max_memory_bytes: usize,

    /// Default timeout
    pub default_timeout: Duration,

    /// Maximum result size
    pub max_result_size: usize,
}

impl Default for ExecutionLimits {
    fn default() -> Self {
        Self {
            max_concurrent: 100,
            max_memory_bytes: 1024 * 1024 * 1024, // 1GB
            default_timeout: Duration::from_secs(60),
            max_result_size: 1_000_000,
        }
    }
}

impl QueryExecutionManager {
    pub fn new(
        storage: Arc<dyn StorageEngine>,
        index_manager: Arc<IndexManager>,
        component_storage: Arc<ComponentStorage>,
        snapshot_manager: Arc<dyn SnapshotManager>,
        cache: Arc<QueryCache>,
    ) -> Self {
        Self {
            storage: storage.clone(),
            index_manager: index_manager.clone(),
            component_storage: component_storage.clone(),
            snapshot_manager,
            cache,
            executor_factory: ExecutorFactory::new(storage, index_manager, component_storage),
            active_executions: DashMap::new(),
            next_execution_id: AtomicU64::new(1),
            limits: ExecutionLimits::default(),
        }
    }

    pub fn with_limits(mut self, limits: ExecutionLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Execute a query plan
    pub fn execute(
        &self,
        plan: &ExecutionPlan,
        options: QueryOptions,
    ) -> Result<QueryResult, QueryError> {
        // Check concurrent execution limit
        if self.active_executions.len() >= self.limits.max_concurrent {
            return Err(QueryError::ResourceExhausted("Too many concurrent queries".into()));
        }

        // Determine snapshot version
        let snapshot_version = match options.snapshot_version {
            Some(v) => v,
            None => self.snapshot_manager.current_version(),
        };

        // Acquire snapshot
        let _snapshot = self.snapshot_manager.acquire_snapshot(snapshot_version)?;

        // Create execution context
        let execution_id = ExecutionId(self.next_execution_id.fetch_add(1, Ordering::SeqCst));
        let context = Arc::new(ExecutionContext::new(execution_id, snapshot_version, options.clone()));

        self.active_executions.insert(execution_id, context.clone());

        // Execute with cleanup on completion
        let result = self.execute_with_context(plan, &context);

        self.active_executions.remove(&execution_id);

        result
    }

    fn execute_with_context(
        &self,
        plan: &ExecutionPlan,
        context: &ExecutionContext,
    ) -> Result<QueryResult, QueryError> {
        // Check cache first
        if context.options.enable_cache {
            if let Some(cached) = self.cache.get(plan, &context.options) {
                return Ok(cached);
            }
        }

        // Build executor tree
        let mut executor = self.executor_factory.build(plan, context.snapshot_version)?;

        // Execute
        let mut entities = Vec::new();
        let mut skipped = 0;

        while let Some(batch) = executor.next_batch()? {
            // Check for cancellation/timeout
            if context.should_stop() {
                if context.is_timed_out() {
                    return Err(QueryError::Timeout(context.elapsed()));
                } else {
                    return Err(QueryError::Cancelled);
                }
            }

            for entity_id in batch.entity_ids {
                // Handle offset
                if skipped < context.options.offset {
                    skipped += 1;
                    continue;
                }

                // Handle limit
                if let Some(limit) = context.options.limit {
                    if entities.len() >= limit {
                        break;
                    }
                }

                // Load entity result
                let result = self.load_entity_result(entity_id, context)?;
                entities.push(result);
            }

            // Check memory usage
            let estimated_memory = entities.len() * std::mem::size_of::<EntityResult>();
            if estimated_memory > self.limits.max_memory_bytes {
                return Err(QueryError::ResourceExhausted("Query exceeded memory limit".into()));
            }
        }

        let has_more = context.options.limit.map_or(false, |l| entities.len() >= l);

        let stats = if context.options.collect_stats {
            Some(context.stats.to_stats(context.elapsed()))
        } else {
            None
        };

        let result = QueryResult {
            entities,
            total_count: None,
            has_more,
            stats,
            snapshot_version: context.snapshot_version,
        };

        // Cache result
        if context.options.enable_cache {
            self.cache.insert(plan.clone(), context.options.clone(), result.clone());
        }

        Ok(result)
    }

    fn load_entity_result(
        &self,
        entity_id: EntityId,
        context: &ExecutionContext,
    ) -> Result<EntityResult, QueryError> {
        let metadata = self.component_storage.get_entity_metadata(
            entity_id,
            context.snapshot_version,
        )?;

        let component_types = self.component_storage.get_entity_components(
            entity_id,
            context.snapshot_version,
        )?;

        let mut components = HashMap::new();
        for type_id in component_types {
            if let Some(comp) = self.component_storage.get_component(
                entity_id,
                type_id,
                context.snapshot_version,
            )? {
                components.insert(type_id, comp);
            }
        }

        Ok(EntityResult {
            entity_id,
            components,
            metadata,
        })
    }

    /// Execute with streaming results
    pub fn execute_streaming(
        &self,
        plan: &ExecutionPlan,
        options: QueryOptions,
    ) -> Result<Box<dyn ResultStream>, QueryError> {
        let snapshot_version = options.snapshot_version
            .unwrap_or_else(|| self.snapshot_manager.current_version());

        let _snapshot = self.snapshot_manager.acquire_snapshot(snapshot_version)?;

        let executor = self.executor_factory.build(plan, snapshot_version)?;

        let stream = ResultStreamBuilder::new(self.component_storage.clone())
            .executor(executor)
            .snapshot(snapshot_version)
            .batch_size(options.batch_size)
            .build()?;

        Ok(Box::new(stream))
    }

    /// Count matching entities
    pub fn count(
        &self,
        plan: &ExecutionPlan,
        options: QueryOptions,
    ) -> Result<usize, QueryError> {
        let snapshot_version = options.snapshot_version
            .unwrap_or_else(|| self.snapshot_manager.current_version());

        let _snapshot = self.snapshot_manager.acquire_snapshot(snapshot_version)?;

        let mut executor = self.executor_factory.build(plan, snapshot_version)?;
        let mut count = 0;

        while let Some(batch) = executor.next_batch()? {
            count += batch.len();

            if let Some(timeout) = options.timeout {
                if Instant::now() > Instant::now() + timeout {
                    return Err(QueryError::Timeout(timeout));
                }
            }
        }

        Ok(count)
    }

    /// Check if any entities match
    pub fn exists(
        &self,
        plan: &ExecutionPlan,
        options: QueryOptions,
    ) -> Result<bool, QueryError> {
        let snapshot_version = options.snapshot_version
            .unwrap_or_else(|| self.snapshot_manager.current_version());

        let _snapshot = self.snapshot_manager.acquire_snapshot(snapshot_version)?;

        let mut executor = self.executor_factory.build(plan, snapshot_version)?;

        // Just need one result
        Ok(executor.next_batch()?.map_or(false, |b| !b.is_empty()))
    }

    /// Cancel an active execution
    pub fn cancel(&self, execution_id: ExecutionId) -> bool {
        if let Some(context) = self.active_executions.get(&execution_id) {
            context.cancel();
            true
        } else {
            false
        }
    }

    /// Get active execution count
    pub fn active_count(&self) -> usize {
        self.active_executions.len()
    }

    /// Get status of an execution
    pub fn get_status(&self, execution_id: ExecutionId) -> Option<ExecutionStatus> {
        self.active_executions.get(&execution_id).map(|ctx| {
            ExecutionStatus {
                execution_id,
                elapsed: ctx.elapsed(),
                remaining: ctx.remaining(),
                snapshot_version: ctx.snapshot_version,
                is_cancelled: ctx.should_stop(),
            }
        })
    }
}

#[derive(Debug, Clone)]
pub struct ExecutionStatus {
    pub execution_id: ExecutionId,
    pub elapsed: Duration,
    pub remaining: Option<Duration>,
    pub snapshot_version: u64,
    pub is_cancelled: bool,
}
```

### Executor Factory

```rust
/// Factory for building executor trees from plans
pub struct ExecutorFactory {
    storage: Arc<dyn StorageEngine>,
    index_manager: Arc<IndexManager>,
    component_storage: Arc<ComponentStorage>,
}

impl ExecutorFactory {
    pub fn new(
        storage: Arc<dyn StorageEngine>,
        index_manager: Arc<IndexManager>,
        component_storage: Arc<ComponentStorage>,
    ) -> Self {
        Self {
            storage,
            index_manager,
            component_storage,
        }
    }

    /// Build executor tree from execution plan
    pub fn build(
        &self,
        plan: &ExecutionPlan,
        snapshot_version: u64,
    ) -> Result<Box<dyn PlanExecutor>, QueryError> {
        match plan {
            ExecutionPlan::IdScan { entity_ids } => {
                Ok(Box::new(
                    IdScanExecutor::new(entity_ids.clone(), self.storage.clone())
                        .with_snapshot(snapshot_version)
                ))
            }

            ExecutionPlan::FullScan { component_type } => {
                Ok(Box::new(
                    FullScanExecutor::new(*component_type, self.storage.clone())
                        .with_snapshot(snapshot_version)
                ))
            }

            ExecutionPlan::IndexScan { index_id, range } => {
                Ok(Box::new(
                    IndexScanExecutor::new(
                        *index_id,
                        range.clone(),
                        self.index_manager.clone(),
                    ).with_snapshot(snapshot_version)
                ))
            }

            ExecutionPlan::Filter { source, predicate } => {
                let source_executor = self.build(source, snapshot_version)?;
                Ok(Box::new(
                    ComponentFilterExecutor::new(
                        source_executor,
                        predicate.clone(),
                        self.index_manager.clone(),
                        self.component_storage.clone(),
                    ).with_snapshot(snapshot_version)
                ))
            }

            ExecutionPlan::Union(plans) => {
                let executors: Result<Vec<_>, _> = plans
                    .iter()
                    .map(|p| self.build(p, snapshot_version))
                    .collect();
                Ok(Box::new(UnionExecutor::new(executors?)))
            }

            ExecutionPlan::Intersect(plans) => {
                let executors: Result<Vec<_>, _> = plans
                    .iter()
                    .map(|p| self.build(p, snapshot_version))
                    .collect();
                Ok(Box::new(IntersectBuilder::new()
                    .add_inputs(executors?)
                    .build()))
            }

            ExecutionPlan::Traverse { source, config } => {
                let source_executor = self.build(source, snapshot_version)?;
                let adjacency_index = self.index_manager.get_adjacency_index()?;
                Ok(Box::new(
                    RelationshipTraversalExecutor::new(
                        source_executor,
                        adjacency_index,
                        config.clone(),
                    ).with_snapshot(snapshot_version)
                ))
            }

            ExecutionPlan::Temporal { source, query } => {
                let source_executor = self.build(source, snapshot_version)?;
                let version_index = self.index_manager.get_version_index()?;

                TemporalQueryBuilder::new(version_index)
                    .source(source_executor)
                    .apply_query(query)?
                    .build()
            }

            ExecutionPlan::Aggregate { source, spec } => {
                let source_executor = self.build(source, snapshot_version)?;
                Ok(Box::new(
                    AggregateExecutor::new(
                        source_executor,
                        self.component_storage.clone(),
                        spec.clone(),
                    ).with_snapshot(snapshot_version)
                ))
            }

            _ => Err(QueryError::InvalidPlan("Unsupported plan type".into())),
        }
    }
}
```

## Implementation Tasks

1. **ExecutionContext** (2 hours)
   - Implement context with stats
   - Add cancellation support
   - Add timeout handling

2. **QueryExecutionManager** (4 hours)
   - Implement execute with snapshot
   - Add streaming support
   - Implement count/exists

3. **Snapshot Integration** (2 hours)
   - Implement SnapshotManager interface
   - Add snapshot acquisition
   - Handle snapshot release

4. **ExecutorFactory** (2 hours)
   - Build all executor types
   - Handle plan recursion
   - Configure snapshot version

5. **Monitoring & Control** (1 hour)
   - Add execution tracking
   - Implement cancellation
   - Add status queries

6. **Testing** (2 hours)
   - Test execution lifecycle
   - Test snapshot isolation
   - Test cancellation

## Acceptance Criteria

- [ ] Queries execute with snapshot isolation
- [ ] Execution context tracks state correctly
- [ ] Cancellation stops execution promptly
- [ ] Timeouts are enforced
- [ ] All executor types are built correctly
- [ ] All tests pass with >90% coverage

## Dependencies

- TICKET-10-001 through TICKET-10-011

## Estimated Effort

**Total: 13 hours**

## Labels

`sprint-10` `query-executor` `execution-manager` `snapshot` `orchestration`
