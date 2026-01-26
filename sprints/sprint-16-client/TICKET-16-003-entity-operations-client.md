# TICKET-16-003: Entity Operations Client

## Metadata
- **Sprint:** 16
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-16-001, TICKET-16-002, TICKET-15-003
- **Blocks:** None

## Description
Implement the client-side entity operations for CRUD (Create, Read, Update, Delete) operations on entities. This includes type-safe wrappers around the gRPC EntityService with ergonomic Rust APIs.

## Acceptance Criteria
- [ ] get_entity() retrieves entity by ID
- [ ] create_entity() creates new entity
- [ ] update_entity() replaces entity state
- [ ] patch_entity() partially updates entity
- [ ] delete_entity() removes entity
- [ ] Transaction ID support on all operations
- [ ] Proper error mapping
- [ ] Type conversion to/from protobuf

## Technical Details

### Data Structures

```rust
// src/operations/entity.rs
use uuid::Uuid;
use chrono::{DateTime, Utc};
use serde_json::Value as JsonValue;

use ecsdb_proto::ecsdb::v1::{
    entity_service_client::EntityServiceClient,
    Entity as ProtoEntity, EntityId as ProtoEntityId,
    GetEntityRequest, CreateEntityRequest, UpdateEntityRequest,
    PatchEntityRequest, DeleteEntityRequest, TransactionId,
};
use crate::error::{ClientError, ClientResult};

type AuthChannel = tonic::service::interceptor::InterceptedService<
    tonic::transport::Channel,
    crate::client::AuthInterceptor,
>;

#[derive(Clone)]
pub struct EntityOperations {
    client: EntityServiceClient<AuthChannel>,
}

impl EntityOperations {
    pub(crate) fn new(client: EntityServiceClient<AuthChannel>) -> Self {
        Self { client }
    }

    pub async fn get(&self, id: Uuid) -> ClientResult<Entity> {
        self.get_with_transaction(id, None).await
    }

    pub async fn get_with_transaction(
        &self,
        id: Uuid,
        transaction_id: Option<u64>,
    ) -> ClientResult<Entity> {
        let request = GetEntityRequest {
            id: Some(uuid_to_proto(id)),
            transaction_id: transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client.clone();
        let response = client.get_entity(request).await?;

        proto_to_entity(response.into_inner())
    }

    pub async fn create(&self, state: JsonValue) -> ClientResult<Entity> {
        self.create_with_options(state, None, None).await
    }

    pub async fn create_with_owner(
        &self,
        state: JsonValue,
        owner_id: Uuid,
    ) -> ClientResult<Entity> {
        self.create_with_options(state, Some(owner_id), None).await
    }

    pub async fn create_with_options(
        &self,
        state: JsonValue,
        owner_id: Option<Uuid>,
        transaction_id: Option<u64>,
    ) -> ClientResult<Entity> {
        let request = CreateEntityRequest {
            state: Some(json_to_struct(&state)?),
            owner_id: owner_id.map(uuid_to_proto),
            transaction_id: transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client.clone();
        let response = client.create_entity(request).await?;

        proto_to_entity(response.into_inner())
    }

    pub async fn update(&self, id: Uuid, state: JsonValue) -> ClientResult<Entity> {
        self.update_with_transaction(id, state, None).await
    }

    pub async fn update_with_transaction(
        &self,
        id: Uuid,
        state: JsonValue,
        transaction_id: Option<u64>,
    ) -> ClientResult<Entity> {
        let request = UpdateEntityRequest {
            id: Some(uuid_to_proto(id)),
            state: Some(json_to_struct(&state)?),
            transaction_id: transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client.clone();
        let response = client.update_entity(request).await?;

        proto_to_entity(response.into_inner())
    }

    pub async fn patch(&self, id: Uuid, patch: JsonValue) -> ClientResult<Entity> {
        self.patch_with_transaction(id, patch, None).await
    }

    pub async fn patch_with_transaction(
        &self,
        id: Uuid,
        patch: JsonValue,
        transaction_id: Option<u64>,
    ) -> ClientResult<Entity> {
        let request = PatchEntityRequest {
            id: Some(uuid_to_proto(id)),
            patch: Some(json_to_struct(&patch)?),
            transaction_id: transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client.clone();
        let response = client.patch_entity(request).await?;

        proto_to_entity(response.into_inner())
    }

    pub async fn delete(&self, id: Uuid) -> ClientResult<()> {
        self.delete_with_transaction(id, None).await
    }

    pub async fn delete_with_transaction(
        &self,
        id: Uuid,
        transaction_id: Option<u64>,
    ) -> ClientResult<()> {
        let request = DeleteEntityRequest {
            id: Some(uuid_to_proto(id)),
            transaction_id: transaction_id.map(|id| TransactionId { value: id }),
        };

        let mut client = self.client.clone();
        client.delete_entity(request).await?;

        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct Entity {
    pub id: Uuid,
    pub state: JsonValue,
    pub owner_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Entity {
    pub fn get_component<T: serde::de::DeserializeOwned>(
        &self,
        name: &str,
    ) -> Option<T> {
        self.state
            .get(name)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
    }

    pub fn has_component(&self, name: &str) -> bool {
        self.state.get(name).is_some()
    }

    pub fn component_names(&self) -> Vec<String> {
        self.state
            .as_object()
            .map(|obj| obj.keys().cloned().collect())
            .unwrap_or_default()
    }
}

fn uuid_to_proto(id: Uuid) -> ProtoEntityId {
    ProtoEntityId {
        value: id.as_bytes().to_vec(),
    }
}

fn proto_to_uuid(proto: &ProtoEntityId) -> ClientResult<Uuid> {
    Uuid::from_slice(&proto.value)
        .map_err(|_| ClientError::Deserialization("Invalid entity ID".to_string()))
}

fn proto_to_entity(proto: ProtoEntity) -> ClientResult<Entity> {
    let id = proto.id
        .as_ref()
        .ok_or_else(|| ClientError::Deserialization("Missing entity ID".to_string()))?;
    let id = proto_to_uuid(id)?;

    let state = proto.state
        .map(|s| struct_to_json(&s))
        .transpose()?
        .unwrap_or(JsonValue::Object(serde_json::Map::new()));

    let owner_id = proto.owner_id
        .as_ref()
        .map(proto_to_uuid)
        .transpose()?;

    let created_at = proto.created_at
        .map(|ts| timestamp_to_datetime(&ts))
        .unwrap_or_else(Utc::now);

    let updated_at = proto.updated_at
        .map(|ts| timestamp_to_datetime(&ts))
        .unwrap_or_else(Utc::now);

    Ok(Entity {
        id,
        state,
        owner_id,
        created_at,
        updated_at,
    })
}

fn json_to_struct(value: &JsonValue) -> ClientResult<prost_types::Struct> {
    let map = value.as_object()
        .ok_or_else(|| ClientError::Serialization("State must be an object".to_string()))?;

    let fields = map
        .iter()
        .map(|(k, v)| (k.clone(), json_to_proto_value(v)))
        .collect();

    Ok(prost_types::Struct { fields })
}

fn json_to_proto_value(value: &JsonValue) -> prost_types::Value {
    use prost_types::value::Kind;

    let kind = match value {
        JsonValue::Null => Kind::NullValue(0),
        JsonValue::Bool(b) => Kind::BoolValue(*b),
        JsonValue::Number(n) => Kind::NumberValue(n.as_f64().unwrap_or(0.0)),
        JsonValue::String(s) => Kind::StringValue(s.clone()),
        JsonValue::Array(arr) => {
            let values = arr.iter().map(json_to_proto_value).collect();
            Kind::ListValue(prost_types::ListValue { values })
        }
        JsonValue::Object(obj) => {
            let fields = obj.iter()
                .map(|(k, v)| (k.clone(), json_to_proto_value(v)))
                .collect();
            Kind::StructValue(prost_types::Struct { fields })
        }
    };

    prost_types::Value { kind: Some(kind) }
}

fn struct_to_json(s: &prost_types::Struct) -> ClientResult<JsonValue> {
    let mut map = serde_json::Map::new();
    for (key, value) in &s.fields {
        map.insert(key.clone(), proto_value_to_json(value)?);
    }
    Ok(JsonValue::Object(map))
}

fn proto_value_to_json(value: &prost_types::Value) -> ClientResult<JsonValue> {
    use prost_types::value::Kind;

    match &value.kind {
        None => Ok(JsonValue::Null),
        Some(Kind::NullValue(_)) => Ok(JsonValue::Null),
        Some(Kind::BoolValue(b)) => Ok(JsonValue::Bool(*b)),
        Some(Kind::NumberValue(n)) => {
            Ok(serde_json::Number::from_f64(*n)
                .map(JsonValue::Number)
                .unwrap_or(JsonValue::Null))
        }
        Some(Kind::StringValue(s)) => Ok(JsonValue::String(s.clone())),
        Some(Kind::ListValue(list)) => {
            let arr: Result<Vec<_>, _> = list.values
                .iter()
                .map(proto_value_to_json)
                .collect();
            Ok(JsonValue::Array(arr?))
        }
        Some(Kind::StructValue(s)) => struct_to_json(s),
    }
}

fn timestamp_to_datetime(ts: &prost_types::Timestamp) -> DateTime<Utc> {
    DateTime::from_timestamp(ts.seconds, ts.nanos as u32)
        .unwrap_or_else(Utc::now)
}
```

