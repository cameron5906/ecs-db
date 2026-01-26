# TICKET-16-002: Client Connection

## Metadata
- **Sprint:** 16
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-16-001, TICKET-15-015
- **Blocks:** TICKET-16-003, TICKET-16-004, TICKET-16-005, TICKET-16-006, TICKET-16-007, TICKET-16-008, TICKET-16-009

## Description
Implement the main EcsDbClient struct with connection establishment, TLS support, and authentication. This is the primary entry point for users of the client library.

## Acceptance Criteria
- [ ] EcsDbClient::connect() establishes connection
- [ ] Support for insecure and TLS connections
- [ ] Bearer token authentication
- [ ] Connection timeout configuration
- [ ] Keepalive configuration
- [ ] Connection state tracking
- [ ] Reconnection on connection loss
- [ ] Clean shutdown

## Technical Details

### Data Structures

```rust
// src/client.rs
use std::sync::Arc;
use std::time::Duration;
use tonic::transport::{Channel, Endpoint, Uri};
use tonic::metadata::MetadataValue;
use tonic::service::Interceptor;

use crate::config::ClientConfig;
use crate::error::{ClientError, ClientResult};
use crate::operations::*;
use ecsdb_proto::ecsdb::v1::{
    entity_service_client::EntityServiceClient,
    query_service_client::QueryServiceClient,
    relationship_service_client::RelationshipServiceClient,
    transaction_service_client::TransactionServiceClient,
    temporal_service_client::TemporalServiceClient,
    schema_service_client::SchemaServiceClient,
    constraint_service_client::ConstraintServiceClient,
    health_client::HealthClient,
};

#[derive(Clone)]
pub struct EcsDbClient {
    inner: Arc<ClientInner>,
}

struct ClientInner {
    channel: Channel,
    config: ClientConfig,
    entity_client: EntityServiceClient<AuthChannel>,
    query_client: QueryServiceClient<AuthChannel>,
    relationship_client: RelationshipServiceClient<AuthChannel>,
    transaction_client: TransactionServiceClient<AuthChannel>,
    temporal_client: TemporalServiceClient<AuthChannel>,
    schema_client: SchemaServiceClient<AuthChannel>,
    constraint_client: ConstraintServiceClient<AuthChannel>,
    health_client: HealthClient<AuthChannel>,
}

type AuthChannel = tonic::service::interceptor::InterceptedService<Channel, AuthInterceptor>;

#[derive(Clone)]
struct AuthInterceptor {
    token: Option<String>,
}

impl Interceptor for AuthInterceptor {
    fn call(&mut self, mut request: tonic::Request<()>) -> Result<tonic::Request<()>, tonic::Status> {
        if let Some(ref token) = self.token {
            let value = MetadataValue::try_from(format!("Bearer {}", token))
                .map_err(|_| tonic::Status::internal("Invalid auth token"))?;
            request.metadata_mut().insert("authorization", value);
        }
        Ok(request)
    }
}

impl EcsDbClient {
    pub async fn connect(addr: impl AsRef<str>) -> ClientResult<Self> {
        Self::connect_with_config(addr, ClientConfig::default()).await
    }

    pub async fn connect_with_config(
        addr: impl AsRef<str>,
        config: ClientConfig,
    ) -> ClientResult<Self> {
        let addr = addr.as_ref();
        let uri: Uri = addr.parse()
            .map_err(|e| ClientError::InvalidArgument(format!("Invalid URI: {}", e)))?;

        let mut endpoint = Endpoint::from(uri)
            .connect_timeout(Duration::from_secs(config.connect_timeout_secs))
            .timeout(Duration::from_secs(config.request_timeout_secs))
            .keep_alive_timeout(Duration::from_secs(config.keepalive_timeout_secs))
            .keep_alive_while_idle(true)
            .http2_keep_alive_interval(Duration::from_secs(config.keepalive_interval_secs));

        if config.tcp_nodelay {
            endpoint = endpoint.tcp_nodelay(true);
        }

        #[cfg(feature = "tls")]
        if let Some(ref tls_config) = config.tls {
            use tonic::transport::{Certificate, ClientTlsConfig, Identity};

            let mut tls = ClientTlsConfig::new();

            if let Some(ref domain) = tls_config.domain_name {
                tls = tls.domain_name(domain);
            }

            if let Some(ref ca_cert) = tls_config.ca_cert {
                let cert = Certificate::from_pem(ca_cert);
                tls = tls.ca_certificate(cert);
            }

            if let (Some(ref cert), Some(ref key)) = (&tls_config.client_cert, &tls_config.client_key) {
                let identity = Identity::from_pem(cert, key);
                tls = tls.identity(identity);
            }

            endpoint = endpoint.tls_config(tls)?;
        }

        let channel = endpoint.connect().await?;

        tracing::info!("Connected to ECSdb server at {}", addr);

        let auth_interceptor = AuthInterceptor {
            token: config.auth_token.clone(),
        };

        let entity_client = EntityServiceClient::with_interceptor(
            channel.clone(),
            auth_interceptor.clone(),
        );
        let query_client = QueryServiceClient::with_interceptor(
            channel.clone(),
            auth_interceptor.clone(),
        );
        let relationship_client = RelationshipServiceClient::with_interceptor(
            channel.clone(),
            auth_interceptor.clone(),
        );
        let transaction_client = TransactionServiceClient::with_interceptor(
            channel.clone(),
            auth_interceptor.clone(),
        );
        let temporal_client = TemporalServiceClient::with_interceptor(
            channel.clone(),
            auth_interceptor.clone(),
        );
        let schema_client = SchemaServiceClient::with_interceptor(
            channel.clone(),
            auth_interceptor.clone(),
        );
        let constraint_client = ConstraintServiceClient::with_interceptor(
            channel.clone(),
            auth_interceptor.clone(),
        );
        let health_client = HealthClient::with_interceptor(
            channel.clone(),
            auth_interceptor,
        );

        Ok(Self {
            inner: Arc::new(ClientInner {
                channel,
                config,
                entity_client,
                query_client,
                relationship_client,
                transaction_client,
                temporal_client,
                schema_client,
                constraint_client,
                health_client,
            }),
        })
    }

    pub fn config(&self) -> &ClientConfig {
        &self.inner.config
    }

    pub fn entity(&self) -> EntityOperations {
        EntityOperations::new(self.inner.entity_client.clone())
    }

    pub fn query(&self) -> QueryOperations {
        QueryOperations::new(self.inner.query_client.clone())
    }

    pub fn relationship(&self) -> RelationshipOperations {
        RelationshipOperations::new(self.inner.relationship_client.clone())
    }

    pub fn transaction(&self) -> TransactionOperations {
        TransactionOperations::new(self.inner.transaction_client.clone())
    }

    pub fn temporal(&self) -> TemporalOperations {
        TemporalOperations::new(self.inner.temporal_client.clone())
    }

    pub fn schema(&self) -> SchemaOperations {
        SchemaOperations::new(self.inner.schema_client.clone())
    }

    pub fn constraint(&self) -> ConstraintOperations {
        ConstraintOperations::new(self.inner.constraint_client.clone())
    }

    pub async fn health_check(&self) -> ClientResult<bool> {
        use ecsdb_proto::ecsdb::v1::{HealthCheckRequest, ServingStatus};

        let mut client = self.inner.health_client.clone();
        let response = client
            .check(HealthCheckRequest { service: String::new() })
            .await?;

        Ok(response.into_inner().status() == ServingStatus::ServingStatusServing)
    }

    pub async fn close(self) -> ClientResult<()> {
        drop(self.inner);
        Ok(())
    }
}

pub struct EcsDbClientBuilder {
    addr: String,
    config: ClientConfig,
}

impl EcsDbClientBuilder {
    pub fn new(addr: impl Into<String>) -> Self {
        Self {
            addr: addr.into(),
            config: ClientConfig::default(),
        }
    }

    pub fn with_auth_token(mut self, token: impl Into<String>) -> Self {
        self.config.auth_token = Some(token.into());
        self
    }

    pub fn with_connect_timeout(mut self, secs: u64) -> Self {
        self.config.connect_timeout_secs = secs;
        self
    }

    pub fn with_request_timeout(mut self, secs: u64) -> Self {
        self.config.request_timeout_secs = secs;
        self
    }

    #[cfg(feature = "tls")]
    pub fn with_tls(mut self, config: crate::config::TlsConfig) -> Self {
        self.config.tls = Some(config);
        self
    }

    pub fn with_retry_config(mut self, config: crate::config::RetryConfig) -> Self {
        self.config.retry = config;
        self
    }

    pub async fn connect(self) -> ClientResult<EcsDbClient> {
        EcsDbClient::connect_with_config(self.addr, self.config).await
    }
}
```

