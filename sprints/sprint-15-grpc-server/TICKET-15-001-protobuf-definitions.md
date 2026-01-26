# TICKET-15-001: Protobuf Definitions

## Metadata
- **Sprint:** 15
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-07-001, TICKET-02-001
- **Blocks:** TICKET-15-002, TICKET-15-003, TICKET-15-004, TICKET-15-005, TICKET-15-006, TICKET-15-007, TICKET-15-008, TICKET-15-009, TICKET-16-001

## Description
Define the complete Protocol Buffer (protobuf) schema for the ECSdb gRPC API. This includes all message types (Entity, Edge, ComponentSchema), request/response messages, and service definitions for all RPC operations. The protobuf definitions serve as the contract between the server and all clients.

## Acceptance Criteria
- [ ] Entity message with id, state, owner_id, created_at, updated_at
- [ ] Edge message for parent-child relationships
- [ ] ComponentSchema message for schema registration
- [ ] All CRUD request/response messages for entities
- [ ] Query request with filter, projection, ordering
- [ ] Streaming response for query results
- [ ] Transaction messages with transaction_id
- [ ] Temporal query messages with as_of timestamp
- [ ] Constraint messages for unique constraints
- [ ] Health check messages
- [ ] All services defined with proper RPCs

## Technical Details

### File Location
`ecsdb-proto/proto/ecsdb.proto`

### Data Structures

