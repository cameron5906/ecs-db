# TICKET-12-001: ecsdb-temporal Crate Setup

## Metadata
- **Sprint:** 12
- **Priority:** P0
- **Complexity:** S
- **Depends On:** TICKET-11-001
- **Blocks:** TICKET-12-002, TICKET-12-003, TICKET-12-005

## Description
Create the `ecsdb-temporal` crate that provides temporal query capabilities and historical entity state management. This crate enables point-in-time queries, range queries over entity history, and change detection within time ranges.

## Acceptance Criteria
- [ ] Crate created with proper Cargo.toml configuration
- [ ] Module structure defined for temporal subsystems
- [ ] Error types defined for temporal operations
- [ ] Re-exports configured in lib.rs
- [ ] Integration with workspace Cargo.toml

## Technical Details

### Cargo.toml
```toml
[package]
name = "ecsdb-temporal"
version = "0.1.0"
edition = "2021"
description = "Temporal query support for ECSdb"
license = "MIT OR Apache-2.0"

[dependencies]
ecsdb-core = { path = "../ecsdb-core" }
ecsdb-storage = { path = "../ecsdb-storage" }
ecsdb-txn = { path = "../ecsdb-txn" }

thiserror = "1.0"
serde = { version = "1.0", features = ["derive"] }
serde_json = "1.0"
json-patch = "1.0"
chrono = { version = "0.4", features = ["serde"] }
uuid = { version = "1.0", features = ["v4", "serde"] }
parking_lot = "0.12"
tracing = "0.1"

[dev-dependencies]
tempfile = "3.0"
proptest = "1.0"

[[bench]]
name = "temporal_benchmarks"
harness = false
```

### Module Structure
```rust
// ecsdb-temporal/src/lib.rs

pub mod error;
pub mod checkpoint;
pub mod storage;
pub mod delta;
pub mod query;
pub mod index;
pub mod retention;

pub use error::{TemporalError, TemporalResult};
pub use checkpoint::{Checkpoint, CheckpointId};
pub use storage::CheckpointStorage;
pub use delta::{Delta, DeltaEncoder, MergePatch};
pub use query::{AsOfQuery, DuringQuery, ChangedQuery, TemporalQueryExecutor};
pub use index::TemporalIndex;
pub use retention::RetentionPolicy;

pub const DEFAULT_CHECKPOINT_INTERVAL_MS: u64 = 1000;

pub const MAX_DELTA_CHAIN_LENGTH: usize = 100;
```

### Error Types
```rust
// ecsdb-temporal/src/error.rs

use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum TemporalError {
    #[error("Checkpoint not found: {0}")]
    CheckpointNotFound(CheckpointId),

    #[error("Entity {0} has no history at timestamp {1}")]
    NoHistoryAtTimestamp(Uuid, i64),

    #[error("Invalid time range: start {0} > end {1}")]
    InvalidTimeRange(i64, i64),

    #[error("Failed to apply delta: {0}")]
    DeltaApplicationFailed(String),

    #[error("Failed to compute delta: {0}")]
    DeltaComputationFailed(String),

    #[error("Storage error: {0}")]
    StorageError(String),

    #[error("Serialization error: {0}")]
    SerializationError(String),

    #[error("Index error: {0}")]
    IndexError(String),

    #[error("Query execution error: {0}")]
    QueryError(String),

    #[error("Internal error: {0}")]
    Internal(String),
}

pub type TemporalResult<T> = Result<T, TemporalError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CheckpointId(pub u64);

impl CheckpointId {
    pub fn new(id: u64) -> Self {
        Self(id)
    }

    pub fn as_u64(self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for CheckpointId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "checkpoint:{}", self.0)
    }
}
```

### Timestamp Types
```rust
// ecsdb-temporal/src/lib.rs (timestamp section)

use chrono::{DateTime, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(i64);

impl Timestamp {
    pub fn now() -> Self {
        Self(Utc::now().timestamp_millis())
    }

    pub fn from_millis(millis: i64) -> Self {
        Self(millis)
    }

    pub fn as_millis(self) -> i64 {
        self.0
    }

    pub fn from_datetime(dt: DateTime<Utc>) -> Self {
        Self(dt.timestamp_millis())
    }

    pub fn to_datetime(self) -> Option<DateTime<Utc>> {
        DateTime::from_timestamp_millis(self.0)
    }

    pub fn is_before(self, other: Self) -> bool {
        self.0 < other.0
    }

    pub fn is_after(self, other: Self) -> bool {
        self.0 > other.0
    }

    pub fn duration_since(self, other: Self) -> std::time::Duration {
        let diff = (self.0 - other.0).max(0) as u64;
        std::time::Duration::from_millis(diff)
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeRange {
    pub start: Timestamp,
    pub end: Timestamp,
}

impl TimeRange {
    pub fn new(start: Timestamp, end: Timestamp) -> TemporalResult<Self> {
        if start.0 > end.0 {
            return Err(TemporalError::InvalidTimeRange(start.0, end.0));
        }
        Ok(Self { start, end })
    }

    pub fn contains(&self, ts: Timestamp) -> bool {
        ts.0 >= self.start.0 && ts.0 < self.end.0
    }

    pub fn overlaps(&self, other: &TimeRange) -> bool {
        self.start.0 < other.end.0 && other.start.0 < self.end.0
    }

    pub fn duration(&self) -> std::time::Duration {
        self.end.duration_since(self.start)
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-temporal/Cargo.toml` | Create | Crate manifest |
| `ecsdb-temporal/src/lib.rs` | Create | Crate root with re-exports |
| `ecsdb-temporal/src/error.rs` | Create | Error types |
| `Cargo.toml` (workspace) | Modify | Add ecsdb-temporal to members |

## Testing Requirements
- [ ] Crate compiles with no warnings
- [ ] All module stubs resolve correctly
- [ ] Timestamp operations verified

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] Module structure in place
- [ ] Error types documented
- [ ] Workspace integration complete
