# TICKET-16-004: Query Client

## Metadata
- **Sprint:** 16
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-16-001, TICKET-16-002, TICKET-15-004
- **Blocks:** None

## Description
Implement the client-side query operations with streaming support. This includes the query() method that returns a Stream of entities, as well as query_count() and query_exists() for efficient count and existence checks.

## Acceptance Criteria
- [ ] query() returns Stream of entities
- [ ] Query filter builder API
- [ ] Projection support (component filtering)
- [ ] Ordering support
- [ ] Limit and offset support
- [ ] query_count() returns count efficiently
- [ ] query_exists() returns early on first match
- [ ] Transaction ID support

## Technical Details

### Data Structures

```rust
// src/operations/query.rs
use std::pin::Pin;
use futures::{Stream, StreamExt};
use serde_json::Value as JsonValue;

use ecsdb_proto::ecsdb::v1::{
    query_service_client::QueryServiceClient,
    QueryRequest, QueryCountRequest, QueryExistsRequest,
    OrderBy as ProtoOrderBy, TransactionId,
};
use crate::error::{ClientError, ClientResult};
use crate::operations::entity::{Entity, proto_to_entity};

type AuthChannel = tonic::service::interceptor::InterceptedService<
    tonic::transport::Channel,
    crate::client::AuthInterceptor,
>;

#[derive(Clone)]
pub struct QueryOperations {
    client: QueryServiceClient<AuthChannel>,
}

impl QueryOperations {
    pub(crate) fn new(client: QueryServiceClient<AuthChannel>) -> Self {
        Self { client }
    }

    pub fn filter(&self, filter: JsonValue) -> QueryBuilder {
        QueryBuilder::new(self.client.clone(), filter)
    }

    pub async fn all(&self) -> ClientResult<EntityStream> {
        self.filter(JsonValue::Object(serde_json::Map::new()))
            .execute()
            .await
    }

    pub async fn count_all(&self) -> ClientResult<u64> {
        self.filter(JsonValue::Object(serde_json::Map::new()))
            .count()
            .await
    }
}

pub type EntityStream = Pin<Box<dyn Stream<Item = ClientResult<Entity>> + Send>>;

pub struct QueryBuilder {
    client: QueryServiceClient<AuthChannel>,
    filter: JsonValue,
    projection: Vec<String>,
    order_by: Vec<OrderBy>,
    limit: Option<u32>,
    offset: Option<u32>,
    transaction_id: Option<u64>,
}

impl QueryBuilder {
    fn new(client: QueryServiceClient<AuthChannel>, filter: JsonValue) -> Self {
        Self {
            client,
            filter,
            projection: Vec::new(),
            order_by: Vec::new(),
            limit: None,
            offset: None,
            transaction_id: None,
        }
    }

    pub fn project(mut self, components: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.projection = components.into_iter().map(Into::into).collect();
        self
    }

    pub fn order_by(mut self, field: impl Into<String>, descending: bool) -> Self {
        self.order_by.push(OrderBy {
            field: field.into(),
            descending,
        });
        self
    }

    pub fn order_by_asc(self, field: impl Into<String>) -> Self {
        self.order_by(field, false)
    }

    pub fn order_by_desc(self, field: impl Into<String>) -> Self {
        self.order_by(field, true)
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
        let filter_str = serde_json::to_string(&self.filter)
            .map_err(|e| ClientError::Serialization(e.to_string()))?;

        let request = QueryRequest {
            filter: filter_str,
            projection: self.projection,
            order_by: self.order_by.into_iter().map(|o| o.into()).collect(),
            limit: self.limit,
            offset: self.offset,
            transaction_id: self.transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client.clone();
        let response = client.query(request).await?;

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

    pub async fn count(self) -> ClientResult<u64> {
        let filter_str = serde_json::to_string(&self.filter)
            .map_err(|e| ClientError::Serialization(e.to_string()))?;

        let request = QueryCountRequest {
            filter: filter_str,
            transaction_id: self.transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client;
        let response = client.query_count(request).await?;

        Ok(response.into_inner().count)
    }

    pub async fn exists(self) -> ClientResult<bool> {
        let filter_str = serde_json::to_string(&self.filter)
            .map_err(|e| ClientError::Serialization(e.to_string()))?;

        let request = QueryExistsRequest {
            filter: filter_str,
            transaction_id: self.transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client;
        let response = client.query_exists(request).await?;

        Ok(response.into_inner().exists)
    }
}

#[derive(Debug, Clone)]
pub struct OrderBy {
    pub field: String,
    pub descending: bool,
}

impl From<OrderBy> for ProtoOrderBy {
    fn from(o: OrderBy) -> Self {
        ProtoOrderBy {
            field: o.field,
            descending: o.descending,
        }
    }
}

pub struct Filter;

impl Filter {
    pub fn eq(field: &str, value: impl Into<JsonValue>) -> JsonValue {
        serde_json::json!({ field: { "$eq": value.into() } })
    }

    pub fn ne(field: &str, value: impl Into<JsonValue>) -> JsonValue {
        serde_json::json!({ field: { "$ne": value.into() } })
    }

    pub fn gt(field: &str, value: impl Into<JsonValue>) -> JsonValue {
        serde_json::json!({ field: { "$gt": value.into() } })
    }

    pub fn gte(field: &str, value: impl Into<JsonValue>) -> JsonValue {
        serde_json::json!({ field: { "$gte": value.into() } })
    }

    pub fn lt(field: &str, value: impl Into<JsonValue>) -> JsonValue {
        serde_json::json!({ field: { "$lt": value.into() } })
    }

    pub fn lte(field: &str, value: impl Into<JsonValue>) -> JsonValue {
        serde_json::json!({ field: { "$lte": value.into() } })
    }

    pub fn in_list(field: &str, values: Vec<JsonValue>) -> JsonValue {
        serde_json::json!({ field: { "$in": values } })
    }

    pub fn not_in(field: &str, values: Vec<JsonValue>) -> JsonValue {
        serde_json::json!({ field: { "$nin": values } })
    }

    pub fn exists(field: &str) -> JsonValue {
        serde_json::json!({ field: { "$exists": true } })
    }

    pub fn not_exists(field: &str) -> JsonValue {
        serde_json::json!({ field: { "$exists": false } })
    }

    pub fn and(filters: Vec<JsonValue>) -> JsonValue {
        serde_json::json!({ "$and": filters })
    }

    pub fn or(filters: Vec<JsonValue>) -> JsonValue {
        serde_json::json!({ "$or": filters })
    }

    pub fn not(filter: JsonValue) -> JsonValue {
        serde_json::json!({ "$not": filter })
    }

    pub fn component(name: &str, filter: JsonValue) -> JsonValue {
        serde_json::json!({ name: filter })
    }
}
```

