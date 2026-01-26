# TICKET-16-013: Client Builder

## Metadata
- **Sprint:** 16
- **Priority:** P1
- **Complexity:** S
- **Depends On:** TICKET-16-001, TICKET-16-002, TICKET-16-010
- **Blocks:** None

## Description
Implement a fluent builder API for configuring and constructing EcsDbClient instances. This provides an ergonomic way to configure all client options including connection settings, TLS, authentication, retry policies, and connection pooling.

## Acceptance Criteria
- [ ] EcsDbClientBuilder with fluent API
- [ ] All configuration options exposed
- [ ] Validation on build
- [ ] Sensible defaults
- [ ] TLS configuration helpers
- [ ] Multiple endpoint support
- [ ] Build produces configured client

## Technical Details

### Data Structures

```rust
// src/builder.rs
use std::time::Duration;

use crate::client::EcsDbClient;
use crate::config::{ClientConfig, TlsConfig, RetryConfig, PoolConfig};
use crate::error::{ClientError, ClientResult};

pub struct EcsDbClientBuilder {
    endpoints: Vec<String>,
    config: ClientConfig,
}

impl EcsDbClientBuilder {
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoints: vec![endpoint.into()],
            config: ClientConfig::default(),
        }
    }

    pub fn endpoints(mut self, endpoints: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.endpoints = endpoints.into_iter().map(Into::into).collect();
        self
    }

    pub fn add_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoints.push(endpoint.into());
        self
    }

    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.config.connect_timeout_secs = timeout.as_secs();
        self
    }

    pub fn connect_timeout_secs(mut self, secs: u64) -> Self {
        self.config.connect_timeout_secs = secs;
        self
    }

    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.config.request_timeout_secs = timeout.as_secs();
        self
    }

    pub fn request_timeout_secs(mut self, secs: u64) -> Self {
        self.config.request_timeout_secs = secs;
        self
    }

    pub fn keepalive(mut self, interval: Duration, timeout: Duration) -> Self {
        self.config.keepalive_interval_secs = interval.as_secs();
        self.config.keepalive_timeout_secs = timeout.as_secs();
        self
    }

    pub fn tcp_nodelay(mut self, enabled: bool) -> Self {
        self.config.tcp_nodelay = enabled;
        self
    }

    pub fn auth_token(mut self, token: impl Into<String>) -> Self {
        self.config.auth_token = Some(token.into());
        self
    }

    pub fn tls(mut self, tls_config: TlsConfig) -> Self {
        self.config.tls = Some(tls_config);
        self
    }

    pub fn tls_ca(mut self, ca_cert: impl Into<String>) -> Self {
        let tls = self.config.tls.get_or_insert(TlsConfig::default());
        tls.ca_cert = Some(ca_cert.into());
        self
    }

    pub fn tls_client_cert(
        mut self,
        cert: impl Into<String>,
        key: impl Into<String>,
    ) -> Self {
        let tls = self.config.tls.get_or_insert(TlsConfig::default());
        tls.client_cert = Some(cert.into());
        tls.client_key = Some(key.into());
        self
    }

    pub fn tls_domain(mut self, domain: impl Into<String>) -> Self {
        let tls = self.config.tls.get_or_insert(TlsConfig::default());
        tls.domain_name = Some(domain.into());
        self
    }

    #[cfg(feature = "tls")]
    pub fn tls_from_files(
        mut self,
        ca_path: impl AsRef<std::path::Path>,
        cert_path: impl AsRef<std::path::Path>,
        key_path: impl AsRef<std::path::Path>,
    ) -> std::io::Result<Self> {
        self.config.tls = Some(TlsConfig::from_files(ca_path, cert_path, key_path)?);
        Ok(self)
    }

    pub fn retry(mut self, retry_config: RetryConfig) -> Self {
        self.config.retry = retry_config;
        self
    }

    pub fn max_retries(mut self, max: u32) -> Self {
        self.config.retry.max_retries = max;
        self
    }

    pub fn no_retry(mut self) -> Self {
        self.config.retry = RetryConfig::no_retry();
        self
    }

    pub fn retry_backoff(
        mut self,
        initial: Duration,
        max: Duration,
        multiplier: f64,
    ) -> Self {
        self.config.retry.initial_backoff_ms = initial.as_millis() as u64;
        self.config.retry.max_backoff_ms = max.as_millis() as u64;
        self.config.retry.backoff_multiplier = multiplier;
        self
    }

    pub fn pool(mut self, pool_config: PoolConfig) -> Self {
        self.config.pool = pool_config;
        self
    }

    pub fn min_connections(mut self, min: usize) -> Self {
        self.config.pool.min_connections = min;
        self
    }

    pub fn max_connections(mut self, max: usize) -> Self {
        self.config.pool.max_connections = max;
        self
    }

    pub fn idle_timeout(mut self, timeout: Duration) -> Self {
        self.config.pool.idle_timeout_secs = timeout.as_secs();
        self
    }

    pub fn connection_lifetime(mut self, lifetime: Duration) -> Self {
        self.config.pool.max_lifetime_secs = lifetime.as_secs();
        self
    }

    pub fn config(mut self, config: ClientConfig) -> Self {
        self.config = config;
        self
    }

    fn validate(&self) -> ClientResult<()> {
        if self.endpoints.is_empty() {
            return Err(ClientError::invalid_argument("At least one endpoint required"));
        }

        for endpoint in &self.endpoints {
            if !endpoint.starts_with("http://") && !endpoint.starts_with("https://") {
                return Err(ClientError::invalid_argument(
                    format!("Invalid endpoint scheme: {}", endpoint)
                ));
            }
        }

        if let Some(ref tls) = self.config.tls {
            if tls.client_cert.is_some() != tls.client_key.is_some() {
                return Err(ClientError::invalid_argument(
                    "Both client cert and key must be provided for mTLS"
                ));
            }
        }

        if self.config.pool.min_connections > self.config.pool.max_connections {
            return Err(ClientError::invalid_argument(
                "min_connections cannot exceed max_connections"
            ));
        }

        Ok(())
    }

    pub async fn build(self) -> ClientResult<EcsDbClient> {
        self.validate()?;

        let endpoint = self.endpoints.first()
            .ok_or_else(|| ClientError::invalid_argument("No endpoint"))?;

        EcsDbClient::connect_with_config(endpoint, self.config).await
    }

    pub async fn build_with_pool(self) -> ClientResult<PooledEcsDbClient> {
        self.validate()?;

        let pool = crate::pool::ConnectionPool::new(
            self.endpoints.clone(),
            self.config.pool.clone(),
        ).await?;

        Ok(PooledEcsDbClient {
            pool,
            config: self.config,
        })
    }
}

pub struct PooledEcsDbClient {
    pool: crate::pool::ConnectionPool,
    config: ClientConfig,
}

impl PooledEcsDbClient {
    pub async fn get(&self) -> ClientResult<EcsDbClient> {
        let channel = self.pool.get().await?;
        Ok(EcsDbClient::from_channel((*channel).clone(), self.config.clone()))
    }

    pub fn config(&self) -> &ClientConfig {
        &self.config
    }

    pub async fn pool_size(&self) -> usize {
        self.pool.size().await
    }

    pub async fn healthy_count(&self) -> usize {
        self.pool.healthy_count().await
    }

    pub async fn close(&self) {
        self.pool.close().await
    }
}

impl EcsDbClient {
    pub fn builder(endpoint: impl Into<String>) -> EcsDbClientBuilder {
        EcsDbClientBuilder::new(endpoint)
    }

    pub(crate) fn from_channel(channel: tonic::transport::Channel, config: ClientConfig) -> Self {
        todo!("Implement from_channel")
    }
}
```

