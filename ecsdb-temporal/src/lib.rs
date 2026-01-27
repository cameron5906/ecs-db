//! Temporal query support for ECSdb.
//!
//! This crate provides temporal query capabilities and historical entity state
//! management for ECSdb. It enables:
//!
//! - **Point-in-time queries** (`$asOf`): Query entity state at a specific timestamp
//! - **Range queries** (`$during`): Query all versions within a time range
//! - **Change detection** (`$changed`): Find entities where properties changed
//!
//! # Architecture
//!
//! The temporal system uses checkpoint-based history storage with JSONB merge-patch
//! deltas for efficient storage:
//!
//! ```text
//! ┌─────────────────────────────────────────────────────────────────┐
//! │                      Temporal Query Layer                       │
//! │  - AsOfQuery: Point-in-time state reconstruction                │
//! │  - DuringQuery: Range-based version enumeration                 │
//! │  - ChangedQuery: Property change detection                      │
//! └─────────────────────────────────────────────────────────────────┘
//!                              │
//!          ┌───────────────────┼───────────────────┐
//!          ▼                   ▼                   ▼
//! ┌─────────────────┐ ┌─────────────────┐ ┌─────────────────┐
//! │   Checkpoint    │ │     Delta       │ │  Temporal Index │
//! │   Storage       │ │   Encoder       │ │  (timestamp →   │
//! │  (full states)  │ │  (merge-patch)  │ │   checkpoint)   │
//! └─────────────────┘ └─────────────────┘ └─────────────────┘
//! ```
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_temporal::{Timestamp, TimeRange, AsOfQuery};
//!
//! // Query entity state at a specific time
//! let timestamp = Timestamp::from_millis(1704067200000); // 2024-01-01T00:00:00Z
//! let state = temporal_executor.as_of(entity_id, timestamp).await?;
//!
//! // Query all versions in a time range
//! let range = TimeRange::new(
//!     Timestamp::from_millis(1704067200000),
//!     Timestamp::from_millis(1706745600000),
//! )?;
//! let versions = temporal_executor.during(entity_id, range).await?;
//! ```

#![warn(missing_docs)]
#![warn(clippy::all)]

pub mod checkpoint;
pub mod delta;
pub mod error;
pub mod index;
pub mod query;
pub mod retention;
pub mod storage;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub use checkpoint::{
    Checkpoint, CheckpointBuilder, CheckpointCreator, CheckpointCreatorStats, CheckpointInfo,
    CheckpointMetadata, CheckpointReason, CheckpointTriggerConfig, CompactCheckpoint,
    EntityChangeTracker, EntityModification, EntitySnapshot, EntityStateProvider,
    ModificationType, PendingChange, RelationshipDirection, RelationshipSnapshot,
    TransactionCheckpointHook, TriggerMode,
};
pub use error::{CheckpointId, TemporalError, TemporalResult};
pub use index::{
    FileIndexStorage, IndexStats, InMemoryIndexStorage, TemporalIndex, TemporalIndexEntry,
    TemporalIndexKey, TemporalIndexStorage, TemporalIndexValue,
};
pub use storage::{
    CheckpointLocation, CheckpointStorageTrait, FileCheckpointStorage, InMemoryCheckpointStorage,
    StorageConfig, StorageStats, TemporalKey,
};
pub use query::{
    AsOfExecutor, AsOfQuery, AsOfQueryBuilder, AsOfResult, ChangedExecutor, ChangedQuery,
    ChangedQueryBuilder, ChangedResult, ChangeSummary, ChangeType, ChangeTypeFilter,
    CheckpointEntry, DuringExecutor, DuringQuery, DuringQueryBuilder, DuringResult,
    EntityProvider, EntitySource, EntityTimeline, HistoricalSnapshot, PropertyChange, QueryOrder,
    TemporalJoinType, TemporalPlanNode, TemporalQuery, TemporalQueryExecutor, TemporalQueryHook,
    TemporalQueryPlanner, TemporalQueryResult, TemporalQueryStats, TimelineEvent, TimelineEventType,
};

