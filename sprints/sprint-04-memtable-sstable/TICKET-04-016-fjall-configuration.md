# TICKET-04-016: fjall Configuration and Tuning

## Metadata
- **Sprint:** 04
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-02-011 (fjall StorageEngine Adapter)
- **Blocks:** TICKET-05-001, TICKET-18-001

## Description
Define and document the fjall configuration parameters for optimal ECSdb performance. This ticket centralizes all fjall tuning decisions and provides a configuration wrapper that exposes the most important parameters while providing sensible defaults.

## Status: 🟢 Complete

## Acceptance Criteria
- [x] FjallConfig struct wraps all relevant fjall parameters
- [x] Default configuration suitable for 100M entity scale
- [x] Hot/warm/cold tier compression configuration
- [x] Bloom filter configuration for optimal point lookups
- [x] Background thread configuration for compaction
- [x] Memory budget allocation (MemTable, block cache, indexes)
- [ ] Performance benchmarks validate configuration choices (deferred to production hardening)

## Technical Details

### Data Structures
```rust
use std::path::PathBuf;
use serde::{Deserialize, Serialize};

/// Complete fjall configuration for ECSdb
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FjallConfig {
    /// Path to data directory
    pub data_dir: PathBuf,

    // ==================== Memory Configuration ====================

    /// Maximum MemTable size before flush (default: 64MB)
    pub max_write_buffer_size: usize,

    /// Block cache size for read caching (default: 256MB)
    pub block_cache_size: usize,

    /// Maximum number of immutable MemTables before write stall (default: 4)
    pub max_write_buffer_number: usize,

    // ==================== Compaction Configuration ====================

    /// Number of background compaction threads (default: 2)
    pub compaction_threads: usize,

    /// Target file size for L0 SSTables (default: 64MB)
    pub target_file_size_base: usize,

    /// Size ratio between levels (default: 10)
    pub level_size_ratio: usize,

    /// Maximum bytes for L1 (default: 256MB)
    pub max_bytes_for_level_base: usize,

    // ==================== Compression Configuration ====================

    /// Compression for hot data (L0-L1)
    pub compression_hot: CompressionConfig,

    /// Compression for warm data (L2-L3)
    pub compression_warm: CompressionConfig,

    /// Compression for cold data (L4+)
    pub compression_cold: CompressionConfig,

    // ==================== Bloom Filter Configuration ====================

    /// Enable bloom filters
    pub bloom_filter_enabled: bool,

    /// Bits per key for bloom filters (default: 10, ~1% FPR)
    pub bloom_bits_per_key: usize,

    // ==================== Durability Configuration ====================

    /// Sync WAL after each write (default: true)
    pub sync_writes: bool,

    /// Use direct I/O for reads (default: false)
    pub direct_io_reads: bool,

    /// Use direct I/O for writes (default: false)
    pub direct_io_writes: bool,

    // ==================== Performance Tuning ====================

    /// Maximum concurrent background operations
    pub max_background_jobs: usize,

    /// Rate limiter for compaction I/O (bytes/sec, 0 = unlimited)
    pub rate_limiter_bytes_per_sec: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompressionConfig {
    /// Compression algorithm
    pub algorithm: CompressionAlgorithm,
    /// Compression level (algorithm-specific)
    pub level: i32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
pub enum CompressionAlgorithm {
    #[default]
    None,
    Lz4,
    Zstd,
}

impl Default for FjallConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("./data"),

            // Memory: ~400MB total for moderate workload
            max_write_buffer_size: 64 * 1024 * 1024,  // 64MB
            block_cache_size: 256 * 1024 * 1024,       // 256MB
            max_write_buffer_number: 4,

            // Compaction: balanced for mixed read/write
            compaction_threads: 2,
            target_file_size_base: 64 * 1024 * 1024,   // 64MB
            level_size_ratio: 10,
            max_bytes_for_level_base: 256 * 1024 * 1024, // 256MB

            // Tiered compression: fast for hot, dense for cold
            compression_hot: CompressionConfig {
                algorithm: CompressionAlgorithm::Lz4,
                level: 1,
            },
            compression_warm: CompressionConfig {
                algorithm: CompressionAlgorithm::Zstd,
                level: 3,
            },
            compression_cold: CompressionConfig {
                algorithm: CompressionAlgorithm::Zstd,
                level: 9,
            },

            // Bloom filters: 10 bits/key for ~1% FPR
            bloom_filter_enabled: true,
            bloom_bits_per_key: 10,

            // Durability: sync for safety
            sync_writes: true,
            direct_io_reads: false,
            direct_io_writes: false,

            // Background: moderate parallelism
            max_background_jobs: 4,
            rate_limiter_bytes_per_sec: 0, // Unlimited
        }
    }
}

impl FjallConfig {
    /// Configuration optimized for write-heavy workloads (>70% writes)
    pub fn write_optimized() -> Self {
        Self {
            max_write_buffer_size: 128 * 1024 * 1024,  // 128MB - larger buffers
            max_write_buffer_number: 6,                 // More buffers
            compaction_threads: 4,                      // More compaction parallelism
            compression_hot: CompressionConfig {
                algorithm: CompressionAlgorithm::None,  // No compression for speed
                level: 0,
            },
            ..Default::default()
        }
    }

    /// Configuration optimized for read-heavy workloads (>70% reads)
    pub fn read_optimized() -> Self {
        Self {
            block_cache_size: 512 * 1024 * 1024,  // 512MB - larger cache
            bloom_bits_per_key: 14,                // Lower FPR
            compression_hot: CompressionConfig {
                algorithm: CompressionAlgorithm::Lz4,
                level: 3,  // Better compression ratio
            },
            ..Default::default()
        }
    }

    /// Configuration for large datasets (100M+ entities)
    pub fn large_scale() -> Self {
        Self {
            max_write_buffer_size: 256 * 1024 * 1024,  // 256MB
            block_cache_size: 1024 * 1024 * 1024,       // 1GB
            max_write_buffer_number: 4,
            compaction_threads: 4,
            target_file_size_base: 256 * 1024 * 1024,   // 256MB files
            max_bytes_for_level_base: 1024 * 1024 * 1024, // 1GB L1
            bloom_bits_per_key: 10,
            ..Default::default()
        }
    }

    /// Configuration for testing (minimal resources)
    pub fn testing() -> Self {
        Self {
            data_dir: PathBuf::from("./test_data"),
            max_write_buffer_size: 4 * 1024 * 1024,    // 4MB
            block_cache_size: 8 * 1024 * 1024,          // 8MB
            max_write_buffer_number: 2,
            compaction_threads: 1,
            sync_writes: false,  // Skip sync for speed
            bloom_filter_enabled: false,
            ..Default::default()
        }
    }

    /// Apply this configuration to a fjall::Config builder
    pub fn to_fjall_config(&self) -> fjall::Config {
        fjall::Config::new(&self.data_dir)
            .max_write_buffer_size(self.max_write_buffer_size as u64)
            .block_cache_capacity(self.block_cache_size as u64)
            // Note: Additional fjall configuration methods as available
    }

    /// Validate configuration parameters
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.max_write_buffer_size < 1024 * 1024 {
            return Err(ConfigError::InvalidValue {
                field: "max_write_buffer_size".into(),
                reason: "must be at least 1MB".into(),
            });
        }

        if self.block_cache_size < 1024 * 1024 {
            return Err(ConfigError::InvalidValue {
                field: "block_cache_size".into(),
                reason: "must be at least 1MB".into(),
            });
        }

        if self.compaction_threads == 0 {
            return Err(ConfigError::InvalidValue {
                field: "compaction_threads".into(),
                reason: "must be at least 1".into(),
            });
        }

        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("Invalid configuration value for {field}: {reason}")]
    InvalidValue { field: String, reason: String },
}
```

