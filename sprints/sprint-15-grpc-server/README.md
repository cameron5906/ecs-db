# Sprint 15: gRPC Server

## Overview
Implement the gRPC server that exposes all ECSdb functionality over the network, with streaming support, authentication, and TLS.

## Goals
- Complete protobuf service definition
- Service implementations for all operations
- Connection management and pooling
- Authentication and TLS support

## Dependencies
- Sprint 07 (Schema Registry)
- Sprint 10 (Query Executor)
- Sprint 11 (Transactions)
- Sprint 13 (Relationships)
- Sprint 14 (Constraints)

## Blocks
- Sprint 16 (Client Library)

## Tickets

| ID | Title | Priority | Complexity | Status |
|----|-------|----------|------------|--------|
| TICKET-15-001 | Protobuf Definitions | P0 | L | 🔴 |
| TICKET-15-002 | ecsdb-server Crate Setup | P0 | S | 🔴 |
| TICKET-15-003 | Entity Service Implementation | P0 | M | 🔴 |
| TICKET-15-004 | Query Service Implementation | P0 | L | 🔴 |
| TICKET-15-005 | Relationship Service Implementation | P0 | M | 🔴 |
| TICKET-15-006 | Transaction Service Implementation | P0 | M | 🔴 |
| TICKET-15-007 | Temporal Service Implementation | P0 | M | 🔴 |
| TICKET-15-008 | Schema Service Implementation | P0 | M | 🔴 |
| TICKET-15-009 | Constraint Service Implementation | P0 | M | 🔴 |
| TICKET-15-010 | Server Configuration | P0 | M | 🔴 |
| TICKET-15-011 | Connection Pool Management | P1 | M | 🔴 |
| TICKET-15-012 | Authentication Middleware | P1 | M | 🔴 |
| TICKET-15-013 | TLS Support | P1 | M | 🔴 |
| TICKET-15-014 | Request Interceptors | P1 | M | 🔴 |
| TICKET-15-015 | Server Main Entry Point | P0 | M | 🔴 |
| TICKET-15-016 | Health Check Service | P1 | S | 🔴 |
| TICKET-15-017 | gRPC Server Reflection Service | P2 | S | 🔴 |
| TICKET-15-018 | Batch Operations Service | P1 | M | 🔴 |
| TICKET-15-019 | Error Handling Standardization | P1 | M | 🔴 |

## Acceptance Criteria
- [ ] All operations accessible via gRPC
- [ ] Query results stream correctly
- [ ] Transactions work across requests
- [ ] TLS encryption works
- [ ] Graceful shutdown completes in-flight requests

## gRPC Service Overview
```protobuf
service EcsDb {
    // Entity operations
    rpc GetEntity(GetEntityRequest) returns (Entity);
    rpc CreateEntity(CreateEntityRequest) returns (Entity);
    rpc UpdateEntity(UpdateEntityRequest) returns (Entity);
    rpc DeleteEntity(DeleteEntityRequest) returns (Empty);

    // Query operations (streaming)
    rpc Query(QueryRequest) returns (stream Entity);
    rpc QueryCount(QueryRequest) returns (CountResponse);
    rpc QueryExists(QueryRequest) returns (ExistsResponse);

    // Relationship, Transaction, Temporal, Schema, Constraint operations...
}
```

## Deliverables
- Complete protobuf definitions
- All service implementations
- Authentication and TLS
- Server binary