/// Default checkpoint creation interval in milliseconds.
pub const DEFAULT_CHECKPOINT_INTERVAL_MS: u64 = 1000;

/// Maximum length of a delta chain before forcing a full checkpoint.
pub const MAX_DELTA_CHAIN_LENGTH: usize = 100;

/// A timestamp represented as milliseconds since Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Timestamp(i64);

impl Timestamp {
    /// Create a timestamp representing the current time.
    pub fn now() -> Self {
        Self(Utc::now().timestamp_millis())
    }

    /// Create a timestamp from milliseconds since Unix epoch.
    pub fn from_millis(millis: i64) -> Self {
        Self(millis)
    }

    /// Get the timestamp as milliseconds since Unix epoch.
    pub fn as_millis(self) -> i64 {
        self.0
    }

    /// Create a timestamp from a chrono DateTime.
    pub fn from_datetime(dt: DateTime<Utc>) -> Self {
        Self(dt.timestamp_millis())
    }

    /// Convert to a chrono DateTime, if valid.
    pub fn to_datetime(self) -> Option<DateTime<Utc>> {
        DateTime::from_timestamp_millis(self.0)
    }

    /// Check if this timestamp is before another.
    pub fn is_before(self, other: Self) -> bool {
        self.0 < other.0
    }

    /// Check if this timestamp is after another.
    pub fn is_after(self, other: Self) -> bool {
        self.0 > other.0
    }

    /// Calculate the duration since another timestamp.
    ///
    /// Returns Duration::ZERO if the other timestamp is after this one.
    pub fn duration_since(self, other: Self) -> std::time::Duration {
        let diff = (self.0 - other.0).max(0) as u64;
        std::time::Duration::from_millis(diff)
    }

    /// The Unix epoch (1970-01-01T00:00:00Z).
    pub const EPOCH: Self = Self(0);

    /// The minimum representable timestamp.
    pub const MIN: Self = Self(i64::MIN);

    /// The maximum representable timestamp.
    pub const MAX: Self = Self(i64::MAX);
}

impl Default for Timestamp {
    fn default() -> Self {
        Self::now()
    }
}

impl std::fmt::Display for Timestamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.to_datetime() {
            Some(dt) => write!(f, "{}", dt.format("%Y-%m-%dT%H:%M:%S%.3fZ")),
            None => write!(f, "{}ms", self.0),
        }
    }
}

impl From<i64> for Timestamp {
    fn from(millis: i64) -> Self {
        Self(millis)
    }
}

impl From<Timestamp> for i64 {
    fn from(ts: Timestamp) -> Self {
        ts.0
    }
}

impl From<DateTime<Utc>> for Timestamp {
    fn from(dt: DateTime<Utc>) -> Self {
        Self::from_datetime(dt)
    }
}

/// A range of time defined by start and end timestamps.
///
/// The range is inclusive of start and exclusive of end: `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeRange {
    /// Start of the range (inclusive).
    pub start: Timestamp,
    /// End of the range (exclusive).
    pub end: Timestamp,
}

impl TimeRange {
    /// Create a new time range.
    ///
    /// Returns an error if start > end.
    pub fn new(start: Timestamp, end: Timestamp) -> TemporalResult<Self> {
        if start.0 > end.0 {
            return Err(TemporalError::InvalidTimeRange(start.0, end.0));
        }
        Ok(Self { start, end })
    }

    /// Create a time range without validation.
    ///
    /// # Safety
    /// Caller must ensure start <= end.
    pub fn new_unchecked(start: Timestamp, end: Timestamp) -> Self {
        Self { start, end }
    }

    /// Create a time range from start to the current time.
    pub fn since(start: Timestamp) -> Self {
        Self {
            start,
            end: Timestamp::now(),
        }
    }

    /// Create a time range covering all time.
    pub fn all() -> Self {
        Self {
            start: Timestamp::MIN,
            end: Timestamp::MAX,
        }
    }

    /// Check if a timestamp falls within this range.
    pub fn contains(&self, ts: Timestamp) -> bool {
        ts.0 >= self.start.0 && ts.0 < self.end.0
    }

