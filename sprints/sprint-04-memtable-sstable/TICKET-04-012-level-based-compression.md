# TICKET-04-012: Level-Based Compression

## Metadata
- **Sprint:** 04
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-04-004, TICKET-04-005
- **Blocks:** None

## Description

Implement level-based compression selection for SSTable data blocks. The strategy uses fast compression (LZ4) for hot data in upper levels (L0-L3) where read latency is critical, and high-ratio compression (ZSTD) for cold data in lower levels (L4+) where space efficiency is more important.

This module provides a unified compression interface, level-based codec selection, and tunable compression parameters.

## Acceptance Criteria

- [ ] LZ4 compression for hot data (L0-L3): ~500 MB/s throughput
- [ ] ZSTD compression for cold data (L4+): ~50-300 MB/s, better ratio
- [ ] Automatic codec selection based on LSM level
- [ ] Configurable compression levels
- [ ] Graceful fallback to uncompressed if data doesn't compress well
- [ ] Compression ratio tracking for statistics
- [ ] Thread-safe compression operations

## Technical Details

### File Location
`ecsdb-storage/src/compression/mod.rs`

### Data Structures

```rust
/// Compression codec identifier
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CompressionCodec {
    /// No compression
    None = 0,
    /// LZ4 - Fast compression, moderate ratio
    Lz4 = 1,
    /// ZSTD - Slower compression, high ratio
    Zstd = 2,
}

impl CompressionCodec {
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(CompressionCodec::None),
            1 => Some(CompressionCodec::Lz4),
            2 => Some(CompressionCodec::Zstd),
            _ => None,
        }
    }

    /// Get the recommended codec for a given LSM level
    pub fn for_level(level: u32) -> Self {
        match level {
            0..=3 => CompressionCodec::Lz4,
            _ => CompressionCodec::Zstd,
        }
    }

    /// Human-readable name
    pub fn name(&self) -> &'static str {
        match self {
            CompressionCodec::None => "none",
            CompressionCodec::Lz4 => "lz4",
            CompressionCodec::Zstd => "zstd",
        }
    }
}

/// Configuration for compression behavior
#[derive(Debug, Clone)]
pub struct CompressionConfig {
    /// Codec to use (or auto-select based on level)
    pub codec: Option<CompressionCodec>,
    /// LZ4 acceleration factor (1-65537, higher = faster but less compression)
    pub lz4_acceleration: i32,
    /// ZSTD compression level (1-22, higher = better ratio but slower)
    pub zstd_level: i32,
    /// Minimum size to attempt compression (skip tiny blocks)
    pub min_compression_size: usize,
    /// Minimum compression ratio to keep compressed (avoid expansion)
    pub min_compression_ratio: f64,
}

impl Default for CompressionConfig {
    fn default() -> Self {
        Self {
            codec: None, // Auto-select based on level
            lz4_acceleration: 1, // Default LZ4 speed
            zstd_level: 3, // Balanced ZSTD level
            min_compression_size: 64, // Don't compress < 64 bytes
            min_compression_ratio: 1.1, // Must achieve 10% reduction
        }
    }
}

impl CompressionConfig {
    /// Configuration optimized for speed (hot data)
    pub fn fast() -> Self {
        Self {
            codec: Some(CompressionCodec::Lz4),
            lz4_acceleration: 1,
            zstd_level: 1,
            min_compression_size: 128,
            min_compression_ratio: 1.05,
        }
    }

    /// Configuration optimized for ratio (cold data)
    pub fn high_ratio() -> Self {
        Self {
            codec: Some(CompressionCodec::Zstd),
            lz4_acceleration: 1,
            zstd_level: 9,
            min_compression_size: 32,
            min_compression_ratio: 1.2,
        }
    }

    /// Configuration for a specific level
    pub fn for_level(level: u32) -> Self {
        match level {
            0 | 1 => Self {
                codec: Some(CompressionCodec::Lz4),
                lz4_acceleration: 1,
                ..Default::default()
            },
            2 | 3 => Self {
                codec: Some(CompressionCodec::Lz4),
                lz4_acceleration: 2,
                ..Default::default()
            },
            4 | 5 => Self {
                codec: Some(CompressionCodec::Zstd),
                zstd_level: 3,
                ..Default::default()
            },
            _ => Self {
                codec: Some(CompressionCodec::Zstd),
                zstd_level: 6,
                ..Default::default()
            },
        }
    }
}

/// Result of a compression operation
#[derive(Debug)]
pub struct CompressionResult {
    /// Compressed data
    pub data: Vec<u8>,
    /// Codec used
    pub codec: CompressionCodec,
    /// Original size
    pub original_size: usize,
    /// Compressed size
    pub compressed_size: usize,
}

impl CompressionResult {
    /// Compression ratio (original / compressed)
    pub fn ratio(&self) -> f64 {
        if self.compressed_size == 0 {
            1.0
        } else {
            self.original_size as f64 / self.compressed_size as f64
        }
    }

    /// Whether compression was beneficial
    pub fn is_compressed(&self) -> bool {
        self.codec != CompressionCodec::None
    }
}
```

