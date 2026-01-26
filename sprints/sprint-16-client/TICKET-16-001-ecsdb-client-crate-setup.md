# TICKET-16-001: ecsdb-client Crate Setup

## Metadata
- **Sprint:** 16
- **Priority:** P0
- **Complexity:** S
- **Depends On:** TICKET-15-001
- **Blocks:** TICKET-16-002, TICKET-16-003, TICKET-16-004, TICKET-16-005, TICKET-16-006, TICKET-16-007, TICKET-16-008, TICKET-16-009

## Description
Initialize the `ecsdb-client` crate with proper project structure, dependencies, and module organization. This crate provides the Rust client library for connecting to and interacting with ECSdb servers over gRPC.

## Acceptance Criteria
- [ ] Crate created with proper Cargo.toml
- [ ] Module structure organized for client operations
- [ ] Dependencies on ecsdb-proto and ecsdb-core
- [ ] Error types defined for client operations
- [ ] Re-exports of common types
- [ ] Feature flags for optional functionality
- [ ] Compiles with `cargo check`

## Technical Details

### Project Structure
```
ecsdb-client/
├── Cargo.toml
├── src/
│   ├── lib.rs              # Library exports
│   ├── client.rs           # Main EcsDbClient
│   ├── error.rs            # ClientError types
│   ├── config.rs           # ClientConfig
│   ├── connection.rs       # Connection management
│   ├── operations/
│   │   ├── mod.rs
│   │   ├── entity.rs       # Entity operations
│   │   ├── query.rs        # Query operations
│   │   ├── relationship.rs # Relationship operations
│   │   ├── transaction.rs  # Transaction operations
│   │   ├── temporal.rs     # Temporal operations
│   │   ├── schema.rs       # Schema operations
│   │   └── constraint.rs   # Constraint operations
│   └── pool/
│       ├── mod.rs
│       └── channel.rs      # Connection pooling
```

### Data Structures

```rust
// src/lib.rs
pub mod client;
pub mod config;
pub mod connection;
pub mod error;
pub mod operations;
pub mod pool;

pub use client::EcsDbClient;
pub use config::{ClientConfig, ClientConfigBuilder};
pub use error::{ClientError, ClientResult};

pub use ecsdb_core::{Entity, EntityId};
pub use ecsdb_proto::ecsdb::v1 as proto;
```

```rust
// src/error.rs
use thiserror::Error;
use tonic::Status;

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("Connection failed: {0}")]
    ConnectionFailed(String),

    #[error("Connection closed")]
    ConnectionClosed,

    #[error("Request timeout")]
    Timeout,

    #[error("Entity not found: {0}")]
    EntityNotFound(String),

    #[error("Schema not found: {0}")]
    SchemaNotFound(String),

    #[error("Constraint not found: {0}")]
    ConstraintNotFound(String),

    #[error("Transaction not found: {0}")]
    TransactionNotFound(u64),

    #[error("Transaction expired: {0}")]
    TransactionExpired(u64),

    #[error("Validation failed: {0}")]
    ValidationFailed(String),

    #[error("Constraint violation: {0}")]
    ConstraintViolation(String),

    #[error("Authentication failed: {0}")]
    AuthenticationFailed(String),

    #[error("Permission denied: {0}")]
    PermissionDenied(String),

    #[error("Rate limited")]
    RateLimited,

    #[error("Server error: {0}")]
    ServerError(String),

    #[error("Invalid argument: {0}")]
    InvalidArgument(String),

    #[error("Serialization error: {0}")]
    Serialization(String),

    #[error("Deserialization error: {0}")]
    Deserialization(String),

    #[error("gRPC error: {0}")]
    Grpc(#[from] Status),

    #[error("Transport error: {0}")]
    Transport(#[from] tonic::transport::Error),
}

impl ClientError {
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            ClientError::ConnectionFailed(_)
                | ClientError::ConnectionClosed
                | ClientError::Timeout
                | ClientError::RateLimited
        )
    }

    pub fn is_not_found(&self) -> bool {
        matches!(
            self,
            ClientError::EntityNotFound(_)
                | ClientError::SchemaNotFound(_)
                | ClientError::ConstraintNotFound(_)
                | ClientError::TransactionNotFound(_)
        )
    }
}

impl From<Status> for ClientError {
    fn from(status: Status) -> Self {
        match status.code() {
            tonic::Code::NotFound => {
                ClientError::EntityNotFound(status.message().to_string())
            }
            tonic::Code::InvalidArgument => {
                ClientError::InvalidArgument(status.message().to_string())
            }
            tonic::Code::AlreadyExists => {
                ClientError::ConstraintViolation(status.message().to_string())
            }
            tonic::Code::Unauthenticated => {
                ClientError::AuthenticationFailed(status.message().to_string())
            }
            tonic::Code::PermissionDenied => {
                ClientError::PermissionDenied(status.message().to_string())
            }
            tonic::Code::ResourceExhausted => ClientError::RateLimited,
            tonic::Code::DeadlineExceeded => ClientError::Timeout,
            tonic::Code::Unavailable => {
                ClientError::ConnectionFailed(status.message().to_string())
            }
            _ => ClientError::ServerError(status.message().to_string()),
        }
    }
}

pub type ClientResult<T> = Result<T, ClientError>;
```

