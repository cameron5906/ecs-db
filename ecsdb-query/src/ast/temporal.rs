//! Temporal clause AST types for SQL-like temporal queries.
//!
//! This module defines the AST types for SQL-like temporal clauses:
//! - `AS OF <timestamp>` - Point-in-time queries
//! - `DURING (<from>, <to>)` - Time range queries
//! - `VERSIONS [LIMIT n]` - Return multiple versions
//!
//! # Example
//!
//! ```rust
//! use ecsdb_query::ast::temporal::{TemporalClause, Timestamp, TimeOffset, TimeInterval, TimeUnit, OffsetDirection};
//!
//! // Point-in-time query
//! let clause = TemporalClause::AsOf(Timestamp::Now);
//!
//! // Relative time: NOW - 1 HOUR
//! let clause = TemporalClause::AsOf(Timestamp::Relative {
//!     base: Box::new(Timestamp::Now),
//!     offset: TimeOffset {
//!         direction: OffsetDirection::Subtract,
//!         interval: TimeInterval { value: 1, unit: TimeUnit::Hours },
//!     },
//! });
//!
//! // Time range query
//! let clause = TemporalClause::During {
//!     from: Timestamp::Epoch(1706284800000),
//!     to: Timestamp::Epoch(1706371200000),
//! };
//!
//! // Get last 5 versions
//! let clause = TemporalClause::Versions { limit: Some(5) };
//! ```

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Error type for temporal operations.
#[derive(Debug, Clone, Error)]
pub enum TemporalError {
    /// Overflow when computing timestamp.
    #[error("timestamp overflow")]
    Overflow,

    /// Invalid time range (from > to).
    #[error("invalid time range: from ({from}) is after to ({to})")]
    InvalidRange {
        /// Start of range.
        from: i64,
        /// End of range.
        to: i64,
    },
}

/// Temporal clause in a SQL-like query.
///
/// Represents the temporal aspect of a query, specifying when
/// the data should be queried from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TemporalClause {
    /// Query at a specific point in time.
    ///
    /// SQL syntax: `AS OF <timestamp>`
    AsOf(Timestamp),

    /// Query over a time range.
    ///
    /// SQL syntax: `DURING (<from>, <to>)`
    During {
        /// Start of the time range (inclusive).
        from: Timestamp,
        /// End of the time range (exclusive).
        to: Timestamp,
    },

    /// Return multiple versions of entities.
    ///
    /// SQL syntax: `VERSIONS [LIMIT n]`
    Versions {
        /// Maximum number of versions to return.
        limit: Option<usize>,
    },
}

impl TemporalClause {
    /// Create an AS OF clause with the given timestamp.
    pub fn as_of(timestamp: Timestamp) -> Self {
        TemporalClause::AsOf(timestamp)
    }

    /// Create a DURING clause with the given time range.
    pub fn during(from: Timestamp, to: Timestamp) -> Self {
        TemporalClause::During { from, to }
    }

    /// Create a VERSIONS clause with no limit.
    pub fn versions() -> Self {
        TemporalClause::Versions { limit: None }
    }

    /// Create a VERSIONS clause with a limit.
    pub fn versions_limit(limit: usize) -> Self {
        TemporalClause::Versions { limit: Some(limit) }
    }

    /// Validate the temporal clause.
    ///
    /// For DURING clauses, checks that from <= to.
    pub fn validate(&self) -> Result<(), TemporalError> {
        if let TemporalClause::During { from, to } = self {
            let from_ms = from.resolve()?;
            let to_ms = to.resolve()?;
            if from_ms > to_ms {
                return Err(TemporalError::InvalidRange {
                    from: from_ms,
                    to: to_ms,
                });
            }
        }
        Ok(())
    }
}

/// Timestamp specification in temporal queries.
///
/// Represents a point in time that can be specified as:
/// - An absolute epoch millisecond value
/// - An ISO 8601 datetime
/// - The current time (NOW)
/// - A relative time expression (e.g., NOW - 1 HOUR)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Timestamp {
    /// Epoch milliseconds.
    Epoch(i64),

    /// ISO 8601 datetime.
    DateTime(DateTime<Utc>),

    /// Current time.
    Now,

    /// Relative time expression.
    Relative {
        /// Base timestamp.
        base: Box<Timestamp>,
        /// Offset from base.
        offset: TimeOffset,
    },
}

impl Timestamp {
    /// Create an epoch timestamp.
    pub fn epoch(ms: i64) -> Self {
        Timestamp::Epoch(ms)
    }

    /// Create a datetime timestamp.
    pub fn datetime(dt: DateTime<Utc>) -> Self {
        Timestamp::DateTime(dt)
    }

    /// Create a NOW timestamp.
    pub fn now() -> Self {
        Timestamp::Now
    }

    /// Create a relative timestamp.
    pub fn relative(base: Timestamp, offset: TimeOffset) -> Self {
        Timestamp::Relative {
            base: Box::new(base),
            offset,
        }
    }

