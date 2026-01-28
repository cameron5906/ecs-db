//! Temporal query executor integration.
//!
//! This module bridges the logical query plan (PlanSet) temporal variants
//! to the physical temporal executors in ecsdb-temporal.
//!
//! # PlanExecutor-Based Temporal Types
//!
//! This module also provides streaming `PlanExecutor` implementations:
//!
//! - [`TemporalAsOfExecutor`]: Point-in-time filtering with batched output
//! - [`TemporalDuringExecutor`]: Time range queries with version streaming
//! - [`VersionHistoryPlanExecutor`]: Version history retrieval
//! - [`TemporalDiffPlanExecutor`]: Change detection between versions
//! - [`TemporalPlanBuilder`]: Fluent builder for temporal executors

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use uuid::Uuid;

use ecsdb_temporal::{
    AsOfExecutor, AsOfQuery, ChangedExecutor, ChangedQuery, ChangedResult, ChangeTypeFilter,
    CheckpointStorageTrait, DuringExecutor, DuringQuery, Timestamp, TimeRange,
};

use crate::plan::PlanSet;

use super::plan_executor::{EntityBatch, PlanExecutor};
use super::query::{NodeExecutionStats, QueryError, QueryResult};
use super::vectorized::DEFAULT_BATCH_SIZE;
use super::{ExecutorError, ExecutorResult};

/// The type of temporal query being executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TemporalQueryType {
    /// Point-in-time query (AS OF).
    AsOf,
    /// Range query (DURING).
    During,
    /// Change detection query (CHANGED).
    Changed,
}

/// Result of executing a temporal query.
///
/// Provides a unified result type that works across all temporal query types.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemporalExecutionResult {
    /// The entity this result pertains to.
    pub entity_id: Uuid,
    /// The timestamp associated with this result.
    pub timestamp: i64,
    /// Component data as JSON (for AsOf/During queries).
    pub components: Option<JsonValue>,
    /// Checkpoint ID if applicable.
    pub checkpoint_id: Option<u64>,
    /// The type of query that produced this result.
    pub query_type: TemporalQueryType,
    /// For Changed queries, the changes detected.
    pub changes: Option<ChangedResult>,
}

impl TemporalExecutionResult {
    /// Create a result from an AsOf query.
    fn from_asof(
        entity_id: Uuid,
        timestamp: i64,
        components: JsonValue,
        checkpoint_id: Option<u64>,
    ) -> Self {
        Self {
            entity_id,
            timestamp,
            components: Some(components),
            checkpoint_id,
            query_type: TemporalQueryType::AsOf,
            changes: None,
        }
    }

    /// Create a result from a During query checkpoint.
    fn from_during(
        entity_id: Uuid,
        timestamp: i64,
        components: JsonValue,
        checkpoint_id: u64,
    ) -> Self {
        Self {
            entity_id,
            timestamp,
            components: Some(components),
            checkpoint_id: Some(checkpoint_id),
            query_type: TemporalQueryType::During,
            changes: None,
        }
    }

    /// Create a result from a Changed query.
    fn from_changed(result: ChangedResult) -> Self {
        let timestamp = result
            .changes
            .first()
            .map(|c| c.timestamp.as_millis())
            .unwrap_or(0);

        Self {
            entity_id: result.entity_id,
            timestamp,
            components: None,
            checkpoint_id: None,
            query_type: TemporalQueryType::Changed,
            changes: Some(result),
        }
    }
}

/// Temporal query executor bridging PlanSet to ecsdb-temporal executors.
///
/// This executor takes temporal plan nodes (AsOf, During, Changed) and
/// executes them using the appropriate temporal executor from ecsdb-temporal.
pub struct TemporalExecutor<S: CheckpointStorageTrait> {
    storage: Arc<S>,
}

impl<S: CheckpointStorageTrait> TemporalExecutor<S> {
    /// Create a new temporal executor with the given checkpoint storage.
    pub fn new(storage: Arc<S>) -> Self {
        Self { storage }
    }

    /// Execute a temporal PlanSet and return results.
    ///
    /// Only processes temporal plan variants (AsOf, During, Changed).
    /// Returns an error for non-temporal plans.
    pub fn execute_plan(&self, plan: &PlanSet) -> ExecutorResult<Vec<TemporalExecutionResult>> {
        match plan {
            PlanSet::AsOf { timestamp, inner } => self.execute_as_of(*timestamp, inner),
            PlanSet::During { from, to, inner } => self.execute_during(*from, *to, inner),
            PlanSet::Changed {
                from,
                to,
                components,
            } => self.execute_changed(*from, *to, components.clone(), None),
            _ => Err(ExecutorError::NotTemporalPlan),
        }
    }

    /// Execute an AS OF query at a specific timestamp.
    ///
    /// The inner plan must provide entity IDs (via IdScan or similar).
    pub fn execute_as_of(
        &self,
        timestamp: i64,
        inner: &PlanSet,
    ) -> ExecutorResult<Vec<TemporalExecutionResult>> {
        let entity_ids = self.extract_entity_ids(inner)?;

        if entity_ids.is_empty() {
            return Err(ExecutorError::NoEntityIds);
        }

        let executor = AsOfExecutor::new(self.storage.clone());
        let query = AsOfQuery::new(Timestamp::from_millis(timestamp)).for_entities(entity_ids);

        let results = executor
            .execute(&query)
            .map_err(|e| ExecutorError::TemporalFailed(e.to_string()))?;

        Ok(results
            .into_iter()
            .map(|r| {
                let components =
                    serde_json::to_value(&r.state.components).unwrap_or(JsonValue::Null);
                TemporalExecutionResult::from_asof(
                    r.entity_id,
                    r.timestamp.as_millis(),
                    components,
                    r.checkpoint_id,
                )
            })
            .collect())
    }

    /// Execute a DURING query over a time range.
    ///
    /// Returns all versions of entities within the specified range.
    pub fn execute_during(
        &self,
        from: i64,
        to: i64,
        inner: &PlanSet,
    ) -> ExecutorResult<Vec<TemporalExecutionResult>> {
        let entity_ids = self.extract_entity_ids(inner)?;

        if entity_ids.is_empty() {
            return Err(ExecutorError::NoEntityIds);
        }

        let time_range = TimeRange::new(Timestamp::from_millis(from), Timestamp::from_millis(to))
            .map_err(|e| ExecutorError::InvalidTimeRange(e.to_string()))?;

        let executor = DuringExecutor::new(self.storage.clone());
        let query = DuringQuery::from_range(time_range).for_entities(entity_ids);

        let results = executor
            .execute(&query)
            .map_err(|e| ExecutorError::TemporalFailed(e.to_string()))?;

        let mut execution_results = Vec::new();
        for during_result in results {
            for checkpoint in during_result.checkpoints {
                let components =
                    serde_json::to_value(&checkpoint.state.components).unwrap_or(JsonValue::Null);
                execution_results.push(TemporalExecutionResult::from_during(
                    during_result.entity_id,
                    checkpoint.timestamp.as_millis(),
                    components,
                    checkpoint.checkpoint_id,
                ));
            }
        }

        Ok(execution_results)
    }

