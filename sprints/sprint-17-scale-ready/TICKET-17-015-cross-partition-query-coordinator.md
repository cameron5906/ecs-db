# TICKET-17-015: Cross-Partition Query Coordinator

## Metadata
- **Sprint:** 17
- **Priority:** P1
- **Complexity:** L
- **Depends On:** TICKET-17-001, TICKET-17-002, TICKET-17-004
- **Blocks:** None

## Description
Implement the query coordinator that handles queries spanning multiple partitions. When a query cannot be satisfied by a single partition, the coordinator fans out the query to relevant partitions, aggregates results, and returns a unified response. This is essential for the scale-ready architecture.

## Acceptance Criteria
- [ ] Query analyzer determines partition routing
- [ ] Fan-out queries to multiple partitions
- [ ] Parallel execution across partitions
- [ ] Result aggregation with correct ordering
- [ ] COUNT aggregation across partitions
- [ ] LIMIT/OFFSET handling with distributed results
- [ ] Timeout handling for slow partitions
- [ ] Error handling with partial results option

## Technical Details

### Query Coordinator

```rust
use std::collections::HashMap;
use std::sync::Arc;
use futures::future::join_all;

pub struct QueryCoordinator {
    partition_map: Arc<PartitionMap>,
    partition_clients: Arc<PartitionClientPool>,
    config: QueryCoordinatorConfig,
}

#[derive(Clone)]
pub struct QueryCoordinatorConfig {
    pub max_parallel_partitions: usize,
    pub partition_timeout: Duration,
    pub allow_partial_results: bool,
    pub result_buffer_size: usize,
}

impl Default for QueryCoordinatorConfig {
    fn default() -> Self {
        Self {
            max_parallel_partitions: 16,
            partition_timeout: Duration::from_secs(30),
            allow_partial_results: false,
            result_buffer_size: 10_000,
        }
    }
}

impl QueryCoordinator {
    pub fn new(
        partition_map: Arc<PartitionMap>,
        partition_clients: Arc<PartitionClientPool>,
        config: QueryCoordinatorConfig,
    ) -> Self {
        Self {
            partition_map,
            partition_clients,
            config,
        }
    }

    pub async fn execute(&self, query: Query) -> Result<QueryResult, QueryError> {
        // Analyze query to determine routing
        let routing = self.analyze_query(&query)?;

        match routing {
            QueryRouting::SinglePartition(partition_id) => {
                self.execute_single_partition(partition_id, query).await
            }
            QueryRouting::MultiPartition(partition_ids) => {
                self.execute_multi_partition(partition_ids, query).await
            }
            QueryRouting::AllPartitions => {
                self.execute_all_partitions(query).await
            }
        }
    }

    fn analyze_query(&self, query: &Query) -> Result<QueryRouting, QueryError> {
        // Check for partition-local predicates
        if let Some(entity_id) = query.get_entity_id_filter() {
            let partition = self.partition_map.partition_for_entity(entity_id);
            return Ok(QueryRouting::SinglePartition(partition));
        }

        // Check for partition hint in components
        if let Some(partition_hint) = query.get_partition_hint() {
            let partition = self.partition_map.partition_for_hint(partition_hint);
            return Ok(QueryRouting::SinglePartition(partition));
        }

        // Check for locality group query
        if let Some(locality_group) = query.get_locality_group() {
            let partition = self.partition_map.partition_for_locality(locality_group);
            return Ok(QueryRouting::SinglePartition(partition));
        }

        // Default to all partitions
        Ok(QueryRouting::AllPartitions)
    }

    async fn execute_single_partition(
        &self,
        partition_id: PartitionId,
        query: Query,
    ) -> Result<QueryResult, QueryError> {
        let client = self.partition_clients.get(partition_id).await?;

        tokio::time::timeout(
            self.config.partition_timeout,
            client.query(query),
        )
        .await
        .map_err(|_| QueryError::Timeout(partition_id))?
    }

    async fn execute_multi_partition(
        &self,
        partition_ids: Vec<PartitionId>,
        query: Query,
    ) -> Result<QueryResult, QueryError> {
        // Limit parallel execution
        let chunks: Vec<_> = partition_ids
            .chunks(self.config.max_parallel_partitions)
            .collect();

        let mut all_results = Vec::new();
        let mut errors = Vec::new();

        for chunk in chunks {
            let futures: Vec<_> = chunk
                .iter()
                .map(|&partition_id| {
                    let client = self.partition_clients.clone();
                    let query = query.clone();
                    let timeout = self.config.partition_timeout;

                    async move {
                        let client = client.get(partition_id).await?;
                        tokio::time::timeout(timeout, client.query(query))
                            .await
                            .map_err(|_| QueryError::Timeout(partition_id))?
                    }
                })
                .collect();

            let results = join_all(futures).await;

            for result in results {
                match result {
                    Ok(r) => all_results.push(r),
                    Err(e) => {
                        if !self.config.allow_partial_results {
                            return Err(e);
                        }
                        errors.push(e);
                    }
                }
            }
        }

        self.aggregate_results(all_results, &query, errors)
    }

    async fn execute_all_partitions(&self, query: Query) -> Result<QueryResult, QueryError> {
        let all_partitions = self.partition_map.all_partition_ids();
        self.execute_multi_partition(all_partitions, query).await
    }

    fn aggregate_results(
        &self,
        results: Vec<QueryResult>,
        query: &Query,
        errors: Vec<QueryError>,
    ) -> Result<QueryResult, QueryError> {
        if results.is_empty() {
            if let Some(err) = errors.into_iter().next() {
                return Err(err);
            }
            return Ok(QueryResult::empty());
        }

        let mut aggregated = QueryResultAggregator::new(query);

        for result in results {
            aggregated.add(result);
        }

        let mut final_result = aggregated.finalize();

        // Apply global LIMIT/OFFSET after aggregation
        if let Some(offset) = query.offset {
            final_result.entities = final_result.entities.into_iter().skip(offset).collect();
        }

        if let Some(limit) = query.limit {
            final_result.entities.truncate(limit);
        }

        // Report partial results if any errors
        if !errors.is_empty() {
            final_result.partial = true;
            final_result.errors = errors.into_iter().map(|e| e.to_string()).collect();
        }

        Ok(final_result)
    }
}

#[derive(Debug)]
enum QueryRouting {
    SinglePartition(PartitionId),
    MultiPartition(Vec<PartitionId>),
    AllPartitions,
}
```

