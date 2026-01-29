//! Query execution manager for orchestrating query execution.
//!
//! This module provides the `QueryExecutionManager` that manages the lifecycle
//! of query execution, ensures snapshot isolation, and coordinates between
//! the query planner and executors.
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::executor::{QueryExecutionManager, QueryOptions};
//!
//! let manager = QueryExecutionManager::new(snapshot_manager, component_source);
//! let result = manager.execute(&plan, QueryOptions::default())?;
//! ```

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use uuid::Uuid;

use super::plan_executor::{PlanExecutor, VecExecutor};
use super::query::{
    CacheStats, EntityQueryResult, ExecutionStats, QueryError, QueryOptions,
    QueryResult,
};
use super::stream::{
    ComponentDataSource, ResultStream, ResultStreamBuilder,
};
use super::union::UnionExecutor;
use super::intersect::IntersectBuilder;

// ============================================================================
// Execution ID
// ============================================================================

/// Unique identifier for a query execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExecutionId(pub u64);

impl ExecutionId {
    /// Create a new execution ID.
    pub fn new(id: u64) -> Self {
        Self(id)
    }

    /// Get the inner ID value.
    pub fn as_u64(&self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for ExecutionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "exec-{}", self.0)
    }
}

// ============================================================================
// Transaction ID (placeholder for TICKET-10-014)
// ============================================================================

/// Transaction identifier for queries executing within a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TransactionId(pub u64);

impl TransactionId {
    /// Create a new transaction ID.
    pub fn new(id: u64) -> Self {
        Self(id)
    }

    /// Get the inner ID value.
    pub fn as_u64(&self) -> u64 {
        self.0
    }
}

// ============================================================================
// Execution Stats Collector
// ============================================================================

/// Collects execution statistics during query processing.
///
/// Uses atomic operations for thread-safe stat collection.
#[derive(Debug)]
pub struct ExecutionStatsCollector {
    /// Number of entities scanned.
    entities_scanned: AtomicU64,

    /// Number of entities matched.
    entities_matched: AtomicU64,

    /// Number of index lookups performed.
    index_lookups: AtomicU64,

    /// Number of component loads.
    component_loads: AtomicU64,

    /// Number of batches processed.
    batches_processed: AtomicU64,
}

impl ExecutionStatsCollector {
    /// Create a new stats collector.
    pub fn new() -> Self {
        Self {
            entities_scanned: AtomicU64::new(0),
            entities_matched: AtomicU64::new(0),
            index_lookups: AtomicU64::new(0),
            component_loads: AtomicU64::new(0),
            batches_processed: AtomicU64::new(0),
        }
    }

    /// Record entities scanned.
    pub fn record_scan(&self, count: u64) {
        self.entities_scanned.fetch_add(count, Ordering::Relaxed);
    }

    /// Record entities matched.
    pub fn record_match(&self, count: u64) {
        self.entities_matched.fetch_add(count, Ordering::Relaxed);
    }

    /// Record an index lookup.
    pub fn record_index_lookup(&self) {
        self.index_lookups.fetch_add(1, Ordering::Relaxed);
    }

    /// Record component loads.
    pub fn record_component_load(&self, count: u64) {
        self.component_loads.fetch_add(count, Ordering::Relaxed);
    }

    /// Record a batch processed.
    pub fn record_batch(&self) {
        self.batches_processed.fetch_add(1, Ordering::Relaxed);
    }

    /// Get entities scanned count.
    pub fn entities_scanned(&self) -> u64 {
        self.entities_scanned.load(Ordering::Relaxed)
    }

    /// Get entities matched count.
    pub fn entities_matched(&self) -> u64 {
        self.entities_matched.load(Ordering::Relaxed)
    }

    /// Get index lookups count.
    pub fn index_lookups(&self) -> u64 {
        self.index_lookups.load(Ordering::Relaxed)
    }

    /// Get component loads count.
    pub fn component_loads(&self) -> u64 {
        self.component_loads.load(Ordering::Relaxed)
    }

    /// Get batches processed count.
    pub fn batches_processed(&self) -> u64 {
        self.batches_processed.load(Ordering::Relaxed)
    }

    /// Convert to ExecutionStats.
    pub fn to_stats(&self, execution_time: Duration) -> ExecutionStats {
        ExecutionStats {
            execution_time,
            entities_scanned: self.entities_scanned.load(Ordering::Relaxed) as usize,
            entities_matched: self.entities_matched.load(Ordering::Relaxed) as usize,
            index_lookups: self.index_lookups.load(Ordering::Relaxed) as usize,
            batches_processed: self.batches_processed.load(Ordering::Relaxed) as usize,
            cache_stats: CacheStats::default(),
            node_stats: Vec::new(),
        }
    }
}

impl Default for ExecutionStatsCollector {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// Execution Context
// ============================================================================

/// Context for a single query execution.
///
/// Tracks execution state including cancellation, timeout, and statistics.
#[derive(Debug)]
pub struct ExecutionContext {
    /// Unique execution ID.
    pub execution_id: ExecutionId,

    /// Snapshot version for this execution.
    pub snapshot_version: u64,

    /// Transaction ID (if executing within a transaction).
    pub transaction_id: Option<TransactionId>,

    /// Query options.
    pub options: QueryOptions,

    /// Cancellation flag.
    cancelled: AtomicBool,

