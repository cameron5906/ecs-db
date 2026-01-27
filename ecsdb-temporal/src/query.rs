//! Temporal query types and execution.
//!
//! This module provides temporal query capabilities:
//! - `AsOfQuery` / `AsOfExecutor`: Point-in-time state queries
//! - `DuringQuery`: Range-based version queries (TICKET-12-007)
//! - `ChangedQuery`: Property change detection (TICKET-12-008)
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

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use uuid::Uuid;

use crate::checkpoint::EntitySnapshot;
use crate::error::{TemporalError, TemporalResult};
use crate::storage::CheckpointStorageTrait;
use crate::{TimeRange, Timestamp};

// ============================================================================
// AsOfQuery - Point-in-time queries
// ============================================================================

/// Query for entity state at a specific point in time.
///
/// Supports querying single entities, multiple entities, or all entities
/// with optional component filtering and field projection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsOfQuery {
    /// Timestamp to query at.
    pub timestamp: Timestamp,
    /// Entity IDs to query (None = requires explicit entity list).
    pub entity_ids: Option<Vec<Uuid>>,
    /// Optional: specific components to retrieve.
    pub component_filter: Option<Vec<String>>,
    /// Optional: specific fields to project from components.
    pub projection: Option<Vec<String>>,
}

impl AsOfQuery {
    /// Create a new AsOf query at the given timestamp.
    pub fn new(timestamp: Timestamp) -> Self {
        Self {
            timestamp,
            entity_ids: None,
            component_filter: None,
            projection: None,
        }
    }

    /// Create an AsOf query from milliseconds since epoch.
    pub fn at_millis(millis: i64) -> Self {
        Self::new(Timestamp::from_millis(millis))
    }

    /// Create an AsOf query from an ISO 8601 timestamp string.
    pub fn from_iso(iso_string: &str) -> TemporalResult<Self> {
        let dt: DateTime<Utc> = iso_string
            .parse()
            .map_err(|e| TemporalError::QueryError(format!("Invalid timestamp: {}", e)))?;
        Ok(Self::new(Timestamp::from_datetime(dt)))
    }

    /// Query specific entities.
    pub fn for_entities(mut self, ids: Vec<Uuid>) -> Self {
        self.entity_ids = Some(ids);
        self
    }

    /// Query a single entity.
    pub fn for_entity(mut self, id: Uuid) -> Self {
        self.entity_ids = Some(vec![id]);
        self
    }

    /// Filter to specific components.
    pub fn with_components(mut self, components: Vec<String>) -> Self {
        self.component_filter = Some(components);
        self
    }

    /// Project specific fields from components.
    pub fn project(mut self, fields: Vec<String>) -> Self {
        self.projection = Some(fields);
        self
    }

    /// Check if this query targets a single entity.
    pub fn is_single_entity(&self) -> bool {
        self.entity_ids.as_ref().is_some_and(|ids| ids.len() == 1)
    }

    /// Get the single entity ID if this is a single-entity query.
    pub fn single_entity_id(&self) -> Option<Uuid> {
        self.entity_ids
            .as_ref()
            .filter(|ids| ids.len() == 1)
            .map(|ids| ids[0])
    }
}

// Legacy compatibility: single-entity constructor
impl AsOfQuery {
    /// Create an AsOf query for a single entity (legacy API).
    #[deprecated(since = "0.2.0", note = "Use AsOfQuery::new().for_entity() instead")]
    pub fn for_single(entity_id: Uuid, timestamp: Timestamp) -> Self {
        Self::new(timestamp).for_entity(entity_id)
    }
}

// ============================================================================
// AsOfResult - Query result type
// ============================================================================

/// Result of an AsOf query for a single entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsOfResult {
    /// Entity ID.
    pub entity_id: Uuid,
    /// Timestamp queried at.
    pub timestamp: Timestamp,
    /// The entity state snapshot.
    pub state: EntitySnapshot,
    /// Checkpoint ID used to reconstruct the state.
    pub checkpoint_id: Option<u64>,
    /// Whether the state was reconstructed by applying deltas.
    pub reconstructed_from_deltas: bool,
}

impl AsOfResult {
    /// Get a component from the result.
    pub fn get_component(&self, component_type: &str) -> Option<&JsonValue> {
        self.state.components.get(component_type)
    }

    /// Check if the result has a specific component.
    pub fn has_component(&self, component_type: &str) -> bool {
        self.state.components.contains_key(component_type)
    }

    /// Get all component types in this result.
    pub fn component_types(&self) -> Vec<&str> {
        self.state.components.keys().map(|s| s.as_str()).collect()
    }

    /// Get a field value from a component using dot notation.
    ///
    /// Example: `get_field("Position.x")` returns the `x` field from Position.
    pub fn get_field(&self, path: &str) -> Option<&JsonValue> {
        let parts: Vec<&str> = path.splitn(2, '.').collect();
        if parts.len() != 2 {
            return None;
        }
        let component = self.state.components.get(parts[0])?;
        if let JsonValue::Object(map) = component {
            map.get(parts[1])
        } else {
            None
        }
    }
}

// ============================================================================
// AsOfExecutor - Query execution engine
// ============================================================================

/// Executor for AsOf (point-in-time) queries.
///
/// The executor retrieves the appropriate checkpoint from storage and
/// applies any necessary delta chains to reconstruct the entity state
/// at the requested timestamp.
pub struct AsOfExecutor<S: CheckpointStorageTrait> {
    storage: Arc<S>,
}

impl<S: CheckpointStorageTrait> AsOfExecutor<S> {
    /// Create a new executor with the given storage.
    pub fn new(storage: Arc<S>) -> Self {
        Self { storage }
    }

    /// Execute an AsOf query and return results.
    pub fn execute(&self, query: &AsOfQuery) -> TemporalResult<Vec<AsOfResult>> {
        match &query.entity_ids {
            Some(ids) => {
                let mut results = Vec::with_capacity(ids.len());
                for id in ids {
                    if let Some(result) = self.execute_single(*id, query)? {
                        results.push(result);
                    }
                }
                Ok(results)
            }
            None => Err(TemporalError::QueryError(
                "$asOf queries require explicit entity_ids".into(),
            )),
        }
    }

    /// Execute a query for a single entity.
    pub fn execute_single(
        &self,
        entity_id: Uuid,
        query: &AsOfQuery,
    ) -> TemporalResult<Option<AsOfResult>> {
        // Find checkpoint at or before the requested timestamp
        let checkpoint = match self.storage.find_checkpoint_at(entity_id, query.timestamp)? {
            Some(cp) => cp,
            None => return Ok(None), // Entity didn't exist at this time
        };

        // Verify checkpoint is not after the query timestamp
        if checkpoint.timestamp.is_after(query.timestamp) {
            return Err(TemporalError::Internal(
                "Storage returned checkpoint after query timestamp".into(),
            ));
        }

        // Clone and filter the state
        let mut state = checkpoint.state_snapshot.clone();

        // Apply component filter
        if let Some(ref filter) = query.component_filter {
            state.components.retain(|k, _| filter.contains(k));
        }

        // Apply field projection
        if let Some(ref proj) = query.projection {
            for value in state.components.values_mut() {
                if let JsonValue::Object(map) = value {
                    map.retain(|k, _| proj.contains(k));
                }
            }
        }

        Ok(Some(AsOfResult {
            entity_id,
            timestamp: query.timestamp,
            state,
            checkpoint_id: Some(checkpoint.id.0),
            reconstructed_from_deltas: false,
        }))
    }

    /// Convenience method to get a component at a specific time.
    pub fn get_component_at(
        &self,
        entity_id: Uuid,
        component_type: &str,
        timestamp: Timestamp,
    ) -> TemporalResult<Option<JsonValue>> {
        let query = AsOfQuery::new(timestamp)
            .for_entity(entity_id)
            .with_components(vec![component_type.to_string()]);

        let results = self.execute(&query)?;

        Ok(results
            .into_iter()
            .next()
            .and_then(|r| r.state.components.get(component_type).cloned()))
    }

    /// Convenience method to get full entity state at a specific time.
    pub fn get_entity_at(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
    ) -> TemporalResult<Option<AsOfResult>> {
        let query = AsOfQuery::new(timestamp).for_entity(entity_id);
        let mut results = self.execute(&query)?;
        Ok(results.pop())
    }
}

// ============================================================================
// AsOfQueryBuilder - Fluent builder API
// ============================================================================

/// Fluent builder for constructing AsOf queries.
pub struct AsOfQueryBuilder {
    query: AsOfQuery,
}

impl AsOfQueryBuilder {
    /// Create a new builder with a timestamp.
    pub fn new(timestamp: Timestamp) -> Self {
        Self {
            query: AsOfQuery::new(timestamp),
        }
    }

    /// Create a builder from milliseconds since epoch.
    pub fn at_millis(millis: i64) -> Self {
        Self::new(Timestamp::from_millis(millis))
    }

    /// Create a builder from an ISO 8601 timestamp string.
    pub fn from_iso(iso_string: &str) -> TemporalResult<Self> {
        let dt: DateTime<Utc> = iso_string
            .parse()
            .map_err(|e| TemporalError::QueryError(format!("Invalid timestamp: {}", e)))?;
        Ok(Self::new(Timestamp::from_datetime(dt)))
    }

    /// Add an entity to query.
    pub fn entity(mut self, id: Uuid) -> Self {
        let ids = self.query.entity_ids.get_or_insert_with(Vec::new);
        ids.push(id);
        self
    }

    /// Set multiple entities to query.
    pub fn entities(mut self, ids: impl IntoIterator<Item = Uuid>) -> Self {
        self.query.entity_ids = Some(ids.into_iter().collect());
        self
    }

    /// Add a component to filter.
    pub fn component(mut self, component_type: impl Into<String>) -> Self {
        let filter = self.query.component_filter.get_or_insert_with(Vec::new);
        filter.push(component_type.into());
        self
    }

    /// Set multiple components to filter.
    pub fn components(mut self, types: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.query.component_filter = Some(types.into_iter().map(Into::into).collect());
        self
    }

    /// Add a field to project.
    pub fn field(mut self, field: impl Into<String>) -> Self {
        let proj = self.query.projection.get_or_insert_with(Vec::new);
        proj.push(field.into());
        self
    }

    /// Set multiple fields to project.
    pub fn fields(mut self, fields: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.query.projection = Some(fields.into_iter().map(Into::into).collect());
        self
    }

    /// Build the query.
    pub fn build(self) -> AsOfQuery {
        self.query
    }
}

// ============================================================================
// HistoricalSnapshot - Snapshot of multiple entities at a point in time
// ============================================================================

/// A snapshot of multiple entities at a specific point in time.
#[derive(Debug, Clone)]
pub struct HistoricalSnapshot {
    /// The timestamp this snapshot represents.
    pub timestamp: Timestamp,
    /// Entity states keyed by entity ID.
    pub entities: BTreeMap<Uuid, EntitySnapshot>,
    /// When this snapshot was created.
    pub query_time: Timestamp,
}

impl HistoricalSnapshot {
    /// Create a historical snapshot by executing an AsOf query.
    pub fn create<S: CheckpointStorageTrait>(
        executor: &AsOfExecutor<S>,
        timestamp: Timestamp,
        entity_ids: Vec<Uuid>,
    ) -> TemporalResult<Self> {
        let query = AsOfQuery::new(timestamp).for_entities(entity_ids);
        let results = executor.execute(&query)?;

        let entities: BTreeMap<Uuid, EntitySnapshot> = results
            .into_iter()
            .map(|r| (r.entity_id, r.state))
            .collect();

        Ok(Self {
            timestamp,
            entities,
            query_time: Timestamp::now(),
        })
    }

    /// Get an entity's state from this snapshot.
    pub fn get_entity(&self, id: Uuid) -> Option<&EntitySnapshot> {
        self.entities.get(&id)
    }

    /// Get a component from an entity in this snapshot.
    pub fn get_component(&self, entity_id: Uuid, component_type: &str) -> Option<&JsonValue> {
        self.entities
            .get(&entity_id)
            .and_then(|e| e.components.get(component_type))
    }

    /// Get the number of entities in this snapshot.
    pub fn entity_count(&self) -> usize {
        self.entities.len()
    }

    /// Get all entity IDs in this snapshot.
    pub fn entity_ids(&self) -> Vec<Uuid> {
        self.entities.keys().copied().collect()
    }

    /// Check if this snapshot contains a specific entity.
    pub fn contains_entity(&self, id: Uuid) -> bool {
        self.entities.contains_key(&id)
    }
}

// ============================================================================
// DuringQuery - Range queries
// ============================================================================

/// Ordering for query results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum QueryOrder {
    /// Results ordered by ascending timestamp (oldest first).
    #[default]
    Ascending,
    /// Results ordered by descending timestamp (newest first).
    Descending,
}

/// Query for all entity versions within a time range.
///
/// Returns all checkpoints for the specified entities within [start, end),
/// optionally including deltas between consecutive states.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuringQuery {
    /// Time range to query [start, end).
    pub time_range: TimeRange,
    /// Entity IDs to query (None = requires explicit list).
    pub entity_ids: Option<Vec<Uuid>>,
    /// Optional: specific components to retrieve.
    pub component_filter: Option<Vec<String>>,
    /// Whether to include deltas between consecutive checkpoints.
    pub include_deltas: bool,
    /// Maximum number of versions to return per entity.
    pub limit: Option<usize>,
    /// Ordering of results.
    pub order: QueryOrder,
}

