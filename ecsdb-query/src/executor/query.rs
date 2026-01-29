//! Query executor trait and core types.
//!
//! This module defines the primary interface for executing queries against
//! the ECS database, including configuration options, result types, and
//! execution statistics.
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::executor::{QueryExecutor, QueryOptions, QueryResult};
//! use ecsdb_query::plan::PlanSet;
//!
//! let executor: Box<dyn QueryExecutor> = /* ... */;
//! let plan = PlanSet::Base;
//! let options = QueryOptions::default();
//!
//! let result = executor.execute(&plan, &options)?;
//! println!("Found {} entities", result.entities.len());
//! ```

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use thiserror::Error;
use uuid::Uuid;

use crate::plan::PlanSet;

use super::stream::ResultStream;

/// Errors that can occur during query execution.
#[derive(Debug, Error)]
pub enum QueryError {
    /// Query execution timed out.
    #[error("query execution timeout after {0:?}")]
    Timeout(Duration),

    /// Query was cancelled.
    #[error("query cancelled")]
    Cancelled,

    /// Invalid query plan.
    #[error("invalid query plan: {0}")]
    InvalidPlan(String),

    /// Component type not found.
    #[error("component type not found: {0}")]
    ComponentNotFound(String),

    /// Required index not available.
    #[error("index not available for query")]
    IndexNotAvailable,

    /// Snapshot version not found.
    #[error("snapshot version {0} not available")]
    SnapshotNotFound(u64),

    /// Storage error.
    #[error("storage error: {0}")]
    StorageError(String),

    /// Internal execution error.
    #[error("internal error: {0}")]
    Internal(String),

    /// Resource limit exceeded.
    #[error("resource exhausted: {0}")]
    ResourceExhausted(String),
}

/// Result type for query operations.
pub type QueryResult<T> = Result<T, QueryError>;

/// Read consistency level for queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConsistencyLevel {
    /// Read from the latest committed snapshot.
    #[default]
    Snapshot,
    /// Read uncommitted changes (for same-transaction reads).
    ReadUncommitted,
    /// Ensure linearizable reads.
    Linearizable,
}

impl fmt::Display for ConsistencyLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConsistencyLevel::Snapshot => write!(f, "snapshot"),
            ConsistencyLevel::ReadUncommitted => write!(f, "read_uncommitted"),
            ConsistencyLevel::Linearizable => write!(f, "linearizable"),
        }
    }
}

/// Options for configuring query execution.
#[derive(Debug, Clone)]
pub struct QueryOptions {
    /// Maximum number of results to return (None = unlimited).
    pub limit: Option<usize>,

    /// Number of results to skip before returning.
    pub offset: usize,

    /// Maximum execution time before timeout.
    pub timeout: Option<Duration>,

    /// Enable query result caching.
    pub enable_cache: bool,

    /// Batch size for vectorized execution.
    pub batch_size: usize,

    /// Whether to collect execution statistics.
    pub collect_stats: bool,

    /// Read consistency level.
    pub consistency: ConsistencyLevel,

    /// Snapshot version for temporal queries (None = latest).
    pub snapshot_version: Option<u64>,

    /// Components to include in results (None = all).
    pub include_components: Option<Vec<String>>,

    /// Whether to include entity metadata.
    pub include_metadata: bool,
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
            include_components: None,
            include_metadata: true,
        }
    }
}

impl QueryOptions {
    /// Create new options with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the result limit.
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Set the offset.
    pub fn with_offset(mut self, offset: usize) -> Self {
        self.offset = offset;
        self
    }

    /// Set the timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Disable timeout.
    pub fn without_timeout(mut self) -> Self {
        self.timeout = None;
        self
    }

    /// Set whether to enable caching.
    pub fn with_cache(mut self, enable: bool) -> Self {
        self.enable_cache = enable;
        self
    }

    /// Set the batch size.
    pub fn with_batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }

    /// Enable statistics collection.
    pub fn with_stats(mut self) -> Self {
        self.collect_stats = true;
        self
    }

    /// Set the consistency level.
    pub fn with_consistency(mut self, level: ConsistencyLevel) -> Self {
        self.consistency = level;
        self
    }

    /// Set a specific snapshot version.
    pub fn with_snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = Some(version);
        self
    }

    /// Set components to include in results.
    pub fn with_components(mut self, components: Vec<String>) -> Self {
        self.include_components = Some(components);
        self
    }

    /// Set whether to include metadata.
    pub fn with_metadata(mut self, include: bool) -> Self {
        self.include_metadata = include;
        self
    }
}