### Usage Example

```rust
use ecsdb_client::{EcsDbClient, Filter};
use futures::StreamExt;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = EcsDbClient::connect("http://localhost:9420").await?;

    let filter = Filter::component("Health", Filter::gt("current", 50));
    let mut stream = client.query()
        .filter(filter)
        .project(["Health", "Position"])
        .order_by_desc("Health.current")
        .limit(100)
        .execute()
        .await?;

    while let Some(result) = stream.next().await {
        let entity = result?;
        println!("Entity {}: {:?}", entity.id, entity.state);
    }

    let filter = Filter::and(vec![
        Filter::component("Player", Filter::exists("name")),
        Filter::component("Health", Filter::gte("current", 1)),
    ]);
    let count = client.query()
        .filter(filter.clone())
        .count()
        .await?;
    println!("Active players: {}", count);

    let exists = client.query()
        .filter(filter)
        .exists()
        .await?;
    println!("Any active players: {}", exists);

    let entities = client.query()
        .filter(Filter::component("Enemy", Filter::eq("type", "boss")))
        .collect()
        .await?;
    println!("Found {} bosses", entities.len());

    Ok(())
}
```

### Implementation Notes
- QueryBuilder provides fluent API for building queries
- Stream is properly pinned and async
- Filter helper provides type-safe filter construction
- collect() and first() convenience methods
- count() and exists() don't transfer entity data
- Projection reduces data transfer for partial queries

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/operations/query.rs` | Create | Query operations |
| `ecsdb-client/src/operations/mod.rs` | Modify | Export QueryOperations |
| `ecsdb-client/src/lib.rs` | Modify | Export Filter helper |

## Testing Requirements
- [ ] Unit tests for Filter builder
- [ ] Unit tests for QueryBuilder
- [ ] Integration tests for streaming
- [ ] Tests for projection
- [ ] Tests for ordering
- [ ] Tests for pagination
- [ ] Tests for count/exists

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Streaming works correctly
- [ ] Query builder is ergonomic
- [ ] Documentation added
- [ ] Code reviewed