    /// Execute a CHANGED query to detect property changes.
    ///
    /// Since Changed is a leaf node in PlanSet, entity IDs must be provided
    /// separately if not scanning all entities.
    pub fn execute_changed(
        &self,
        from: i64,
        to: i64,
        components: Option<Vec<String>>,
        entity_ids: Option<Vec<Uuid>>,
    ) -> ExecutorResult<Vec<TemporalExecutionResult>> {
        TimeRange::new(Timestamp::from_millis(from), Timestamp::from_millis(to))
            .map_err(|e| ExecutorError::InvalidTimeRange(e.to_string()))?;

        let ids = entity_ids.unwrap_or_default();

        if ids.is_empty() {
            return Err(ExecutorError::NoEntityIds);
        }

        let executor = ChangedExecutor::new(self.storage.clone());
        let mut query = ChangedQuery::new(
            Timestamp::from_millis(from),
            Timestamp::from_millis(to),
            ids,
        )
        .map_err(|e| ExecutorError::InvalidTimeRange(e.to_string()))?;

        if let Some(comp_filter) = components {
            query.component_filter = Some(comp_filter);
        }

        query.change_types = ChangeTypeFilter::all();
        query.include_values = true;

        let results = executor
            .execute(&query)
            .map_err(|e| ExecutorError::TemporalFailed(e.to_string()))?;

        Ok(results
            .into_iter()
            .map(TemporalExecutionResult::from_changed)
            .collect())
    }

    /// Execute a Changed query with explicit entity IDs.
    ///
    /// This is a convenience method for when you have entity IDs separate
    /// from the plan (since Changed is a leaf node).
    pub fn execute_changed_with_ids(
        &self,
        plan: &PlanSet,
        entity_ids: Vec<Uuid>,
    ) -> ExecutorResult<Vec<TemporalExecutionResult>> {
        match plan {
            PlanSet::Changed {
                from,
                to,
                components,
            } => self.execute_changed(*from, *to, components.clone(), Some(entity_ids)),
            _ => Err(ExecutorError::NotTemporalPlan),
        }
    }

    /// Extract entity IDs from a source plan.
    ///
    /// Currently only supports IdScan plans. Other plan types would require
    /// additional execution infrastructure.
    fn extract_entity_ids(&self, plan: &PlanSet) -> ExecutorResult<Vec<Uuid>> {
        match plan {
            PlanSet::IdScan(ids) => Ok(ids.clone()),
            PlanSet::Base => Err(ExecutorError::FullScanNotSupported),
            PlanSet::ComponentFilter { .. } => Err(ExecutorError::UnsupportedSourcePlan),
            PlanSet::Union(_) => Err(ExecutorError::UnsupportedSourcePlan),
            PlanSet::Intersect(_) => Err(ExecutorError::UnsupportedSourcePlan),
            PlanSet::Except { .. } => Err(ExecutorError::UnsupportedSourcePlan),
            PlanSet::HasRelationship { .. } => Err(ExecutorError::UnsupportedSourcePlan),
            PlanSet::Aggregate { .. } => Err(ExecutorError::UnsupportedSourcePlan),
            PlanSet::OwnedBy { .. } => Err(ExecutorError::UnsupportedSourcePlan),
            PlanSet::CreatedBy { .. } => Err(ExecutorError::UnsupportedSourcePlan),
            PlanSet::Filter { .. } => Err(ExecutorError::UnsupportedSourcePlan),
            PlanSet::IndexScan { .. } => Err(ExecutorError::UnsupportedSourcePlan),
            PlanSet::AsOf { inner, .. } => self.extract_entity_ids(inner),
            PlanSet::During { inner, .. } => self.extract_entity_ids(inner),
            PlanSet::Changed { .. } => Err(ExecutorError::UnsupportedSourcePlan),
        }
    }

    /// Check if a plan is a temporal query that this executor can handle.
    pub fn is_temporal_plan(plan: &PlanSet) -> bool {
        matches!(
            plan,
            PlanSet::AsOf { .. } | PlanSet::During { .. } | PlanSet::Changed { .. }
        )
    }

    /// Get the storage reference.
    pub fn storage(&self) -> &Arc<S> {
        &self.storage
    }
}

// =============================================================================
// PlanExecutor-Based Temporal Types
// =============================================================================

/// Point in time specification for temporal queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TemporalPoint {
    /// Wall clock timestamp (milliseconds since Unix epoch).
    Timestamp(i64),
    /// Database version number.
    Version(u64),
    /// Transaction ID.
    TransactionId(u64),
}

impl TemporalPoint {
    /// Create a point for the current time.
    pub fn now() -> Self {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
            .as_millis() as i64;
        Self::Timestamp(millis)
    }

    /// Create a point from a version number.
    pub fn from_version(version: u64) -> Self {
        Self::Version(version)
    }

    /// Create a point from a timestamp in milliseconds.
    pub fn from_millis(millis: i64) -> Self {
        Self::Timestamp(millis)
    }

    /// Create a point from a SystemTime.
    pub fn from_system_time(time: SystemTime) -> Self {
        let millis = time
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
            .as_millis() as i64;
        Self::Timestamp(millis)
    }

    /// Get the timestamp value if this is a timestamp point.
    pub fn as_timestamp(&self) -> Option<i64> {
        match self {
            Self::Timestamp(t) => Some(*t),
            _ => None,
        }
    }

    /// Get the version value if this is a version point.
    pub fn as_version(&self) -> Option<u64> {
        match self {
            Self::Version(v) => Some(*v),
            _ => None,
        }
    }
}

impl Default for TemporalPoint {
    fn default() -> Self {
        Self::now()
    }
}

/// Temporal query specification for PlanExecutor-based executors.
#[derive(Debug, Clone, Default)]
pub enum TemporalPlanQuery {
    /// Query at a specific point in time.
    AsOf {
        /// Timestamp or version.
        point: TemporalPoint,
    },
    /// Query across a time range.
    During {
        /// Start of range (inclusive).
        start: TemporalPoint,
        /// End of range (exclusive).
        end: TemporalPoint,
        /// Whether to return all versions or just the latest.
        all_versions: bool,
    },
    /// Query the current (latest) version.
    #[default]
    Current,
    /// Query a specific version number.
    Version(u64),
    /// Query version history.
    History {
        /// Maximum number of versions to return.
        limit: Option<usize>,
    },
}

/// Result with version information.
#[derive(Debug, Clone)]
pub struct VersionedEntity {
    /// The entity ID.
    pub entity_id: Uuid,
    /// The version number.
    pub version: u64,
    /// Timestamp of this version.
    pub timestamp: Option<i64>,
    /// Whether this version represents a deletion.
    pub is_deleted: bool,
}

