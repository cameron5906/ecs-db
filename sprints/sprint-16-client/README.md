# Sprint 16: Client Library

## Overview
Implement the Rust client library for ECSdb with connection pooling, automatic retries, and a fluent API.

## Goals
- gRPC client wrapper
- Connection pooling
- All operation methods
- Error handling and retries

## Dependencies
- Sprint 15 (gRPC Server)

## Blocks
- Sprint 17 (Scale-Ready) - for testing

## Tickets

| ID | Title | Priority | Complexity | Status |
|----|-------|----------|------------|--------|
| TICKET-16-001 | ecsdb-client Crate Setup | P0 | S | 🔴 |
| TICKET-16-002 | Client Connection | P0 | M | 🔴 |
| TICKET-16-003 | Entity Operations Client | P0 | M | 🔴 |
| TICKET-16-004 | Query Client | P0 | M | 🔴 |
| TICKET-16-005 | Relationship Operations Client | P0 | M | 🔴 |
| TICKET-16-006 | Transaction Client | P0 | L | 🔴 |
| TICKET-16-007 | Temporal Operations Client | P0 | M | 🔴 |
| TICKET-16-008 | Schema Operations Client | P0 | M | 🔴 |
| TICKET-16-009 | Constraint Operations Client | P0 | M | 🔴 |
| TICKET-16-010 | Client Configuration | P1 | M | 🔴 |
| TICKET-16-011 | Error Handling | P0 | M | 🔴 |
| TICKET-16-012 | Connection Pooling | P1 | M | 🔴 |
| TICKET-16-013 | Client Builder | P1 | S | 🔴 |
| TICKET-16-014 | Batch Operations Client | P1 | M | 🔴 |
| TICKET-16-015 | Streaming Query Client | P1 | M | 🔴 |
| TICKET-16-016 | Client-Side Caching | P2 | M | 🔴 |
| TICKET-16-017 | End-to-End Integration Tests | P1 | L | 🔴 |

## Acceptance Criteria
- [ ] All server operations have client methods
- [ ] Streaming queries work correctly
- [ ] Transactions auto-rollback on drop
- [ ] Connection pool reuses connections
- [ ] Retries handle transient failures

## Client API Example
```rust
let client = EcsDbClient::connect("http://localhost:9420").await?;

// Create entity
let entity = client.create_entity(CreateEntityRequest {
    state: json!({"Employee": {"name": "Alice"}}),
    owner_id: None,
}).await?;

// Query
let mut stream = client.query(r#"{"Employee": {"name": {"$eq": "Alice"}}}"#).await?;
while let Some(entity) = stream.next().await {
    println!("{:?}", entity?);
}

// Transaction
let txn = client.begin_transaction().await?;
// ... operations ...
txn.commit().await?;
```

## Deliverables
- Complete client library
- Connection pooling
- All operation methods
- Builder pattern configuration
