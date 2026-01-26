//! Comprehensive fjall configuration for ECSdb.
//!
//! This module provides [`FjallConfig`], which centralizes all fjall tuning
//! decisions for optimal ECSdb performance. It includes sensible defaults
//! and presets for common workload patterns.
//!
//! # Configuration Tiers
//!
//! | Scale | Entities | Memory Budget | Recommended Preset |
//! |-------|----------|---------------|-------------------|
//! | Small | <1M | 512MB | Default |
//! | Medium | 1-10M | 2GB | Default |
//! | Large | 10-100M | 8GB | LargeScale |
//! | XLarge | 100M+ | 32GB+ | LargeScale (customized) |
//!
//! # Compression Strategy
//!
//! Data is compressed differently based on age/temperature:
//! - **Hot (L0-L1)**: LZ4 for fast access (~500 MB/s, 2.1x ratio)
//! - **Warm (L2-L3)**: ZSTD level 3 (~300 MB/s, 2.8x ratio)
//! - **Cold (L4+)**: ZSTD level 9 (~50 MB/s, 3.2x ratio)

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Compression algorithm options.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum CompressionAlgorithm {
    /// No compression (fastest writes, largest storage)
    #[default]
    None,
    /// LZ4 compression (fast, moderate compression)
    Lz4,
    /// Zstd compression (slower, better compression)
    Zstd,
}

impl fmt::Display for CompressionAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompressionAlgorithm::None => write!(f, "none"),
            CompressionAlgorithm::Lz4 => write!(f, "lz4"),
            CompressionAlgorithm::Zstd => write!(f, "zstd"),
        }
    }
}

/// Compression configuration for a data tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompressionConfig {
    /// The compression algorithm to use.
    pub algorithm: CompressionAlgorithm,
    /// Algorithm-specific compression level.
    /// - LZ4: 1-16 (default 1)
    /// - Zstd: 1-22 (default 3)
    pub level: i32,
}

impl CompressionConfig {
    /// Creates a new compression config.
    pub const fn new(algorithm: CompressionAlgorithm, level: i32) -> Self {
        Self { algorithm, level }
    }

    /// No compression.
    pub const fn none() -> Self {
        Self {
            algorithm: CompressionAlgorithm::None,
            level: 0,
        }
    }

    /// LZ4 compression with default level (fast).
    pub const fn lz4() -> Self {
        Self {
            algorithm: CompressionAlgorithm::Lz4,
            level: 1,
        }
    }

    /// LZ4 compression with specified level.
    pub const fn lz4_level(level: i32) -> Self {
        Self {
            algorithm: CompressionAlgorithm::Lz4,
            level,
        }
    }

    /// Zstd compression with default level (balanced).
    pub const fn zstd() -> Self {
        Self {
            algorithm: CompressionAlgorithm::Zstd,
            level: 3,
        }
    }

    /// Zstd compression with specified level.
    pub const fn zstd_level(level: i32) -> Self {
        Self {
            algorithm: CompressionAlgorithm::Zstd,
            level,
        }
    }
}

impl Default for CompressionConfig {
    fn default() -> Self {
        Self::lz4()
    }
}

/// Configuration presets for common workload patterns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConfigPreset {
    /// Balanced configuration for mixed read/write workloads.
    /// Suitable for most use cases with moderate memory budget (~400MB).
    Default,

    /// Optimized for write-heavy workloads (>70% writes).
    /// Larger memtables, more background threads, minimal hot-tier compression.
    WriteOptimized,

    /// Optimized for read-heavy workloads (>70% reads).
    /// Larger block cache, more aggressive bloom filters.
    ReadOptimized,

    /// Optimized for large datasets (10M+ entities).
    /// Larger memory budgets, optimized for scale.
    LargeScale,

    /// Minimal resources for testing.
    /// Fast startup, no durability guarantees.
    Testing,
}

