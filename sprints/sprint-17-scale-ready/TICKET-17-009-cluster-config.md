# TICKET-17-009: ClusterConfig

## Summary
Implement `ClusterConfig` with `ClusterMode` enum (Standalone/Distributed) and `PartitionConfig`. This centralizes all cluster-related configuration for the database.

## Priority
High

## Estimated Effort
2 story points

## Technical Details

### Cluster Mode Enum

```rust
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;
use serde::{Deserialize, Serialize};

/// Operating mode for the database cluster
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ClusterMode {
    /// Single-node deployment, all data local
    Standalone,

    /// Multi-node distributed deployment
    Distributed {
        /// This node's identifier
        node_id: NodeId,

        /// This node's address for cluster communication
        bind_address: SocketAddr,

        /// Seed nodes for cluster discovery
        seed_nodes: Vec<SocketAddr>,

        /// Replication factor
        replication_factor: u8,
    },
}

impl Default for ClusterMode {
    fn default() -> Self {
        ClusterMode::Standalone
    }
}

impl ClusterMode {
    pub fn is_standalone(&self) -> bool {
        matches!(self, ClusterMode::Standalone)
    }

    pub fn is_distributed(&self) -> bool {
        matches!(self, ClusterMode::Distributed { .. })
    }

    pub fn node_id(&self) -> NodeId {
        match self {
            ClusterMode::Standalone => NodeId::local(),
            ClusterMode::Distributed { node_id, .. } => node_id.clone(),
        }
    }

    pub fn replication_factor(&self) -> u8 {
        match self {
            ClusterMode::Standalone => 1,
            ClusterMode::Distributed { replication_factor, .. } => *replication_factor,
        }
    }
}
```

### Partition Configuration

```rust
/// Configuration for partitioning
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartitionConfig {
    /// Number of virtual partitions
    /// Should be a power of 2, typically 256 or 1024
    pub num_partitions: u32,

    /// Virtual nodes per physical node for consistent hashing
    pub virtual_nodes_per_node: u32,

    /// Strategy for partition assignment
    pub assignment_strategy: PartitionAssignmentStrategy,

    /// Enable partition splitting when size exceeds threshold
    pub enable_auto_split: bool,

    /// Partition size threshold for splitting (bytes)
    pub split_threshold_bytes: u64,

    /// Maximum entities per partition before triggering split
    pub max_entities_per_partition: u64,
}

impl Default for PartitionConfig {
    fn default() -> Self {
        Self {
            num_partitions: 256,
            virtual_nodes_per_node: 150,
            assignment_strategy: PartitionAssignmentStrategy::ConsistentHashing,
            enable_auto_split: false,
            split_threshold_bytes: 1024 * 1024 * 1024, // 1 GB
            max_entities_per_partition: 10_000_000,
        }
    }
}

/// Strategy for assigning partitions to nodes
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartitionAssignmentStrategy {
    /// Ketama-style consistent hashing
    ConsistentHashing,

    /// Simple modulo-based assignment
    Modulo,

    /// Range-based partitioning (for ordered keys)
    Range,

    /// Manual partition assignment
    Manual,
}
```

### Full Cluster Configuration

