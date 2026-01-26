# TICKET-15-004: Query Service Implementation

## Metadata
- **Sprint:** 15
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-15-001, TICKET-15-002, TICKET-09-001, TICKET-10-001
- **Blocks:** TICKET-16-004

## Description
Implement the QueryService gRPC service that handles query operations with streaming support. This includes the main Query RPC (which streams results), QueryCount (returns count), and QueryExists (returns boolean). The service translates JSON query filters into the internal query language and leverages the query planner and executor.

## Acceptance Criteria
- [ ] Query RPC streams entities matching filter
- [ ] Query supports projection (selecting specific components)
- [ ] Query supports ordering by component fields
- [ ] Query supports limit and offset
- [ ] Query supports transaction context
- [ ] QueryCount returns count without fetching entities
- [ ] QueryExists returns early on first match
- [ ] Proper error handling for invalid queries
- [ ] Streaming handles backpressure correctly

## Technical Details

### Data Structures

```rust
// src/services/query.rs
use std::pin::Pin;
use std::sync::Arc;
use futures::{Stream, StreamExt};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};

use ecsdb_proto::ecsdb::v1::{
    query_service_server::QueryService,
    Entity, QueryRequest, QueryCountRequest, QueryExistsRequest,
    CountResponse, ExistsResponse, OrderBy,
};
use ecsdb_query::{QueryPlan, QueryExecutor, QueryFilter, Projection, Ordering};
use crate::server::ServerState;
use crate::error::{ServerError, ServerResult};

pub struct QueryServiceImpl {
    state: Arc<ServerState>,
}

impl QueryServiceImpl {
    pub fn new(state: Arc<ServerState>) -> Self {
        Self { state }
    }

    fn parse_filter(filter: &str) -> ServerResult<QueryFilter> {
        serde_json::from_str(filter)
            .map_err(|e| ServerError::ValidationFailed(
                format!("Invalid query filter: {}", e)
            ))
    }

    fn parse_projection(projection: &[String]) -> Projection {
        if projection.is_empty() {
            Projection::All
        } else {
            Projection::Components(projection.to_vec())
        }
    }

    fn parse_ordering(order_by: &[OrderBy]) -> Vec<Ordering> {
        order_by
            .iter()
            .map(|ob| Ordering {
                field: ob.field.clone(),
                descending: ob.descending,
            })
            .collect()
    }

    fn entity_to_proto(entity: &ecsdb_core::Entity) -> Entity {
        Entity {
            id: Some(ecsdb_proto::ecsdb::v1::EntityId {
                value: entity.id.as_bytes().to_vec(),
            }),
            state: Some(json_to_struct(&entity.state)),
            owner_id: entity.owner_id.map(|id| ecsdb_proto::ecsdb::v1::EntityId {
                value: id.as_bytes().to_vec(),
            }),
            created_at: Some(datetime_to_timestamp(entity.created_at)),
            updated_at: Some(datetime_to_timestamp(entity.updated_at)),
        }
    }

    async fn get_transaction_context(
        &self,
        transaction_id: Option<&ecsdb_proto::ecsdb::v1::TransactionId>,
    ) -> ServerResult<Option<TransactionContext>> {
        match transaction_id {
            Some(txn_id) => {
                let manager = self.state.transaction_manager.read().await;
                let ctx = manager
                    .get(txn_id.value)
                    .ok_or(ServerError::TransactionNotFound(txn_id.value))?;

                if ctx.is_expired() {
                    return Err(ServerError::TransactionExpired(txn_id.value));
                }

                Ok(Some(ctx.clone()))
            }
            None => Ok(None),
        }
    }
}

type EntityStream = Pin<Box<dyn Stream<Item = Result<Entity, Status>> + Send>>;

#[tonic::async_trait]
impl QueryService for QueryServiceImpl {
    type QueryStream = EntityStream;

    async fn query(
        &self,
        request: Request<QueryRequest>,
    ) -> Result<Response<Self::QueryStream>, Status> {
        let req = request.into_inner();

        let filter = Self::parse_filter(&req.filter)?;
        let projection = Self::parse_projection(&req.projection);
        let ordering = Self::parse_ordering(&req.order_by);
        let limit = req.limit.map(|l| l as usize);
        let offset = req.offset.map(|o| o as usize).unwrap_or(0);

        let txn_ctx = self.get_transaction_context(req.transaction_id.as_ref()).await?;

        let query_plan = self.state.query_engine
            .plan_query(filter, projection.clone(), ordering.clone())
            .map_err(|e| ServerError::Query(e))?;

        let (tx, rx) = mpsc::channel(32);
        let state = Arc::clone(&self.state);

        tokio::spawn(async move {
            let result = execute_streaming_query(
                &state,
                query_plan,
                projection,
                ordering,
                limit,
                offset,
                txn_ctx,
                tx.clone(),
            ).await;

            if let Err(e) = result {
                let _ = tx.send(Err(Status::internal(e.to_string()))).await;
            }
        });

        let stream = ReceiverStream::new(rx);
        Ok(Response::new(Box::pin(stream)))
    }

    async fn query_count(
        &self,
        request: Request<QueryCountRequest>,
    ) -> Result<Response<CountResponse>, Status> {
        let req = request.into_inner();

        let filter = Self::parse_filter(&req.filter)?;
        let txn_ctx = self.get_transaction_context(req.transaction_id.as_ref()).await?;

        let query_plan = self.state.query_engine
            .plan_count_query(filter)
            .map_err(|e| ServerError::Query(e))?;

        let count = match txn_ctx {
            Some(ctx) => {
                self.state.query_engine
                    .execute_count_in_transaction(&query_plan, &ctx)
                    .await
                    .map_err(ServerError::from)?
            }
            None => {
                self.state.query_engine
                    .execute_count(&query_plan)
                    .await
                    .map_err(ServerError::from)?
            }
        };

        Ok(Response::new(CountResponse { count }))
    }

    async fn query_exists(
        &self,
        request: Request<QueryExistsRequest>,
    ) -> Result<Response<ExistsResponse>, Status> {
        let req = request.into_inner();

        let filter = Self::parse_filter(&req.filter)?;
        let txn_ctx = self.get_transaction_context(req.transaction_id.as_ref()).await?;

        let query_plan = self.state.query_engine
            .plan_exists_query(filter)
            .map_err(|e| ServerError::Query(e))?;

        let exists = match txn_ctx {
            Some(ctx) => {
                self.state.query_engine
                    .execute_exists_in_transaction(&query_plan, &ctx)
                    .await
                    .map_err(ServerError::from)?
            }
            None => {
                self.state.query_engine
                    .execute_exists(&query_plan)
                    .await
                    .map_err(ServerError::from)?
            }
        };

        Ok(Response::new(ExistsResponse { exists }))
    }
}

async fn execute_streaming_query(
    state: &ServerState,
    query_plan: QueryPlan,
    projection: Projection,
    ordering: Vec<Ordering>,
    limit: Option<usize>,
    offset: usize,
    txn_ctx: Option<TransactionContext>,
    tx: mpsc::Sender<Result<Entity, Status>>,
) -> ServerResult<()> {
    let mut entity_stream = match txn_ctx {
        Some(ctx) => {
            state.query_engine
                .execute_stream_in_transaction(&query_plan, &ctx)
                .await
                .map_err(ServerError::from)?
        }
        None => {
            state.query_engine
                .execute_stream(&query_plan)
                .await
                .map_err(ServerError::from)?
        }
    };

    let mut skipped = 0;
    let mut sent = 0;

    while let Some(entity_result) = entity_stream.next().await {
        match entity_result {
            Ok(entity) => {
                if skipped < offset {
                    skipped += 1;
                    continue;
                }

                if let Some(max) = limit {
                    if sent >= max {
                        break;
                    }
                }

                let projected_entity = apply_projection(&entity, &projection);
                let proto_entity = QueryServiceImpl::entity_to_proto(&projected_entity);

                if tx.send(Ok(proto_entity)).await.is_err() {
                    break;
                }

                sent += 1;
            }
            Err(e) => {
                let _ = tx.send(Err(Status::internal(e.to_string()))).await;
                return Err(ServerError::Query(e));
            }
        }
    }

    Ok(())
}

fn apply_projection(entity: &ecsdb_core::Entity, projection: &Projection) -> ecsdb_core::Entity {
    match projection {
        Projection::All => entity.clone(),
        Projection::Components(components) => {
            let mut projected_state = serde_json::Map::new();

            if let Some(state_obj) = entity.state.as_object() {
                for component in components {
                    if let Some(value) = state_obj.get(component) {
                        projected_state.insert(component.clone(), value.clone());
                    }
                }
            }

            ecsdb_core::Entity {
                id: entity.id,
                state: serde_json::Value::Object(projected_state),
                owner_id: entity.owner_id,
                created_at: entity.created_at,
                updated_at: entity.updated_at,
            }
        }
    }
}

fn json_to_struct(value: &serde_json::Value) -> prost_types::Struct {
    serde_json::from_value(serde_json::to_value(value).unwrap()).unwrap()
}

fn datetime_to_timestamp(dt: chrono::DateTime<chrono::Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: dt.timestamp(),
        nanos: dt.timestamp_subsec_nanos() as i32,
    }
}
```