/// Complete fjall configuration for ECSdb.
///
/// This struct centralizes all configuration parameters for the fjall
/// storage backend. Use [`FjallConfig::default()`] for sensible defaults,
/// [`FjallConfig::preset()`] for workload-specific presets, or
/// [`FjallConfig::builder()`] for full customization.
///
/// # Example
///
/// ```rust
/// use ecsdb_storage::config::{FjallConfig, ConfigPreset};
///
/// // Default configuration
/// let config = FjallConfig::default();
///
/// // Large-scale preset
/// let config = FjallConfig::preset(ConfigPreset::LargeScale);
///
/// // Custom configuration
/// let config = FjallConfig::builder("./my_data")
///     .memtable_size(128 * 1024 * 1024)
///     .sync_writes(true)
///     .build();
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FjallConfig {
    // ==================== Path Configuration ====================
    /// Path to the data directory.
    pub data_dir: PathBuf,

    // ==================== Memory Configuration ====================
    /// Maximum MemTable size before flush (default: 64MB).
    ///
    /// Larger values reduce write amplification but increase memory usage
    /// and recovery time.
    pub memtable_size: u64,

    /// Block cache size for read caching (default: 256MB).
    ///
    /// Larger values improve read performance for hot data but increase
    /// memory usage.
    pub block_cache_size: u64,

    /// Maximum number of immutable MemTables before write stall (default: 4).
    ///
    /// Higher values allow more write bursts but increase memory usage.
    pub max_write_buffer_number: usize,

    // ==================== Compaction Configuration ====================
    /// Number of background compaction threads (default: 2).
    ///
    /// More threads can speed up compaction but increase CPU usage.
    pub compaction_threads: usize,

    /// Target file size for L0 SSTables (default: 64MB).
    pub target_file_size_base: u64,

    /// Size ratio between adjacent levels (default: 10).
    ///
    /// Higher ratios reduce write amplification but increase space amplification.
    pub level_size_ratio: usize,

    /// Maximum bytes for level 1 (default: 256MB).
    pub max_bytes_for_level_base: u64,

    // ==================== Compression Configuration ====================
    /// Compression for hot data (L0-L1).
    ///
    /// Hot data is accessed frequently, so use fast compression.
    pub compression_hot: CompressionConfig,

    /// Compression for warm data (L2-L3).
    ///
    /// Warm data is accessed moderately, balance speed and ratio.
    pub compression_warm: CompressionConfig,

    /// Compression for cold data (L4+).
    ///
    /// Cold data is rarely accessed, prioritize compression ratio.
    pub compression_cold: CompressionConfig,

    // ==================== Bloom Filter Configuration ====================
    /// Enable bloom filters for point lookups.
    pub bloom_filter_enabled: bool,

    /// Bits per key for bloom filters (default: 10).
    ///
    /// Higher values reduce false positive rate but increase memory:
    /// - 10 bits: ~1% FPR
    /// - 14 bits: ~0.1% FPR
    pub bloom_bits_per_key: usize,

    // ==================== Durability Configuration ====================
    /// Sync WAL after each write for durability (default: true).
    ///
    /// Disabling improves write throughput but risks data loss on crash.
    pub sync_writes: bool,

    // ==================== Performance Tuning ====================
    /// Maximum concurrent background jobs (default: 4).
    pub max_background_jobs: usize,

    /// Rate limiter for compaction I/O in bytes/sec (0 = unlimited).
    ///
    /// Use this to limit compaction's impact on foreground operations.
    pub rate_limiter_bytes_per_sec: u64,
}

impl FjallConfig {
    /// Creates a new configuration with the given data directory and defaults.
    pub fn new<P: AsRef<Path>>(data_dir: P) -> Self {
        Self {
            data_dir: data_dir.as_ref().to_path_buf(),
            ..Default::default()
        }
    }

    /// Creates a configuration from a preset.
    ///
    /// # Example
    ///
    /// ```rust
    /// use ecsdb_storage::config::{FjallConfig, ConfigPreset};
    ///
    /// let config = FjallConfig::preset(ConfigPreset::LargeScale);
    /// ```
    pub fn preset(preset: ConfigPreset) -> Self {
        match preset {
            ConfigPreset::Default => Self::default(),
            ConfigPreset::WriteOptimized => Self::write_optimized(),
            ConfigPreset::ReadOptimized => Self::read_optimized(),
            ConfigPreset::LargeScale => Self::large_scale(),
            ConfigPreset::Testing => Self::testing(),
        }
    }

