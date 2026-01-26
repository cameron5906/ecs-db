# TICKET-12-007: $during Implementation

## Metadata
- **Sprint:** 12
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-12-003, TICKET-12-005, TICKET-12-006
- **Blocks:** TICKET-12-010

## Description
Implement the `$during` temporal query operator that retrieves all entity changes within a specified time range. This enables audit trails, change history analysis, and understanding how entity state evolved over time.

## Acceptance Criteria
- [ ] Query entity changes within time range [start, end)
- [ ] Return all checkpoints in the range
- [ ] Support filtering by component types
- [ ] Include change metadata (timestamp, transaction ID)
- [ ] Efficient range scan using temporal index
- [ ] Integration with query executor

## Technical Details

### During Query Structure
```rust
// ecsdb-temporal/src/query/during.rs

use crate::checkpoint::{Checkpoint, EntitySnapshot};
use crate::error::{TemporalError, TemporalResult};
use crate::storage::CheckpointStorage;
use crate::{Timestamp, TimeRange};
use serde_json::Value as JsonValue;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct DuringQuery {
    pub time_range: TimeRange,
    pub entity_ids: Option<Vec<Uuid>>,
    pub component_filter: Option<Vec<String>>,
    pub include_deltas: bool,
    pub limit: Option<usize>,
    pub order: QueryOrder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QueryOrder {
    #[default]
    Ascending,
    Descending,
}

impl DuringQuery {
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

    pub fn for_entity(mut self, id: Uuid) -> Self {
        self.entity_ids = Some(vec![id]);
        self
    }

    pub fn for_entities(mut self, ids: Vec<Uuid>) -> Self {
        self.entity_ids = Some(ids);
        self
    }

    pub fn with_components(mut self, components: Vec<String>) -> Self {
        self.component_filter = Some(components);
        self
    }

    pub fn with_deltas(mut self) -> Self {
        self.include_deltas = true;
        self
    }

    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    pub fn descending(mut self) -> Self {
        self.order = QueryOrder::Descending;
        self
    }
}

#[derive(Debug, Clone)]
pub struct DuringResult {
    pub entity_id: Uuid,
    pub checkpoints: Vec<CheckpointEntry>,
    pub total_changes: usize,
}

#[derive(Debug, Clone)]
pub struct CheckpointEntry {
    pub timestamp: Timestamp,
    pub checkpoint_id: u64,
    pub state: EntitySnapshot,
    pub delta_from_previous: Option<crate::delta::EntityDelta>,
    pub transaction_id: Option<u64>,
}

impl CheckpointEntry {
    pub fn get_component(&self, component_type: &str) -> Option<&JsonValue> {
        self.state.components.get(component_type)
    }
}
```

### During Executor
```rust
// ecsdb-temporal/src/query/during.rs (continued)

use crate::delta::EntityDelta;

pub struct DuringExecutor {
    storage: Arc<CheckpointStorage>,
}

impl DuringExecutor {
    pub fn new(storage: Arc<CheckpointStorage>) -> Self {
        Self { storage }
    }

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
                "$during queries require entity_ids".into()
            )),
        }
    }

    pub fn execute_single(
        &self,
        entity_id: Uuid,
        query: &DuringQuery,
    ) -> TemporalResult<DuringResult> {
        let checkpoints = self.storage.get_range(entity_id, query.time_range)?;

        let mut entries: Vec<CheckpointEntry> = checkpoints
            .into_iter()
            .map(|cp| self.checkpoint_to_entry(cp, query))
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

    fn checkpoint_to_entry(&self, cp: Checkpoint, query: &DuringQuery) -> CheckpointEntry {
        CheckpointEntry {
            timestamp: cp.timestamp,
            checkpoint_id: cp.id.0,
            state: cp.state_snapshot,
            delta_from_previous: None,
            transaction_id: cp.metadata.transaction_id,
        }
    }

    fn compute_deltas(&self, entries: &mut [CheckpointEntry]) {
        for i in 1..entries.len() {
            let prev_components = entries[i - 1].state.components.clone();
            let curr_components = &entries[i].state.components;

            let delta = EntityDelta::compute(&prev_components, curr_components);

            if !delta.is_empty() {
                entries[i].delta_from_previous = Some(delta);
            }
        }
    }

    pub fn count_changes(
        &self,
        entity_id: Uuid,
        time_range: TimeRange,
    ) -> TemporalResult<usize> {
        let checkpoints = self.storage.get_range(entity_id, time_range)?;
        Ok(checkpoints.len())
    }

    pub fn get_first_in_range(
        &self,
        entity_id: Uuid,
        time_range: TimeRange,
    ) -> TemporalResult<Option<Checkpoint>> {
        let checkpoints = self.storage.get_range(entity_id, time_range)?;
        Ok(checkpoints.into_iter().next())
    }

    pub fn get_last_in_range(
        &self,
        entity_id: Uuid,
        time_range: TimeRange,
    ) -> TemporalResult<Option<Checkpoint>> {
        let checkpoints = self.storage.get_range(entity_id, time_range)?;
        Ok(checkpoints.into_iter().last())
    }
}
```

