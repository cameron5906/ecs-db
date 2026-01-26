# TICKET-12-010: Temporal Query Integration

## Metadata
- **Sprint:** 12
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-12-006, TICKET-12-007, TICKET-12-008, TICKET-12-009
- **Blocks:** None

## Description
Integrate temporal query capabilities ($asOf, $during, $changed) into the main query executor. This enables temporal queries to be composed with regular entity queries and provides a unified interface for both current and historical data access.

## Acceptance Criteria
- [ ] Unified TemporalQueryExecutor interface
- [ ] Hook into main query executor
- [ ] Support temporal operators in query AST
- [ ] Combine temporal with non-temporal predicates
- [ ] Query planning for temporal operations
- [ ] Performance metrics for temporal queries

## Technical Details

### Temporal Query Executor
```rust
// ecsdb-temporal/src/query/executor.rs

use crate::checkpoint::EntitySnapshot;
use crate::error::{TemporalError, TemporalResult};
use crate::query::asof::{AsOfExecutor, AsOfQuery, AsOfResult};
use crate::query::during::{DuringExecutor, DuringQuery, DuringResult};
use crate::query::changed::{ChangedExecutor, ChangedQuery, ChangedResult};
use crate::storage::CheckpointStorage;
use crate::{Timestamp, TimeRange};
use serde_json::Value as JsonValue;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

pub struct TemporalQueryExecutor {
    storage: Arc<CheckpointStorage>,
    asof_executor: AsOfExecutor,
    during_executor: DuringExecutor,
    changed_executor: ChangedExecutor,
    stats: TemporalQueryStats,
}

#[derive(Debug, Default)]
pub struct TemporalQueryStats {
    pub asof_queries: AtomicU64,
    pub during_queries: AtomicU64,
    pub changed_queries: AtomicU64,
    pub total_query_time_ns: AtomicU64,
    pub cache_hits: AtomicU64,
    pub cache_misses: AtomicU64,
}

impl TemporalQueryExecutor {
    pub fn new(storage: Arc<CheckpointStorage>) -> Self {
        let asof_executor = AsOfExecutor::new(Arc::clone(&storage));
        let during_executor = DuringExecutor::new(Arc::clone(&storage));
        let changed_executor = ChangedExecutor::new(Arc::clone(&storage));

        Self {
            storage,
            asof_executor,
            during_executor,
            changed_executor,
            stats: TemporalQueryStats::default(),
        }
    }

    pub fn execute(&self, query: TemporalQuery) -> TemporalResult<TemporalQueryResult> {
        let start = Instant::now();

        let result = match query {
            TemporalQuery::AsOf(q) => {
                self.stats.asof_queries.fetch_add(1, Ordering::Relaxed);
                TemporalQueryResult::AsOf(self.asof_executor.execute(&q)?)
            }
            TemporalQuery::During(q) => {
                self.stats.during_queries.fetch_add(1, Ordering::Relaxed);
                TemporalQueryResult::During(self.during_executor.execute(&q)?)
            }
            TemporalQuery::Changed(q) => {
                self.stats.changed_queries.fetch_add(1, Ordering::Relaxed);
                TemporalQueryResult::Changed(self.changed_executor.execute(&q)?)
            }
        };

        let duration = start.elapsed();
        self.stats.total_query_time_ns.fetch_add(
            duration.as_nanos() as u64,
            Ordering::Relaxed,
        );

        Ok(result)
    }

    pub fn as_of(
        &self,
        timestamp: Timestamp,
        entity_ids: Vec<Uuid>,
    ) -> TemporalResult<Vec<AsOfResult>> {
        let query = AsOfQuery::new(timestamp).for_entities(entity_ids);
        self.asof_executor.execute(&query)
    }

    pub fn during(
        &self,
        start: Timestamp,
        end: Timestamp,
        entity_ids: Vec<Uuid>,
    ) -> TemporalResult<Vec<DuringResult>> {
        let query = DuringQuery::new(start, end)?.for_entities(entity_ids);
        self.during_executor.execute(&query)
    }

    pub fn changed(
        &self,
        start: Timestamp,
        end: Timestamp,
        entity_ids: Vec<Uuid>,
    ) -> TemporalResult<Vec<ChangedResult>> {
        let query = ChangedQuery::new(start, end, entity_ids)?;
        self.changed_executor.execute(&query)
    }

    pub fn stats(&self) -> &TemporalQueryStats {
        &self.stats
    }
}

#[derive(Debug)]
pub enum TemporalQuery {
    AsOf(AsOfQuery),
    During(DuringQuery),
    Changed(ChangedQuery),
}

#[derive(Debug)]
pub enum TemporalQueryResult {
    AsOf(Vec<AsOfResult>),
    During(Vec<DuringResult>),
    Changed(Vec<ChangedResult>),
}

impl TemporalQueryResult {
    pub fn entity_count(&self) -> usize {
        match self {
            Self::AsOf(results) => results.len(),
            Self::During(results) => results.len(),
            Self::Changed(results) => results.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entity_count() == 0
    }
}
```