    /// Check if this range overlaps with another.
    pub fn overlaps(&self, other: &TimeRange) -> bool {
        self.start.0 < other.end.0 && other.start.0 < self.end.0
    }

    /// Check if this range is empty (start == end).
    pub fn is_empty(&self) -> bool {
        self.start.0 >= self.end.0
    }

    /// Get the duration of this range.
    pub fn duration(&self) -> std::time::Duration {
        self.end.duration_since(self.start)
    }

    /// Get the duration in milliseconds.
    pub fn duration_millis(&self) -> u64 {
        (self.end.0 - self.start.0).max(0) as u64
    }

    /// Intersect this range with another.
    ///
    /// Returns None if the ranges don't overlap.
    pub fn intersect(&self, other: &TimeRange) -> Option<TimeRange> {
        let start = Timestamp(self.start.0.max(other.start.0));
        let end = Timestamp(self.end.0.min(other.end.0));
        if start.0 < end.0 {
            Some(TimeRange { start, end })
        } else {
            None
        }
    }

    /// Extend this range to include another range.
    pub fn union(&self, other: &TimeRange) -> TimeRange {
        TimeRange {
            start: Timestamp(self.start.0.min(other.start.0)),
            end: Timestamp(self.end.0.max(other.end.0)),
        }
    }
}

