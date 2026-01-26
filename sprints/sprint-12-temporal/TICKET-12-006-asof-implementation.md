# TICKET-12-006: $asOf Implementation

## Metadata
- **Sprint:** 12
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-12-002, TICKET-12-003, TICKET-12-005
- **Blocks:** TICKET-12-010

## Description
Implement the `$asOf` temporal query operator that retrieves entity state at a specific point in time. This enables historical queries by finding the appropriate checkpoint and reconstructing the entity's state as it existed at the requested timestamp.

## Acceptance Criteria
- [ ] Query entities at specific timestamp
- [ ] Find nearest checkpoint at or before timestamp
- [ ] Apply delta chain if needed for reconstruction
- [ ] Handle entities that didn't exist at timestamp
- [ ] Support filtering and projection
- [ ] Integration with query executor

## Technical Details

### AsOf Query Structure
```rust
// ecsdb-temporal/src/query/asof.rs

use crate::checkpoint::{Checkpoint, EntitySnapshot};
use crate::error::{TemporalError, TemporalResult};
use crate::storage::CheckpointStorage;
use crate::delta::DeltaEncoder;
use crate::Timestamp;
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct AsOfQuery {
    pub timestamp: Timestamp,
    pub entity_ids: Option<Vec<Uuid>>,
    pub component_filter: Option<Vec<String>>,
    pub projection: Option<Vec<String>>,
}

impl AsOfQuery {
    pub fn new(timestamp: Timestamp) -> Self {
        Self {
            timestamp,
            entity_ids: None,
            component_filter: None,
            projection: None,
        }
    }

    pub fn at_millis(millis: i64) -> Self {
        Self::new(Timestamp::from_millis(millis))
    }

    pub fn for_entities(mut self, ids: Vec<Uuid>) -> Self {
        self.entity_ids = Some(ids);
        self
    }

    pub fn for_entity(mut self, id: Uuid) -> Self {
        self.entity_ids = Some(vec![id]);
        self
    }

    pub fn with_components(mut self, components: Vec<String>) -> Self {
        self.component_filter = Some(components);
        self
    }

    pub fn project(mut self, fields: Vec<String>) -> Self {
        self.projection = Some(fields);
        self
    }
}

#[derive(Debug, Clone)]
pub struct AsOfResult {
    pub entity_id: Uuid,
    pub timestamp: Timestamp,
    pub state: EntitySnapshot,
    pub checkpoint_id: Option<u64>,
    pub reconstructed_from_deltas: bool,
}

impl AsOfResult {
    pub fn get_component(&self, component_type: &str) -> Option<&JsonValue> {
        self.state.components.get(component_type)
    }

    pub fn has_component(&self, component_type: &str) -> bool {
        self.state.components.contains_key(component_type)
    }
}
```

### AsOf Executor
```rust
// ecsdb-temporal/src/query/asof.rs (continued)

pub struct AsOfExecutor {
    storage: Arc<CheckpointStorage>,
    delta_encoder: DeltaEncoder,
}

impl AsOfExecutor {
    pub fn new(storage: Arc<CheckpointStorage>) -> Self {
        Self {
            storage,
            delta_encoder: DeltaEncoder::default(),
        }
    }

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
            None => self.execute_all(query),
        }
    }

    pub fn execute_single(
        &self,
        entity_id: Uuid,
        query: &AsOfQuery,
    ) -> TemporalResult<Option<AsOfResult>> {
        let checkpoint = match self.storage.get_at(entity_id, query.timestamp)? {
            Some(cp) => cp,
            None => return Ok(None),
        };

        if checkpoint.timestamp.is_after(query.timestamp) {
            return Err(TemporalError::Internal(
                "Checkpoint is after query timestamp".into()
            ));
        }

        let mut state = checkpoint.state_snapshot.clone();

        if let Some(ref filter) = query.component_filter {
            state.components.retain(|k, _| filter.contains(k));
        }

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

    fn execute_all(&self, query: &AsOfQuery) -> TemporalResult<Vec<AsOfResult>> {
        Err(TemporalError::QueryError(
            "Full scan $asOf queries require entity_ids".into()
        ))
    }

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
}
```