### Query Hook Interface
```rust
// ecsdb-temporal/src/query/executor.rs (continued)

pub trait EntityProvider: Send + Sync {
    fn get_current_state(&self, entity_id: Uuid) -> Option<EntitySnapshot>;
    fn query_entities(&self, predicate: &dyn Fn(&EntitySnapshot) -> bool) -> Vec<Uuid>;
}

pub struct TemporalQueryHook {
    executor: Arc<TemporalQueryExecutor>,
}

impl TemporalQueryHook {
    pub fn new(executor: Arc<TemporalQueryExecutor>) -> Self {
        Self { executor }
    }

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
            None => {
                Ok(entity_ids
                    .iter()
                    .filter_map(|&id| {
                        provider.get_current_state(id).map(|state| (id, state))
                    })
                    .collect())
            }
        }
    }

    pub fn filter_by_temporal_predicate<F>(
        &self,
        entity_ids: &[Uuid],
        time_range: TimeRange,
        predicate: F,
    ) -> TemporalResult<Vec<Uuid>>
    where
        F: Fn(&EntitySnapshot) -> bool,
    {
        let results = self.executor.during(
            time_range.start,
            time_range.end,
            entity_ids.to_vec(),
        )?;

        Ok(results
            .into_iter()
            .filter(|r| r.checkpoints.iter().any(|cp| predicate(&cp.state)))
            .map(|r| r.entity_id)
            .collect())
    }
}
```

### Query Plan Integration
```rust
// ecsdb-temporal/src/query/executor.rs (continued)

#[derive(Debug, Clone)]
pub enum TemporalPlanNode {
    AsOfScan {
        timestamp: Timestamp,
        entity_source: EntitySource,
        component_filter: Option<Vec<String>>,
    },
    DuringScan {
        time_range: TimeRange,
        entity_source: EntitySource,
        include_deltas: bool,
    },
    ChangedScan {
        time_range: TimeRange,
        entity_source: EntitySource,
        property_filter: Option<Vec<String>>,
    },
    TemporalJoin {
        left: Box<TemporalPlanNode>,
        right: Box<TemporalPlanNode>,
        join_type: TemporalJoinType,
    },
}

#[derive(Debug, Clone)]
pub enum EntitySource {
    Ids(Vec<Uuid>),
    Scan { component_type: String },
    SubQuery(Box<TemporalPlanNode>),
}

#[derive(Debug, Clone, Copy)]
pub enum TemporalJoinType {
    SameTime,
    Sequential,
    Overlapping,
}

pub struct TemporalQueryPlanner {
    executor: Arc<TemporalQueryExecutor>,
}

impl TemporalQueryPlanner {
    pub fn new(executor: Arc<TemporalQueryExecutor>) -> Self {
        Self { executor }
    }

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
                    _ => return Err(TemporalError::QueryError(
                        "$changed requires explicit entity IDs".into()
                    )),
                };

                let mut query = ChangedQuery::new(
                    time_range.start,
                    time_range.end,
                    entity_ids,
                )?;

                if let Some(filter) = property_filter {
                    query = query.with_properties(filter);
                }

                Ok(TemporalQuery::Changed(query))
            }
            TemporalPlanNode::TemporalJoin { .. } => {
                Err(TemporalError::QueryError("Temporal joins not yet supported".into()))
            }
        }
    }

    pub fn execute_plan(&self, node: TemporalPlanNode) -> TemporalResult<TemporalQueryResult> {
        let query = self.plan(node)?;
        self.executor.execute(query)
    }
}
```

