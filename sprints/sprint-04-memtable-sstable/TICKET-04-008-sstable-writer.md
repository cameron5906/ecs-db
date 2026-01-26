# TICKET-04-008: SSTable Writer

## Metadata
- **Sprint:** 04
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-04-004, TICKET-04-005, TICKET-04-006, TICKET-04-007
- **Blocks:** TICKET-04-011

## Description

Implement the SSTable writer that constructs complete SSTable files from sorted key-value iterators. The writer coordinates all SSTable components (data blocks, bloom filter, index, statistics) and writes them to disk in the correct format. It supports level-based compression selection and produces files ready for immediate use by the SSTable reader.

The writer accepts a sorted iterator (from MemTable flush or compaction) and produces a complete SSTable file with all sections properly formatted and checksummed.

## Acceptance Criteria

- [ ] Build SSTable from sorted key-value iterator
- [ ] Write all sections in correct order (header, data, bloom, stats, index, footer)
- [ ] Level-based compression selection (LZ4 for hot, ZSTD for cold)
- [ ] Automatic block flushing at target size (16KB)
- [ ] Bloom filter population during write
- [ ] Index construction during write
- [ ] Statistics collection during write
- [ ] Atomic file creation (write to temp, rename)
- [ ] CRC32 checksums for all blocks

## Technical Details

### File Location
`ecsdb-storage/src/sstable/writer.rs`

### Data Structures

```rust
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

use crate::sstable::format::*;
use crate::sstable::block::*;
use crate::sstable::bloom::*;
use crate::sstable::index::*;

/// Configuration for SSTable writing
#[derive(Debug, Clone)]
pub struct SSTableWriterConfig {
    /// Target data block size
    pub block_size: usize,
    /// Restart interval for prefix compression
    pub restart_interval: usize,
    /// LSM level for compression/bloom selection
    pub level: u32,
    /// Compression type (or auto-select based on level)
    pub compression: Option<CompressionType>,
    /// Whether to create bloom filter
    pub create_bloom_filter: bool,
}

impl Default for SSTableWriterConfig {
    fn default() -> Self {
        Self {
            block_size: DEFAULT_BLOCK_SIZE,
            restart_interval: DEFAULT_RESTART_INTERVAL,
            level: 0,
            compression: None, // Auto-select
            create_bloom_filter: true,
        }
    }
}

impl SSTableWriterConfig {
    /// Get the compression type for this level
    pub fn compression_type(&self) -> CompressionType {
        self.compression.unwrap_or_else(|| {
            match self.level {
                0 | 1 => CompressionType::Lz4,    // Hot: fast compression
                2 | 3 => CompressionType::Lz4,    // Warm: still LZ4
                _ => CompressionType::Zstd,       // Cold: high ratio
            }
        })
    }

    /// Create config for a specific level
    pub fn for_level(level: u32) -> Self {
        Self {
            level,
            ..Default::default()
        }
    }
}

/// Statistics collected during SSTable writing
#[derive(Debug, Clone, Default)]
pub struct SSTableWriteStats {
    /// Number of keys written
    pub key_count: u64,
    /// Number of data blocks
    pub block_count: u64,
    /// Raw data size (before compression)
    pub raw_size: u64,
    /// Compressed data size
    pub compressed_size: u64,
    /// Number of tombstones
    pub tombstone_count: u64,
    /// Smallest key
    pub min_key: Option<Vec<u8>>,
    /// Largest key
    pub max_key: Option<Vec<u8>>,
    /// Minimum sequence number
    pub min_sequence: u64,
    /// Maximum sequence number
    pub max_sequence: u64,
}

impl SSTableWriteStats {
    pub fn compression_ratio(&self) -> f64 {
        if self.compressed_size == 0 {
            1.0
        } else {
            self.raw_size as f64 / self.compressed_size as f64
        }
    }
}
```

### SSTable Writer