impl VersionedEntity {
    /// Create a new versioned entity.
    pub fn new(entity_id: Uuid, version: u64) -> Self {
        Self {
            entity_id,
            version,
            timestamp: None,
            is_deleted: false,
        }
    }

    /// Set the timestamp.
    pub fn with_timestamp(mut self, timestamp: i64) -> Self {
        self.timestamp = Some(timestamp);
        self
    }

    /// Mark as deleted.
    pub fn deleted(mut self) -> Self {
        self.is_deleted = true;
        self
    }
}

/// Version chain entry.
#[derive(Debug, Clone)]
pub struct VersionEntry {
    /// Version number.
    pub version: u64,
    /// Timestamp of this version.
    pub timestamp: i64,
    /// Transaction ID that created this version.
    pub transaction_id: u64,
    /// Type of operation.
    pub operation: VersionOperation,
}

/// Type of version operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VersionOperation {
    /// Entity was created.
    Create,
    /// Entity was updated.
    Update,
    /// Entity was deleted.
    Delete,
}

/// Interface for version/temporal lookups.
///
/// This trait abstracts the version index operations needed for
/// temporal queries, allowing different backend implementations.
pub trait VersionIndex: Send + Sync {
    /// Resolve a temporal point to a version number.
    fn resolve_version(&self, point: &TemporalPoint) -> QueryResult<u64>;

    /// Get entity version at a specific snapshot.
    fn get_entity_at_version(
        &self,
        entity_id: Uuid,
        version: u64,
    ) -> QueryResult<Option<VersionedEntity>>;

    /// Get all entity versions in a range.
    fn get_entity_versions_in_range(
        &self,
        entity_id: Uuid,
        start_version: u64,
        end_version: u64,
    ) -> QueryResult<Vec<VersionedEntity>>;

    /// Get version history for an entity.
    fn get_version_history(
        &self,
        entity_id: Uuid,
        limit: Option<usize>,
    ) -> QueryResult<Vec<VersionEntry>>;

    /// Get all entities that changed in a version range.
    fn get_changed_entities(
        &self,
        start_version: u64,
        end_version: u64,
    ) -> QueryResult<Vec<Uuid>>;

    /// Check if entity existed at version.
    fn entity_existed_at(&self, entity_id: Uuid, version: u64) -> QueryResult<bool>;

    /// Batch get entity versions at a specific snapshot.
    fn batch_get_entities_at_version(
        &self,
        entity_ids: &[Uuid],
        version: u64,
    ) -> QueryResult<HashMap<Uuid, VersionedEntity>> {
        let mut result = HashMap::new();
        for &id in entity_ids {
            if let Some(versioned) = self.get_entity_at_version(id, version)? {
                result.insert(id, versioned);
            }
        }
        Ok(result)
    }
}

/// Statistics for temporal plan executors.
#[derive(Debug, Clone, Default)]
pub struct TemporalPlanStats {
    /// Number of entities processed.
    pub entities_processed: usize,
    /// Number of entities found at target version.
    pub entities_found: usize,
    /// Number of entities not existing at target version.
    pub entities_not_exists: usize,
    /// Number of versions resolved.
    pub versions_resolved: usize,
    /// Total execution time.
    pub execution_time: Duration,
}

/// Executor for point-in-time queries implementing PlanExecutor.
///
/// Filters entities to return only those that existed at a specific
/// point in time (version/timestamp).
pub struct TemporalAsOfExecutor {
    /// Source executor.
    source: Box<dyn PlanExecutor>,
    /// Version index.
    version_index: Arc<dyn VersionIndex>,
    /// Target version (resolved from temporal point).
    target_version: u64,
    /// Original temporal point.
    temporal_point: TemporalPoint,
    /// Statistics.
    stats: TemporalPlanStats,
}

impl TemporalAsOfExecutor {
    /// Create a new AsOf executor.
    pub fn new(
        source: Box<dyn PlanExecutor>,
        version_index: Arc<dyn VersionIndex>,
        point: TemporalPoint,
    ) -> QueryResult<Self> {
        let target_version = version_index.resolve_version(&point)?;

        Ok(Self {
            source,
            version_index,
            target_version,
            temporal_point: point,
            stats: TemporalPlanStats::default(),
        })
    }

    /// Get the target version.
    pub fn target_version(&self) -> u64 {
        self.target_version
    }

    /// Get the temporal point.
    pub fn temporal_point(&self) -> &TemporalPoint {
        &self.temporal_point
    }

    /// Get the current statistics.
    pub fn temporal_stats(&self) -> &TemporalPlanStats {
        &self.stats
    }

    /// Filter a batch of entities to those existing at target version.
    fn filter_batch(&mut self, entity_ids: &[Uuid]) -> QueryResult<Vec<Uuid>> {
        let versioned = self
            .version_index
            .batch_get_entities_at_version(entity_ids, self.target_version)?;

        let mut valid_ids = Vec::with_capacity(entity_ids.len());
        for id in entity_ids {
            if let Some(entity) = versioned.get(id) {
                if !entity.is_deleted {
                    self.stats.entities_found += 1;
                    valid_ids.push(*id);
                } else {
                    self.stats.entities_not_exists += 1;
                }
            } else {
                self.stats.entities_not_exists += 1;
            }
        }

        Ok(valid_ids)
    }
}

