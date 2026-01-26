# TICKET-15-007: Temporal Service Implementation

## Metadata
- **Sprint:** 15
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-15-001, TICKET-15-002, TICKET-12-001
- **Blocks:** TICKET-16-007

## Description
Implement the TemporalService gRPC service for time-travel queries. This enables querying entities as they existed at a specific point in time, retrieving entity history, and listing checkpoints.

## Acceptance Criteria
- [ ] QueryAsOf streams entities matching filter at given timestamp
- [ ] GetEntityAsOf retrieves single entity at given timestamp
- [ ] GetEntityHistory returns all versions of an entity
- [ ] GetEntityHistory supports time range filtering
- [ ] GetCheckpoints lists available checkpoints
- [ ] GetCheckpoints supports time range filtering
- [ ] Proper error handling for timestamps before entity creation
- [ ] Efficient temporal index usage

## Technical Details

### Data Structures

```rust
// src/services/temporal.rs
use std::pin::Pin;
use std::sync::Arc;
use futures::Stream;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};
use chrono::{DateTime, Utc};
use uuid::Uuid;

use ecsdb_proto::ecsdb::v1::{
    temporal_service_server::TemporalService,
    Entity, EntityId, EntityVersion, EntityHistoryResponse,
    QueryAsOfRequest, GetEntityAsOfRequest, GetEntityHistoryRequest,
    GetCheckpointsRequest, CheckpointsResponse, Checkpoint,
};
use crate::server::ServerState;
use crate::error::{ServerError, ServerResult};

pub struct TemporalServiceImpl {
    state: Arc<ServerState>,
}

impl TemporalServiceImpl {
    pub fn new(state: Arc<ServerState>) -> Self {
        Self { state }
    }

    fn parse_entity_id(id: &EntityId) -> ServerResult<Uuid> {
        Uuid::from_slice(&id.value)
            .map_err(|_| ServerError::ValidationFailed("Invalid entity ID".to_string()))
    }

    fn timestamp_to_datetime(ts: &prost_types::Timestamp) -> DateTime<Utc> {
        DateTime::from_timestamp(ts.seconds, ts.nanos as u32)
            .unwrap_or_else(|| Utc::now())
    }

    fn datetime_to_timestamp(dt: DateTime<Utc>) -> prost_types::Timestamp {
        prost_types::Timestamp {
            seconds: dt.timestamp(),
            nanos: dt.timestamp_subsec_nanos() as i32,
        }
    }

    fn entity_to_proto(entity: &ecsdb_core::Entity) -> Entity {
        Entity {
            id: Some(EntityId {
                value: entity.id.as_bytes().to_vec(),
            }),
            state: Some(json_to_struct(&entity.state)),
            owner_id: entity.owner_id.map(|id| EntityId {
                value: id.as_bytes().to_vec(),
            }),
            created_at: Some(Self::datetime_to_timestamp(entity.created_at)),
            updated_at: Some(Self::datetime_to_timestamp(entity.updated_at)),
        }
    }

    fn versioned_entity_to_proto(
        entity: &ecsdb_core::Entity,
        valid_from: DateTime<Utc>,
        valid_to: Option<DateTime<Utc>>,
    ) -> EntityVersion {
        EntityVersion {
            entity: Some(Self::entity_to_proto(entity)),
            valid_from: Some(Self::datetime_to_timestamp(valid_from)),
            valid_to: valid_to.map(Self::datetime_to_timestamp),
        }
    }

    fn checkpoint_to_proto(checkpoint: &ecsdb_storage::Checkpoint) -> Checkpoint {
        Checkpoint {
            lsn: checkpoint.lsn,
            created_at: Some(Self::datetime_to_timestamp(checkpoint.created_at)),
            description: checkpoint.description.clone(),
        }
    }

    fn parse_filter(filter: &str) -> ServerResult<ecsdb_query::QueryFilter> {
        serde_json::from_str(filter)
            .map_err(|e| ServerError::ValidationFailed(
                format!("Invalid query filter: {}", e)
            ))
    }

    fn parse_projection(projection: &[String]) -> ecsdb_query::Projection {
        if projection.is_empty() {
            ecsdb_query::Projection::All
        } else {
            ecsdb_query::Projection::Components(projection.to_vec())
        }
    }
}

type EntityStream = Pin<Box<dyn Stream<Item = Result<Entity, Status>> + Send>>;

#[tonic::async_trait]
impl TemporalService for TemporalServiceImpl {
    type QueryAsOfStream = EntityStream;

    async fn query_as_of(
        &self,
        request: Request<QueryAsOfRequest>,
    ) -> Result<Response<Self::QueryAsOfStream>, Status> {
        let req = request.into_inner();

        let as_of = req.as_of
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("as_of timestamp required"))?;
        let as_of_dt = Self::timestamp_to_datetime(as_of);

        let filter = Self::parse_filter(&req.filter)?;
        let projection = Self::parse_projection(&req.projection);
        let limit = req.limit.map(|l| l as usize);
        let offset = req.offset.map(|o| o as usize).unwrap_or(0);

        let (tx, rx) = mpsc::channel(32);
        let state = Arc::clone(&self.state);

        tokio::spawn(async move {
            let result = execute_temporal_query(
                &state,
                filter,
                as_of_dt,
                projection,
                limit,
                offset,
                tx.clone(),
            ).await;

            if let Err(e) = result {
                let _ = tx.send(Err(Status::internal(e.to_string()))).await;
            }
        });

        let stream = ReceiverStream::new(rx);
        Ok(Response::new(Box::pin(stream)))
    }

    async fn get_entity_as_of(
        &self,
        request: Request<GetEntityAsOfRequest>,
    ) -> Result<Response<Entity>, Status> {
        let req = request.into_inner();

        let entity_id = req.id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Entity ID required"))?;
        let id = Self::parse_entity_id(entity_id)?;

        let as_of = req.as_of
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("as_of timestamp required"))?;
        let as_of_dt = Self::timestamp_to_datetime(as_of);

        let entity = self.state.storage
            .get_entity_as_of(id, as_of_dt)
            .await
            .map_err(ServerError::from)?
            .ok_or_else(|| ServerError::EntityNotFound(
                format!("{} at {}", id, as_of_dt)
            ))?;

        Ok(Response::new(Self::entity_to_proto(&entity)))
    }

    async fn get_entity_history(
        &self,
        request: Request<GetEntityHistoryRequest>,
    ) -> Result<Response<EntityHistoryResponse>, Status> {
        let req = request.into_inner();

        let entity_id = req.id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Entity ID required"))?;
        let id = Self::parse_entity_id(entity_id)?;

        let from = req.from.as_ref().map(Self::timestamp_to_datetime);
        let to = req.to.as_ref().map(Self::timestamp_to_datetime);
        let limit = req.limit.map(|l| l as usize);

        let history = self.state.storage
            .get_entity_history(id, from, to, limit)
            .await
            .map_err(ServerError::from)?;

        let versions: Vec<EntityVersion> = history
            .into_iter()
            .map(|(entity, valid_from, valid_to)| {
                Self::versioned_entity_to_proto(&entity, valid_from, valid_to)
            })
            .collect();

        Ok(Response::new(EntityHistoryResponse { versions }))
    }

    async fn get_checkpoints(
        &self,
        request: Request<GetCheckpointsRequest>,
    ) -> Result<Response<CheckpointsResponse>, Status> {
        let req = request.into_inner();

        let from = req.from.as_ref().map(Self::timestamp_to_datetime);
        let to = req.to.as_ref().map(Self::timestamp_to_datetime);
        let limit = req.limit.map(|l| l as usize);

        let checkpoints = self.state.storage
            .get_checkpoints(from, to, limit)
            .await
            .map_err(ServerError::from)?;

        let proto_checkpoints: Vec<Checkpoint> = checkpoints
            .into_iter()
            .map(|c| Self::checkpoint_to_proto(&c))
            .collect();

        Ok(Response::new(CheckpointsResponse {
            checkpoints: proto_checkpoints,
        }))
    }
}

async fn execute_temporal_query(
    state: &ServerState,
    filter: ecsdb_query::QueryFilter,
    as_of: DateTime<Utc>,
    projection: ecsdb_query::Projection,
    limit: Option<usize>,
    offset: usize,
    tx: mpsc::Sender<Result<Entity, Status>>,
) -> ServerResult<()> {
    let query_plan = state.query_engine
        .plan_temporal_query(filter, as_of)
        .map_err(|e| ServerError::Query(e))?;

    let mut entity_stream = state.query_engine
        .execute_temporal_stream(&query_plan, as_of)
        .await
        .map_err(ServerError::from)?;

    let mut skipped = 0;
    let mut sent = 0;

    use futures::StreamExt;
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

                let projected = apply_projection(&entity, &projection);
                let proto = TemporalServiceImpl::entity_to_proto(&projected);

                if tx.send(Ok(proto)).await.is_err() {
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

fn apply_projection(
    entity: &ecsdb_core::Entity,
    projection: &ecsdb_query::Projection,
) -> ecsdb_core::Entity {
    match projection {
        ecsdb_query::Projection::All => entity.clone(),
        ecsdb_query::Projection::Components(components) => {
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
```