### Result Aggregator

```rust
pub struct QueryResultAggregator {
    entities: Vec<Entity>,
    total_count: u64,
    sort_order: Option<SortOrder>,
    component_filter: Option<String>,
}

impl QueryResultAggregator {
    pub fn new(query: &Query) -> Self {
        Self {
            entities: Vec::new(),
            total_count: 0,
            sort_order: query.sort_order.clone(),
            component_filter: query.component_filter.clone(),
        }
    }

    pub fn add(&mut self, result: QueryResult) {
        self.total_count += result.total_count;
        self.entities.extend(result.entities);
    }

    pub fn finalize(mut self) -> QueryResult {
        // Apply sorting if specified
        if let Some(ref sort) = self.sort_order {
            self.sort_entities(sort);
        }

        QueryResult {
            entities: self.entities,
            total_count: self.total_count,
            partial: false,
            errors: vec![],
        }
    }

    fn sort_entities(&mut self, sort: &SortOrder) {
        self.entities.sort_by(|a, b| {
            let a_val = a.get_field(&sort.field);
            let b_val = b.get_field(&sort.field);

            let cmp = compare_values(a_val, b_val);

            if sort.descending {
                cmp.reverse()
            } else {
                cmp
            }
        });
    }
}
```

### Count Aggregation

```rust
impl QueryCoordinator {
    pub async fn count(&self, query: Query) -> Result<u64, QueryError> {
        let routing = self.analyze_query(&query)?;

        match routing {
            QueryRouting::SinglePartition(partition_id) => {
                let client = self.partition_clients.get(partition_id).await?;
                client.count(query).await
            }
            QueryRouting::MultiPartition(partition_ids) => {
                self.count_multi_partition(partition_ids, query).await
            }
            QueryRouting::AllPartitions => {
                let all = self.partition_map.all_partition_ids();
                self.count_multi_partition(all, query).await
            }
        }
    }

    async fn count_multi_partition(
        &self,
        partition_ids: Vec<PartitionId>,
        query: Query,
    ) -> Result<u64, QueryError> {
        let futures: Vec<_> = partition_ids
            .into_iter()
            .map(|partition_id| {
                let client = self.partition_clients.clone();
                let query = query.clone();

                async move {
                    let client = client.get(partition_id).await?;
                    client.count(query).await
                }
            })
            .collect();

        let results = join_all(futures).await;

        let mut total = 0u64;
        for result in results {
            total += result?;
        }

        Ok(total)
    }
}
```

### Streaming Cross-Partition Queries

```rust
impl QueryCoordinator {
    pub async fn stream(
        &self,
        query: Query,
    ) -> Result<impl Stream<Item = Result<Entity, QueryError>>, QueryError> {
        let routing = self.analyze_query(&query)?;
        let partition_ids = match routing {
            QueryRouting::SinglePartition(id) => vec![id],
            QueryRouting::MultiPartition(ids) => ids,
            QueryRouting::AllPartitions => self.partition_map.all_partition_ids(),
        };

        // Create streams from all partitions
        let streams: Vec<_> = partition_ids
            .into_iter()
            .map(|partition_id| {
                let client = self.partition_clients.clone();
                let query = query.clone();

                async move {
                    let client = client.get(partition_id).await?;
                    Ok::<_, QueryError>(client.stream(query).await?)
                }
            })
            .collect();

        // Merge streams
        let merged = futures::stream::select_all(
            futures::future::join_all(streams)
                .await
                .into_iter()
                .filter_map(|r| r.ok())
        );

        Ok(merged)
    }
}
```

### Implementation Notes
- Query routing uses entity ID partition hints when available
- Locality groups ensure related entities query same partition
- Parallel execution bounded to prevent resource exhaustion
- Results aggregated with proper sorting across partitions
- COUNT queries sum individual partition counts
- LIMIT/OFFSET applied after aggregation
- Streaming queries merge partition streams

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/partition/coordinator.rs` | Create | Query coordinator |
| `ecsdb-core/src/partition/aggregator.rs` | Create | Result aggregator |
| `ecsdb-core/src/partition/mod.rs` | Modify | Export coordinator |

## Testing Requirements
- [ ] Unit tests for query routing
- [ ] Unit tests for result aggregation
- [ ] Tests for parallel execution
- [ ] Tests for timeout handling
- [ ] Tests for partial results
- [ ] Integration tests across partitions
- [ ] Performance tests for fan-out

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Query routing is efficient
- [ ] Results correctly aggregated
- [ ] Documentation added
- [ ] Code reviewed