    /// Resolve to an epoch milliseconds value.
    ///
    /// For NOW timestamps, uses the current system time.
    /// For relative timestamps, computes the offset from the base.
    pub fn resolve(&self) -> Result<i64, TemporalError> {
        match self {
            Timestamp::Epoch(ms) => Ok(*ms),
            Timestamp::DateTime(dt) => Ok(dt.timestamp_millis()),
            Timestamp::Now => Ok(Utc::now().timestamp_millis()),
            Timestamp::Relative { base, offset } => {
                let base_ms = base.resolve()?;
                let duration_ms = offset.interval.to_millis();
                match offset.direction {
                    OffsetDirection::Add => base_ms
                        .checked_add(duration_ms)
                        .ok_or(TemporalError::Overflow),
                    OffsetDirection::Subtract => base_ms
                        .checked_sub(duration_ms)
                        .ok_or(TemporalError::Overflow),
                }
            }
        }
    }

    /// Check if this timestamp is NOW.
    pub fn is_now(&self) -> bool {
        matches!(self, Timestamp::Now)
    }

    /// Check if this timestamp is relative.
    pub fn is_relative(&self) -> bool {
        matches!(self, Timestamp::Relative { .. })
    }
}

/// Time offset for relative timestamps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimeOffset {
    /// Direction of the offset.
    pub direction: OffsetDirection,
    /// Interval value and unit.
    pub interval: TimeInterval,
}

impl TimeOffset {
    /// Create a new time offset.
    pub fn new(direction: OffsetDirection, interval: TimeInterval) -> Self {
        TimeOffset { direction, interval }
    }

    /// Create an addition offset.
    pub fn add(interval: TimeInterval) -> Self {
        TimeOffset {
            direction: OffsetDirection::Add,
            interval,
        }
    }

    /// Create a subtraction offset.
    pub fn subtract(interval: TimeInterval) -> Self {
        TimeOffset {
            direction: OffsetDirection::Subtract,
            interval,
        }
    }
}

/// Direction of a time offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OffsetDirection {
    /// Add time to the base.
    Add,
    /// Subtract time from the base.
    Subtract,
}

impl std::fmt::Display for OffsetDirection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OffsetDirection::Add => write!(f, "+"),
            OffsetDirection::Subtract => write!(f, "-"),
        }
    }
}

/// Time interval with a value and unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeInterval {
    /// Numeric value of the interval.
    pub value: i64,
    /// Unit of the interval.
    pub unit: TimeUnit,
}

impl TimeInterval {
    /// Create a new time interval.
    pub fn new(value: i64, unit: TimeUnit) -> Self {
        TimeInterval { value, unit }
    }

    /// Create a seconds interval.
    pub fn seconds(value: i64) -> Self {
        TimeInterval {
            value,
            unit: TimeUnit::Seconds,
        }
    }

    /// Create a minutes interval.
    pub fn minutes(value: i64) -> Self {
        TimeInterval {
            value,
            unit: TimeUnit::Minutes,
        }
    }

    /// Create an hours interval.
    pub fn hours(value: i64) -> Self {
        TimeInterval {
            value,
            unit: TimeUnit::Hours,
        }
    }

    /// Create a days interval.
    pub fn days(value: i64) -> Self {
        TimeInterval {
            value,
            unit: TimeUnit::Days,
        }
    }

    /// Create a weeks interval.
    pub fn weeks(value: i64) -> Self {
        TimeInterval {
            value,
            unit: TimeUnit::Weeks,
        }
    }

    /// Convert to a chrono TimeDelta.
    pub fn to_duration(&self) -> TimeDelta {
        match self.unit {
            TimeUnit::Seconds => TimeDelta::seconds(self.value),
            TimeUnit::Minutes => TimeDelta::minutes(self.value),
            TimeUnit::Hours => TimeDelta::hours(self.value),
            TimeUnit::Days => TimeDelta::days(self.value),
            TimeUnit::Weeks => TimeDelta::weeks(self.value),
        }
    }

    /// Convert to milliseconds.
    pub fn to_millis(&self) -> i64 {
        match self.unit {
            TimeUnit::Seconds => self.value * 1000,
            TimeUnit::Minutes => self.value * 60 * 1000,
            TimeUnit::Hours => self.value * 60 * 60 * 1000,
            TimeUnit::Days => self.value * 24 * 60 * 60 * 1000,
            TimeUnit::Weeks => self.value * 7 * 24 * 60 * 60 * 1000,
        }
    }
}

impl std::fmt::Display for TimeInterval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.value, self.unit)
    }
}

/// Time unit for intervals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeUnit {
    /// Seconds.
    Seconds,
    /// Minutes.
    Minutes,
    /// Hours.
    Hours,
    /// Days.
    Days,
    /// Weeks.
    Weeks,
}

