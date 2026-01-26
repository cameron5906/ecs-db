# TICKET-16-017: End-to-End Integration Tests

## Metadata
- **Sprint:** 16
- **Priority:** P1
- **Complexity:** L
- **Depends On:** TICKET-16-001, TICKET-16-002, TICKET-16-003, TICKET-16-004, TICKET-16-005, TICKET-16-006
- **Blocks:** None

## Description
Implement comprehensive end-to-end integration tests that validate the full client-server interaction. These tests ensure the client library works correctly with the server across all operations, edge cases, and error scenarios. Essential for release confidence.

## Acceptance Criteria
- [ ] Test harness with embedded server
- [ ] Entity CRUD operation tests
- [ ] Query operation tests
- [ ] Relationship operation tests
- [ ] Transaction operation tests
- [ ] Temporal operation tests
- [ ] Schema and constraint tests
- [ ] Error handling tests
- [ ] Concurrent operation tests
- [ ] Performance baseline tests

## Technical Details

### Test Harness

```rust
// tests/common/mod.rs
use std::sync::Arc;
use std::net::SocketAddr;
use tokio::sync::OnceCell;

pub struct TestServer {
    addr: SocketAddr,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

impl TestServer {
    pub async fn start() -> Self {
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        // Start server in background
        tokio::spawn(async move {
            let config = ServerConfig::for_testing();
            let server = create_test_server(config);

            tokio::select! {
                _ = server.serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)) => {}
                _ = shutdown_rx => {}
            }
        });

        // Wait for server to be ready
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        Self {
            addr,
            shutdown_tx: Some(shutdown_tx),
        }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub async fn client(&self) -> EcsDbClient {
        EcsDbClient::connect(&self.url()).await.unwrap()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

#[macro_export]
macro_rules! integration_test {
    ($name:ident, $body:expr) => {
        #[tokio::test]
        async fn $name() {
            let server = TestServer::start().await;
            let client = server.client().await;
            $body(client).await;
        }
    };
}
```

### Entity Operation Tests

```rust
// tests/entity_tests.rs
use common::*;

#[tokio::test]
async fn test_create_entity() {
    let server = TestServer::start().await;
    let client = server.client().await;

    let entity = client.entity()
        .create(json!({"Player": {"name": "Alice", "level": 1}}))
        .await
        .unwrap();

    assert!(entity.id.to_raw() > 0);
    assert!(entity.state.contains_key("Player"));
}

#[tokio::test]
async fn test_get_entity() {
    let server = TestServer::start().await;
    let client = server.client().await;

    // Create
    let created = client.entity()
        .create(json!({"Player": {"name": "Bob"}}))
        .await
        .unwrap();

    // Get
    let fetched = client.entity()
        .get(created.id)
        .await
        .unwrap()
        .expect("Entity should exist");

    assert_eq!(created.id, fetched.id);
    assert_eq!(created.state, fetched.state);
}

#[tokio::test]
async fn test_get_nonexistent_entity() {
    let server = TestServer::start().await;
    let client = server.client().await;

    let result = client.entity()
        .get(EntityId::from_raw(999999))
        .await
        .unwrap();

    assert!(result.is_none());
}

#[tokio::test]
async fn test_update_entity() {
    let server = TestServer::start().await;
    let client = server.client().await;

    // Create
    let created = client.entity()
        .create(json!({"Player": {"level": 1}}))
        .await
        .unwrap();

    // Update
    let updated = client.entity()
        .update(created.id, json!({"Player": {"level": 2}}))
        .await
        .unwrap();

    assert_eq!(updated.state["Player"]["level"], 2);
    assert!(updated.updated_at > created.updated_at);
}

#[tokio::test]
async fn test_patch_entity() {
    let server = TestServer::start().await;
    let client = server.client().await;

    // Create with multiple components
    let created = client.entity()
        .create(json!({
            "Player": {"name": "Charlie"},
            "Health": {"current": 100}
        }))
        .await
        .unwrap();

    // Patch only Health
    let patched = client.entity()
        .patch(created.id, json!({"Health": {"current": 75}}))
        .await
        .unwrap();

    // Player should be unchanged
    assert_eq!(patched.state["Player"]["name"], "Charlie");
    // Health should be updated
    assert_eq!(patched.state["Health"]["current"], 75);
}

#[tokio::test]
async fn test_delete_entity() {
    let server = TestServer::start().await;
    let client = server.client().await;

    // Create
    let created = client.entity()
        .create(json!({"Temporary": {}}))
        .await
        .unwrap();

    // Delete
    client.entity()
        .delete(created.id)
        .await
        .unwrap();

    // Verify gone
    let fetched = client.entity()
        .get(created.id)
        .await
        .unwrap();

    assert!(fetched.is_none());
}
```

