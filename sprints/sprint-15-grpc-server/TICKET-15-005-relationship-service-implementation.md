# TICKET-15-005: Relationship Service Implementation

## Metadata
- **Sprint:** 15
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-15-001, TICKET-15-002, TICKET-13-001
- **Blocks:** TICKET-16-005

## Description
Implement the RelationshipService gRPC service for managing parent-child relationships between entities. This includes adding/removing edges, retrieving children/parents, and traversing the relationship graph (ancestors/descendants).

## Acceptance Criteria
- [ ] AddChild creates parent-child edge
- [ ] AddChild supports edge metadata
- [ ] RemoveChild removes specific or all edges
- [ ] GetChildren streams child entities
- [ ] GetParents streams parent entities
- [ ] GetChildEdges returns edge details
- [ ] GetParentEdges returns edge details
- [ ] GetAncestors traverses up with depth limit
- [ ] GetDescendants traverses down with depth limit
- [ ] All operations support transaction context
- [ ] Cycle detection prevents circular relationships

## Technical Details

### Data Structures

```rust
// src/services/relationship.rs
use std::collections::HashSet;
use std::pin::Pin;
use std::sync::Arc;
use futures::Stream;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};
use uuid::Uuid;
use chrono::Utc;

use ecsdb_proto::ecsdb::v1::{
    relationship_service_server::RelationshipService,
    Entity, Edge, EntityId, EdgesResponse,
    AddChildRequest, RemoveChildRequest,
    GetChildrenRequest, GetParentsRequest,
    GetAncestorsRequest, GetDescendantsRequest,
};
use crate::server::ServerState;
use crate::error::{ServerError, ServerResult};

pub struct RelationshipServiceImpl {
    state: Arc<ServerState>,
}

impl RelationshipServiceImpl {
    pub fn new(state: Arc<ServerState>) -> Self {
        Self { state }
    }

    fn parse_entity_id(id: &EntityId) -> ServerResult<Uuid> {
        Uuid::from_slice(&id.value)
            .map_err(|_| ServerError::ValidationFailed("Invalid entity ID".to_string()))
    }

    fn edge_to_proto(edge: &ecsdb_core::Edge) -> Edge {
        Edge {
            parent_id: Some(EntityId {
                value: edge.parent_id.as_bytes().to_vec(),
            }),
            child_id: Some(EntityId {
                value: edge.child_id.as_bytes().to_vec(),
            }),
            edge_type: edge.edge_type.clone(),
            metadata: edge.metadata.as_ref().map(|m| json_to_struct(m)),
            created_at: Some(datetime_to_timestamp(edge.created_at)),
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
            created_at: Some(datetime_to_timestamp(entity.created_at)),
            updated_at: Some(datetime_to_timestamp(entity.updated_at)),
        }
    }

    async fn check_cycle(
        &self,
        parent_id: Uuid,
        child_id: Uuid,
        edge_type: &str,
    ) -> ServerResult<()> {
        let ancestors = self.state.storage
            .get_ancestors(parent_id, Some(edge_type.to_string()), None)
            .await
            .map_err(ServerError::from)?;

        if ancestors.iter().any(|a| a.id == child_id) {
            return Err(ServerError::ValidationFailed(
                format!("Adding edge would create cycle: {} -> {}", child_id, parent_id)
            ));
        }

        Ok(())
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
impl RelationshipService for RelationshipServiceImpl {
    type GetChildrenStream = EntityStream;
    type GetParentsStream = EntityStream;
    type GetAncestorsStream = EntityStream;
    type GetDescendantsStream = EntityStream;

    async fn add_child(
        &self,
        request: Request<AddChildRequest>,
    ) -> Result<Response<Edge>, Status> {
        let req = request.into_inner();

        let parent_id = req.parent_id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Parent ID required"))?;
        let parent_uuid = Self::parse_entity_id(parent_id)?;

        let child_id = req.child_id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Child ID required"))?;
        let child_uuid = Self::parse_entity_id(child_id)?;

        if parent_uuid == child_uuid {
            return Err(Status::invalid_argument("Entity cannot be its own child"));
        }

        self.state.storage
            .get_entity(parent_uuid)
            .await
            .map_err(ServerError::from)?
            .ok_or_else(|| ServerError::EntityNotFound(parent_uuid.to_string()))?;

        self.state.storage
            .get_entity(child_uuid)
            .await
            .map_err(ServerError::from)?
            .ok_or_else(|| ServerError::EntityNotFound(child_uuid.to_string()))?;

        self.check_cycle(parent_uuid, child_uuid, &req.edge_type).await?;

        let metadata = req.metadata.map(|m| struct_to_json(&m));

        let edge = ecsdb_core::Edge {
            parent_id: parent_uuid,
            child_id: child_uuid,
            edge_type: req.edge_type.clone(),
            metadata,
            created_at: Utc::now(),
        };

        let txn_ctx = self.get_transaction_context(req.transaction_id.as_ref()).await?;

        match txn_ctx {
            Some(ctx) => {
                self.state.storage
                    .add_edge_in_transaction(&edge, &ctx)
                    .await
                    .map_err(ServerError::from)?;
            }
            None => {
                self.state.storage
                    .add_edge(&edge)
                    .await
                    .map_err(ServerError::from)?;
            }
        }

        Ok(Response::new(Self::edge_to_proto(&edge)))
    }

    async fn remove_child(
        &self,
        request: Request<RemoveChildRequest>,
    ) -> Result<Response<()>, Status> {
        let req = request.into_inner();

        let parent_id = req.parent_id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Parent ID required"))?;
        let parent_uuid = Self::parse_entity_id(parent_id)?;

        let child_id = req.child_id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Child ID required"))?;
        let child_uuid = Self::parse_entity_id(child_id)?;

        let txn_ctx = self.get_transaction_context(req.transaction_id.as_ref()).await?;

        match txn_ctx {
            Some(ctx) => {
                self.state.storage
                    .remove_edge_in_transaction(
                        parent_uuid,
                        child_uuid,
                        req.edge_type.as_deref(),
                        &ctx,
                    )
                    .await
                    .map_err(ServerError::from)?;
            }
            None => {
                self.state.storage
                    .remove_edge(parent_uuid, child_uuid, req.edge_type.as_deref())
                    .await
                    .map_err(ServerError::from)?;
            }
        }

        Ok(Response::new(()))
    }

    async fn get_children(
        &self,
        request: Request<GetChildrenRequest>,
    ) -> Result<Response<Self::GetChildrenStream>, Status> {
        let req = request.into_inner();

        let parent_id = req.parent_id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Parent ID required"))?;
        let parent_uuid = Self::parse_entity_id(parent_id)?;

        let (tx, rx) = mpsc::channel(32);
        let state = Arc::clone(&self.state);
        let edge_type = req.edge_type.clone();
        let limit = req.limit.map(|l| l as usize);
        let offset = req.offset.map(|o| o as usize).unwrap_or(0);

        tokio::spawn(async move {
            let result = stream_children(
                &state,
                parent_uuid,
                edge_type,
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

    async fn get_parents(
        &self,
        request: Request<GetParentsRequest>,
    ) -> Result<Response<Self::GetParentsStream>, Status> {
        let req = request.into_inner();

        let child_id = req.child_id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Child ID required"))?;
        let child_uuid = Self::parse_entity_id(child_id)?;

        let (tx, rx) = mpsc::channel(32);
        let state = Arc::clone(&self.state);
        let edge_type = req.edge_type.clone();
        let limit = req.limit.map(|l| l as usize);
        let offset = req.offset.map(|o| o as usize).unwrap_or(0);

        tokio::spawn(async move {
            let result = stream_parents(
                &state,
                child_uuid,
                edge_type,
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

    async fn get_child_edges(
        &self,
        request: Request<GetChildrenRequest>,
    ) -> Result<Response<EdgesResponse>, Status> {
        let req = request.into_inner();

        let parent_id = req.parent_id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Parent ID required"))?;
        let parent_uuid = Self::parse_entity_id(parent_id)?;

        let edges = self.state.storage
            .get_child_edges(parent_uuid, req.edge_type.clone())
            .await
            .map_err(ServerError::from)?;

        let limit = req.limit.map(|l| l as usize).unwrap_or(usize::MAX);
        let offset = req.offset.map(|o| o as usize).unwrap_or(0);

        let proto_edges: Vec<Edge> = edges
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|e| Self::edge_to_proto(&e))
            .collect();

        Ok(Response::new(EdgesResponse { edges: proto_edges }))
    }

    async fn get_parent_edges(
        &self,
        request: Request<GetParentsRequest>,
    ) -> Result<Response<EdgesResponse>, Status> {
        let req = request.into_inner();

        let child_id = req.child_id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Child ID required"))?;
        let child_uuid = Self::parse_entity_id(child_id)?;

        let edges = self.state.storage
            .get_parent_edges(child_uuid, req.edge_type.clone())
            .await
            .map_err(ServerError::from)?;

        let limit = req.limit.map(|l| l as usize).unwrap_or(usize::MAX);
        let offset = req.offset.map(|o| o as usize).unwrap_or(0);

        let proto_edges: Vec<Edge> = edges
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|e| Self::edge_to_proto(&e))
            .collect();

        Ok(Response::new(EdgesResponse { edges: proto_edges }))
    }

    async fn get_ancestors(
        &self,
        request: Request<GetAncestorsRequest>,
    ) -> Result<Response<Self::GetAncestorsStream>, Status> {
        let req = request.into_inner();

        let entity_id = req.entity_id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Entity ID required"))?;
        let entity_uuid = Self::parse_entity_id(entity_id)?;

        let (tx, rx) = mpsc::channel(32);
        let state = Arc::clone(&self.state);
        let edge_type = req.edge_type.clone();
        let max_depth = req.max_depth.map(|d| d as usize);

        tokio::spawn(async move {
            let result = stream_ancestors(
                &state,
                entity_uuid,
                edge_type,
                max_depth,
                tx.clone(),
            ).await;

            if let Err(e) = result {
                let _ = tx.send(Err(Status::internal(e.to_string()))).await;
            }
        });

        let stream = ReceiverStream::new(rx);
        Ok(Response::new(Box::pin(stream)))
    }

    async fn get_descendants(
        &self,
        request: Request<GetDescendantsRequest>,
    ) -> Result<Response<Self::GetDescendantsStream>, Status> {
        let req = request.into_inner();

        let entity_id = req.entity_id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Entity ID required"))?;
        let entity_uuid = Self::parse_entity_id(entity_id)?;

        let (tx, rx) = mpsc::channel(32);
        let state = Arc::clone(&self.state);
        let edge_type = req.edge_type.clone();
        let max_depth = req.max_depth.map(|d| d as usize);

        tokio::spawn(async move {
            let result = stream_descendants(
                &state,
                entity_uuid,
                edge_type,
                max_depth,
                tx.clone(),
            ).await;

            if let Err(e) = result {
                let _ = tx.send(Err(Status::internal(e.to_string()))).await;
            }
        });

        let stream = ReceiverStream::new(rx);
        Ok(Response::new(Box::pin(stream)))
    }
}

async fn stream_children(
    state: &ServerState,
    parent_id: Uuid,
    edge_type: Option<String>,
    limit: Option<usize>,
    offset: usize,
    tx: mpsc::Sender<Result<Entity, Status>>,
) -> ServerResult<()> {
    let children = state.storage
        .get_children(parent_id, edge_type)
        .await
        .map_err(ServerError::from)?;

    for (idx, entity) in children.into_iter().enumerate() {
        if idx < offset {
            continue;
        }
        if let Some(max) = limit {
            if idx - offset >= max {
                break;
            }
        }

        let proto = RelationshipServiceImpl::entity_to_proto(&entity);
        if tx.send(Ok(proto)).await.is_err() {
            break;
        }
    }

    Ok(())
}

async fn stream_parents(
    state: &ServerState,
    child_id: Uuid,
    edge_type: Option<String>,
    limit: Option<usize>,
    offset: usize,
    tx: mpsc::Sender<Result<Entity, Status>>,
) -> ServerResult<()> {
    let parents = state.storage
        .get_parents(child_id, edge_type)
        .await
        .map_err(ServerError::from)?;

    for (idx, entity) in parents.into_iter().enumerate() {
        if idx < offset {
            continue;
        }
        if let Some(max) = limit {
            if idx - offset >= max {
                break;
            }
        }

        let proto = RelationshipServiceImpl::entity_to_proto(&entity);
        if tx.send(Ok(proto)).await.is_err() {
            break;
        }
    }

    Ok(())
}

async fn stream_ancestors(
    state: &ServerState,
    entity_id: Uuid,
    edge_type: Option<String>,
    max_depth: Option<usize>,
    tx: mpsc::Sender<Result<Entity, Status>>,
) -> ServerResult<()> {
    let mut visited = HashSet::new();
    let mut queue = vec![(entity_id, 0usize)];

    while let Some((current_id, depth)) = queue.pop() {
        if let Some(max) = max_depth {
            if depth > max {
                continue;
            }
        }

        let parents = state.storage
            .get_parents(current_id, edge_type.clone())
            .await
            .map_err(ServerError::from)?;

        for parent in parents {
            if visited.insert(parent.id) {
                let proto = RelationshipServiceImpl::entity_to_proto(&parent);
                if tx.send(Ok(proto)).await.is_err() {
                    return Ok(());
                }
                queue.push((parent.id, depth + 1));
            }
        }
    }

    Ok(())
}

async fn stream_descendants(
    state: &ServerState,
    entity_id: Uuid,
    edge_type: Option<String>,
    max_depth: Option<usize>,
    tx: mpsc::Sender<Result<Entity, Status>>,
) -> ServerResult<()> {
    let mut visited = HashSet::new();
    let mut queue = vec![(entity_id, 0usize)];

    while let Some((current_id, depth)) = queue.pop() {
        if let Some(max) = max_depth {
            if depth > max {
                continue;
            }
        }

        let children = state.storage
            .get_children(current_id, edge_type.clone())
            .await
            .map_err(ServerError::from)?;

        for child in children {
            if visited.insert(child.id) {
                let proto = RelationshipServiceImpl::entity_to_proto(&child);
                if tx.send(Ok(proto)).await.is_err() {
                    return Ok(());
                }
                queue.push((child.id, depth + 1));
            }
        }
    }

    Ok(())
}

fn json_to_struct(value: &serde_json::Value) -> prost_types::Struct {
    serde_json::from_value(serde_json::to_value(value).unwrap()).unwrap()
}

fn struct_to_json(s: &prost_types::Struct) -> serde_json::Value {
    serde_json::to_value(s).unwrap()
}

fn datetime_to_timestamp(dt: chrono::DateTime<chrono::Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: dt.timestamp(),
        nanos: dt.timestamp_subsec_nanos() as i32,
    }
}
```

### Implementation Notes
- Cycle detection checks if adding edge would create circular relationship
- Ancestor/descendant traversal uses BFS with visited set to avoid cycles
- max_depth limits traversal depth for performance
- Edge types filter relationships (e.g., "owns" vs "references")
- Streaming uses bounded channels for backpressure
- Transaction context propagates to all storage operations

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/services/relationship.rs` | Create | RelationshipService implementation |
| `ecsdb-server/src/services/mod.rs` | Modify | Export RelationshipServiceImpl |

## Testing Requirements
- [ ] Unit tests for cycle detection
- [ ] Integration tests for add/remove edges
- [ ] Tests for GetChildren/GetParents
- [ ] Tests for edge type filtering
- [ ] Tests for ancestor/descendant traversal
- [ ] Tests for max_depth limit
- [ ] Tests for pagination (limit/offset)
- [ ] Tests for transaction support

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Cycle detection works correctly
- [ ] Graph traversal is efficient
- [ ] Documentation added
- [ ] Code reviewed