    /// Start timestamp.
    pub start_time: Instant,

    /// Deadline (if timeout set).
    pub deadline: Option<Instant>,

    /// Statistics collector.
    stats: ExecutionStatsCollector,
}

impl ExecutionContext {
    /// Create a new execution context.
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

    /// Set a transaction ID.
    pub fn with_transaction(mut self, tx_id: TransactionId) -> Self {
        self.transaction_id = Some(tx_id);
        self
    }

    /// Check if execution should stop (cancelled or timed out).
    pub fn should_stop(&self) -> bool {
        self.is_cancelled() || self.is_timed_out()
    }

    /// Check if execution was cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Check if execution timed out.
    pub fn is_timed_out(&self) -> bool {
        self.deadline.is_some_and(|d| Instant::now() > d)
    }

    /// Cancel the execution.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    /// Get elapsed time since start.
    pub fn elapsed(&self) -> Duration {
        self.start_time.elapsed()
    }

    /// Get remaining time before deadline.
    pub fn remaining(&self) -> Option<Duration> {
        self.deadline.map(|d| d.saturating_duration_since(Instant::now()))
    }

    /// Get the stats collector.
    pub fn stats(&self) -> &ExecutionStatsCollector {
        &self.stats
    }

    /// Convert to execution stats.
    pub fn to_execution_stats(&self) -> ExecutionStats {
        self.stats.to_stats(self.elapsed())
    }
}

// ============================================================================
// Snapshot Manager
// ============================================================================

/// Interface for snapshot management.
///
/// Provides snapshot acquisition and release for consistent query reads.
pub trait SnapshotManager: Send + Sync {
    /// Get the current latest version.
    fn current_version(&self) -> u64;

    /// Acquire a snapshot at a specific version.
    fn acquire_snapshot(&self, version: u64) -> QueryResult<SnapshotHandle>;

    /// Acquire the latest snapshot.
    fn acquire_latest(&self) -> QueryResult<SnapshotHandle>;

    /// Get snapshot version for a specific timestamp.
    fn snapshot_at_timestamp(&self, timestamp: SystemTime) -> QueryResult<u64>;
}

/// Handle to an acquired snapshot.
///
/// Keeps the snapshot alive while the handle exists. The snapshot is
/// released when the handle is dropped.
pub struct SnapshotHandle {
    /// Snapshot version.
    version: u64,

    /// Optional release function called on drop.
    release_fn: Option<Box<dyn FnOnce() + Send>>,
}

impl SnapshotHandle {
    /// Create a new snapshot handle.
    pub fn new(version: u64) -> Self {
        Self {
            version,
            release_fn: None,
        }
    }

    /// Create a snapshot handle with a release function.
    pub fn with_release<F>(version: u64, release_fn: F) -> Self
    where
        F: FnOnce() + Send + 'static,
    {
        Self {
            version,
            release_fn: Some(Box::new(release_fn)),
        }
    }

    /// Get the snapshot version.
    pub fn version(&self) -> u64 {
        self.version
    }
}

impl Drop for SnapshotHandle {
    fn drop(&mut self) {
        if let Some(release) = self.release_fn.take() {
            release();
        }
    }
}

impl std::fmt::Debug for SnapshotHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnapshotHandle")
            .field("version", &self.version)
            .field("has_release", &self.release_fn.is_some())
            .finish()
    }
}

// ============================================================================
// Execution Limits
// ============================================================================

/// Resource limits for query execution.
#[derive(Debug, Clone)]
pub struct ExecutionLimits {
    /// Maximum concurrent queries.
    pub max_concurrent: usize,

    /// Maximum memory per query in bytes.
    pub max_memory_bytes: usize,

    /// Default timeout for queries.
    pub default_timeout: Duration,

    /// Maximum result size (number of entities).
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

impl ExecutionLimits {
    /// Create new limits with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set maximum concurrent queries.
    pub fn with_max_concurrent(mut self, max: usize) -> Self {
        self.max_concurrent = max;
        self
    }

    /// Set maximum memory per query.
    pub fn with_max_memory(mut self, bytes: usize) -> Self {
        self.max_memory_bytes = bytes;
        self
    }

    /// Set default timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.default_timeout = timeout;
        self
    }

    /// Set maximum result size.
    pub fn with_max_result_size(mut self, size: usize) -> Self {
        self.max_result_size = size;
        self
    }
}

// ============================================================================
// Execution Status
// ============================================================================

/// Status of an active query execution.
#[derive(Debug, Clone)]
pub struct ExecutionStatus {
    /// Execution ID.
    pub execution_id: ExecutionId,

    /// Time elapsed since start.
    pub elapsed: Duration,

    /// Time remaining before timeout.
    pub remaining: Option<Duration>,

    /// Snapshot version being used.
    pub snapshot_version: u64,

    /// Whether execution has been cancelled or timed out.
    pub is_stopped: bool,

    /// Current statistics.
    pub stats: ExecutionStats,
}

// ============================================================================
// Execution Plan (simplified for this implementation)
// ============================================================================

/// Execution plan types for the executor factory.
#[derive(Debug, Clone)]
pub enum ExecutionPlan {
    /// Scan specific entity IDs.
    IdScan {
        /// Entity IDs to scan.
        entity_ids: Vec<Uuid>,
    },

    /// Union of multiple plans.
    Union(Vec<ExecutionPlan>),