impl PlanExecutor for TemporalAsOfExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        let start = Instant::now();

        loop {
            match self.source.next_batch()? {
                Some(batch) => {
                    self.stats.entities_processed += batch.len();

                    let valid_ids = self.filter_batch(&batch.entity_ids)?;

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

    fn reset(&mut self) -> QueryResult<()> {
        self.source.reset()?;
        self.stats = TemporalPlanStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: format!("AsOf(v{})", self.target_version),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.entities_processed,
            rows_output: self.stats.entities_found,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.source.estimated_cardinality()
    }
}

/// Executor for time range queries implementing PlanExecutor.
///
/// Returns entities (and optionally all their versions) within a time range.
pub struct TemporalDuringExecutor {
    /// Source executor.
    source: Box<dyn PlanExecutor>,
    /// Version index.
    version_index: Arc<dyn VersionIndex>,
    /// Start version (inclusive).
    start_version: u64,
    /// End version (exclusive).
    end_version: u64,
    /// Whether to return all versions.
    all_versions: bool,
    /// Pending version results for buffering.
    pending_results: VecDeque<Uuid>,
    /// Batch size.
    batch_size: usize,
    /// Statistics.
    stats: TemporalPlanStats,
}

impl TemporalDuringExecutor {
    /// Create a new During executor.
    pub fn new(
        source: Box<dyn PlanExecutor>,
        version_index: Arc<dyn VersionIndex>,
        start: TemporalPoint,
        end: TemporalPoint,
        all_versions: bool,
    ) -> QueryResult<Self> {
        let start_version = version_index.resolve_version(&start)?;
        let end_version = version_index.resolve_version(&end)?;

        if start_version > end_version {
            return Err(QueryError::InvalidPlan(format!(
                "Invalid time range: start {} > end {}",
                start_version, end_version
            )));
        }

        Ok(Self {
            source,
            version_index,
            start_version,
            end_version,
            all_versions,
            pending_results: VecDeque::new(),
            batch_size: DEFAULT_BATCH_SIZE,
            stats: TemporalPlanStats::default(),
        })
    }

    /// Set the batch size.
    pub fn with_batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }

    /// Get the version range.
    pub fn version_range(&self) -> (u64, u64) {
        (self.start_version, self.end_version)
    }

    /// Get the current statistics.
    pub fn temporal_stats(&self) -> &TemporalPlanStats {
        &self.stats
    }

    /// Process an entity and queue its versions.
    fn process_entity(&mut self, entity_id: Uuid) -> QueryResult<()> {
        let versions = self.version_index.get_entity_versions_in_range(
            entity_id,
            self.start_version,
            self.end_version,
        )?;

        self.stats.versions_resolved += versions.len();

        if self.all_versions {
            for v in versions {
                if !v.is_deleted {
                    self.pending_results.push_back(v.entity_id);
                    self.stats.entities_found += 1;
                }
            }
        } else if let Some(latest) = versions.into_iter().rfind(|v| !v.is_deleted) {
            self.pending_results.push_back(latest.entity_id);
            self.stats.entities_found += 1;
        }

        Ok(())
    }
}

impl PlanExecutor for TemporalDuringExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        let start = Instant::now();

        loop {
            if self.pending_results.len() >= self.batch_size {
                let batch: Vec<Uuid> = self.pending_results.drain(..self.batch_size).collect();
                self.stats.execution_time += start.elapsed();
                return Ok(Some(EntityBatch::new(batch)));
            }

            match self.source.next_batch()? {
                Some(batch) => {
                    self.stats.entities_processed += batch.len();

                    for entity_id in batch.entity_ids {
                        self.process_entity(entity_id)?;
                    }
                }
                None => {
                    self.stats.execution_time += start.elapsed();

                    if self.pending_results.is_empty() {
                        return Ok(None);
                    }

                    let batch: Vec<Uuid> = self.pending_results.drain(..).collect();
                    return Ok(Some(EntityBatch::new(batch)));
                }
            }
        }
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.source.reset()?;
        self.pending_results.clear();
        self.stats = TemporalPlanStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: format!("During(v{}..v{})", self.start_version, self.end_version),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.entities_processed,
            rows_output: self.stats.entities_found,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.source.estimated_cardinality().map(|c| {
            if self.all_versions {
                c * 2
            } else {
                c
            }
        })
    }
}

/// Executor that retrieves version history for entities.
pub struct VersionHistoryPlanExecutor {
    /// Source executor.
    source: Box<dyn PlanExecutor>,
    /// Version index.
    version_index: Arc<dyn VersionIndex>,
    /// Maximum versions per entity.
    version_limit: Option<usize>,
    /// Statistics.
    stats: TemporalPlanStats,
}

impl VersionHistoryPlanExecutor {
    /// Create a new version history executor.
    pub fn new(
        source: Box<dyn PlanExecutor>,
        version_index: Arc<dyn VersionIndex>,
        limit: Option<usize>,
    ) -> Self {
        Self {
            source,
            version_index,
            version_limit: limit,
            stats: TemporalPlanStats::default(),
        }
    }

    /// Get version history for an entity.
    pub fn get_history(&self, entity_id: Uuid) -> QueryResult<Vec<VersionEntry>> {
        self.version_index
            .get_version_history(entity_id, self.version_limit)
    }

    /// Get the current statistics.
    pub fn temporal_stats(&self) -> &TemporalPlanStats {
        &self.stats
    }
}

impl PlanExecutor for VersionHistoryPlanExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        let start = Instant::now();

        match self.source.next_batch()? {
            Some(batch) => {
                self.stats.entities_processed += batch.len();
                self.stats.entities_found += batch.len();
                self.stats.execution_time += start.elapsed();
                Ok(Some(batch))
            }
            None => {
                self.stats.execution_time += start.elapsed();
                Ok(None)
            }
        }
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.source.reset()?;
        self.stats = TemporalPlanStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "VersionHistory".to_string(),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.entities_processed,
            rows_output: self.stats.entities_found,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.source.estimated_cardinality()
    }
}

/// Executor that finds entities changed between two versions.
pub struct TemporalDiffPlanExecutor {
    /// Version index.
    version_index: Arc<dyn VersionIndex>,
    /// Start version.
    from_version: u64,
    /// End version.
    to_version: u64,
    /// Changed entities iterator.
    changed_iter: Option<std::vec::IntoIter<Uuid>>,
    /// Batch size.
    batch_size: usize,
    /// Statistics.
    stats: TemporalPlanStats,
}

impl TemporalDiffPlanExecutor {
    /// Create a new temporal diff executor.
    pub fn new(
        version_index: Arc<dyn VersionIndex>,
        from: TemporalPoint,
        to: TemporalPoint,
    ) -> QueryResult<Self> {
        let from_version = version_index.resolve_version(&from)?;
        let to_version = version_index.resolve_version(&to)?;

        if from_version > to_version {
            return Err(QueryError::InvalidPlan(format!(
                "Invalid diff range: from {} > to {}",
                from_version, to_version
            )));
        }

        Ok(Self {
            version_index,
            from_version,
            to_version,
            changed_iter: None,
            batch_size: DEFAULT_BATCH_SIZE,
            stats: TemporalPlanStats::default(),
        })
    }

    /// Set the batch size.
    pub fn with_batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }

    /// Get the version range.
    pub fn version_range(&self) -> (u64, u64) {
        (self.from_version, self.to_version)
    }

    /// Get the current statistics.
    pub fn temporal_stats(&self) -> &TemporalPlanStats {
        &self.stats
    }
}

impl PlanExecutor for TemporalDiffPlanExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        let start = Instant::now();

        if self.changed_iter.is_none() {
            let changed = self
                .version_index
                .get_changed_entities(self.from_version, self.to_version)?;

            self.stats.entities_found = changed.len();
            self.changed_iter = Some(changed.into_iter());
        }

        let iter = self.changed_iter.as_mut().unwrap();
        let batch: Vec<Uuid> = iter.take(self.batch_size).collect();

        self.stats.execution_time += start.elapsed();

        if batch.is_empty() {
            Ok(None)
        } else {
            self.stats.entities_processed += batch.len();
            Ok(Some(EntityBatch::new(batch)))
        }
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.changed_iter = None;
        self.stats = TemporalPlanStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: format!("TemporalDiff(v{}..v{})", self.from_version, self.to_version),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.entities_processed,
            rows_output: self.stats.entities_found,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        None
    }
}