### Compressor Implementation

```rust
/// Main compression interface
pub struct Compressor {
    config: CompressionConfig,
}

impl Compressor {
    /// Create a new compressor with the given configuration
    pub fn new(config: CompressionConfig) -> Self {
        Self { config }
    }

    /// Create a compressor for a specific LSM level
    pub fn for_level(level: u32) -> Self {
        Self::new(CompressionConfig::for_level(level))
    }

    /// Compress data using the configured codec
    pub fn compress(&self, data: &[u8]) -> Result<CompressionResult, CompressionError> {
        // Skip compression for small data
        if data.len() < self.config.min_compression_size {
            return Ok(CompressionResult {
                data: data.to_vec(),
                codec: CompressionCodec::None,
                original_size: data.len(),
                compressed_size: data.len(),
            });
        }

        let codec = self.config.codec.unwrap_or(CompressionCodec::Lz4);

        let compressed = match codec {
            CompressionCodec::None => {
                return Ok(CompressionResult {
                    data: data.to_vec(),
                    codec: CompressionCodec::None,
                    original_size: data.len(),
                    compressed_size: data.len(),
                });
            }
            CompressionCodec::Lz4 => {
                self.compress_lz4(data)?
            }
            CompressionCodec::Zstd => {
                self.compress_zstd(data)?
            }
        };

        // Check if compression was beneficial
        let ratio = data.len() as f64 / compressed.len() as f64;
        if ratio < self.config.min_compression_ratio {
            // Compression didn't help enough, store uncompressed
            return Ok(CompressionResult {
                data: data.to_vec(),
                codec: CompressionCodec::None,
                original_size: data.len(),
                compressed_size: data.len(),
            });
        }

        Ok(CompressionResult {
            data: compressed,
            codec,
            original_size: data.len(),
            compressed_size: compressed.len(),
        })
    }

    /// Compress using LZ4
    fn compress_lz4(&self, data: &[u8]) -> Result<Vec<u8>, CompressionError> {
        Ok(lz4_flex::compress_prepend_size(data))
    }

    /// Compress using ZSTD
    fn compress_zstd(&self, data: &[u8]) -> Result<Vec<u8>, CompressionError> {
        zstd::encode_all(data, self.config.zstd_level)
            .map_err(|e| CompressionError::ZstdError(e.to_string()))
    }

    /// Decompress data with the specified codec
    pub fn decompress(
        &self,
        data: &[u8],
        codec: CompressionCodec,
    ) -> Result<Vec<u8>, CompressionError> {
        match codec {
            CompressionCodec::None => Ok(data.to_vec()),
            CompressionCodec::Lz4 => self.decompress_lz4(data),
            CompressionCodec::Zstd => self.decompress_zstd(data),
        }
    }

    /// Decompress LZ4 data
    fn decompress_lz4(&self, data: &[u8]) -> Result<Vec<u8>, CompressionError> {
        lz4_flex::decompress_size_prepended(data)
            .map_err(|e| CompressionError::Lz4Error(e.to_string()))
    }

    /// Decompress ZSTD data
    fn decompress_zstd(&self, data: &[u8]) -> Result<Vec<u8>, CompressionError> {
        zstd::decode_all(data)
            .map_err(|e| CompressionError::ZstdError(e.to_string()))
    }

    /// Get the configured codec
    pub fn codec(&self) -> Option<CompressionCodec> {
        self.config.codec
    }
}

/// Errors during compression operations
#[derive(Debug, thiserror::Error)]
pub enum CompressionError {
    #[error("LZ4 error: {0}")]
    Lz4Error(String),

    #[error("ZSTD error: {0}")]
    ZstdError(String),

    #[error("Unknown codec: {0}")]
    UnknownCodec(u8),

    #[error("Decompression failed: output size mismatch")]
    SizeMismatch,
}
```

