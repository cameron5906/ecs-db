# TICKET-04-010: SSTable Statistics

## Metadata
- **Sprint:** 04
- **Priority:** P1
- **Complexity:** S
- **Depends On:** TICKET-04-004, TICKET-04-008, TICKET-04-009
- **Blocks:** None

## Description

Implement a dedicated statistics module for SSTable files that tracks key metrics used for compaction decisions, monitoring, and optimization. Statistics include key count, file size, compression ratio, tombstone density, key range, and age information.

The statistics are stored in the SSTable file and also exposed through an API for the compaction scheduler and monitoring systems.

## Acceptance Criteria

- [ ] Track key count, tombstone count, and total entries
- [ ] Track raw size and compressed size for compression ratio
- [ ] Track min/max keys for key range
- [ ] Track min/max sequence numbers for age
- [ ] Serialization format for SSTable storage
- [ ] API for accessing statistics at runtime
- [ ] Support for aggregating statistics across multiple SSTables

## Technical Details

### File Location
`ecsdb-storage/src/sstable/stats.rs`

### Data Structures

```rust
use std::time::{SystemTime, UNIX_EPOCH, Duration};

/// Comprehensive statistics for an SSTable file
#[derive(Debug, Clone)]
pub struct SSTableStatistics {
    /// Number of data entries (including tombstones)
    pub entry_count: u64,
    /// Number of unique keys
    pub key_count: u64,
    /// Number of tombstone entries
    pub tombstone_count: u64,
    /// Raw data size before compression (bytes)
    pub raw_data_size: u64,
    /// Compressed data size (bytes)
    pub compressed_data_size: u64,
    /// Total file size on disk (bytes)
    pub file_size: u64,
    /// Number of data blocks
    pub block_count: u64,
    /// Average block size (bytes)
    pub avg_block_size: u64,
    /// Smallest key in the SSTable
    pub min_key: Option<Vec<u8>>,
    /// Largest key in the SSTable
    pub max_key: Option<Vec<u8>>,
    /// Minimum sequence number
    pub min_sequence: u64,
    /// Maximum sequence number
    pub max_sequence: u64,
    /// Creation timestamp (nanos since epoch)
    pub created_at: u64,
    /// LSM level
    pub level: u32,
    /// Index size (bytes)
    pub index_size: u64,
    /// Bloom filter size (bytes)
    pub bloom_filter_size: u64,
}

impl Default for SSTableStatistics {
    fn default() -> Self {
        Self {
            entry_count: 0,
            key_count: 0,
            tombstone_count: 0,
            raw_data_size: 0,
            compressed_data_size: 0,
            file_size: 0,
            block_count: 0,
            avg_block_size: 0,
            min_key: None,
            max_key: None,
            min_sequence: u64::MAX,
            max_sequence: 0,
            created_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or(Duration::ZERO)
                .as_nanos() as u64,
            level: 0,
            index_size: 0,
            bloom_filter_size: 0,
        }
    }
}

impl SSTableStatistics {
    /// Create new statistics for a given level
    pub fn new(level: u32) -> Self {
        Self {
            level,
            ..Default::default()
        }
    }

    /// Compression ratio (raw/compressed), higher is better
    pub fn compression_ratio(&self) -> f64 {
        if self.compressed_data_size == 0 {
            1.0
        } else {
            self.raw_data_size as f64 / self.compressed_data_size as f64
        }
    }

    /// Tombstone ratio (tombstones/total)
    pub fn tombstone_ratio(&self) -> f64 {
        if self.entry_count == 0 {
            0.0
        } else {
            self.tombstone_count as f64 / self.entry_count as f64
        }
    }

    /// Space amplification (file_size/raw_data)
    pub fn space_amplification(&self) -> f64 {
        if self.raw_data_size == 0 {
            1.0
        } else {
            self.file_size as f64 / self.raw_data_size as f64
        }
    }

    /// Average key size (approximate)
    pub fn avg_key_size(&self) -> usize {
        if self.key_count == 0 {
            0
        } else {
            let min_len = self.min_key.as_ref().map(|k| k.len()).unwrap_or(0);
            let max_len = self.max_key.as_ref().map(|k| k.len()).unwrap_or(0);
            (min_len + max_len) / 2
        }
    }

    /// Age of the SSTable in seconds
    pub fn age_seconds(&self) -> u64 {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
            .as_nanos() as u64;

        if now > self.created_at {
            (now - self.created_at) / 1_000_000_000
        } else {
            0
        }
    }

    /// Check if key range overlaps with another SSTable
    pub fn overlaps(&self, other: &SSTableStatistics) -> bool {
        match (&self.min_key, &self.max_key, &other.min_key, &other.max_key) {
            (Some(self_min), Some(self_max), Some(other_min), Some(other_max)) => {
                self_min <= other_max && other_min <= self_max
            }
            _ => true, // If either is unbounded, assume overlap
        }
    }

    /// Check if this SSTable contains the given key (based on range)
    pub fn may_contain_key(&self, key: &[u8]) -> bool {
        let above_min = self.min_key.as_ref()
            .map(|k| key >= k.as_slice())
            .unwrap_or(true);
        let below_max = self.max_key.as_ref()
            .map(|k| key <= k.as_slice())
            .unwrap_or(true);
        above_min && below_max
    }

    /// Score for compaction priority (higher = should compact sooner)
    pub fn compaction_score(&self) -> f64 {
        // Factors:
        // 1. Tombstone ratio (more tombstones = higher priority)
        // 2. Age (older = higher priority)
        // 3. Size (larger = higher priority for size-tiered)

        let tombstone_factor = self.tombstone_ratio() * 100.0;
        let age_factor = (self.age_seconds() as f64 / 3600.0).min(24.0); // Cap at 24 hours
        let size_factor = (self.file_size as f64 / (64 * 1024 * 1024) as f64).min(4.0);

        tombstone_factor * 2.0 + age_factor + size_factor
    }
}
```