/// Builder for creating temporal plan executors.
///
/// Provides a fluent interface for configuring and building temporal
/// executors with automatic type selection.
pub struct TemporalPlanBuilder {
    source: Option<Box<dyn PlanExecutor>>,
    version_index: Arc<dyn VersionIndex>,
    query: TemporalPlanQuery,
    batch_size: usize,
}

impl TemporalPlanBuilder {
    /// Create a new temporal plan builder.
    pub fn new(version_index: Arc<dyn VersionIndex>) -> Self {
        Self {
            source: None,
            version_index,
            query: TemporalPlanQuery::Current,
            batch_size: DEFAULT_BATCH_SIZE,
        }
    }

    /// Set the source executor.
    pub fn source(mut self, source: Box<dyn PlanExecutor>) -> Self {
        self.source = Some(source);
        self
    }

    /// Configure for AsOf query at a temporal point.
    pub fn as_of(mut self, point: TemporalPoint) -> Self {
        self.query = TemporalPlanQuery::AsOf { point };
        self
    }

    /// Configure for AsOf query at a timestamp (milliseconds).
    pub fn as_of_timestamp(mut self, timestamp: i64) -> Self {
        self.query = TemporalPlanQuery::AsOf {
            point: TemporalPoint::Timestamp(timestamp),
        };
        self
    }

    /// Configure for AsOf query at a version.
    pub fn as_of_version(mut self, version: u64) -> Self {
        self.query = TemporalPlanQuery::AsOf {
            point: TemporalPoint::Version(version),
        };
        self
    }

    /// Configure for During query.
    pub fn during(mut self, start: TemporalPoint, end: TemporalPoint) -> Self {
        self.query = TemporalPlanQuery::During {
            start,
            end,
            all_versions: false,
        };
        self
    }

    /// Configure for During query returning all versions.
    pub fn during_all_versions(mut self, start: TemporalPoint, end: TemporalPoint) -> Self {
        self.query = TemporalPlanQuery::During {
            start,
            end,
            all_versions: true,
        };
        self
    }

    /// Configure for version history query.
    pub fn history(mut self, limit: Option<usize>) -> Self {
        self.query = TemporalPlanQuery::History { limit };
        self
    }

    /// Configure for specific version query.
    pub fn version(mut self, version: u64) -> Self {
        self.query = TemporalPlanQuery::Version(version);
        self
    }

