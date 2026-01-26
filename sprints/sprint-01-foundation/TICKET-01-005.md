# TICKET-01-005: Configuration Types

## Metadata
- **Sprint:** 01
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-01-002, TICKET-01-004
- **Blocks:** Future storage and server initialization

## Description
Define configuration structures for ECSdb including database configuration (storage settings, buffer pool, WAL) and server configuration (network, gRPC settings). All configurations should have sensible defaults and support serialization for file-based configuration.

## Acceptance Criteria
- [x] EcsDbConfig struct defined with all storage-related fields
- [x] ServerConfig struct defined with network settings
- [x] Default trait implemented with production-ready defaults
- [x] Serde serialization/deserialization support
- [x] Configuration validation methods
- [x] Builder pattern for ergonomic construction

## Technical Details

### Data Structures
```rust
// ecsdb-core/src/config.rs
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

use crate::error::{EcsDbError, Result};

/// Core database configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EcsDbConfig {
    /// Directory for data files
    pub data_dir: PathBuf,

    /// Page size in bytes (must be power of 2, default 16KB)
    pub page_size: usize,

    /// Buffer pool size in number of pages
    pub buffer_pool_size: usize,

    /// Maximum buffer pool memory in bytes (alternative to page count)
    pub buffer_pool_memory: Option<usize>,

    /// WAL configuration
    pub wal: WalConfig,

    /// Checkpoint configuration
    pub checkpoint: CheckpointConfig,

    /// Compaction configuration
    pub compaction: CompactionConfig,

    /// Maximum concurrent transactions
    pub max_transactions: usize,

    /// Lock timeout duration
    pub lock_timeout: Duration,

    /// Enable fsync for durability (disable only for testing)
    pub fsync_enabled: bool,

    /// Enable direct I/O (O_DIRECT on Linux)
    pub direct_io: bool,

    /// Compression algorithm for pages
    pub compression: CompressionConfig,
}

/// Write-Ahead Log configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalConfig {
    /// WAL directory (defaults to data_dir/wal)
    pub dir: Option<PathBuf>,

    /// WAL segment size in bytes
    pub segment_size: usize,

    /// Sync mode for WAL writes
    pub sync_mode: WalSyncMode,

    /// Maximum WAL size before forcing checkpoint
    pub max_wal_size: usize,

    /// WAL buffer size for batching writes
    pub buffer_size: usize,
}

/// WAL synchronization mode
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
pub enum WalSyncMode {
    /// Sync after every commit (safest, slowest)
    #[default]
    SyncPerCommit,
    /// Sync after every write
    SyncPerWrite,
    /// Batch syncs on interval
    SyncPeriodic,
    /// No sync (fastest, data loss on crash)
    NoSync,
}

/// Checkpoint configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointConfig {
    /// Checkpoint interval
    pub interval: Duration,

    /// Checkpoint after this many WAL bytes
    pub wal_threshold: usize,

    /// Maximum dirty pages before checkpoint
    pub dirty_page_threshold: usize,

    /// Use incremental checkpointing
    pub incremental: bool,
}

/// Compaction configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionConfig {
    /// Enable background compaction
    pub enabled: bool,

    /// Compaction check interval
    pub interval: Duration,

    /// Space amplification threshold to trigger compaction
    pub space_amplification_threshold: f64,

    /// Maximum concurrent compaction tasks
    pub max_concurrent: usize,
}

/// Compression configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompressionConfig {
    /// Enable compression
    pub enabled: bool,

    /// Compression algorithm
    pub algorithm: CompressionAlgorithm,

    /// Compression level (algorithm-specific)
    pub level: u32,

    /// Minimum size to compress (smaller values stored uncompressed)
    pub min_size: usize,
}

/// Supported compression algorithms
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
pub enum CompressionAlgorithm {
    #[default]
    None,
    Lz4,
    Zstd,
}

/// Server configuration for gRPC and networking
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    /// Listen address for gRPC
    pub listen_addr: String,

    /// gRPC server port
    pub port: u16,

    /// Maximum concurrent connections
    pub max_connections: usize,

    /// Request timeout
    pub request_timeout: Duration,

    /// Maximum message size in bytes
    pub max_message_size: usize,

    /// TLS configuration
    pub tls: Option<TlsConfig>,

    /// Enable reflection service
    pub enable_reflection: bool,

    /// Health check configuration
    pub health_check: HealthCheckConfig,
}

/// TLS configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TlsConfig {
    /// Path to certificate file
    pub cert_path: PathBuf,

    /// Path to private key file
    pub key_path: PathBuf,

    /// Path to CA certificate for client verification
    pub ca_cert_path: Option<PathBuf>,

    /// Require client certificates
    pub require_client_cert: bool,
}

/// Health check configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthCheckConfig {
    /// Enable health check endpoint
    pub enabled: bool,

    /// Health check interval
    pub interval: Duration,
}

impl Default for EcsDbConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("./data"),
            page_size: 16 * 1024, // 16KB
            buffer_pool_size: 1024, // 1024 pages = 16MB with 16KB pages
            buffer_pool_memory: None,
            wal: WalConfig::default(),
            checkpoint: CheckpointConfig::default(),
            compaction: CompactionConfig::default(),
            max_transactions: 100,
            lock_timeout: Duration::from_secs(30),
            fsync_enabled: true,
            direct_io: false,
            compression: CompressionConfig::default(),
        }
    }
}

impl Default for WalConfig {
    fn default() -> Self {
        Self {
            dir: None,
            segment_size: 64 * 1024 * 1024, // 64MB
            sync_mode: WalSyncMode::SyncPerCommit,
            max_wal_size: 1024 * 1024 * 1024, // 1GB
            buffer_size: 64 * 1024, // 64KB
        }
    }
}

impl Default for CheckpointConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(300), // 5 minutes
            wal_threshold: 64 * 1024 * 1024, // 64MB
            dirty_page_threshold: 1000,
            incremental: true,
        }
    }
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval: Duration::from_secs(60),
            space_amplification_threshold: 2.0,
            max_concurrent: 2,
        }
    }
}

impl Default for CompressionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            algorithm: CompressionAlgorithm::Lz4,
            level: 1,
            min_size: 512,
        }
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen_addr: "127.0.0.1".to_string(),
            port: 50051,
            max_connections: 1000,
            request_timeout: Duration::from_secs(30),
            max_message_size: 4 * 1024 * 1024, // 4MB
            tls: None,
            enable_reflection: true,
            health_check: HealthCheckConfig::default(),
        }
    }
}

impl Default for HealthCheckConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval: Duration::from_secs(10),
        }
    }
}

impl EcsDbConfig {
    /// Create a new configuration builder
    pub fn builder() -> EcsDbConfigBuilder {
        EcsDbConfigBuilder::default()
    }

    /// Validate the configuration
    pub fn validate(&self) -> Result<()> {
        // Page size must be power of 2
        if !self.page_size.is_power_of_two() {
            return Err(EcsDbError::InvalidConfig {
                field: "page_size".to_string(),
                value: self.page_size.to_string(),
                reason: "must be a power of 2".to_string(),
            });
        }

        // Page size must be at least 4KB
        if self.page_size < 4096 {
            return Err(EcsDbError::InvalidConfig {
                field: "page_size".to_string(),
                value: self.page_size.to_string(),
                reason: "must be at least 4096 bytes".to_string(),
            });
        }

        // Buffer pool must have at least 16 pages
        if self.buffer_pool_size < 16 {
            return Err(EcsDbError::InvalidConfig {
                field: "buffer_pool_size".to_string(),
                value: self.buffer_pool_size.to_string(),
                reason: "must be at least 16 pages".to_string(),
            });
        }

        Ok(())
    }

    /// Get the effective WAL directory
    pub fn wal_dir(&self) -> PathBuf {
        self.wal
            .dir
            .clone()
            .unwrap_or_else(|| self.data_dir.join("wal"))
    }

    /// Get the total buffer pool memory in bytes
    pub fn buffer_pool_bytes(&self) -> usize {
        self.buffer_pool_memory
            .unwrap_or(self.buffer_pool_size * self.page_size)
    }
}

/// Builder for EcsDbConfig
#[derive(Debug, Default)]
pub struct EcsDbConfigBuilder {
    config: EcsDbConfig,
}

impl EcsDbConfigBuilder {
    pub fn data_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.data_dir = path.into();
        self
    }

    pub fn page_size(mut self, size: usize) -> Self {
        self.config.page_size = size;
        self
    }

    pub fn buffer_pool_size(mut self, pages: usize) -> Self {
        self.config.buffer_pool_size = pages;
        self
    }

    pub fn build(self) -> Result<EcsDbConfig> {
        self.config.validate()?;
        Ok(self.config)
    }
}
```

### Implementation Notes
- Use Duration instead of raw milliseconds for time values
- PathBuf for all file paths to support cross-platform
- Optional fields use Option<T> rather than sentinel values
- Builder pattern allows incremental construction with validation
- Default values are production-appropriate, not development shortcuts

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| ecsdb-core/src/config.rs | Create | Configuration type definitions |
| ecsdb-core/src/lib.rs | Modify | Add config module export |

## Testing Requirements
- [x] Default configuration is valid
- [x] Configuration serializes/deserializes correctly
- [x] Validation catches invalid page sizes
- [x] Validation catches invalid buffer pool sizes
- [x] Builder pattern works correctly
- [x] wal_dir() returns correct paths

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass
- [x] Documentation added
- [x] Default values reviewed for production use