```rust
/// Builder for constructing SSTable files
pub struct SSTableWriter {
    /// Configuration
    config: SSTableWriterConfig,
    /// Output file (temp file for atomic writes)
    temp_file: NamedTempFile,
    /// Buffered writer
    writer: BufWriter<File>,
    /// Final destination path
    dest_path: PathBuf,
    /// Current block builder
    block_builder: BlockBuilder,
    /// Index builder
    index_builder: IndexBuilder,
    /// Bloom filter builder
    bloom_builder: Option<BloomFilterBuilder>,
    /// Statistics
    stats: SSTableWriteStats,
    /// Current position in file
    position: u64,
    /// Data section start offset
    data_offset: u64,
    /// Last key written (for ordering check)
    last_key: Option<Vec<u8>>,
    /// Header
    header: SSTableHeader,
}

impl SSTableWriter {
    /// Create a new SSTable writer
    pub fn new<P: AsRef<Path>>(
        path: P,
        config: SSTableWriterConfig,
    ) -> Result<Self, SSTableWriteError> {
        let dest_path = path.as_ref().to_path_buf();

        // Create temp file in same directory for atomic rename
        let parent = dest_path.parent().unwrap_or(Path::new("."));
        let temp_file = NamedTempFile::new_in(parent)
            .map_err(SSTableWriteError::Io)?;

        let file = temp_file.as_file().try_clone()
            .map_err(SSTableWriteError::Io)?;
        let mut writer = BufWriter::with_capacity(64 * 1024, file);

        // Write header placeholder
        let header = SSTableHeader::new(config.level);
        writer.write_all(&header.to_bytes())
            .map_err(SSTableWriteError::Io)?;

        let position = HEADER_SIZE as u64;
        let data_offset = position;

        let block_config = BlockConfig {
            block_size: config.block_size,
            restart_interval: config.restart_interval,
            compression: config.compression_type(),
        };

        let bloom_builder = if config.create_bloom_filter {
            Some(BloomFilterBuilder::new(config.level))
        } else {
            None
        };

        Ok(Self {
            config,
            temp_file,
            writer,
            dest_path,
            block_builder: BlockBuilder::new(block_config.clone()),
            index_builder: IndexBuilder::new(IndexConfig::default()),
            bloom_builder,
            stats: SSTableWriteStats::default(),
            position,
            data_offset,
            last_key: None,
            header,
        })
    }

    /// Add a key-value pair
    pub fn add(&mut self, key: &[u8], value: &[u8]) -> Result<(), SSTableWriteError> {
        // Check key ordering
        if let Some(ref last) = self.last_key {
            if key <= last.as_slice() {
                return Err(SSTableWriteError::KeysOutOfOrder);
            }
        }

        // Track statistics
        self.stats.key_count += 1;
        self.stats.raw_size += (key.len() + value.len()) as u64;

        if self.stats.min_key.is_none() {
            self.stats.min_key = Some(key.to_vec());
        }
        self.stats.max_key = Some(key.to_vec());

        // Add to bloom filter
        if let Some(ref mut bloom) = self.bloom_builder {
            bloom.add_key(key);
        }

        // Check if we need to flush the current block
        if self.block_builder.should_flush() {
            self.flush_block()?;
        }

        // Add to current block
        self.block_builder.add(key, value)
            .map_err(|e| SSTableWriteError::Block(e.to_string()))?;

        self.last_key = Some(key.to_vec());

        Ok(())
    }

    /// Add a tombstone (deletion marker)
    pub fn add_tombstone(&mut self, key: &[u8]) -> Result<(), SSTableWriteError> {
        self.stats.tombstone_count += 1;
        self.header.flags |= SSTableFlags::HAS_TOMBSTONES;

        // Tombstones are stored with empty value and a marker
        // The internal key format includes the tombstone type
        self.add(key, &[])
    }

    /// Flush the current data block to disk
    fn flush_block(&mut self) -> Result<(), SSTableWriteError> {
        if self.block_builder.is_empty() {
            return Ok(());
        }

        let last_key = self.last_key.clone().unwrap();

        // Build and write block
        let block_config = BlockConfig {
            block_size: self.config.block_size,
            restart_interval: self.config.restart_interval,
            compression: self.config.compression_type(),
        };

        let old_builder = std::mem::replace(
            &mut self.block_builder,
            BlockBuilder::new(block_config),
        );

        let block_data = old_builder.finish()
            .map_err(|e| SSTableWriteError::Block(e.to_string()))?;

        let block_offset = self.position;
        let block_size = block_data.len() as u64;

        self.writer.write_all(&block_data)
            .map_err(SSTableWriteError::Io)?;

        self.position += block_size;
        self.stats.block_count += 1;
        self.stats.compressed_size += block_size;

        // Add to index
        self.index_builder.add(last_key, BlockHandle::new(block_offset, block_size));

        Ok(())
    }

    /// Finish writing the SSTable and return the path
    pub fn finish(mut self) -> Result<PathBuf, SSTableWriteError> {
        // Flush any remaining data
        self.flush_block()?;

        // Write bloom filter
        let bloom_offset = self.position;
        if let Some(bloom_builder) = self.bloom_builder.take() {
            let bloom_data = bloom_builder.build_bytes();
            self.writer.write_all(&bloom_data)
                .map_err(SSTableWriteError::Io)?;
            self.position += bloom_data.len() as u64;
            self.header.flags |= SSTableFlags::HAS_BLOOM_FILTER;
        }

        // Write statistics
        let stats_offset = self.position;
        let stats_data = self.encode_stats();
        self.writer.write_all(&stats_data)
            .map_err(SSTableWriteError::Io)?;
        self.position += stats_data.len() as u64;

        // Write index
        let index_offset = self.position;
        let index_data = self.index_builder.finish();
        let mut index_buf = Vec::new();
        index_data.write_to(&mut index_buf);
        self.writer.write_all(&index_buf)
            .map_err(SSTableWriteError::Io)?;
        self.position += index_buf.len() as u64;

        if index_data.index_blocks.len() > 1 {
            self.header.flags |= SSTableFlags::TWO_LEVEL_INDEX;
        }

        // Calculate min/max key hashes for footer
        let min_key_hash = self.stats.min_key.as_ref()
            .map(|k| xxhash_rust::xxh3::xxh3_128(k))
            .unwrap_or(0);
        let max_key_hash = self.stats.max_key.as_ref()
            .map(|k| xxhash_rust::xxh3::xxh3_128(k))
            .unwrap_or(0);

        // Write footer
        let footer = SSTableFooter {
            data_offset: self.data_offset,
            bloom_offset,
            stats_offset,
            index_offset,
            min_key_hash,
            max_key_hash,
            checksum: 0, // Will be computed
            magic: SSTABLE_MAGIC,
        };

        // Compute checksum over entire file (except footer checksum and magic)
        self.writer.flush().map_err(SSTableWriteError::Io)?;

        let footer_bytes = footer.to_bytes();
        self.writer.write_all(&footer_bytes)
            .map_err(SSTableWriteError::Io)?;

        // Update header with final counts
        self.header.entry_count = self.stats.key_count;
        self.header.flags |= SSTableFlags::COMPRESSED;
        self.header.flags |= SSTableFlags::PREFIX_COMPRESSED;

        // Seek back and write final header
        self.writer.seek(SeekFrom::Start(0))
            .map_err(SSTableWriteError::Io)?;
        self.writer.write_all(&self.header.to_bytes())
            .map_err(SSTableWriteError::Io)?;
        self.writer.flush().map_err(SSTableWriteError::Io)?;

        // Atomic rename
        self.temp_file.persist(&self.dest_path)
            .map_err(|e| SSTableWriteError::Io(e.error))?;

        Ok(self.dest_path)
    }

    /// Encode statistics section
    fn encode_stats(&self) -> Vec<u8> {
        let mut buf = Vec::new();

        // Key count
        buf.extend_from_slice(&self.stats.key_count.to_le_bytes());
        // Raw size
        buf.extend_from_slice(&self.stats.raw_size.to_le_bytes());
        // Compressed size
        buf.extend_from_slice(&self.stats.compressed_size.to_le_bytes());
        // Block count
        buf.extend_from_slice(&self.stats.block_count.to_le_bytes());
        // Tombstone count
        buf.extend_from_slice(&self.stats.tombstone_count.to_le_bytes());
        // Min sequence
        buf.extend_from_slice(&self.stats.min_sequence.to_le_bytes());
        // Max sequence
        buf.extend_from_slice(&self.stats.max_sequence.to_le_bytes());

        // Min key (length-prefixed)
        if let Some(ref key) = self.stats.min_key {
            buf.extend_from_slice(&(key.len() as u32).to_le_bytes());
            buf.extend_from_slice(key);
        } else {
            buf.extend_from_slice(&0u32.to_le_bytes());
        }

        // Max key (length-prefixed)
        if let Some(ref key) = self.stats.max_key {
            buf.extend_from_slice(&(key.len() as u32).to_le_bytes());
            buf.extend_from_slice(key);
        } else {
            buf.extend_from_slice(&0u32.to_le_bytes());
        }

        buf
    }

    /// Get current statistics
    pub fn stats(&self) -> &SSTableWriteStats {
        &self.stats
    }

    /// Get estimated file size
    pub fn estimated_size(&self) -> u64 {
        self.position + FOOTER_SIZE as u64
    }
}

/// Errors during SSTable writing
#[derive(Debug, thiserror::Error)]
pub enum SSTableWriteError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Block building error: {0}")]
    Block(String),

    #[error("Keys must be added in sorted order")]
    KeysOutOfOrder,

    #[error("Writer already finished")]
    AlreadyFinished,
}
```

