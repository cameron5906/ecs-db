# TICKET-10-009: Temporal Query Executor

## Overview

Implement the `TemporalQueryExecutor` that handles time-based queries including AsOf (point-in-time), During (time range), and version chain navigation. This enables querying historical states of entities and tracking changes over time.

## Goals

- Implement AsOf queries for point-in-time snapshots
- Implement During queries for time range retrieval
- Support version chain navigation
- Enable temporal joins and comparisons
- Optimize historical data access patterns

## Technical Design

### Temporal Query Types

```rust
use std::time::SystemTime;
use std::sync::Arc;

/// Temporal query specification
#[derive(Debug, Clone)]
pub enum TemporalQuery {
    /// Query at a specific point in time
    AsOf {
        /// Timestamp or version
        point: TemporalPoint,
    },

    /// Query across a time range
    During {
        /// Start of range (inclusive)
        start: TemporalPoint,
        /// End of range (exclusive)
        end: TemporalPoint,
        /// Whether to return all versions or just the latest
        all_versions: bool,
    },

    /// Query the current (latest) version
    Current,

    /// Query a specific version number
    Version(u64),

    /// Query version history
    History {
        /// Maximum number of versions to return
        limit: Option<usize>,
    },
}

/// Point in time specification
#[derive(Debug, Clone, Copy)]
pub enum TemporalPoint {
    /// Wall clock timestamp
    Timestamp(SystemTime),

    /// Database version number
    Version(u64),

    /// Transaction ID
    TransactionId(u64),
}

impl TemporalPoint {
    pub fn now() -> Self {
        Self::Timestamp(SystemTime::now())
    }

    pub fn from_version(version: u64) -> Self {
        Self::Version(version)
    }
}

/// Result with version information
#[derive(Debug, Clone)]
pub struct VersionedEntity {
    pub entity_id: EntityId,
    pub version: u64,
    pub timestamp: Option<SystemTime>,
    pub is_deleted: bool,
}

/// Version chain entry
#[derive(Debug, Clone)]
pub struct VersionEntry {
    pub version: u64,
    pub timestamp: SystemTime,
    pub transaction_id: u64,
    pub operation: VersionOperation,
}

#[derive(Debug, Clone, Copy)]
pub enum VersionOperation {
    Create,
    Update,
    Delete,
}
```

### Version Index Interface

```rust
/// Interface for version/temporal lookups
pub trait VersionIndex: Send + Sync {
    /// Resolve a temporal point to a version number
    fn resolve_version(&self, point: &TemporalPoint) -> Result<u64, QueryError>;

    /// Get entity version at a specific snapshot
    fn get_entity_at_version(
        &self,
        entity_id: EntityId,
        version: u64,
    ) -> Result<Option<VersionedEntity>, QueryError>;

    /// Get all entity versions in a range
    fn get_entity_versions_in_range(
        &self,
        entity_id: EntityId,
        start_version: u64,
        end_version: u64,
    ) -> Result<Vec<VersionedEntity>, QueryError>;

    /// Get version history for an entity
    fn get_version_history(
        &self,
        entity_id: EntityId,
        limit: Option<usize>,
    ) -> Result<Vec<VersionEntry>, QueryError>;

    /// Get all entities that changed in a version range
    fn get_changed_entities(
        &self,
        start_version: u64,
        end_version: u64,
    ) -> Result<Vec<EntityId>, QueryError>;

    /// Check if entity existed at version
    fn entity_existed_at(
        &self,
        entity_id: EntityId,
        version: u64,
    ) -> Result<bool, QueryError>;
}
```

### AsOf Executor