impl std::fmt::Display for TimeRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}, {})", self.start, self.end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_timestamp_from_millis() {
        let ts = Timestamp::from_millis(1704067200000);
        assert_eq!(ts.as_millis(), 1704067200000);
    }

    #[test]
    fn test_timestamp_now() {
        let before = Utc::now().timestamp_millis();
        let ts = Timestamp::now();
        let after = Utc::now().timestamp_millis();
        assert!(ts.as_millis() >= before);
        assert!(ts.as_millis() <= after);
    }

    #[test]
    fn test_timestamp_from_datetime() {
        let dt = DateTime::from_timestamp_millis(1704067200000).unwrap();
        let ts = Timestamp::from_datetime(dt);
        assert_eq!(ts.as_millis(), 1704067200000);
    }

    #[test]
    fn test_timestamp_to_datetime() {
        let ts = Timestamp::from_millis(1704067200000);
        let dt = ts.to_datetime().unwrap();
        assert_eq!(dt.timestamp_millis(), 1704067200000);
    }

    #[test]
    fn test_timestamp_is_before_after() {
        let ts1 = Timestamp::from_millis(1000);
        let ts2 = Timestamp::from_millis(2000);
        assert!(ts1.is_before(ts2));
        assert!(ts2.is_after(ts1));
        assert!(!ts1.is_after(ts2));
        assert!(!ts2.is_before(ts1));
    }

    #[test]
    fn test_timestamp_duration_since() {
        let ts1 = Timestamp::from_millis(1000);
        let ts2 = Timestamp::from_millis(2000);
        assert_eq!(ts2.duration_since(ts1), std::time::Duration::from_millis(1000));
        assert_eq!(ts1.duration_since(ts2), std::time::Duration::ZERO);
    }

    #[test]
    fn test_timestamp_display() {
        let ts = Timestamp::from_millis(1704067200000);
        let display = format!("{}", ts);
        assert!(display.contains("2024-01-01"));
    }

    #[test]
    fn test_timestamp_ordering() {
        let ts1 = Timestamp::from_millis(1000);
        let ts2 = Timestamp::from_millis(2000);
        assert!(ts1 < ts2);
        assert!(ts2 > ts1);
        assert_eq!(ts1, Timestamp::from_millis(1000));
    }

    #[test]
    fn test_timestamp_conversions() {
        let ts = Timestamp::from_millis(1000);
        let millis: i64 = ts.into();
        assert_eq!(millis, 1000);

        let back: Timestamp = 1000i64.into();
        assert_eq!(back, ts);
    }

    #[test]
    fn test_timestamp_constants() {
        assert_eq!(Timestamp::EPOCH.as_millis(), 0);
        assert_eq!(Timestamp::MIN.as_millis(), i64::MIN);
        assert_eq!(Timestamp::MAX.as_millis(), i64::MAX);
    }

    #[test]
    fn test_time_range_new() {
        let start = Timestamp::from_millis(1000);
        let end = Timestamp::from_millis(2000);
        let range = TimeRange::new(start, end).unwrap();
        assert_eq!(range.start, start);
        assert_eq!(range.end, end);
    }

    #[test]
    fn test_time_range_new_invalid() {
        let start = Timestamp::from_millis(2000);
        let end = Timestamp::from_millis(1000);
        let result = TimeRange::new(start, end);
        assert!(result.is_err());
    }

    #[test]
    fn test_time_range_contains() {
        let range = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .unwrap();

        assert!(!range.contains(Timestamp::from_millis(999)));
        assert!(range.contains(Timestamp::from_millis(1000)));
        assert!(range.contains(Timestamp::from_millis(1500)));
        assert!(!range.contains(Timestamp::from_millis(2000)));
        assert!(!range.contains(Timestamp::from_millis(2001)));
    }

    #[test]
    fn test_time_range_overlaps() {
        let range1 = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .unwrap();

        let range2 = TimeRange::new(
            Timestamp::from_millis(1500),
            Timestamp::from_millis(2500),
        )
        .unwrap();

        let range3 = TimeRange::new(
            Timestamp::from_millis(2000),
            Timestamp::from_millis(3000),
        )
        .unwrap();

        assert!(range1.overlaps(&range2));
        assert!(!range1.overlaps(&range3));
    }

    #[test]
    fn test_time_range_is_empty() {
        let range = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(1000),
        )
        .unwrap();
        assert!(range.is_empty());

        let range2 = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .unwrap();
        assert!(!range2.is_empty());
    }

    #[test]
    fn test_time_range_duration() {
        let range = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .unwrap();
        assert_eq!(range.duration(), std::time::Duration::from_millis(1000));
        assert_eq!(range.duration_millis(), 1000);
    }

    #[test]
    fn test_time_range_intersect() {
        let range1 = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .unwrap();

        let range2 = TimeRange::new(
            Timestamp::from_millis(1500),
            Timestamp::from_millis(2500),
        )
        .unwrap();

        let intersection = range1.intersect(&range2).unwrap();
        assert_eq!(intersection.start, Timestamp::from_millis(1500));
        assert_eq!(intersection.end, Timestamp::from_millis(2000));

        let range3 = TimeRange::new(
            Timestamp::from_millis(3000),
            Timestamp::from_millis(4000),
        )
        .unwrap();
        assert!(range1.intersect(&range3).is_none());
    }

    #[test]
    fn test_time_range_union() {
        let range1 = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .unwrap();

        let range2 = TimeRange::new(
            Timestamp::from_millis(1500),
            Timestamp::from_millis(2500),
        )
        .unwrap();

        let union = range1.union(&range2);
        assert_eq!(union.start, Timestamp::from_millis(1000));
        assert_eq!(union.end, Timestamp::from_millis(2500));
    }

    #[test]
    fn test_time_range_since() {
        let start = Timestamp::from_millis(1000);
        let range = TimeRange::since(start);
        assert_eq!(range.start, start);
        assert!(range.end.as_millis() >= start.as_millis());
    }

    #[test]
    fn test_time_range_all() {
        let range = TimeRange::all();
        assert_eq!(range.start, Timestamp::MIN);
        assert_eq!(range.end, Timestamp::MAX);
    }

    #[test]
    fn test_time_range_display() {
        let range = TimeRange::new(
            Timestamp::from_millis(1704067200000),
            Timestamp::from_millis(1704153600000),
        )
        .unwrap();
        let display = format!("{}", range);
        assert!(display.starts_with('['));
        assert!(display.contains(','));
        assert!(display.ends_with(')'));
    }

    #[test]
    fn test_constants() {
        assert_eq!(DEFAULT_CHECKPOINT_INTERVAL_MS, 1000);
        assert_eq!(MAX_DELTA_CHAIN_LENGTH, 100);
    }
}