### Query Builder
```rust
// ecsdb-temporal/src/query/asof.rs (continued)

pub struct AsOfQueryBuilder {
    query: AsOfQuery,
}

impl AsOfQueryBuilder {
    pub fn new(timestamp: Timestamp) -> Self {
        Self {
            query: AsOfQuery::new(timestamp),
        }
    }

    pub fn from_iso(iso_string: &str) -> TemporalResult<Self> {
        use chrono::{DateTime, Utc};

        let dt: DateTime<Utc> = iso_string
            .parse()
            .map_err(|e| TemporalError::QueryError(format!("Invalid timestamp: {}", e)))?;

        Ok(Self::new(Timestamp::from_datetime(dt)))
    }

    pub fn entity(mut self, id: Uuid) -> Self {
        let ids = self.query.entity_ids.get_or_insert_with(Vec::new);
        ids.push(id);
        self
    }

    pub fn entities(mut self, ids: impl IntoIterator<Item = Uuid>) -> Self {
        self.query.entity_ids = Some(ids.into_iter().collect());
        self
    }

    pub fn component(mut self, component_type: impl Into<String>) -> Self {
        let filter = self.query.component_filter.get_or_insert_with(Vec::new);
        filter.push(component_type.into());
        self
    }

    pub fn components(mut self, types: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.query.component_filter = Some(types.into_iter().map(Into::into).collect());
        self
    }

    pub fn field(mut self, field: impl Into<String>) -> Self {
        let proj = self.query.projection.get_or_insert_with(Vec::new);
        proj.push(field.into());
        self
    }

    pub fn fields(mut self, fields: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.query.projection = Some(fields.into_iter().map(Into::into).collect());
        self
    }

    pub fn build(self) -> AsOfQuery {
        self.query
    }
}
```

### Integration with Snapshot
```rust
// ecsdb-temporal/src/query/asof.rs (continued)

use crate::snapshot::Snapshot;
use crate::id::TransactionId;

pub struct SnapshotAsOfAdapter {
    executor: AsOfExecutor,
}

impl SnapshotAsOfAdapter {
    pub fn new(executor: AsOfExecutor) -> Self {
        Self { executor }
    }

    pub fn create_historical_snapshot(
        &self,
        timestamp: Timestamp,
        entity_ids: Vec<Uuid>,
    ) -> TemporalResult<HistoricalSnapshot> {
        let query = AsOfQuery::new(timestamp).for_entities(entity_ids.clone());
        let results = self.executor.execute(&query)?;

        let entities: BTreeMap<Uuid, EntitySnapshot> = results
            .into_iter()
            .map(|r| (r.entity_id, r.state))
            .collect();

        Ok(HistoricalSnapshot {
            timestamp,
            entities,
            query_time: Timestamp::now(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct HistoricalSnapshot {
    pub timestamp: Timestamp,
    pub entities: BTreeMap<Uuid, EntitySnapshot>,
    pub query_time: Timestamp,
}

impl HistoricalSnapshot {
    pub fn get_entity(&self, id: Uuid) -> Option<&EntitySnapshot> {
        self.entities.get(&id)
    }

    pub fn get_component(&self, entity_id: Uuid, component_type: &str) -> Option<&JsonValue> {
        self.entities
            .get(&entity_id)
            .and_then(|e| e.components.get(component_type))
    }

    pub fn entity_count(&self) -> usize {
        self.entities.len()
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-temporal/src/query/asof.rs` | Create | AsOf query implementation |
| `ecsdb-temporal/src/query/mod.rs` | Create | Query module root |
| `ecsdb-temporal/src/lib.rs` | Modify | Add query module |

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
    fn test_asof_single_entity() {
        let (_dir, storage) = setup_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0, "y": 0}))
            .build(storage.allocate_id());
        storage.store(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 10, "y": 5}))
            .build(storage.allocate_id());
        storage.store(&cp2).unwrap();

        let query = AsOfQuery::new(Timestamp::from_millis(1500))
            .for_entity(entity_id);

        let results = executor.execute(&query).unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].get_component("Position").unwrap()["x"],
            0
        );
    }

    #[test]
    fn test_asof_component_filter() {
        let (_dir, storage) = setup_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .component("Health", serde_json::json!({"current": 100}))
            .component("Velocity", serde_json::json!({"vx": 1}))
            .build(storage.allocate_id());
        storage.store(&cp).unwrap();

        let query = AsOfQuery::new(Timestamp::from_millis(1500))
            .for_entity(entity_id)
            .with_components(vec!["Position".to_string(), "Health".to_string()]);

        let results = executor.execute(&query).unwrap();

        assert!(results[0].has_component("Position"));
        assert!(results[0].has_component("Health"));
        assert!(!results[0].has_component("Velocity"));
    }

    #[test]
    fn test_asof_entity_not_exist() {
        let (_dir, storage) = setup_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 0}))
            .build(storage.allocate_id());
        storage.store(&cp).unwrap();

        let query = AsOfQuery::new(Timestamp::from_millis(1000))
            .for_entity(entity_id);

        let results = executor.execute(&query).unwrap();
        assert!(results.is_empty());
    }

    #[test]
    fn test_query_builder() {
        let query = AsOfQueryBuilder::new(Timestamp::from_millis(1000))
            .entity(Uuid::new_v4())
            .component("Position")
            .field("x")
            .build();

        assert!(query.component_filter.is_some());
        assert!(query.projection.is_some());
    }
}
```

## Performance Considerations
- Single entity lookup is O(log n) in checkpoint count
- Component filter applied post-retrieval to avoid re-indexing
- Projection reduces result size for network transfer
- Delta reconstruction cached when frequently accessed

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Point-in-time queries verified
- [ ] Filter and projection working
- [ ] Documentation added for public types
