# TICKET-15-010: Server Configuration

## Metadata
- **Sprint:** 15
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-15-002
- **Blocks:** TICKET-15-011, TICKET-15-012, TICKET-15-013, TICKET-15-015

## Description
Implement comprehensive server configuration for ECSdb including listen address, connection limits, TLS settings, authentication options, and storage paths. Configuration should support file-based config, environment variables, and command-line arguments with proper precedence.

## Acceptance Criteria
- [ ] Configuration struct with all server settings
- [ ] TOML config file parsing
- [ ] Environment variable overrides (ECSDB_* prefix)
- [ ] Command-line argument parsing
- [ ] Proper precedence: CLI > ENV > File > Defaults
- [ ] Validation of all configuration values
- [ ] TLS configuration (cert path, key path, CA path)
- [ ] Authentication configuration
- [ ] Sensible defaults for all optional settings

## Technical Details

### Data Structures

```rust
// src/config.rs
use std::path::{Path, PathBuf};
use std::net::SocketAddr;
use std::time::Duration;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    #[serde(flatten)]
    pub server: ServerSettings,

    #[serde(flatten)]
    pub storage: StorageSettings,

    #[serde(flatten)]
    pub tls: TlsSettings,

    #[serde(flatten)]
    pub auth: AuthSettings,

    #[serde(flatten)]
    pub limits: LimitSettings,

    #[serde(flatten)]
    pub logging: LoggingSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerSettings {
    #[serde(default = "default_listen_addr")]
    pub listen_addr: String,

    #[serde(default = "default_grpc_port")]
    pub grpc_port: u16,

    #[serde(default)]
    pub metrics_addr: Option<String>,

    #[serde(default = "default_shutdown_timeout")]
    pub shutdown_timeout_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageSettings {
    #[serde(default = "default_data_dir")]
    pub data_dir: PathBuf,

    #[serde(default = "default_wal_dir")]
    pub wal_dir: PathBuf,

    #[serde(default = "default_sync_mode")]
    pub sync_mode: SyncMode,

    #[serde(default = "default_memtable_size")]
    pub memtable_size_mb: usize,

    #[serde(default = "default_buffer_pool_size")]
    pub buffer_pool_size_mb: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TlsSettings {
    #[serde(default)]
    pub enabled: bool,

    pub cert_path: Option<PathBuf>,

    pub key_path: Option<PathBuf>,

    pub ca_path: Option<PathBuf>,

    #[serde(default)]
    pub client_auth_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthSettings {
    #[serde(default)]
    pub enabled: bool,

    #[serde(default)]
    pub tokens: Vec<AuthToken>,

    pub token_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthToken {
    pub token: String,
    pub name: String,
    #[serde(default)]
    pub permissions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LimitSettings {
    #[serde(default = "default_max_connections")]
    pub max_connections: usize,

    #[serde(default = "default_max_concurrent_streams")]
    pub max_concurrent_streams: u32,

    #[serde(default = "default_max_message_size")]
    pub max_message_size_mb: usize,

    #[serde(default = "default_rate_limit")]
    pub requests_per_second: Option<u32>,

    #[serde(default = "default_connection_timeout")]
    pub connection_timeout_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingSettings {
    #[serde(default = "default_log_level")]
    pub level: String,

    #[serde(default)]
    pub json_format: bool,

    pub log_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SyncMode {
    None,
    Normal,
    Full,
}

fn default_listen_addr() -> String { "0.0.0.0".to_string() }
fn default_grpc_port() -> u16 { 9420 }
fn default_shutdown_timeout() -> u64 { 30 }
fn default_data_dir() -> PathBuf { PathBuf::from("./data") }
fn default_wal_dir() -> PathBuf { PathBuf::from("./data/wal") }
fn default_sync_mode() -> SyncMode { SyncMode::Normal }
fn default_memtable_size() -> usize { 64 }
fn default_buffer_pool_size() -> usize { 256 }
fn default_max_connections() -> usize { 1000 }
fn default_max_concurrent_streams() -> u32 { 100 }
fn default_max_message_size() -> usize { 16 }
fn default_rate_limit() -> Option<u32> { None }
fn default_connection_timeout() -> u64 { 60 }
fn default_log_level() -> String { "info".to_string() }

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            server: ServerSettings::default(),
            storage: StorageSettings::default(),
            tls: TlsSettings::default(),
            auth: AuthSettings::default(),
            limits: LimitSettings::default(),
            logging: LoggingSettings::default(),
        }
    }
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            listen_addr: default_listen_addr(),
            grpc_port: default_grpc_port(),
            metrics_addr: None,
            shutdown_timeout_secs: default_shutdown_timeout(),
        }
    }
}

impl Default for StorageSettings {
    fn default() -> Self {
        Self {
            data_dir: default_data_dir(),
            wal_dir: default_wal_dir(),
            sync_mode: default_sync_mode(),
            memtable_size_mb: default_memtable_size(),
            buffer_pool_size_mb: default_buffer_pool_size(),
        }
    }
}

impl Default for TlsSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            cert_path: None,
            key_path: None,
            ca_path: None,
            client_auth_required: false,
        }
    }
}

impl Default for AuthSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            tokens: Vec::new(),
            token_file: None,
        }
    }
}

impl Default for LimitSettings {
    fn default() -> Self {
        Self {
            max_connections: default_max_connections(),
            max_concurrent_streams: default_max_concurrent_streams(),
            max_message_size_mb: default_max_message_size(),
            requests_per_second: default_rate_limit(),
            connection_timeout_secs: default_connection_timeout(),
        }
    }
}

impl Default for LoggingSettings {
    fn default() -> Self {
        Self {
            level: default_log_level(),
            json_format: false,
            log_file: None,
        }
    }
}

impl ServerConfig {
    pub fn load() -> Result<Self, ConfigError> {
        let mut config = Self::default();

        if let Some(config_path) = Self::find_config_file() {
            config = config.merge_file(&config_path)?;
        }

        config = config.merge_env()?;

        config.validate()?;

        Ok(config)
    }

    pub fn from_file(path: &Path) -> Result<Self, ConfigError> {
        let contents = std::fs::read_to_string(path)
            .map_err(|e| ConfigError::FileRead(path.to_path_buf(), e))?;

        let config: Self = toml::from_str(&contents)
            .map_err(|e| ConfigError::Parse(e.to_string()))?;

        config.validate()?;

        Ok(config)
    }

    fn find_config_file() -> Option<PathBuf> {
        let locations = [
            PathBuf::from("ecsdb.toml"),
            PathBuf::from("/etc/ecsdb/ecsdb.toml"),
            dirs::config_dir().map(|p| p.join("ecsdb/ecsdb.toml")).unwrap_or_default(),
        ];

        locations.into_iter().find(|p| p.exists())
    }

    fn merge_file(mut self, path: &Path) -> Result<Self, ConfigError> {
        let file_config = Self::from_file(path)?;

        if !file_config.server.listen_addr.is_empty() {
            self.server.listen_addr = file_config.server.listen_addr;
        }

        self
    }

    fn merge_env(mut self) -> Result<Self, ConfigError> {
        if let Ok(addr) = std::env::var("ECSDB_LISTEN_ADDR") {
            self.server.listen_addr = addr;
        }
        if let Ok(port) = std::env::var("ECSDB_GRPC_PORT") {
            self.server.grpc_port = port.parse()
                .map_err(|_| ConfigError::InvalidValue("ECSDB_GRPC_PORT".to_string()))?;
        }
        if let Ok(dir) = std::env::var("ECSDB_DATA_DIR") {
            self.storage.data_dir = PathBuf::from(dir);
        }
        if let Ok(dir) = std::env::var("ECSDB_WAL_DIR") {
            self.storage.wal_dir = PathBuf::from(dir);
        }
        if let Ok(val) = std::env::var("ECSDB_TLS_ENABLED") {
            self.tls.enabled = val.parse().unwrap_or(false);
        }
        if let Ok(path) = std::env::var("ECSDB_TLS_CERT") {
            self.tls.cert_path = Some(PathBuf::from(path));
        }
        if let Ok(path) = std::env::var("ECSDB_TLS_KEY") {
            self.tls.key_path = Some(PathBuf::from(path));
        }
        if let Ok(val) = std::env::var("ECSDB_AUTH_ENABLED") {
            self.auth.enabled = val.parse().unwrap_or(false);
        }
        if let Ok(level) = std::env::var("ECSDB_LOG_LEVEL") {
            self.logging.level = level;
        }

        Ok(self)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        self.server.listen_addr.parse::<std::net::IpAddr>()
            .map_err(|_| ConfigError::InvalidValue(
                format!("Invalid listen_addr: {}", self.server.listen_addr)
            ))?;

        if self.tls.enabled {
            if self.tls.cert_path.is_none() {
                return Err(ConfigError::MissingRequired("TLS cert_path required when TLS enabled".to_string()));
            }
            if self.tls.key_path.is_none() {
                return Err(ConfigError::MissingRequired("TLS key_path required when TLS enabled".to_string()));
            }
        }

        if self.limits.memtable_size_mb == 0 {
            return Err(ConfigError::InvalidValue("memtable_size_mb must be > 0".to_string()));
        }

        if self.limits.buffer_pool_size_mb == 0 {
            return Err(ConfigError::InvalidValue("buffer_pool_size_mb must be > 0".to_string()));
        }

        Ok(())
    }

    pub fn socket_addr(&self) -> SocketAddr {
        format!("{}:{}", self.server.listen_addr, self.server.grpc_port)
            .parse()
            .expect("Invalid socket address")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("Failed to read config file {0}: {1}")]
    FileRead(PathBuf, std::io::Error),

    #[error("Failed to parse config: {0}")]
    Parse(String),

    #[error("Invalid configuration value: {0}")]
    InvalidValue(String),

    #[error("Missing required configuration: {0}")]
    MissingRequired(String),
}
```