```rust
/// Complete cluster configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterConfig {
    /// Cluster operating mode
    pub mode: ClusterMode,

    /// Partition configuration
    pub partitions: PartitionConfig,

    /// Storage configuration
    pub storage: StorageClusterConfig,

    /// Transaction configuration
    pub transactions: TransactionClusterConfig,

    /// Network configuration (distributed only)
    pub network: NetworkConfig,

    /// Health check configuration
    pub health: HealthConfig,
}

impl Default for ClusterConfig {
    fn default() -> Self {
        Self {
            mode: ClusterMode::Standalone,
            partitions: PartitionConfig::default(),
            storage: StorageClusterConfig::default(),
            transactions: TransactionClusterConfig::default(),
            network: NetworkConfig::default(),
            health: HealthConfig::default(),
        }
    }
}

/// Storage configuration for cluster
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageClusterConfig {
    /// Base data directory
    pub data_dir: PathBuf,

    /// WAL directory (can be separate for performance)
    pub wal_dir: Option<PathBuf>,

    /// Enable compression for storage
    pub enable_compression: bool,

    /// Compression algorithm
    pub compression: CompressionType,

    /// Block size for storage
    pub block_size: usize,

    /// Cache size per partition (bytes)
    pub cache_size_per_partition: usize,
}

impl Default for StorageClusterConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("data"),
            wal_dir: None,
            enable_compression: true,
            compression: CompressionType::Lz4,
            block_size: 4096,
            cache_size_per_partition: 64 * 1024 * 1024, // 64 MB
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompressionType {
    None,
    Lz4,
    Zstd,
    Snappy,
}

/// Transaction configuration for cluster
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransactionClusterConfig {
    /// Default isolation level
    pub default_isolation: IsolationLevel,

    /// Default transaction timeout
    pub default_timeout: Duration,

    /// Maximum concurrent transactions
    pub max_concurrent: usize,

    /// Enable distributed transactions (distributed mode only)
    pub enable_distributed_transactions: bool,

    /// 2PC timeout settings
    pub prepare_timeout: Duration,
    pub commit_timeout: Duration,
}

impl Default for TransactionClusterConfig {
    fn default() -> Self {
        Self {
            default_isolation: IsolationLevel::RepeatableRead,
            default_timeout: Duration::from_secs(30),
            max_concurrent: 10000,
            enable_distributed_transactions: true,
            prepare_timeout: Duration::from_secs(10),
            commit_timeout: Duration::from_secs(30),
        }
    }
}

/// Network configuration for distributed mode
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkConfig {
    /// Connection timeout
    pub connect_timeout: Duration,

    /// Request timeout
    pub request_timeout: Duration,

    /// Maximum connections per node
    pub max_connections_per_node: usize,

    /// Enable TLS
    pub enable_tls: bool,

    /// TLS certificate path
    pub tls_cert_path: Option<PathBuf>,

    /// TLS key path
    pub tls_key_path: Option<PathBuf>,

    /// Heartbeat interval
    pub heartbeat_interval: Duration,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(5),
            request_timeout: Duration::from_secs(30),
            max_connections_per_node: 10,
            enable_tls: false,
            tls_cert_path: None,
            tls_key_path: None,
            heartbeat_interval: Duration::from_secs(1),
        }
    }
}

/// Health check configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthConfig {
    /// Health check interval
    pub check_interval: Duration,

    /// Node timeout before marking unhealthy
    pub node_timeout: Duration,

    /// Number of failed checks before removal
    pub failure_threshold: u32,

    /// Number of successful checks before marking healthy
    pub success_threshold: u32,
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            check_interval: Duration::from_secs(1),
            node_timeout: Duration::from_secs(5),
            failure_threshold: 3,
            success_threshold: 2,
        }
    }
}
```

### Builder Pattern

