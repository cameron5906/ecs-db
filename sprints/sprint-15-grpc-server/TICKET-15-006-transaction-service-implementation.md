# TICKET-15-006: Transaction Service Implementation

## Metadata
- **Sprint:** 15
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-15-001, TICKET-15-002, TICKET-11-001
- **Blocks:** TICKET-16-006

## Description
Implement the TransactionService gRPC service for managing distributed transactions. This includes beginning transactions with configurable isolation levels, committing, and rolling back. The service manages transaction state and coordinates with the storage layer for ACID compliance.

## Acceptance Criteria
- [ ] BeginTransaction creates new transaction with ID
- [ ] BeginTransaction supports isolation level selection
- [ ] BeginTransaction supports timeout configuration
- [ ] Commit persists all transaction changes atomically
- [ ] Rollback discards all transaction changes
- [ ] Expired transactions auto-rollback
- [ ] Transaction IDs are unique
- [ ] Proper error handling for invalid transactions
- [ ] Concurrent transactions handled correctly

## Technical Details

### Data Structures

```rust
// src/services/transaction.rs
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;
use tonic::{Request, Response, Status};

use ecsdb_proto::ecsdb::v1::{
    transaction_service_server::TransactionService,
    BeginTransactionRequest, BeginTransactionResponse,
    CommitRequest, RollbackRequest, TransactionId, IsolationLevel,
};
use crate::server::ServerState;
use crate::error::{ServerError, ServerResult};

const DEFAULT_TRANSACTION_TIMEOUT_SECS: u64 = 30;
const MAX_TRANSACTION_TIMEOUT_SECS: u64 = 300;

#[derive(Debug, Clone)]
pub struct TransactionContext {
    pub id: u64,
    pub isolation_level: IsolationLevel,
    pub started_at: Instant,
    pub timeout: Duration,
    pub write_set: Vec<WriteOperation>,
    pub read_set: Vec<ReadOperation>,
}

impl TransactionContext {
    pub fn new(id: u64, isolation_level: IsolationLevel, timeout_secs: u64) -> Self {
        Self {
            id,
            isolation_level,
            started_at: Instant::now(),
            timeout: Duration::from_secs(timeout_secs),
            write_set: Vec::new(),
            read_set: Vec::new(),
        }
    }

    pub fn is_expired(&self) -> bool {
        self.started_at.elapsed() > self.timeout
    }

    pub fn remaining_time(&self) -> Duration {
        self.timeout.saturating_sub(self.started_at.elapsed())
    }
}

#[derive(Debug, Clone)]
pub enum WriteOperation {
    CreateEntity(ecsdb_core::Entity),
    UpdateEntity(ecsdb_core::Entity),
    DeleteEntity(uuid::Uuid),
    AddEdge(ecsdb_core::Edge),
    RemoveEdge { parent_id: uuid::Uuid, child_id: uuid::Uuid, edge_type: Option<String> },
}

#[derive(Debug, Clone)]
pub struct ReadOperation {
    pub entity_id: uuid::Uuid,
    pub version: u64,
}

pub struct TransactionManager {
    transactions: HashMap<u64, TransactionContext>,
    next_id: u64,
}

impl TransactionManager {
    pub fn new() -> Self {
        Self {
            transactions: HashMap::new(),
            next_id: 1,
        }
    }

    pub fn begin(
        &mut self,
        isolation_level: IsolationLevel,
        timeout_secs: u64,
    ) -> TransactionContext {
        let id = self.next_id;
        self.next_id += 1;

        let ctx = TransactionContext::new(id, isolation_level, timeout_secs);
        self.transactions.insert(id, ctx.clone());
        ctx
    }

    pub fn get(&self, id: u64) -> Option<&TransactionContext> {
        self.transactions.get(&id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut TransactionContext> {
        self.transactions.get_mut(&id)
    }

    pub fn remove(&mut self, id: u64) -> Option<TransactionContext> {
        self.transactions.remove(&id)
    }

    pub fn cleanup_expired(&mut self) -> Vec<u64> {
        let expired: Vec<u64> = self.transactions
            .iter()
            .filter(|(_, ctx)| ctx.is_expired())
            .map(|(id, _)| *id)
            .collect();

        for id in &expired {
            self.transactions.remove(id);
        }

        expired
    }
}

pub struct TransactionServiceImpl {
    state: Arc<ServerState>,
}

impl TransactionServiceImpl {
    pub fn new(state: Arc<ServerState>) -> Self {
        Self { state }
    }

    fn map_isolation_level(level: i32) -> IsolationLevel {
        match IsolationLevel::try_from(level) {
            Ok(IsolationLevel::IsolationLevelReadCommitted) => IsolationLevel::IsolationLevelReadCommitted,
            Ok(IsolationLevel::IsolationLevelSnapshot) => IsolationLevel::IsolationLevelSnapshot,
            Ok(IsolationLevel::IsolationLevelSerializable) => IsolationLevel::IsolationLevelSerializable,
            _ => IsolationLevel::IsolationLevelSnapshot,
        }
    }

    async fn apply_write_set(
        &self,
        ctx: &TransactionContext,
    ) -> ServerResult<()> {
        for op in &ctx.write_set {
            match op {
                WriteOperation::CreateEntity(entity) => {
                    self.state.storage
                        .create_entity(entity)
                        .await
                        .map_err(ServerError::from)?;
                }
                WriteOperation::UpdateEntity(entity) => {
                    self.state.storage
                        .update_entity(entity)
                        .await
                        .map_err(ServerError::from)?;
                }
                WriteOperation::DeleteEntity(id) => {
                    self.state.storage
                        .delete_entity(*id)
                        .await
                        .map_err(ServerError::from)?;
                }
                WriteOperation::AddEdge(edge) => {
                    self.state.storage
                        .add_edge(edge)
                        .await
                        .map_err(ServerError::from)?;
                }
                WriteOperation::RemoveEdge { parent_id, child_id, edge_type } => {
                    self.state.storage
                        .remove_edge(*parent_id, *child_id, edge_type.as_deref())
                        .await
                        .map_err(ServerError::from)?;
                }
            }
        }
        Ok(())
    }

    async fn validate_read_set(
        &self,
        ctx: &TransactionContext,
    ) -> ServerResult<bool> {
        if ctx.isolation_level == IsolationLevel::IsolationLevelSerializable {
            for read_op in &ctx.read_set {
                let current_version = self.state.storage
                    .get_entity_version(read_op.entity_id)
                    .await
                    .map_err(ServerError::from)?;

                if current_version != read_op.version {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

#[tonic::async_trait]
impl TransactionService for TransactionServiceImpl {
    async fn begin_transaction(
        &self,
        request: Request<BeginTransactionRequest>,
    ) -> Result<Response<BeginTransactionResponse>, Status> {
        let req = request.into_inner();

        let isolation_level = Self::map_isolation_level(req.isolation_level.unwrap_or(0) as i32);

        let timeout_secs = req.timeout_seconds
            .map(|t| t as u64)
            .unwrap_or(DEFAULT_TRANSACTION_TIMEOUT_SECS)
            .min(MAX_TRANSACTION_TIMEOUT_SECS);

        let mut manager = self.state.transaction_manager.write().await;

        let expired = manager.cleanup_expired();
        for id in expired {
            tracing::debug!("Cleaned up expired transaction: {}", id);
        }

        let ctx = manager.begin(isolation_level, timeout_secs);

        tracing::info!(
            "Started transaction {} with isolation {:?}, timeout {}s",
            ctx.id,
            isolation_level,
            timeout_secs
        );

        Ok(Response::new(BeginTransactionResponse {
            transaction_id: Some(TransactionId { value: ctx.id }),
        }))
    }

    async fn commit(
        &self,
        request: Request<CommitRequest>,
    ) -> Result<Response<()>, Status> {
        let req = request.into_inner();

        let txn_id = req.transaction_id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Transaction ID required"))?;

        let ctx = {
            let mut manager = self.state.transaction_manager.write().await;
            manager.remove(txn_id.value)
                .ok_or(ServerError::TransactionNotFound(txn_id.value))?
        };

        if ctx.is_expired() {
            return Err(ServerError::TransactionExpired(txn_id.value).into());
        }

        if !self.validate_read_set(&ctx).await? {
            return Err(Status::aborted(
                "Serialization failure: read set was modified by another transaction"
            ));
        }

        self.apply_write_set(&ctx).await?;

        self.state.storage
            .commit_transaction(ctx.id)
            .await
            .map_err(ServerError::from)?;

        tracing::info!("Committed transaction {}", ctx.id);

        Ok(Response::new(()))
    }

    async fn rollback(
        &self,
        request: Request<RollbackRequest>,
    ) -> Result<Response<()>, Status> {
        let req = request.into_inner();

        let txn_id = req.transaction_id
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Transaction ID required"))?;

        let ctx = {
            let mut manager = self.state.transaction_manager.write().await;
            manager.remove(txn_id.value)
        };

        if let Some(ctx) = ctx {
            self.state.storage
                .rollback_transaction(ctx.id)
                .await
                .map_err(ServerError::from)?;

            tracing::info!("Rolled back transaction {}", ctx.id);
        } else {
            tracing::warn!("Rollback requested for unknown transaction {}", txn_id.value);
        }

        Ok(Response::new(()))
    }
}

pub fn start_transaction_cleanup_task(state: Arc<ServerState>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(10));

        loop {
            interval.tick().await;

            let mut manager = state.transaction_manager.write().await;
            let expired = manager.cleanup_expired();

            for id in expired {
                tracing::info!("Auto-rolled back expired transaction: {}", id);

                if let Err(e) = state.storage.rollback_transaction(id).await {
                    tracing::error!("Failed to rollback expired transaction {}: {}", id, e);
                }
            }
        }
    });
}
```