### Query Tests

```rust
// tests/query_tests.rs

#[tokio::test]
async fn test_query_all() {
    let server = TestServer::start().await;
    let client = server.client().await;

    // Create some entities
    for i in 0..5 {
        client.entity()
            .create(json!({"Item": {"index": i}}))
            .await
            .unwrap();
    }

    // Query all
    let results = client.query()
        .filter(json!({"Item": {}}))
        .execute()
        .await
        .unwrap();

    assert_eq!(results.len(), 5);
}

#[tokio::test]
async fn test_query_with_predicate() {
    let server = TestServer::start().await;
    let client = server.client().await;

    // Create entities with varying levels
    for level in [1, 5, 10, 15, 20] {
        client.entity()
            .create(json!({"Monster": {"level": level}}))
            .await
            .unwrap();
    }

    // Query level > 10
    let results = client.query()
        .filter(json!({"Monster": {"level": {"$gt": 10}}}))
        .execute()
        .await
        .unwrap();

    assert_eq!(results.len(), 2); // 15 and 20
}

#[tokio::test]
async fn test_query_count() {
    let server = TestServer::start().await;
    let client = server.client().await;

    for _ in 0..10 {
        client.entity()
            .create(json!({"Countable": {}}))
            .await
            .unwrap();
    }

    let count = client.query()
        .filter(json!({"Countable": {}}))
        .count()
        .await
        .unwrap();

    assert_eq!(count, 10);
}

#[tokio::test]
async fn test_query_exists() {
    let server = TestServer::start().await;
    let client = server.client().await;

    // Check before creation
    let exists_before = client.query()
        .filter(json!({"Rare": {}}))
        .exists()
        .await
        .unwrap();

    assert!(!exists_before);

    // Create
    client.entity()
        .create(json!({"Rare": {}}))
        .await
        .unwrap();

    // Check after creation
    let exists_after = client.query()
        .filter(json!({"Rare": {}}))
        .exists()
        .await
        .unwrap();

    assert!(exists_after);
}

#[tokio::test]
async fn test_query_with_limit_offset() {
    let server = TestServer::start().await;
    let client = server.client().await;

    for i in 0..20 {
        client.entity()
            .create(json!({"Ordered": {"index": i}}))
            .await
            .unwrap();
    }

    let page = client.query()
        .filter(json!({"Ordered": {}}))
        .limit(5)
        .offset(10)
        .execute()
        .await
        .unwrap();

    assert_eq!(page.len(), 5);
}
```

### Transaction Tests

```rust
// tests/transaction_tests.rs

#[tokio::test]
async fn test_transaction_commit() {
    let server = TestServer::start().await;
    let client = server.client().await;

    let txn = client.transaction().begin().await.unwrap();
    let txn_id = txn.id();

    // Create within transaction
    let entity = client.entity()
        .create_with_transaction(json!({"TxTest": {}}), txn_id)
        .await
        .unwrap();

    // Commit
    txn.commit().await.unwrap();

    // Entity should be visible
    let fetched = client.entity().get(entity.id).await.unwrap();
    assert!(fetched.is_some());
}

#[tokio::test]
async fn test_transaction_rollback() {
    let server = TestServer::start().await;
    let client = server.client().await;

    let txn = client.transaction().begin().await.unwrap();
    let txn_id = txn.id();

    // Create within transaction
    let entity = client.entity()
        .create_with_transaction(json!({"TxRollback": {}}), txn_id)
        .await
        .unwrap();

    // Rollback
    txn.rollback().await.unwrap();

    // Entity should NOT be visible
    let fetched = client.entity().get(entity.id).await.unwrap();
    assert!(fetched.is_none());
}

#[tokio::test]
async fn test_transaction_auto_rollback_on_drop() {
    let server = TestServer::start().await;
    let client = server.client().await;

    let entity_id;
    {
        let txn = client.transaction().begin().await.unwrap();
        let txn_id = txn.id();

        let entity = client.entity()
            .create_with_transaction(json!({"AutoRollback": {}}), txn_id)
            .await
            .unwrap();

        entity_id = entity.id;
        // txn dropped without commit
    }

    // Wait for auto-rollback
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    // Entity should NOT be visible
    let fetched = client.entity().get(entity_id).await.unwrap();
    assert!(fetched.is_none());
}
```

### Error Handling Tests

