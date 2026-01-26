# TICKET-12-011: Temporal Query Executor Integration

## Metadata
- **Sprint:** 12
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-12-006, TICKET-12-007, TICKET-10-001
- **Blocks:** Sprint 15 (gRPC Server)

## Description
Integrate temporal query capabilities with the Query Executor to enable historical queries through the standard query interface. This bridges the temporal storage (Sprint 12) with the query execution pipeline (Sprint 10).

The temporal storage and checkpoints exist independently, but there's no ticket connecting them to the main query execution path.

## Acceptance Criteria
- [ ] Execute AS OF queries through QueryExecutor
- [ ] Execute DURING range queries through QueryExecutor
- [ ] Execute VERSIONS queries through QueryExecutor
- [ ] Integrate temporal plan nodes with executor
- [ ] Support combined temporal + filter queries
- [ ] Performance optimization for temporal access
- [ ] Proper error handling for missing historical data

## Technical Details

### Temporal Execution Operators
```rust
use crate::executor::{
    PlanExecutor, BatchIterator, EntityResult, QueryError
};
use crate::plan::{PlanSet, ExecutionPlan};
use crate::temporal::{
    AsOfExecutor, DuringExecutor, VersionsExecutor,
    CheckpointStorage, Timestamp,
};
use std::sync::Arc;
use uuid::Uuid;

/// Operator for AS OF temporal queries
pub struct AsOfOperator {
    source: Box<dyn PlanExecutor>,
    timestamp: Timestamp,
    temporal_storage: Arc<CheckpointStorage>,
}

impl AsOfOperator {
    pub fn new(
        source: Box<dyn PlanExecutor>,
        timestamp: Timestamp,
        temporal_storage: Arc<CheckpointStorage>,
    ) -> Self {
        Self {
            source,
            timestamp,
            temporal_storage,
        }
    }
}

impl PlanExecutor for AsOfOperator {
    fn execute_batched(
        &self,
        batch_size: usize,
    ) -> Result<Box<dyn BatchIterator>, QueryError> {
        let source_iter = self.source.execute_batched(batch_size)?;

        Ok(Box::new(AsOfBatchIterator {
            source_iter,
            timestamp: self.timestamp,
            temporal_storage: self.temporal_storage.clone(),
            batch_size,
        }))
    }

    fn schema(&self) -> &ExecutorSchema {
        self.source.schema()
    }
}

struct AsOfBatchIterator {
    source_iter: Box<dyn BatchIterator>,
    timestamp: Timestamp,
    temporal_storage: Arc<CheckpointStorage>,
    batch_size: usize,
}

impl BatchIterator for AsOfBatchIterator {
    fn next_batch(&mut self) -> Result<Option<Vec<EntityResult>>, QueryError> {
        let batch = match self.source_iter.next_batch()? {
            Some(b) => b,
            None => return Ok(None),
        };

        let entity_ids: Vec<Uuid> = batch.iter()
            .map(|e| e.entity_id)
            .collect();

        let as_of_executor = AsOfExecutor::new(self.temporal_storage.clone());
        let temporal_results = as_of_executor.execute_batch(&entity_ids, self.timestamp)
            .map_err(|e| QueryError::Internal(format!("Temporal query failed: {}", e)))?;

        let mut results = Vec::with_capacity(temporal_results.len());
        for result in temporal_results {
            results.push(EntityResult {
                entity_id: result.entity_id,
                components: result.state.components.clone(),
                metadata: EntityMetadata {
                    created_at: result.checkpoint_id.unwrap_or(0),
                    modified_at: result.timestamp.as_millis() as u64,
                    ..Default::default()
                },
            });
        }

        Ok(Some(results))
    }
}

/// Operator for DURING range temporal queries
pub struct DuringOperator {
    source: Box<dyn PlanExecutor>,
    from: Timestamp,
    to: Timestamp,
    temporal_storage: Arc<CheckpointStorage>,
}

impl DuringOperator {
    pub fn new(
        source: Box<dyn PlanExecutor>,
        from: Timestamp,
        to: Timestamp,
        temporal_storage: Arc<CheckpointStorage>,
    ) -> Self {
        Self {
            source,
            from,
            to,
            temporal_storage,
        }
    }
}

impl PlanExecutor for DuringOperator {
    fn execute_batched(
        &self,
        batch_size: usize,
    ) -> Result<Box<dyn BatchIterator>, QueryError> {
        let source_iter = self.source.execute_batched(batch_size)?;

        Ok(Box::new(DuringBatchIterator {
            source_iter,
            from: self.from,
            to: self.to,
            temporal_storage: self.temporal_storage.clone(),
            batch_size,
        }))
    }

    fn schema(&self) -> &ExecutorSchema {
        self.source.schema()
    }
}

struct DuringBatchIterator {
    source_iter: Box<dyn BatchIterator>,
    from: Timestamp,
    to: Timestamp,
    temporal_storage: Arc<CheckpointStorage>,
    batch_size: usize,
}

impl BatchIterator for DuringBatchIterator {
    fn next_batch(&mut self) -> Result<Option<Vec<EntityResult>>, QueryError> {
        let batch = match self.source_iter.next_batch()? {
            Some(b) => b,
            None => return Ok(None),
        };

        let entity_ids: Vec<Uuid> = batch.iter()
            .map(|e| e.entity_id)
            .collect();

        let during_executor = DuringExecutor::new(self.temporal_storage.clone());
        let temporal_results = during_executor.execute_batch(&entity_ids, self.from, self.to)
            .map_err(|e| QueryError::Internal(format!("Temporal query failed: {}", e)))?;

        let mut results = Vec::with_capacity(temporal_results.len());
        for (entity_id, versions) in temporal_results {
            for version in versions {
                results.push(EntityResult {
                    entity_id,
                    components: version.state.components.clone(),
                    metadata: EntityMetadata {
                        modified_at: version.timestamp.as_millis() as u64,
                        ..Default::default()
                    },
                });
            }
        }

        Ok(Some(results))
    }
}

/// Operator for VERSIONS queries
pub struct VersionsOperator {
    source: Box<dyn PlanExecutor>,
    limit: Option<usize>,
    temporal_storage: Arc<CheckpointStorage>,
}

impl VersionsOperator {
    pub fn new(
        source: Box<dyn PlanExecutor>,
        limit: Option<usize>,
        temporal_storage: Arc<CheckpointStorage>,
    ) -> Self {
        Self {
            source,
            limit,
            temporal_storage,
        }
    }
}

impl PlanExecutor for VersionsOperator {
    fn execute_batched(
        &self,
        batch_size: usize,
    ) -> Result<Box<dyn BatchIterator>, QueryError> {
        let source_iter = self.source.execute_batched(batch_size)?;

        Ok(Box::new(VersionsBatchIterator {
            source_iter,
            limit: self.limit,
            temporal_storage: self.temporal_storage.clone(),
        }))
    }

    fn schema(&self) -> &ExecutorSchema {
        self.source.schema()
    }
}

struct VersionsBatchIterator {
    source_iter: Box<dyn BatchIterator>,
    limit: Option<usize>,
    temporal_storage: Arc<CheckpointStorage>,
}

impl BatchIterator for VersionsBatchIterator {
    fn next_batch(&mut self) -> Result<Option<Vec<EntityResult>>, QueryError> {
        let batch = match self.source_iter.next_batch()? {
            Some(b) => b,
            None => return Ok(None),
        };

        let versions_executor = VersionsExecutor::new(self.temporal_storage.clone());
        let mut results = Vec::new();

        for entity in batch {
            let versions = versions_executor.get_versions(entity.entity_id, self.limit)
                .map_err(|e| QueryError::Internal(format!("Versions query failed: {}", e)))?;

            for version in versions {
                results.push(EntityResult {
                    entity_id: entity.entity_id,
                    components: version.state.components.clone(),
                    metadata: EntityMetadata {
                        modified_at: version.timestamp.as_millis() as u64,
                        ..Default::default()
                    },
                });
            }
        }

        Ok(Some(results))
    }
}
```