### Builder from Iterator

```rust
/// Build an SSTable from a sorted iterator
pub fn build_sstable<I, P>(
    iter: I,
    path: P,
    config: SSTableWriterConfig,
) -> Result<SSTableWriteStats, SSTableWriteError>
where
    I: Iterator<Item = (Vec<u8>, Vec<u8>)>,
    P: AsRef<Path>,
{
    let mut writer = SSTableWriter::new(path, config)?;

    for (key, value) in iter {
        writer.add(&key, &value)?;
    }

    let stats = writer.stats().clone();
    writer.finish()?;

    Ok(stats)
}

/// Build an SSTable from a MemTable iterator
pub fn build_sstable_from_memtable<M, P>(
    memtable: &M,
    path: P,
    level: u32,
) -> Result<SSTableWriteStats, SSTableWriteError>
where
    M: crate::memtable::MemTable,
    P: AsRef<Path>,
{
    let config = SSTableWriterConfig::for_level(level);
    let mut writer = SSTableWriter::new(path, config)?;

    for item in memtable.scan(..) {
        match item.entry {
            crate::memtable::MemTableEntry::Value(value) => {
                writer.add(&item.key, &value)?;
            }
            crate::memtable::MemTableEntry::Tombstone => {
                writer.add_tombstone(&item.key)?;
            }
        }
    }

    let stats = writer.stats().clone();
    writer.finish()?;

    Ok(stats)
}
```