### Serialization

```rust
/// Serialization format version
pub const STATS_FORMAT_VERSION: u8 = 1;

impl SSTableStatistics {
    /// Serialize statistics to bytes
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(256);

        // Version
        buf.push(STATS_FORMAT_VERSION);

        // Fixed fields (using little-endian)
        buf.extend_from_slice(&self.entry_count.to_le_bytes());
        buf.extend_from_slice(&self.key_count.to_le_bytes());
        buf.extend_from_slice(&self.tombstone_count.to_le_bytes());
        buf.extend_from_slice(&self.raw_data_size.to_le_bytes());
        buf.extend_from_slice(&self.compressed_data_size.to_le_bytes());
        buf.extend_from_slice(&self.file_size.to_le_bytes());
        buf.extend_from_slice(&self.block_count.to_le_bytes());
        buf.extend_from_slice(&self.avg_block_size.to_le_bytes());
        buf.extend_from_slice(&self.min_sequence.to_le_bytes());
        buf.extend_from_slice(&self.max_sequence.to_le_bytes());
        buf.extend_from_slice(&self.created_at.to_le_bytes());
        buf.extend_from_slice(&self.level.to_le_bytes());
        buf.extend_from_slice(&self.index_size.to_le_bytes());
        buf.extend_from_slice(&self.bloom_filter_size.to_le_bytes());

        // Variable-length fields
        Self::encode_optional_bytes(&mut buf, &self.min_key);
        Self::encode_optional_bytes(&mut buf, &self.max_key);

        buf
    }

    /// Deserialize statistics from bytes
    pub fn from_bytes(data: &[u8]) -> Result<Self, StatsError> {
        if data.is_empty() {
            return Err(StatsError::InvalidData("Empty data".into()));
        }

        let version = data[0];
        if version > STATS_FORMAT_VERSION {
            return Err(StatsError::UnsupportedVersion(version));
        }

        let mut offset = 1;

        let entry_count = Self::read_u64(data, &mut offset)?;
        let key_count = Self::read_u64(data, &mut offset)?;
        let tombstone_count = Self::read_u64(data, &mut offset)?;
        let raw_data_size = Self::read_u64(data, &mut offset)?;
        let compressed_data_size = Self::read_u64(data, &mut offset)?;
        let file_size = Self::read_u64(data, &mut offset)?;
        let block_count = Self::read_u64(data, &mut offset)?;
        let avg_block_size = Self::read_u64(data, &mut offset)?;
        let min_sequence = Self::read_u64(data, &mut offset)?;
        let max_sequence = Self::read_u64(data, &mut offset)?;
        let created_at = Self::read_u64(data, &mut offset)?;
        let level = Self::read_u32(data, &mut offset)?;
        let index_size = Self::read_u64(data, &mut offset)?;
        let bloom_filter_size = Self::read_u64(data, &mut offset)?;

        let min_key = Self::decode_optional_bytes(data, &mut offset)?;
        let max_key = Self::decode_optional_bytes(data, &mut offset)?;

        Ok(Self {
            entry_count,
            key_count,
            tombstone_count,
            raw_data_size,
            compressed_data_size,
            file_size,
            block_count,
            avg_block_size,
            min_key,
            max_key,
            min_sequence,
            max_sequence,
            created_at,
            level,
            index_size,
            bloom_filter_size,
        })
    }

    fn read_u64(data: &[u8], offset: &mut usize) -> Result<u64, StatsError> {
        if *offset + 8 > data.len() {
            return Err(StatsError::InvalidData("Unexpected end of data".into()));
        }
        let value = u64::from_le_bytes(data[*offset..*offset + 8].try_into().unwrap());
        *offset += 8;
        Ok(value)
    }

    fn read_u32(data: &[u8], offset: &mut usize) -> Result<u32, StatsError> {
        if *offset + 4 > data.len() {
            return Err(StatsError::InvalidData("Unexpected end of data".into()));
        }
        let value = u32::from_le_bytes(data[*offset..*offset + 4].try_into().unwrap());
        *offset += 4;
        Ok(value)
    }

    fn encode_optional_bytes(buf: &mut Vec<u8>, data: &Option<Vec<u8>>) {
        match data {
            Some(bytes) => {
                buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                buf.extend_from_slice(bytes);
            }
            None => {
                buf.extend_from_slice(&0u32.to_le_bytes());
            }
        }
    }

    fn decode_optional_bytes(data: &[u8], offset: &mut usize) -> Result<Option<Vec<u8>>, StatsError> {
        if *offset + 4 > data.len() {
            return Err(StatsError::InvalidData("Unexpected end of data".into()));
        }

        let len = u32::from_le_bytes(data[*offset..*offset + 4].try_into().unwrap()) as usize;
        *offset += 4;

        if len == 0 {
            return Ok(None);
        }

        if *offset + len > data.len() {
            return Err(StatsError::InvalidData("Key length exceeds data".into()));
        }

        let bytes = data[*offset..*offset + len].to_vec();
        *offset += len;
        Ok(Some(bytes))
    }
}
```