impl std::fmt::Display for TimeUnit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TimeUnit::Seconds => write!(f, "SECONDS"),
            TimeUnit::Minutes => write!(f, "MINUTES"),
            TimeUnit::Hours => write!(f, "HOURS"),
            TimeUnit::Days => write!(f, "DAYS"),
            TimeUnit::Weeks => write!(f, "WEEKS"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_temporal_clause_as_of() {
        let clause = TemporalClause::as_of(Timestamp::Now);
        assert!(matches!(clause, TemporalClause::AsOf(Timestamp::Now)));
    }

    #[test]
    fn test_temporal_clause_during() {
        let clause = TemporalClause::during(Timestamp::epoch(1000), Timestamp::epoch(2000));
        if let TemporalClause::During { from, to } = clause {
            assert_eq!(from, Timestamp::Epoch(1000));
            assert_eq!(to, Timestamp::Epoch(2000));
        } else {
            panic!("Expected During clause");
        }
    }

    #[test]
    fn test_temporal_clause_versions() {
        let clause = TemporalClause::versions();
        assert!(matches!(
            clause,
            TemporalClause::Versions { limit: None }
        ));

        let clause = TemporalClause::versions_limit(10);
        assert!(matches!(
            clause,
            TemporalClause::Versions { limit: Some(10) }
        ));
    }

    #[test]
    fn test_temporal_clause_validate_valid() {
        let clause = TemporalClause::during(Timestamp::epoch(1000), Timestamp::epoch(2000));
        assert!(clause.validate().is_ok());
    }

    #[test]
    fn test_temporal_clause_validate_invalid() {
        let clause = TemporalClause::during(Timestamp::epoch(2000), Timestamp::epoch(1000));
        assert!(clause.validate().is_err());
    }

    #[test]
    fn test_timestamp_epoch() {
        let ts = Timestamp::epoch(1706284800000);
        assert_eq!(ts.resolve().unwrap(), 1706284800000);
    }

    #[test]
    fn test_timestamp_datetime() {
        let dt = DateTime::parse_from_rfc3339("2024-01-26T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let ts = Timestamp::datetime(dt);
        assert_eq!(ts.resolve().unwrap(), dt.timestamp_millis());
    }

    #[test]
    fn test_timestamp_now() {
        let ts = Timestamp::now();
        assert!(ts.is_now());
        let resolved = ts.resolve().unwrap();
        // Should be close to current time
        let now = Utc::now().timestamp_millis();
        assert!((resolved - now).abs() < 1000);
    }

    #[test]
    fn test_timestamp_relative_add() {
        let ts = Timestamp::relative(
            Timestamp::epoch(1000000),
            TimeOffset::add(TimeInterval::hours(1)),
        );
        assert!(ts.is_relative());
        assert_eq!(ts.resolve().unwrap(), 1000000 + 3600000);
    }

    #[test]
    fn test_timestamp_relative_subtract() {
        let ts = Timestamp::relative(
            Timestamp::epoch(1000000),
            TimeOffset::subtract(TimeInterval::hours(1)),
        );
        assert_eq!(ts.resolve().unwrap(), 1000000 - 3600000);
    }

    #[test]
    fn test_time_offset_new() {
        let offset = TimeOffset::new(OffsetDirection::Add, TimeInterval::days(7));
        assert_eq!(offset.direction, OffsetDirection::Add);
        assert_eq!(offset.interval.value, 7);
        assert_eq!(offset.interval.unit, TimeUnit::Days);
    }

    #[test]
    fn test_offset_direction_display() {
        assert_eq!(format!("{}", OffsetDirection::Add), "+");
        assert_eq!(format!("{}", OffsetDirection::Subtract), "-");
    }

    #[test]
    fn test_time_interval_constructors() {
        assert_eq!(TimeInterval::seconds(30).to_millis(), 30_000);
        assert_eq!(TimeInterval::minutes(5).to_millis(), 300_000);
        assert_eq!(TimeInterval::hours(2).to_millis(), 7_200_000);
        assert_eq!(TimeInterval::days(1).to_millis(), 86_400_000);
        assert_eq!(TimeInterval::weeks(1).to_millis(), 604_800_000);
    }

    #[test]
    fn test_time_interval_to_duration() {
        let interval = TimeInterval::hours(2);
        let duration = interval.to_duration();
        assert_eq!(duration.num_hours(), 2);
    }

    #[test]
    fn test_time_interval_display() {
        let interval = TimeInterval::hours(3);
        assert_eq!(format!("{}", interval), "3 HOURS");
    }

    #[test]
    fn test_time_unit_display() {
        assert_eq!(format!("{}", TimeUnit::Seconds), "SECONDS");
        assert_eq!(format!("{}", TimeUnit::Minutes), "MINUTES");
        assert_eq!(format!("{}", TimeUnit::Hours), "HOURS");
        assert_eq!(format!("{}", TimeUnit::Days), "DAYS");
        assert_eq!(format!("{}", TimeUnit::Weeks), "WEEKS");
    }

    #[test]
    fn test_serialization_round_trip() {
        let clause = TemporalClause::AsOf(Timestamp::Relative {
            base: Box::new(Timestamp::Now),
            offset: TimeOffset {
                direction: OffsetDirection::Subtract,
                interval: TimeInterval::hours(1),
            },
        });

        let json = serde_json::to_string(&clause).unwrap();
        let restored: TemporalClause = serde_json::from_str(&json).unwrap();
        assert_eq!(clause, restored);
    }
}
