//! Unified temporal query executor and planner.
//!
//! This module provides a unified entry point for executing all temporal query types
//! with statistics tracking and query planning capabilities.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use serde_json::Value as JsonValue;
use uuid::Uuid;

use crate::checkpoint::EntitySnapshot;
use crate::error::{TemporalError, TemporalResult};
use crate::storage::CheckpointStorageTrait;
use crate::{TimeRange, Timestamp};

use super::asof::{AsOfExecutor, AsOfQuery, AsOfResult};
use super::changed::{ChangedExecutor, ChangedQuery, ChangedResult};
use super::during::{DuringExecutor, DuringQuery, DuringResult};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::CheckpointBuilder;
    use crate::storage::InMemoryCheckpointStorage;
    use std::collections::BTreeMap;

    fn create_test_storage() -> Arc<InMemoryCheckpointStorage> {
        Arc::new(InMemoryCheckpointStorage::new())
    }

    #[test]
    fn test_unified_executor_asof() {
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

        let query = TemporalQuery::During(
            DuringQuery::new(Timestamp::from_millis(1000), Timestamp::from_millis(4000))
                .unwrap()
                .for_entity(entity_id),
        );
        let result = executor.execute(query).unwrap();

        assert_eq!(result.query_type(), "during");
        let during_results = result.as_during().unwrap();
        assert_eq!(during_results[0].checkpoints.len(), 3);
    }

    #[test]
    fn test_unified_executor_changed() {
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

        assert_eq!(stats.total_queries(), 0);
        assert_eq!(stats.average_query_time_ns(), 0);
        assert_eq!(stats.cache_hit_rate(), 0.0);

        stats.asof_queries.fetch_add(5, Ordering::Relaxed);
        stats.during_queries.fetch_add(3, Ordering::Relaxed);
        stats.changed_queries.fetch_add(2, Ordering::Relaxed);
        stats.total_query_time_ns.fetch_add(1000000, Ordering::Relaxed);
        stats.cache_hits.fetch_add(7, Ordering::Relaxed);
        stats.cache_misses.fetch_add(3, Ordering::Relaxed);

        assert_eq!(stats.total_queries(), 10);
        assert_eq!(stats.average_query_time_ns(), 100000);
        assert!((stats.cache_hit_rate() - 0.7).abs() < 0.01);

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

        let checkpoint = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 50}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&checkpoint).unwrap();

        let executor = Arc::new(TemporalQueryExecutor::new(storage));
        let hook = TemporalQueryHook::new(executor);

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

        let results = hook
            .apply_temporal_context(
                &[entity_id],
                Some(Timestamp::from_millis(1500)),
                &provider,
            )
            .unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].1.components["Position"]["x"], 50);
    }

    #[test]
    fn test_temporal_query_hook_filter_by_predicate() {
        let storage = create_test_storage();
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity1)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 50}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity2)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 150}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let executor = Arc::new(TemporalQueryExecutor::new(storage));
        let hook = TemporalQueryHook::new(executor);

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
