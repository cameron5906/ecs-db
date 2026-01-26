# TICKET-15-015: Server Main Entry Point

## Metadata
- **Sprint:** 15
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-15-002, TICKET-15-010, TICKET-15-011, TICKET-15-012, TICKET-15-013, TICKET-15-014
- **Blocks:** None

## Description
Implement the main entry point for the ECSdb server binary. This includes command-line argument parsing, configuration loading, service initialization, middleware composition, signal handling, and graceful shutdown.

## Acceptance Criteria
- [ ] CLI argument parsing with clap
- [ ] Configuration loading from file/env/CLI
- [ ] Storage initialization
- [ ] All gRPC services registered
- [ ] Middleware layers composed correctly
- [ ] Signal handling (SIGTERM, SIGINT)
- [ ] Graceful shutdown with connection draining
- [ ] Health check service available
- [ ] Startup logging with version info

## Technical Details

### Data Structures

```rust
// src/main.rs
use std::sync::Arc;
use std::time::Duration;
use clap::Parser;
use tokio::signal;
use tonic::transport::Server;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

use ecsdb_server::{
    config::ServerConfig,
    connection::ConnectionPool,
    middleware::{AuthLayer, LoggingLayer, MetricsLayer, RateLimitLayer},
    server::{EcsDbServer, ServerState},
    services::{
        EntityServiceImpl, QueryServiceImpl, RelationshipServiceImpl,
        TransactionServiceImpl, TemporalServiceImpl, SchemaServiceImpl,
        ConstraintServiceImpl, HealthServiceImpl,
    },
    tls::TlsManager,
};
use ecsdb_proto::ecsdb::v1::{
    entity_service_server::EntityServiceServer,
    query_service_server::QueryServiceServer,
    relationship_service_server::RelationshipServiceServer,
    transaction_service_server::TransactionServiceServer,
    temporal_service_server::TemporalServiceServer,
    schema_service_server::SchemaServiceServer,
    constraint_service_server::ConstraintServiceServer,
    health_server::HealthServer,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const NAME: &str = env!("CARGO_PKG_NAME");

#[derive(Parser, Debug)]
#[command(name = NAME, version = VERSION, about = "ECSdb gRPC Server")]
struct Args {
    #[arg(short, long, help = "Configuration file path")]
    config: Option<std::path::PathBuf>,

    #[arg(long, help = "Listen address", env = "ECSDB_LISTEN_ADDR")]
    listen_addr: Option<String>,

    #[arg(long, help = "gRPC port", env = "ECSDB_GRPC_PORT")]
    port: Option<u16>,

    #[arg(long, help = "Data directory", env = "ECSDB_DATA_DIR")]
    data_dir: Option<std::path::PathBuf>,

    #[arg(long, help = "Log level", env = "ECSDB_LOG_LEVEL")]
    log_level: Option<String>,

    #[arg(long, help = "Enable TLS")]
    tls: bool,

    #[arg(long, help = "TLS certificate path")]
    tls_cert: Option<std::path::PathBuf>,

    #[arg(long, help = "TLS key path")]
    tls_key: Option<std::path::PathBuf>,

    #[arg(long, help = "Enable authentication")]
    auth: bool,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();

    let config = load_config(&args)?;

    setup_logging(&config);

    tracing::info!("{} v{} starting", NAME, VERSION);
    tracing::info!("Configuration loaded");

    let storage = initialize_storage(&config).await?;
    let query_engine = initialize_query_engine(&storage).await?;
    let schema_registry = initialize_schema_registry(&storage).await?;
    let constraint_manager = initialize_constraint_manager(&storage).await?;

    let state = ServerState::new(
        Arc::new(storage),
        Arc::new(query_engine),
        Arc::new(schema_registry),
        Arc::new(constraint_manager),
    );
    let state = Arc::new(state);

    let connection_pool = Arc::new(ConnectionPool::new(
        config.limits.max_connections,
        config.limits.connection_timeout_secs,
    ));

    ecsdb_server::connection::start_cleanup_task(Arc::clone(&connection_pool));

    let tls_manager = Arc::new(TlsManager::new(config.tls.clone()));
    if config.tls.enabled {
        tls_manager.initialize().await?;
        ecsdb_server::tls::setup_certificate_reload(Arc::clone(&tls_manager));
    }

    let token_store = Arc::new(ecsdb_server::middleware::auth::TokenStore::new());
    if config.auth.enabled {
        if let Some(ref token_file) = config.auth.token_file {
            let count = token_store.load_from_file(token_file).await?;
            tracing::info!("Loaded {} authentication tokens", count);
        }
        for token in &config.auth.tokens {
            token_store.add_token(&token.token, &token.name, token.permissions.clone()).await;
        }
    }

    ecsdb_server::services::transaction::start_transaction_cleanup_task(Arc::clone(&state));

    if let Some(ref metrics_addr) = config.server.metrics_addr {
        let addr: std::net::SocketAddr = metrics_addr.parse()?;
        ecsdb_server::middleware::metrics::setup_metrics_server(addr);
    }

    let entity_service = EntityServiceServer::new(EntityServiceImpl::new(Arc::clone(&state)));
    let query_service = QueryServiceServer::new(QueryServiceImpl::new(Arc::clone(&state)));
    let relationship_service = RelationshipServiceServer::new(RelationshipServiceImpl::new(Arc::clone(&state)));
    let transaction_service = TransactionServiceServer::new(TransactionServiceImpl::new(Arc::clone(&state)));
    let temporal_service = TemporalServiceServer::new(TemporalServiceImpl::new(Arc::clone(&state)));
    let schema_service = SchemaServiceServer::new(SchemaServiceImpl::new(Arc::clone(&state)));
    let constraint_service = ConstraintServiceServer::new(ConstraintServiceImpl::new(Arc::clone(&state)));
    let health_service = HealthServer::new(HealthServiceImpl::new(Arc::clone(&state)));

    let addr = config.socket_addr();

    let mut builder = Server::builder();

    builder = builder.layer(LoggingLayer::new());
    builder = builder.layer(MetricsLayer::new());

    if let Some(rps) = config.limits.requests_per_second {
        builder = builder.layer(RateLimitLayer::new(rps));
    }

    if config.auth.enabled {
        builder = builder.layer(AuthLayer::new(true, Arc::clone(&token_store)));
    }

    if let Some(tls_config) = tls_manager.get_tonic_config().await? {
        builder = builder.tls_config(tls_config)?;
    }

    builder = builder
        .max_concurrent_streams(config.limits.max_concurrent_streams)
        .http2_keepalive_interval(Some(Duration::from_secs(30)))
        .http2_keepalive_timeout(Some(Duration::from_secs(10)));

    tracing::info!("Starting gRPC server on {}", addr);
    if config.tls.enabled {
        tracing::info!("TLS enabled{}", if config.tls.client_auth_required { " with mTLS" } else { "" });
    }
    if config.auth.enabled {
        tracing::info!("Authentication enabled");
    }

    let server = builder
        .add_service(entity_service)
        .add_service(query_service)
        .add_service(relationship_service)
        .add_service(transaction_service)
        .add_service(temporal_service)
        .add_service(schema_service)
        .add_service(constraint_service)
        .add_service(health_service)
        .serve_with_shutdown(addr, shutdown_signal(connection_pool, config.server.shutdown_timeout_secs));

    tracing::info!("ECSdb server ready");

    server.await?;

    tracing::info!("ECSdb server stopped");

    Ok(())
}

fn load_config(args: &Args) -> Result<ServerConfig, Box<dyn std::error::Error>> {
    let mut config = match &args.config {
        Some(path) => ServerConfig::from_file(path)?,
        None => ServerConfig::load()?,
    };

    if let Some(ref addr) = args.listen_addr {
        config.server.listen_addr = addr.clone();
    }
    if let Some(port) = args.port {
        config.server.grpc_port = port;
    }
    if let Some(ref dir) = args.data_dir {
        config.storage.data_dir = dir.clone();
    }
    if let Some(ref level) = args.log_level {
        config.logging.level = level.clone();
    }
    if args.tls {
        config.tls.enabled = true;
    }
    if let Some(ref cert) = args.tls_cert {
        config.tls.cert_path = Some(cert.clone());
    }
    if let Some(ref key) = args.tls_key {
        config.tls.key_path = Some(key.clone());
    }
    if args.auth {
        config.auth.enabled = true;
    }

    config.validate()?;

    Ok(config)
}

fn setup_logging(config: &ServerConfig) {
    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(&config.logging.level));

    if config.logging.json_format {
        tracing_subscriber::registry()
            .with(env_filter)
            .with(tracing_subscriber::fmt::layer().json())
            .init();
    } else {
        tracing_subscriber::registry()
            .with(env_filter)
            .with(tracing_subscriber::fmt::layer())
            .init();
    }
}

async fn initialize_storage(config: &ServerConfig) -> Result<ecsdb_storage::Storage, Box<dyn std::error::Error>> {
    std::fs::create_dir_all(&config.storage.data_dir)?;
    std::fs::create_dir_all(&config.storage.wal_dir)?;

    let storage = ecsdb_storage::Storage::open(ecsdb_storage::StorageConfig {
        data_dir: config.storage.data_dir.clone(),
        wal_dir: config.storage.wal_dir.clone(),
        sync_mode: match config.storage.sync_mode {
            crate::config::SyncMode::None => ecsdb_storage::SyncMode::None,
            crate::config::SyncMode::Normal => ecsdb_storage::SyncMode::Normal,
            crate::config::SyncMode::Full => ecsdb_storage::SyncMode::Full,
        },
        memtable_size: config.storage.memtable_size_mb * 1024 * 1024,
        buffer_pool_size: config.storage.buffer_pool_size_mb * 1024 * 1024,
    }).await?;

    tracing::info!("Storage initialized at {:?}", config.storage.data_dir);

    Ok(storage)
}

async fn initialize_query_engine(
    storage: &ecsdb_storage::Storage,
) -> Result<ecsdb_query::QueryEngine, Box<dyn std::error::Error>> {
    let engine = ecsdb_query::QueryEngine::new(storage.clone());
    tracing::info!("Query engine initialized");
    Ok(engine)
}

async fn initialize_schema_registry(
    storage: &ecsdb_storage::Storage,
) -> Result<ecsdb_schema::SchemaRegistry, Box<dyn std::error::Error>> {
    let registry = ecsdb_schema::SchemaRegistry::new(storage.clone());
    registry.load().await?;
    tracing::info!("Schema registry initialized");
    Ok(registry)
}

async fn initialize_constraint_manager(
    storage: &ecsdb_storage::Storage,
) -> Result<ecsdb_core::constraints::ConstraintManager, Box<dyn std::error::Error>> {
    let manager = ecsdb_core::constraints::ConstraintManager::new(storage.clone());
    manager.load().await?;
    tracing::info!("Constraint manager initialized");
    Ok(manager)
}

async fn shutdown_signal(connection_pool: Arc<ConnectionPool>, timeout_secs: u64) {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("Failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("Failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {
            tracing::info!("Received Ctrl+C, initiating shutdown");
        }
        _ = terminate => {
            tracing::info!("Received SIGTERM, initiating shutdown");
        }
    }

    tracing::info!("Starting graceful shutdown");
    connection_pool.start_draining().await;

    let timeout = Duration::from_secs(timeout_secs);
    if !connection_pool.wait_for_drain(timeout).await {
        tracing::warn!("Shutdown timeout, some connections may be dropped");
    }

    tracing::info!("Shutdown complete");
}
```