```rust
// tests/error_tests.rs

#[tokio::test]
async fn test_validation_error() {
    let server = TestServer::start().await;
    let client = server.client().await;

    // Register schema with required field
    client.schema()
        .register("ValidatedEntity", json!({
            "type": "object",
            "required": ["name"],
            "properties": {
                "name": {"type": "string"}
            }
        }))
        .await
        .unwrap();

    // Try to create without required field
    let result = client.entity()
        .create(json!({"ValidatedEntity": {}}))
        .await;

    assert!(matches!(result, Err(ClientError::ValidationFailed(_))));
}

#[tokio::test]
async fn test_update_nonexistent() {
    let server = TestServer::start().await;
    let client = server.client().await;

    let result = client.entity()
        .update(EntityId::from_raw(999999), json!({"Test": {}}))
        .await;

    assert!(matches!(result, Err(ClientError::EntityNotFound(_))));
}
```

### Concurrent Operation Tests

```rust
// tests/concurrent_tests.rs

#[tokio::test]
async fn test_concurrent_creates() {
    let server = TestServer::start().await;
    let client = Arc::new(server.client().await);

    let handles: Vec<_> = (0..100)
        .map(|i| {
            let client = client.clone();
            tokio::spawn(async move {
                client.entity()
                    .create(json!({"Concurrent": {"index": i}}))
                    .await
            })
        })
        .collect();

    let results: Vec<_> = futures::future::join_all(handles).await;

    // All should succeed
    for result in results {
        assert!(result.unwrap().is_ok());
    }

    // Count should be 100
    let count = client.query()
        .filter(json!({"Concurrent": {}}))
        .count()
        .await
        .unwrap();

    assert_eq!(count, 100);
}

#[tokio::test]
async fn test_concurrent_updates_same_entity() {
    let server = TestServer::start().await;
    let client = Arc::new(server.client().await);

    // Create entity
    let entity = client.entity()
        .create(json!({"Counter": {"value": 0}}))
        .await
        .unwrap();

    let entity_id = entity.id;

    // Concurrent updates
    let handles: Vec<_> = (0..10)
        .map(|i| {
            let client = client.clone();
            tokio::spawn(async move {
                client.entity()
                    .update(entity_id, json!({"Counter": {"value": i}}))
                    .await
            })
        })
        .collect();

    let results: Vec<_> = futures::future::join_all(handles).await;

    // All should complete (some may conflict)
    let successes: Vec<_> = results.into_iter()
        .filter_map(|r| r.ok())
        .filter_map(|r| r.ok())
        .collect();

    // At least one should succeed
    assert!(!successes.is_empty());
}
```

### Performance Baseline Tests

```rust
// tests/performance_tests.rs

#[tokio::test]
#[ignore] // Run with --ignored
async fn bench_entity_create() {
    let server = TestServer::start().await;
    let client = server.client().await;

    let start = std::time::Instant::now();
    let count = 1000;

    for i in 0..count {
        client.entity()
            .create(json!({"Benchmark": {"index": i}}))
            .await
            .unwrap();
    }

    let elapsed = start.elapsed();
    let ops_per_sec = count as f64 / elapsed.as_secs_f64();

    println!("Single create: {} ops/sec ({:?} total)", ops_per_sec, elapsed);

    assert!(ops_per_sec > 100.0, "Performance too low: {} ops/sec", ops_per_sec);
}

#[tokio::test]
#[ignore]
async fn bench_batch_create() {
    let server = TestServer::start().await;
    let client = server.client().await;

    let count = 1000;
    let states: Vec<_> = (0..count)
        .map(|i| json!({"BatchBench": {"index": i}}))
        .collect();

    let start = std::time::Instant::now();

    client.batch()
        .create()
        .add_many(states)
        .execute()
        .await
        .unwrap();

    let elapsed = start.elapsed();
    let ops_per_sec = count as f64 / elapsed.as_secs_f64();

    println!("Batch create: {} ops/sec ({:?} total)", ops_per_sec, elapsed);

    assert!(ops_per_sec > 1000.0, "Batch performance too low: {} ops/sec", ops_per_sec);
}
```

### Implementation Notes
- Test server starts fresh for each test
- Tests are independent and can run in parallel
- Performance tests are ignored by default
- Error cases are explicitly tested
- Concurrent operations verify thread safety

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/tests/common/mod.rs` | Create | Test harness |
| `ecsdb-client/tests/entity_tests.rs` | Create | Entity tests |
| `ecsdb-client/tests/query_tests.rs` | Create | Query tests |
| `ecsdb-client/tests/transaction_tests.rs` | Create | Transaction tests |
| `ecsdb-client/tests/error_tests.rs` | Create | Error tests |
| `ecsdb-client/tests/concurrent_tests.rs` | Create | Concurrency tests |
| `ecsdb-client/tests/performance_tests.rs` | Create | Performance tests |

## Testing Requirements
- [ ] All test categories pass
- [ ] Tests run in CI
- [ ] Coverage report generated
- [ ] Performance baselines established

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Test coverage > 80%
- [ ] CI integration complete
- [ ] Documentation added
- [ ] Code reviewed