### Example Configuration File

```toml
# ecsdb.toml

[server]
listen_addr = "0.0.0.0"
grpc_port = 9420
metrics_addr = "0.0.0.0:9421"
shutdown_timeout_secs = 30

[storage]
data_dir = "/var/lib/ecsdb/data"
wal_dir = "/var/lib/ecsdb/wal"
sync_mode = "normal"
memtable_size_mb = 128
buffer_pool_size_mb = 512

[tls]
enabled = true
cert_path = "/etc/ecsdb/server.crt"
key_path = "/etc/ecsdb/server.key"
ca_path = "/etc/ecsdb/ca.crt"
client_auth_required = false

[auth]
enabled = true
token_file = "/etc/ecsdb/tokens.json"

[limits]
max_connections = 1000
max_concurrent_streams = 100
max_message_size_mb = 16
requests_per_second = 10000
connection_timeout_secs = 60

[logging]
level = "info"
json_format = true
log_file = "/var/log/ecsdb/server.log"
```

### Environment Variables
| Variable | Description |
|----------|-------------|
| ECSDB_LISTEN_ADDR | Server listen address |
| ECSDB_GRPC_PORT | gRPC port |
| ECSDB_DATA_DIR | Data directory path |
| ECSDB_WAL_DIR | WAL directory path |
| ECSDB_TLS_ENABLED | Enable TLS (true/false) |
| ECSDB_TLS_CERT | TLS certificate path |
| ECSDB_TLS_KEY | TLS key path |
| ECSDB_AUTH_ENABLED | Enable authentication |
| ECSDB_LOG_LEVEL | Log level (trace/debug/info/warn/error) |

### Implementation Notes
- Use `toml` crate for config file parsing
- Use `dirs` crate for platform-specific config locations
- Validation runs after all merges complete
- TLS settings are optional but validated together
- Auth can use inline tokens or external file
- Metrics endpoint is optional

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/config.rs` | Create | Configuration implementation |
| `ecsdb-server/Cargo.toml` | Modify | Add toml, dirs dependencies |

## Testing Requirements
- [ ] Unit tests for default values
- [ ] Unit tests for TOML parsing
- [ ] Unit tests for environment variable merging
- [ ] Unit tests for validation
- [ ] Tests for config file discovery
- [ ] Tests for TLS configuration validation
- [ ] Tests for precedence ordering

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] All settings configurable
- [ ] Validation is comprehensive
- [ ] Documentation added
- [ ] Code reviewed
