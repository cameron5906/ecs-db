# TICKET-15-002: ecsdb-server Crate Setup

## Metadata
- **Sprint:** 15
- **Priority:** P0
- **Complexity:** S
- **Depends On:** TICKET-15-001, TICKET-01-001
- **Blocks:** TICKET-15-003, TICKET-15-004, TICKET-15-005, TICKET-15-006, TICKET-15-007, TICKET-15-008, TICKET-15-009, TICKET-15-010

## Description
Initialize the `ecsdb-server` crate with proper project structure, dependencies, and module organization. This crate will contain the gRPC server implementation, all service handlers, middleware, and the main server binary.

## Acceptance Criteria
- [ ] Crate created with proper Cargo.toml
- [ ] Module structure organized for services, middleware, config
- [ ] Dependencies on ecsdb-proto, ecsdb-core, ecsdb-storage, ecsdb-query
- [ ] Server state struct defined for shared resources
- [ ] Error types defined for server operations
- [ ] Basic logging/tracing setup
- [ ] Compiles with `cargo check`

## Technical Details

### Project Structure
```
ecsdb-server/
├── Cargo.toml
├── src/
│   ├── lib.rs              # Library exports
│   ├── main.rs             # Binary entry point
│   ├── server.rs           # EcsDbServer struct
│   ├── error.rs            # ServerError types
│   ├── config.rs           # ServerConfig
│   ├── services/
│   │   ├── mod.rs
│   │   ├── entity.rs       # EntityService impl
│   │   ├── query.rs        # QueryService impl
│   │   ├── relationship.rs # RelationshipService impl
│   │   ├── transaction.rs  # TransactionService impl
│   │   ├── temporal.rs     # TemporalService impl
│   │   ├── schema.rs       # SchemaService impl
│   │   ├── constraint.rs   # ConstraintService impl
│   │   └── health.rs       # Health check impl
│   └── middleware/
│       ├── mod.rs
│       ├── auth.rs         # Authentication
│       ├── logging.rs      # Request logging
│       ├── metrics.rs      # Metrics collection
│       └── rate_limit.rs   # Rate limiting
```

### Data Structures

```rust
// src/lib.rs
pub mod config;
pub mod error;
pub mod middleware;
pub mod server;
pub mod services;

pub use config::ServerConfig;
pub use error::ServerError;
pub use server::EcsDbServer;
```

```rust
// src/error.rs
use thiserror::Error;
use tonic::Status;

#[derive(Debug, Error)]
pub enum ServerError {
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

    #[error("Authentication required")]
    AuthenticationRequired,

    #[error("Permission denied: {0}")]
    PermissionDenied(String),

    #[error("Rate limit exceeded")]
    RateLimitExceeded,

    #[error("Internal error: {0}")]
    Internal(String),

    #[error("Storage error: {0}")]
    Storage(#[from] ecsdb_storage::StorageError),

    #[error("Query error: {0}")]
    Query(#[from] ecsdb_query::QueryError),
}

impl From<ServerError> for Status {
    fn from(err: ServerError) -> Self {
        match err {
            ServerError::EntityNotFound(msg) => Status::not_found(msg),
            ServerError::SchemaNotFound(msg) => Status::not_found(msg),
            ServerError::ConstraintNotFound(msg) => Status::not_found(msg),
            ServerError::TransactionNotFound(id) => {
                Status::not_found(format!("Transaction {} not found", id))
            }
            ServerError::TransactionExpired(id) => {
                Status::failed_precondition(format!("Transaction {} expired", id))
            }
            ServerError::ValidationFailed(msg) => Status::invalid_argument(msg),
            ServerError::ConstraintViolation(msg) => Status::already_exists(msg),
            ServerError::AuthenticationRequired => {
                Status::unauthenticated("Authentication required")
            }
            ServerError::PermissionDenied(msg) => Status::permission_denied(msg),
            ServerError::RateLimitExceeded => {
                Status::resource_exhausted("Rate limit exceeded")
            }
            ServerError::Internal(msg) => Status::internal(msg),
            ServerError::Storage(err) => Status::internal(err.to_string()),
            ServerError::Query(err) => Status::internal(err.to_string()),
        }
    }
}

pub type ServerResult<T> = Result<T, ServerError>;
```