### Result Conversion
```rust
// ecsdb-temporal/src/query/executor.rs (continued)

use std::collections::HashMap;

impl TemporalQueryResult {
    pub fn to_entity_map(&self) -> HashMap<Uuid, Vec<EntitySnapshot>> {
        match self {
            Self::AsOf(results) => {
                results
                    .iter()
                    .map(|r| (r.entity_id, vec![r.state.clone()]))
                    .collect()
            }
            Self::During(results) => {
                results
                    .iter()
                    .map(|r| {
                        let snapshots = r.checkpoints
                            .iter()
                            .map(|cp| cp.state.clone())
                            .collect();
                        (r.entity_id, snapshots)
                    })
                    .collect()
            }
            Self::Changed(results) => {
                HashMap::new()
            }
        }
    }

    pub fn to_json(&self) -> TemporalResult<JsonValue> {
        match self {
            Self::AsOf(results) => {
                let arr: Vec<JsonValue> = results
                    .iter()
                    .map(|r| serde_json::json!({
                        "entity_id": r.entity_id.to_string(),
                        "timestamp": r.timestamp.as_millis(),
                        "state": r.state.components,
                    }))
                    .collect();
                Ok(JsonValue::Array(arr))
            }
            Self::During(results) => {
                let arr: Vec<JsonValue> = results
                    .iter()
                    .map(|r| serde_json::json!({
                        "entity_id": r.entity_id.to_string(),
                        "total_changes": r.total_changes,
                        "checkpoints": r.checkpoints.iter().map(|cp| {
                            serde_json::json!({
                                "timestamp": cp.timestamp.as_millis(),
                                "state": cp.state.components,
                            })
                        }).collect::<Vec<_>>(),
                    }))
                    .collect();
                Ok(JsonValue::Array(arr))
            }
            Self::Changed(results) => {
                let arr: Vec<JsonValue> = results
                    .iter()
                    .map(|r| serde_json::json!({
                        "entity_id": r.entity_id.to_string(),
                        "changes": r.changes.iter().map(|c| {
                            serde_json::json!({
                                "component": c.component,
                                "path": c.property_path,
                                "type": format!("{:?}", c.change_type),
                                "old": c.old_value,
                                "new": c.new_value,
                            })
                        }).collect::<Vec<_>>(),
                        "summary": {
                            "total": r.summary.total_changes,
                            "added": r.summary.additions,
                            "modified": r.summary.modifications,
                            "removed": r.summary.deletions,
                        },
                    }))
                    .collect();
                Ok(JsonValue::Array(arr))
            }
        }
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-temporal/src/query/executor.rs` | Create | Unified executor |
| `ecsdb-temporal/src/query/mod.rs` | Modify | Add executor module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::CheckpointBuilder;
    use tempfile::TempDir;

    fn setup() -> (TempDir, Arc<CheckpointStorage>, TemporalQueryExecutor) {
        let temp_dir = TempDir::new().unwrap();
        let storage = Arc::new(
            CheckpointStorage::new(temp_dir.path(), Default::default()).unwrap()
        );
        let executor = TemporalQueryExecutor::new(Arc::clone(&storage));
        (temp_dir, storage, executor)
    }

    #[test]
    fn test_unified_executor() {
        let (_dir, storage, executor) = setup();

        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Value", serde_json::json!({"v": i}))
                .build(storage.allocate_id());
            storage.store(&cp).unwrap();
        }

        let result = executor.as_of(
            Timestamp::from_millis(2500),
            vec![entity_id],
        ).unwrap();

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].get_component("Value").unwrap()["v"], 2);
    }

    #[test]
    fn test_query_stats() {
        let (_dir, storage, executor) = setup();

        let entity_id = Uuid::new_v4();

        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .build(storage.allocate_id());
        storage.store(&cp).unwrap();

        let _ = executor.as_of(Timestamp::from_millis(1500), vec![entity_id]);
        let _ = executor.as_of(Timestamp::from_millis(2000), vec![entity_id]);

        assert_eq!(executor.stats().asof_queries.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn test_result_to_json() {
        let (_dir, storage, executor) = setup();

        let entity_id = Uuid::new_v4();

        let cp = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 10}))
            .build(storage.allocate_id());
        storage.store(&cp).unwrap();

        let result = executor.execute(TemporalQuery::AsOf(
            AsOfQuery::new(Timestamp::from_millis(1500)).for_entity(entity_id)
        )).unwrap();

        let json = result.to_json().unwrap();
        assert!(json.is_array());
    }

    #[test]
    fn test_planner() {
        let (_dir, storage, executor) = setup();
        let planner = TemporalQueryPlanner::new(Arc::new(executor));

        let plan = TemporalPlanNode::AsOfScan {
            timestamp: Timestamp::from_millis(1000),
            entity_source: EntitySource::Ids(vec![Uuid::new_v4()]),
            component_filter: Some(vec!["Position".to_string()]),
        };

        let query = planner.plan(plan).unwrap();
        assert!(matches!(query, TemporalQuery::AsOf(_)));
    }
}
```

## Performance Considerations
- Query statistics enable monitoring and optimization
- Unified interface reduces code duplication
- Planner enables future query optimization
- JSON conversion is lazy (on-demand)

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Integration with all temporal query types
- [ ] Statistics tracking verified
- [ ] Documentation added for public types