### Usage

```bash
./ecsdb-server --help

./ecsdb-server

./ecsdb-server --config /etc/ecsdb/config.toml

./ecsdb-server --listen-addr 0.0.0.0 --port 9420

./ecsdb-server --tls --tls-cert server.crt --tls-key server.key

ECSDB_LOG_LEVEL=debug ./ecsdb-server
```

### Implementation Notes
- Uses `clap` for argument parsing with derive macros
- Config precedence: CLI > Environment > File > Defaults
- Signal handling works on both Unix (SIGTERM) and Windows (Ctrl+C)
- Graceful shutdown waits for connections to drain
- Background tasks are spawned before server starts
- All services registered on single gRPC server
- Middleware layers applied in order: logging, metrics, rate limit, auth

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/main.rs` | Create | Server entry point |
| `ecsdb-server/Cargo.toml` | Modify | Add clap dependency |

## Testing Requirements
- [ ] Unit tests for config loading
- [ ] Tests for CLI argument parsing
- [ ] Integration tests for server startup
- [ ] Tests for graceful shutdown
- [ ] Tests for signal handling
- [ ] Manual testing with gRPC client

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Server starts and serves requests
- [ ] Graceful shutdown works
- [ ] All services accessible
- [ ] Documentation added
- [ ] Code reviewed