```rust
// src/server.rs
use std::sync::Arc;
use tokio::sync::RwLock;
use tonic::transport::Server;

use ecsdb_storage::Storage;
use ecsdb_query::QueryEngine;

use crate::config::ServerConfig;
use crate::error::ServerResult;

pub struct ServerState {
    pub storage: Arc<Storage>,
    pub query_engine: Arc<QueryEngine>,
    pub transaction_manager: Arc<RwLock<TransactionManager>>,
    pub schema_registry: Arc<SchemaRegistry>,
    pub constraint_manager: Arc<ConstraintManager>,
}

impl ServerState {
    pub fn new(
        storage: Arc<Storage>,
        query_engine: Arc<QueryEngine>,
        schema_registry: Arc<SchemaRegistry>,
        constraint_manager: Arc<ConstraintManager>,
    ) -> Self {
        Self {
            storage,
            query_engine,
            transaction_manager: Arc::new(RwLock::new(TransactionManager::new())),
            schema_registry,
            constraint_manager,
        }
    }
}

pub struct EcsDbServer {
    config: ServerConfig,
    state: Arc<ServerState>,
}

impl EcsDbServer {
    pub fn new(config: ServerConfig, state: ServerState) -> Self {
        Self {
            config,
            state: Arc::new(state),
        }
    }

    pub fn state(&self) -> Arc<ServerState> {
        Arc::clone(&self.state)
    }

    pub fn config(&self) -> &ServerConfig {
        &self.config
    }

    pub async fn serve(self) -> ServerResult<()> {
        let addr = self.config.listen_addr.parse()
            .map_err(|e| ServerError::Internal(format!("Invalid address: {}", e)))?;

        tracing::info!("Starting ECSdb server on {}", addr);

        // Services will be added in subsequent tickets
        Server::builder()
            // .add_service(...)
            .serve(addr)
            .await
            .map_err(|e| ServerError::Internal(e.to_string()))
    }
}
```

```rust
// src/services/mod.rs
pub mod entity;
pub mod query;
pub mod relationship;
pub mod transaction;
pub mod temporal;
pub mod schema;
pub mod constraint;
pub mod health;

pub use entity::EntityServiceImpl;
pub use query::QueryServiceImpl;
pub use relationship::RelationshipServiceImpl;
pub use transaction::TransactionServiceImpl;
pub use temporal::TemporalServiceImpl;
pub use schema::SchemaServiceImpl;
pub use constraint::ConstraintServiceImpl;
pub use health::HealthServiceImpl;
```

```rust
// src/middleware/mod.rs
pub mod auth;
pub mod logging;
pub mod metrics;
pub mod rate_limit;

pub use auth::AuthLayer;
pub use logging::LoggingLayer;
pub use metrics::MetricsLayer;
pub use rate_limit::RateLimitLayer;
```

### Cargo.toml

```toml
[package]
name = "ecsdb-server"
version.workspace = true
edition.workspace = true

[[bin]]
name = "ecsdb-server"
path = "src/main.rs"

[dependencies]
# Workspace crates
ecsdb-core = { path = "../ecsdb-core" }
ecsdb-proto = { path = "../ecsdb-proto" }
ecsdb-storage = { path = "../ecsdb-storage" }
ecsdb-query = { path = "../ecsdb-query" }
ecsdb-schema = { path = "../ecsdb-schema" }

# gRPC
tonic = { workspace = true }
prost = { workspace = true }

# Async runtime
tokio = { workspace = true, features = ["full", "signal"] }

# Serialization
serde = { workspace = true }
serde_json = { workspace = true }

# Error handling
thiserror = { workspace = true }
anyhow = { workspace = true }

# Utilities
uuid = { workspace = true }
chrono = { workspace = true }
parking_lot = { workspace = true }

# Tracing/Logging
tracing = { workspace = true }
tracing-subscriber = { workspace = true }

# TLS (optional)
tokio-rustls = { version = "0.25", optional = true }
rustls-pemfile = { version = "2.0", optional = true }

# Metrics
metrics = "0.22"
metrics-exporter-prometheus = "0.13"

[features]
default = []
tls = ["tokio-rustls", "rustls-pemfile"]

[dev-dependencies]
tempfile = { workspace = true }
tokio-test = "0.4"
```

### Implementation Notes
- Server state is wrapped in `Arc` for safe sharing across service handlers
- Transaction manager uses `RwLock` for concurrent read access
- Error types map directly to gRPC status codes
- Feature flag `tls` enables TLS support without adding dependencies for non-TLS builds
- Metrics use the `metrics` crate for Prometheus-compatible export

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/Cargo.toml` | Create | Crate manifest |
| `ecsdb-server/src/lib.rs` | Create | Library root |
| `ecsdb-server/src/main.rs` | Create | Binary entry (stub) |
| `ecsdb-server/src/server.rs` | Create | Server struct |
| `ecsdb-server/src/error.rs` | Create | Error types |
| `ecsdb-server/src/config.rs` | Create | Configuration (stub) |
| `ecsdb-server/src/services/mod.rs` | Create | Services module |
| `ecsdb-server/src/middleware/mod.rs` | Create | Middleware module |
| `Cargo.toml` (workspace) | Modify | Add ecsdb-server to members |

## Testing Requirements
- [ ] Crate compiles with `cargo check`
- [ ] Crate compiles with all features enabled
- [ ] ServerError converts to proper gRPC Status codes
- [ ] ServerState can be created and shared

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] Module structure in place
- [ ] Error types defined and tested
- [ ] Documentation added
- [ ] Code reviewed
