# TICKET-16-014: Batch Operations Client

## Metadata
- **Sprint:** 16
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-16-001, TICKET-16-002, TICKET-15-018
- **Blocks:** None

## Description
Implement the client-side batch operations interface that wraps the BatchService gRPC API. Provides a fluent builder pattern for constructing batch operations and handles partial failure scenarios.

## Acceptance Criteria
- [ ] BatchCreateBuilder for bulk entity creation
- [ ] BatchUpdateBuilder for bulk entity updates
- [ ] BatchDeleteBuilder for bulk entity deletion
- [ ] MixedBatchBuilder for mixed operations
- [ ] Automatic chunking for very large batches
- [ ] Retry support for transient failures
- [ ] Partial success handling with detailed results
- [ ] Transaction integration

## Technical Details

### Batch Client API

```rust
// src/operations/batch.rs
pub struct BatchOperations {
    client: BatchServiceClient<AuthChannel>,
    config: BatchConfig,
}

#[derive(Clone)]
pub struct BatchConfig {
    pub max_batch_size: usize,
    pub auto_chunk: bool,
    pub retry_on_transient: bool,
    pub stop_on_error: bool,
}

impl Default for BatchConfig {
    fn default() -> Self {
        Self {
            max_batch_size: 1000,
            auto_chunk: true,
            retry_on_transient: true,
            stop_on_error: false,
        }
    }
}

impl BatchOperations {
    pub fn create(&self) -> BatchCreateBuilder {
        BatchCreateBuilder::new(self.client.clone(), self.config.clone())
    }

    pub fn update(&self) -> BatchUpdateBuilder {
        BatchUpdateBuilder::new(self.client.clone(), self.config.clone())
    }

    pub fn delete(&self) -> BatchDeleteBuilder {
        BatchDeleteBuilder::new(self.client.clone(), self.config.clone())
    }

    pub fn mixed(&self) -> MixedBatchBuilder {
        MixedBatchBuilder::new(self.client.clone(), self.config.clone())
    }
}
```

### Batch Create Builder

```rust
pub struct BatchCreateBuilder {
    client: BatchServiceClient<AuthChannel>,
    config: BatchConfig,
    entities: Vec<CreateEntityData>,
    transaction_id: Option<u64>,
}

pub struct CreateEntityData {
    pub state: serde_json::Value,
    pub owner_id: Option<EntityId>,
}

impl BatchCreateBuilder {
    pub fn add(mut self, state: serde_json::Value) -> Self {
        self.entities.push(CreateEntityData { state, owner_id: None });
        self
    }

    pub fn add_with_owner(mut self, state: serde_json::Value, owner_id: EntityId) -> Self {
        self.entities.push(CreateEntityData { state, owner_id: Some(owner_id) });
        self
    }

    pub fn add_many(mut self, states: impl IntoIterator<Item = serde_json::Value>) -> Self {
        for state in states {
            self.entities.push(CreateEntityData { state, owner_id: None });
        }
        self
    }

    pub fn with_transaction(mut self, txn_id: u64) -> Self {
        self.transaction_id = Some(txn_id);
        self
    }

    pub fn stop_on_error(mut self) -> Self {
        self.config.stop_on_error = true;
        self
    }

    pub async fn execute(self) -> ClientResult<BatchCreateResult> {
        if self.entities.is_empty() {
            return Ok(BatchCreateResult::empty());
        }

        if self.config.auto_chunk && self.entities.len() > self.config.max_batch_size {
            return self.execute_chunked().await;
        }

        let request = BatchCreateEntitiesRequest {
            entities: self.entities.into_iter().map(|e| e.into()).collect(),
            transaction_id: self.transaction_id.map(|id| TransactionId { value: id }),
            stop_on_error: self.config.stop_on_error,
        };

        let mut client = self.client.clone();
        let response = client.batch_create_entities(request).await?;

        Ok(BatchCreateResult::from_response(response.into_inner()))
    }

    async fn execute_chunked(self) -> ClientResult<BatchCreateResult> {
        let chunks: Vec<_> = self.entities
            .chunks(self.config.max_batch_size)
            .map(|c| c.to_vec())
            .collect();

        let mut all_results = Vec::new();
        let mut total_success = 0;
        let mut total_errors = 0;

        for chunk in chunks {
            let request = BatchCreateEntitiesRequest {
                entities: chunk.into_iter().map(|e| e.into()).collect(),
                transaction_id: self.transaction_id.map(|id| TransactionId { value: id }),
                stop_on_error: self.config.stop_on_error,
            };

            let mut client = self.client.clone();
            let response = client.batch_create_entities(request).await?;
            let inner = response.into_inner();

            total_success += inner.success_count;
            total_errors += inner.error_count;
            all_results.extend(inner.results);

            if self.config.stop_on_error && inner.error_count > 0 {
                break;
            }
        }

        Ok(BatchCreateResult {
            entities: all_results.into_iter()
                .filter_map(|r| match r.result {
                    Some(batch_create_result::Result::Entity(e)) => Some(e.into()),
                    _ => None,
                })
                .collect(),
            errors: all_results.into_iter()
                .filter_map(|r| match r.result {
                    Some(batch_create_result::Result::Error(e)) => Some(e.into()),
                    _ => None,
                })
                .collect(),
            success_count: total_success,
            error_count: total_errors,
        })
    }
}
```