### Compression Statistics

```rust
/// Statistics for compression operations
#[derive(Debug, Default)]
pub struct CompressionStats {
    /// Total bytes before compression
    pub total_raw_bytes: u64,
    /// Total bytes after compression
    pub total_compressed_bytes: u64,
    /// Number of blocks compressed
    pub blocks_compressed: u64,
    /// Number of blocks stored uncompressed
    pub blocks_uncompressed: u64,
    /// Bytes per codec
    pub bytes_by_codec: [u64; 3], // None, LZ4, ZSTD
}

impl CompressionStats {
    /// Overall compression ratio
    pub fn overall_ratio(&self) -> f64 {
        if self.total_compressed_bytes == 0 {
            1.0
        } else {
            self.total_raw_bytes as f64 / self.total_compressed_bytes as f64
        }
    }

    /// Percentage of blocks that were compressed
    pub fn compression_rate(&self) -> f64 {
        let total = self.blocks_compressed + self.blocks_uncompressed;
        if total == 0 {
            0.0
        } else {
            self.blocks_compressed as f64 / total as f64 * 100.0
        }
    }

    /// Record a compression result
    pub fn record(&mut self, result: &CompressionResult) {
        self.total_raw_bytes += result.original_size as u64;
        self.total_compressed_bytes += result.compressed_size as u64;

        if result.is_compressed() {
            self.blocks_compressed += 1;
        } else {
            self.blocks_uncompressed += 1;
        }

        self.bytes_by_codec[result.codec as usize] += result.compressed_size as u64;
    }
}

/// Thread-safe compression statistics
pub struct AtomicCompressionStats {
    total_raw_bytes: std::sync::atomic::AtomicU64,
    total_compressed_bytes: std::sync::atomic::AtomicU64,
    blocks_compressed: std::sync::atomic::AtomicU64,
    blocks_uncompressed: std::sync::atomic::AtomicU64,
}

impl AtomicCompressionStats {
    pub fn new() -> Self {
        Self {
            total_raw_bytes: std::sync::atomic::AtomicU64::new(0),
            total_compressed_bytes: std::sync::atomic::AtomicU64::new(0),
            blocks_compressed: std::sync::atomic::AtomicU64::new(0),
            blocks_uncompressed: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub fn record(&self, result: &CompressionResult) {
        use std::sync::atomic::Ordering;

        self.total_raw_bytes.fetch_add(result.original_size as u64, Ordering::Relaxed);
        self.total_compressed_bytes.fetch_add(result.compressed_size as u64, Ordering::Relaxed);

        if result.is_compressed() {
            self.blocks_compressed.fetch_add(1, Ordering::Relaxed);
        } else {
            self.blocks_uncompressed.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn snapshot(&self) -> CompressionStats {
        use std::sync::atomic::Ordering;

        CompressionStats {
            total_raw_bytes: self.total_raw_bytes.load(Ordering::Relaxed),
            total_compressed_bytes: self.total_compressed_bytes.load(Ordering::Relaxed),
            blocks_compressed: self.blocks_compressed.load(Ordering::Relaxed),
            blocks_uncompressed: self.blocks_uncompressed.load(Ordering::Relaxed),
            bytes_by_codec: [0; 3],
        }
    }
}

impl Default for AtomicCompressionStats {
    fn default() -> Self {
        Self::new()
    }
}
```

### Dictionary Compression (Future Enhancement)

