# TICKET-16-006: Transaction Client

## Metadata
- **Sprint:** 16
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-16-001, TICKET-16-002, TICKET-15-006
- **Blocks:** None

## Description
Implement the client-side transaction management with automatic rollback on drop. This provides RAII-style transaction handling that ensures transactions are properly cleaned up even if errors occur.

## Acceptance Criteria
- [ ] begin_transaction() starts transaction
- [ ] Transaction struct with auto-rollback on drop
- [ ] commit() commits transaction
- [ ] rollback() explicitly rolls back
- [ ] Transaction ID passed to operations
- [ ] Isolation level selection
- [ ] Timeout configuration
- [ ] Nested operation support via transaction context

## Technical Details

### Data Structures

```rust
// src/operations/transaction.rs
use std::sync::Arc;
use tokio::sync::Mutex;

use ecsdb_proto::ecsdb::v1::{
    transaction_service_client::TransactionServiceClient,
    BeginTransactionRequest, CommitRequest, RollbackRequest,
    IsolationLevel as ProtoIsolationLevel,
};
use crate::error::{ClientError, ClientResult};

type AuthChannel = tonic::service::interceptor::InterceptedService<
    tonic::transport::Channel,
    crate::client::AuthInterceptor,
>;

#[derive(Clone)]
pub struct TransactionOperations {
    client: TransactionServiceClient<AuthChannel>,
}

impl TransactionOperations {
    pub(crate) fn new(client: TransactionServiceClient<AuthChannel>) -> Self {
        Self { client }
    }

    pub async fn begin(&self) -> ClientResult<Transaction> {
        self.begin_with_options(IsolationLevel::default(), None).await
    }

    pub async fn begin_with_isolation(
        &self,
        isolation_level: IsolationLevel,
    ) -> ClientResult<Transaction> {
        self.begin_with_options(isolation_level, None).await
    }

    pub async fn begin_with_options(
        &self,
        isolation_level: IsolationLevel,
        timeout_seconds: Option<u32>,
    ) -> ClientResult<Transaction> {
        let request = BeginTransactionRequest {
            isolation_level: Some(isolation_level.into()),
            timeout_seconds,
        };

        let mut client = self.client.clone();
        let response = client.begin_transaction(request).await?;

        let txn_id = response
            .into_inner()
            .transaction_id
            .ok_or_else(|| ClientError::ServerError("No transaction ID returned".to_string()))?
            .value;

        tracing::debug!("Started transaction {}", txn_id);

        Ok(Transaction {
            id: txn_id,
            client: self.client.clone(),
            state: Arc::new(Mutex::new(TransactionState::Active)),
        })
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub enum IsolationLevel {
    ReadCommitted,
    #[default]
    Snapshot,
    Serializable,
}

impl From<IsolationLevel> for i32 {
    fn from(level: IsolationLevel) -> Self {
        match level {
            IsolationLevel::ReadCommitted => ProtoIsolationLevel::IsolationLevelReadCommitted as i32,
            IsolationLevel::Snapshot => ProtoIsolationLevel::IsolationLevelSnapshot as i32,
            IsolationLevel::Serializable => ProtoIsolationLevel::IsolationLevelSerializable as i32,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransactionState {
    Active,
    Committed,
    RolledBack,
}

pub struct Transaction {
    id: u64,
    client: TransactionServiceClient<AuthChannel>,
    state: Arc<Mutex<TransactionState>>,
}

impl Transaction {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub async fn commit(self) -> ClientResult<()> {
        self.commit_inner().await
    }

    async fn commit_inner(&self) -> ClientResult<()> {
        let mut state = self.state.lock().await;

        if *state != TransactionState::Active {
            return Err(ClientError::InvalidArgument(
                "Transaction is no longer active".to_string()
            ));
        }

        let request = CommitRequest {
            transaction_id: Some(ecsdb_proto::ecsdb::v1::TransactionId { value: self.id }),
        };

        let mut client = self.client.clone();
        client.commit(request).await?;

        *state = TransactionState::Committed;
        tracing::debug!("Committed transaction {}", self.id);

        Ok(())
    }

    pub async fn rollback(self) -> ClientResult<()> {
        self.rollback_inner().await
    }

    async fn rollback_inner(&self) -> ClientResult<()> {
        let mut state = self.state.lock().await;

        if *state != TransactionState::Active {
            return Ok(());
        }

        let request = RollbackRequest {
            transaction_id: Some(ecsdb_proto::ecsdb::v1::TransactionId { value: self.id }),
        };

        let mut client = self.client.clone();
        let _ = client.rollback(request).await;

        *state = TransactionState::RolledBack;
        tracing::debug!("Rolled back transaction {}", self.id);

        Ok(())
    }

    pub async fn is_active(&self) -> bool {
        *self.state.lock().await == TransactionState::Active
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        let state = self.state.clone();
        let client = self.client.clone();
        let id = self.id;

        let state_guard = state.try_lock();
        if let Ok(guard) = state_guard {
            if *guard == TransactionState::Active {
                drop(guard);

                tokio::spawn(async move {
                    let mut state = state.lock().await;
                    if *state == TransactionState::Active {
                        let request = RollbackRequest {
                            transaction_id: Some(ecsdb_proto::ecsdb::v1::TransactionId { value: id }),
                        };

                        let mut client = client;
                        let _ = client.rollback(request).await;
                        *state = TransactionState::RolledBack;
                        tracing::warn!("Auto-rolled back transaction {} on drop", id);
                    }
                });
            }
        }
    }
}

pub struct TransactionContext {
    transaction: Arc<Transaction>,
}

impl TransactionContext {
    pub fn new(transaction: Transaction) -> Self {
        Self {
            transaction: Arc::new(transaction),
        }
    }

    pub fn id(&self) -> u64 {
        self.transaction.id()
    }

    pub async fn commit(self) -> ClientResult<()> {
        Arc::try_unwrap(self.transaction)
            .map_err(|_| ClientError::InvalidArgument(
                "Cannot commit: transaction context still in use".to_string()
            ))?
            .commit()
            .await
    }

    pub async fn rollback(self) -> ClientResult<()> {
        Arc::try_unwrap(self.transaction)
            .map_err(|_| ClientError::InvalidArgument(
                "Cannot rollback: transaction context still in use".to_string()
            ))?
            .rollback()
            .await
    }
}

impl Clone for TransactionContext {
    fn clone(&self) -> Self {
        Self {
            transaction: Arc::clone(&self.transaction),
        }
    }
}

pub async fn with_transaction<F, Fut, T>(
    client: &crate::EcsDbClient,
    f: F,
) -> ClientResult<T>
where
    F: FnOnce(TransactionContext) -> Fut,
    Fut: std::future::Future<Output = ClientResult<T>>,
{
    let txn = client.transaction().begin().await?;
    let ctx = TransactionContext::new(txn);
    let ctx_clone = ctx.clone();

    match f(ctx_clone).await {
        Ok(result) => {
            ctx.commit().await?;
            Ok(result)
        }
        Err(e) => {
            let _ = ctx.rollback().await;
            Err(e)
        }
    }
}
```