    /// Intersection of multiple plans.
    Intersect(Vec<ExecutionPlan>),

    /// Filter with a predicate.
    Filter {
        /// Source plan.
        source: Box<ExecutionPlan>,
        /// Filter predicate (placeholder for actual predicate type).
        predicate: String,
    },

    /// Empty plan (returns no results).
    Empty,
}

impl ExecutionPlan {
    /// Create an ID scan plan.
    pub fn id_scan(ids: Vec<Uuid>) -> Self {
        Self::IdScan { entity_ids: ids }
    }

    /// Create a union plan.
    pub fn union(plans: Vec<ExecutionPlan>) -> Self {
        Self::Union(plans)
    }

    /// Create an intersect plan.
    pub fn intersect(plans: Vec<ExecutionPlan>) -> Self {
        Self::Intersect(plans)
    }

    /// Create an empty plan.
    pub fn empty() -> Self {
        Self::Empty
    }
}

// ============================================================================
// Executor Factory
// ============================================================================

/// Factory for building executor trees from execution plans.
pub struct ExecutorFactory {
    /// Default batch size for executors.
    batch_size: usize,
}

impl ExecutorFactory {
    /// Create a new executor factory.
    pub fn new() -> Self {
        Self { batch_size: 1000 }
    }

    /// Create with a specific batch size.
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size;
        self
    }

    /// Build an executor tree from an execution plan.
    pub fn build(
        &self,
        plan: &ExecutionPlan,
        _snapshot_version: u64,
    ) -> QueryResult<Box<dyn PlanExecutor>> {
        match plan {
            ExecutionPlan::IdScan { entity_ids } => {
                Ok(Box::new(VecExecutor::new(entity_ids.clone(), self.batch_size)))
            }

            ExecutionPlan::Union(plans) => {
                if plans.is_empty() {
                    return Ok(Box::new(VecExecutor::new(vec![], self.batch_size)));
                }

                let executors: QueryResult<Vec<_>> = plans
                    .iter()
                    .map(|p| self.build(p, _snapshot_version))
                    .collect();

                Ok(Box::new(UnionExecutor::new(executors?)))
            }

            ExecutionPlan::Intersect(plans) => {
                if plans.is_empty() {
                    return Ok(Box::new(VecExecutor::new(vec![], self.batch_size)));
                }

                let executors: QueryResult<Vec<_>> = plans
                    .iter()
                    .map(|p| self.build(p, _snapshot_version))
                    .collect();

                let mut builder = IntersectBuilder::new();
                for executor in executors? {
                    builder = builder.add_input(executor);
                }
                Ok(builder.build()?)
            }

            ExecutionPlan::Filter { source, predicate: _ } => {
                // For now, just pass through source (actual filtering would need ComponentFilterExecutor)
                self.build(source, _snapshot_version)
            }

            ExecutionPlan::Empty => {
                Ok(Box::new(VecExecutor::new(vec![], self.batch_size)))
            }
        }
    }
}

impl Default for ExecutorFactory {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// Query Execution Manager
// ============================================================================

/// Manages query execution lifecycle with snapshot consistency.
///
/// Coordinates between the query planner and executors, ensures consistent
/// reads across query duration, and handles execution monitoring and cancellation.
pub struct QueryExecutionManager {
    /// Snapshot manager for MVCC reads.
    snapshot_manager: Arc<dyn SnapshotManager>,

    /// Component data source for loading entity data.
    component_source: Arc<dyn ComponentDataSource>,

    /// Executor factory.
    executor_factory: ExecutorFactory,

    /// Active executions.
    active_executions: std::sync::RwLock<HashMap<ExecutionId, Arc<ExecutionContext>>>,

    /// Next execution ID.
    next_execution_id: AtomicU64,

    /// Resource limits.
    limits: ExecutionLimits,
}

impl QueryExecutionManager {
    /// Create a new query execution manager.
    pub fn new(
        snapshot_manager: Arc<dyn SnapshotManager>,
        component_source: Arc<dyn ComponentDataSource>,
    ) -> Self {
        Self {
            snapshot_manager,
            component_source,
            executor_factory: ExecutorFactory::new(),
            active_executions: std::sync::RwLock::new(HashMap::new()),
            next_execution_id: AtomicU64::new(1),
            limits: ExecutionLimits::default(),
        }
    }