### Isolation Levels

| Level | Description |
|-------|-------------|
| READ_COMMITTED | Reads see only committed data (default) |
| SNAPSHOT | Reads see consistent snapshot from transaction start |
| SERIALIZABLE | Full serializable isolation with read validation |

### Implementation Notes
- Transaction IDs are monotonically increasing u64 values
- Write operations are buffered until commit
- Read set tracking enables serializable isolation validation
- Background task cleans up expired transactions
- Cleanup happens on both new transaction start and periodic sweep
- Transaction timeout is capped at 5 minutes for safety
- Rollback is idempotent (no error for unknown transaction)

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/services/transaction.rs` | Create | TransactionService implementation |
| `ecsdb-server/src/services/mod.rs` | Modify | Export TransactionServiceImpl |

## Testing Requirements
- [ ] Unit tests for TransactionManager
- [ ] Unit tests for timeout detection
- [ ] Integration tests for begin/commit/rollback
- [ ] Tests for isolation levels
- [ ] Tests for serialization conflicts
- [ ] Tests for expired transaction handling
- [ ] Concurrent transaction tests
- [ ] Stress tests for cleanup task

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Transaction isolation works correctly
- [ ] Auto-cleanup of expired transactions
- [ ] Documentation added
- [ ] Code reviewed