### Temporal Data Model

```
Entity Timeline:
         v1           v2           v3
    |---------|-----------|-----------|--->
   t1        t2          t3         now

- v1 valid from t1 to t2
- v2 valid from t2 to t3
- v3 valid from t3 to present

GetEntityAsOf(t2.5) returns v2
GetEntityHistory returns [v1, v2, v3]
```

### Implementation Notes
- Temporal queries use point-in-time consistent reads
- Entity history returns versions with validity periods
- Checkpoints correspond to WAL commit points
- Streaming temporal queries support same features as regular queries
- Invalid timestamps (before entity creation) return not found
- Future timestamps return current version

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/services/temporal.rs` | Create | TemporalService implementation |
| `ecsdb-server/src/services/mod.rs` | Modify | Export TemporalServiceImpl |

## Testing Requirements
- [ ] Unit tests for timestamp conversion
- [ ] Integration tests for QueryAsOf
- [ ] Tests for GetEntityAsOf
- [ ] Tests for GetEntityHistory
- [ ] Tests for time range filtering
- [ ] Tests for GetCheckpoints
- [ ] Tests for boundary conditions (entity creation time)
- [ ] Performance tests for temporal index

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Temporal queries return correct versions
- [ ] History is accurate and complete
- [ ] Documentation added
- [ ] Code reviewed
