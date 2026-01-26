# TICKET-16-010: Client Configuration

## Metadata
- **Sprint:** 16
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-16-001
- **Blocks:** TICKET-16-012

## Description
Implement comprehensive client configuration including connection settings, retry configuration, timeout settings, TLS options, and connection pooling parameters. Configuration should support builder pattern and environment variables.

## Acceptance Criteria
- [ ] ClientConfig struct with all settings
- [ ] ClientConfigBuilder with fluent API
- [ ] Connection timeout configuration
- [ ] Request timeout configuration
- [ ] Keepalive configuration
- [ ] TLS configuration (cert, key, CA)
- [ ] Retry configuration
- [ ] Pool configuration
- [ ] Environment variable overrides

## Technical Details

### Data Structures

```rust
// src/config.rs
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub connect_timeout_secs: u64,
    pub request_timeout_secs: u64,
    pub keepalive_interval_secs: u64,
    pub keepalive_timeout_secs: u64,
    pub tcp_nodelay: bool,
    pub auth_token: Option<String>,
    pub tls: Option<TlsConfig>,
    pub retry: RetryConfig,
    pub pool: PoolConfig,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            connect_timeout_secs: 10,
            request_timeout_secs: 30,
            keepalive_interval_secs: 30,
            keepalive_timeout_secs: 10,
            tcp_nodelay: true,
            auth_token: None,
            tls: None,
            retry: RetryConfig::default(),
            pool: PoolConfig::default(),
        }
    }
}

impl ClientConfig {
    pub fn builder() -> ClientConfigBuilder {
        ClientConfigBuilder::default()
    }

    pub fn from_env() -> Self {
        let mut config = Self::default();

        if let Ok(timeout) = std::env::var("ECSDB_CONNECT_TIMEOUT") {
            if let Ok(secs) = timeout.parse() {
                config.connect_timeout_secs = secs;
            }
        }

        if let Ok(timeout) = std::env::var("ECSDB_REQUEST_TIMEOUT") {
            if let Ok(secs) = timeout.parse() {
                config.request_timeout_secs = secs;
            }
        }

        if let Ok(token) = std::env::var("ECSDB_AUTH_TOKEN") {
            config.auth_token = Some(token);
        }

        if let Ok(cert) = std::env::var("ECSDB_TLS_CERT") {
            let tls = config.tls.get_or_insert(TlsConfig::default());
            tls.client_cert = Some(std::fs::read_to_string(cert).ok().unwrap_or_default());
        }

        if let Ok(key) = std::env::var("ECSDB_TLS_KEY") {
            let tls = config.tls.get_or_insert(TlsConfig::default());
            tls.client_key = Some(std::fs::read_to_string(key).ok().unwrap_or_default());
        }

        if let Ok(ca) = std::env::var("ECSDB_TLS_CA") {
            let tls = config.tls.get_or_insert(TlsConfig::default());
            tls.ca_cert = Some(std::fs::read_to_string(ca).ok().unwrap_or_default());
        }

        config
    }
}

#[derive(Debug, Clone, Default)]
pub struct TlsConfig {
    pub domain_name: Option<String>,
    pub ca_cert: Option<String>,
    pub client_cert: Option<String>,
    pub client_key: Option<String>,
}

impl TlsConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_ca_cert(mut self, ca_cert: impl Into<String>) -> Self {
        self.ca_cert = Some(ca_cert.into());
        self
    }

    pub fn with_client_cert(
        mut self,
        cert: impl Into<String>,
        key: impl Into<String>,
    ) -> Self {
        self.client_cert = Some(cert.into());
        self.client_key = Some(key.into());
        self
    }

    pub fn with_domain(mut self, domain: impl Into<String>) -> Self {
        self.domain_name = Some(domain.into());
        self
    }

    pub fn from_files(
        ca_path: impl AsRef<std::path::Path>,
        cert_path: impl AsRef<std::path::Path>,
        key_path: impl AsRef<std::path::Path>,
    ) -> std::io::Result<Self> {
        Ok(Self {
            domain_name: None,
            ca_cert: Some(std::fs::read_to_string(ca_path)?),
            client_cert: Some(std::fs::read_to_string(cert_path)?),
            client_key: Some(std::fs::read_to_string(key_path)?),
        })
    }
}

#[derive(Debug, Clone)]
pub struct RetryConfig {
    pub max_retries: u32,
    pub initial_backoff_ms: u64,
    pub max_backoff_ms: u64,
    pub backoff_multiplier: f64,
    pub retry_on_unavailable: bool,
    pub retry_on_timeout: bool,
    pub retry_on_rate_limit: bool,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_retries: 3,
            initial_backoff_ms: 100,
            max_backoff_ms: 10000,
            backoff_multiplier: 2.0,
            retry_on_unavailable: true,
            retry_on_timeout: true,
            retry_on_rate_limit: true,
        }
    }
}

impl RetryConfig {
    pub fn no_retry() -> Self {
        Self {
            max_retries: 0,
            ..Default::default()
        }
    }

    pub fn aggressive() -> Self {
        Self {
            max_retries: 5,
            initial_backoff_ms: 50,
            max_backoff_ms: 30000,
            backoff_multiplier: 2.0,
            retry_on_unavailable: true,
            retry_on_timeout: true,
            retry_on_rate_limit: true,
        }
    }

    pub fn calculate_backoff(&self, attempt: u32) -> Duration {
        if attempt == 0 {
            return Duration::from_millis(self.initial_backoff_ms);
        }

        let backoff = self.initial_backoff_ms as f64
            * self.backoff_multiplier.powi(attempt as i32);
        let capped = backoff.min(self.max_backoff_ms as f64) as u64;

        Duration::from_millis(capped)
    }
}

#[derive(Debug, Clone)]
pub struct PoolConfig {
    pub min_connections: usize,
    pub max_connections: usize,
    pub connection_timeout_secs: u64,
    pub idle_timeout_secs: u64,
    pub max_lifetime_secs: u64,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            min_connections: 1,
            max_connections: 10,
            connection_timeout_secs: 30,
            idle_timeout_secs: 600,
            max_lifetime_secs: 3600,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ClientConfigBuilder {
    config: ClientConfig,
}

impl ClientConfigBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn connect_timeout(mut self, secs: u64) -> Self {
        self.config.connect_timeout_secs = secs;
        self
    }

    pub fn request_timeout(mut self, secs: u64) -> Self {
        self.config.request_timeout_secs = secs;
        self
    }

    pub fn keepalive_interval(mut self, secs: u64) -> Self {
        self.config.keepalive_interval_secs = secs;
        self
    }

    pub fn keepalive_timeout(mut self, secs: u64) -> Self {
        self.config.keepalive_timeout_secs = secs;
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

    pub fn retry(mut self, retry_config: RetryConfig) -> Self {
        self.config.retry = retry_config;
        self
    }

    pub fn no_retry(mut self) -> Self {
        self.config.retry = RetryConfig::no_retry();
        self
    }

    pub fn max_retries(mut self, max: u32) -> Self {
        self.config.retry.max_retries = max;
        self
    }

    pub fn pool(mut self, pool_config: PoolConfig) -> Self {
        self.config.pool = pool_config;
        self
    }

    pub fn max_connections(mut self, max: usize) -> Self {
        self.config.pool.max_connections = max;
        self
    }

    pub fn build(self) -> ClientConfig {
        self.config
    }
}
```