/// Cache statistics for query execution.
#[derive(Debug, Clone, Default)]
pub struct CacheStats {
    /// Number of cache hits.
    pub hits: usize,
    /// Number of cache misses.
    pub misses: usize,
    /// Number of cache evictions.
    pub evictions: usize,
}

impl CacheStats {
    /// Create new empty cache stats.
    pub fn new() -> Self {
        Self::default()
    }

    /// Calculate hit ratio.
    pub fn hit_ratio(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }

    /// Record a cache hit.
    pub fn record_hit(&mut self) {
        self.hits += 1;
    }

    /// Record a cache miss.
    pub fn record_miss(&mut self) {
        self.misses += 1;
    }

    /// Record an eviction.
    pub fn record_eviction(&mut self) {
        self.evictions += 1;
    }
}

/// Statistics for a single execution node.
#[derive(Debug, Clone)]
pub struct NodeExecutionStats {
    /// Type of the node.
    pub node_type: String,
    /// Time spent executing this node.
    pub execution_time: Duration,
    /// Number of rows input to this node.
    pub rows_input: usize,
    /// Number of rows output from this node.
    pub rows_output: usize,
}

impl NodeExecutionStats {
    /// Create new node stats.
    pub fn new(node_type: impl Into<String>) -> Self {
        Self {
            node_type: node_type.into(),
            execution_time: Duration::ZERO,
            rows_input: 0,
            rows_output: 0,
        }
    }

    /// Calculate selectivity (output/input ratio).
    pub fn selectivity(&self) -> f64 {
        if self.rows_input == 0 {
            1.0
        } else {
            self.rows_output as f64 / self.rows_input as f64
        }
    }
}

/// Execution statistics collected during query processing.
#[derive(Debug, Clone, Default)]
pub struct ExecutionStats {
    /// Total execution time.
    pub execution_time: Duration,
    /// Number of entities scanned.
    pub entities_scanned: usize,
    /// Number of entities matched.
    pub entities_matched: usize,
    /// Number of index lookups performed.
    pub index_lookups: usize,
    /// Number of batches processed.
    pub batches_processed: usize,
    /// Cache statistics.
    pub cache_stats: CacheStats,
    /// Per-node statistics.
    pub node_stats: Vec<NodeExecutionStats>,
}

impl ExecutionStats {
    /// Create new empty stats.
    pub fn new() -> Self {
        Self::default()
    }

    /// Calculate overall selectivity.
    pub fn selectivity(&self) -> f64 {
        if self.entities_scanned == 0 {
            1.0
        } else {
            self.entities_matched as f64 / self.entities_scanned as f64
        }
    }

    /// Get average time per entity scanned.
    pub fn time_per_entity(&self) -> Duration {
        if self.entities_scanned == 0 {
            Duration::ZERO
        } else {
            self.execution_time / self.entities_scanned as u32
        }
    }

    /// Add node stats.
    pub fn add_node_stats(&mut self, stats: NodeExecutionStats) {
        self.node_stats.push(stats);
    }
}

/// Metadata for an entity in query results.
#[derive(Debug, Clone, Default)]
pub struct EntityMetadata {
    /// Entity creation version/timestamp.
    pub created_at: u64,
    /// Last modification version/timestamp.
    pub modified_at: u64,
    /// Entity archetype ID (component combination).
    pub archetype_id: Option<u64>,
}

impl EntityMetadata {
    /// Create new metadata.
    pub fn new(created_at: u64, modified_at: u64) -> Self {
        Self {
            created_at,
            modified_at,
            archetype_id: None,
        }
    }

    /// Set archetype ID.
    pub fn with_archetype(mut self, archetype_id: u64) -> Self {
        self.archetype_id = Some(archetype_id);
        self
    }
}

/// A single entity result from a query.
#[derive(Debug, Clone)]
pub struct EntityQueryResult {
    /// The entity ID.
    pub entity_id: Uuid,
    /// Component data (keyed by component type name).
    pub components: HashMap<String, serde_json::Value>,
    /// Entity metadata.
    pub metadata: Option<EntityMetadata>,
}

impl EntityQueryResult {
    /// Create a new entity result.
    pub fn new(entity_id: Uuid) -> Self {
        Self {
            entity_id,
            components: HashMap::new(),
            metadata: None,
        }
    }

    /// Add component data.
    pub fn with_component(mut self, name: impl Into<String>, data: serde_json::Value) -> Self {
        self.components.insert(name.into(), data);
        self
    }

    /// Set metadata.
    pub fn with_metadata(mut self, metadata: EntityMetadata) -> Self {
        self.metadata = Some(metadata);
        self
    }