### Usage Example

```rust
use ecsdb_client::EcsDbClient;
use serde_json::json;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = EcsDbClient::connect("http://localhost:9420").await?;

    let entity = client.entity().create(json!({
        "Position": {"x": 10.0, "y": 20.0, "z": 30.0},
        "Health": {"current": 100, "max": 100}
    })).await?;

    println!("Created entity: {}", entity.id);

    let entity = client.entity().get(entity.id).await?;
    println!("Position: {:?}", entity.get_component::<Position>("Position"));

    let entity = client.entity().patch(entity.id, json!({
        "Health": {"current": 80}
    })).await?;

    client.entity().delete(entity.id).await?;

    Ok(())
}

#[derive(serde::Deserialize, Debug)]
struct Position {
    x: f64,
    y: f64,
    z: f64,
}
```

### Implementation Notes
- Entity struct provides typed access to components
- JSON values converted to/from protobuf Struct
- UUID bytes stored directly in protobuf for efficiency
- Timestamp conversion handles edge cases
- All operations support optional transaction ID
- Error mapping provides meaningful client errors

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/operations/entity.rs` | Create | Entity operations |
| `ecsdb-client/src/operations/mod.rs` | Modify | Export EntityOperations |

## Testing Requirements
- [ ] Unit tests for UUID conversion
- [ ] Unit tests for JSON/protobuf conversion
- [ ] Unit tests for Entity helper methods
- [ ] Integration tests for CRUD operations
- [ ] Tests for transaction support
- [ ] Tests for error handling

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] All CRUD operations work
- [ ] Type conversion is correct
- [ ] Documentation added
- [ ] Code reviewed