```rust
impl ClusterConfig {
    /// Create standalone configuration
    pub fn standalone() -> Self {
        Self::default()
    }

    /// Create distributed configuration
    pub fn distributed(
        node_id: impl Into<String>,
        bind_address: SocketAddr,
        seed_nodes: Vec<SocketAddr>,
    ) -> Self {
        Self {
            mode: ClusterMode::Distributed {
                node_id: NodeId::new(node_id),
                bind_address,
                seed_nodes,
                replication_factor: 3,
            },
            ..Default::default()
        }
    }

    /// Set partition count
    pub fn with_partitions(mut self, count: u32) -> Self {
        self.partitions.num_partitions = count;
        self
    }

    /// Set data directory
    pub fn with_data_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.storage.data_dir = path.into();
        self
    }

    /// Enable compression
    pub fn with_compression(mut self, compression: CompressionType) -> Self {
        self.storage.enable_compression = true;
        self.storage.compression = compression;
        self
    }

    /// Set transaction timeout
    pub fn with_transaction_timeout(mut self, timeout: Duration) -> Self {
        self.transactions.default_timeout = timeout;
        self
    }

    /// Validate configuration
    pub fn validate(&self) -> Result<(), ConfigError> {
        // Partition count should be power of 2
        if !self.partitions.num_partitions.is_power_of_two() {
            return Err(ConfigError::InvalidPartitionCount(
                self.partitions.num_partitions
            ));
        }

        // Replication factor should not exceed cluster size for distributed
        if let ClusterMode::Distributed { replication_factor, seed_nodes, .. } = &self.mode {
            if *replication_factor as usize > seed_nodes.len() + 1 {
                return Err(ConfigError::InsufficientNodes {
                    required: *replication_factor as usize,
                    available: seed_nodes.len() + 1,
                });
            }
        }

        // Data directory should exist or be creatable
        if !self.storage.data_dir.exists() {
            std::fs::create_dir_all(&self.storage.data_dir)
                .map_err(|e| ConfigError::InvalidDataDir(e.to_string()))?;
        }

        Ok(())
    }

    /// Load from file
    pub fn from_file(path: impl AsRef<std::path::Path>) -> Result<Self, ConfigError> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| ConfigError::IoError(e.to_string()))?;

        let config: Self = toml::from_str(&content)
            .map_err(|e| ConfigError::ParseError(e.to_string()))?;

        config.validate()?;
        Ok(config)
    }

    /// Save to file
    pub fn to_file(&self, path: impl AsRef<std::path::Path>) -> Result<(), ConfigError> {
        let content = toml::to_string_pretty(self)
            .map_err(|e| ConfigError::ParseError(e.to_string()))?;

        std::fs::write(path, content)
            .map_err(|e| ConfigError::IoError(e.to_string()))?;

        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("Invalid partition count: {0} (must be power of 2)")]
    InvalidPartitionCount(u32),

    #[error("Insufficient nodes: need {required}, have {available}")]
    InsufficientNodes { required: usize, available: usize },

    #[error("Invalid data directory: {0}")]
    InvalidDataDir(String),

    #[error("IO error: {0}")]
    IoError(String),

    #[error("Parse error: {0}")]
    ParseError(String),
}
```

### Example TOML Configuration

```toml
[mode]
mode = "standalone"

# Or for distributed:
# [mode]
# mode = "distributed"
# node_id = "node-1"
# bind_address = "192.168.1.10:7000"
# seed_nodes = ["192.168.1.11:7000", "192.168.1.12:7000"]
# replication_factor = 3

[partitions]
num_partitions = 256
virtual_nodes_per_node = 150
assignment_strategy = "consistent_hashing"
enable_auto_split = false

[storage]
data_dir = "/var/lib/ecsdb/data"
enable_compression = true
compression = "lz4"
block_size = 4096
cache_size_per_partition = 67108864

[transactions]
default_isolation = "repeatable_read"
default_timeout_secs = 30
max_concurrent = 10000

[network]
connect_timeout_secs = 5
request_timeout_secs = 30
enable_tls = false

[health]
check_interval_secs = 1
node_timeout_secs = 5
failure_threshold = 3
```

## Acceptance Criteria
- [ ] `ClusterMode` enum with Standalone and Distributed variants
- [ ] `PartitionConfig` with virtual partition settings
- [ ] `ClusterConfig` combining all cluster settings
- [ ] Builder pattern for configuration construction
- [ ] TOML serialization/deserialization
- [ ] Configuration validation
- [ ] File loading and saving
- [ ] Default configurations for common scenarios
- [ ] Unit tests for validation and serialization

## Dependencies
- TICKET-17-001: PartitionMap Structure

## Blocked By
- None

## Notes
- Power-of-2 partitions enable efficient modulo with bitwise AND
- TOML chosen for human-readable configuration
- Validation ensures configuration is valid before use
- Serde enables both TOML and programmatic configuration