### Aggregation

```rust
/// Aggregated statistics across multiple SSTables
#[derive(Debug, Clone, Default)]
pub struct AggregatedStats {
    /// Number of SSTables
    pub sstable_count: usize,
    /// Total entries
    pub total_entries: u64,
    /// Total tombstones
    pub total_tombstones: u64,
    /// Total file size
    pub total_file_size: u64,
    /// Total raw data size
    pub total_raw_size: u64,
    /// Total compressed size
    pub total_compressed_size: u64,
    /// Minimum key across all SSTables
    pub min_key: Option<Vec<u8>>,
    /// Maximum key across all SSTables
    pub max_key: Option<Vec<u8>>,
    /// Per-level statistics
    pub by_level: Vec<LevelStats>,
}

/// Statistics for a single level
#[derive(Debug, Clone, Default)]
pub struct LevelStats {
    pub level: u32,
    pub sstable_count: usize,
    pub total_size: u64,
    pub total_entries: u64,
}

impl AggregatedStats {
    /// Create aggregated statistics from multiple SSTables
    pub fn from_sstables(stats: &[SSTableStatistics]) -> Self {
        let mut agg = Self::default();
        agg.sstable_count = stats.len();

        // Find max level
        let max_level = stats.iter()
            .map(|s| s.level)
            .max()
            .unwrap_or(0);

        agg.by_level = (0..=max_level)
            .map(|l| LevelStats { level: l, ..Default::default() })
            .collect();

        for stat in stats {
            agg.total_entries += stat.entry_count;
            agg.total_tombstones += stat.tombstone_count;
            agg.total_file_size += stat.file_size;
            agg.total_raw_size += stat.raw_data_size;
            agg.total_compressed_size += stat.compressed_data_size;

            // Update key range
            if let Some(ref key) = stat.min_key {
                agg.min_key = match &agg.min_key {
                    Some(existing) if key < existing => Some(key.clone()),
                    None => Some(key.clone()),
                    existing => existing.clone(),
                };
            }
            if let Some(ref key) = stat.max_key {
                agg.max_key = match &agg.max_key {
                    Some(existing) if key > existing => Some(key.clone()),
                    None => Some(key.clone()),
                    existing => existing.clone(),
                };
            }

            // Update level stats
            if let Some(level_stat) = agg.by_level.get_mut(stat.level as usize) {
                level_stat.sstable_count += 1;
                level_stat.total_size += stat.file_size;
                level_stat.total_entries += stat.entry_count;
            }
        }

        agg
    }

    /// Overall compression ratio
    pub fn compression_ratio(&self) -> f64 {
        if self.total_compressed_size == 0 {
            1.0
        } else {
            self.total_raw_size as f64 / self.total_compressed_size as f64
        }
    }

    /// Overall tombstone ratio
    pub fn tombstone_ratio(&self) -> f64 {
        if self.total_entries == 0 {
            0.0
        } else {
            self.total_tombstones as f64 / self.total_entries as f64
        }
    }
}

/// Errors related to statistics operations
#[derive(Debug, thiserror::Error)]
pub enum StatsError {
    #[error("Invalid statistics data: {0}")]
    InvalidData(String),

    #[error("Unsupported statistics format version: {0}")]
    UnsupportedVersion(u8),
}
```