    /// Set resource limits.
    pub fn with_limits(mut self, limits: ExecutionLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Set executor factory.
    pub fn with_executor_factory(mut self, factory: ExecutorFactory) -> Self {
        self.executor_factory = factory;
        self
    }

    /// Get the resource limits.
    pub fn limits(&self) -> &ExecutionLimits {
        &self.limits
    }

    /// Execute a query plan and return all results.
    pub fn execute(
        &self,
        plan: &ExecutionPlan,
        options: QueryOptions,
    ) -> QueryResult<Vec<EntityQueryResult>> {
        // Check concurrent execution limit
        {
            let active = self.active_executions.read().unwrap();
            if active.len() >= self.limits.max_concurrent {
                return Err(QueryError::ResourceExhausted(
                    "Too many concurrent queries".into(),
                ));
            }
        }

        // Determine snapshot version
        let snapshot_version = options
            .snapshot_version
            .unwrap_or_else(|| self.snapshot_manager.current_version());

        // Acquire snapshot
        let _snapshot = self.snapshot_manager.acquire_snapshot(snapshot_version)?;

        // Create execution context
        let execution_id = ExecutionId(self.next_execution_id.fetch_add(1, Ordering::SeqCst));
        let context = Arc::new(ExecutionContext::new(execution_id, snapshot_version, options.clone()));

        // Register execution
        {
            let mut active = self.active_executions.write().unwrap();
            active.insert(execution_id, context.clone());
        }

        // Execute with cleanup on completion
        let result = self.execute_with_context(plan, &context);

        // Cleanup
        {
            let mut active = self.active_executions.write().unwrap();
            active.remove(&execution_id);
        }

        result
    }

    fn execute_with_context(
        &self,
        plan: &ExecutionPlan,
        context: &ExecutionContext,
    ) -> QueryResult<Vec<EntityQueryResult>> {
        // Build executor tree
        let mut executor = self.executor_factory.build(plan, context.snapshot_version)?;

        // Execute
        let mut results = Vec::new();
        let mut skipped = 0;

        while let Some(batch) = executor.next_batch()? {
            context.stats().record_batch();
            context.stats().record_scan(batch.len() as u64);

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
                    if results.len() >= limit {
                        return Ok(results);
                    }
                }

                // Check result size limit
                if results.len() >= self.limits.max_result_size {
                    return Err(QueryError::ResourceExhausted(
                        "Result size limit exceeded".into(),
                    ));
                }

                // Load entity result
                let result = self.load_entity_result(entity_id, context)?;
                results.push(result);
                context.stats().record_match(1);
            }

            // Check memory usage (rough estimate)
            let estimated_memory = results.len() * std::mem::size_of::<EntityQueryResult>();
            if estimated_memory > self.limits.max_memory_bytes {
                return Err(QueryError::ResourceExhausted(
                    "Query exceeded memory limit".into(),
                ));
            }
        }

        Ok(results)
    }

    fn load_entity_result(
        &self,
        entity_id: Uuid,
        context: &ExecutionContext,
    ) -> QueryResult<EntityQueryResult> {
        context.stats().record_component_load(1);

        // Load components from component source
        let components = self
            .component_source
            .get_all_components(entity_id, context.snapshot_version)?;

        // Load metadata
        let metadata = self
            .component_source
            .get_metadata(entity_id, context.snapshot_version)?;

        // Convert to EntityQueryResult
        let mut result = EntityQueryResult::new(entity_id);
        for (key, value) in components {
            result.components.insert(key, value.into_inner());
        }
        if let Some(meta) = metadata {
            result.metadata = Some(meta);
        }

        Ok(result)
    }

    /// Execute with streaming results.
    pub fn execute_streaming(
        &self,
        plan: &ExecutionPlan,
        options: QueryOptions,
    ) -> QueryResult<Box<dyn ResultStream>> {
        let snapshot_version = options
            .snapshot_version
            .unwrap_or_else(|| self.snapshot_manager.current_version());

        let _snapshot = self.snapshot_manager.acquire_snapshot(snapshot_version)?;

        let executor = self.executor_factory.build(plan, snapshot_version)?;

        let stream = ResultStreamBuilder::new(self.component_source.clone())
            .executor(executor)
            .snapshot(snapshot_version)
            .batch_size(options.batch_size)
            .build()?;

        Ok(Box::new(stream))
    }

    /// Count matching entities without loading data.
    pub fn count(&self, plan: &ExecutionPlan, options: QueryOptions) -> QueryResult<usize> {
        let snapshot_version = options
            .snapshot_version
            .unwrap_or_else(|| self.snapshot_manager.current_version());

        let _snapshot = self.snapshot_manager.acquire_snapshot(snapshot_version)?;

        let mut executor = self.executor_factory.build(plan, snapshot_version)?;
        let mut count = 0;
        let start = Instant::now();

        while let Some(batch) = executor.next_batch()? {
            count += batch.len();

            // Check timeout
            if let Some(timeout) = options.timeout {
                if start.elapsed() > timeout {
                    return Err(QueryError::Timeout(timeout));
                }
            }
        }

        Ok(count)
    }

    /// Check if any entities match.
    pub fn exists(&self, plan: &ExecutionPlan, options: QueryOptions) -> QueryResult<bool> {
        let snapshot_version = options
            .snapshot_version
            .unwrap_or_else(|| self.snapshot_manager.current_version());

        let _snapshot = self.snapshot_manager.acquire_snapshot(snapshot_version)?;

        let mut executor = self.executor_factory.build(plan, snapshot_version)?;

        // Just need one result
        Ok(executor.next_batch()?.is_some_and(|b| !b.is_empty()))
    }

    /// Cancel an active execution.
    pub fn cancel(&self, execution_id: ExecutionId) -> bool {
        let active = self.active_executions.read().unwrap();
        if let Some(context) = active.get(&execution_id) {
            context.cancel();
            true
        } else {
            false
        }
    }

    /// Get the number of active executions.
    pub fn active_count(&self) -> usize {
        let active = self.active_executions.read().unwrap();
        active.len()
    }

    /// Get status of an active execution.
    pub fn get_status(&self, execution_id: ExecutionId) -> Option<ExecutionStatus> {
        let active = self.active_executions.read().unwrap();
        active.get(&execution_id).map(|ctx| ExecutionStatus {
            execution_id,
            elapsed: ctx.elapsed(),
            remaining: ctx.remaining(),
            snapshot_version: ctx.snapshot_version,
            is_stopped: ctx.should_stop(),
            stats: ctx.to_execution_stats(),
        })
    }