```rust
/// Executor for point-in-time queries
pub struct AsOfExecutor {
    /// Source executor
    source: Box<dyn PlanExecutor>,

    /// Version index
    version_index: Arc<dyn VersionIndex>,

    /// Target version (resolved from temporal point)
    target_version: u64,

    /// Original temporal point
    temporal_point: TemporalPoint,

    /// Statistics
    stats: TemporalStats,
}

#[derive(Debug, Default)]
struct TemporalStats {
    entities_processed: usize,
    entities_found: usize,
    entities_not_exists: usize,
    versions_resolved: usize,
    execution_time: Duration,
}

impl AsOfExecutor {
    pub fn new(
        source: Box<dyn PlanExecutor>,
        version_index: Arc<dyn VersionIndex>,
        point: TemporalPoint,
    ) -> Result<Self, QueryError> {
        let target_version = version_index.resolve_version(&point)?;

        Ok(Self {
            source,
            version_index,
            target_version,
            temporal_point: point,
            stats: TemporalStats::default(),
        })
    }

    fn filter_to_version(&self, entity_id: EntityId) -> Result<Option<VersionedEntity>, QueryError> {
        self.version_index.get_entity_at_version(entity_id, self.target_version)
    }
}

impl PlanExecutor for AsOfExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        let start = Instant::now();

        loop {
            match self.source.next_batch()? {
                Some(batch) => {
                    self.stats.entities_processed += batch.len();

                    let mut valid_ids = Vec::with_capacity(batch.len());

                    for entity_id in batch.entity_ids {
                        match self.filter_to_version(entity_id)? {
                            Some(versioned) if !versioned.is_deleted => {
                                self.stats.entities_found += 1;
                                valid_ids.push(entity_id);
                            }
                            _ => {
                                self.stats.entities_not_exists += 1;
                            }
                        }
                    }

                    if !valid_ids.is_empty() {
                        self.stats.execution_time += start.elapsed();
                        return Ok(Some(EntityBatch::new(valid_ids)));
                    }
                }
                None => {
                    self.stats.execution_time += start.elapsed();
                    return Ok(None);
                }
            }
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.source.reset()?;
        self.stats = TemporalStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: format!("AsOf(v{})", self.target_version),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.entities_processed,
            rows_output: self.stats.entities_found,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.source.estimated_cardinality()
    }
}
```

### During Executor

```rust
/// Executor for time range queries
pub struct DuringExecutor {
    /// Source executor
    source: Box<dyn PlanExecutor>,

    /// Version index
    version_index: Arc<dyn VersionIndex>,

    /// Start version (inclusive)
    start_version: u64,

    /// End version (exclusive)
    end_version: u64,

    /// Whether to return all versions
    all_versions: bool,

    /// Pending version results for current entity
    pending_versions: VecDeque<VersionedEntity>,

    /// Statistics
    stats: TemporalStats,
}

impl DuringExecutor {
    pub fn new(
        source: Box<dyn PlanExecutor>,
        version_index: Arc<dyn VersionIndex>,
        start: TemporalPoint,
        end: TemporalPoint,
        all_versions: bool,
    ) -> Result<Self, QueryError> {
        let start_version = version_index.resolve_version(&start)?;
        let end_version = version_index.resolve_version(&end)?;

        Ok(Self {
            source,
            version_index,
            start_version,
            end_version,
            all_versions,
            pending_versions: VecDeque::new(),
            stats: TemporalStats::default(),
        })
    }

    fn get_versions_in_range(
        &self,
        entity_id: EntityId,
    ) -> Result<Vec<VersionedEntity>, QueryError> {
        self.version_index.get_entity_versions_in_range(
            entity_id,
            self.start_version,
            self.end_version,
        )
    }
}

impl PlanExecutor for DuringExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        let start = Instant::now();
        let batch_size = DEFAULT_BATCH_SIZE;

        let mut result_ids = Vec::with_capacity(batch_size);

        // First, drain any pending versions
        while result_ids.len() < batch_size && !self.pending_versions.is_empty() {
            if let Some(versioned) = self.pending_versions.pop_front() {
                if !versioned.is_deleted {
                    result_ids.push(versioned.entity_id);
                }
            }
        }

        // Then process more source entities
        while result_ids.len() < batch_size {
            match self.source.next_batch()? {
                Some(batch) => {
                    self.stats.entities_processed += batch.len();

                    for entity_id in batch.entity_ids {
                        let versions = self.get_versions_in_range(entity_id)?;
                        self.stats.versions_resolved += versions.len();

                        if self.all_versions {
                            // Queue all versions
                            for v in versions {
                                if !v.is_deleted {
                                    if result_ids.len() < batch_size {
                                        result_ids.push(v.entity_id);
                                    } else {
                                        self.pending_versions.push_back(v);
                                    }
                                }
                            }
                        } else {
                            // Only return latest version in range
                            if let Some(latest) = versions.into_iter().filter(|v| !v.is_deleted).last() {
                                self.stats.entities_found += 1;
                                result_ids.push(latest.entity_id);
                            }
                        }
                    }
                }
                None => break,
            }
        }

        self.stats.execution_time += start.elapsed();

        if result_ids.is_empty() && self.pending_versions.is_empty() {
            Ok(None)
        } else {
            Ok(Some(EntityBatch::new(result_ids)))
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.source.reset()?;
        self.pending_versions.clear();
        self.stats = TemporalStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: format!("During(v{}..v{})", self.start_version, self.end_version),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.entities_processed,
            rows_output: self.stats.entities_found,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.source.estimated_cardinality().map(|c| {
            if self.all_versions {
                c * 2 // Estimate average versions per entity
            } else {
                c
            }
        })
    }
}
```

