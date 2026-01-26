# TICKET-16-007: Temporal Operations Client

## Metadata
- **Sprint:** 16
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-16-001, TICKET-16-002, TICKET-15-007
- **Blocks:** None

## Description
Implement the client-side temporal operations for time-travel queries. This enables querying entities as they existed at a specific point in time, retrieving entity history, and listing checkpoints.

## Acceptance Criteria
- [ ] query_as_of() streams entities at specific time
- [ ] get_as_of() retrieves single entity at time
- [ ] get_history() returns entity versions
- [ ] get_checkpoints() lists available checkpoints
- [ ] Time range filtering
- [ ] Streaming support for temporal queries

## Technical Details

### Data Structures

```rust
// src/operations/temporal.rs
use std::pin::Pin;
use uuid::Uuid;
use chrono::{DateTime, Utc};
use futures::{Stream, StreamExt};
use serde_json::Value as JsonValue;

use ecsdb_proto::ecsdb::v1::{
    temporal_service_client::TemporalServiceClient,
    QueryAsOfRequest, GetEntityAsOfRequest, GetEntityHistoryRequest,
    GetCheckpointsRequest, EntityVersion as ProtoEntityVersion,
    Checkpoint as ProtoCheckpoint,
};
use crate::error::{ClientError, ClientResult};
use crate::operations::entity::{Entity, proto_to_entity, uuid_to_proto};

type AuthChannel = tonic::service::interceptor::InterceptedService<
    tonic::transport::Channel,
    crate::client::AuthInterceptor,
>;

#[derive(Clone)]
pub struct TemporalOperations {
    client: TemporalServiceClient<AuthChannel>,
}

impl TemporalOperations {
    pub(crate) fn new(client: TemporalServiceClient<AuthChannel>) -> Self {
        Self { client }
    }

    pub fn query_as_of(&self, filter: JsonValue, as_of: DateTime<Utc>) -> TemporalQueryBuilder {
        TemporalQueryBuilder::new(self.client.clone(), filter, as_of)
    }

    pub async fn get_as_of(&self, id: Uuid, as_of: DateTime<Utc>) -> ClientResult<Entity> {
        let request = GetEntityAsOfRequest {
            id: Some(uuid_to_proto(id)),
            as_of: Some(datetime_to_timestamp(as_of)),
        };

        let mut client = self.client.clone();
        let response = client.get_entity_as_of(request).await?;

        proto_to_entity(response.into_inner())
    }

    pub fn history(&self, id: Uuid) -> HistoryQuery {
        HistoryQuery::new(self.client.clone(), id)
    }

    pub fn checkpoints(&self) -> CheckpointsQuery {
        CheckpointsQuery::new(self.client.clone())
    }
}

pub type EntityStream = Pin<Box<dyn Stream<Item = ClientResult<Entity>> + Send>>;

pub struct TemporalQueryBuilder {
    client: TemporalServiceClient<AuthChannel>,
    filter: JsonValue,
    as_of: DateTime<Utc>,
    projection: Vec<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

impl TemporalQueryBuilder {
    fn new(
        client: TemporalServiceClient<AuthChannel>,
        filter: JsonValue,
        as_of: DateTime<Utc>,
    ) -> Self {
        Self {
            client,
            filter,
            as_of,
            projection: Vec::new(),
            limit: None,
            offset: None,
        }
    }

    pub fn project(mut self, components: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.projection = components.into_iter().map(Into::into).collect();
        self
    }

    pub fn limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    pub fn offset(mut self, offset: u32) -> Self {
        self.offset = Some(offset);
        self
    }

    pub async fn execute(self) -> ClientResult<EntityStream> {
        let filter_str = serde_json::to_string(&self.filter)
            .map_err(|e| ClientError::Serialization(e.to_string()))?;

        let request = QueryAsOfRequest {
            filter: filter_str,
            as_of: Some(datetime_to_timestamp(self.as_of)),
            projection: self.projection,
            limit: self.limit,
            offset: self.offset,
        };

        let mut client = self.client;
        let response = client.query_as_of(request).await?;

        let stream = response.into_inner().map(|result| {
            result
                .map_err(ClientError::from)
                .and_then(proto_to_entity)
        });

        Ok(Box::pin(stream))
    }

    pub async fn collect(self) -> ClientResult<Vec<Entity>> {
        let stream = self.execute().await?;
        let entities: Result<Vec<_>, _> = stream.collect().await;
        entities
    }

    pub async fn first(self) -> ClientResult<Option<Entity>> {
        let mut stream = self.limit(1).execute().await?;
        stream.next().await.transpose()
    }
}

pub struct HistoryQuery {
    client: TemporalServiceClient<AuthChannel>,
    entity_id: Uuid,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    limit: Option<u32>,
}

impl HistoryQuery {
    fn new(client: TemporalServiceClient<AuthChannel>, entity_id: Uuid) -> Self {
        Self {
            client,
            entity_id,
            from: None,
            to: None,
            limit: None,
        }
    }

    pub fn from(mut self, from: DateTime<Utc>) -> Self {
        self.from = Some(from);
        self
    }

    pub fn to(mut self, to: DateTime<Utc>) -> Self {
        self.to = Some(to);
        self
    }

    pub fn range(mut self, from: DateTime<Utc>, to: DateTime<Utc>) -> Self {
        self.from = Some(from);
        self.to = Some(to);
        self
    }

    pub fn limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    pub async fn execute(self) -> ClientResult<Vec<EntityVersion>> {
        let request = GetEntityHistoryRequest {
            id: Some(uuid_to_proto(self.entity_id)),
            from: self.from.map(datetime_to_timestamp),
            to: self.to.map(datetime_to_timestamp),
            limit: self.limit,
        };

        let mut client = self.client;
        let response = client.get_entity_history(request).await?;

        response
            .into_inner()
            .versions
            .into_iter()
            .map(proto_to_entity_version)
            .collect()
    }

    pub async fn latest(self) -> ClientResult<Option<EntityVersion>> {
        let versions = self.limit(1).execute().await?;
        Ok(versions.into_iter().next())
    }
}

#[derive(Debug, Clone)]
pub struct EntityVersion {
    pub entity: Entity,
    pub valid_from: DateTime<Utc>,
    pub valid_to: Option<DateTime<Utc>>,
}

impl EntityVersion {
    pub fn is_current(&self) -> bool {
        self.valid_to.is_none()
    }

    pub fn duration(&self) -> Option<chrono::Duration> {
        self.valid_to.map(|to| to - self.valid_from)
    }
}

pub struct CheckpointsQuery {
    client: TemporalServiceClient<AuthChannel>,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    limit: Option<u32>,
}

impl CheckpointsQuery {
    fn new(client: TemporalServiceClient<AuthChannel>) -> Self {
        Self {
            client,
            from: None,
            to: None,
            limit: None,
        }
    }

    pub fn from(mut self, from: DateTime<Utc>) -> Self {
        self.from = Some(from);
        self
    }

    pub fn to(mut self, to: DateTime<Utc>) -> Self {
        self.to = Some(to);
        self
    }

    pub fn range(mut self, from: DateTime<Utc>, to: DateTime<Utc>) -> Self {
        self.from = Some(from);
        self.to = Some(to);
        self
    }

    pub fn limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    pub async fn execute(self) -> ClientResult<Vec<Checkpoint>> {
        let request = GetCheckpointsRequest {
            from: self.from.map(datetime_to_timestamp),
            to: self.to.map(datetime_to_timestamp),
            limit: self.limit,
        };

        let mut client = self.client;
        let response = client.get_checkpoints(request).await?;

        Ok(response
            .into_inner()
            .checkpoints
            .into_iter()
            .map(proto_to_checkpoint)
            .collect())
    }

    pub async fn latest(self) -> ClientResult<Option<Checkpoint>> {
        let checkpoints = self.limit(1).execute().await?;
        Ok(checkpoints.into_iter().next())
    }
}

#[derive(Debug, Clone)]
pub struct Checkpoint {
    pub lsn: u64,
    pub created_at: DateTime<Utc>,
    pub description: Option<String>,
}

fn proto_to_entity_version(proto: ProtoEntityVersion) -> ClientResult<EntityVersion> {
    let entity = proto.entity
        .ok_or_else(|| ClientError::Deserialization("Missing entity".to_string()))?;

    let valid_from = proto.valid_from
        .map(|ts| timestamp_to_datetime(&ts))
        .ok_or_else(|| ClientError::Deserialization("Missing valid_from".to_string()))?;

    let valid_to = proto.valid_to.map(|ts| timestamp_to_datetime(&ts));

    Ok(EntityVersion {
        entity: proto_to_entity(entity)?,
        valid_from,
        valid_to,
    })
}

fn proto_to_checkpoint(proto: ProtoCheckpoint) -> Checkpoint {
    Checkpoint {
        lsn: proto.lsn,
        created_at: proto.created_at
            .map(|ts| timestamp_to_datetime(&ts))
            .unwrap_or_else(Utc::now),
        description: proto.description,
    }
}

fn datetime_to_timestamp(dt: DateTime<Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: dt.timestamp(),
        nanos: dt.timestamp_subsec_nanos() as i32,
    }
}

fn timestamp_to_datetime(ts: &prost_types::Timestamp) -> DateTime<Utc> {
    DateTime::from_timestamp(ts.seconds, ts.nanos as u32)
        .unwrap_or_else(Utc::now)
}
```