### Usage Example

```rust
use ecsdb_client::{EcsDbClient, IsolationLevel, with_transaction};
use serde_json::json;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = EcsDbClient::connect("http://localhost:9420").await?;

    let txn = client.transaction().begin().await?;
    let txn_id = txn.id();

    let entity = client.entity().create_with_options(
        json!({"Account": {"balance": 100}}),
        None,
        Some(txn_id),
    ).await?;

    client.entity().patch_with_transaction(
        entity.id,
        json!({"Account": {"balance": 150}}),
        Some(txn_id),
    ).await?;

    txn.commit().await?;

    let txn = client.transaction()
        .begin_with_isolation(IsolationLevel::Serializable)
        .await?;

    txn.rollback().await?;

    {
        let txn = client.transaction().begin().await?;
    }

    let result = with_transaction(&client, |ctx| async move {
        client.entity().create_with_options(
            json!({"Test": {}}),
            None,
            Some(ctx.id()),
        ).await
    }).await?;

    Ok(())
}
```

### Implementation Notes
- Transaction struct implements Drop for auto-rollback
- Drop spawns async task since drop is sync
- State tracking prevents double-commit/rollback
- TransactionContext allows sharing across operations
- with_transaction helper provides scoped transactions
- Isolation levels map to server-side implementation
- Timeout prevents long-running transactions

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/operations/transaction.rs` | Create | Transaction operations |
| `ecsdb-client/src/operations/mod.rs` | Modify | Export TransactionOperations |
| `ecsdb-client/src/lib.rs` | Modify | Export with_transaction helper |

## Testing Requirements
- [ ] Unit tests for transaction state
- [ ] Tests for begin/commit/rollback
- [ ] Tests for auto-rollback on drop
- [ ] Tests for isolation levels
- [ ] Tests for timeout
- [ ] Tests for with_transaction helper
- [ ] Integration tests with entity operations

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Auto-rollback works correctly
- [ ] Transaction isolation works
- [ ] Documentation added
- [ ] Code reviewed