    /// Get all active execution IDs.
    pub fn active_executions(&self) -> Vec<ExecutionId> {
        let active = self.active_executions.read().unwrap();
        active.keys().copied().collect()
    }

    /// Get current snapshot version.
    pub fn current_version(&self) -> u64 {
        self.snapshot_manager.current_version()
    }
}

// ============================================================================
// Mock Snapshot Manager for Testing
// ============================================================================

/// Mock snapshot manager for testing.
#[derive(Debug)]
pub struct MockSnapshotManager {
    /// Current version.
    current: AtomicU64,
}

impl MockSnapshotManager {
    /// Create a new mock snapshot manager.
    pub fn new(initial_version: u64) -> Self {
        Self {
            current: AtomicU64::new(initial_version),
        }
    }

    /// Advance to a new version.
    pub fn advance(&self) -> u64 {
        self.current.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Set the current version.
    pub fn set_version(&self, version: u64) {
        self.current.store(version, Ordering::SeqCst);
    }
}

impl Default for MockSnapshotManager {
    fn default() -> Self {
        Self::new(1)
    }
}

impl SnapshotManager for MockSnapshotManager {
    fn current_version(&self) -> u64 {
        self.current.load(Ordering::SeqCst)
    }

    fn acquire_snapshot(&self, version: u64) -> QueryResult<SnapshotHandle> {
        let current = self.current_version();
        if version > current {
            return Err(QueryError::SnapshotNotFound(version));
        }
        Ok(SnapshotHandle::new(version))
    }

    fn acquire_latest(&self) -> QueryResult<SnapshotHandle> {
        let version = self.current_version();
        Ok(SnapshotHandle::new(version))
    }