```rust
// src/operations/mod.rs
pub mod entity;
pub mod query;
pub mod relationship;
pub mod transaction;
pub mod temporal;
pub mod schema;
pub mod constraint;

pub use entity::EntityOperations;
pub use query::QueryOperations;
pub use relationship::RelationshipOperations;
pub use transaction::TransactionOperations;
pub use temporal::TemporalOperations;
pub use schema::SchemaOperations;
pub use constraint::ConstraintOperations;
```

### Cargo.toml

```toml
[package]
name = "ecsdb-client"
version.workspace = true
edition.workspace = true
description = "Rust client library for ECSdb"
keywords = ["database", "ecs", "grpc", "client"]
categories = ["database", "api-bindings"]

[dependencies]
ecsdb-core = { path = "../ecsdb-core" }
ecsdb-proto = { path = "../ecsdb-proto" }

tonic = { workspace = true }
prost = { workspace = true }
prost-types = "0.12"

tokio = { workspace = true, features = ["rt-multi-thread", "sync", "time"] }
tokio-stream = "0.1"
futures = "0.3"
async-stream = "0.3"

serde = { workspace = true }
serde_json = { workspace = true }

thiserror = { workspace = true }
tracing = { workspace = true }

uuid = { workspace = true }
chrono = { workspace = true }

tower = { version = "0.4", features = ["util"] }

http = "1.0"

[features]
default = []
tls = ["tonic/tls"]
tls-roots = ["tonic/tls-roots"]
compression = ["tonic/gzip"]

[dev-dependencies]
tokio-test = "0.4"
tempfile = { workspace = true }
```

### Implementation Notes
- Re-exports common types from ecsdb-core for convenience
- Error types map gRPC status codes to meaningful errors
- `is_retryable()` helps retry logic determine when to retry
- Feature flags enable optional TLS and compression support
- Async-first API using tokio
- Streaming support via tokio-stream

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/Cargo.toml` | Create | Crate manifest |
| `ecsdb-client/src/lib.rs` | Create | Library root |
| `ecsdb-client/src/error.rs` | Create | Error types |
| `ecsdb-client/src/client.rs` | Create | Main client (stub) |
| `ecsdb-client/src/config.rs` | Create | Configuration (stub) |
| `ecsdb-client/src/connection.rs` | Create | Connection (stub) |
| `ecsdb-client/src/operations/mod.rs` | Create | Operations module |
| `ecsdb-client/src/pool/mod.rs` | Create | Pool module |
| `Cargo.toml` (workspace) | Modify | Add ecsdb-client to members |

## Testing Requirements
- [ ] Crate compiles with `cargo check`
- [ ] Crate compiles with all features enabled
- [ ] ClientError maps Status correctly
- [ ] is_retryable() returns correct values
- [ ] Re-exports work correctly

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] Module structure in place
- [ ] Error types defined and tested
- [ ] Documentation added
- [ ] Code reviewed