```protobuf
syntax = "proto3";

package ecsdb.v1;

import "google/protobuf/timestamp.proto";
import "google/protobuf/struct.proto";
import "google/protobuf/empty.proto";

// ============================================================================
// Core Types
// ============================================================================

// Unique identifier for an entity (UUID v7 format)
message EntityId {
    bytes value = 1;  // 16 bytes UUID
}

// Unique identifier for a transaction
message TransactionId {
    uint64 value = 1;
}

// An entity in the ECS database
message Entity {
    EntityId id = 1;
    google.protobuf.Struct state = 2;  // JSON object: {"ComponentName": {...}}
    optional EntityId owner_id = 3;
    google.protobuf.Timestamp created_at = 4;
    google.protobuf.Timestamp updated_at = 5;
}

// An edge representing a parent-child relationship
message Edge {
    EntityId parent_id = 1;
    EntityId child_id = 2;
    string edge_type = 3;  // e.g., "owns", "contains", "references"
    google.protobuf.Struct metadata = 4;  // Optional edge metadata
    google.protobuf.Timestamp created_at = 5;
}

// Schema version using semantic versioning
message SchemaVersion {
    uint32 major = 1;
    uint32 minor = 2;
    uint32 patch = 3;
}

// Component schema definition
message ComponentSchema {
    string name = 1;
    SchemaVersion version = 2;
    string json_schema = 3;  // JSON Schema as string
    google.protobuf.Timestamp created_at = 4;
    optional google.protobuf.Timestamp deprecated_at = 5;
    optional string description = 6;
}

// Unique constraint definition
message UniqueConstraint {
    string name = 1;
    string component_name = 2;
    repeated string field_paths = 3;  // e.g., ["email"], ["department", "employee_id"]
    google.protobuf.Timestamp created_at = 4;
}

// ============================================================================
// Entity Service Messages
// ============================================================================

message GetEntityRequest {
    EntityId id = 1;
    optional TransactionId transaction_id = 2;
}

message CreateEntityRequest {
    google.protobuf.Struct state = 1;
    optional EntityId owner_id = 2;
    optional TransactionId transaction_id = 3;
}

message UpdateEntityRequest {
    EntityId id = 1;
    google.protobuf.Struct state = 2;  // Full replacement
    optional TransactionId transaction_id = 3;
}

message PatchEntityRequest {
    EntityId id = 1;
    google.protobuf.Struct patch = 2;  // Partial update (merge)
    optional TransactionId transaction_id = 3;
}

message DeleteEntityRequest {
    EntityId id = 1;
    optional TransactionId transaction_id = 2;
}

// ============================================================================
// Query Service Messages
// ============================================================================

// Query filter using JSON query syntax
message QueryRequest {
    string filter = 1;  // JSON query: {"ComponentName": {"field": {"$eq": value}}}
    repeated string projection = 2;  // Component names to include
    repeated OrderBy order_by = 3;
    optional uint32 limit = 4;
    optional uint32 offset = 5;
    optional TransactionId transaction_id = 6;
}

message OrderBy {
    string field = 1;  // e.g., "ComponentName.field"
    bool descending = 2;
}

message QueryCountRequest {
    string filter = 1;
    optional TransactionId transaction_id = 2;
}

message CountResponse {
    uint64 count = 1;
}

message QueryExistsRequest {
    string filter = 1;
    optional TransactionId transaction_id = 2;
}

message ExistsResponse {
    bool exists = 1;
}

// ============================================================================
// Relationship Service Messages
// ============================================================================

message AddChildRequest {
    EntityId parent_id = 1;
    EntityId child_id = 2;
    string edge_type = 3;
    optional google.protobuf.Struct metadata = 4;
    optional TransactionId transaction_id = 5;
}

message RemoveChildRequest {
    EntityId parent_id = 1;
    EntityId child_id = 2;
    optional string edge_type = 3;  // If not specified, removes all edges
    optional TransactionId transaction_id = 4;
}

message GetChildrenRequest {
    EntityId parent_id = 1;
    optional string edge_type = 2;
    optional uint32 limit = 3;
    optional uint32 offset = 4;
    optional TransactionId transaction_id = 5;
}

message GetParentsRequest {
    EntityId child_id = 1;
    optional string edge_type = 2;
    optional uint32 limit = 3;
    optional uint32 offset = 4;
    optional TransactionId transaction_id = 5;
}

message EdgesResponse {
    repeated Edge edges = 1;
}

message GetAncestorsRequest {
    EntityId entity_id = 1;
    optional string edge_type = 2;
    optional uint32 max_depth = 3;
    optional TransactionId transaction_id = 4;
}

message GetDescendantsRequest {
    EntityId entity_id = 1;
    optional string edge_type = 2;
    optional uint32 max_depth = 3;
    optional TransactionId transaction_id = 4;
}

// ============================================================================
// Transaction Service Messages
// ============================================================================

message BeginTransactionRequest {
    optional IsolationLevel isolation_level = 1;
    optional uint32 timeout_seconds = 2;
}

enum IsolationLevel {
    ISOLATION_LEVEL_UNSPECIFIED = 0;
    ISOLATION_LEVEL_READ_COMMITTED = 1;
    ISOLATION_LEVEL_SNAPSHOT = 2;
    ISOLATION_LEVEL_SERIALIZABLE = 3;
}

message BeginTransactionResponse {
    TransactionId transaction_id = 1;
}

message CommitRequest {
    TransactionId transaction_id = 1;
}

message RollbackRequest {
    TransactionId transaction_id = 1;
}

// ============================================================================
// Temporal Service Messages
// ============================================================================

message QueryAsOfRequest {
    string filter = 1;
    google.protobuf.Timestamp as_of = 2;
    repeated string projection = 3;
    optional uint32 limit = 4;
    optional uint32 offset = 5;
}

message GetEntityAsOfRequest {
    EntityId id = 1;
    google.protobuf.Timestamp as_of = 2;
}

message GetEntityHistoryRequest {
    EntityId id = 1;
    optional google.protobuf.Timestamp from = 2;
    optional google.protobuf.Timestamp to = 3;
    optional uint32 limit = 4;
}

message EntityVersion {
    Entity entity = 1;
    google.protobuf.Timestamp valid_from = 2;
    optional google.protobuf.Timestamp valid_to = 3;
}

message EntityHistoryResponse {
    repeated EntityVersion versions = 1;
}

message GetCheckpointsRequest {
    optional google.protobuf.Timestamp from = 1;
    optional google.protobuf.Timestamp to = 2;
    optional uint32 limit = 3;
}

message Checkpoint {
    uint64 lsn = 1;
    google.protobuf.Timestamp created_at = 2;
    optional string description = 3;
}

message CheckpointsResponse {
    repeated Checkpoint checkpoints = 1;
}

// ============================================================================
// Schema Service Messages
// ============================================================================

message RegisterSchemaRequest {
    string name = 1;
    string json_schema = 2;
    optional string description = 3;
    optional SchemaVersion version = 4;  // If not specified, auto-increments
}

message GetSchemaRequest {
    string name = 1;
    optional SchemaVersion version = 2;  // If not specified, returns latest
}

message ListSchemasRequest {
    optional bool include_deprecated = 1;
    optional uint32 limit = 2;
    optional uint32 offset = 3;
}

message ListSchemasResponse {
    repeated ComponentSchema schemas = 1;
}

message DeprecateSchemaRequest {
    string name = 1;
    SchemaVersion version = 2;
}

message ValidateDataRequest {
    string schema_name = 1;
    google.protobuf.Struct data = 2;
    optional SchemaVersion version = 3;
}

message ValidationResult {
    bool valid = 1;
    repeated string errors = 2;
}

// ============================================================================
// Constraint Service Messages
// ============================================================================

message CreateUniqueConstraintRequest {
    string name = 1;
    string component_name = 2;
    repeated string field_paths = 3;
}

message DropUniqueConstraintRequest {
    string name = 1;
}

message GetConstraintRequest {
    string name = 1;
}

message ListConstraintsRequest {
    optional string component_name = 1;  // Filter by component
    optional uint32 limit = 2;
    optional uint32 offset = 3;
}

message ListConstraintsResponse {
    repeated UniqueConstraint constraints = 1;
}

// ============================================================================
// Health Check Messages (gRPC Health Protocol)
// ============================================================================

message HealthCheckRequest {
    string service = 1;  // Empty string for overall health
}

message HealthCheckResponse {
    ServingStatus status = 1;
}

enum ServingStatus {
    SERVING_STATUS_UNSPECIFIED = 0;
    SERVING_STATUS_SERVING = 1;
    SERVING_STATUS_NOT_SERVING = 2;
    SERVING_STATUS_SERVICE_UNKNOWN = 3;
}

// ============================================================================
// Service Definitions
// ============================================================================

// Entity CRUD operations
service EntityService {
    rpc GetEntity(GetEntityRequest) returns (Entity);
    rpc CreateEntity(CreateEntityRequest) returns (Entity);
    rpc UpdateEntity(UpdateEntityRequest) returns (Entity);
    rpc PatchEntity(PatchEntityRequest) returns (Entity);
    rpc DeleteEntity(DeleteEntityRequest) returns (google.protobuf.Empty);
}

// Query operations with streaming support
service QueryService {
    rpc Query(QueryRequest) returns (stream Entity);
    rpc QueryCount(QueryCountRequest) returns (CountResponse);
    rpc QueryExists(QueryExistsRequest) returns (ExistsResponse);
}

// Relationship/graph operations
service RelationshipService {
    rpc AddChild(AddChildRequest) returns (Edge);
    rpc RemoveChild(RemoveChildRequest) returns (google.protobuf.Empty);
    rpc GetChildren(GetChildrenRequest) returns (stream Entity);
    rpc GetParents(GetParentsRequest) returns (stream Entity);
    rpc GetChildEdges(GetChildrenRequest) returns (EdgesResponse);
    rpc GetParentEdges(GetParentsRequest) returns (EdgesResponse);
    rpc GetAncestors(GetAncestorsRequest) returns (stream Entity);
    rpc GetDescendants(GetDescendantsRequest) returns (stream Entity);
}

// Transaction management
service TransactionService {
    rpc BeginTransaction(BeginTransactionRequest) returns (BeginTransactionResponse);
    rpc Commit(CommitRequest) returns (google.protobuf.Empty);
    rpc Rollback(RollbackRequest) returns (google.protobuf.Empty);
}

// Temporal/time-travel queries
service TemporalService {
    rpc QueryAsOf(QueryAsOfRequest) returns (stream Entity);
    rpc GetEntityAsOf(GetEntityAsOfRequest) returns (Entity);
    rpc GetEntityHistory(GetEntityHistoryRequest) returns (EntityHistoryResponse);
    rpc GetCheckpoints(GetCheckpointsRequest) returns (CheckpointsResponse);
}

// Schema management
service SchemaService {
    rpc RegisterSchema(RegisterSchemaRequest) returns (ComponentSchema);
    rpc GetSchema(GetSchemaRequest) returns (ComponentSchema);
    rpc ListSchemas(ListSchemasRequest) returns (ListSchemasResponse);
    rpc DeprecateSchema(DeprecateSchemaRequest) returns (ComponentSchema);
    rpc ValidateData(ValidateDataRequest) returns (ValidationResult);
}

// Constraint management
service ConstraintService {
    rpc CreateUniqueConstraint(CreateUniqueConstraintRequest) returns (UniqueConstraint);
    rpc DropUniqueConstraint(DropUniqueConstraintRequest) returns (google.protobuf.Empty);
    rpc GetConstraint(GetConstraintRequest) returns (UniqueConstraint);
    rpc ListConstraints(ListConstraintsRequest) returns (ListConstraintsResponse);
}

// Health checking (gRPC standard)
service Health {
    rpc Check(HealthCheckRequest) returns (HealthCheckResponse);
    rpc Watch(HealthCheckRequest) returns (stream HealthCheckResponse);
}
```