    fn snapshot_at_timestamp(&self, _timestamp: SystemTime) -> QueryResult<u64> {
        // For mock, just return current version
        Ok(self.current_version())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::component_filter::Value;
    use crate::executor::stream::MockComponentSource;

    // ========================================================================
    // ExecutionId Tests
    // ========================================================================

    #[test]
    fn test_execution_id_new() {
        let id = ExecutionId::new(42);
        assert_eq!(id.as_u64(), 42);
    }

    #[test]
    fn test_execution_id_display() {
        let id = ExecutionId(123);
        assert_eq!(format!("{}", id), "exec-123");
    }

    #[test]
    fn test_execution_id_eq() {
        let id1 = ExecutionId(1);
        let id2 = ExecutionId(1);
        let id3 = ExecutionId(2);
        assert_eq!(id1, id2);
        assert_ne!(id1, id3);
    }

    #[test]
    fn test_execution_id_hash() {
        use std::collections::HashSet;
        let mut set = HashSet::new();
        set.insert(ExecutionId(1));
        set.insert(ExecutionId(2));
        set.insert(ExecutionId(1)); // Duplicate
        assert_eq!(set.len(), 2);
    }

    // ========================================================================
    // TransactionId Tests
    // ========================================================================

    #[test]
    fn test_transaction_id() {
        let id = TransactionId::new(100);
        assert_eq!(id.as_u64(), 100);
    }

    // ========================================================================
    // ExecutionStatsCollector Tests
    // ========================================================================

    #[test]
    fn test_execution_stats_collector_new() {
        let stats = ExecutionStatsCollector::new();
        assert_eq!(stats.entities_scanned(), 0);
        assert_eq!(stats.entities_matched(), 0);
        assert_eq!(stats.index_lookups(), 0);
        assert_eq!(stats.component_loads(), 0);
        assert_eq!(stats.batches_processed(), 0);
    }

    #[test]
    fn test_execution_stats_collector_record() {
        let stats = ExecutionStatsCollector::new();

        stats.record_scan(100);
        assert_eq!(stats.entities_scanned(), 100);

        stats.record_scan(50);
        assert_eq!(stats.entities_scanned(), 150);

        stats.record_match(25);
        assert_eq!(stats.entities_matched(), 25);

        stats.record_index_lookup();
        stats.record_index_lookup();
        assert_eq!(stats.index_lookups(), 2);

        stats.record_component_load(10);
        assert_eq!(stats.component_loads(), 10);

        stats.record_batch();
        stats.record_batch();
        assert_eq!(stats.batches_processed(), 2);
    }

    #[test]
    fn test_execution_stats_collector_to_stats() {
        let collector = ExecutionStatsCollector::new();
        collector.record_scan(100);
        collector.record_match(50);
        collector.record_index_lookup();
        collector.record_batch();

        let stats = collector.to_stats(Duration::from_millis(100));
        assert_eq!(stats.entities_scanned, 100);
        assert_eq!(stats.entities_matched, 50);
        assert_eq!(stats.index_lookups, 1);
        assert_eq!(stats.batches_processed, 1);
        assert_eq!(stats.execution_time, Duration::from_millis(100));
    }

    // ========================================================================
    // ExecutionContext Tests
    // ========================================================================

    #[test]
    fn test_execution_context_new() {
        let ctx = ExecutionContext::new(
            ExecutionId(1),
            100,
            QueryOptions::default(),
        );

        assert_eq!(ctx.execution_id, ExecutionId(1));
        assert_eq!(ctx.snapshot_version, 100);
        assert!(ctx.transaction_id.is_none());
        assert!(!ctx.is_cancelled());
        assert!(!ctx.should_stop());
    }

    #[test]
    fn test_execution_context_with_transaction() {
        let ctx = ExecutionContext::new(
            ExecutionId(1),
            100,
            QueryOptions::default(),
        )
        .with_transaction(TransactionId(42));

        assert_eq!(ctx.transaction_id, Some(TransactionId(42)));
    }

    #[test]
    fn test_execution_context_cancel() {
        let ctx = ExecutionContext::new(
            ExecutionId(1),
            100,
            QueryOptions::default(),
        );

        assert!(!ctx.is_cancelled());
        assert!(!ctx.should_stop());

        ctx.cancel();

        assert!(ctx.is_cancelled());
        assert!(ctx.should_stop());
    }

    #[test]
    fn test_execution_context_timeout() {
        let options = QueryOptions::default().with_timeout(Duration::from_millis(1));
        let ctx = ExecutionContext::new(ExecutionId(1), 100, options);

        assert!(!ctx.is_timed_out());

        // Wait for timeout
        std::thread::sleep(Duration::from_millis(10));

        assert!(ctx.is_timed_out());
        assert!(ctx.should_stop());
    }

    #[test]
    fn test_execution_context_elapsed() {
        let ctx = ExecutionContext::new(
            ExecutionId(1),
            100,
            QueryOptions::default(),
        );

        std::thread::sleep(Duration::from_millis(10));
        let elapsed = ctx.elapsed();
        assert!(elapsed >= Duration::from_millis(10));
    }

    #[test]
    fn test_execution_context_remaining() {
        let options = QueryOptions::default().with_timeout(Duration::from_secs(60));
        let ctx = ExecutionContext::new(ExecutionId(1), 100, options);

        let remaining = ctx.remaining();
        assert!(remaining.is_some());
        assert!(remaining.unwrap() <= Duration::from_secs(60));
    }

    #[test]
    fn test_execution_context_no_timeout() {
        let options = QueryOptions::default().without_timeout();
        let ctx = ExecutionContext::new(ExecutionId(1), 100, options);

        assert!(ctx.deadline.is_none());
        assert!(ctx.remaining().is_none());
        assert!(!ctx.is_timed_out());
    }

    // ========================================================================
    // SnapshotHandle Tests
    // ========================================================================

    #[test]
    fn test_snapshot_handle_new() {
        let handle = SnapshotHandle::new(42);
        assert_eq!(handle.version(), 42);
    }

    #[test]
    fn test_snapshot_handle_with_release() {
        use std::sync::atomic::AtomicBool;

        let released = Arc::new(AtomicBool::new(false));
        let released_clone = released.clone();

        {
            let _handle = SnapshotHandle::with_release(42, move || {
                released_clone.store(true, Ordering::SeqCst);
            });
            assert!(!released.load(Ordering::SeqCst));
        }

        assert!(released.load(Ordering::SeqCst));
    }

    #[test]
    fn test_snapshot_handle_debug() {
        let handle = SnapshotHandle::new(42);
        let debug = format!("{:?}", handle);
        assert!(debug.contains("42"));
        assert!(debug.contains("false")); // has_release
    }

    // ========================================================================
    // ExecutionLimits Tests
    // ========================================================================

    #[test]
    fn test_execution_limits_default() {
        let limits = ExecutionLimits::default();
        assert_eq!(limits.max_concurrent, 100);
        assert_eq!(limits.max_memory_bytes, 1024 * 1024 * 1024);
        assert_eq!(limits.default_timeout, Duration::from_secs(60));
        assert_eq!(limits.max_result_size, 1_000_000);
    }

    #[test]
    fn test_execution_limits_builder() {
        let limits = ExecutionLimits::new()
            .with_max_concurrent(50)
            .with_max_memory(512 * 1024 * 1024)
            .with_timeout(Duration::from_secs(30))
            .with_max_result_size(10_000);

        assert_eq!(limits.max_concurrent, 50);
        assert_eq!(limits.max_memory_bytes, 512 * 1024 * 1024);
        assert_eq!(limits.default_timeout, Duration::from_secs(30));
        assert_eq!(limits.max_result_size, 10_000);
    }

    // ========================================================================
    // MockSnapshotManager Tests
    // ========================================================================

    #[test]
    fn test_mock_snapshot_manager_new() {
        let mgr = MockSnapshotManager::new(10);
        assert_eq!(mgr.current_version(), 10);
    }

    #[test]
    fn test_mock_snapshot_manager_default() {
        let mgr = MockSnapshotManager::default();
        assert_eq!(mgr.current_version(), 1);
    }

    #[test]
    fn test_mock_snapshot_manager_advance() {
        let mgr = MockSnapshotManager::new(1);
        assert_eq!(mgr.current_version(), 1);

        let v2 = mgr.advance();
        assert_eq!(v2, 2);
        assert_eq!(mgr.current_version(), 2);

        let v3 = mgr.advance();
        assert_eq!(v3, 3);
    }

    #[test]
    fn test_mock_snapshot_manager_set_version() {
        let mgr = MockSnapshotManager::new(1);
        mgr.set_version(100);
        assert_eq!(mgr.current_version(), 100);
    }

    #[test]
    fn test_mock_snapshot_manager_acquire() {
        let mgr = MockSnapshotManager::new(10);

        // Acquire current version
        let handle = mgr.acquire_snapshot(10).unwrap();
        assert_eq!(handle.version(), 10);

        // Acquire older version
        let handle = mgr.acquire_snapshot(5).unwrap();
        assert_eq!(handle.version(), 5);

        // Acquire future version fails
        let result = mgr.acquire_snapshot(100);
        assert!(result.is_err());
    }

    #[test]
    fn test_mock_snapshot_manager_acquire_latest() {
        let mgr = MockSnapshotManager::new(42);
        let handle = mgr.acquire_latest().unwrap();
        assert_eq!(handle.version(), 42);
    }

    #[test]
    fn test_mock_snapshot_manager_timestamp() {
        let mgr = MockSnapshotManager::new(10);
        let version = mgr.snapshot_at_timestamp(SystemTime::now()).unwrap();
        assert_eq!(version, 10);
    }

    // ========================================================================
    // ExecutionPlan Tests
    // ========================================================================

    #[test]
    fn test_execution_plan_id_scan() {
        let ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        let plan = ExecutionPlan::id_scan(ids.clone());

        match plan {
            ExecutionPlan::IdScan { entity_ids } => {
                assert_eq!(entity_ids.len(), 2);
            }
            _ => panic!("Expected IdScan"),
        }
    }

    #[test]
    fn test_execution_plan_union() {
        let plan = ExecutionPlan::union(vec![
            ExecutionPlan::id_scan(vec![Uuid::new_v4()]),
            ExecutionPlan::id_scan(vec![Uuid::new_v4()]),
        ]);

        match plan {
            ExecutionPlan::Union(plans) => {
                assert_eq!(plans.len(), 2);
            }
            _ => panic!("Expected Union"),
        }
    }

    #[test]
    fn test_execution_plan_empty() {
        let plan = ExecutionPlan::empty();
        assert!(matches!(plan, ExecutionPlan::Empty));
    }

    // ========================================================================
    // ExecutorFactory Tests
    // ========================================================================

    #[test]
    fn test_executor_factory_new() {
        let factory = ExecutorFactory::new();
        assert_eq!(factory.batch_size, 1000);
    }

    #[test]
    fn test_executor_factory_with_batch_size() {
        let factory = ExecutorFactory::new().with_batch_size(500);
        assert_eq!(factory.batch_size, 500);
    }

    #[test]
    fn test_executor_factory_build_id_scan() {
        let factory = ExecutorFactory::new();
        let ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        let plan = ExecutionPlan::id_scan(ids.clone());

        let mut executor = factory.build(&plan, 1).unwrap();
        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 2);
    }

