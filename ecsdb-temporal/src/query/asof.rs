//! Point-in-time (AsOf) temporal queries.
//!
//! This module provides types for querying entity state at specific timestamps.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use uuid::Uuid;

use crate::checkpoint::EntitySnapshot;
use crate::error::{TemporalError, TemporalResult};
use crate::storage::CheckpointStorageTrait;
use crate::Timestamp;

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

impl AsOfQuery {
    /// Create an AsOf query for a single entity (legacy API).
    #[deprecated(since = "0.2.0", note = "Use AsOfQuery::new().for_entity() instead")]
    pub fn for_single(entity_id: Uuid, timestamp: Timestamp) -> Self {
        Self::new(timestamp).for_entity(entity_id)
    }
}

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
        let checkpoint = match self.storage.find_checkpoint_at(entity_id, query.timestamp)? {
            Some(cp) => cp,
            None => return Ok(None),
        };

        if checkpoint.timestamp.is_after(query.timestamp) {
            return Err(TemporalError::Internal(
                "Storage returned checkpoint after query timestamp".into(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::CheckpointBuilder;
    use crate::storage::InMemoryCheckpointStorage;

    fn create_test_storage() -> Arc<InMemoryCheckpointStorage> {
        Arc::new(InMemoryCheckpointStorage::new())
    }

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

    #[test]
    fn test_executor_single_entity() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0, "y": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 10, "y": 5}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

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

        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp).unwrap();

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

        let cp3 = CheckpointBuilder::new(entity3)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 3}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp3).unwrap();

        let query = AsOfQuery::at_millis(1500).for_entities(vec![entity1, entity2, entity3]);
        let results = executor.execute(&query).unwrap();

        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_executor_requires_entity_ids() {
        let storage = create_test_storage();
        let executor = AsOfExecutor::new(storage);

        let query = AsOfQuery::at_millis(1000);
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
        let query = AsOfQueryBuilder::at_millis(1000).entity(entity_id).build();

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
}