    /// Get component data by name.
    pub fn get_component(&self, name: &str) -> Option<&serde_json::Value> {
        self.components.get(name)
    }

    /// Check if entity has a specific component.
    pub fn has_component(&self, name: &str) -> bool {
        self.components.contains_key(name)
    }
}

/// The result of a query execution.
#[derive(Debug)]
pub struct QueryExecutionResult {
    /// The entities matching the query.
    pub entities: Vec<EntityQueryResult>,
    /// Total count of matching entities (if computed).
    pub total_count: Option<usize>,
    /// Whether there are more results beyond the limit.
    pub has_more: bool,
    /// Execution statistics (if collected).
    pub stats: Option<ExecutionStats>,
    /// The snapshot version used for this query.
    pub snapshot_version: u64,
}

impl QueryExecutionResult {
    /// Create a new query result.
    pub fn new(entities: Vec<EntityQueryResult>, snapshot_version: u64) -> Self {
        Self {
            entities,
            total_count: None,
            has_more: false,
            stats: None,
            snapshot_version,
        }
    }

    /// Create an empty result.
    pub fn empty(snapshot_version: u64) -> Self {
        Self::new(Vec::new(), snapshot_version)
    }

    /// Set total count.
    pub fn with_total_count(mut self, count: usize) -> Self {
        self.total_count = Some(count);
        self
    }

    /// Set has_more flag.
    pub fn with_has_more(mut self, has_more: bool) -> Self {
        self.has_more = has_more;
        self
    }

    /// Set execution stats.
    pub fn with_stats(mut self, stats: ExecutionStats) -> Self {
        self.stats = Some(stats);
        self
    }

    /// Get number of results.
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// Check if results are empty.
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Iterate over entity IDs.
    pub fn entity_ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.entities.iter().map(|e| e.entity_id)
    }
}

/// The core query executor trait.
///
/// This trait defines the interface for executing queries against the ECS database.
/// Implementations handle plan execution, caching, and result streaming.
pub trait QueryExecutor: Send + Sync {
    /// Execute a query and return all matching results.
    ///
    /// # Arguments
    /// * `plan` - The query plan to execute
    /// * `options` - Execution options (limit, timeout, etc.)
    ///
    /// # Returns
    /// The query results or an error
    fn execute(&self, plan: &PlanSet, options: &QueryOptions) -> QueryResult<QueryExecutionResult>;

    /// Count the number of matching entities without fetching data.
    ///
    /// This is optimized to avoid loading entity data when only the count is needed.
    fn count(&self, plan: &PlanSet, options: &QueryOptions) -> QueryResult<usize>;

    /// Check if any entities match the query.
    ///
    /// This is optimized for existence checks with early termination.
    fn exists(&self, plan: &PlanSet, options: &QueryOptions) -> QueryResult<bool>;

    /// Execute with streaming results.
    ///
    /// Returns a stream that yields batches of results incrementally.
    fn execute_streaming(
        &self,
        plan: &PlanSet,
        options: &QueryOptions,
    ) -> QueryResult<Box<dyn ResultStream>>;

    /// Get the current snapshot version.
    fn current_version(&self) -> u64;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_query_options_default() {
        let opts = QueryOptions::default();
        assert!(opts.limit.is_none());
        assert_eq!(opts.offset, 0);
        assert_eq!(opts.timeout, Some(Duration::from_secs(30)));
        assert!(opts.enable_cache);
        assert_eq!(opts.batch_size, 1000);
        assert!(!opts.collect_stats);
        assert_eq!(opts.consistency, ConsistencyLevel::Snapshot);
    }

    #[test]
    fn test_query_options_builder() {
        let opts = QueryOptions::new()
            .with_limit(100)
            .with_offset(10)
            .with_timeout(Duration::from_secs(60))
            .with_cache(false)
            .with_batch_size(500)
            .with_stats()
            .with_consistency(ConsistencyLevel::Linearizable)
            .with_snapshot(42)
            .with_components(vec!["Position".to_string()])
            .with_metadata(false);

        assert_eq!(opts.limit, Some(100));
        assert_eq!(opts.offset, 10);
        assert_eq!(opts.timeout, Some(Duration::from_secs(60)));
        assert!(!opts.enable_cache);
        assert_eq!(opts.batch_size, 500);
        assert!(opts.collect_stats);
        assert_eq!(opts.consistency, ConsistencyLevel::Linearizable);
        assert_eq!(opts.snapshot_version, Some(42));
        assert_eq!(
            opts.include_components,
            Some(vec!["Position".to_string()])
        );
        assert!(!opts.include_metadata);
    }