### Usage Example

```rust
use ecsdb_client::{ClientConfig, ClientConfigBuilder, TlsConfig, RetryConfig};

fn main() {
    let config = ClientConfig::default();

    let config = ClientConfig::from_env();

    let config = ClientConfig::builder()
        .connect_timeout(10)
        .request_timeout(60)
        .auth_token("my-secret-token")
        .max_retries(5)
        .max_connections(20)
        .build();

    let tls = TlsConfig::new()
        .with_ca_cert(include_str!("../certs/ca.crt"))
        .with_client_cert(
            include_str!("../certs/client.crt"),
            include_str!("../certs/client.key"),
        )
        .with_domain("ecsdb.example.com");

    let config = ClientConfig::builder()
        .tls(tls)
        .build();

    let config = ClientConfig::builder()
        .retry(RetryConfig::aggressive())
        .build();
}
```

### Environment Variables

| Variable | Description |
|----------|-------------|
| ECSDB_CONNECT_TIMEOUT | Connection timeout in seconds |
| ECSDB_REQUEST_TIMEOUT | Request timeout in seconds |
| ECSDB_AUTH_TOKEN | Authentication token |
| ECSDB_TLS_CERT | Path to client certificate |
| ECSDB_TLS_KEY | Path to client key |
| ECSDB_TLS_CA | Path to CA certificate |

### Implementation Notes
- Builder pattern provides fluent configuration API
- Environment variables override defaults
- TlsConfig supports both inline certs and file paths
- RetryConfig provides exponential backoff calculation
- PoolConfig prepares for connection pooling
- Sensible defaults for all settings

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/config.rs` | Create | Configuration implementation |
| `ecsdb-client/src/lib.rs` | Modify | Export config types |

## Testing Requirements
- [ ] Unit tests for default values
- [ ] Tests for builder pattern
- [ ] Tests for environment variable loading
- [ ] Tests for TlsConfig file loading
- [ ] Tests for backoff calculation
- [ ] Tests for config validation

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Builder API is ergonomic
- [ ] Environment variables work
- [ ] Documentation added
- [ ] Code reviewed