    /// Creates a builder for fine-grained configuration.
    pub fn builder<P: AsRef<Path>>(data_dir: P) -> FjallConfigBuilder {
        FjallConfigBuilder::new(data_dir)
    }

    /// Configuration optimized for write-heavy workloads (>70% writes).
    ///
    /// Features:
    /// - Larger memtables (128MB) to batch more writes
    /// - More memtable slots (6) for write bursts
    /// - More compaction threads (4) to keep up
    /// - No compression for hot data (speed over space)
    pub fn write_optimized() -> Self {
        Self {
            memtable_size: 128 * 1024 * 1024, // 128MB
            max_write_buffer_number: 6,
            compaction_threads: 4,
            compression_hot: CompressionConfig::none(),
            ..Default::default()
        }
    }

    /// Configuration optimized for read-heavy workloads (>70% reads).
    ///
    /// Features:
    /// - Larger block cache (512MB) for more cached data
    /// - More aggressive bloom filters (14 bits, ~0.1% FPR)
    /// - Better compression for hot data (saves cache space)
    pub fn read_optimized() -> Self {
        Self {
            block_cache_size: 512 * 1024 * 1024, // 512MB
            bloom_bits_per_key: 14,
            compression_hot: CompressionConfig::lz4_level(3),
            ..Default::default()
        }
    }

    /// Configuration for large datasets (10M+ entities).
    ///
    /// Features:
    /// - Large memtables (256MB)
    /// - Large block cache (1GB)
    /// - More compaction parallelism (4 threads)
    /// - Larger SSTable files (256MB) for fewer files
    /// - Higher L1 budget (1GB)
    pub fn large_scale() -> Self {
        Self {
            memtable_size: 256 * 1024 * 1024,        // 256MB
            block_cache_size: 1024 * 1024 * 1024,    // 1GB
            max_write_buffer_number: 4,
            compaction_threads: 4,
            target_file_size_base: 256 * 1024 * 1024, // 256MB files
            max_bytes_for_level_base: 1024 * 1024 * 1024, // 1GB L1
            ..Default::default()
        }
    }

    /// Configuration for testing with minimal resources.
    ///
    /// Features:
    /// - Small memtables (4MB) for fast flushes
    /// - Small block cache (8MB)
    /// - Single compaction thread
    /// - No sync writes (speed over durability)
    /// - No bloom filters (save memory)
    pub fn testing() -> Self {
        Self {
            data_dir: PathBuf::from("./test_data"),
            memtable_size: 4 * 1024 * 1024, // 4MB
            block_cache_size: 8 * 1024 * 1024, // 8MB
            max_write_buffer_number: 2,
            compaction_threads: 1,
            target_file_size_base: 4 * 1024 * 1024, // 4MB
            max_bytes_for_level_base: 16 * 1024 * 1024, // 16MB
            bloom_filter_enabled: false,
            sync_writes: false,
            max_background_jobs: 1,
            ..Default::default()
        }
    }

    /// Validates the configuration parameters.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] if any parameter is invalid.
    pub fn validate(&self) -> Result<(), ConfigError> {
        // Memtable size must be at least 1MB
        if self.memtable_size < 1024 * 1024 {
            return Err(ConfigError::InvalidValue {
                field: "memtable_size".to_string(),
                reason: "must be at least 1MB".to_string(),
            });
        }

        // Block cache must be at least 1MB
        if self.block_cache_size < 1024 * 1024 {
            return Err(ConfigError::InvalidValue {
                field: "block_cache_size".to_string(),
                reason: "must be at least 1MB".to_string(),
            });
        }

        // Must have at least 1 compaction thread
        if self.compaction_threads == 0 {
            return Err(ConfigError::InvalidValue {
                field: "compaction_threads".to_string(),
                reason: "must be at least 1".to_string(),
            });
        }

        // Must have at least 1 write buffer
        if self.max_write_buffer_number == 0 {
            return Err(ConfigError::InvalidValue {
                field: "max_write_buffer_number".to_string(),
                reason: "must be at least 1".to_string(),
            });
        }

        // Level size ratio must be at least 2
        if self.level_size_ratio < 2 {
            return Err(ConfigError::InvalidValue {
                field: "level_size_ratio".to_string(),
                reason: "must be at least 2".to_string(),
            });
        }

        // Bloom bits must be reasonable (1-20)
        if self.bloom_filter_enabled && !(1..=20).contains(&self.bloom_bits_per_key) {
            return Err(ConfigError::InvalidValue {
                field: "bloom_bits_per_key".to_string(),
                reason: "must be between 1 and 20".to_string(),
            });
        }

        // Target file size must be at least 1MB
        if self.target_file_size_base < 1024 * 1024 {
            return Err(ConfigError::InvalidValue {
                field: "target_file_size_base".to_string(),
                reason: "must be at least 1MB".to_string(),
            });
        }

        // Max background jobs must be at least 1
        if self.max_background_jobs == 0 {
            return Err(ConfigError::InvalidValue {
                field: "max_background_jobs".to_string(),
                reason: "must be at least 1".to_string(),
            });
        }

        Ok(())
    }