### Version History Executor

```rust
/// Executor that retrieves version history for entities
pub struct VersionHistoryExecutor {
    /// Source executor
    source: Box<dyn PlanExecutor>,

    /// Version index
    version_index: Arc<dyn VersionIndex>,

    /// Maximum versions per entity
    version_limit: Option<usize>,

    /// Current entity being processed
    current_entity: Option<EntityId>,

    /// Pending history entries
    pending_history: VecDeque<VersionEntry>,

    /// Statistics
    stats: TemporalStats,
}

impl VersionHistoryExecutor {
    pub fn new(
        source: Box<dyn PlanExecutor>,
        version_index: Arc<dyn VersionIndex>,
        limit: Option<usize>,
    ) -> Self {
        Self {
            source,
            version_index,
            version_limit: limit,
            current_entity: None,
            pending_history: VecDeque::new(),
            stats: TemporalStats::default(),
        }
    }
}

/// Version history result with entity context
#[derive(Debug, Clone)]
pub struct HistoryResult {
    pub entity_id: EntityId,
    pub entries: Vec<VersionEntry>,
}

impl PlanExecutor for VersionHistoryExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        let start = Instant::now();

        loop {
            match self.source.next_batch()? {
                Some(batch) => {
                    self.stats.entities_processed += batch.len();

                    // For history, we just return the source entities
                    // The history data would be retrieved separately
                    self.stats.entities_found += batch.len();
                    self.stats.execution_time += start.elapsed();
                    return Ok(Some(batch));
                }
                None => {
                    self.stats.execution_time += start.elapsed();
                    return Ok(None);
                }
            }
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.source.reset()?;
        self.current_entity = None;
        self.pending_history.clear();
        self.stats = TemporalStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "VersionHistory".to_string(),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.entities_processed,
            rows_output: self.stats.entities_found,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.source.estimated_cardinality()
    }
}
```

### Temporal Difference Executor

```rust
/// Executor that finds entities that changed between two versions
pub struct TemporalDiffExecutor {
    /// Version index
    version_index: Arc<dyn VersionIndex>,

    /// Start version
    from_version: u64,

    /// End version
    to_version: u64,

    /// Changed entities iterator
    changed_iter: Option<std::vec::IntoIter<EntityId>>,

    /// Batch size
    batch_size: usize,

    /// Statistics
    stats: TemporalStats,
}

impl TemporalDiffExecutor {
    pub fn new(
        version_index: Arc<dyn VersionIndex>,
        from: TemporalPoint,
        to: TemporalPoint,
    ) -> Result<Self, QueryError> {
        let from_version = version_index.resolve_version(&from)?;
        let to_version = version_index.resolve_version(&to)?;

        Ok(Self {
            version_index,
            from_version,
            to_version,
            changed_iter: None,
            batch_size: DEFAULT_BATCH_SIZE,
            stats: TemporalStats::default(),
        })
    }
}

impl PlanExecutor for TemporalDiffExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        let start = Instant::now();

        // Initialize on first call
        if self.changed_iter.is_none() {
            let changed = self.version_index.get_changed_entities(
                self.from_version,
                self.to_version,
            )?;

            self.stats.entities_found = changed.len();
            self.changed_iter = Some(changed.into_iter());
        }

        let iter = self.changed_iter.as_mut().unwrap();
        let batch: Vec<EntityId> = iter.take(self.batch_size).collect();

        self.stats.execution_time += start.elapsed();

        if batch.is_empty() {
            Ok(None)
        } else {
            self.stats.entities_processed += batch.len();
            Ok(Some(EntityBatch::new(batch)))
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.changed_iter = None;
        self.stats = TemporalStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: format!("TemporalDiff(v{}..v{})", self.from_version, self.to_version),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.entities_processed,
            rows_output: self.stats.entities_found,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        None // Cannot estimate without scanning
    }
}
```