### Implementation Notes

- Statistics are collected during SSTable write and stored in the file
- Key metrics for compaction: tombstone ratio, overlap, age
- Compression ratio helps tune compression settings
- Aggregated stats provide LSM-wide view for monitoring

## Files to Create/Modify

| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/sstable/stats.rs` | Create | Statistics implementation |
| `ecsdb-storage/src/sstable/mod.rs` | Modify | Export stats types |

## Testing Requirements

- [ ] Unit tests for statistics calculation
- [ ] Unit tests for serialization roundtrip
- [ ] Unit tests for aggregation
- [ ] Tests for derived metrics (ratios, scores)

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_stats() {
        let stats = SSTableStatistics::default();
        assert_eq!(stats.entry_count, 0);
        assert_eq!(stats.compression_ratio(), 1.0);
        assert_eq!(stats.tombstone_ratio(), 0.0);
    }

    #[test]
    fn test_compression_ratio() {
        let mut stats = SSTableStatistics::default();
        stats.raw_data_size = 1000;
        stats.compressed_data_size = 500;

        assert_eq!(stats.compression_ratio(), 2.0);
    }

    #[test]
    fn test_tombstone_ratio() {
        let mut stats = SSTableStatistics::default();
        stats.entry_count = 100;
        stats.tombstone_count = 25;

        assert_eq!(stats.tombstone_ratio(), 0.25);
    }

    #[test]
    fn test_serialization_roundtrip() {
        let mut stats = SSTableStatistics::new(2);
        stats.entry_count = 1000;
        stats.key_count = 950;
        stats.tombstone_count = 50;
        stats.raw_data_size = 100000;
        stats.compressed_data_size = 50000;
        stats.file_size = 55000;
        stats.min_key = Some(b"aaa".to_vec());
        stats.max_key = Some(b"zzz".to_vec());
        stats.min_sequence = 100;
        stats.max_sequence = 1100;

        let bytes = stats.to_bytes();
        let decoded = SSTableStatistics::from_bytes(&bytes).unwrap();

        assert_eq!(decoded.entry_count, 1000);
        assert_eq!(decoded.key_count, 950);
        assert_eq!(decoded.tombstone_count, 50);
        assert_eq!(decoded.level, 2);
        assert_eq!(decoded.min_key, Some(b"aaa".to_vec()));
        assert_eq!(decoded.max_key, Some(b"zzz".to_vec()));
    }

    #[test]
    fn test_overlaps() {
        let mut stats1 = SSTableStatistics::default();
        stats1.min_key = Some(b"a".to_vec());
        stats1.max_key = Some(b"m".to_vec());

        let mut stats2 = SSTableStatistics::default();
        stats2.min_key = Some(b"k".to_vec());
        stats2.max_key = Some(b"z".to_vec());

        let mut stats3 = SSTableStatistics::default();
        stats3.min_key = Some(b"n".to_vec());
        stats3.max_key = Some(b"z".to_vec());

        assert!(stats1.overlaps(&stats2)); // Overlapping
        assert!(!stats1.overlaps(&stats3)); // Non-overlapping
    }

    #[test]
    fn test_may_contain_key() {
        let mut stats = SSTableStatistics::default();
        stats.min_key = Some(b"bbb".to_vec());
        stats.max_key = Some(b"yyy".to_vec());

        assert!(stats.may_contain_key(b"ccc"));
        assert!(stats.may_contain_key(b"bbb"));
        assert!(stats.may_contain_key(b"yyy"));
        assert!(!stats.may_contain_key(b"aaa"));
        assert!(!stats.may_contain_key(b"zzz"));
    }

    #[test]
    fn test_aggregation() {
        let stats: Vec<_> = (0..5).map(|i| {
            let mut s = SSTableStatistics::new(i % 3);
            s.entry_count = 1000;
            s.tombstone_count = 100;
            s.file_size = 10000;
            s.raw_data_size = 15000;
            s.compressed_data_size = 10000;
            s
        }).collect();

        let agg = AggregatedStats::from_sstables(&stats);

        assert_eq!(agg.sstable_count, 5);
        assert_eq!(agg.total_entries, 5000);
        assert_eq!(agg.total_tombstones, 500);
        assert_eq!(agg.total_file_size, 50000);
        assert_eq!(agg.tombstone_ratio(), 0.1);
        assert_eq!(agg.compression_ratio(), 1.5);
    }
}
```

## Definition of Done

- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Serialization format documented
- [ ] Metrics accurate and useful
- [ ] Documentation complete
- [ ] Code reviewed and approved