    /// Returns the total memory budget for this configuration.
    ///
    /// This includes memtables and block cache, but not indexes or
    /// bloom filters which are loaded on demand.
    pub fn memory_budget(&self) -> u64 {
        let memtable_budget =
            self.memtable_size * self.max_write_buffer_number as u64;
        memtable_budget + self.block_cache_size
    }

    /// Creates a fjall Config from this configuration.
    ///
    /// Note: Not all parameters may be supported by the current fjall version.
    /// This method applies what's available.
    pub fn to_fjall_config(&self) -> fjall::Config {
        fjall::Config::new(&self.data_dir)
            .max_write_buffer_size(self.memtable_size)
    }

    /// Returns the data directory path.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Sets the data directory.
    pub fn with_data_dir<P: AsRef<Path>>(mut self, data_dir: P) -> Self {
        self.data_dir = data_dir.as_ref().to_path_buf();
        self
    }
}

impl Default for FjallConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("./data"),

            // Memory: ~400MB total for moderate workload
            memtable_size: 64 * 1024 * 1024,          // 64MB
            block_cache_size: 256 * 1024 * 1024,      // 256MB
            max_write_buffer_number: 4,

            // Compaction: balanced for mixed read/write
            compaction_threads: 2,
            target_file_size_base: 64 * 1024 * 1024,  // 64MB
            level_size_ratio: 10,
            max_bytes_for_level_base: 256 * 1024 * 1024, // 256MB

            // Tiered compression: fast for hot, dense for cold
            compression_hot: CompressionConfig::lz4_level(1),
            compression_warm: CompressionConfig::zstd_level(3),
            compression_cold: CompressionConfig::zstd_level(9),

            // Bloom filters: 10 bits/key for ~1% FPR
            bloom_filter_enabled: true,
            bloom_bits_per_key: 10,

            // Durability: sync for safety
            sync_writes: true,

            // Background: moderate parallelism
            max_background_jobs: 4,
            rate_limiter_bytes_per_sec: 0, // Unlimited
        }
    }
}

/// Builder for [`FjallConfig`].
///
/// Provides a fluent API for constructing configurations.
///
/// # Example
///
/// ```rust
/// use ecsdb_storage::config::FjallConfig;
///
/// let config = FjallConfig::builder("./data")
///     .memtable_size(128 * 1024 * 1024)
///     .block_cache_size(512 * 1024 * 1024)
///     .compaction_threads(4)
///     .sync_writes(true)
///     .build();
/// ```
#[derive(Debug)]
pub struct FjallConfigBuilder {
    config: FjallConfig,
}

impl FjallConfigBuilder {
    /// Creates a new builder with the given data directory.
    pub fn new<P: AsRef<Path>>(data_dir: P) -> Self {
        Self {
            config: FjallConfig::new(data_dir),
        }
    }

    /// Sets the memtable size in bytes.
    pub fn memtable_size(mut self, size: u64) -> Self {
        self.config.memtable_size = size;
        self
    }

    /// Sets the block cache size in bytes.
    pub fn block_cache_size(mut self, size: u64) -> Self {
        self.config.block_cache_size = size;
        self
    }

