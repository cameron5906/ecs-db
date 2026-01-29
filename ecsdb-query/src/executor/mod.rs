//! Query execution module for ECSdb.
//!
//! This module provides executors that bridge the logical query plan (PlanSet)
//! to physical execution.
//!
//! # Available Executors
//!
//! - [`QueryExecutor`]: Core trait for executing queries
//! - [`TemporalExecutor`]: Executes temporal queries (AS OF, DURING, CHANGED)
//! - [`RelationshipExecutor`]: Executes relationship traversal queries
//! - [`ComponentFilterExecutor`]: Filters entities based on component predicates
//! - [`UnionExecutor`]: Merges results from multiple executors with deduplication
//! - [`IntersectExecutor`]: Computes intersection of multiple executors
//! - [`TransactionalQueryExecutor`]: MVCC-aware query execution with transaction support
//!
//! # Streaming Results
//!
//! Query results can be consumed as streams for efficient memory usage:
//!
//! ```rust,ignore
//! use ecsdb_query::executor::{QueryExecutor, QueryOptions};
//!
//! let mut stream = executor.execute_streaming(&plan, &options)?;
//! while let Some(batch) = stream.next_batch()? {
//!     for entity in batch {
//!         println!("Entity: {:?}", entity.entity_id);
//!     }
//! }
//! ```

pub mod aggregate;
pub mod component_filter;
pub mod idscan;
pub mod intersect;
pub mod lazy;
pub mod manager;
pub mod plan_executor;
pub mod query;
pub mod relationship;
pub mod stream;
pub mod temporal;
pub mod txn;
pub mod union;
pub mod vectorized;

use thiserror::Error;

/// Errors that can occur during query execution.
#[derive(Debug, Error)]
pub enum ExecutorError {
    /// Temporal query execution failed.
    #[error("temporal query failed: {0}")]
    TemporalFailed(String),

    /// Invalid time range provided.
    #[error("invalid time range: {0}")]
    InvalidTimeRange(String),

    /// The plan is not a temporal query.
    #[error("plan is not a temporal query")]
    NotTemporalPlan,

    /// Full table scans are not supported for temporal queries.
    #[error("full table scan not supported for temporal queries")]
    FullScanNotSupported,

    /// The source plan type is not supported for entity ID extraction.
    #[error("unsupported source plan type for entity ID extraction")]
    UnsupportedSourcePlan,

    /// No entity IDs were provided or could be extracted.
    #[error("no entity IDs provided for temporal query")]
    NoEntityIds,

    /// Relationship query execution failed.
    #[error("relationship query failed: {0}")]
    RelationshipFailed(String),

    /// The plan is not a relationship query.
    #[error("plan is not a relationship query")]
    NotRelationshipPlan,
}

/// Result type for executor operations.
pub type ExecutorResult<T> = Result<T, ExecutorError>;

pub use query::{
    CacheStats, ConsistencyLevel, EntityMetadata, EntityQueryResult, ExecutionStats,
    NodeExecutionStats, QueryError, QueryExecutionResult, QueryExecutor, QueryOptions,
    QueryResult,
};
pub use relationship::{
    AdjacencyIndex, HasRelationshipExecutor, HasRelationshipStats, MultiHopStats,
    MultiHopTraversalExecutor, RelationshipConfig, RelationshipExecutor, RelationshipQueryResult,
    RelationshipTraversalExecutor, TraversalBuilder, TraversalConfig, TraversalDirection,
    TraversalRelType, TraversalStats,
};
pub use stream::{
    collect_stream, count_stream, stream_exists, BackpressureState, ComponentDataSource,
    EmptyResultStream, LimitOffsetStream, MockComponentSource, ProjectedEntity, ProjectedField,
    Projection, ProjectionResultStream, ResultStream, ResultStreamBuilder, StreamConfig,
    StreamState, StreamStats, TimeoutStream, VecResultStream,
};
pub use temporal::{
    TemporalAsOfExecutor, TemporalDiffPlanExecutor, TemporalDuringExecutor,
    TemporalExecutionResult, TemporalExecutor, TemporalPlanBuilder, TemporalPlanQuery,
    TemporalPlanStats, TemporalPoint, TemporalQueryType, VersionEntry, VersionHistoryPlanExecutor,
    VersionIndex, VersionOperation, VersionedEntity,
};
pub use plan_executor::{
    BatchComponents, ChainExecutor, ComponentColumn, EmptyExecutor, EntityBatch, FilterExecutor,
    PlanExecutor, PlanExecutorExt, SkipExecutor, TakeExecutor, VecExecutor,
};
pub use lazy::{BatchIterator, BufferedResultIterator, LazyExecutionEngine, LazyResultIterator};
pub use vectorized::{
    BatchPipeline, BatchStage, BinaryColumn, BoolColumn, ColumnBatch, ColumnPredicate,
    FilterStage, Float32Column, Float64Column, Int32Column, Int64Column,
    NullableColumn, ProjectStage, SelectionVector, StringColumn, TypedColumn,
    VectorizedPredicateEvaluator, DEFAULT_BATCH_SIZE,
};
pub use idscan::{
    AcceptAllValidator, EntityValidator, IdScanBuilder, IdScanExecutor,
    IdScanStats, SetValidator, SingleIdExecutor, SortedIdScanExecutor,
};
pub use component_filter::{
    ComponentDataProvider, ComponentFilterBuilder, ComponentFilterExecutor,
    ComponentPredicate, ComponentTypeId, FieldPath, FilterStats,
    MockComponentProvider, PredicateOptimizer, Value, ValueCondition,
};
pub use union::{
    DeduplicationStrategy, DisjointUnionExecutor, SortedMergeUnionExecutor,
    UnionBuilder, UnionExecutor, UnionStats,
};
pub use intersect::{
    IntersectBuilder, IntersectExecutor, IntersectStats, IntersectionStrategy,
    MultiWayIntersectExecutor, SortedMergeIntersectExecutor,
};
pub use manager::{
    ExecutionContext, ExecutionId, ExecutionLimits, ExecutionPlan, ExecutionStatus,
    ExecutionStatsCollector, ExecutorFactory, MockSnapshotManager, QueryExecutionManager,
    SnapshotHandle, SnapshotManager, TransactionId,
};
pub use txn::{
    TransactionalQueryBuilder, TransactionalQueryContext, TransactionalQueryExecutor,
    TransactionalQueryOptions, TransactionQueryExt, TxnExecutionPlan, TxnQueryResult,
};
pub use aggregate::{
    Accumulator, AggregateBuilder, AggregateExecutor, AggregateFunction, AggregateOrdering,
    AggregateResult, AggregateSpec, AggregateStats, AvgAccumulator, CollectAccumulator,
    ComparisonOp as AggregateComparisonOp, CountAccumulator, CountDistinctAccumulator,
    CountExecutor, FirstAccumulator, GroupKey, HavingPredicate, LastAccumulator, MaxAccumulator,
    MinAccumulator, MockValueExtractor, NamedAggregate, SumAccumulator, ValueExtractor,
    create_accumulator,
};