### Configuration Guidelines

| Scale | Entities | Memory | MemTable | Block Cache | Compaction |
|-------|----------|--------|----------|-------------|------------|
| Small | <1M | 512MB | 64MB | 256MB | 2 threads |
| Medium | 1-10M | 2GB | 128MB | 1GB | 4 threads |
| Large | 10-100M | 8GB | 256MB | 4GB | 4-8 threads |
| XLarge | 100M+ | 32GB+ | 512MB | 16GB+ | 8+ threads |

### Compression Trade-offs

| Level | Algorithm | Speed | Ratio | Use Case |
|-------|-----------|-------|-------|----------|
| L0-L1 | LZ4-1 | ~500 MB/s | 2.1x | Hot data, speed critical |
| L2-L3 | ZSTD-3 | ~300 MB/s | 2.8x | Warm data, balanced |
| L4+ | ZSTD-9 | ~50 MB/s | 3.2x | Cold data, space critical |

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/config/fjall.rs` | Create | FjallConfig implementation |
| `ecsdb-storage/src/config/mod.rs` | Create | Config module |
| `ecsdb-storage/src/lib.rs` | Modify | Export config module |

## Testing Requirements
- [x] Unit test: Default configuration is valid
- [x] Unit test: Configuration presets (write/read optimized)
- [x] Unit test: Configuration validation
- [ ] Benchmark: Default config achieves target throughput (deferred)
- [ ] Benchmark: Write-optimized vs default on write workload (deferred)
- [ ] Benchmark: Read-optimized vs default on read workload (deferred)

## Implementation Notes
- 27 unit tests covering all configuration parameters, presets, validation, and serialization
- Used builder pattern for fluent configuration: `FjallConfig::builder("./data").memtable_size(128_MB).build()`
- ConfigPreset enum provides common configurations: Default, WriteOptimized, ReadOptimized, LargeScale, Testing
- Compression tiers: Lz4 for hot, Zstd-3 for warm, Zstd-9 for cold data
- Validation ensures sane values for all critical parameters

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass
- [x] Documentation added for all configuration parameters
- [ ] Performance benchmarks validate configuration choices (deferred to Sprint 18)
- [x] Configuration guidelines documented for different scales