### Usage Example

```rust
use ecsdb_client::EcsDbClient;
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = EcsDbClient::builder("http://localhost:9420")
        .connect_timeout(Duration::from_secs(10))
        .request_timeout(Duration::from_secs(60))
        .auth_token("my-secret-token")
        .build()
        .await?;

    let client = EcsDbClient::builder("https://ecsdb.example.com:9420")
        .tls_ca(include_str!("certs/ca.crt"))
        .tls_client_cert(
            include_str!("certs/client.crt"),
            include_str!("certs/client.key"),
        )
        .tls_domain("ecsdb.example.com")
        .auth_token("secure-token")
        .max_retries(5)
        .build()
        .await?;

    let pool = EcsDbClient::builder("http://server1:9420")
        .add_endpoint("http://server2:9420")
        .add_endpoint("http://server3:9420")
        .min_connections(3)
        .max_connections(10)
        .idle_timeout(Duration::from_secs(300))
        .build_with_pool()
        .await?;

    let client = pool.get().await?;

    let client = EcsDbClient::builder("http://localhost:9420")
        .connect_timeout_secs(5)
        .request_timeout_secs(30)
        .keepalive(Duration::from_secs(30), Duration::from_secs(10))
        .tcp_nodelay(true)
        .no_retry()
        .build()
        .await?;

    Ok(())
}
```

### Implementation Notes
- Builder methods take ownership and return Self for chaining
- Validation runs at build time, not during configuration
- TLS helpers simplify common certificate configurations
- Duration and seconds variants for timeout methods
- Pool builder creates PooledEcsDbClient with connection pool
- Endpoints can be added one at a time or all at once
- Config method allows passing pre-built config

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/builder.rs` | Create | Client builder implementation |
| `ecsdb-client/src/lib.rs` | Modify | Export builder types |
| `ecsdb-client/src/client.rs` | Modify | Add builder() method |

## Testing Requirements
- [ ] Unit tests for builder methods
- [ ] Tests for validation
- [ ] Tests for TLS configuration
- [ ] Tests for pool configuration
- [ ] Integration tests for build()
- [ ] Tests for build_with_pool()

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Builder API is ergonomic
- [ ] Validation catches errors
- [ ] Documentation added
- [ ] Code reviewed