### Usage Example

```rust
use ecsdb_client::{EcsDbClient, Filter};
use chrono::{Utc, Duration};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = EcsDbClient::connect("http://localhost:9420").await?;

    let yesterday = Utc::now() - Duration::days(1);

    let entity = client.temporal()
        .get_as_of(entity_id, yesterday)
        .await?;
    println!("Entity state yesterday: {:?}", entity.state);

    let filter = Filter::component("Player", Filter::exists("name"));
    let entities = client.temporal()
        .query_as_of(filter, yesterday)
        .limit(100)
        .collect()
        .await?;
    println!("Found {} players yesterday", entities.len());

    let history = client.temporal()
        .history(entity_id)
        .from(Utc::now() - Duration::days(7))
        .execute()
        .await?;

    for version in history {
        println!(
            "Version from {} to {:?}: {:?}",
            version.valid_from,
            version.valid_to,
            version.entity.state
        );
    }

    let checkpoints = client.temporal()
        .checkpoints()
        .limit(10)
        .execute()
        .await?;

    for checkpoint in checkpoints {
        println!("Checkpoint LSN {} at {}", checkpoint.lsn, checkpoint.created_at);
    }

    Ok(())
}
```

### Implementation Notes
- DateTime uses chrono for timezone-aware timestamps
- EntityVersion tracks validity period for each version
- Checkpoints correspond to WAL commit points
- Time range filtering reduces data transfer
- Streaming for large temporal query results
- is_current() helper for active versions

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/operations/temporal.rs` | Create | Temporal operations |
| `ecsdb-client/src/operations/mod.rs` | Modify | Export TemporalOperations |

## Testing Requirements
- [ ] Unit tests for timestamp conversion
- [ ] Integration tests for query_as_of
- [ ] Tests for get_as_of
- [ ] Tests for history queries
- [ ] Tests for time range filtering
- [ ] Tests for checkpoints

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Time-travel queries work correctly
- [ ] History tracking accurate
- [ ] Documentation added
- [ ] Code reviewed