```rust
/// Dictionary-based compression for repeated patterns
/// This is a future enhancement for improved compression of similar data
pub struct DictionaryCompressor {
    /// Pre-trained dictionary for ZSTD
    dictionary: Option<Vec<u8>>,
    /// Compressor with dictionary
    config: CompressionConfig,
}

impl DictionaryCompressor {
    /// Create a dictionary compressor
    pub fn new(dictionary: Option<Vec<u8>>) -> Self {
        Self {
            dictionary,
            config: CompressionConfig::default(),
        }
    }

    /// Train a dictionary from sample data
    pub fn train_dictionary(samples: &[&[u8]], dict_size: usize) -> Result<Vec<u8>, CompressionError> {
        // Flatten samples for training
        let flat: Vec<u8> = samples.iter()
            .flat_map(|s| s.iter().copied())
            .collect();

        zstd::dict::from_continuous(&flat, dict_size)
            .map_err(|e| CompressionError::ZstdError(e.to_string()))
    }

    /// Compress with dictionary
    pub fn compress_with_dict(&self, data: &[u8]) -> Result<Vec<u8>, CompressionError> {
        match &self.dictionary {
            Some(dict) => {
                let mut encoder = zstd::stream::Encoder::with_dictionary(
                    Vec::new(),
                    self.config.zstd_level,
                    dict,
                ).map_err(|e| CompressionError::ZstdError(e.to_string()))?;

                std::io::Write::write_all(&mut encoder, data)
                    .map_err(|e| CompressionError::ZstdError(e.to_string()))?;

                encoder.finish()
                    .map_err(|e| CompressionError::ZstdError(e.to_string()))
            }
            None => {
                // Fallback to regular compression
                let compressor = Compressor::new(self.config.clone());
                compressor.compress(data).map(|r| r.data)
            }
        }
    }
}
```

### Implementation Notes

- LZ4 uses `lz4_flex` crate (pure Rust, no C dependencies)
- ZSTD uses `zstd` crate with reasonable default level
- Compression is skipped for tiny blocks (< 64 bytes)
- If compression expands data, original is stored instead
- Statistics help tune compression parameters
- Dictionary compression is prepared for future optimization

## Files to Create/Modify

| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/compression/mod.rs` | Create | Compression module |
| `ecsdb-storage/src/compression/codec.rs` | Create | Codec implementations |
| `ecsdb-storage/src/compression/stats.rs` | Create | Compression statistics |
| `ecsdb-storage/src/lib.rs` | Modify | Add compression module |
| `ecsdb-storage/Cargo.toml` | Modify | Add lz4_flex, zstd dependencies |

## Testing Requirements

- [ ] Unit tests for LZ4 compression/decompression
- [ ] Unit tests for ZSTD compression/decompression
- [ ] Unit tests for level-based codec selection
- [ ] Tests for minimum ratio enforcement
- [ ] Benchmark compression throughput
- [ ] Benchmark decompression throughput

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lz4_roundtrip() {
        let compressor = Compressor::new(CompressionConfig {
            codec: Some(CompressionCodec::Lz4),
            ..Default::default()
        });

        let data = b"Hello, World! This is some test data that should compress.".repeat(100);
        let result = compressor.compress(&data).unwrap();

        assert!(result.is_compressed());
        assert!(result.ratio() > 1.0);

        let decompressed = compressor.decompress(&result.data, result.codec).unwrap();
        assert_eq!(decompressed, data);
    }

    #[test]
    fn test_zstd_roundtrip() {
        let compressor = Compressor::new(CompressionConfig {
            codec: Some(CompressionCodec::Zstd),
            ..Default::default()
        });

        let data = b"Hello, World! This is some test data that should compress.".repeat(100);
        let result = compressor.compress(&data).unwrap();

        assert!(result.is_compressed());
        assert!(result.ratio() > 1.0);

        let decompressed = compressor.decompress(&result.data, result.codec).unwrap();
        assert_eq!(decompressed, data);
    }

    #[test]
    fn test_incompressible_data_fallback() {
        let compressor = Compressor::new(CompressionConfig {
            codec: Some(CompressionCodec::Lz4),
            min_compression_ratio: 1.1,
            min_compression_size: 10,
            ..Default::default()
        });

        // Random data doesn't compress well
        let data: Vec<u8> = (0..1000).map(|i| (i * 17 % 256) as u8).collect();
        let result = compressor.compress(&data).unwrap();

        // Should fall back to uncompressed
        assert_eq!(result.codec, CompressionCodec::None);
    }

    #[test]
    fn test_small_data_skip() {
        let compressor = Compressor::new(CompressionConfig {
            codec: Some(CompressionCodec::Lz4),
            min_compression_size: 100,
            ..Default::default()
        });

        let data = b"small";
        let result = compressor.compress(data).unwrap();

        assert!(!result.is_compressed());
        assert_eq!(result.codec, CompressionCodec::None);
    }

    #[test]
    fn test_level_based_codec_selection() {
        assert_eq!(CompressionCodec::for_level(0), CompressionCodec::Lz4);
        assert_eq!(CompressionCodec::for_level(1), CompressionCodec::Lz4);
        assert_eq!(CompressionCodec::for_level(3), CompressionCodec::Lz4);
        assert_eq!(CompressionCodec::for_level(4), CompressionCodec::Zstd);
        assert_eq!(CompressionCodec::for_level(6), CompressionCodec::Zstd);
    }

    #[test]
    fn test_compression_stats() {
        let mut stats = CompressionStats::default();

        let result1 = CompressionResult {
            data: vec![0; 500],
            codec: CompressionCodec::Lz4,
            original_size: 1000,
            compressed_size: 500,
        };
        stats.record(&result1);

        let result2 = CompressionResult {
            data: vec![0; 100],
            codec: CompressionCodec::None,
            original_size: 100,
            compressed_size: 100,
        };
        stats.record(&result2);

        assert_eq!(stats.total_raw_bytes, 1100);
        assert_eq!(stats.total_compressed_bytes, 600);
        assert_eq!(stats.blocks_compressed, 1);
        assert_eq!(stats.blocks_uncompressed, 1);
        assert!((stats.overall_ratio() - 1.833).abs() < 0.01);
    }

    #[test]
    fn test_config_presets() {
        let fast = CompressionConfig::fast();
        assert_eq!(fast.codec, Some(CompressionCodec::Lz4));

        let ratio = CompressionConfig::high_ratio();
        assert_eq!(ratio.codec, Some(CompressionCodec::Zstd));
        assert!(ratio.zstd_level > fast.zstd_level);
    }

    // Benchmark tests (run with --release for meaningful results)
    #[test]
    #[ignore]
    fn bench_lz4_throughput() {
        use std::time::Instant;

        let compressor = Compressor::new(CompressionConfig {
            codec: Some(CompressionCodec::Lz4),
            ..Default::default()
        });

        let data: Vec<u8> = (0..1_000_000).map(|i| (i % 256) as u8).collect();

        let start = Instant::now();
        let iterations = 100;

        for _ in 0..iterations {
            let _ = compressor.compress(&data).unwrap();
        }

        let elapsed = start.elapsed();
        let throughput = (data.len() * iterations) as f64 / elapsed.as_secs_f64() / 1_000_000.0;
        println!("LZ4 compression throughput: {:.2} MB/s", throughput);
    }

    #[test]
    #[ignore]
    fn bench_zstd_throughput() {
        use std::time::Instant;

        let compressor = Compressor::new(CompressionConfig {
            codec: Some(CompressionCodec::Zstd),
            zstd_level: 3,
            ..Default::default()
        });

        let data: Vec<u8> = (0..1_000_000).map(|i| (i % 256) as u8).collect();

        let start = Instant::now();
        let iterations = 100;

        for _ in 0..iterations {
            let _ = compressor.compress(&data).unwrap();
        }

        let elapsed = start.elapsed();
        let throughput = (data.len() * iterations) as f64 / elapsed.as_secs_f64() / 1_000_000.0;
        println!("ZSTD (level 3) compression throughput: {:.2} MB/s", throughput);
    }
}
```

## Definition of Done

- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] LZ4 throughput meets target (~500 MB/s)
- [ ] ZSTD provides better ratio than LZ4
- [ ] Level-based selection working
- [ ] Documentation complete
- [ ] Code reviewed and approved