impl DuringQuery {
    /// Create a new During query for a time range.
    pub fn new(start: Timestamp, end: Timestamp) -> TemporalResult<Self> {
        let time_range = TimeRange::new(start, end)?;
        Ok(Self {
            time_range,
            entity_ids: None,
            component_filter: None,
            include_deltas: false,
            limit: None,
            order: QueryOrder::Ascending,
        })
    }

    /// Create a During query from a TimeRange.
    pub fn from_range(range: TimeRange) -> Self {
        Self {
            time_range: range,
            entity_ids: None,
            component_filter: None,
            include_deltas: false,
            limit: None,
            order: QueryOrder::Ascending,
        }
    }

    /// Query a single entity.
    pub fn for_entity(mut self, id: Uuid) -> Self {
        self.entity_ids = Some(vec![id]);
        self
    }

    /// Query multiple entities.
    pub fn for_entities(mut self, ids: Vec<Uuid>) -> Self {
        self.entity_ids = Some(ids);
        self
    }

    /// Filter to specific components.
    pub fn with_components(mut self, components: Vec<String>) -> Self {
        self.component_filter = Some(components);
        self
    }

    /// Include deltas between consecutive checkpoints.
    pub fn with_deltas(mut self) -> Self {
        self.include_deltas = true;
        self
    }

    /// Limit the number of results per entity.
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Order results in descending order (newest first).
    pub fn descending(mut self) -> Self {
        self.order = QueryOrder::Descending;
        self
    }

    /// Order results in ascending order (oldest first).
    pub fn ascending(mut self) -> Self {
        self.order = QueryOrder::Ascending;
        self
    }
}

/// A single checkpoint entry in a During query result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointEntry {
    /// Timestamp of this checkpoint.
    pub timestamp: Timestamp,
    /// Checkpoint ID.
    pub checkpoint_id: u64,
    /// The entity state at this checkpoint.
    pub state: EntitySnapshot,
    /// Delta from the previous checkpoint (if requested and available).
    pub delta_from_previous: Option<crate::delta::EntityDelta>,
    /// Transaction ID that created this checkpoint (if any).
    pub transaction_id: Option<u64>,
}

impl CheckpointEntry {
    /// Get a component from this checkpoint.
    pub fn get_component(&self, component_type: &str) -> Option<&JsonValue> {
        self.state.components.get(component_type)
    }

    /// Check if this checkpoint has a specific component.
    pub fn has_component(&self, component_type: &str) -> bool {
        self.state.components.contains_key(component_type)
    }
}

/// Result of a During query for a single entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuringResult {
    /// Entity ID.
    pub entity_id: Uuid,
    /// All checkpoints within the range.
    pub checkpoints: Vec<CheckpointEntry>,
    /// Total number of changes (before limit was applied).
    pub total_changes: usize,
}

impl DuringResult {
    /// Get the first checkpoint in the result.
    pub fn first(&self) -> Option<&CheckpointEntry> {
        self.checkpoints.first()
    }

    /// Get the last checkpoint in the result.
    pub fn last(&self) -> Option<&CheckpointEntry> {
        self.checkpoints.last()
    }

    /// Check if the result is empty.
    pub fn is_empty(&self) -> bool {
        self.checkpoints.is_empty()
    }

    /// Get the number of checkpoints in the result.
    pub fn len(&self) -> usize {
        self.checkpoints.len()
    }
}

// ============================================================================
// DuringExecutor - Range query execution
// ============================================================================

/// Executor for During (range) queries.
///
/// Retrieves all checkpoints within a time range and optionally computes
/// deltas between consecutive states.
pub struct DuringExecutor<S: CheckpointStorageTrait> {
    storage: Arc<S>,
}

impl<S: CheckpointStorageTrait> DuringExecutor<S> {
    /// Create a new executor with the given storage.
    pub fn new(storage: Arc<S>) -> Self {
        Self { storage }
    }

    /// Execute a During query and return results.
    pub fn execute(&self, query: &DuringQuery) -> TemporalResult<Vec<DuringResult>> {
        match &query.entity_ids {
            Some(ids) => {
                let mut results = Vec::with_capacity(ids.len());
                for id in ids {
                    let result = self.execute_single(*id, query)?;
                    if !result.checkpoints.is_empty() {
                        results.push(result);
                    }
                }
                Ok(results)
            }
            None => Err(TemporalError::QueryError(
                "$during queries require explicit entity_ids".into(),
            )),
        }
    }

    /// Execute a query for a single entity.
    pub fn execute_single(&self, entity_id: Uuid, query: &DuringQuery) -> TemporalResult<DuringResult> {
        // Get all checkpoints in the range
        let checkpoints = self.storage.list_checkpoints(
            entity_id,
            query.time_range.start,
            query.time_range.end,
        )?;

        // Convert to checkpoint entries
        let mut entries: Vec<CheckpointEntry> = checkpoints
            .into_iter()
            .map(|cp| CheckpointEntry {
                timestamp: cp.timestamp,
                checkpoint_id: cp.id.0,
                state: cp.state_snapshot,
                delta_from_previous: None,
                transaction_id: cp.metadata.transaction_id,
            })
            .collect();

        // Apply component filter
        if let Some(ref filter) = query.component_filter {
            for entry in &mut entries {
                entry.state.components.retain(|k, _| filter.contains(k));
            }
        }

        // Compute deltas if requested
        if query.include_deltas && entries.len() > 1 {
            self.compute_deltas(&mut entries);
        }

        // Apply ordering
        match query.order {
            QueryOrder::Ascending => {} // Already in ascending order from storage
            QueryOrder::Descending => entries.reverse(),
        }

        let total_changes = entries.len();

        // Apply limit
        if let Some(limit) = query.limit {
            entries.truncate(limit);
        }

        Ok(DuringResult {
            entity_id,
            checkpoints: entries,
            total_changes,
        })
    }

    /// Compute deltas between consecutive checkpoint entries.
    fn compute_deltas(&self, entries: &mut [CheckpointEntry]) {
        use crate::delta::EntityDelta;

        for i in 1..entries.len() {
            let prev_components = entries[i - 1].state.components.clone();
            let curr_components = &entries[i].state.components;

            let delta = EntityDelta::compute(&prev_components, curr_components);

            if !delta.is_empty() {
                entries[i].delta_from_previous = Some(delta);
            }
        }
    }

    /// Count the number of changes for an entity in a time range.
    pub fn count_changes(&self, entity_id: Uuid, range: TimeRange) -> TemporalResult<usize> {
        let checkpoints = self.storage.list_checkpoints(entity_id, range.start, range.end)?;
        Ok(checkpoints.len())
    }

    /// Get the first checkpoint in a time range.
    pub fn get_first_in_range(
        &self,
        entity_id: Uuid,
        range: TimeRange,
    ) -> TemporalResult<Option<CheckpointEntry>> {
        let checkpoints = self.storage.list_checkpoints(entity_id, range.start, range.end)?;
        Ok(checkpoints.into_iter().next().map(|cp| CheckpointEntry {
            timestamp: cp.timestamp,
            checkpoint_id: cp.id.0,
            state: cp.state_snapshot,
            delta_from_previous: None,
            transaction_id: cp.metadata.transaction_id,
        }))
    }

    /// Get the last checkpoint in a time range.
    pub fn get_last_in_range(
        &self,
        entity_id: Uuid,
        range: TimeRange,
    ) -> TemporalResult<Option<CheckpointEntry>> {
        let checkpoints = self.storage.list_checkpoints(entity_id, range.start, range.end)?;
        Ok(checkpoints.into_iter().last().map(|cp| CheckpointEntry {
            timestamp: cp.timestamp,
            checkpoint_id: cp.id.0,
            state: cp.state_snapshot,
            delta_from_previous: None,
            transaction_id: cp.metadata.transaction_id,
        }))
    }

    /// Build a timeline of events for an entity.
    pub fn build_timeline(
        &self,
        entity_id: Uuid,
        range: TimeRange,
    ) -> TemporalResult<EntityTimeline> {
        let query = DuringQuery::from_range(range)
            .for_entity(entity_id)
            .with_deltas();

        let result = self.execute_single(entity_id, &query)?;

        let mut events = Vec::new();

        for (i, entry) in result.checkpoints.iter().enumerate() {
            let event_type = if i == 0 {
                TimelineEventType::Created
            } else {
                TimelineEventType::Modified
            };

            let affected_components = if let Some(ref delta) = entry.delta_from_previous {
                let mut affected = Vec::new();
                affected.extend(delta.added_components.iter().cloned());
                affected.extend(delta.removed_components.iter().cloned());
                affected.extend(delta.component_deltas.iter().map(|d| d.component_type.clone()));
                affected
            } else {
                entry.state.components.keys().cloned().collect()
            };

            events.push(TimelineEvent {
                timestamp: entry.timestamp,
                event_type,
                checkpoint_id: entry.checkpoint_id,
                affected_components,
            });
        }

        Ok(EntityTimeline {
            entity_id,
            events,
            time_range: range,
        })
    }
}

// ============================================================================
// DuringQueryBuilder - Fluent builder API
// ============================================================================

/// Fluent builder for constructing During queries.
pub struct DuringQueryBuilder {
    start: Timestamp,
    end: Timestamp,
    entity_ids: Vec<Uuid>,
    components: Vec<String>,
    include_deltas: bool,
    limit: Option<usize>,
    order: QueryOrder,
}

impl DuringQueryBuilder {
    /// Create a new builder with a time range.
    pub fn new(start: Timestamp, end: Timestamp) -> Self {
        Self {
            start,
            end,
            entity_ids: Vec::new(),
            components: Vec::new(),
            include_deltas: false,
            limit: None,
            order: QueryOrder::Ascending,
        }
    }

    /// Create a builder from milliseconds since epoch.
    pub fn from_millis(start_ms: i64, end_ms: i64) -> Self {
        Self::new(
            Timestamp::from_millis(start_ms),
            Timestamp::from_millis(end_ms),
        )
    }

    /// Create a builder for the last N hours.
    pub fn last_hours(hours: u64) -> Self {
        let now = Timestamp::now();
        let start = Timestamp::from_millis(now.as_millis() - (hours as i64 * 3600 * 1000));
        Self::new(start, now)
    }

    /// Create a builder for the last N days.
    pub fn last_days(days: u64) -> Self {
        Self::last_hours(days * 24)
    }

    /// Add an entity to query.
    pub fn entity(mut self, id: Uuid) -> Self {
        self.entity_ids.push(id);
        self
    }

    /// Set multiple entities to query.
    pub fn entities(mut self, ids: impl IntoIterator<Item = Uuid>) -> Self {
        self.entity_ids.extend(ids);
        self
    }

    /// Add a component to filter.
    pub fn component(mut self, component_type: impl Into<String>) -> Self {
        self.components.push(component_type.into());
        self
    }

    /// Set multiple components to filter.
    pub fn components(mut self, types: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.components.extend(types.into_iter().map(Into::into));
        self
    }

    /// Include deltas between consecutive checkpoints.
    pub fn with_deltas(mut self) -> Self {
        self.include_deltas = true;
        self
    }

    /// Limit the number of results per entity.
    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Order results in ascending order (oldest first).
    pub fn ascending(mut self) -> Self {
        self.order = QueryOrder::Ascending;
        self
    }

    /// Order results in descending order (newest first).
    pub fn descending(mut self) -> Self {
        self.order = QueryOrder::Descending;
        self
    }

    /// Build the query.
    pub fn build(self) -> TemporalResult<DuringQuery> {
        let mut query = DuringQuery::new(self.start, self.end)?;

        if !self.entity_ids.is_empty() {
            query.entity_ids = Some(self.entity_ids);
        }

        if !self.components.is_empty() {
            query.component_filter = Some(self.components);
        }

        query.include_deltas = self.include_deltas;
        query.limit = self.limit;
        query.order = self.order;

        Ok(query)
    }
}

// ============================================================================
// EntityTimeline - Timeline view of entity changes
// ============================================================================

/// A timeline of events for an entity.
#[derive(Debug, Clone)]
pub struct EntityTimeline {
    /// Entity ID.
    pub entity_id: Uuid,
    /// Timeline events.
    pub events: Vec<TimelineEvent>,
    /// Time range covered.
    pub time_range: TimeRange,
}

impl EntityTimeline {
    /// Get the number of events.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Check if the timeline is empty.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Get the first event.
    pub fn first(&self) -> Option<&TimelineEvent> {
        self.events.first()
    }

    /// Get the last event.
    pub fn last(&self) -> Option<&TimelineEvent> {
        self.events.last()
    }
}

/// A single event in an entity's timeline.
#[derive(Debug, Clone)]
pub struct TimelineEvent {
    /// Timestamp of the event.
    pub timestamp: Timestamp,
    /// Type of event.
    pub event_type: TimelineEventType,
    /// Checkpoint ID.
    pub checkpoint_id: u64,
    /// Components affected by this event.
    pub affected_components: Vec<String>,
}

/// Type of timeline event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimelineEventType {
    /// Entity was created.
    Created,
    /// Entity was modified.
    Modified,
    /// A component was added.
    ComponentAdded(String),
    /// A component was removed.
    ComponentRemoved(String),
    /// Entity was deleted.
    Deleted,
}

// ============================================================================
// ChangedQuery - Change detection
// ============================================================================

/// Type of change detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChangeType {
    /// Property/component was added.
    Added,
    /// Property/component was modified.
    Modified,
    /// Property/component was removed.
    Removed,
}