    /// Sets the maximum number of immutable memtables.
    pub fn max_write_buffer_number(mut self, count: usize) -> Self {
        self.config.max_write_buffer_number = count;
        self
    }

    /// Sets the number of compaction threads.
    pub fn compaction_threads(mut self, threads: usize) -> Self {
        self.config.compaction_threads = threads;
        self
    }

    /// Sets the target file size for L0 SSTables.
    pub fn target_file_size(mut self, size: u64) -> Self {
        self.config.target_file_size_base = size;
        self
    }

    /// Sets the level size ratio.
    pub fn level_size_ratio(mut self, ratio: usize) -> Self {
        self.config.level_size_ratio = ratio;
        self
    }

    /// Sets the maximum bytes for level 1.
    pub fn max_bytes_for_level_base(mut self, bytes: u64) -> Self {
        self.config.max_bytes_for_level_base = bytes;
        self
    }

    /// Sets the compression configuration for hot data.
    pub fn compression_hot(mut self, config: CompressionConfig) -> Self {
        self.config.compression_hot = config;
        self
    }

    /// Sets the compression configuration for warm data.
    pub fn compression_warm(mut self, config: CompressionConfig) -> Self {
        self.config.compression_warm = config;
        self
    }

    /// Sets the compression configuration for cold data.
    pub fn compression_cold(mut self, config: CompressionConfig) -> Self {
        self.config.compression_cold = config;
        self
    }

    /// Enables or disables bloom filters.
    pub fn bloom_filter_enabled(mut self, enabled: bool) -> Self {
        self.config.bloom_filter_enabled = enabled;
        self
    }

    /// Sets the bloom filter bits per key.
    pub fn bloom_bits_per_key(mut self, bits: usize) -> Self {
        self.config.bloom_bits_per_key = bits;
        self
    }

    /// Enables or disables sync writes.
    pub fn sync_writes(mut self, enabled: bool) -> Self {
        self.config.sync_writes = enabled;
        self
    }

    /// Sets the maximum background jobs.
    pub fn max_background_jobs(mut self, jobs: usize) -> Self {
        self.config.max_background_jobs = jobs;
        self
    }

    /// Sets the rate limiter for compaction I/O.
    pub fn rate_limiter(mut self, bytes_per_sec: u64) -> Self {
        self.config.rate_limiter_bytes_per_sec = bytes_per_sec;
        self
    }

    /// Builds the configuration.
    ///
    /// This does not validate the configuration. Call [`FjallConfig::validate`]
    /// to check for invalid parameters.
    pub fn build(self) -> FjallConfig {
        self.config
    }

    /// Builds and validates the configuration.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] if any parameter is invalid.
    pub fn build_validated(self) -> Result<FjallConfig, ConfigError> {
        self.config.validate()?;
        Ok(self.config)
    }
}