### Executor Builder Integration
```rust
use crate::executor::ExecutorBuilder;

impl ExecutorBuilder {
    /// Build executor tree with temporal support
    pub fn build_with_temporal(
        &self,
        plan: &ExecutionPlan,
        temporal_storage: Arc<CheckpointStorage>,
    ) -> Result<Box<dyn PlanExecutor>, QueryError> {
        match plan {
            ExecutionPlan::AsOf { timestamp, inner } => {
                let source = self.build_with_temporal(inner, temporal_storage.clone())?;
                Ok(Box::new(AsOfOperator::new(
                    source,
                    *timestamp,
                    temporal_storage,
                )))
            }

            ExecutionPlan::During { from, to, inner } => {
                let source = self.build_with_temporal(inner, temporal_storage.clone())?;
                Ok(Box::new(DuringOperator::new(
                    source,
                    *from,
                    *to,
                    temporal_storage,
                )))
            }

            ExecutionPlan::Versions { limit, inner } => {
                let source = self.build_with_temporal(inner, temporal_storage.clone())?;
                Ok(Box::new(VersionsOperator::new(
                    source,
                    *limit,
                    temporal_storage,
                )))
            }

            other => self.build(other),
        }
    }
}
```

### Temporal-Aware Query Executor
```rust
/// Query executor with temporal capabilities
pub struct TemporalQueryExecutor {
    base_executor: Arc<dyn QueryExecutor>,
    temporal_storage: Arc<CheckpointStorage>,
}

impl TemporalQueryExecutor {
    pub fn new(
        base_executor: Arc<dyn QueryExecutor>,
        temporal_storage: Arc<CheckpointStorage>,
    ) -> Self {
        Self {
            base_executor,
            temporal_storage,
        }
    }

    /// Check if query has temporal components
    fn has_temporal_clause(plan: &ExecutionPlan) -> bool {
        matches!(
            plan,
            ExecutionPlan::AsOf { .. }
            | ExecutionPlan::During { .. }
            | ExecutionPlan::Versions { .. }
        )
    }
}

impl QueryExecutor for TemporalQueryExecutor {
    fn execute(
        &self,
        plan: &ExecutionPlan,
        options: &QueryOptions,
    ) -> Result<QueryResult, QueryError> {
        if Self::has_temporal_clause(plan) {
            let builder = ExecutorBuilder::new(self.base_executor.storage());
            let executor = builder.build_with_temporal(plan, self.temporal_storage.clone())?;

            let mut results = Vec::new();
            let mut batch_iter = executor.execute_batched(options.batch_size)?;

            while let Some(batch) = batch_iter.next_batch()? {
                results.extend(batch);

                if let Some(limit) = options.limit {
                    if results.len() >= limit {
                        results.truncate(limit);
                        break;
                    }
                }
            }

            Ok(QueryResult {
                entities: results,
                total_count: None,
                has_more: false,
                stats: None,
                snapshot_version: 0,
            })
        } else {
            self.base_executor.execute(plan, options)
        }
    }

    fn count(&self, plan: &ExecutionPlan, options: &QueryOptions) -> Result<usize, QueryError> {
        if Self::has_temporal_clause(plan) {
            let result = self.execute(plan, options)?;
            Ok(result.entities.len())
        } else {
            self.base_executor.count(plan, options)
        }
    }

    fn exists(&self, plan: &ExecutionPlan, options: &QueryOptions) -> Result<bool, QueryError> {
        if Self::has_temporal_clause(plan) {
            let limited_options = QueryOptions {
                limit: Some(1),
                ..options.clone()
            };
            let result = self.execute(plan, &limited_options)?;
            Ok(!result.entities.is_empty())
        } else {
            self.base_executor.exists(plan, options)
        }
    }

    fn execute_streaming(
        &self,
        plan: &ExecutionPlan,
        options: &QueryOptions,
    ) -> Result<Box<dyn ResultStream>, QueryError> {
        self.base_executor.execute_streaming(plan, options)
    }

    fn execute_async(
        &self,
        plan: &ExecutionPlan,
        options: &QueryOptions,
    ) -> Pin<Box<dyn Future<Output = Result<QueryResult, QueryError>> + Send + '_>> {
        Box::pin(async move {
            self.execute(plan, options)
        })
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/executor/temporal.rs` | Create | Temporal operators |
| `ecsdb-query/src/executor/temporal_executor.rs` | Create | TemporalQueryExecutor |
| `ecsdb-query/src/executor/mod.rs` | Modify | Export temporal modules |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_as_of_query_execution() {
        let (storage, temporal_storage) = setup_test_env();

        storage.insert_at(entity_id, "Position", t1, data1);
        storage.insert_at(entity_id, "Position", t2, data2);

        let executor = TemporalQueryExecutor::new(
            create_base_executor(storage),
            temporal_storage,
        );

        let plan = ExecutionPlan::AsOf {
            timestamp: t1 + 100,
            inner: Box::new(position_filter_plan()),
        };

        let result = executor.execute(&plan, &QueryOptions::default()).unwrap();

        assert_eq!(result.entities.len(), 1);
        assert_eq!(result.entities[0].components["Position"], data1);
    }

    #[test]
    fn test_during_query_execution() {
        let (storage, temporal_storage) = setup_test_env();

        storage.insert_at(entity_id, "Position", t1, data1);
        storage.insert_at(entity_id, "Position", t2, data2);
        storage.insert_at(entity_id, "Position", t3, data3);

        let executor = TemporalQueryExecutor::new(
            create_base_executor(storage),
            temporal_storage,
        );

        let plan = ExecutionPlan::During {
            from: t1,
            to: t3,
            inner: Box::new(position_filter_plan()),
        };

        let result = executor.execute(&plan, &QueryOptions::default()).unwrap();

        assert_eq!(result.entities.len(), 2);
    }

    #[test]
    fn test_versions_query_execution() {
        let (storage, temporal_storage) = setup_test_env();

        for i in 0..10 {
            storage.insert_at(entity_id, "Position", base_time + i * 1000, format!("data{}", i));
        }

        let executor = TemporalQueryExecutor::new(
            create_base_executor(storage),
            temporal_storage,
        );

        let plan = ExecutionPlan::Versions {
            limit: Some(5),
            inner: Box::new(id_scan_plan(entity_id)),
        };

        let result = executor.execute(&plan, &QueryOptions::default()).unwrap();

        assert_eq!(result.entities.len(), 5);
    }
}
```

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] AS OF queries working through executor
- [ ] DURING queries working through executor
- [ ] VERSIONS queries working through executor
- [ ] Combined temporal + filter queries working
- [ ] Documentation added for public types