/// Filter for which change types to include.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChangeTypeFilter {
    /// Include additions.
    pub additions: bool,
    /// Include modifications.
    pub modifications: bool,
    /// Include deletions.
    pub deletions: bool,
}

impl ChangeTypeFilter {
    /// Include all change types.
    pub fn all() -> Self {
        Self {
            additions: true,
            modifications: true,
            deletions: true,
        }
    }

    /// Only include modifications.
    pub fn modifications_only() -> Self {
        Self {
            additions: false,
            modifications: true,
            deletions: false,
        }
    }

    /// Only include additions.
    pub fn additions_only() -> Self {
        Self {
            additions: true,
            modifications: false,
            deletions: false,
        }
    }

    /// Only include deletions.
    pub fn deletions_only() -> Self {
        Self {
            additions: false,
            modifications: false,
            deletions: true,
        }
    }

    /// Check if a change type matches this filter.
    pub fn matches(&self, change_type: ChangeType) -> bool {
        match change_type {
            ChangeType::Added => self.additions,
            ChangeType::Modified => self.modifications,
            ChangeType::Removed => self.deletions,
        }
    }
}

/// Query for entities where specific properties changed within a time range.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangedQuery {
    /// Time range to check for changes.
    pub time_range: TimeRange,
    /// Entity IDs to check.
    pub entity_ids: Vec<Uuid>,
    /// Optional: filter to specific components.
    pub component_filter: Option<Vec<String>>,
    /// Optional: filter to specific property paths.
    pub property_filter: Option<Vec<String>>,
    /// Whether to include actual values in results.
    pub include_values: bool,
    /// Filter for change types to include.
    pub change_types: ChangeTypeFilter,
}

impl ChangedQuery {
    /// Create a new Changed query.
    pub fn new(start: Timestamp, end: Timestamp, entity_ids: Vec<Uuid>) -> TemporalResult<Self> {
        let time_range = TimeRange::new(start, end)?;
        Ok(Self {
            time_range,
            entity_ids,
            component_filter: None,
            property_filter: None,
            include_values: true,
            change_types: ChangeTypeFilter::all(),
        })
    }

    /// Create from a TimeRange.
    pub fn from_range(range: TimeRange, entity_ids: Vec<Uuid>) -> Self {
        Self {
            time_range: range,
            entity_ids,
            component_filter: None,
            property_filter: None,
            include_values: true,
            change_types: ChangeTypeFilter::all(),
        }
    }

    /// Filter to specific components.
    pub fn with_components(mut self, components: Vec<String>) -> Self {
        self.component_filter = Some(components);
        self
    }

    /// Filter to specific property paths.
    pub fn with_properties(mut self, properties: Vec<String>) -> Self {
        self.property_filter = Some(properties);
        self
    }

    /// Exclude values from results (only track what changed, not the values).
    pub fn without_values(mut self) -> Self {
        self.include_values = false;
        self
    }

    /// Set the change type filter.
    pub fn with_change_types(mut self, filter: ChangeTypeFilter) -> Self {
        self.change_types = filter;
        self
    }

    /// Only include modifications.
    pub fn modifications_only(mut self) -> Self {
        self.change_types = ChangeTypeFilter::modifications_only();
        self
    }
}

/// A detected property change.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PropertyChange {
    /// Component where the change occurred.
    pub component: String,
    /// Property path that changed (dot notation for nested).
    pub property_path: String,
    /// Type of change.
    pub change_type: ChangeType,
    /// Timestamp when the change was detected.
    pub timestamp: Timestamp,
    /// Previous value (if include_values was true).
    pub old_value: Option<JsonValue>,
    /// New value (if include_values was true).
    pub new_value: Option<JsonValue>,
}

impl PropertyChange {
    /// Get the full path including component.
    pub fn full_path(&self) -> String {
        format!("{}.{}", self.component, self.property_path)
    }

    /// Check if this is an addition.
    pub fn is_addition(&self) -> bool {
        self.change_type == ChangeType::Added
    }

    /// Check if this is a modification.
    pub fn is_modification(&self) -> bool {
        self.change_type == ChangeType::Modified
    }

    /// Check if this is a removal.
    pub fn is_removal(&self) -> bool {
        self.change_type == ChangeType::Removed
    }
}

/// Summary of changes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChangeSummary {
    /// Total number of changes.
    pub total_changes: usize,
    /// Number of additions.
    pub additions: usize,
    /// Number of modifications.
    pub modifications: usize,
    /// Number of deletions.
    pub deletions: usize,
    /// Components that were affected.
    pub affected_components: std::collections::HashSet<String>,
    /// Timestamp of first change.
    pub first_change: Option<Timestamp>,
    /// Timestamp of last change.
    pub last_change: Option<Timestamp>,
}

/// Result of a Changed query for a single entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangedResult {
    /// Entity ID.
    pub entity_id: Uuid,
    /// All detected changes.
    pub changes: Vec<PropertyChange>,
    /// Summary of changes.
    pub summary: ChangeSummary,
}

impl ChangedResult {
    /// Check if there are any changes.
    pub fn has_changes(&self) -> bool {
        !self.changes.is_empty()
    }

    /// Get the number of changes.
    pub fn len(&self) -> usize {
        self.changes.len()
    }

    /// Check if empty.
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Get changes for a specific component.
    pub fn changes_for_component(&self, component: &str) -> Vec<&PropertyChange> {
        self.changes
            .iter()
            .filter(|c| c.component == component)
            .collect()
    }

    /// Get changes by type.
    pub fn changes_of_type(&self, change_type: ChangeType) -> Vec<&PropertyChange> {
        self.changes
            .iter()
            .filter(|c| c.change_type == change_type)
            .collect()
    }
}

// ============================================================================
// ChangedExecutor - Change detection execution
// ============================================================================

/// Executor for Changed (property change detection) queries.
pub struct ChangedExecutor<S: CheckpointStorageTrait> {
    storage: Arc<S>,
}

impl<S: CheckpointStorageTrait> ChangedExecutor<S> {
    /// Create a new executor with the given storage.
    pub fn new(storage: Arc<S>) -> Self {
        Self { storage }
    }

    /// Execute a Changed query and return results.
    pub fn execute(&self, query: &ChangedQuery) -> TemporalResult<Vec<ChangedResult>> {
        let mut results = Vec::with_capacity(query.entity_ids.len());

        for entity_id in &query.entity_ids {
            let result = self.execute_single(*entity_id, query)?;
            if !result.changes.is_empty() {
                results.push(result);
            }
        }

        Ok(results)
    }

    /// Execute for a single entity.
    pub fn execute_single(
        &self,
        entity_id: Uuid,
        query: &ChangedQuery,
    ) -> TemporalResult<ChangedResult> {
        let checkpoints = self.storage.list_checkpoints(
            entity_id,
            query.time_range.start,
            query.time_range.end,
        )?;

        if checkpoints.is_empty() {
            return Ok(ChangedResult {
                entity_id,
                changes: Vec::new(),
                summary: ChangeSummary::default(),
            });
        }

        let mut all_changes = Vec::new();

        // Compare consecutive checkpoints
        for i in 1..checkpoints.len() {
            let prev = &checkpoints[i - 1];
            let curr = &checkpoints[i];

            let changes = self.detect_changes(
                prev.state_snapshot.components.clone(),
                &curr.state_snapshot.components,
                &query.component_filter,
                &query.property_filter,
                query.include_values,
            );

            for mut change in changes {
                if query.change_types.matches(change.change_type) {
                    change.timestamp = curr.timestamp;
                    all_changes.push(change);
                }
            }
        }

        let summary = Self::compute_summary(&all_changes);

        Ok(ChangedResult {
            entity_id,
            changes: all_changes,
            summary,
        })
    }

    /// Detect changes between two component states.
    fn detect_changes(
        &self,
        prev_components: BTreeMap<String, JsonValue>,
        curr_components: &BTreeMap<String, JsonValue>,
        component_filter: &Option<Vec<String>>,
        property_filter: &Option<Vec<String>>,
        include_values: bool,
    ) -> Vec<PropertyChange> {
        let mut changes = Vec::new();

        // Check for added or modified components
        for (comp_name, curr_value) in curr_components {
            if let Some(ref filter) = component_filter {
                if !filter.contains(comp_name) {
                    continue;
                }
            }

            match prev_components.get(comp_name) {
                None => {
                    // Component was added
                    changes.push(PropertyChange {
                        component: comp_name.clone(),
                        property_path: "*".to_string(),
                        change_type: ChangeType::Added,
                        timestamp: Timestamp::EPOCH,
                        old_value: None,
                        new_value: if include_values {
                            Some(curr_value.clone())
                        } else {
                            None
                        },
                    });
                }
                Some(prev_value) if prev_value != curr_value => {
                    // Component was modified - detect property-level changes
                    let prop_changes = self.detect_property_changes(
                        comp_name,
                        prev_value,
                        curr_value,
                        "",
                        property_filter,
                        include_values,
                    );
                    changes.extend(prop_changes);
                }
                _ => {} // No change
            }
        }

        // Check for removed components
        for (comp_name, prev_value) in &prev_components {
            if !curr_components.contains_key(comp_name) {
                if let Some(ref filter) = component_filter {
                    if !filter.contains(comp_name) {
                        continue;
                    }
                }

                changes.push(PropertyChange {
                    component: comp_name.clone(),
                    property_path: "*".to_string(),
                    change_type: ChangeType::Removed,
                    timestamp: Timestamp::EPOCH,
                    old_value: if include_values {
                        Some(prev_value.clone())
                    } else {
                        None
                    },
                    new_value: None,
                });
            }
        }

        changes
    }

    /// Recursively detect property-level changes.
    fn detect_property_changes(
        &self,
        component: &str,
        prev: &JsonValue,
        curr: &JsonValue,
        path_prefix: &str,
        property_filter: &Option<Vec<String>>,
        include_values: bool,
    ) -> Vec<PropertyChange> {
        let mut changes = Vec::new();

        match (prev, curr) {
            (JsonValue::Object(prev_map), JsonValue::Object(curr_map)) => {
                // Check for added or modified properties
                for (key, curr_val) in curr_map {
                    let path = if path_prefix.is_empty() {
                        key.clone()
                    } else {
                        format!("{}.{}", path_prefix, key)
                    };

                    // Check property filter
                    if let Some(ref filter) = property_filter {
                        if !filter.iter().any(|f| path.starts_with(f) || f.starts_with(&path)) {
                            continue;
                        }
                    }

                    match prev_map.get(key) {
                        None => {
                            changes.push(PropertyChange {
                                component: component.to_string(),
                                property_path: path,
                                change_type: ChangeType::Added,
                                timestamp: Timestamp::EPOCH,
                                old_value: None,
                                new_value: if include_values {
                                    Some(curr_val.clone())
                                } else {
                                    None
                                },
                            });
                        }
                        Some(prev_val) if prev_val != curr_val => {
                            if prev_val.is_object() && curr_val.is_object() {
                                // Recurse into nested objects
                                changes.extend(self.detect_property_changes(
                                    component,
                                    prev_val,
                                    curr_val,
                                    &path,
                                    property_filter,
                                    include_values,
                                ));
                            } else {
                                changes.push(PropertyChange {
                                    component: component.to_string(),
                                    property_path: path,
                                    change_type: ChangeType::Modified,
                                    timestamp: Timestamp::EPOCH,
                                    old_value: if include_values {
                                        Some(prev_val.clone())
                                    } else {
                                        None
                                    },
                                    new_value: if include_values {
                                        Some(curr_val.clone())
                                    } else {
                                        None
                                    },
                                });
                            }
                        }
                        _ => {} // No change
                    }
                }

                // Check for removed properties
                for (key, prev_val) in prev_map {
                    if !curr_map.contains_key(key) {
                        let path = if path_prefix.is_empty() {
                            key.clone()
                        } else {
                            format!("{}.{}", path_prefix, key)
                        };

                        if let Some(ref filter) = property_filter {
                            if !filter.iter().any(|f| path.starts_with(f)) {
                                continue;
                            }
                        }

                        changes.push(PropertyChange {
                            component: component.to_string(),
                            property_path: path,
                            change_type: ChangeType::Removed,
                            timestamp: Timestamp::EPOCH,
                            old_value: if include_values {
                                Some(prev_val.clone())
                            } else {
                                None
                            },
                            new_value: None,
                        });
                    }
                }
            }
            _ => {
                // Non-object values - treat as single modification
                let path = if path_prefix.is_empty() {
                    "*".to_string()
                } else {
                    path_prefix.to_string()
                };

                changes.push(PropertyChange {
                    component: component.to_string(),
                    property_path: path,
                    change_type: ChangeType::Modified,
                    timestamp: Timestamp::EPOCH,
                    old_value: if include_values {
                        Some(prev.clone())
                    } else {
                        None
                    },
                    new_value: if include_values {
                        Some(curr.clone())
                    } else {
                        None
                    },
                });
            }
        }

        changes
    }

