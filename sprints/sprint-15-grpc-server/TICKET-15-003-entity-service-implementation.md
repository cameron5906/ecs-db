# TICKET-15-003: Entity Service Implementation

## Metadata
- **Sprint:** 15
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-15-001, TICKET-15-002, TICKET-10-001
- **Blocks:** TICKET-16-003

## Description
Implement the EntityService gRPC service that handles all entity CRUD operations: GetEntity, CreateEntity, UpdateEntity, PatchEntity, and DeleteEntity. This service translates gRPC requests into storage operations and handles transaction context when provided.

## Acceptance Criteria
- [ ] GetEntity retrieves entity by ID
- [ ] GetEntity supports transaction context
- [ ] CreateEntity creates new entity with generated UUID v7
- [ ] CreateEntity validates state against registered schemas
- [ ] UpdateEntity replaces entire entity state
- [ ] PatchEntity merges partial updates
- [ ] DeleteEntity removes entity
- [ ] All operations check unique constraints
- [ ] Proper error responses for not found, validation failures
- [ ] Transaction support on all operations

## Technical Details

### Data Structures

```rust
// src/services/entity.rs
use std::sync::Arc;
use tonic::{Request, Response, Status};
use uuid::Uuid;
use chrono::Utc;

use ecsdb_proto::ecsdb::v1::{
    entity_service_server::EntityService,
    Entity, EntityId, GetEntityRequest, CreateEntityRequest,
    UpdateEntityRequest, PatchEntityRequest, DeleteEntityRequest,
};
use crate::server::ServerState;
use crate::error::{ServerError, ServerResult};

pub struct EntityServiceImpl {
    state: Arc<ServerState>,
}

impl EntityServiceImpl {
    pub fn new(state: Arc<ServerState>) -> Self {
        Self { state }
    }

    fn parse_entity_id(id: &EntityId) -> ServerResult<Uuid> {
        Uuid::from_slice(&id.value)
            .map_err(|_| ServerError::ValidationFailed("Invalid entity ID".to_string()))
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

    async fn validate_entity_state(
        &self,
        state: &serde_json::Value,
    ) -> ServerResult<()> {
        for (component_name, component_data) in state.as_object()
            .ok_or_else(|| ServerError::ValidationFailed("State must be an object".to_string()))?
        {
            if let Some(schema) = self.state.schema_registry.get_latest(component_name).await? {
                schema.validate(component_data)
                    .map_err(|e| ServerError::ValidationFailed(
                        format!("Component '{}' validation failed: {}", component_name, e)
                    ))?;
            }
        }
        Ok(())
    }

    async fn check_unique_constraints(
        &self,
        state: &serde_json::Value,
        exclude_id: Option<Uuid>,
    ) -> ServerResult<()> {
        let constraints = self.state.constraint_manager.get_all().await?;

        for constraint in constraints {
            if let Some(component_data) = state.get(&constraint.component_name) {
                let values: Vec<serde_json::Value> = constraint
                    .field_paths
                    .iter()
                    .filter_map(|path| get_json_path(component_data, path))
                    .collect();

                if !values.is_empty() {
                    let existing = self.state.constraint_manager
                        .find_by_values(&constraint.name, &values)
                        .await?;

                    if let Some(existing_id) = existing {
                        if exclude_id != Some(existing_id) {
                            return Err(ServerError::ConstraintViolation(
                                format!("Unique constraint '{}' violated", constraint.name)
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[tonic::async_trait]
impl EntityService for EntityServiceImpl {
    async fn get_entity(
        &self,
        request: Request<GetEntityRequest>,
    ) -> Result<Response<Entity>, Status> {
        let req = request.into_inner();

        let entity_id = req.id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Entity ID required"))?;

        let id = Self::parse_entity_id(entity_id)?;
        let _txn_ctx = self.get_transaction_context(req.transaction_id.as_ref()).await?;

        let entity = self.state.storage
            .get_entity(id)
            .await
            .map_err(ServerError::from)?
            .ok_or_else(|| ServerError::EntityNotFound(id.to_string()))?;

        Ok(Response::new(Self::entity_to_proto(&entity)))
    }

    async fn create_entity(
        &self,
        request: Request<CreateEntityRequest>,
    ) -> Result<Response<Entity>, Status> {
        let req = request.into_inner();

        let state = req.state
            .ok_or_else(|| Status::invalid_argument("State required"))?;
        let state_json = struct_to_json(&state);

        self.validate_entity_state(&state_json).await?;
        self.check_unique_constraints(&state_json, None).await?;

        let txn_ctx = self.get_transaction_context(req.transaction_id.as_ref()).await?;

        let id = Uuid::now_v7();
        let owner_id = req.owner_id
            .as_ref()
            .map(Self::parse_entity_id)
            .transpose()?;

        let now = Utc::now();
        let entity = ecsdb_core::Entity {
            id,
            state: state_json,
            owner_id,
            created_at: now,
            updated_at: now,
        };

        match txn_ctx {
            Some(ctx) => {
                self.state.storage
                    .create_entity_in_transaction(&entity, &ctx)
                    .await
                    .map_err(ServerError::from)?;
            }
            None => {
                self.state.storage
                    .create_entity(&entity)
                    .await
                    .map_err(ServerError::from)?;
            }
        }

        self.state.constraint_manager
            .index_entity(&entity)
            .await
            .map_err(ServerError::from)?;

        Ok(Response::new(Self::entity_to_proto(&entity)))
    }

    async fn update_entity(
        &self,
        request: Request<UpdateEntityRequest>,
    ) -> Result<Response<Entity>, Status> {
        let req = request.into_inner();

        let entity_id = req.id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Entity ID required"))?;
        let id = Self::parse_entity_id(entity_id)?;

        let state = req.state
            .ok_or_else(|| Status::invalid_argument("State required"))?;
        let state_json = struct_to_json(&state);

        self.validate_entity_state(&state_json).await?;
        self.check_unique_constraints(&state_json, Some(id)).await?;

        let txn_ctx = self.get_transaction_context(req.transaction_id.as_ref()).await?;

        let mut entity = self.state.storage
            .get_entity(id)
            .await
            .map_err(ServerError::from)?
            .ok_or_else(|| ServerError::EntityNotFound(id.to_string()))?;

        entity.state = state_json;
        entity.updated_at = Utc::now();

        match txn_ctx {
            Some(ctx) => {
                self.state.storage
                    .update_entity_in_transaction(&entity, &ctx)
                    .await
                    .map_err(ServerError::from)?;
            }
            None => {
                self.state.storage
                    .update_entity(&entity)
                    .await
                    .map_err(ServerError::from)?;
            }
        }

        self.state.constraint_manager
            .reindex_entity(&entity)
            .await
            .map_err(ServerError::from)?;

        Ok(Response::new(Self::entity_to_proto(&entity)))
    }

    async fn patch_entity(
        &self,
        request: Request<PatchEntityRequest>,
    ) -> Result<Response<Entity>, Status> {
        let req = request.into_inner();

        let entity_id = req.id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Entity ID required"))?;
        let id = Self::parse_entity_id(entity_id)?;

        let patch = req.patch
            .ok_or_else(|| Status::invalid_argument("Patch required"))?;
        let patch_json = struct_to_json(&patch);

        let txn_ctx = self.get_transaction_context(req.transaction_id.as_ref()).await?;

        let mut entity = self.state.storage
            .get_entity(id)
            .await
            .map_err(ServerError::from)?
            .ok_or_else(|| ServerError::EntityNotFound(id.to_string()))?;

        merge_json(&mut entity.state, &patch_json);
        entity.updated_at = Utc::now();

        self.validate_entity_state(&entity.state).await?;
        self.check_unique_constraints(&entity.state, Some(id)).await?;

        match txn_ctx {
            Some(ctx) => {
                self.state.storage
                    .update_entity_in_transaction(&entity, &ctx)
                    .await
                    .map_err(ServerError::from)?;
            }
            None => {
                self.state.storage
                    .update_entity(&entity)
                    .await
                    .map_err(ServerError::from)?;
            }
        }

        self.state.constraint_manager
            .reindex_entity(&entity)
            .await
            .map_err(ServerError::from)?;

        Ok(Response::new(Self::entity_to_proto(&entity)))
    }

    async fn delete_entity(
        &self,
        request: Request<DeleteEntityRequest>,
    ) -> Result<Response<()>, Status> {
        let req = request.into_inner();

        let entity_id = req.id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Entity ID required"))?;
        let id = Self::parse_entity_id(entity_id)?;

        let txn_ctx = self.get_transaction_context(req.transaction_id.as_ref()).await?;

        let entity = self.state.storage
            .get_entity(id)
            .await
            .map_err(ServerError::from)?
            .ok_or_else(|| ServerError::EntityNotFound(id.to_string()))?;

        self.state.constraint_manager
            .unindex_entity(&entity)
            .await
            .map_err(ServerError::from)?;

        match txn_ctx {
            Some(ctx) => {
                self.state.storage
                    .delete_entity_in_transaction(id, &ctx)
                    .await
                    .map_err(ServerError::from)?;
            }
            None => {
                self.state.storage
                    .delete_entity(id)
                    .await
                    .map_err(ServerError::from)?;
            }
        }

        Ok(Response::new(()))
    }
}

// Helper functions
fn json_to_struct(value: &serde_json::Value) -> prost_types::Struct {
    // Convert serde_json::Value to prost_types::Struct
    serde_json::from_value(serde_json::to_value(value).unwrap()).unwrap()
}

fn struct_to_json(s: &prost_types::Struct) -> serde_json::Value {
    // Convert prost_types::Struct to serde_json::Value
    serde_json::to_value(s).unwrap()
}

fn datetime_to_timestamp(dt: chrono::DateTime<Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: dt.timestamp(),
        nanos: dt.timestamp_subsec_nanos() as i32,
    }
}

fn merge_json(base: &mut serde_json::Value, patch: &serde_json::Value) {
    match (base, patch) {
        (serde_json::Value::Object(base_map), serde_json::Value::Object(patch_map)) => {
            for (key, value) in patch_map {
                if value.is_null() {
                    base_map.remove(key);
                } else if let Some(base_value) = base_map.get_mut(key) {
                    merge_json(base_value, value);
                } else {
                    base_map.insert(key.clone(), value.clone());
                }
            }
        }
        (base, patch) => {
            *base = patch.clone();
        }
    }
}

fn get_json_path(value: &serde_json::Value, path: &str) -> Option<serde_json::Value> {
    let parts: Vec<&str> = path.split('.').collect();
    let mut current = value;

    for part in parts {
        current = current.get(part)?;
    }

    Some(current.clone())
}
```

### Implementation Notes
- UUID v7 is used for entity IDs to ensure time-ordering
- Schema validation runs before any create/update operation
- Unique constraint checking runs after validation
- PatchEntity uses RFC 7396 JSON Merge Patch semantics
- Transaction context is retrieved and validated for each operation
- Constraint indexing happens after successful storage write
- All protobuf conversions handle optional fields properly

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/services/entity.rs` | Create | EntityService implementation |
| `ecsdb-server/src/services/mod.rs` | Modify | Export EntityServiceImpl |

## Testing Requirements
- [ ] Unit tests for entity ID parsing
- [ ] Unit tests for JSON merge patch
- [ ] Integration tests for CRUD operations
- [ ] Tests for schema validation failures
- [ ] Tests for constraint violations
- [ ] Tests for transaction support
- [ ] Tests for not found errors

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] All CRUD operations work correctly
- [ ] Error handling is comprehensive
- [ ] Documentation added
- [ ] Code reviewed
