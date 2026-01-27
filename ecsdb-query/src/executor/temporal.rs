//! Temporal query executor integration.
//!
//! This module bridges the logical query plan (PlanSet) temporal variants
//! to the physical temporal executors in ecsdb-temporal.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use uuid::Uuid;

use ecsdb_temporal::{
    AsOfExecutor, AsOfQuery, ChangedExecutor, ChangedQuery, ChangedResult, ChangeTypeFilter,
    CheckpointStorageTrait, DuringExecutor, DuringQuery, Timestamp, TimeRange,
};

use crate::plan::PlanSet;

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
}