### Result Types

```rust
#[derive(Debug)]
pub struct BatchCreateResult {
    pub entities: Vec<Entity>,
    pub errors: Vec<BatchOperationError>,
    pub success_count: u32,
    pub error_count: u32,
}

impl BatchCreateResult {
    pub fn empty() -> Self {
        Self {
            entities: vec![],
            errors: vec![],
            success_count: 0,
            error_count: 0,
        }
    }

    pub fn is_complete_success(&self) -> bool {
        self.error_count == 0
    }

    pub fn has_errors(&self) -> bool {
        self.error_count > 0
    }
}

#[derive(Debug)]
pub struct BatchOperationError {
    pub index: usize,
    pub message: String,
    pub error_type: BatchErrorType,
}

#[derive(Debug)]
pub enum BatchErrorType {
    Validation,
    Constraint,
    NotFound,
    Internal,
}
```

### Usage Examples

```rust
// Create many entities at once
let result = client.batch()
    .create()
    .add(json!({"Enemy": {"type": "goblin", "health": 50}}))
    .add(json!({"Enemy": {"type": "orc", "health": 100}}))
    .add_many(enemy_states)
    .execute()
    .await?;

println!("Created {} entities, {} errors", result.success_count, result.error_count);

// With transaction
let txn = client.transaction().begin().await?;

let result = client.batch()
    .create()
    .add_many(game_objects)
    .with_transaction(txn.id())
    .stop_on_error()
    .execute()
    .await?;

if result.is_complete_success() {
    txn.commit().await?;
} else {
    txn.rollback().await?;
}

// Mixed operations
let result = client.batch()
    .mixed()
    .create(json!({"New": {}}))
    .update(existing_id, json!({"Updated": {}}))
    .delete(to_delete_id)
    .execute()
    .await?;
```

### Implementation Notes
- Auto-chunking prevents exceeding server limits
- Transaction support ensures atomicity
- Partial results enable recovery from partial failures
- Builder pattern provides clean, readable API
- Error types help with debugging

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/operations/batch.rs` | Create | Batch operations client |
| `ecsdb-client/src/operations/mod.rs` | Modify | Export BatchOperations |
| `ecsdb-client/src/client.rs` | Modify | Add batch() method |

## Testing Requirements
- [ ] Unit tests for builders
- [ ] Tests for auto-chunking
- [ ] Tests for partial failure handling
- [ ] Tests for transaction integration
- [ ] Integration tests with server
- [ ] Performance benchmarks

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] API is ergonomic and documented
- [ ] Handles edge cases
- [ ] Code reviewed
