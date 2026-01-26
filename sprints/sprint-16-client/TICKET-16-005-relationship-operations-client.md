# TICKET-16-005: Relationship Operations Client

## Metadata
- **Sprint:** 16
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-16-001, TICKET-16-002, TICKET-15-005
- **Blocks:** None

## Description
Implement the client-side relationship operations for managing parent-child relationships between entities. This includes adding/removing edges and traversing the relationship graph.

## Acceptance Criteria
- [ ] add_child() creates parent-child edge
- [ ] remove_child() removes edge
- [ ] get_children() streams child entities
- [ ] get_parents() streams parent entities
- [ ] get_child_edges() returns edge details
- [ ] get_parent_edges() returns edge details
- [ ] get_ancestors() traverses up
- [ ] get_descendants() traverses down
- [ ] Edge type filtering
- [ ] Transaction support

## Technical Details

### Data Structures

```rust
// src/operations/relationship.rs
use std::pin::Pin;
use uuid::Uuid;
use chrono::{DateTime, Utc};
use futures::{Stream, StreamExt};
use serde_json::Value as JsonValue;

use ecsdb_proto::ecsdb::v1::{
    relationship_service_client::RelationshipServiceClient,
    Edge as ProtoEdge, EntityId as ProtoEntityId,
    AddChildRequest, RemoveChildRequest,
    GetChildrenRequest, GetParentsRequest,
    GetAncestorsRequest, GetDescendantsRequest,
    TransactionId,
};
use crate::error::{ClientError, ClientResult};
use crate::operations::entity::{Entity, proto_to_entity, uuid_to_proto, proto_to_uuid};

type AuthChannel = tonic::service::interceptor::InterceptedService<
    tonic::transport::Channel,
    crate::client::AuthInterceptor,
>;

#[derive(Clone)]
pub struct RelationshipOperations {
    client: RelationshipServiceClient<AuthChannel>,
}

impl RelationshipOperations {
    pub(crate) fn new(client: RelationshipServiceClient<AuthChannel>) -> Self {
        Self { client }
    }

    pub async fn add_child(
        &self,
        parent_id: Uuid,
        child_id: Uuid,
        edge_type: impl Into<String>,
    ) -> ClientResult<Edge> {
        self.add_child_with_options(parent_id, child_id, edge_type, None, None).await
    }

    pub async fn add_child_with_metadata(
        &self,
        parent_id: Uuid,
        child_id: Uuid,
        edge_type: impl Into<String>,
        metadata: JsonValue,
    ) -> ClientResult<Edge> {
        self.add_child_with_options(parent_id, child_id, edge_type, Some(metadata), None).await
    }

    pub async fn add_child_with_options(
        &self,
        parent_id: Uuid,
        child_id: Uuid,
        edge_type: impl Into<String>,
        metadata: Option<JsonValue>,
        transaction_id: Option<u64>,
    ) -> ClientResult<Edge> {
        let request = AddChildRequest {
            parent_id: Some(uuid_to_proto(parent_id)),
            child_id: Some(uuid_to_proto(child_id)),
            edge_type: edge_type.into(),
            metadata: metadata.map(|m| json_to_struct(&m)).transpose()?,
            transaction_id: transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client.clone();
        let response = client.add_child(request).await?;

        proto_to_edge(response.into_inner())
    }

    pub async fn remove_child(
        &self,
        parent_id: Uuid,
        child_id: Uuid,
    ) -> ClientResult<()> {
        self.remove_child_with_options(parent_id, child_id, None, None).await
    }

    pub async fn remove_child_by_type(
        &self,
        parent_id: Uuid,
        child_id: Uuid,
        edge_type: impl Into<String>,
    ) -> ClientResult<()> {
        self.remove_child_with_options(parent_id, child_id, Some(edge_type.into()), None).await
    }

    pub async fn remove_child_with_options(
        &self,
        parent_id: Uuid,
        child_id: Uuid,
        edge_type: Option<String>,
        transaction_id: Option<u64>,
    ) -> ClientResult<()> {
        let request = RemoveChildRequest {
            parent_id: Some(uuid_to_proto(parent_id)),
            child_id: Some(uuid_to_proto(child_id)),
            edge_type,
            transaction_id: transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client.clone();
        client.remove_child(request).await?;

        Ok(())
    }

    pub fn children(&self, parent_id: Uuid) -> ChildrenQuery {
        ChildrenQuery::new(self.client.clone(), parent_id)
    }

    pub fn parents(&self, child_id: Uuid) -> ParentsQuery {
        ParentsQuery::new(self.client.clone(), child_id)
    }

    pub fn ancestors(&self, entity_id: Uuid) -> AncestorsQuery {
        AncestorsQuery::new(self.client.clone(), entity_id)
    }

    pub fn descendants(&self, entity_id: Uuid) -> DescendantsQuery {
        DescendantsQuery::new(self.client.clone(), entity_id)
    }
}

#[derive(Debug, Clone)]
pub struct Edge {
    pub parent_id: Uuid,
    pub child_id: Uuid,
    pub edge_type: String,
    pub metadata: Option<JsonValue>,
    pub created_at: DateTime<Utc>,
}

pub type EntityStream = Pin<Box<dyn Stream<Item = ClientResult<Entity>> + Send>>;

pub struct ChildrenQuery {
    client: RelationshipServiceClient<AuthChannel>,
    parent_id: Uuid,
    edge_type: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
    transaction_id: Option<u64>,
}

impl ChildrenQuery {
    fn new(client: RelationshipServiceClient<AuthChannel>, parent_id: Uuid) -> Self {
        Self {
            client,
            parent_id,
            edge_type: None,
            limit: None,
            offset: None,
            transaction_id: None,
        }
    }

    pub fn edge_type(mut self, edge_type: impl Into<String>) -> Self {
        self.edge_type = Some(edge_type.into());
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

    pub fn with_transaction(mut self, transaction_id: u64) -> Self {
        self.transaction_id = Some(transaction_id);
        self
    }

    pub async fn execute(self) -> ClientResult<EntityStream> {
        let request = GetChildrenRequest {
            parent_id: Some(uuid_to_proto(self.parent_id)),
            edge_type: self.edge_type,
            limit: self.limit,
            offset: self.offset,
            transaction_id: self.transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client;
        let response = client.get_children(request).await?;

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

    pub async fn edges(self) -> ClientResult<Vec<Edge>> {
        let request = GetChildrenRequest {
            parent_id: Some(uuid_to_proto(self.parent_id)),
            edge_type: self.edge_type,
            limit: self.limit,
            offset: self.offset,
            transaction_id: self.transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client;
        let response = client.get_child_edges(request).await?;

        response
            .into_inner()
            .edges
            .into_iter()
            .map(proto_to_edge)
            .collect()
    }
}

pub struct ParentsQuery {
    client: RelationshipServiceClient<AuthChannel>,
    child_id: Uuid,
    edge_type: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
    transaction_id: Option<u64>,
}

impl ParentsQuery {
    fn new(client: RelationshipServiceClient<AuthChannel>, child_id: Uuid) -> Self {
        Self {
            client,
            child_id,
            edge_type: None,
            limit: None,
            offset: None,
            transaction_id: None,
        }
    }

    pub fn edge_type(mut self, edge_type: impl Into<String>) -> Self {
        self.edge_type = Some(edge_type.into());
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

    pub fn with_transaction(mut self, transaction_id: u64) -> Self {
        self.transaction_id = Some(transaction_id);
        self
    }

    pub async fn execute(self) -> ClientResult<EntityStream> {
        let request = GetParentsRequest {
            child_id: Some(uuid_to_proto(self.child_id)),
            edge_type: self.edge_type,
            limit: self.limit,
            offset: self.offset,
            transaction_id: self.transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client;
        let response = client.get_parents(request).await?;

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

    pub async fn edges(self) -> ClientResult<Vec<Edge>> {
        let request = GetParentsRequest {
            child_id: Some(uuid_to_proto(self.child_id)),
            edge_type: self.edge_type,
            limit: self.limit,
            offset: self.offset,
            transaction_id: self.transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client;
        let response = client.get_parent_edges(request).await?;

        response
            .into_inner()
            .edges
            .into_iter()
            .map(proto_to_edge)
            .collect()
    }
}

pub struct AncestorsQuery {
    client: RelationshipServiceClient<AuthChannel>,
    entity_id: Uuid,
    edge_type: Option<String>,
    max_depth: Option<u32>,
    transaction_id: Option<u64>,
}

impl AncestorsQuery {
    fn new(client: RelationshipServiceClient<AuthChannel>, entity_id: Uuid) -> Self {
        Self {
            client,
            entity_id,
            edge_type: None,
            max_depth: None,
            transaction_id: None,
        }
    }

    pub fn edge_type(mut self, edge_type: impl Into<String>) -> Self {
        self.edge_type = Some(edge_type.into());
        self
    }

    pub fn max_depth(mut self, depth: u32) -> Self {
        self.max_depth = Some(depth);
        self
    }

    pub fn with_transaction(mut self, transaction_id: u64) -> Self {
        self.transaction_id = Some(transaction_id);
        self
    }

    pub async fn execute(self) -> ClientResult<EntityStream> {
        let request = GetAncestorsRequest {
            entity_id: Some(uuid_to_proto(self.entity_id)),
            edge_type: self.edge_type,
            max_depth: self.max_depth,
            transaction_id: self.transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client;
        let response = client.get_ancestors(request).await?;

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
}

pub struct DescendantsQuery {
    client: RelationshipServiceClient<AuthChannel>,
    entity_id: Uuid,
    edge_type: Option<String>,
    max_depth: Option<u32>,
    transaction_id: Option<u64>,
}

impl DescendantsQuery {
    fn new(client: RelationshipServiceClient<AuthChannel>, entity_id: Uuid) -> Self {
        Self {
            client,
            entity_id,
            edge_type: None,
            max_depth: None,
            transaction_id: None,
        }
    }

    pub fn edge_type(mut self, edge_type: impl Into<String>) -> Self {
        self.edge_type = Some(edge_type.into());
        self
    }

    pub fn max_depth(mut self, depth: u32) -> Self {
        self.max_depth = Some(depth);
        self
    }

    pub fn with_transaction(mut self, transaction_id: u64) -> Self {
        self.transaction_id = Some(transaction_id);
        self
    }

    pub async fn execute(self) -> ClientResult<EntityStream> {
        let request = GetDescendantsRequest {
            entity_id: Some(uuid_to_proto(self.entity_id)),
            edge_type: self.edge_type,
            max_depth: self.max_depth,
            transaction_id: self.transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client;
        let response = client.get_descendants(request).await?;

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
}

fn proto_to_edge(proto: ProtoEdge) -> ClientResult<Edge> {
    let parent_id = proto.parent_id
        .as_ref()
        .ok_or_else(|| ClientError::Deserialization("Missing parent ID".to_string()))?;
    let child_id = proto.child_id
        .as_ref()
        .ok_or_else(|| ClientError::Deserialization("Missing child ID".to_string()))?;

    Ok(Edge {
        parent_id: proto_to_uuid(parent_id)?,
        child_id: proto_to_uuid(child_id)?,
        edge_type: proto.edge_type,
        metadata: proto.metadata.map(|s| struct_to_json(&s)).transpose()?,
        created_at: proto.created_at
            .map(|ts| timestamp_to_datetime(&ts))
            .unwrap_or_else(chrono::Utc::now),
    })
}

fn json_to_struct(value: &JsonValue) -> ClientResult<prost_types::Struct> {
    crate::operations::entity::json_to_struct(value)
}

fn struct_to_json(s: &prost_types::Struct) -> ClientResult<JsonValue> {
    crate::operations::entity::struct_to_json(s)
}

fn timestamp_to_datetime(ts: &prost_types::Timestamp) -> DateTime<chrono::Utc> {
    DateTime::from_timestamp(ts.seconds, ts.nanos as u32)
        .unwrap_or_else(chrono::Utc::now)
}
```