### Usage Example

```rust
use ecsdb_client::{EcsDbClient, EcsDbClientBuilder};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = EcsDbClient::connect("http://localhost:9420").await?;

    let healthy = client.health_check().await?;
    println!("Server healthy: {}", healthy);

    let client = EcsDbClientBuilder::new("https://ecsdb.example.com:9420")
        .with_auth_token("my-secret-token")
        .with_connect_timeout(10)
        .with_request_timeout(30)
        .connect()
        .await?;

    client.close().await?;

    Ok(())
}
```

### Implementation Notes
- Client is `Clone` and `Send + Sync` for sharing across tasks
- Auth interceptor adds bearer token to all requests
- TLS configuration requires `tls` feature
- Keepalive prevents connection timeout with idle connections
- Builder pattern provides fluent configuration API
- Operation methods return operation-specific structs

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/client.rs` | Create | Main client implementation |
| `ecsdb-client/src/lib.rs` | Modify | Export EcsDbClient |

## Testing Requirements
- [ ] Unit tests for URI parsing
- [ ] Tests for auth interceptor
- [ ] Integration tests for connect
- [ ] Tests for health check
- [ ] Tests for TLS configuration
- [ ] Tests for builder pattern

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Connection works with server
- [ ] TLS support works
- [ ] Auth token passed correctly
- [ ] Documentation added
- [ ] Code reviewed