    #[test]
    fn test_query_options_without_timeout() {
        let opts = QueryOptions::new().without_timeout();
        assert!(opts.timeout.is_none());
    }

    #[test]
    fn test_consistency_level_display() {
        assert_eq!(ConsistencyLevel::Snapshot.to_string(), "snapshot");
        assert_eq!(
            ConsistencyLevel::ReadUncommitted.to_string(),
            "read_uncommitted"
        );
        assert_eq!(ConsistencyLevel::Linearizable.to_string(), "linearizable");
    }

    #[test]
    fn test_cache_stats() {
        let mut stats = CacheStats::new();
        assert_eq!(stats.hit_ratio(), 0.0);

        stats.record_hit();
        stats.record_hit();
        stats.record_miss();

        assert_eq!(stats.hits, 2);
        assert_eq!(stats.misses, 1);
        assert!((stats.hit_ratio() - 0.666).abs() < 0.01);

        stats.record_eviction();
        assert_eq!(stats.evictions, 1);
    }

    #[test]
    fn test_node_execution_stats() {
        let mut stats = NodeExecutionStats::new("ComponentFilter");
        stats.rows_input = 1000;
        stats.rows_output = 100;
        stats.execution_time = Duration::from_millis(50);

        assert_eq!(stats.node_type, "ComponentFilter");
        assert!((stats.selectivity() - 0.1).abs() < 0.001);
    }

    #[test]
    fn test_node_execution_stats_zero_input() {
        let stats = NodeExecutionStats::new("Scan");
        assert_eq!(stats.selectivity(), 1.0);
    }

    #[test]
    fn test_execution_stats() {
        let mut stats = ExecutionStats::new();
        stats.entities_scanned = 1000;
        stats.entities_matched = 50;
        stats.execution_time = Duration::from_millis(100);

        assert!((stats.selectivity() - 0.05).abs() < 0.001);
        assert_eq!(stats.time_per_entity(), Duration::from_micros(100));

        stats.add_node_stats(NodeExecutionStats::new("Filter"));
        assert_eq!(stats.node_stats.len(), 1);
    }

    #[test]
    fn test_execution_stats_zero_scanned() {
        let stats = ExecutionStats::new();
        assert_eq!(stats.selectivity(), 1.0);
        assert_eq!(stats.time_per_entity(), Duration::ZERO);
    }

    #[test]
    fn test_entity_metadata() {
        let meta = EntityMetadata::new(100, 200).with_archetype(42);
        assert_eq!(meta.created_at, 100);
        assert_eq!(meta.modified_at, 200);
        assert_eq!(meta.archetype_id, Some(42));
    }

    #[test]
    fn test_entity_query_result() {
        let entity_id = Uuid::new_v4();
        let result = EntityQueryResult::new(entity_id)
            .with_component("Position", serde_json::json!({"x": 10, "y": 20}))
            .with_metadata(EntityMetadata::new(1, 2));

        assert_eq!(result.entity_id, entity_id);
        assert!(result.has_component("Position"));
        assert!(!result.has_component("Velocity"));
        assert!(result.get_component("Position").is_some());
        assert!(result.metadata.is_some());
    }

    #[test]
    fn test_query_execution_result() {
        let entities = vec![
            EntityQueryResult::new(Uuid::new_v4()),
            EntityQueryResult::new(Uuid::new_v4()),
        ];

        let result = QueryExecutionResult::new(entities, 42)
            .with_total_count(100)
            .with_has_more(true)
            .with_stats(ExecutionStats::new());

        assert_eq!(result.len(), 2);
        assert!(!result.is_empty());
        assert_eq!(result.total_count, Some(100));
        assert!(result.has_more);
        assert!(result.stats.is_some());
        assert_eq!(result.snapshot_version, 42);
        assert_eq!(result.entity_ids().count(), 2);
    }

    #[test]
    fn test_query_execution_result_empty() {
        let result = QueryExecutionResult::empty(1);
        assert!(result.is_empty());
        assert_eq!(result.len(), 0);
        assert_eq!(result.snapshot_version, 1);
    }

    #[test]
    fn test_query_error_display() {
        let err = QueryError::Timeout(Duration::from_secs(30));
        assert!(err.to_string().contains("timeout"));

        let err = QueryError::Cancelled;
        assert!(err.to_string().contains("cancelled"));

        let err = QueryError::ComponentNotFound("Position".to_string());
        assert!(err.to_string().contains("Position"));
    }
}
