//! Configuration types for ECSdb.
//!
//! This module contains configuration structures for the database engine (EcsDbConfig),
//! server settings (ServerConfig), and related sub-configurations. All configurations
//! support serialization via serde and provide validation methods.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

use crate::error::{EcsDbError, Result};

/// Core database configuration
///
/// Contains all settings for database-level behavior including storage,
/// buffer management, WAL, checkpointing, and compaction.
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

    /// Compression configuration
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

// ============================================================================
// Default implementations
// ============================================================================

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

// ============================================================================
// Validation and utility methods
// ============================================================================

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

// ============================================================================
// Builder pattern
// ============================================================================

/// Builder for EcsDbConfig
#[derive(Debug, Default)]
pub struct EcsDbConfigBuilder {
    config: EcsDbConfig,
}

impl EcsDbConfigBuilder {
    /// Set the data directory
    pub fn data_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.data_dir = path.into();
        self
    }

    /// Set the page size
    pub fn page_size(mut self, size: usize) -> Self {
        self.config.page_size = size;
        self
    }

    /// Set the buffer pool size
    pub fn buffer_pool_size(mut self, pages: usize) -> Self {
        self.config.buffer_pool_size = pages;
        self
    }

    /// Build and validate the configuration
    pub fn build(self) -> Result<EcsDbConfig> {
        self.config.validate()?;
        Ok(self.config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config_is_valid() {
        let config = EcsDbConfig::default();
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_default_config_values() {
        let config = EcsDbConfig::default();
        assert_eq!(config.data_dir, PathBuf::from("./data"));
        assert_eq!(config.page_size, 16 * 1024);
        assert_eq!(config.buffer_pool_size, 1024);
        assert!(!config.buffer_pool_memory.is_some());
        assert_eq!(config.max_transactions, 100);
        assert_eq!(config.lock_timeout, Duration::from_secs(30));
        assert!(config.fsync_enabled);
        assert!(!config.direct_io);
    }

    #[test]
    fn test_config_serialization_deserialization() {
        let config = EcsDbConfig::default();
        let json = serde_json::to_string(&config).expect("serialization failed");
        let deserialized: EcsDbConfig =
            serde_json::from_str(&json).expect("deserialization failed");

        assert_eq!(deserialized.data_dir, config.data_dir);
        assert_eq!(deserialized.page_size, config.page_size);
        assert_eq!(deserialized.buffer_pool_size, config.buffer_pool_size);
    }

    #[test]
    fn test_page_size_validation_power_of_two() {
        let mut config = EcsDbConfig::default();
        config.page_size = 3000; // Not a power of 2
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_page_size_validation_minimum() {
        let mut config = EcsDbConfig::default();
        config.page_size = 2048; // Less than 4096
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_page_size_validation_valid_sizes() {
        for bits in 12..20 {
            let mut config = EcsDbConfig::default();
            config.page_size = 1 << bits; // 4KB, 8KB, 16KB, ..., 256KB
            assert!(config.validate().is_ok(), "page_size {} should be valid", config.page_size);
        }
    }

    #[test]
    fn test_buffer_pool_size_validation_minimum() {
        let mut config = EcsDbConfig::default();
        config.buffer_pool_size = 5; // Less than 16
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_buffer_pool_size_validation_valid() {
        let mut config = EcsDbConfig::default();
        config.buffer_pool_size = 16;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_wal_dir_uses_default_when_none() {
        let mut config = EcsDbConfig::default();
        config.data_dir = PathBuf::from("/data");
        config.wal.dir = None;
        assert_eq!(config.wal_dir(), PathBuf::from("/data/wal"));
    }

    #[test]
    fn test_wal_dir_uses_custom_when_set() {
        let mut config = EcsDbConfig::default();
        config.wal.dir = Some(PathBuf::from("/custom/wal"));
        assert_eq!(config.wal_dir(), PathBuf::from("/custom/wal"));
    }

    #[test]
    fn test_buffer_pool_bytes_uses_memory_when_set() {
        let mut config = EcsDbConfig::default();
        config.buffer_pool_memory = Some(100 * 1024 * 1024);
        assert_eq!(config.buffer_pool_bytes(), 100 * 1024 * 1024);
    }

    #[test]
    fn test_buffer_pool_bytes_calculates_from_pages() {
        let mut config = EcsDbConfig::default();
        config.page_size = 16 * 1024;
        config.buffer_pool_size = 1024;
        config.buffer_pool_memory = None;
        assert_eq!(config.buffer_pool_bytes(), 16 * 1024 * 1024);
    }

    #[test]
    fn test_builder_basic() {
        let config = EcsDbConfig::builder()
            .data_dir("/var/lib/ecsdb")
            .page_size(16 * 1024)
            .buffer_pool_size(1024)
            .build()
            .expect("build failed");

        assert_eq!(config.data_dir, PathBuf::from("/var/lib/ecsdb"));
        assert_eq!(config.page_size, 16 * 1024);
        assert_eq!(config.buffer_pool_size, 1024);
    }

    #[test]
    fn test_builder_validates_on_build() {
        let result = EcsDbConfig::builder()
            .page_size(3000) // Invalid
            .build();
        assert!(result.is_err());
    }

    #[test]
    fn test_default_wal_config() {
        let wal = WalConfig::default();
        assert!(wal.dir.is_none());
        assert_eq!(wal.segment_size, 64 * 1024 * 1024);
        assert_eq!(wal.max_wal_size, 1024 * 1024 * 1024);
        assert_eq!(wal.buffer_size, 64 * 1024);
    }

    #[test]
    fn test_default_checkpoint_config() {
        let checkpoint = CheckpointConfig::default();
        assert_eq!(checkpoint.interval, Duration::from_secs(300));
        assert_eq!(checkpoint.wal_threshold, 64 * 1024 * 1024);
        assert_eq!(checkpoint.dirty_page_threshold, 1000);
        assert!(checkpoint.incremental);
    }

    #[test]
    fn test_default_compaction_config() {
        let compaction = CompactionConfig::default();
        assert!(compaction.enabled);
        assert_eq!(compaction.interval, Duration::from_secs(60));
        assert_eq!(compaction.space_amplification_threshold, 2.0);
        assert_eq!(compaction.max_concurrent, 2);
    }

    #[test]
    fn test_default_compression_config() {
        let compression = CompressionConfig::default();
        assert!(compression.enabled);
        assert!(matches!(compression.algorithm, CompressionAlgorithm::Lz4));
        assert_eq!(compression.level, 1);
        assert_eq!(compression.min_size, 512);
    }

    #[test]
    fn test_default_server_config() {
        let server = ServerConfig::default();
        assert_eq!(server.listen_addr, "127.0.0.1");
        assert_eq!(server.port, 50051);
        assert_eq!(server.max_connections, 1000);
        assert_eq!(server.request_timeout, Duration::from_secs(30));
        assert_eq!(server.max_message_size, 4 * 1024 * 1024);
        assert!(server.tls.is_none());
        assert!(server.enable_reflection);
    }

    #[test]
    fn test_default_health_check_config() {
        let health = HealthCheckConfig::default();
        assert!(health.enabled);
        assert_eq!(health.interval, Duration::from_secs(10));
    }

    #[test]
    fn test_wal_sync_mode_default_is_sync_per_commit() {
        assert!(matches!(
            WalSyncMode::default(),
            WalSyncMode::SyncPerCommit
        ));
    }

    #[test]
    fn test_compression_algorithm_default_is_none() {
        assert!(matches!(
            CompressionAlgorithm::default(),
            CompressionAlgorithm::None
        ));
    }

    #[test]
    fn test_server_config_serialization() {
        let config = ServerConfig::default();
        let json = serde_json::to_string(&config).expect("serialization failed");
        let deserialized: ServerConfig =
            serde_json::from_str(&json).expect("deserialization failed");

        assert_eq!(deserialized.listen_addr, config.listen_addr);
        assert_eq!(deserialized.port, config.port);
        assert_eq!(deserialized.max_connections, config.max_connections);
    }

    #[test]
    fn test_tls_config_serialization() {
        let tls = TlsConfig {
            cert_path: PathBuf::from("/etc/certs/server.crt"),
            key_path: PathBuf::from("/etc/certs/server.key"),
            ca_cert_path: Some(PathBuf::from("/etc/certs/ca.crt")),
            require_client_cert: true,
        };
        let json = serde_json::to_string(&tls).expect("serialization failed");
        let deserialized: TlsConfig =
            serde_json::from_str(&json).expect("deserialization failed");

        assert_eq!(deserialized.cert_path, tls.cert_path);
        assert_eq!(deserialized.key_path, tls.key_path);
        assert_eq!(deserialized.ca_cert_path, tls.ca_cert_path);
        assert_eq!(deserialized.require_client_cert, tls.require_client_cert);
    }

    #[test]
    fn test_error_message_invalid_page_size() {
        let mut config = EcsDbConfig::default();
        config.page_size = 3000;
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("page_size"));
        assert!(err.to_string().contains("power of 2"));
    }

    #[test]
    fn test_error_message_invalid_buffer_pool() {
        let mut config = EcsDbConfig::default();
        config.buffer_pool_size = 5;
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("buffer_pool_size"));
        assert!(err.to_string().contains("at least 16"));
    }
}