### Usage Example

```rust
use ecsdb_client::EcsDbClient;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = EcsDbClient::connect("http://localhost:9420").await?;

    let edge = client.relationship()
        .add_child(parent_id, child_id, "owns")
        .await?;

    let children = client.relationship()
        .children(parent_id)
        .edge_type("owns")
        .limit(10)
        .collect()
        .await?;

    let ancestors = client.relationship()
        .ancestors(entity_id)
        .max_depth(5)
        .collect()
        .await?;

    let edges = client.relationship()
        .children(parent_id)
        .edges()
        .await?;

    client.relationship()
        .remove_child(parent_id, child_id)
        .await?;

    Ok(())
}
```

### Implementation Notes
- Fluent builder pattern for all query types
- Streaming support for large result sets
- Edge type filtering for relationship categorization
- max_depth limits graph traversal
- edges() returns edge metadata, not just entities
- Transaction support on all operations

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/operations/relationship.rs` | Create | Relationship operations |
| `ecsdb-client/src/operations/mod.rs` | Modify | Export RelationshipOperations |

## Testing Requirements
- [ ] Unit tests for Edge conversion
- [ ] Integration tests for add/remove child
- [ ] Tests for children/parents queries
- [ ] Tests for ancestors/descendants
- [ ] Tests for edge type filtering
- [ ] Tests for depth limiting

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Graph traversal works correctly
- [ ] Edge metadata preserved
- [ ] Documentation added
- [ ] Code reviewed