    /// Compute summary from a list of changes.
    fn compute_summary(changes: &[PropertyChange]) -> ChangeSummary {
        let mut summary = ChangeSummary {
            total_changes: changes.len(),
            ..Default::default()
        };

        for change in changes {
            match change.change_type {
                ChangeType::Added => summary.additions += 1,
                ChangeType::Modified => summary.modifications += 1,
                ChangeType::Removed => summary.deletions += 1,
            }

            summary.affected_components.insert(change.component.clone());

            match summary.first_change {
                None => summary.first_change = Some(change.timestamp),
                Some(first) if change.timestamp.is_before(first) => {
                    summary.first_change = Some(change.timestamp);
                }
                _ => {}
            }

            match summary.last_change {
                None => summary.last_change = Some(change.timestamp),
                Some(last) if change.timestamp.is_after(last) => {
                    summary.last_change = Some(change.timestamp);
                }
                _ => {}
            }
        }

        summary
    }
}

// ============================================================================
// ChangedQueryBuilder - Fluent builder API
// ============================================================================

/// Fluent builder for constructing Changed queries.
pub struct ChangedQueryBuilder {
    start: Timestamp,
    end: Timestamp,
    entity_ids: Vec<Uuid>,
    components: Vec<String>,
    properties: Vec<String>,
    include_values: bool,
    change_types: ChangeTypeFilter,
}

impl ChangedQueryBuilder {
    /// Create a new builder with a time range.
    pub fn new(start: Timestamp, end: Timestamp) -> Self {
        Self {
            start,
            end,
            entity_ids: Vec::new(),
            components: Vec::new(),
            properties: Vec::new(),
            include_values: true,
            change_types: ChangeTypeFilter::all(),
        }
    }

    /// Create a builder from milliseconds since epoch.
    pub fn from_millis(start_ms: i64, end_ms: i64) -> Self {
        Self::new(
            Timestamp::from_millis(start_ms),
            Timestamp::from_millis(end_ms),
        )
    }

    /// Add an entity to check.
    pub fn entity(mut self, id: Uuid) -> Self {
        self.entity_ids.push(id);
        self
    }

    /// Set multiple entities to check.
    pub fn entities(mut self, ids: impl IntoIterator<Item = Uuid>) -> Self {
        self.entity_ids.extend(ids);
        self
    }

    /// Add a component filter.
    pub fn component(mut self, name: impl Into<String>) -> Self {
        self.components.push(name.into());
        self
    }

    /// Add a property filter.
    pub fn property(mut self, path: impl Into<String>) -> Self {
        self.properties.push(path.into());
        self
    }

    /// Exclude values from results.
    pub fn without_values(mut self) -> Self {
        self.include_values = false;
        self
    }

    /// Only include modifications.
    pub fn only_modifications(mut self) -> Self {
        self.change_types = ChangeTypeFilter::modifications_only();
        self
    }

    /// Only include additions.
    pub fn only_additions(mut self) -> Self {
        self.change_types = ChangeTypeFilter::additions_only();
        self
    }

    /// Only include deletions.
    pub fn only_deletions(mut self) -> Self {
        self.change_types = ChangeTypeFilter::deletions_only();
        self
    }

    /// Build the query.
    pub fn build(self) -> TemporalResult<ChangedQuery> {
        if self.entity_ids.is_empty() {
            return Err(TemporalError::QueryError(
                "$changed requires at least one entity_id".into(),
            ));
        }

        let mut query = ChangedQuery::new(self.start, self.end, self.entity_ids)?;

        if !self.components.is_empty() {
            query.component_filter = Some(self.components);
        }

        if !self.properties.is_empty() {
            query.property_filter = Some(self.properties);
        }

        query.include_values = self.include_values;
        query.change_types = self.change_types;

        Ok(query)
    }
}

// ============================================================================
// Unified Temporal Query Executor
// ============================================================================

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Statistics for temporal query execution.
#[derive(Debug, Default)]
pub struct TemporalQueryStats {
    /// Number of $asOf queries executed.
    pub asof_queries: AtomicU64,
    /// Number of $during queries executed.
    pub during_queries: AtomicU64,
    /// Number of $changed queries executed.
    pub changed_queries: AtomicU64,
    /// Total query execution time in nanoseconds.
    pub total_query_time_ns: AtomicU64,
    /// Number of cache hits.
    pub cache_hits: AtomicU64,
    /// Number of cache misses.
    pub cache_misses: AtomicU64,
}

impl TemporalQueryStats {
    /// Create new stats with zero counters.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get the total number of queries executed.
    pub fn total_queries(&self) -> u64 {
        self.asof_queries.load(Ordering::Relaxed)
            + self.during_queries.load(Ordering::Relaxed)
            + self.changed_queries.load(Ordering::Relaxed)
    }

    /// Get average query time in nanoseconds.
    pub fn average_query_time_ns(&self) -> u64 {
        let total = self.total_queries();
        if total == 0 {
            0
        } else {
            self.total_query_time_ns.load(Ordering::Relaxed) / total
        }
    }

    /// Get cache hit rate (0.0 to 1.0).
    pub fn cache_hit_rate(&self) -> f64 {
        let hits = self.cache_hits.load(Ordering::Relaxed);
        let misses = self.cache_misses.load(Ordering::Relaxed);
        let total = hits + misses;
        if total == 0 {
            0.0
        } else {
            hits as f64 / total as f64
        }
    }

    /// Reset all statistics.
    pub fn reset(&self) {
        self.asof_queries.store(0, Ordering::Relaxed);
        self.during_queries.store(0, Ordering::Relaxed);
        self.changed_queries.store(0, Ordering::Relaxed);
        self.total_query_time_ns.store(0, Ordering::Relaxed);
        self.cache_hits.store(0, Ordering::Relaxed);
        self.cache_misses.store(0, Ordering::Relaxed);
    }
}

/// Unified temporal query enum.
#[derive(Debug, Clone)]
pub enum TemporalQuery {
    /// Point-in-time query.
    AsOf(AsOfQuery),
    /// Range query.
    During(DuringQuery),
    /// Change detection query.
    Changed(ChangedQuery),
}

impl TemporalQuery {
    /// Create an AsOf query.
    pub fn as_of(timestamp: Timestamp) -> Self {
        Self::AsOf(AsOfQuery::new(timestamp))
    }

    /// Create a During query.
    pub fn during(start: Timestamp, end: Timestamp) -> TemporalResult<Self> {
        Ok(Self::During(DuringQuery::new(start, end)?))
    }

    /// Get the query type name.
    pub fn query_type(&self) -> &'static str {
        match self {
            Self::AsOf(_) => "asOf",
            Self::During(_) => "during",
            Self::Changed(_) => "changed",
        }
    }
}

/// Result from a temporal query execution.
#[derive(Debug)]
pub enum TemporalQueryResult {
    /// Results from an AsOf query.
    AsOf(Vec<AsOfResult>),
    /// Results from a During query.
    During(Vec<DuringResult>),
    /// Results from a Changed query.
    Changed(Vec<ChangedResult>),
}

impl TemporalQueryResult {
    /// Get the number of entities in the result.
    pub fn entity_count(&self) -> usize {
        match self {
            Self::AsOf(results) => results.len(),
            Self::During(results) => results.len(),
            Self::Changed(results) => results.len(),
        }
    }

    /// Check if the result is empty.
    pub fn is_empty(&self) -> bool {
        self.entity_count() == 0
    }