    /// Set the batch size.
    pub fn batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }

    /// Build the temporal executor.
    pub fn build(self) -> QueryResult<Box<dyn PlanExecutor>> {
        match self.query {
            TemporalPlanQuery::AsOf { point } => {
                let source = self.source.ok_or_else(|| {
                    QueryError::InvalidPlan("Source executor required for AsOf query".into())
                })?;
                Ok(Box::new(TemporalAsOfExecutor::new(
                    source,
                    self.version_index,
                    point,
                )?))
            }
            TemporalPlanQuery::During {
                start,
                end,
                all_versions,
            } => {
                let source = self.source.ok_or_else(|| {
                    QueryError::InvalidPlan("Source executor required for During query".into())
                })?;
                Ok(Box::new(
                    TemporalDuringExecutor::new(
                        source,
                        self.version_index,
                        start,
                        end,
                        all_versions,
                    )?
                    .with_batch_size(self.batch_size),
                ))
            }
            TemporalPlanQuery::Current => {
                self.source.ok_or_else(|| {
                    QueryError::InvalidPlan("Source executor required for Current query".into())
                })
            }
            TemporalPlanQuery::Version(version) => {
                let source = self.source.ok_or_else(|| {
                    QueryError::InvalidPlan("Source executor required for Version query".into())
                })?;
                Ok(Box::new(TemporalAsOfExecutor::new(
                    source,
                    self.version_index,
                    TemporalPoint::Version(version),
                )?))
            }
            TemporalPlanQuery::History { limit } => {
                let source = self.source.ok_or_else(|| {
                    QueryError::InvalidPlan("Source executor required for History query".into())
                })?;
                Ok(Box::new(VersionHistoryPlanExecutor::new(
                    source,
                    self.version_index,
                    limit,
                )))
            }
        }
    }

    /// Build a temporal diff executor (doesn't need a source).
    pub fn build_diff(self, from: TemporalPoint, to: TemporalPoint) -> QueryResult<Box<dyn PlanExecutor>> {
        Ok(Box::new(
            TemporalDiffPlanExecutor::new(self.version_index, from, to)?
                .with_batch_size(self.batch_size),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecsdb_temporal::{CheckpointBuilder, InMemoryCheckpointStorage};

    fn create_test_storage() -> Arc<InMemoryCheckpointStorage> {
        Arc::new(InMemoryCheckpointStorage::new())
    }

    fn setup_test_data(storage: &InMemoryCheckpointStorage) -> (Uuid, Uuid) {
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity1)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0, "y": 0}))
            .component("Health", serde_json::json!({"current": 100}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity1)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 10, "y": 5}))
            .component("Health", serde_json::json!({"current": 80}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let cp3 = CheckpointBuilder::new(entity1)
            .timestamp(Timestamp::from_millis(3000))
            .component("Position", serde_json::json!({"x": 20, "y": 10}))
            .component("Health", serde_json::json!({"current": 60}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp3).unwrap();

        let cp4 = CheckpointBuilder::new(entity2)
            .timestamp(Timestamp::from_millis(1500))
            .component("Position", serde_json::json!({"x": 100, "y": 100}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp4).unwrap();

        (entity1, entity2)
    }

    #[test]
    fn test_execute_as_of_single_entity() {
        let storage = create_test_storage();
        let (entity1, _) = setup_test_data(&storage);
        let executor = TemporalExecutor::new(storage);

        let plan = PlanSet::as_of(1500, PlanSet::id_scan(vec![entity1]));

        let results = executor.execute_plan(&plan).unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].entity_id, entity1);
        assert_eq!(results[0].query_type, TemporalQueryType::AsOf);

        let components = results[0].components.as_ref().unwrap();
        assert_eq!(components["Position"]["x"], 0);
        assert_eq!(components["Position"]["y"], 0);
    }

    #[test]
    fn test_execute_as_of_returns_correct_state() {
        let storage = create_test_storage();
        let (entity1, _) = setup_test_data(&storage);
        let executor = TemporalExecutor::new(storage);

        let plan = PlanSet::as_of(2500, PlanSet::id_scan(vec![entity1]));
        let results = executor.execute_plan(&plan).unwrap();

        assert_eq!(results.len(), 1);
        let components = results[0].components.as_ref().unwrap();
        assert_eq!(components["Position"]["x"], 10);
        assert_eq!(components["Health"]["current"], 80);
    }

    #[test]
    fn test_execute_as_of_multiple_entities() {
        let storage = create_test_storage();
        let (entity1, entity2) = setup_test_data(&storage);
        let executor = TemporalExecutor::new(storage);

        let plan = PlanSet::as_of(2000, PlanSet::id_scan(vec![entity1, entity2]));
        let results = executor.execute_plan(&plan).unwrap();

        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_execute_as_of_entity_not_exist_at_time() {
        let storage = create_test_storage();
        let (entity1, _) = setup_test_data(&storage);
        let executor = TemporalExecutor::new(storage);

        let plan = PlanSet::as_of(500, PlanSet::id_scan(vec![entity1]));
        let results = executor.execute_plan(&plan).unwrap();

        assert!(results.is_empty());
    }

    #[test]
    fn test_execute_during_returns_all_versions() {
        let storage = create_test_storage();
        let (entity1, _) = setup_test_data(&storage);
        let executor = TemporalExecutor::new(storage);

        let plan = PlanSet::during(1000, 4000, PlanSet::id_scan(vec![entity1]));
        let results = executor.execute_plan(&plan).unwrap();

        assert_eq!(results.len(), 3);
        for result in &results {
            assert_eq!(result.entity_id, entity1);
            assert_eq!(result.query_type, TemporalQueryType::During);
        }
    }

    #[test]
    fn test_execute_during_partial_range() {
        let storage = create_test_storage();
        let (entity1, _) = setup_test_data(&storage);
        let executor = TemporalExecutor::new(storage);

        let plan = PlanSet::during(1500, 2500, PlanSet::id_scan(vec![entity1]));
        let results = executor.execute_plan(&plan).unwrap();

        assert_eq!(results.len(), 1);
        let components = results[0].components.as_ref().unwrap();
        assert_eq!(components["Position"]["x"], 10);
    }

    #[test]
    fn test_execute_during_multiple_entities() {
        let storage = create_test_storage();
        let (entity1, entity2) = setup_test_data(&storage);
        let executor = TemporalExecutor::new(storage);

        let plan = PlanSet::during(1000, 4000, PlanSet::id_scan(vec![entity1, entity2]));
        let results = executor.execute_plan(&plan).unwrap();

        assert_eq!(results.len(), 4);
    }

    #[test]
    fn test_execute_changed_detects_modifications() {
        let storage = create_test_storage();
        let (entity1, _) = setup_test_data(&storage);
        let executor = TemporalExecutor::new(storage);

        let results = executor
            .execute_changed(1000, 4000, None, Some(vec![entity1]))
            .unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].entity_id, entity1);
        assert_eq!(results[0].query_type, TemporalQueryType::Changed);
        assert!(results[0].changes.is_some());

        let changes = results[0].changes.as_ref().unwrap();
        assert!(!changes.changes.is_empty());
    }

    #[test]
    fn test_execute_changed_with_component_filter() {
        let storage = create_test_storage();
        let (entity1, _) = setup_test_data(&storage);
        let executor = TemporalExecutor::new(storage);

        let results = executor
            .execute_changed(
                1000,
                4000,
                Some(vec!["Position".to_string()]),
                Some(vec![entity1]),
            )
            .unwrap();

        assert_eq!(results.len(), 1);
        let changes = results[0].changes.as_ref().unwrap();

        for change in &changes.changes {
            assert_eq!(change.component, "Position");
        }
    }

    #[test]
    fn test_execute_changed_with_ids_method() {
        let storage = create_test_storage();
        let (entity1, _) = setup_test_data(&storage);
        let executor = TemporalExecutor::new(storage);

        let plan = PlanSet::changed(1000, 4000, None);
        let results = executor
            .execute_changed_with_ids(&plan, vec![entity1])
            .unwrap();

        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_error_on_full_scan() {
        let storage = create_test_storage();
        let executor = TemporalExecutor::new(storage);

        let plan = PlanSet::as_of(1000, PlanSet::base());
        let result = executor.execute_plan(&plan);

        assert!(matches!(result, Err(ExecutorError::FullScanNotSupported)));
    }

    #[test]
    fn test_error_on_invalid_time_range() {
        let storage = create_test_storage();
        let (entity1, _) = setup_test_data(&storage);
        let executor = TemporalExecutor::new(storage);

        let plan = PlanSet::during(3000, 1000, PlanSet::id_scan(vec![entity1]));
        let result = executor.execute_plan(&plan);

        assert!(matches!(result, Err(ExecutorError::InvalidTimeRange(_))));
    }

    #[test]
    fn test_error_on_non_temporal_plan() {
        let storage = create_test_storage();
        let executor = TemporalExecutor::new(storage);

        let plan = PlanSet::base();
        let result = executor.execute_plan(&plan);

        assert!(matches!(result, Err(ExecutorError::NotTemporalPlan)));
    }

    #[test]
    fn test_error_on_empty_entity_ids() {
        let storage = create_test_storage();
        let executor = TemporalExecutor::new(storage);

        let plan = PlanSet::as_of(1000, PlanSet::id_scan(vec![]));
        let result = executor.execute_plan(&plan);

        assert!(matches!(result, Err(ExecutorError::NoEntityIds)));
    }

    #[test]
    fn test_error_on_unsupported_source_plan() {
        let storage = create_test_storage();
        let executor = TemporalExecutor::new(storage);

        let plan = PlanSet::as_of(
            1000,
            PlanSet::component_filter(crate::plan::ComponentRef::new("Position"), vec![]),
        );
        let result = executor.execute_plan(&plan);

        assert!(matches!(result, Err(ExecutorError::UnsupportedSourcePlan)));
    }

    #[test]
    fn test_is_temporal_plan() {
        assert!(TemporalExecutor::<InMemoryCheckpointStorage>::is_temporal_plan(
            &PlanSet::as_of(1000, PlanSet::base())
        ));
        assert!(TemporalExecutor::<InMemoryCheckpointStorage>::is_temporal_plan(
            &PlanSet::during(1000, 2000, PlanSet::base())
        ));
        assert!(TemporalExecutor::<InMemoryCheckpointStorage>::is_temporal_plan(
            &PlanSet::changed(1000, 2000, None)
        ));
        assert!(!TemporalExecutor::<InMemoryCheckpointStorage>::is_temporal_plan(
            &PlanSet::base()
        ));
        assert!(!TemporalExecutor::<InMemoryCheckpointStorage>::is_temporal_plan(
            &PlanSet::id_scan(vec![Uuid::new_v4()])
        ));
    }

    #[test]
    fn test_nested_temporal_extracts_ids() {
        let storage = create_test_storage();
        let (entity1, _) = setup_test_data(&storage);
        let executor = TemporalExecutor::new(storage);

        let inner = PlanSet::as_of(1500, PlanSet::id_scan(vec![entity1]));
        let plan = PlanSet::as_of(2500, inner);

        let results = executor.execute_plan(&plan).unwrap();
        assert_eq!(results.len(), 1);
    }

    // =========================================================================
    // PlanExecutor-Based Temporal Tests
    // =========================================================================

    use crate::executor::plan_executor::VecExecutor;

    /// Mock version index for testing PlanExecutor-based temporal executors.
    struct MockVersionIndex {
        /// Map of (entity_id, version) -> VersionedEntity
        entities: HashMap<(Uuid, u64), VersionedEntity>,
        /// Version history per entity
        history: HashMap<Uuid, Vec<VersionEntry>>,
        /// Current max version
        max_version: u64,
        /// Changed entities per version range
        changes: HashMap<(u64, u64), Vec<Uuid>>,
    }

    impl MockVersionIndex {
        fn new() -> Self {
            Self {
                entities: HashMap::new(),
                history: HashMap::new(),
                max_version: 0,
                changes: HashMap::new(),
            }
        }

        fn add_entity_version(
            &mut self,
            entity_id: Uuid,
            version: u64,
            timestamp: i64,
            is_deleted: bool,
        ) {
            self.entities.insert(
                (entity_id, version),
                VersionedEntity {
                    entity_id,
                    version,
                    timestamp: Some(timestamp),
                    is_deleted,
                },
            );

            self.history.entry(entity_id).or_default().push(VersionEntry {
                version,
                timestamp,
                transaction_id: version,
                operation: if is_deleted {
                    VersionOperation::Delete
                } else if version == 1 {
                    VersionOperation::Create
                } else {
                    VersionOperation::Update
                },
            });

            if version > self.max_version {
                self.max_version = version;
            }
        }

        fn add_change(&mut self, from: u64, to: u64, entity_id: Uuid) {
            self.changes.entry((from, to)).or_default().push(entity_id);
        }
    }

    impl VersionIndex for MockVersionIndex {
        fn resolve_version(&self, point: &TemporalPoint) -> QueryResult<u64> {
            match point {
                TemporalPoint::Timestamp(ts) => {
                    Ok((*ts / 1000) as u64)
                }
                TemporalPoint::Version(v) => Ok(*v),
                TemporalPoint::TransactionId(txn) => Ok(*txn),
            }
        }

        fn get_entity_at_version(
            &self,
            entity_id: Uuid,
            version: u64,
        ) -> QueryResult<Option<VersionedEntity>> {
            for v in (1..=version).rev() {
                if let Some(entity) = self.entities.get(&(entity_id, v)) {
                    return Ok(Some(entity.clone()));
                }
            }
            Ok(None)
        }

        fn get_entity_versions_in_range(
            &self,
            entity_id: Uuid,
            start_version: u64,
            end_version: u64,
        ) -> QueryResult<Vec<VersionedEntity>> {
            let mut result = Vec::new();
            for v in start_version..end_version {
                if let Some(entity) = self.entities.get(&(entity_id, v)) {
                    result.push(entity.clone());
                }
            }
            Ok(result)
        }

        fn get_version_history(
            &self,
            entity_id: Uuid,
            limit: Option<usize>,
        ) -> QueryResult<Vec<VersionEntry>> {
            let history = self.history.get(&entity_id).cloned().unwrap_or_default();
            match limit {
                Some(n) => Ok(history.into_iter().take(n).collect()),
                None => Ok(history),
            }
        }

        fn get_changed_entities(
            &self,
            start_version: u64,
            end_version: u64,
        ) -> QueryResult<Vec<Uuid>> {
            Ok(self
                .changes
                .get(&(start_version, end_version))
                .cloned()
                .unwrap_or_default())
        }

        fn entity_existed_at(&self, entity_id: Uuid, version: u64) -> QueryResult<bool> {
            Ok(self.get_entity_at_version(entity_id, version)?.is_some())
        }
    }

    fn create_mock_version_index() -> (MockVersionIndex, Uuid, Uuid) {
        let mut index = MockVersionIndex::new();
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        index.add_entity_version(entity1, 1, 1000, false);
        index.add_entity_version(entity1, 2, 2000, false);
        index.add_entity_version(entity1, 3, 3000, false);

        index.add_entity_version(entity2, 2, 1500, false);
        index.add_entity_version(entity2, 4, 4000, true);

        index.add_change(1, 4, entity1);
        index.add_change(1, 4, entity2);

        (index, entity1, entity2)
    }

    #[test]
    fn test_temporal_point_constructors() {
        let now = TemporalPoint::now();
        assert!(now.as_timestamp().is_some());

        let version = TemporalPoint::from_version(42);
        assert_eq!(version.as_version(), Some(42));

        let millis = TemporalPoint::from_millis(1234567890);
        assert_eq!(millis.as_timestamp(), Some(1234567890));
    }

    #[test]
    fn test_temporal_point_default() {
        let point = TemporalPoint::default();
        assert!(point.as_timestamp().is_some());
    }

    #[test]
    fn test_versioned_entity_builder() {
        let id = Uuid::new_v4();
        let entity = VersionedEntity::new(id, 5)
            .with_timestamp(1000)
            .deleted();

        assert_eq!(entity.entity_id, id);
        assert_eq!(entity.version, 5);
        assert_eq!(entity.timestamp, Some(1000));
        assert!(entity.is_deleted);
    }

    #[test]
    fn test_temporal_as_of_executor_filters_by_version() {
        let (index, entity1, entity2) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1, entity2], 100));
        let mut executor = TemporalAsOfExecutor::new(
            source,
            Arc::new(index),
            TemporalPoint::Version(2),
        )
        .unwrap();

        let batch = executor.next_batch().unwrap().unwrap();

        assert_eq!(batch.len(), 2);
        assert!(batch.entity_ids.contains(&entity1));
        assert!(batch.entity_ids.contains(&entity2));
    }

    #[test]
    fn test_temporal_as_of_executor_excludes_nonexistent() {
        let (index, entity1, _entity2) = create_mock_version_index();
        let nonexistent = Uuid::new_v4();

        let source = Box::new(VecExecutor::new(vec![entity1, nonexistent], 100));
        let mut executor = TemporalAsOfExecutor::new(
            source,
            Arc::new(index),
            TemporalPoint::Version(2),
        )
        .unwrap();

        let batch = executor.next_batch().unwrap().unwrap();

        assert_eq!(batch.len(), 1);
        assert_eq!(batch.entity_ids[0], entity1);

        let stats = executor.temporal_stats();
        assert_eq!(stats.entities_found, 1);
        assert_eq!(stats.entities_not_exists, 1);
    }

    #[test]
    fn test_temporal_as_of_executor_excludes_deleted() {
        let (index, entity1, entity2) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1, entity2], 100));
        let mut executor = TemporalAsOfExecutor::new(
            source,
            Arc::new(index),
            TemporalPoint::Version(5),
        )
        .unwrap();

        let batch = executor.next_batch().unwrap().unwrap();

        assert_eq!(batch.len(), 1);
        assert_eq!(batch.entity_ids[0], entity1);
    }

    #[test]
    fn test_temporal_as_of_executor_reset() {
        let (index, entity1, _) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1], 100));
        let mut executor = TemporalAsOfExecutor::new(
            source,
            Arc::new(index),
            TemporalPoint::Version(2),
        )
        .unwrap();

        let batch1 = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch1.len(), 1);
        assert!(executor.next_batch().unwrap().is_none());

        executor.reset().unwrap();

        let batch2 = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch2.len(), 1);
    }

    #[test]
    fn test_temporal_during_executor_returns_versions_in_range() {
        let (index, entity1, _) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1], 100));
        let mut executor = TemporalDuringExecutor::new(
            source,
            Arc::new(index),
            TemporalPoint::Version(1),
            TemporalPoint::Version(4),
            true,
        )
        .unwrap();

        let mut all_results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            all_results.extend(batch.entity_ids);
        }

        assert_eq!(all_results.len(), 3);
    }

    #[test]
    fn test_temporal_during_executor_returns_latest_only() {
        let (index, entity1, _) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1], 100));
        let mut executor = TemporalDuringExecutor::new(
            source,
            Arc::new(index),
            TemporalPoint::Version(1),
            TemporalPoint::Version(4),
            false,
        )
        .unwrap();

        let mut all_results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            all_results.extend(batch.entity_ids);
        }

        assert_eq!(all_results.len(), 1);
    }

    #[test]
    fn test_temporal_during_executor_invalid_range() {
        let (index, entity1, _) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1], 100));
        let result = TemporalDuringExecutor::new(
            source,
            Arc::new(index),
            TemporalPoint::Version(5),
            TemporalPoint::Version(2),
            false,
        );

        assert!(result.is_err());
    }

    #[test]
    fn test_version_history_executor() {
        let (index, entity1, _) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1], 100));
        let executor = VersionHistoryPlanExecutor::new(
            source,
            Arc::new(index),
            Some(5),
        );

        let history = executor.get_history(entity1).unwrap();
        assert_eq!(history.len(), 3);
        assert!(matches!(history[0].operation, VersionOperation::Create));
    }

    #[test]
    fn test_temporal_diff_executor() {
        let (index, entity1, entity2) = create_mock_version_index();

        let mut executor = TemporalDiffPlanExecutor::new(
            Arc::new(index),
            TemporalPoint::Version(1),
            TemporalPoint::Version(4),
        )
        .unwrap();

        let mut all_results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            all_results.extend(batch.entity_ids);
        }

        assert_eq!(all_results.len(), 2);
        assert!(all_results.contains(&entity1));
        assert!(all_results.contains(&entity2));
    }

    #[test]
    fn test_temporal_diff_executor_invalid_range() {
        let (index, _, _) = create_mock_version_index();

        let result = TemporalDiffPlanExecutor::new(
            Arc::new(index),
            TemporalPoint::Version(5),
            TemporalPoint::Version(2),
        );

        assert!(result.is_err());
    }

    #[test]
    fn test_temporal_plan_builder_as_of() {
        let (index, entity1, _) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1], 100));
        let mut executor = TemporalPlanBuilder::new(Arc::new(index))
            .source(source)
            .as_of_version(2)
            .build()
            .unwrap();

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 1);
    }

    #[test]
    fn test_temporal_plan_builder_during() {
        let (index, entity1, _) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1], 100));
        let mut executor = TemporalPlanBuilder::new(Arc::new(index))
            .source(source)
            .during_all_versions(TemporalPoint::Version(1), TemporalPoint::Version(4))
            .build()
            .unwrap();

        let mut count = 0;
        while let Some(batch) = executor.next_batch().unwrap() {
            count += batch.len();
        }
        assert_eq!(count, 3);
    }

    #[test]
    fn test_temporal_plan_builder_history() {
        let (index, entity1, _) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1], 100));
        let mut executor = TemporalPlanBuilder::new(Arc::new(index))
            .source(source)
            .history(Some(10))
            .build()
            .unwrap();

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 1);
    }

    #[test]
    fn test_temporal_plan_builder_current() {
        let (index, entity1, _) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1], 100));
        let mut executor = TemporalPlanBuilder::new(Arc::new(index))
            .source(source)
            .build()
            .unwrap();

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 1);
    }

    #[test]
    fn test_temporal_plan_builder_diff() {
        let (index, entity1, entity2) = create_mock_version_index();

        let mut executor = TemporalPlanBuilder::new(Arc::new(index))
            .build_diff(TemporalPoint::Version(1), TemporalPoint::Version(4))
            .unwrap();

        let mut all_results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            all_results.extend(batch.entity_ids);
        }

        assert_eq!(all_results.len(), 2);
        assert!(all_results.contains(&entity1));
        assert!(all_results.contains(&entity2));
    }

    #[test]
    fn test_temporal_plan_builder_missing_source() {
        let (index, _, _) = create_mock_version_index();

        let result = TemporalPlanBuilder::new(Arc::new(index))
            .as_of_version(2)
            .build();

        assert!(result.is_err());
    }

    #[test]
    fn test_temporal_executor_stats() {
        let (index, entity1, _) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1], 100));
        let mut executor = TemporalAsOfExecutor::new(
            source,
            Arc::new(index),
            TemporalPoint::Version(2),
        )
        .unwrap();

        executor.next_batch().unwrap();

        let stats = executor.stats();
        assert!(stats.node_type.contains("AsOf"));
        assert_eq!(stats.rows_output, 1);
    }

    #[test]
    fn test_temporal_during_executor_stats() {
        let (index, entity1, _) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1], 100));
        let mut executor = TemporalDuringExecutor::new(
            source,
            Arc::new(index),
            TemporalPoint::Version(1),
            TemporalPoint::Version(4),
            true,
        )
        .unwrap();

        while executor.next_batch().unwrap().is_some() {}

        let stats = executor.stats();
        assert!(stats.node_type.contains("During"));
    }

    #[test]
    fn test_estimated_cardinality() {
        let (index, entity1, _) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1; 10], 100));
        let executor = TemporalAsOfExecutor::new(
            source,
            Arc::new(index),
            TemporalPoint::Version(2),
        )
        .unwrap();

        assert_eq!(executor.estimated_cardinality(), Some(10));
    }

    #[test]
    fn test_during_estimated_cardinality_all_versions() {
        let (index, entity1, _) = create_mock_version_index();

        let source = Box::new(VecExecutor::new(vec![entity1; 10], 100));
        let executor = TemporalDuringExecutor::new(
            source,
            Arc::new(index),
            TemporalPoint::Version(1),
            TemporalPoint::Version(4),
            true,
        )
        .unwrap();

        assert_eq!(executor.estimated_cardinality(), Some(20));
    }
}