### Builder

```rust
pub struct TemporalQueryBuilder {
    source: Option<Box<dyn PlanExecutor>>,
    version_index: Arc<dyn VersionIndex>,
    query: TemporalQuery,
}

impl TemporalQueryBuilder {
    pub fn new(version_index: Arc<dyn VersionIndex>) -> Self {
        Self {
            source: None,
            version_index,
            query: TemporalQuery::Current,
        }
    }

    pub fn source(mut self, source: Box<dyn PlanExecutor>) -> Self {
        self.source = Some(source);
        self
    }

    pub fn as_of(mut self, point: TemporalPoint) -> Self {
        self.query = TemporalQuery::AsOf { point };
        self
    }

    pub fn as_of_timestamp(mut self, timestamp: SystemTime) -> Self {
        self.query = TemporalQuery::AsOf {
            point: TemporalPoint::Timestamp(timestamp),
        };
        self
    }

    pub fn as_of_version(mut self, version: u64) -> Self {
        self.query = TemporalQuery::AsOf {
            point: TemporalPoint::Version(version),
        };
        self
    }

    pub fn during(mut self, start: TemporalPoint, end: TemporalPoint) -> Self {
        self.query = TemporalQuery::During {
            start,
            end,
            all_versions: false,
        };
        self
    }

    pub fn during_all_versions(mut self, start: TemporalPoint, end: TemporalPoint) -> Self {
        self.query = TemporalQuery::During {
            start,
            end,
            all_versions: true,
        };
        self
    }

    pub fn history(mut self, limit: Option<usize>) -> Self {
        self.query = TemporalQuery::History { limit };
        self
    }

    pub fn build(self) -> Result<Box<dyn PlanExecutor>, QueryError> {
        let source = self.source.ok_or_else(|| {
            QueryError::InvalidPlan("Source executor required for temporal query".into())
        })?;

        match self.query {
            TemporalQuery::AsOf { point } => {
                Ok(Box::new(AsOfExecutor::new(source, self.version_index, point)?))
            }
            TemporalQuery::During { start, end, all_versions } => {
                Ok(Box::new(DuringExecutor::new(
                    source,
                    self.version_index,
                    start,
                    end,
                    all_versions,
                )?))
            }
            TemporalQuery::Current => {
                Ok(source) // No temporal filter needed
            }
            TemporalQuery::Version(version) => {
                Ok(Box::new(AsOfExecutor::new(
                    source,
                    self.version_index,
                    TemporalPoint::Version(version),
                )?))
            }
            TemporalQuery::History { limit } => {
                Ok(Box::new(VersionHistoryExecutor::new(
                    source,
                    self.version_index,
                    limit,
                )))
            }
        }
    }
}
```

## Implementation Tasks

1. **Core Types** (1 hour)
   - Define temporal query types
   - Define version index interface
   - Add timestamp utilities

2. **AsOf Executor** (2 hours)
   - Implement point-in-time filtering
   - Add version resolution
   - Handle deleted entities

3. **During Executor** (3 hours)
   - Implement range queries
   - Support all-versions mode
   - Handle version chain

4. **Version History** (2 hours)
   - Implement history retrieval
   - Add version limit support

5. **Temporal Diff** (2 hours)
   - Implement change detection
   - Optimize for sparse changes

6. **Builder & Testing** (2 hours)
   - Implement builder pattern
   - Unit tests
   - Integration tests

## Acceptance Criteria

- [ ] AsOf queries return correct point-in-time data
- [ ] During queries return entities in time range
- [ ] Version history is retrievable
- [ ] Deleted entities are handled correctly
- [ ] Temporal diff finds changed entities
- [ ] All tests pass with >90% coverage

## Dependencies

- TICKET-10-002: Iterator-Based Execution Model
- Sprint 8: Version management

## Estimated Effort

**Total: 12 hours**

## Labels

`sprint-10` `query-executor` `temporal` `versioning` `history`