    #[test]
    fn test_executor_factory_build_empty() {
        let factory = ExecutorFactory::new();
        let plan = ExecutionPlan::empty();

        let mut executor = factory.build(&plan, 1).unwrap();
        let batch = executor.next_batch().unwrap();
        assert!(batch.is_none() || batch.unwrap().is_empty());
    }

    #[test]
    fn test_executor_factory_build_union() {
        let factory = ExecutorFactory::new();
        let id1 = Uuid::new_v4();
        let id2 = Uuid::new_v4();

        let plan = ExecutionPlan::union(vec![
            ExecutionPlan::id_scan(vec![id1]),
            ExecutionPlan::id_scan(vec![id2]),
        ]);

        let mut executor = factory.build(&plan, 1).unwrap();
        let mut results = Vec::new();

        while let Some(batch) = executor.next_batch().unwrap() {
            results.extend(batch.entity_ids);
        }

        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_executor_factory_build_intersect() {
        let factory = ExecutorFactory::new();
        let id1 = Uuid::new_v4();

        let plan = ExecutionPlan::intersect(vec![
            ExecutionPlan::id_scan(vec![id1]),
            ExecutionPlan::id_scan(vec![id1]),
        ]);

        let mut executor = factory.build(&plan, 1).unwrap();
        let mut results = Vec::new();

        while let Some(batch) = executor.next_batch().unwrap() {
            results.extend(batch.entity_ids);
        }

        // Should have id1 as it's in both
        assert_eq!(results.len(), 1);
        assert_eq!(results[0], id1);
    }

    // ========================================================================
    // QueryExecutionManager Tests
    // ========================================================================

    fn make_test_manager() -> QueryExecutionManager {
        let snapshot_mgr = Arc::new(MockSnapshotManager::new(1));
        let component_source = Arc::new(MockComponentSource::new());
        QueryExecutionManager::new(snapshot_mgr, component_source)
    }

    fn make_test_manager_with_data(ids: &[Uuid]) -> QueryExecutionManager {
        let snapshot_mgr = Arc::new(MockSnapshotManager::new(1));
        let mut source = MockComponentSource::new();

        for &id in ids {
            let mut components = HashMap::new();
            components.insert("TestComponent".to_string(), Value::int(42));
            source.add_all_components(id, components);
        }

        let component_source = Arc::new(source);
        QueryExecutionManager::new(snapshot_mgr, component_source)
    }

    #[test]
    fn test_query_execution_manager_new() {
        let manager = make_test_manager();
        assert_eq!(manager.active_count(), 0);
        assert_eq!(manager.current_version(), 1);
    }

    #[test]
    fn test_query_execution_manager_with_limits() {
        let limits = ExecutionLimits::new().with_max_concurrent(10);
        let manager = make_test_manager().with_limits(limits);
        assert_eq!(manager.limits().max_concurrent, 10);
    }

    #[test]
    fn test_query_execution_manager_execute_empty() {
        let manager = make_test_manager();
        let plan = ExecutionPlan::empty();
        let results = manager.execute(&plan, QueryOptions::default()).unwrap();
        assert!(results.is_empty());
    }

    #[test]
    fn test_query_execution_manager_execute_id_scan() {
        let ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        let manager = make_test_manager_with_data(&ids);
        let plan = ExecutionPlan::id_scan(ids.clone());

        let results = manager.execute(&plan, QueryOptions::default()).unwrap();
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_query_execution_manager_execute_with_limit() {
        let ids: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
        let manager = make_test_manager_with_data(&ids);
        let plan = ExecutionPlan::id_scan(ids);

        let options = QueryOptions::default().with_limit(5);
        let results = manager.execute(&plan, options).unwrap();
        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_query_execution_manager_execute_with_offset() {
        let ids: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
        let manager = make_test_manager_with_data(&ids);
        let plan = ExecutionPlan::id_scan(ids);

        let options = QueryOptions::default().with_offset(3);
        let results = manager.execute(&plan, options).unwrap();
        assert_eq!(results.len(), 7);
    }

    #[test]
    fn test_query_execution_manager_execute_with_limit_and_offset() {
        let ids: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
        let manager = make_test_manager_with_data(&ids);
        let plan = ExecutionPlan::id_scan(ids);

        let options = QueryOptions::default().with_offset(2).with_limit(3);
        let results = manager.execute(&plan, options).unwrap();
        assert_eq!(results.len(), 3);
    }

    #[test]
    fn test_query_execution_manager_count() {
        let ids: Vec<Uuid> = (0..15).map(|_| Uuid::new_v4()).collect();
        let manager = make_test_manager_with_data(&ids);
        let plan = ExecutionPlan::id_scan(ids);

        let count = manager.count(&plan, QueryOptions::default()).unwrap();
        assert_eq!(count, 15);
    }

    #[test]
    fn test_query_execution_manager_exists_true() {
        let ids = vec![Uuid::new_v4()];
        let manager = make_test_manager_with_data(&ids);
        let plan = ExecutionPlan::id_scan(ids);

        let exists = manager.exists(&plan, QueryOptions::default()).unwrap();
        assert!(exists);
    }

    #[test]
    fn test_query_execution_manager_exists_false() {
        let manager = make_test_manager();
        let plan = ExecutionPlan::empty();

        let exists = manager.exists(&plan, QueryOptions::default()).unwrap();
        assert!(!exists);
    }

    #[test]
    fn test_query_execution_manager_active_executions() {
        let manager = make_test_manager();
        assert_eq!(manager.active_count(), 0);
        assert!(manager.active_executions().is_empty());
    }

    #[test]
    fn test_query_execution_manager_cancel_nonexistent() {
        let manager = make_test_manager();
        let cancelled = manager.cancel(ExecutionId(999));
        assert!(!cancelled);
    }

    #[test]
    fn test_query_execution_manager_get_status_nonexistent() {
        let manager = make_test_manager();
        let status = manager.get_status(ExecutionId(999));
        assert!(status.is_none());
    }

    #[test]
    fn test_query_execution_manager_execute_streaming() {
        let ids = vec![Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        let manager = make_test_manager_with_data(&ids);
        let plan = ExecutionPlan::id_scan(ids);

        let mut stream = manager
            .execute_streaming(&plan, QueryOptions::default())
            .unwrap();

        let mut count = 0;
        while let Some(batch) = stream.next_batch().unwrap() {
            count += batch.len();
        }
        assert_eq!(count, 3);
    }

    #[test]
    fn test_query_execution_manager_result_size_limit() {
        let ids: Vec<Uuid> = (0..100).map(|_| Uuid::new_v4()).collect();
        let manager = make_test_manager_with_data(&ids)
            .with_limits(ExecutionLimits::new().with_max_result_size(10));
        let plan = ExecutionPlan::id_scan(ids);

        let result = manager.execute(&plan, QueryOptions::default());
        assert!(result.is_err());
        assert!(matches!(result, Err(QueryError::ResourceExhausted(_))));
    }

    #[test]
    fn test_query_execution_manager_snapshot_version() {
        let snapshot_mgr = Arc::new(MockSnapshotManager::new(42));
        let component_source = Arc::new(MockComponentSource::new());
        let manager = QueryExecutionManager::new(snapshot_mgr, component_source);

        assert_eq!(manager.current_version(), 42);
    }

    #[test]
    fn test_query_execution_manager_with_snapshot_option() {
        let ids = vec![Uuid::new_v4()];
        let manager = make_test_manager_with_data(&ids);
        let plan = ExecutionPlan::id_scan(ids);

        // Execute with explicit snapshot version
        let options = QueryOptions::default().with_snapshot(1);
        let results = manager.execute(&plan, options).unwrap();
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_query_execution_manager_snapshot_not_found() {
        let manager = make_test_manager();
        let plan = ExecutionPlan::empty();

        // Try to use a future snapshot version
        let options = QueryOptions::default().with_snapshot(999);
        let result = manager.execute(&plan, options);

        assert!(result.is_err());
        assert!(matches!(result, Err(QueryError::SnapshotNotFound(999))));
    }
}
