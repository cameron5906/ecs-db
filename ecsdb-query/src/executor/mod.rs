//! Query execution module for ECSdb.
//!
//! This module provides executors that bridge the logical query plan (PlanSet)
//! to physical execution.
//!
//! # Available Executors
//!
//! - [`TemporalExecutor`]: Executes temporal queries (AS OF, DURING, CHANGED)
//! - [`RelationshipExecutor`]: Executes relationship traversal queries

pub mod relationship;
pub mod temporal;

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

pub use relationship::{RelationshipConfig, RelationshipExecutor, RelationshipQueryResult};
pub use temporal::{TemporalExecutionResult, TemporalExecutor, TemporalQueryType};