/// Error type for configuration validation.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ConfigError {
    /// A configuration value is invalid.
    #[error("invalid configuration value for {field}: {reason}")]
    InvalidValue {
        /// The field name.
        field: String,
        /// The reason it's invalid.
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    // =========================================================================
    // CompressionConfig tests
    // =========================================================================

    #[test]
    fn test_compression_config_none() {
        let config = CompressionConfig::none();
        assert_eq!(config.algorithm, CompressionAlgorithm::None);
        assert_eq!(config.level, 0);
    }

    #[test]
    fn test_compression_config_lz4() {
        let config = CompressionConfig::lz4();
        assert_eq!(config.algorithm, CompressionAlgorithm::Lz4);
        assert_eq!(config.level, 1);
    }

    #[test]
    fn test_compression_config_zstd() {
        let config = CompressionConfig::zstd();
        assert_eq!(config.algorithm, CompressionAlgorithm::Zstd);
        assert_eq!(config.level, 3);
    }

    #[test]
    fn test_compression_config_custom_level() {
        let lz4 = CompressionConfig::lz4_level(5);
        assert_eq!(lz4.level, 5);

        let zstd = CompressionConfig::zstd_level(15);
        assert_eq!(zstd.level, 15);
    }

    #[test]
    fn test_compression_algorithm_display() {
        assert_eq!(format!("{}", CompressionAlgorithm::None), "none");
        assert_eq!(format!("{}", CompressionAlgorithm::Lz4), "lz4");
        assert_eq!(format!("{}", CompressionAlgorithm::Zstd), "zstd");
    }

    // =========================================================================
    // FjallConfig tests
    // =========================================================================

    #[test]
    fn test_config_new() {
        let config = FjallConfig::new("./my_data");
        assert_eq!(config.data_dir, PathBuf::from("./my_data"));
        assert_eq!(config.memtable_size, 64 * 1024 * 1024);
    }

    #[test]
    fn test_config_default() {
        let config = FjallConfig::default();
        assert_eq!(config.data_dir, PathBuf::from("./data"));
        assert_eq!(config.memtable_size, 64 * 1024 * 1024);
        assert_eq!(config.block_cache_size, 256 * 1024 * 1024);
        assert_eq!(config.max_write_buffer_number, 4);
        assert_eq!(config.compaction_threads, 2);
        assert!(config.bloom_filter_enabled);
        assert_eq!(config.bloom_bits_per_key, 10);
        assert!(config.sync_writes);
    }

    #[test]
    fn test_config_default_is_valid() {
        let config = FjallConfig::default();
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_config_preset_write_optimized() {
        let config = FjallConfig::preset(ConfigPreset::WriteOptimized);
        assert_eq!(config.memtable_size, 128 * 1024 * 1024);
        assert_eq!(config.max_write_buffer_number, 6);
        assert_eq!(config.compaction_threads, 4);
        assert_eq!(config.compression_hot.algorithm, CompressionAlgorithm::None);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_config_preset_read_optimized() {
        let config = FjallConfig::preset(ConfigPreset::ReadOptimized);
        assert_eq!(config.block_cache_size, 512 * 1024 * 1024);
        assert_eq!(config.bloom_bits_per_key, 14);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_config_preset_large_scale() {
        let config = FjallConfig::preset(ConfigPreset::LargeScale);
        assert_eq!(config.memtable_size, 256 * 1024 * 1024);
        assert_eq!(config.block_cache_size, 1024 * 1024 * 1024);
        assert_eq!(config.target_file_size_base, 256 * 1024 * 1024);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_config_preset_testing() {
        let config = FjallConfig::preset(ConfigPreset::Testing);
        assert_eq!(config.memtable_size, 4 * 1024 * 1024);
        assert!(!config.sync_writes);
        assert!(!config.bloom_filter_enabled);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_config_memory_budget() {
        let config = FjallConfig::default();
        let budget = config.memory_budget();
        // 4 memtables * 64MB + 256MB block cache = 512MB
        assert_eq!(budget, 4 * 64 * 1024 * 1024 + 256 * 1024 * 1024);
    }

    #[test]
    fn test_config_with_data_dir() {
        let config = FjallConfig::default().with_data_dir("./new_path");
        assert_eq!(config.data_dir, PathBuf::from("./new_path"));
    }

    // =========================================================================
    // Validation tests
    // =========================================================================

    #[test]
    fn test_validate_memtable_too_small() {
        let config = FjallConfig {
            memtable_size: 512 * 1024, // 512KB, less than 1MB
            ..Default::default()
        };
        let result = config.validate();
        assert!(matches!(
            result,
            Err(ConfigError::InvalidValue { field, .. }) if field == "memtable_size"
        ));
    }

    #[test]
    fn test_validate_block_cache_too_small() {
        let config = FjallConfig {
            block_cache_size: 512 * 1024, // 512KB
            ..Default::default()
        };
        let result = config.validate();
        assert!(matches!(
            result,
            Err(ConfigError::InvalidValue { field, .. }) if field == "block_cache_size"
        ));
    }

    #[test]
    fn test_validate_zero_compaction_threads() {
        let config = FjallConfig {
            compaction_threads: 0,
            ..Default::default()
        };
        let result = config.validate();
        assert!(matches!(
            result,
            Err(ConfigError::InvalidValue { field, .. }) if field == "compaction_threads"
        ));
    }

    #[test]
    fn test_validate_zero_write_buffers() {
        let config = FjallConfig {
            max_write_buffer_number: 0,
            ..Default::default()
        };
        let result = config.validate();
        assert!(matches!(
            result,
            Err(ConfigError::InvalidValue { field, .. }) if field == "max_write_buffer_number"
        ));
    }

    #[test]
    fn test_validate_level_ratio_too_small() {
        let config = FjallConfig {
            level_size_ratio: 1,
            ..Default::default()
        };
        let result = config.validate();
        assert!(matches!(
            result,
            Err(ConfigError::InvalidValue { field, .. }) if field == "level_size_ratio"
        ));
    }

    #[test]
    fn test_validate_bloom_bits_out_of_range() {
        let config = FjallConfig {
            bloom_bits_per_key: 25, // > 20
            ..Default::default()
        };
        let result = config.validate();
        assert!(matches!(
            result,
            Err(ConfigError::InvalidValue { field, .. }) if field == "bloom_bits_per_key"
        ));
    }

    #[test]
    fn test_validate_bloom_bits_disabled_ok() {
        let config = FjallConfig {
            bloom_filter_enabled: false,
            bloom_bits_per_key: 100, // Invalid, but bloom is disabled
            ..Default::default()
        };
        assert!(config.validate().is_ok());
    }

    // =========================================================================
    // Builder tests
    // =========================================================================

    #[test]
    fn test_builder_basic() {
        let config = FjallConfig::builder("./data").build();
        assert_eq!(config.data_dir, PathBuf::from("./data"));
    }

    #[test]
    fn test_builder_all_options() {
        let config = FjallConfig::builder("./custom")
            .memtable_size(128 * 1024 * 1024)
            .block_cache_size(512 * 1024 * 1024)
            .max_write_buffer_number(6)
            .compaction_threads(4)
            .target_file_size(128 * 1024 * 1024)
            .level_size_ratio(8)
            .max_bytes_for_level_base(512 * 1024 * 1024)
            .compression_hot(CompressionConfig::none())
            .compression_warm(CompressionConfig::lz4())
            .compression_cold(CompressionConfig::zstd_level(15))
            .bloom_filter_enabled(true)
            .bloom_bits_per_key(12)
            .sync_writes(false)
            .max_background_jobs(8)
            .rate_limiter(100 * 1024 * 1024)
            .build();

        assert_eq!(config.memtable_size, 128 * 1024 * 1024);
        assert_eq!(config.block_cache_size, 512 * 1024 * 1024);
        assert_eq!(config.max_write_buffer_number, 6);
        assert_eq!(config.compaction_threads, 4);
        assert_eq!(config.target_file_size_base, 128 * 1024 * 1024);
        assert_eq!(config.level_size_ratio, 8);
        assert_eq!(config.compression_hot.algorithm, CompressionAlgorithm::None);
        assert_eq!(config.compression_cold.level, 15);
        assert_eq!(config.bloom_bits_per_key, 12);
        assert!(!config.sync_writes);
        assert_eq!(config.max_background_jobs, 8);
        assert_eq!(config.rate_limiter_bytes_per_sec, 100 * 1024 * 1024);
    }

    #[test]
    fn test_builder_validated_success() {
        let result = FjallConfig::builder("./data")
            .memtable_size(64 * 1024 * 1024)
            .build_validated();
        assert!(result.is_ok());
    }

    #[test]
    fn test_builder_validated_failure() {
        let result = FjallConfig::builder("./data")
            .memtable_size(100) // Too small
            .build_validated();
        assert!(result.is_err());
    }

    // =========================================================================
    // Serialization tests
    // =========================================================================

    #[test]
    fn test_config_serialization() {
        let config = FjallConfig::default();
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: FjallConfig = serde_json::from_str(&json).unwrap();

        assert_eq!(config.memtable_size, deserialized.memtable_size);
        assert_eq!(config.block_cache_size, deserialized.block_cache_size);
        assert_eq!(config.sync_writes, deserialized.sync_writes);
    }

    #[test]
    fn test_compression_config_serialization() {
        let config = CompressionConfig::zstd_level(5);
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: CompressionConfig = serde_json::from_str(&json).unwrap();

        assert_eq!(config.algorithm, deserialized.algorithm);
        assert_eq!(config.level, deserialized.level);
    }
}