### Query Builder
```rust
// ecsdb-temporal/src/query/during.rs (continued)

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

    pub fn from_millis(start_ms: i64, end_ms: i64) -> Self {
        Self::new(
            Timestamp::from_millis(start_ms),
            Timestamp::from_millis(end_ms),
        )
    }

    pub fn last_hours(hours: u64) -> Self {
        let now = Timestamp::now();
        let start = Timestamp::from_millis(
            now.as_millis() - (hours as i64 * 3600 * 1000)
        );
        Self::new(start, now)
    }

    pub fn last_days(days: u64) -> Self {
        Self::last_hours(days * 24)
    }

    pub fn entity(mut self, id: Uuid) -> Self {
        self.entity_ids.push(id);
        self
    }

    pub fn entities(mut self, ids: impl IntoIterator<Item = Uuid>) -> Self {
        self.entity_ids.extend(ids);
        self
    }

    pub fn component(mut self, component_type: impl Into<String>) -> Self {
        self.components.push(component_type.into());
        self
    }

    pub fn with_deltas(mut self) -> Self {
        self.include_deltas = true;
        self
    }

    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    pub fn ascending(mut self) -> Self {
        self.order = QueryOrder::Ascending;
        self
    }

    pub fn descending(mut self) -> Self {
        self.order = QueryOrder::Descending;
        self
    }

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
```

### History Timeline
```rust
// ecsdb-temporal/src/query/during.rs (continued)

use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct EntityTimeline {
    pub entity_id: Uuid,
    pub events: Vec<TimelineEvent>,
    pub time_range: TimeRange,
}

#[derive(Debug, Clone)]
pub struct TimelineEvent {
    pub timestamp: Timestamp,
    pub event_type: TimelineEventType,
    pub checkpoint_id: u64,
    pub affected_components: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimelineEventType {
    Created,
    Modified,
    ComponentAdded(String),
    ComponentRemoved(String),
    Deleted,
}

impl DuringExecutor {
    pub fn build_timeline(
        &self,
        entity_id: Uuid,
        time_range: TimeRange,
    ) -> TemporalResult<EntityTimeline> {
        let query = DuringQuery::new(time_range.start, time_range.end)?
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
            time_range,
        })
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-temporal/src/query/during.rs` | Create | During query implementation |
| `ecsdb-temporal/src/query/mod.rs` | Modify | Add during module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::CheckpointBuilder;
    use tempfile::TempDir;

    fn setup_test_storage() -> (TempDir, Arc<CheckpointStorage>) {
        let temp_dir = TempDir::new().unwrap();
        let storage = Arc::new(
            CheckpointStorage::new(temp_dir.path(), Default::default()).unwrap()
        );
        (temp_dir, storage)
    }

    #[test]
    fn test_during_basic() {
        let (_dir, storage) = setup_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Value", serde_json::json!({"v": i}))
                .build(storage.allocate_id());
            storage.store(&cp).unwrap();
        }

        let query = DuringQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(4000),
        ).unwrap().for_entity(entity_id);

        let results = executor.execute(&query).unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].checkpoints.len(), 3);
    }

    #[test]
    fn test_during_with_deltas() {
        let (_dir, storage) = setup_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        for i in 0..3 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Position", serde_json::json!({"x": i * 10}))
                .build(storage.allocate_id());
            storage.store(&cp).unwrap();
        }

        let query = DuringQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
        ).unwrap()
            .for_entity(entity_id)
            .with_deltas();

        let results = executor.execute(&query).unwrap();

        assert!(results[0].checkpoints[0].delta_from_previous.is_none());
        assert!(results[0].checkpoints[1].delta_from_previous.is_some());
    }

    #[test]
    fn test_during_ordering() {
        let (_dir, storage) = setup_test_storage();
        let executor = DuringExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .build(storage.allocate_id());
            storage.store(&cp).unwrap();
        }

        let query = DuringQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(5000),
        ).unwrap()
            .for_entity(entity_id)
            .descending();

        let results = executor.execute(&query).unwrap();

        assert!(results[0].checkpoints[0].timestamp.as_millis() >
                results[0].checkpoints[1].timestamp.as_millis());
    }

    #[test]
    fn test_query_builder() {
        let query = DuringQueryBuilder::last_hours(24)
            .entity(Uuid::new_v4())
            .component("Position")
            .with_deltas()
            .limit(100)
            .descending()
            .build()
            .unwrap();

        assert!(query.include_deltas);
        assert_eq!(query.limit, Some(100));
        assert_eq!(query.order, QueryOrder::Descending);
    }
}
```

## Performance Considerations
- Range scan uses B-Tree index for O(log n + k) where k is result count
- Delta computation is lazy (only when requested)
- Limit applied after filtering to avoid unnecessary processing
- Timeline building is single-pass over checkpoints

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Range queries verified
- [ ] Delta computation verified
- [ ] Documentation added for public types