### Query Filter Format

```json
{
    "ComponentName": {
        "field": {"$eq": "value"},
        "nested.field": {"$gt": 100}
    },
    "$and": [
        {"Component1": {"field": {"$exists": true}}},
        {"Component2": {"field": {"$in": [1, 2, 3]}}}
    ]
}
```

### Supported Operators
- `$eq` - Equals
- `$ne` - Not equals
- `$gt` - Greater than
- `$gte` - Greater than or equal
- `$lt` - Less than
- `$lte` - Less than or equal
- `$in` - In array
- `$nin` - Not in array
- `$exists` - Field exists
- `$and` - Logical AND
- `$or` - Logical OR
- `$not` - Logical NOT

### Implementation Notes
- Streaming uses tokio mpsc channels with backpressure (buffer size 32)
- Query execution spawns a separate task for streaming
- Projection filtering happens after query execution
- Offset and limit are applied in the streaming loop
- Channel errors indicate client disconnect (handled gracefully)
- QueryCount uses optimized count execution path
- QueryExists short-circuits on first match

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/services/query.rs` | Create | QueryService implementation |
| `ecsdb-server/src/services/mod.rs` | Modify | Export QueryServiceImpl |

## Testing Requirements
- [ ] Unit tests for filter parsing
- [ ] Unit tests for projection application
- [ ] Integration tests for streaming queries
- [ ] Tests for query with limit/offset
- [ ] Tests for ordering
- [ ] Tests for QueryCount
- [ ] Tests for QueryExists
- [ ] Tests for invalid filters
- [ ] Load tests for concurrent streams
- [ ] Tests for backpressure handling

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Streaming works correctly with large result sets
- [ ] Backpressure handled properly
- [ ] Error handling is comprehensive
- [ ] Documentation added
- [ ] Code reviewed
