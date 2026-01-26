# TICKET-15-018: Batch Operations Service

## Metadata
- **Sprint:** 15
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-15-001, TICKET-15-002, TICKET-15-003, TICKET-15-006
- **Blocks:** TICKET-16-014

## Description
Implement batch operations for efficient bulk entity creation, updates, and deletions. The architecture plan mentions batch entity creation as 10-50x faster than individual inserts. This service provides a gRPC interface for batched operations within a single request/transaction.

## Acceptance Criteria
- [ ] BatchCreateEntities creates multiple entities atomically
- [ ] BatchUpdateEntities updates multiple entities atomically
- [ ] BatchDeleteEntities deletes multiple entities atomically
- [ ] BatchOperations executes mixed operations atomically
- [ ] All operations validate against schemas
- [ ] All operations check constraints
- [ ] Partial failure returns detailed error information
- [ ] Streaming support for very large batches
- [ ] Transaction support for all batch operations

## Technical Details

### Protobuf Additions

```protobuf
// Batch operation types
message BatchCreateEntitiesRequest {
    repeated CreateEntityRequest entities = 1;
    optional TransactionId transaction_id = 2;
    bool stop_on_error = 3;  // If false, continue on errors and return partial results
}

message BatchCreateEntitiesResponse {
    repeated BatchCreateResult results = 1;
    uint32 success_count = 2;
    uint32 error_count = 3;
}

message BatchCreateResult {
    oneof result {
        Entity entity = 1;
        BatchError error = 2;
    }
    uint32 index = 3;  // Index in original request
}

message BatchError {
    uint32 index = 1;
    string message = 2;
    string error_type = 3;  // validation, constraint, internal
}

message BatchUpdateEntitiesRequest {
    repeated UpdateEntityRequest entities = 1;
    optional TransactionId transaction_id = 2;
    bool stop_on_error = 3;
}

message BatchUpdateEntitiesResponse {
    repeated BatchUpdateResult results = 1;
    uint32 success_count = 2;
    uint32 error_count = 3;
}

message BatchDeleteEntitiesRequest {
    repeated EntityId ids = 1;
    optional TransactionId transaction_id = 2;
    bool stop_on_error = 3;
}

message BatchDeleteEntitiesResponse {
    repeated BatchDeleteResult results = 1;
    uint32 success_count = 2;
    uint32 error_count = 3;
}

// Mixed batch operations
message BatchOperation {
    oneof operation {
        CreateEntityRequest create = 1;
        UpdateEntityRequest update = 2;
        PatchEntityRequest patch = 3;
        DeleteEntityRequest delete = 4;
    }
}

message BatchOperationsRequest {
    repeated BatchOperation operations = 1;
    optional TransactionId transaction_id = 2;
    bool stop_on_error = 3;
}

message BatchOperationsResponse {
    repeated BatchOperationResult results = 1;
    uint32 success_count = 2;
    uint32 error_count = 3;
}

// Service extension
service BatchService {
    rpc BatchCreateEntities(BatchCreateEntitiesRequest) returns (BatchCreateEntitiesResponse);
    rpc BatchUpdateEntities(BatchUpdateEntitiesRequest) returns (BatchUpdateEntitiesResponse);
    rpc BatchDeleteEntities(BatchDeleteEntitiesRequest) returns (BatchDeleteEntitiesResponse);
    rpc BatchOperations(BatchOperationsRequest) returns (BatchOperationsResponse);

    // Streaming for very large batches
    rpc StreamingBatchCreate(stream CreateEntityRequest) returns (stream BatchCreateResult);
}
```

### Service Implementation

```rust
// src/services/batch.rs
pub struct BatchServiceImpl {
    state: Arc<ServerState>,
    max_batch_size: usize,
}

impl BatchServiceImpl {
    pub fn new(state: Arc<ServerState>, max_batch_size: usize) -> Self {
        Self { state, max_batch_size }
    }

    async fn batch_create_entities(
        &self,
        request: Request<BatchCreateEntitiesRequest>,
    ) -> Result<Response<BatchCreateEntitiesResponse>, Status> {
        let req = request.into_inner();

        if req.entities.len() > self.max_batch_size {
            return Err(Status::invalid_argument(format!(
                "Batch size {} exceeds maximum {}",
                req.entities.len(),
                self.max_batch_size
            )));
        }

        let txn_ctx = self.get_or_create_transaction(req.transaction_id.as_ref()).await?;

        let mut results = Vec::with_capacity(req.entities.len());
        let mut success_count = 0;
        let mut error_count = 0;

        for (index, create_req) in req.entities.into_iter().enumerate() {
            match self.create_single_entity(&create_req, &txn_ctx).await {
                Ok(entity) => {
                    results.push(BatchCreateResult {
                        result: Some(batch_create_result::Result::Entity(entity)),
                        index: index as u32,
                    });
                    success_count += 1;
                }
                Err(e) => {
                    error_count += 1;
                    results.push(BatchCreateResult {
                        result: Some(batch_create_result::Result::Error(BatchError {
                            index: index as u32,
                            message: e.to_string(),
                            error_type: error_type_string(&e),
                        })),
                        index: index as u32,
                    });

                    if req.stop_on_error {
                        break;
                    }
                }
            }
        }

        Ok(Response::new(BatchCreateEntitiesResponse {
            results,
            success_count,
            error_count,
        }))
    }
}
```

### Performance Optimizations

```rust
impl BatchServiceImpl {
    async fn optimized_batch_create(
        &self,
        entities: Vec<CreateEntityRequest>,
        txn_ctx: &TransactionContext,
    ) -> Result<Vec<Entity>, ServerError> {
        // Pre-allocate IDs
        let ids: Vec<EntityId> = (0..entities.len())
            .map(|_| EntityId::generate())
            .collect();

        // Batch validate all schemas
        let schemas = self.batch_load_schemas(&entities).await?;

        for (i, (entity, schema)) in entities.iter().zip(schemas.iter()).enumerate() {
            if let Some(s) = schema {
                s.validate(&entity.state)?;
            }
        }

        // Batch check constraints (single query)
        self.batch_check_constraints(&entities, &ids).await?;

        // Batch insert into storage
        let created = self.state.storage
            .batch_create_entities(&ids, &entities, txn_ctx)
            .await?;

        // Batch update indexes
        self.state.constraint_manager
            .batch_index_entities(&created)
            .await?;

        Ok(created)
    }
}
```

### Configuration

```toml
[limits]
max_batch_size = 1000
batch_insert_chunk_size = 100
```

### Implementation Notes
- Batch operations are significantly more efficient due to reduced round-trips
- Schema validation and constraint checking are batched
- ID generation uses atomic batch allocation
- Storage layer has optimized batch insert path
- Streaming variant handles unbounded batches
- stop_on_error controls partial success behavior

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-proto/proto/ecsdb.proto` | Modify | Add batch messages and service |
| `ecsdb-server/src/services/batch.rs` | Create | BatchService implementation |
| `ecsdb-server/src/services/mod.rs` | Modify | Export BatchServiceImpl |
| `ecsdb-server/src/main.rs` | Modify | Register batch service |

## Testing Requirements
- [ ] Unit tests for batch validation
- [ ] Integration tests for batch create/update/delete
- [ ] Tests for partial failure handling
- [ ] Tests for constraint checking across batch
- [ ] Performance benchmarks vs individual operations
- [ ] Streaming batch tests
- [ ] Transaction rollback tests

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Batch operations 10x+ faster than individual
- [ ] Error handling is comprehensive
- [ ] Documentation added
- [ ] Code reviewed