### Build Configuration

```toml
# ecsdb-proto/Cargo.toml
[package]
name = "ecsdb-proto"
version.workspace = true
edition.workspace = true

[dependencies]
prost = { workspace = true }
prost-types = "0.12"
tonic = { workspace = true }

[build-dependencies]
tonic-build = "0.11"
```

```rust
// ecsdb-proto/build.rs
fn main() -> Result<(), Box<dyn std::error::Error>> {
    tonic_build::configure()
        .build_server(true)
        .build_client(true)
        .out_dir("src/generated")
        .compile(&["proto/ecsdb.proto"], &["proto"])?;
    Ok(())
}
```

### Implementation Notes
- Use `google.protobuf.Struct` for flexible JSON-like data in entity state
- EntityId uses bytes for efficient UUID storage (16 bytes vs 36 chars string)
- Streaming responses for queries to handle large result sets efficiently
- Optional transaction_id on all mutable operations for transaction support
- IsolationLevel enum provides transaction isolation options
- Health service follows gRPC health checking protocol (grpc.health.v1)

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-proto/Cargo.toml` | Create | Crate manifest |
| `ecsdb-proto/build.rs` | Create | Protobuf compilation build script |
| `ecsdb-proto/proto/ecsdb.proto` | Create | Main protobuf definitions |
| `ecsdb-proto/src/lib.rs` | Create | Re-export generated code |
| `ecsdb-proto/src/generated/mod.rs` | Create | Generated code module |

## Testing Requirements
- [ ] Protobuf compiles without errors
- [ ] Generated Rust code compiles
- [ ] Round-trip serialization tests for all message types
- [ ] Verify EntityId handles UUID bytes correctly
- [ ] Verify Timestamp conversion to/from chrono types

## Definition of Done
- [ ] All message types defined
- [ ] All services defined with correct RPCs
- [ ] Protobuf compiles successfully
- [ ] Generated Rust code compiles
- [ ] Documentation comments on all messages
- [ ] Code reviewed
