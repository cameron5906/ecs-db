//! Temporal query types and execution.
//!
//! This module provides temporal query capabilities:
//! - `AsOfQuery` / `AsOfExecutor`: Point-in-time state queries
//! - `DuringQuery` / `DuringExecutor`: Range-based version queries
//! - `ChangedQuery` / `ChangedExecutor`: Property change detection
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_temporal::query::{AsOfQuery, AsOfExecutor};
//! use ecsdb_temporal::Timestamp;
//! use std::sync::Arc;
//!
//! let executor = AsOfExecutor::new(storage);
//!
//! // Query single entity at specific time
//! let query = AsOfQuery::at_millis(1704067200000)
//!     .for_entity(entity_id);
//! let results = executor.execute(&query)?;
//!
//! // Query with component filtering and projection
//! let query = AsOfQueryBuilder::from_iso("2024-01-01T00:00:00Z")?
//!     .entity(entity_id)
//!     .component("Position")
//!     .field("x")
//!     .build();
//! ```

pub mod asof;
pub mod changed;
pub mod during;
pub mod executor;

pub use asof::{AsOfExecutor, AsOfQuery, AsOfQueryBuilder, AsOfResult, HistoricalSnapshot};
pub use changed::{
    ChangeSummary, ChangeType, ChangeTypeFilter, ChangedExecutor, ChangedQuery,
    ChangedQueryBuilder, ChangedResult, PropertyChange,
};
pub use during::{
    CheckpointEntry, DuringExecutor, DuringQuery, DuringQueryBuilder, DuringResult, EntityTimeline,
    QueryOrder, TimelineEvent, TimelineEventType,
};
pub use executor::{
    EntityProvider, EntitySource, TemporalJoinType, TemporalPlanNode, TemporalQuery,
    TemporalQueryExecutor, TemporalQueryHook, TemporalQueryPlanner, TemporalQueryResult,
    TemporalQueryStats,
};