    /// Get the query type name.
    pub fn query_type(&self) -> &'static str {
        match self {
            Self::AsOf(_) => "asOf",
            Self::During(_) => "during",
            Self::Changed(_) => "changed",
        }
    }

    /// Convert results to an entity-keyed map of snapshots.
    pub fn to_entity_map(&self) -> HashMap<Uuid, Vec<EntitySnapshot>> {
        match self {
            Self::AsOf(results) => results
                .iter()
                .map(|r| (r.entity_id, vec![r.state.clone()]))
                .collect(),
            Self::During(results) => results
                .iter()
                .map(|r| {
                    let snapshots = r.checkpoints.iter().map(|cp| cp.state.clone()).collect();
                    (r.entity_id, snapshots)
                })
                .collect(),
            Self::Changed(_) => {
                // Changed queries don't return full snapshots
                HashMap::new()
            }
        }
    }

    /// Convert results to JSON.
    pub fn to_json(&self) -> TemporalResult<JsonValue> {
        match self {
            Self::AsOf(results) => {
                let arr: Vec<JsonValue> = results
                    .iter()
                    .map(|r| {
                        serde_json::json!({
                            "entity_id": r.entity_id.to_string(),
                            "timestamp": r.timestamp.as_millis(),
                            "found": true,
                            "state": &r.state.components,
                        })
                    })
                    .collect();
                Ok(JsonValue::Array(arr))
            }
            Self::During(results) => {
                let arr: Vec<JsonValue> = results
                    .iter()
                    .map(|r| {
                        serde_json::json!({
                            "entity_id": r.entity_id.to_string(),
                            "total_changes": r.total_changes,
                            "checkpoints": r.checkpoints.iter().map(|cp| {
                                serde_json::json!({
                                    "timestamp": cp.timestamp.as_millis(),
                                    "state": &cp.state.components,
                                })
                            }).collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                Ok(JsonValue::Array(arr))
            }
            Self::Changed(results) => {
                let arr: Vec<JsonValue> = results
                    .iter()
                    .map(|r| {
                        serde_json::json!({
                            "entity_id": r.entity_id.to_string(),
                            "changes": r.changes.iter().map(|c| {
                                serde_json::json!({
                                    "component": &c.component,
                                    "path": &c.property_path,
                                    "type": format!("{:?}", c.change_type),
                                    "old": &c.old_value,
                                    "new": &c.new_value,
                                })
                            }).collect::<Vec<_>>(),
                            "summary": {
                                "total": r.summary.total_changes,
                                "added": r.summary.additions,
                                "modified": r.summary.modifications,
                                "removed": r.summary.deletions,
                            },
                        })
                    })
                    .collect();
                Ok(JsonValue::Array(arr))
            }
        }
    }

    /// Unwrap as AsOf results.
    pub fn as_asof(&self) -> Option<&Vec<AsOfResult>> {
        match self {
            Self::AsOf(r) => Some(r),
            _ => None,
        }
    }

    /// Unwrap as During results.
    pub fn as_during(&self) -> Option<&Vec<DuringResult>> {
        match self {
            Self::During(r) => Some(r),
            _ => None,
        }
    }

    /// Unwrap as Changed results.
    pub fn as_changed(&self) -> Option<&Vec<ChangedResult>> {
        match self {
            Self::Changed(r) => Some(r),
            _ => None,
        }
    }
}

/// Unified executor for all temporal query types.
///
/// Provides a single entry point for executing temporal queries with
/// statistics tracking and a consistent interface.
pub struct TemporalQueryExecutor<S: CheckpointStorageTrait> {
    /// Storage backend.
    storage: Arc<S>,
    /// Query statistics.
    stats: TemporalQueryStats,
}

impl<S: CheckpointStorageTrait> TemporalQueryExecutor<S> {
    /// Create a new temporal query executor.
    pub fn new(storage: Arc<S>) -> Self {
        Self {
            storage,
            stats: TemporalQueryStats::new(),
        }
    }

    /// Execute a temporal query.
    pub fn execute(&self, query: TemporalQuery) -> TemporalResult<TemporalQueryResult> {
        let start = Instant::now();

        let result = match query {
            TemporalQuery::AsOf(q) => {
                self.stats.asof_queries.fetch_add(1, Ordering::Relaxed);
                let executor = AsOfExecutor::new(Arc::clone(&self.storage));
                TemporalQueryResult::AsOf(executor.execute(&q)?)
            }
            TemporalQuery::During(q) => {
                self.stats.during_queries.fetch_add(1, Ordering::Relaxed);
                let executor = DuringExecutor::new(Arc::clone(&self.storage));
                TemporalQueryResult::During(executor.execute(&q)?)
            }
            TemporalQuery::Changed(q) => {
                self.stats.changed_queries.fetch_add(1, Ordering::Relaxed);
                let executor = ChangedExecutor::new(Arc::clone(&self.storage));
                TemporalQueryResult::Changed(executor.execute(&q)?)
            }
        };

        let duration = start.elapsed();
        self.stats
            .total_query_time_ns
            .fetch_add(duration.as_nanos() as u64, Ordering::Relaxed);

        Ok(result)
    }

    /// Execute an AsOf query directly.
    pub fn as_of(
        &self,
        timestamp: Timestamp,
        entity_ids: Vec<Uuid>,
    ) -> TemporalResult<Vec<AsOfResult>> {
        let query = AsOfQuery::new(timestamp).for_entities(entity_ids);
        let start = Instant::now();

        self.stats.asof_queries.fetch_add(1, Ordering::Relaxed);
        let executor = AsOfExecutor::new(Arc::clone(&self.storage));
        let result = executor.execute(&query)?;

        let duration = start.elapsed();
        self.stats
            .total_query_time_ns
            .fetch_add(duration.as_nanos() as u64, Ordering::Relaxed);

        Ok(result)
    }

    /// Execute a During query directly.
    pub fn during(
        &self,
        start_ts: Timestamp,
        end_ts: Timestamp,
        entity_ids: Vec<Uuid>,
    ) -> TemporalResult<Vec<DuringResult>> {
        let query = DuringQuery::new(start_ts, end_ts)?.for_entities(entity_ids);
        let start = Instant::now();

        self.stats.during_queries.fetch_add(1, Ordering::Relaxed);
        let executor = DuringExecutor::new(Arc::clone(&self.storage));
        let result = executor.execute(&query)?;

        let duration = start.elapsed();
        self.stats
            .total_query_time_ns
            .fetch_add(duration.as_nanos() as u64, Ordering::Relaxed);

        Ok(result)
    }

    /// Execute a Changed query directly.
    pub fn changed(
        &self,
        start_ts: Timestamp,
        end_ts: Timestamp,
        entity_ids: Vec<Uuid>,
    ) -> TemporalResult<Vec<ChangedResult>> {
        let query = ChangedQuery::new(start_ts, end_ts, entity_ids)?;
        let start = Instant::now();

        self.stats.changed_queries.fetch_add(1, Ordering::Relaxed);
        let executor = ChangedExecutor::new(Arc::clone(&self.storage));
        let result = executor.execute(&query)?;

        let duration = start.elapsed();
        self.stats
            .total_query_time_ns
            .fetch_add(duration.as_nanos() as u64, Ordering::Relaxed);

        Ok(result)
    }

    /// Get query statistics.
    pub fn stats(&self) -> &TemporalQueryStats {
        &self.stats
    }

    /// Get the underlying storage.
    pub fn storage(&self) -> &Arc<S> {
        &self.storage
    }
}

// ============================================================================
// Temporal Query Planning
// ============================================================================

/// Source of entities for a temporal query.
#[derive(Debug, Clone)]
pub enum EntitySource {
    /// Specific entity IDs.
    Ids(Vec<Uuid>),
    /// Scan all entities with a component type.
    Scan {
        /// Component type to scan for.
        component_type: String,
    },
    /// Sub-query result.
    SubQuery(Box<TemporalPlanNode>),
}

/// Type of temporal join operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemporalJoinType {
    /// Entities must exist at the same time.
    SameTime,
    /// Entities in sequence (one after another).
    Sequential,
    /// Entities with overlapping time ranges.
    Overlapping,
}

/// Plan node for temporal query execution.
#[derive(Debug, Clone)]
pub enum TemporalPlanNode {
    /// Scan entity state at a specific point in time.
    AsOfScan {
        /// Timestamp to query at.
        timestamp: Timestamp,
        /// Source of entities.
        entity_source: EntitySource,
        /// Optional component filter.
        component_filter: Option<Vec<String>>,
    },
    /// Scan entity versions in a time range.
    DuringScan {
        /// Time range to scan.
        time_range: TimeRange,
        /// Source of entities.
        entity_source: EntitySource,
        /// Whether to include delta information.
        include_deltas: bool,
    },
    /// Scan for property changes in a time range.
    ChangedScan {
        /// Time range to scan.
        time_range: TimeRange,
        /// Source of entities.
        entity_source: EntitySource,
        /// Optional property filter.
        property_filter: Option<Vec<String>>,
    },
    /// Join two temporal query results.
    TemporalJoin {
        /// Left side of the join.
        left: Box<TemporalPlanNode>,
        /// Right side of the join.
        right: Box<TemporalPlanNode>,
        /// Type of temporal join.
        join_type: TemporalJoinType,
    },
}

/// Planner for temporal queries.
///
/// Converts plan nodes into executable queries and runs them.
pub struct TemporalQueryPlanner<S: CheckpointStorageTrait> {
    /// The executor to use for running queries.
    executor: Arc<TemporalQueryExecutor<S>>,
}

impl<S: CheckpointStorageTrait> TemporalQueryPlanner<S> {
    /// Create a new planner with the given executor.
    pub fn new(executor: Arc<TemporalQueryExecutor<S>>) -> Self {
        Self { executor }
    }

    /// Convert a plan node into a temporal query.
    pub fn plan(&self, node: TemporalPlanNode) -> TemporalResult<TemporalQuery> {
        match node {
            TemporalPlanNode::AsOfScan {
                timestamp,
                entity_source,
                component_filter,
            } => {
                let mut query = AsOfQuery::new(timestamp);

                if let EntitySource::Ids(ids) = entity_source {
                    query = query.for_entities(ids);
                }

                if let Some(filter) = component_filter {
                    query = query.with_components(filter);
                }

                Ok(TemporalQuery::AsOf(query))
            }
            TemporalPlanNode::DuringScan {
                time_range,
                entity_source,
                include_deltas,
            } => {
                let mut query = DuringQuery::new(time_range.start, time_range.end)?;

                if let EntitySource::Ids(ids) = entity_source {
                    query = query.for_entities(ids);
                }

                if include_deltas {
                    query = query.with_deltas();
                }

                Ok(TemporalQuery::During(query))
            }
            TemporalPlanNode::ChangedScan {
                time_range,
                entity_source,
                property_filter,
            } => {
                let entity_ids = match entity_source {
                    EntitySource::Ids(ids) => ids,
                    _ => {
                        return Err(TemporalError::QueryError(
                            "$changed requires explicit entity IDs".into(),
                        ))
                    }
                };

                let mut query = ChangedQuery::new(time_range.start, time_range.end, entity_ids)?;

                if let Some(filter) = property_filter {
                    query = query.with_properties(filter);
                }

                Ok(TemporalQuery::Changed(query))
            }
            TemporalPlanNode::TemporalJoin { .. } => Err(TemporalError::QueryError(
                "Temporal joins not yet supported".into(),
            )),
        }
    }

    /// Execute a plan node directly.
    pub fn execute_plan(&self, node: TemporalPlanNode) -> TemporalResult<TemporalQueryResult> {
        let query = self.plan(node)?;
        self.executor.execute(query)
    }

    /// Get the underlying executor.
    pub fn executor(&self) -> &Arc<TemporalQueryExecutor<S>> {
        &self.executor
    }
}

// ============================================================================
// Entity Provider Trait (for integration with main query executor)
// ============================================================================

/// Trait for providing current entity state.
///
/// This allows the temporal executor to integrate with the main
/// query executor by providing access to current (non-temporal) state.
pub trait EntityProvider: Send + Sync {
    /// Get the current state of an entity.
    fn get_current_state(&self, entity_id: Uuid) -> Option<EntitySnapshot>;

    /// Query entities matching a predicate.
    fn query_entities(&self, predicate: &dyn Fn(&EntitySnapshot) -> bool) -> Vec<Uuid>;
}

/// Hook for integrating temporal queries with the main query executor.
pub struct TemporalQueryHook<S: CheckpointStorageTrait> {
    /// The temporal query executor.
    executor: Arc<TemporalQueryExecutor<S>>,
}

impl<S: CheckpointStorageTrait> TemporalQueryHook<S> {
    /// Create a new temporal query hook.
    pub fn new(executor: Arc<TemporalQueryExecutor<S>>) -> Self {
        Self { executor }
    }

    /// Apply temporal context to a set of entities.
    ///
    /// If a timestamp is provided, returns historical state at that time.
    /// Otherwise, uses the provider to get current state.
    pub fn apply_temporal_context<P: EntityProvider>(
        &self,
        entity_ids: &[Uuid],
        timestamp: Option<Timestamp>,
        provider: &P,
    ) -> TemporalResult<Vec<(Uuid, EntitySnapshot)>> {
        match timestamp {
            Some(ts) => {
                let results = self.executor.as_of(ts, entity_ids.to_vec())?;
                Ok(results
                    .into_iter()
                    .map(|r| (r.entity_id, r.state))
                    .collect())
            }
            None => Ok(entity_ids
                .iter()
                .filter_map(|&id| provider.get_current_state(id).map(|state| (id, state)))
                .collect()),
        }
    }

    /// Filter entities by a temporal predicate.
    ///
    /// Returns entity IDs that have at least one checkpoint matching
    /// the predicate within the time range.
    pub fn filter_by_temporal_predicate<F>(
        &self,
        entity_ids: &[Uuid],
        time_range: TimeRange,
        predicate: F,
    ) -> TemporalResult<Vec<Uuid>>
    where
        F: Fn(&EntitySnapshot) -> bool,
    {
        let results = self
            .executor
            .during(time_range.start, time_range.end, entity_ids.to_vec())?;

        Ok(results
            .into_iter()
            .filter(|r| r.checkpoints.iter().any(|cp| predicate(&cp.state)))
            .map(|r| r.entity_id)
            .collect())
    }

    /// Get the underlying executor.
    pub fn executor(&self) -> &Arc<TemporalQueryExecutor<S>> {
        &self.executor
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::CheckpointBuilder;
    use crate::storage::InMemoryCheckpointStorage;

    fn create_test_storage() -> Arc<InMemoryCheckpointStorage> {
        Arc::new(InMemoryCheckpointStorage::new())
    }

    // ------------------------------------------------------------------------
    // AsOfQuery tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_asof_query_new() {
        let timestamp = Timestamp::from_millis(1000);
        let query = AsOfQuery::new(timestamp);

        assert_eq!(query.timestamp, timestamp);
        assert!(query.entity_ids.is_none());
        assert!(query.component_filter.is_none());
        assert!(query.projection.is_none());
    }

    #[test]
    fn test_asof_query_at_millis() {
        let query = AsOfQuery::at_millis(1704067200000);
        assert_eq!(query.timestamp.as_millis(), 1704067200000);
    }

    #[test]
    fn test_asof_query_from_iso() {
        let query = AsOfQuery::from_iso("2024-01-01T00:00:00Z").unwrap();
        assert_eq!(query.timestamp.as_millis(), 1704067200000);
    }

    #[test]
    fn test_asof_query_from_iso_invalid() {
        let result = AsOfQuery::from_iso("not-a-timestamp");
        assert!(result.is_err());
    }

    #[test]
    fn test_asof_query_for_entity() {
        let entity_id = Uuid::new_v4();
        let query = AsOfQuery::at_millis(1000).for_entity(entity_id);

        assert!(query.is_single_entity());
        assert_eq!(query.single_entity_id(), Some(entity_id));
    }

    #[test]
    fn test_asof_query_for_entities() {
        let ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        let query = AsOfQuery::at_millis(1000).for_entities(ids.clone());

        assert!(!query.is_single_entity());
        assert_eq!(query.entity_ids, Some(ids));
    }

    #[test]
    fn test_asof_query_with_components() {
        let query = AsOfQuery::at_millis(1000)
            .with_components(vec!["Position".to_string(), "Health".to_string()]);

        assert_eq!(query.component_filter.unwrap().len(), 2);
    }

    #[test]
    fn test_asof_query_project() {
        let query = AsOfQuery::at_millis(1000).project(vec!["x".to_string(), "y".to_string()]);

        assert_eq!(query.projection.unwrap().len(), 2);
    }

    // ------------------------------------------------------------------------
    // AsOfExecutor tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_executor_single_entity() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        // Create checkpoint at t=1000
        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0, "y": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        // Create checkpoint at t=2000
        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 10, "y": 5}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        // Query at t=1500 (should get state from t=1000)
        let query = AsOfQuery::at_millis(1500).for_entity(entity_id);
        let results = executor.execute(&query).unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].get_component("Position").unwrap()["x"], 0);
        assert!(!results[0].reconstructed_from_deltas);
    }

    #[test]
    fn test_executor_entity_not_exist() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        // Create checkpoint at t=2000
        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp).unwrap();

        // Query at t=1000 (before entity existed)
        let query = AsOfQuery::at_millis(1000).for_entity(entity_id);
        let results = executor.execute(&query).unwrap();

        assert!(results.is_empty());
    }

    #[test]
    fn test_executor_component_filter() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .component("Health", serde_json::json!({"current": 100}))
            .component("Velocity", serde_json::json!({"vx": 1}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp).unwrap();

        let query = AsOfQuery::at_millis(1500)
            .for_entity(entity_id)
            .with_components(vec!["Position".to_string(), "Health".to_string()]);

        let results = executor.execute(&query).unwrap();

        assert!(results[0].has_component("Position"));
        assert!(results[0].has_component("Health"));
        assert!(!results[0].has_component("Velocity"));
    }

    #[test]
    fn test_executor_field_projection() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 10, "y": 20, "z": 30}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp).unwrap();

        let query = AsOfQuery::at_millis(1500)
            .for_entity(entity_id)
            .project(vec!["x".to_string()]);

        let results = executor.execute(&query).unwrap();
        let pos = results[0].get_component("Position").unwrap();

        assert!(pos.get("x").is_some());
        assert!(pos.get("y").is_none());
        assert!(pos.get("z").is_none());
    }

    #[test]
    fn test_executor_multiple_entities() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();
        let entity3 = Uuid::new_v4();

        // Entity 1: checkpoint at t=1000
        let cp1 = CheckpointBuilder::new(entity1)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 1}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        // Entity 2: checkpoint at t=1000
        let cp2 = CheckpointBuilder::new(entity2)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 2}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        // Entity 3: checkpoint at t=2000 (won't show up at t=1500)
        let cp3 = CheckpointBuilder::new(entity3)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 3}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp3).unwrap();

        let query =
            AsOfQuery::at_millis(1500).for_entities(vec![entity1, entity2, entity3]);
        let results = executor.execute(&query).unwrap();

        // Only entity1 and entity2 existed at t=1500
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_executor_requires_entity_ids() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage);

        let query = AsOfQuery::at_millis(1000); // No entity_ids
        let result = executor.execute(&query);

        assert!(result.is_err());
    }

    #[test]
    fn test_get_component_at() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 42, "y": 24}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp).unwrap();

        let result = executor
            .get_component_at(entity_id, "Position", Timestamp::from_millis(1500))
            .unwrap();

        assert!(result.is_some());
        assert_eq!(result.unwrap()["x"], 42);
    }

    #[test]
    fn test_get_entity_at() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 1}))
            .component("Health", serde_json::json!({"hp": 100}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp).unwrap();

        let result = executor
            .get_entity_at(entity_id, Timestamp::from_millis(1500))
            .unwrap();

        assert!(result.is_some());
        let r = result.unwrap();
        assert!(r.has_component("Position"));
        assert!(r.has_component("Health"));
    }

    // ------------------------------------------------------------------------
    // AsOfResult tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_asof_result_get_field() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 10, "y": 20}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp).unwrap();

        let result = executor
            .get_entity_at(entity_id, Timestamp::from_millis(1500))
            .unwrap()
            .unwrap();

        assert_eq!(result.get_field("Position.x").unwrap(), &serde_json::json!(10));
        assert_eq!(result.get_field("Position.y").unwrap(), &serde_json::json!(20));
        assert!(result.get_field("Position.z").is_none());
        assert!(result.get_field("Invalid").is_none());
    }

    #[test]
    fn test_asof_result_component_types() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .component("Health", serde_json::json!({"hp": 100}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp).unwrap();

        let result = executor
            .get_entity_at(entity_id, Timestamp::from_millis(1500))
            .unwrap()
            .unwrap();

        let types = result.component_types();
        assert!(types.contains(&"Position"));
        assert!(types.contains(&"Health"));
    }

    // ------------------------------------------------------------------------
    // AsOfQueryBuilder tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_query_builder_new() {
        let query = AsOfQueryBuilder::new(Timestamp::from_millis(1000)).build();
        assert_eq!(query.timestamp.as_millis(), 1000);
    }

    #[test]
    fn test_query_builder_at_millis() {
        let query = AsOfQueryBuilder::at_millis(1704067200000).build();
        assert_eq!(query.timestamp.as_millis(), 1704067200000);
    }

    #[test]
    fn test_query_builder_from_iso() {
        let query = AsOfQueryBuilder::from_iso("2024-01-01T00:00:00Z")
            .unwrap()
            .build();
        assert_eq!(query.timestamp.as_millis(), 1704067200000);
    }

    #[test]
    fn test_query_builder_entity() {
        let entity_id = Uuid::new_v4();
        let query = AsOfQueryBuilder::at_millis(1000)
            .entity(entity_id)
            .build();

        assert_eq!(query.entity_ids, Some(vec![entity_id]));
    }

    #[test]
    fn test_query_builder_entities() {
        let ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        let query = AsOfQueryBuilder::at_millis(1000)
            .entities(ids.clone())
            .build();

        assert_eq!(query.entity_ids, Some(ids));
    }

    #[test]
    fn test_query_builder_component() {
        let query = AsOfQueryBuilder::at_millis(1000)
            .component("Position")
            .component("Health")
            .build();

        assert_eq!(
            query.component_filter,
            Some(vec!["Position".to_string(), "Health".to_string()])
        );
    }

    #[test]
    fn test_query_builder_components() {
        let query = AsOfQueryBuilder::at_millis(1000)
            .components(["Position", "Health"])
            .build();

        assert_eq!(
            query.component_filter,
            Some(vec!["Position".to_string(), "Health".to_string()])
        );
    }

    #[test]
    fn test_query_builder_field() {
        let query = AsOfQueryBuilder::at_millis(1000)
            .field("x")
            .field("y")
            .build();

        assert_eq!(
            query.projection,
            Some(vec!["x".to_string(), "y".to_string()])
        );
    }

    #[test]
    fn test_query_builder_fields() {
        let query = AsOfQueryBuilder::at_millis(1000)
            .fields(["x", "y", "z"])
            .build();

        assert_eq!(
            query.projection,
            Some(vec!["x".to_string(), "y".to_string(), "z".to_string()])
        );
    }

    #[test]
    fn test_query_builder_full() {
        let entity_id = Uuid::new_v4();
        let query = AsOfQueryBuilder::at_millis(1000)
            .entity(entity_id)
            .component("Position")
            .field("x")
            .build();

        assert_eq!(query.timestamp.as_millis(), 1000);
        assert_eq!(query.entity_ids, Some(vec![entity_id]));
        assert_eq!(query.component_filter, Some(vec!["Position".to_string()]));
        assert_eq!(query.projection, Some(vec!["x".to_string()]));
    }

    // ------------------------------------------------------------------------
    // HistoricalSnapshot tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_historical_snapshot_create() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity1)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 1}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity2)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 2}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let snapshot = HistoricalSnapshot::create(
            &executor,
            Timestamp::from_millis(1500),
            vec![entity1, entity2],
        )
        .unwrap();

        assert_eq!(snapshot.entity_count(), 2);
        assert!(snapshot.contains_entity(entity1));
        assert!(snapshot.contains_entity(entity2));
    }

    #[test]
    fn test_historical_snapshot_get_component() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 42}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp).unwrap();

        let snapshot = HistoricalSnapshot::create(
            &executor,
            Timestamp::from_millis(1500),
            vec![entity_id],
        )
        .unwrap();

        let pos = snapshot.get_component(entity_id, "Position").unwrap();
        assert_eq!(pos["x"], 42);
    }

    #[test]
    fn test_historical_snapshot_entity_ids() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity1)
            .timestamp(Timestamp::from_millis(1000))
            .component("A", serde_json::json!({}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity2)
            .timestamp(Timestamp::from_millis(1000))
            .component("B", serde_json::json!({}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let snapshot = HistoricalSnapshot::create(
            &executor,
            Timestamp::from_millis(1500),
            vec![entity1, entity2],
        )
        .unwrap();

        let ids = snapshot.entity_ids();
        assert!(ids.contains(&entity1));
        assert!(ids.contains(&entity2));
    }

    // ------------------------------------------------------------------------
    // DuringQuery tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_during_query_new() {
        let query = DuringQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .unwrap();

        assert_eq!(query.time_range.start, Timestamp::from_millis(1000));
        assert_eq!(query.time_range.end, Timestamp::from_millis(2000));
        assert!(query.entity_ids.is_none());
        assert!(query.component_filter.is_none());
        assert!(query.limit.is_none());
        assert!(!query.include_deltas);
        assert_eq!(query.order, QueryOrder::Ascending);
    }

    #[test]
    fn test_during_query_from_range() {
        let range = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .unwrap();
        let query = DuringQuery::from_range(range);

        assert_eq!(query.time_range, range);
    }

    #[test]
    fn test_during_query_for_entity() {
        let entity_id = Uuid::new_v4();
        let query = DuringQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .unwrap()
        .for_entity(entity_id);

        assert_eq!(query.entity_ids, Some(vec![entity_id]));
    }

    #[test]
    fn test_during_query_with_components() {
        let query = DuringQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .unwrap()
        .with_components(vec!["Position".to_string()]);

        assert!(query.component_filter.is_some());
    }

    #[test]
    fn test_during_query_with_limit() {
        let query = DuringQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .unwrap()
        .with_limit(100);

        assert_eq!(query.limit, Some(100));
    }

    #[test]
    fn test_during_query_with_deltas() {
        let query = DuringQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .unwrap()
        .with_deltas();

        assert!(query.include_deltas);
    }

    #[test]
    fn test_during_query_descending() {
        let query = DuringQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .unwrap()
        .descending();

        assert_eq!(query.order, QueryOrder::Descending);
    }

    // ------------------------------------------------------------------------
    // DuringExecutor tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_during_executor_basic() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        // Create checkpoints at t=0, 1000, 2000, 3000, 4000
        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Value", serde_json::json!({"v": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp).unwrap();
        }

        // Query range [1000, 4000) should return t=1000, 2000, 3000
        let query = DuringQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(4000),
        )
        .unwrap()
        .for_entity(entity_id);

        let results = executor.execute(&query).unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].checkpoints.len(), 3);
        assert_eq!(results[0].total_changes, 3);
    }

    #[test]
    fn test_during_executor_with_deltas() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        for i in 0..3 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Position", serde_json::json!({"x": i * 10}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp).unwrap();
        }

        let query = DuringQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
        )
        .unwrap()
        .for_entity(entity_id)
        .with_deltas();

        let results = executor.execute(&query).unwrap();

        // First checkpoint has no delta (no previous)
        assert!(results[0].checkpoints[0].delta_from_previous.is_none());
        // Second checkpoint has delta
        assert!(results[0].checkpoints[1].delta_from_previous.is_some());
        // Third checkpoint has delta
        assert!(results[0].checkpoints[2].delta_from_previous.is_some());
    }

    #[test]
    fn test_during_executor_ordering() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("V", serde_json::json!({"i": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp).unwrap();
        }

        // Ascending order
        let query_asc = DuringQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(5000),
        )
        .unwrap()
        .for_entity(entity_id)
        .ascending();

        let results_asc = executor.execute(&query_asc).unwrap();
        assert!(
            results_asc[0].checkpoints[0].timestamp.as_millis()
                < results_asc[0].checkpoints[1].timestamp.as_millis()
        );

        // Descending order
        let query_desc = DuringQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(5000),
        )
        .unwrap()
        .for_entity(entity_id)
        .descending();

        let results_desc = executor.execute(&query_desc).unwrap();
        assert!(
            results_desc[0].checkpoints[0].timestamp.as_millis()
                > results_desc[0].checkpoints[1].timestamp.as_millis()
        );
    }

    #[test]
    fn test_during_executor_limit() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        for i in 0..10 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("V", serde_json::json!({"i": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp).unwrap();
        }

        let query = DuringQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(10000),
        )
        .unwrap()
        .for_entity(entity_id)
        .with_limit(3);

        let results = executor.execute(&query).unwrap();

        assert_eq!(results[0].checkpoints.len(), 3);
        assert_eq!(results[0].total_changes, 10);
    }

    #[test]
    fn test_during_executor_component_filter() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 10}))
            .component("Health", serde_json::json!({"hp": 100}))
            .component("Velocity", serde_json::json!({"vx": 5}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp).unwrap();

        let query = DuringQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(2000),
        )
        .unwrap()
        .for_entity(entity_id)
        .with_components(vec!["Position".to_string()]);

        let results = executor.execute(&query).unwrap();

        assert!(results[0].checkpoints[0].has_component("Position"));
        assert!(!results[0].checkpoints[0].has_component("Health"));
        assert!(!results[0].checkpoints[0].has_component("Velocity"));
    }

    #[test]
    fn test_during_executor_multiple_entities() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        for entity_id in [entity1, entity2] {
            for i in 0..3 {
                let cp = CheckpointBuilder::new(entity_id)
                    .timestamp(Timestamp::from_millis(i * 1000))
                    .component("V", serde_json::json!({"i": i}))
                    .build(storage.allocate_id());
                storage.store_checkpoint(&cp).unwrap();
            }
        }

        let query = DuringQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
        )
        .unwrap()
        .for_entities(vec![entity1, entity2]);

        let results = executor.execute(&query).unwrap();

        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_during_executor_requires_entity_ids() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage);

        let query = DuringQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(1000),
        )
        .unwrap();

        let result = executor.execute(&query);
        assert!(result.is_err());
    }

    #[test]
    fn test_during_count_changes() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("V", serde_json::json!({"i": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp).unwrap();
        }

        let range = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(4000),
        )
        .unwrap();

        let count = executor.count_changes(entity_id, range).unwrap();
        assert_eq!(count, 3);
    }

    #[test]
    fn test_during_get_first_in_range() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("V", serde_json::json!({"i": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp).unwrap();
        }

        let range = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(4000),
        )
        .unwrap();

        let first = executor.get_first_in_range(entity_id, range).unwrap().unwrap();
        assert_eq!(first.timestamp.as_millis(), 1000);
    }

    #[test]
    fn test_during_get_last_in_range() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("V", serde_json::json!({"i": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp).unwrap();
        }

        let range = TimeRange::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(4000),
        )
        .unwrap();

        let last = executor.get_last_in_range(entity_id, range).unwrap().unwrap();
        assert_eq!(last.timestamp.as_millis(), 3000);
    }

    // ------------------------------------------------------------------------
    // DuringQueryBuilder tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_during_query_builder_new() {
        let query = DuringQueryBuilder::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .build()
        .unwrap();

        assert_eq!(query.time_range.start, Timestamp::from_millis(1000));
        assert_eq!(query.time_range.end, Timestamp::from_millis(2000));
    }

    #[test]
    fn test_during_query_builder_from_millis() {
        let query = DuringQueryBuilder::from_millis(1000, 2000).build().unwrap();

        assert_eq!(query.time_range.start, Timestamp::from_millis(1000));
        assert_eq!(query.time_range.end, Timestamp::from_millis(2000));
    }

    #[test]
    fn test_during_query_builder_last_hours() {
        let query = DuringQueryBuilder::last_hours(24).build().unwrap();

        let duration_ms = query.time_range.duration_millis();
        // Should be approximately 24 hours
        assert!(duration_ms >= 24 * 3600 * 1000 - 1000);
        assert!(duration_ms <= 24 * 3600 * 1000 + 1000);
    }

    #[test]
    fn test_during_query_builder_last_days() {
        let query = DuringQueryBuilder::last_days(7).build().unwrap();

        let duration_ms = query.time_range.duration_millis();
        // Should be approximately 7 days
        assert!(duration_ms >= 7 * 24 * 3600 * 1000 - 1000);
        assert!(duration_ms <= 7 * 24 * 3600 * 1000 + 1000);
    }

    #[test]
    fn test_during_query_builder_entity() {
        let entity_id = Uuid::new_v4();
        let query = DuringQueryBuilder::from_millis(0, 1000)
            .entity(entity_id)
            .build()
            .unwrap();

        assert_eq!(query.entity_ids, Some(vec![entity_id]));
    }

    #[test]
    fn test_during_query_builder_entities() {
        let ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        let query = DuringQueryBuilder::from_millis(0, 1000)
            .entities(ids.clone())
            .build()
            .unwrap();

        assert_eq!(query.entity_ids, Some(ids));
    }

    #[test]
    fn test_during_query_builder_component() {
        let query = DuringQueryBuilder::from_millis(0, 1000)
            .component("Position")
            .component("Health")
            .build()
            .unwrap();

        assert_eq!(
            query.component_filter,
            Some(vec!["Position".to_string(), "Health".to_string()])
        );
    }

    #[test]
    fn test_during_query_builder_full() {
        let entity_id = Uuid::new_v4();
        let query = DuringQueryBuilder::from_millis(1000, 5000)
            .entity(entity_id)
            .component("Position")
            .with_deltas()
            .limit(100)
            .descending()
            .build()
            .unwrap();

        assert_eq!(query.entity_ids, Some(vec![entity_id]));
        assert_eq!(query.component_filter, Some(vec!["Position".to_string()]));
        assert!(query.include_deltas);
        assert_eq!(query.limit, Some(100));
        assert_eq!(query.order, QueryOrder::Descending);
    }

    // ------------------------------------------------------------------------
    // EntityTimeline tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_build_timeline() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        // Create initial state
        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        // Modify
        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 10}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        // Add component
        let cp3 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(3000))
            .component("Position", serde_json::json!({"x": 10}))
            .component("Health", serde_json::json!({"hp": 100}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp3).unwrap();

        let range = TimeRange::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(4000),
        )
        .unwrap();

        let timeline = executor.build_timeline(entity_id, range).unwrap();

        assert_eq!(timeline.len(), 3);
        assert_eq!(timeline.events[0].event_type, TimelineEventType::Created);
        assert_eq!(timeline.events[1].event_type, TimelineEventType::Modified);
        assert_eq!(timeline.events[2].event_type, TimelineEventType::Modified);

        // Third event should show Health was affected (added)
        assert!(timeline.events[2].affected_components.contains(&"Health".to_string()));
    }

    #[test]
    fn test_timeline_helpers() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        for i in 0..3 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("V", serde_json::json!({"i": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp).unwrap();
        }

        let range = TimeRange::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
        )
        .unwrap();

        let timeline = executor.build_timeline(entity_id, range).unwrap();

        assert!(!timeline.is_empty());
        assert_eq!(timeline.len(), 3);
        assert!(timeline.first().is_some());
        assert!(timeline.last().is_some());
    }

    // ------------------------------------------------------------------------
    // CheckpointEntry tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_checkpoint_entry_get_component() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 42}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp).unwrap();

        let query = DuringQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(2000),
        )
        .unwrap()
        .for_entity(entity_id);

        let results = executor.execute(&query).unwrap();

        let entry = &results[0].checkpoints[0];
        assert_eq!(entry.get_component("Position").unwrap()["x"], 42);
        assert!(entry.has_component("Position"));
        assert!(!entry.has_component("Health"));
    }

    // ------------------------------------------------------------------------
    // DuringResult tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_during_result_helpers() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        for i in 0..3 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("V", serde_json::json!({"i": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp).unwrap();
        }

        let query = DuringQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
        )
        .unwrap()
        .for_entity(entity_id);

        let results = executor.execute(&query).unwrap();
        let result = &results[0];

        assert!(!result.is_empty());
        assert_eq!(result.len(), 3);
        assert!(result.first().is_some());
        assert!(result.last().is_some());
        assert_eq!(result.first().unwrap().timestamp.as_millis(), 0);
        assert_eq!(result.last().unwrap().timestamp.as_millis(), 2000);
    }

    // ------------------------------------------------------------------------
    // QueryOrder tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_query_order_default() {
        assert_eq!(QueryOrder::default(), QueryOrder::Ascending);
    }

    // ------------------------------------------------------------------------
    // ChangedQuery tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_changed_query_new() {
        let entity_id = Uuid::new_v4();
        let query = ChangedQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
            vec![entity_id],
        )
        .unwrap();

        assert_eq!(query.time_range.start, Timestamp::from_millis(1000));
        assert_eq!(query.time_range.end, Timestamp::from_millis(2000));
        assert_eq!(query.entity_ids, vec![entity_id]);
        assert!(query.include_values);
    }

    #[test]
    fn test_changed_query_with_filters() {
        let entity_id = Uuid::new_v4();
        let query = ChangedQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
            vec![entity_id],
        )
        .unwrap()
        .with_components(vec!["Position".to_string()])
        .with_properties(vec!["x".to_string()]);

        assert!(query.component_filter.is_some());
        assert!(query.property_filter.is_some());
    }

    #[test]
    fn test_changed_query_modifications_only() {
        let entity_id = Uuid::new_v4();
        let query = ChangedQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
            vec![entity_id],
        )
        .unwrap()
        .modifications_only();

        assert!(query.change_types.modifications);
        assert!(!query.change_types.additions);
        assert!(!query.change_types.deletions);
    }

    // ------------------------------------------------------------------------
    // ChangeType and ChangeTypeFilter tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_change_type_filter_all() {
        let filter = ChangeTypeFilter::all();
        assert!(filter.matches(ChangeType::Added));
        assert!(filter.matches(ChangeType::Modified));
        assert!(filter.matches(ChangeType::Removed));
    }

    #[test]
    fn test_change_type_filter_modifications_only() {
        let filter = ChangeTypeFilter::modifications_only();
        assert!(!filter.matches(ChangeType::Added));
        assert!(filter.matches(ChangeType::Modified));
        assert!(!filter.matches(ChangeType::Removed));
    }

    #[test]
    fn test_change_type_filter_additions_only() {
        let filter = ChangeTypeFilter::additions_only();
        assert!(filter.matches(ChangeType::Added));
        assert!(!filter.matches(ChangeType::Modified));
        assert!(!filter.matches(ChangeType::Removed));
    }

    // ------------------------------------------------------------------------
    // ChangedExecutor tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_changed_detect_modified_property() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0, "y": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 10, "y": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].changes.len(), 1);
        assert_eq!(results[0].changes[0].property_path, "x");
        assert_eq!(results[0].changes[0].change_type, ChangeType::Modified);
        assert_eq!(results[0].changes[0].old_value, Some(serde_json::json!(0)));
        assert_eq!(results[0].changes[0].new_value, Some(serde_json::json!(10)));
    }

    #[test]
    fn test_changed_detect_added_component() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 0}))
            .component("Velocity", serde_json::json!({"vx": 1}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();

        assert!(results[0].changes.iter().any(|c| c.component == "Velocity"
            && c.change_type == ChangeType::Added));
    }

    #[test]
    fn test_changed_detect_removed_component() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .component("Health", serde_json::json!({"hp": 100}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();

        assert!(results[0].changes.iter().any(|c| c.component == "Health"
            && c.change_type == ChangeType::Removed));
    }

    #[test]
    fn test_changed_nested_property() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Data", serde_json::json!({"nested": {"a": 1, "b": 2}}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Data", serde_json::json!({"nested": {"a": 1, "b": 99}}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();

        assert_eq!(results[0].changes.len(), 1);
        assert_eq!(results[0].changes[0].property_path, "nested.b");
        assert_eq!(results[0].changes[0].change_type, ChangeType::Modified);
    }

    #[test]
    fn test_changed_summary() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("A", serde_json::json!({"x": 1}))
            .component("B", serde_json::json!({"y": 2}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("A", serde_json::json!({"x": 2})) // Modified
            .component("C", serde_json::json!({"z": 3})) // Added, B removed
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();
        let summary = &results[0].summary;

        assert!(summary.modifications >= 1);
        assert!(summary.additions >= 1);
        assert!(summary.deletions >= 1);
        assert!(summary.affected_components.contains("A"));
        assert!(summary.affected_components.contains("B"));
        assert!(summary.affected_components.contains("C"));
    }

    #[test]
    fn test_changed_property_filter() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0, "y": 0, "z": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 1, "y": 1, "z": 1}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap()
        .with_properties(vec!["x".to_string()]);

        let results = executor.execute(&query).unwrap();

        assert_eq!(results[0].changes.len(), 1);
        assert_eq!(results[0].changes[0].property_path, "x");
    }

    #[test]
    fn test_changed_component_filter() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .component("Health", serde_json::json!({"hp": 100}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 10}))
            .component("Health", serde_json::json!({"hp": 50}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap()
        .with_components(vec!["Position".to_string()]);

        let results = executor.execute(&query).unwrap();

        assert!(results[0].changes.iter().all(|c| c.component == "Position"));
    }

    #[test]
    fn test_changed_without_values() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 10}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap()
        .without_values();

        let results = executor.execute(&query).unwrap();

        assert!(results[0].changes[0].old_value.is_none());
        assert!(results[0].changes[0].new_value.is_none());
    }

    #[test]
    fn test_changed_type_filter() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("A", serde_json::json!({"x": 1}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("A", serde_json::json!({"x": 2}))
            .component("B", serde_json::json!({"y": 1})) // Added
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        // Only modifications
        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap()
        .modifications_only();

        let results = executor.execute(&query).unwrap();

        assert!(results[0].changes.iter().all(|c| c.is_modification()));
    }

    #[test]
    fn test_changed_no_changes() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 0})) // Same value
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();

        // No changes detected since values are the same
        assert!(results.is_empty());
    }

    #[test]
    fn test_changed_multiple_entities() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        for entity_id in [entity1, entity2] {
            let cp1 = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(1000))
                .component("V", serde_json::json!({"x": 0}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp1).unwrap();

            let cp2 = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(2000))
                .component("V", serde_json::json!({"x": 1}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp2).unwrap();
        }

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity1, entity2],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();

        assert_eq!(results.len(), 2);
    }

    // ------------------------------------------------------------------------
    // ChangedQueryBuilder tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_changed_query_builder_new() {
        let entity_id = Uuid::new_v4();
        let query = ChangedQueryBuilder::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .entity(entity_id)
        .build()
        .unwrap();

        assert_eq!(query.entity_ids, vec![entity_id]);
    }

    #[test]
    fn test_changed_query_builder_requires_entity() {
        let result = ChangedQueryBuilder::from_millis(1000, 2000).build();

        assert!(result.is_err());
    }

    #[test]
    fn test_changed_query_builder_full() {
        let entity_id = Uuid::new_v4();
        let query = ChangedQueryBuilder::from_millis(1000, 5000)
            .entity(entity_id)
            .component("Position")
            .property("x")
            .without_values()
            .only_modifications()
            .build()
            .unwrap();

        assert_eq!(query.entity_ids, vec![entity_id]);
        assert_eq!(query.component_filter, Some(vec!["Position".to_string()]));
        assert_eq!(query.property_filter, Some(vec!["x".to_string()]));
        assert!(!query.include_values);
        assert!(query.change_types.modifications);
        assert!(!query.change_types.additions);
    }

    // ------------------------------------------------------------------------
    // PropertyChange tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_property_change_full_path() {
        let change = PropertyChange {
            component: "Position".to_string(),
            property_path: "x".to_string(),
            change_type: ChangeType::Modified,
            timestamp: Timestamp::from_millis(1000),
            old_value: Some(serde_json::json!(0)),
            new_value: Some(serde_json::json!(10)),
        };

        assert_eq!(change.full_path(), "Position.x");
    }

    #[test]
    fn test_property_change_type_checks() {
        let added = PropertyChange {
            component: "C".to_string(),
            property_path: "p".to_string(),
            change_type: ChangeType::Added,
            timestamp: Timestamp::EPOCH,
            old_value: None,
            new_value: None,
        };
        assert!(added.is_addition());
        assert!(!added.is_modification());
        assert!(!added.is_removal());

        let modified = PropertyChange {
            component: "C".to_string(),
            property_path: "p".to_string(),
            change_type: ChangeType::Modified,
            timestamp: Timestamp::EPOCH,
            old_value: None,
            new_value: None,
        };
        assert!(!modified.is_addition());
        assert!(modified.is_modification());
        assert!(!modified.is_removal());

        let removed = PropertyChange {
            component: "C".to_string(),
            property_path: "p".to_string(),
            change_type: ChangeType::Removed,
            timestamp: Timestamp::EPOCH,
            old_value: None,
            new_value: None,
        };
        assert!(!removed.is_addition());
        assert!(!removed.is_modification());
        assert!(removed.is_removal());
    }

    // ------------------------------------------------------------------------
    // ChangedResult tests
    // ------------------------------------------------------------------------

    #[test]
    fn test_changed_result_helpers() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("A", serde_json::json!({"x": 0}))
            .component("B", serde_json::json!({"y": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("A", serde_json::json!({"x": 1}))
            .component("B", serde_json::json!({"y": 1}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();
        let result = &results[0];

        assert!(result.has_changes());
        assert!(!result.is_empty());
        assert_eq!(result.len(), 2);

        let a_changes = result.changes_for_component("A");
        assert_eq!(a_changes.len(), 1);

        let modifications = result.changes_of_type(ChangeType::Modified);
        assert_eq!(modifications.len(), 2);
    }

    // ========================================================================
    // Unified Executor Tests
    // ========================================================================

    #[test]
    fn test_unified_executor_asof() {
        let storage = create_test_storage();
        let executor = TemporalQueryExecutor::new(storage.clone());
        let entity_id = Uuid::new_v4();

        // Create checkpoints at different times
        for i in 0..5 {
            let checkpoint = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Value", serde_json::json!({"v": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&checkpoint).unwrap();
        }

        // Query via unified execute
        let query = TemporalQuery::AsOf(
            AsOfQuery::new(Timestamp::from_millis(2500)).for_entity(entity_id),
        );
        let result = executor.execute(query).unwrap();

        assert_eq!(result.entity_count(), 1);
        assert_eq!(result.query_type(), "asOf");

        let asof_results = result.as_asof().unwrap();
        let state = &asof_results[0].state;
        assert_eq!(state.components["Value"]["v"], 2);
    }

    #[test]
    fn test_unified_executor_during() {
        let storage = create_test_storage();
        let executor = TemporalQueryExecutor::new(storage.clone());
        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let checkpoint = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Value", serde_json::json!({"v": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&checkpoint).unwrap();
        }

        // Query via unified execute
        let query = TemporalQuery::During(
            DuringQuery::new(Timestamp::from_millis(1000), Timestamp::from_millis(4000))
                .unwrap()
                .for_entity(entity_id),
        );
        let result = executor.execute(query).unwrap();

        assert_eq!(result.query_type(), "during");
        let during_results = result.as_during().unwrap();
        assert_eq!(during_results[0].checkpoints.len(), 3); // timestamps 1000, 2000, 3000
    }

    #[test]
    fn test_unified_executor_changed() {
        let storage = create_test_storage();
        let executor = TemporalQueryExecutor::new(storage.clone());
        let entity_id = Uuid::new_v4();

        // Create checkpoints with changing values
        for i in 0..3 {
            let checkpoint = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Value", serde_json::json!({"v": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&checkpoint).unwrap();
        }

        let results = executor
            .changed(
                Timestamp::from_millis(0),
                Timestamp::from_millis(3000),
                vec![entity_id],
            )
            .unwrap();

        assert_eq!(results.len(), 1);
        assert!(!results[0].changes.is_empty());
    }

    #[test]
    fn test_unified_executor_stats() {
        let storage = create_test_storage();
        let executor = TemporalQueryExecutor::new(storage.clone());
        let entity_id = Uuid::new_v4();

        let checkpoint = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .build(storage.allocate_id());
        storage.store_checkpoint(&checkpoint).unwrap();

        // Execute different query types
        let _ = executor.as_of(Timestamp::from_millis(1500), vec![entity_id]);
        let _ = executor.as_of(Timestamp::from_millis(2000), vec![entity_id]);
        let _ = executor.during(
            Timestamp::from_millis(0),
            Timestamp::from_millis(2000),
            vec![entity_id],
        );

        let stats = executor.stats();
        assert_eq!(stats.asof_queries.load(Ordering::Relaxed), 2);
        assert_eq!(stats.during_queries.load(Ordering::Relaxed), 1);
        assert_eq!(stats.total_queries(), 3);
        assert!(stats.total_query_time_ns.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn test_temporal_query_result_to_json() {
        let storage = create_test_storage();
        let executor = TemporalQueryExecutor::new(storage.clone());
        let entity_id = Uuid::new_v4();

        let checkpoint = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 10, "y": 20}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&checkpoint).unwrap();

        let query =
            TemporalQuery::AsOf(AsOfQuery::new(Timestamp::from_millis(1500)).for_entity(entity_id));
        let result = executor.execute(query).unwrap();

        let json = result.to_json().unwrap();
        assert!(json.is_array());
        assert_eq!(json.as_array().unwrap().len(), 1);
        assert!(json[0]["entity_id"].as_str().is_some());
        assert_eq!(json[0]["timestamp"], 1500);
        assert_eq!(json[0]["found"], true);
    }

    #[test]
    fn test_temporal_query_result_to_entity_map() {
        let storage = create_test_storage();
        let executor = TemporalQueryExecutor::new(storage.clone());
        let entity_id = Uuid::new_v4();

        for i in 0..3 {
            let checkpoint = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Value", serde_json::json!({"v": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&checkpoint).unwrap();
        }

        let query = TemporalQuery::During(
            DuringQuery::new(Timestamp::from_millis(0), Timestamp::from_millis(3000))
                .unwrap()
                .for_entity(entity_id),
        );
        let result = executor.execute(query).unwrap();

        let map = result.to_entity_map();
        assert!(map.contains_key(&entity_id));
        assert_eq!(map[&entity_id].len(), 3);
    }

    #[test]
    fn test_temporal_query_planner() {
        let storage = create_test_storage();
        let executor = Arc::new(TemporalQueryExecutor::new(storage.clone()));
        let planner = TemporalQueryPlanner::new(executor);
        let entity_id = Uuid::new_v4();

        let checkpoint = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 10}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&checkpoint).unwrap();

        // Plan and execute an AsOf query
        let plan = TemporalPlanNode::AsOfScan {
            timestamp: Timestamp::from_millis(1500),
            entity_source: EntitySource::Ids(vec![entity_id]),
            component_filter: Some(vec!["Position".to_string()]),
        };

        let query = planner.plan(plan).unwrap();
        assert!(matches!(query, TemporalQuery::AsOf(_)));

        let result = planner.execute_plan(TemporalPlanNode::AsOfScan {
            timestamp: Timestamp::from_millis(1500),
            entity_source: EntitySource::Ids(vec![entity_id]),
            component_filter: None,
        });

        assert!(result.is_ok());
    }

    #[test]
    fn test_temporal_query_planner_during() {
        let storage = create_test_storage();
        let executor = Arc::new(TemporalQueryExecutor::new(storage.clone()));
        let planner = TemporalQueryPlanner::new(executor);
        let entity_id = Uuid::new_v4();

        for i in 0..3 {
            let checkpoint = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .build(storage.allocate_id());
            storage.store_checkpoint(&checkpoint).unwrap();
        }

        let plan = TemporalPlanNode::DuringScan {
            time_range: TimeRange::new(Timestamp::from_millis(0), Timestamp::from_millis(3000))
                .unwrap(),
            entity_source: EntitySource::Ids(vec![entity_id]),
            include_deltas: false,
        };

        let query = planner.plan(plan).unwrap();
        assert!(matches!(query, TemporalQuery::During(_)));
    }

    #[test]
    fn test_temporal_query_planner_changed() {
        let storage = create_test_storage();
        let executor = Arc::new(TemporalQueryExecutor::new(storage.clone()));
        let planner = TemporalQueryPlanner::new(executor);
        let entity_id = Uuid::new_v4();

        for i in 0..3 {
            let checkpoint = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Value", serde_json::json!({"v": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&checkpoint).unwrap();
        }

        let plan = TemporalPlanNode::ChangedScan {
            time_range: TimeRange::new(Timestamp::from_millis(0), Timestamp::from_millis(3000))
                .unwrap(),
            entity_source: EntitySource::Ids(vec![entity_id]),
            property_filter: None,
        };

        let query = planner.plan(plan).unwrap();
        assert!(matches!(query, TemporalQuery::Changed(_)));
    }

    #[test]
    fn test_temporal_query_planner_changed_requires_ids() {
        let storage = create_test_storage();
        let executor = Arc::new(TemporalQueryExecutor::new(storage));
        let planner = TemporalQueryPlanner::new(executor);

        let plan = TemporalPlanNode::ChangedScan {
            time_range: TimeRange::new(Timestamp::from_millis(0), Timestamp::from_millis(3000))
                .unwrap(),
            entity_source: EntitySource::Scan {
                component_type: "Position".to_string(),
            },
            property_filter: None,
        };

        let result = planner.plan(plan);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("requires explicit entity IDs"));
    }

    #[test]
    fn test_temporal_query_planner_join_not_supported() {
        let storage = create_test_storage();
        let executor = Arc::new(TemporalQueryExecutor::new(storage));
        let planner = TemporalQueryPlanner::new(executor);

        let plan = TemporalPlanNode::TemporalJoin {
            left: Box::new(TemporalPlanNode::AsOfScan {
                timestamp: Timestamp::from_millis(1000),
                entity_source: EntitySource::Ids(vec![]),
                component_filter: None,
            }),
            right: Box::new(TemporalPlanNode::AsOfScan {
                timestamp: Timestamp::from_millis(1000),
                entity_source: EntitySource::Ids(vec![]),
                component_filter: None,
            }),
            join_type: TemporalJoinType::SameTime,
        };

        let result = planner.plan(plan);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("not yet supported"));
    }

    #[test]
    fn test_temporal_query_stats_helpers() {
        let stats = TemporalQueryStats::new();

        // Initially empty
        assert_eq!(stats.total_queries(), 0);
        assert_eq!(stats.average_query_time_ns(), 0);
        assert_eq!(stats.cache_hit_rate(), 0.0);

        // Add some queries
        stats.asof_queries.fetch_add(5, Ordering::Relaxed);
        stats.during_queries.fetch_add(3, Ordering::Relaxed);
        stats.changed_queries.fetch_add(2, Ordering::Relaxed);
        stats.total_query_time_ns.fetch_add(1000000, Ordering::Relaxed);
        stats.cache_hits.fetch_add(7, Ordering::Relaxed);
        stats.cache_misses.fetch_add(3, Ordering::Relaxed);

        assert_eq!(stats.total_queries(), 10);
        assert_eq!(stats.average_query_time_ns(), 100000);
        assert!((stats.cache_hit_rate() - 0.7).abs() < 0.01);

        // Test reset
        stats.reset();
        assert_eq!(stats.total_queries(), 0);
    }

    #[test]
    fn test_temporal_query_enum() {
        let query = TemporalQuery::as_of(Timestamp::from_millis(1000));
        assert_eq!(query.query_type(), "asOf");

        let query = TemporalQuery::during(Timestamp::from_millis(0), Timestamp::from_millis(1000))
            .unwrap();
        assert_eq!(query.query_type(), "during");
    }

    // Mock EntityProvider for testing
    struct MockEntityProvider {
        entities: HashMap<Uuid, EntitySnapshot>,
    }

    impl MockEntityProvider {
        fn new() -> Self {
            Self {
                entities: HashMap::new(),
            }
        }

        fn add_entity(&mut self, id: Uuid, snapshot: EntitySnapshot) {
            self.entities.insert(id, snapshot);
        }
    }

    impl EntityProvider for MockEntityProvider {
        fn get_current_state(&self, entity_id: Uuid) -> Option<EntitySnapshot> {
            self.entities.get(&entity_id).cloned()
        }

        fn query_entities(&self, predicate: &dyn Fn(&EntitySnapshot) -> bool) -> Vec<Uuid> {
            self.entities
                .iter()
                .filter(|(_, snapshot)| predicate(snapshot))
                .map(|(id, _)| *id)
                .collect()
        }
    }

    #[test]
    fn test_temporal_query_hook_current_state() {
        let storage = create_test_storage();
        let executor = Arc::new(TemporalQueryExecutor::new(storage));
        let hook = TemporalQueryHook::new(executor);

        let entity_id = Uuid::new_v4();
        let mut provider = MockEntityProvider::new();
        provider.add_entity(
            entity_id,
            EntitySnapshot {
                components: {
                    let mut map = BTreeMap::new();
                    map.insert("Position".to_string(), serde_json::json!({"x": 100}));
                    map
                },
                relationships: Vec::new(),
            },
        );

        // No timestamp = use current state from provider
        let results = hook
            .apply_temporal_context(&[entity_id], None, &provider)
            .unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0, entity_id);
        assert_eq!(results[0].1.components["Position"]["x"], 100);
    }

    #[test]
    fn test_temporal_query_hook_historical_state() {
        let storage = create_test_storage();
        let entity_id = Uuid::new_v4();

        // Store historical checkpoint
        let checkpoint = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 50}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&checkpoint).unwrap();

        let executor = Arc::new(TemporalQueryExecutor::new(storage));
        let hook = TemporalQueryHook::new(executor);

        // Provider has "current" state
        let mut provider = MockEntityProvider::new();
        provider.add_entity(
            entity_id,
            EntitySnapshot {
                components: {
                    let mut map = BTreeMap::new();
                    map.insert("Position".to_string(), serde_json::json!({"x": 100}));
                    map
                },
                relationships: Vec::new(),
            },
        );

        // With timestamp = use historical state
        let results = hook
            .apply_temporal_context(
                &[entity_id],
                Some(Timestamp::from_millis(1500)),
                &provider,
            )
            .unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].1.components["Position"]["x"], 50); // Historical value
    }

    #[test]
    fn test_temporal_query_hook_filter_by_predicate() {
        let storage = create_test_storage();
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        // Entity 1 has Position.x = 50 at time 1000
        let cp1 = CheckpointBuilder::new(entity1)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 50}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        // Entity 2 has Position.x = 150 at time 1000
        let cp2 = CheckpointBuilder::new(entity2)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 150}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let executor = Arc::new(TemporalQueryExecutor::new(storage));
        let hook = TemporalQueryHook::new(executor);

        // Filter entities where Position.x > 100
        let time_range =
            TimeRange::new(Timestamp::from_millis(0), Timestamp::from_millis(2000)).unwrap();
        let matched = hook
            .filter_by_temporal_predicate(&[entity1, entity2], time_range, |snapshot| {
                snapshot
                    .components
                    .get("Position")
                    .and_then(|p| p.get("x"))
                    .and_then(|x| x.as_i64())
                    .is_some_and(|x| x > 100)
            })
            .unwrap();

        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0], entity2);
    }
}
