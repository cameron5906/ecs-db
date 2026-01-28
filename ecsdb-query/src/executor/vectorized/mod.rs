//! Vectorized batch processing for query execution.
//!
//! This module provides column-oriented batch processing that operates on
//! columns of data rather than individual rows. This enables better cache
//! utilization and significantly improved throughput for analytical queries.
//!
//! # Architecture
//!
//! - [`ColumnBatch`]: Column-oriented batch of entity data
//! - [`TypedColumn`]: Type-erased column wrapper for different data types
//! - [`SelectionVector`]: Indices of active rows for filtering
//! - [`BatchPipeline`]: Composable stages for batch processing
//! - [`VectorizedExecutor`]: Executor that processes in vectorized batches
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::executor::vectorized::{ColumnBatch, TypedColumn, Int64Column};
//!
//! // Create a batch with entity IDs
//! let mut batch = ColumnBatch::with_capacity(1000);
//! batch.push_entity(entity_id);
//!
//! // Add a typed column
//! let values = Int64Column::from_vec(vec![1, 2, 3, 4, 5]);
//! batch.add_column("score", TypedColumn::Int64(values));
//!
//! // Apply filtering
//! let selection = batch.filter_column("score", |col| {
//!     col.as_int64().unwrap().compare_gt(3)
//! });
//! batch.apply_selection(selection);
//! ```

pub mod batch;
pub mod column;
pub mod pipeline;
pub mod predicate;

/// Default batch size optimized for L2 cache.
pub const DEFAULT_BATCH_SIZE: usize = 1000;

pub use batch::{ColumnBatch, SelectionVector};
pub use column::{
    BinaryColumn, BoolColumn, Float32Column, Float64Column, Int32Column, Int64Column,
    NullableColumn, StringColumn, TypedColumn,
};
pub use pipeline::{BatchPipeline, BatchStage, FilterStage, ProjectStage};
pub use predicate::{ColumnPredicate, ComparisonOp, PredicateValue, VectorizedPredicateEvaluator};