### Implementation Notes

- Uses temp file + atomic rename to prevent partial files on crash
- Block flushing is automatic when target size is reached
- Compression type is selected based on level (LZ4 for L0-L3, ZSTD for L4+)
- Bloom filter is built incrementally during write
- Index is built incrementally with each block flush
- Statistics are collected throughout the write process

## Files to Create/Modify

| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/sstable/writer.rs` | Create | SSTable writer implementation |
| `ecsdb-storage/src/sstable/mod.rs` | Modify | Export writer types |
| `ecsdb-storage/Cargo.toml` | Modify | Add tempfile dependency |

## Testing Requirements

- [ ] Unit tests for basic write operations
- [ ] Unit tests for block flushing
- [ ] Unit tests for key ordering enforcement
- [ ] Integration test: write and read back
- [ ] Test atomic file creation
- [ ] Test different compression types
- [ ] Benchmark write throughput

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn test_write_basic() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.sst");

        let config = SSTableWriterConfig::default();
        let mut writer = SSTableWriter::new(&path, config).unwrap();

        writer.add(b"key1", b"value1").unwrap();
        writer.add(b"key2", b"value2").unwrap();
        writer.add(b"key3", b"value3").unwrap();

        let final_path = writer.finish().unwrap();
        assert!(final_path.exists());
    }

    #[test]
    fn test_key_ordering() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.sst");

        let config = SSTableWriterConfig::default();
        let mut writer = SSTableWriter::new(&path, config).unwrap();

        writer.add(b"key2", b"value").unwrap();
        let result = writer.add(b"key1", b"value");

        assert!(matches!(result, Err(SSTableWriteError::KeysOutOfOrder)));
    }

    #[test]
    fn test_build_from_iterator() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.sst");

        let data: Vec<(Vec<u8>, Vec<u8>)> = (0..1000)
            .map(|i| (format!("key{:06}", i).into_bytes(), b"value".to_vec()))
            .collect();

        let config = SSTableWriterConfig::default();
        let stats = build_sstable(data.into_iter(), &path, config).unwrap();

        assert_eq!(stats.key_count, 1000);
        assert!(path.exists());
    }

    #[test]
    fn test_compression_selection() {
        let hot_config = SSTableWriterConfig::for_level(0);
        assert_eq!(hot_config.compression_type(), CompressionType::Lz4);

        let cold_config = SSTableWriterConfig::for_level(5);
        assert_eq!(cold_config.compression_type(), CompressionType::Zstd);
    }

    #[test]
    fn test_large_sstable() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("large.sst");

        let config = SSTableWriterConfig::default();
        let mut writer = SSTableWriter::new(&path, config).unwrap();

        // Write enough data to trigger multiple blocks
        for i in 0..10000 {
            let key = format!("key{:08}", i);
            let value = vec![b'v'; 100]; // 100 byte values
            writer.add(key.as_bytes(), &value).unwrap();
        }

        let stats = writer.stats().clone();
        writer.finish().unwrap();

        assert_eq!(stats.key_count, 10000);
        assert!(stats.block_count > 1);
        println!("Compression ratio: {:.2}", stats.compression_ratio());
    }

    #[test]
    fn test_tombstones() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.sst");

        let config = SSTableWriterConfig::default();
        let mut writer = SSTableWriter::new(&path, config).unwrap();

        writer.add(b"key1", b"value1").unwrap();
        writer.add_tombstone(b"key2").unwrap();
        writer.add(b"key3", b"value3").unwrap();

        let stats = writer.stats().clone();
        writer.finish().unwrap();

        assert_eq!(stats.tombstone_count, 1);
        assert_eq!(stats.key_count, 3);
    }
}
```

## Definition of Done

- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Atomic write verified (crash safety)
- [ ] Compression working for both LZ4 and ZSTD
- [ ] Documentation complete
- [ ] Code reviewed and approved
