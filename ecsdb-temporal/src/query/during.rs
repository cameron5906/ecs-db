//! Range-based (During) temporal queries.
//!
//! This module provides types for querying entity versions within time ranges.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use uuid::Uuid;

use crate::checkpoint::EntitySnapshot;
use crate::error::{TemporalError, TemporalResult};
use crate::storage::CheckpointStorageTrait;
use crate::{TimeRange, Timestamp};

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
        let checkpoints = self.storage.list_checkpoints(
            entity_id,
            query.time_range.start,
            query.time_range.end,
        )?;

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

        if let Some(ref filter) = query.component_filter {
            for entry in &mut entries {
                entry.state.components.retain(|k, _| filter.contains(k));
            }
        }

        if query.include_deltas && entries.len() > 1 {
            self.compute_deltas(&mut entries);
        }

        match query.order {
            QueryOrder::Ascending => {}
            QueryOrder::Descending => entries.reverse(),
        }

        let total_changes = entries.len();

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::CheckpointBuilder;
    use crate::storage::InMemoryCheckpointStorage;

    fn create_test_storage() -> Arc<InMemoryCheckpointStorage> {
        Arc::new(InMemoryCheckpointStorage::new())
    }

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

    #[test]
    fn test_during_executor_basic() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Value", serde_json::json!({"v": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp).unwrap();
        }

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

        assert!(results[0].checkpoints[0].delta_from_previous.is_none());
        assert!(results[0].checkpoints[1].delta_from_previous.is_some());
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
        assert!(duration_ms >= 24 * 3600 * 1000 - 1000);
        assert!(duration_ms <= 24 * 3600 * 1000 + 1000);
    }

    #[test]
    fn test_during_query_builder_last_days() {
        let query = DuringQueryBuilder::last_days(7).build().unwrap();

        let duration_ms = query.time_range.duration_millis();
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

    #[test]
    fn test_build_timeline() {
        let storage = create_test_storage();
        let executor = DuringExecutor::new(storage.clone());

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

    #[test]
    fn test_query_order_default() {
        assert_eq!(QueryOrder::default(), QueryOrder::Ascending);
    }
}
