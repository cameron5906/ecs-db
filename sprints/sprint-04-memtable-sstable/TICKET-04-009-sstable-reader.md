# TICKET-04-009: SSTable Reader

## Metadata
- **Sprint:** 04
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-04-004, TICKET-04-005, TICKET-04-006, TICKET-04-007, TICKET-04-008
- **Blocks:** TICKET-04-011

## Description

Implement the SSTable reader that provides point lookups and range scans over SSTable files. The reader uses memory-mapped I/O (mmap) for efficient access to the file contents, the bloom filter to avoid unnecessary block reads, and the two-level index for fast key location.

The reader supports both single-key lookups and iterator-based range scans, with lazy block loading for memory efficiency.

## Acceptance Criteria

- [ ] Memory-mapped file access for efficient I/O
- [ ] Point lookup with bloom filter pre-check
- [ ] Range scan with iterator interface
- [ ] Two-level index navigation
- [ ] Block caching for repeated access
- [ ] Thread-safe concurrent reads
- [ ] Proper error handling for corrupted files

## Technical Details

### File Location
`ecsdb-storage/src/sstable/reader.rs`

### Data Structures

```rust
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use memmap2::{Mmap, MmapOptions};

use crate::sstable::format::*;
use crate::sstable::block::*;
use crate::sstable::bloom::*;
use crate::sstable::index::*;

/// Handle to an open SSTable file
pub struct SSTableReader {
    /// Path to the SSTable file
    path: PathBuf,
    /// Memory-mapped file contents
    mmap: Mmap,
    /// Parsed header
    header: SSTableHeader,
    /// Parsed footer
    footer: SSTableFooter,
    /// Bloom filter (if present)
    bloom_filter: Option<BloomFilter>,
    /// Index reader
    index: IndexReader,
    /// Statistics
    stats: SSTableStats,
}

/// Statistics parsed from the SSTable
#[derive(Debug, Clone)]
pub struct SSTableStats {
    pub key_count: u64,
    pub raw_size: u64,
    pub compressed_size: u64,
    pub block_count: u64,
    pub tombstone_count: u64,
    pub min_sequence: u64,
    pub max_sequence: u64,
    pub min_key: Option<Vec<u8>>,
    pub max_key: Option<Vec<u8>>,
}

/// Result of a point lookup
#[derive(Debug)]
pub enum LookupResult {
    /// Key found with value
    Found(Vec<u8>),
    /// Key found but deleted (tombstone)
    Deleted,
    /// Key not found
    NotFound,
}

impl SSTableReader {
    /// Open an SSTable file
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, SSTableReadError> {
        let path = path.as_ref().to_path_buf();
        let file = File::open(&path)?;

        let mmap = unsafe {
            MmapOptions::new().map(&file)?
        };

        if mmap.len() < HEADER_SIZE + FOOTER_SIZE {
            return Err(SSTableReadError::FileTooSmall);
        }

        // Parse header
        let header_bytes: [u8; HEADER_SIZE] = mmap[..HEADER_SIZE]
            .try_into()
            .map_err(|_| SSTableReadError::InvalidHeader)?;
        let header = SSTableHeader::from_bytes(&header_bytes)?;

        // Parse footer
        let footer_start = mmap.len() - FOOTER_SIZE;
        let footer_bytes: [u8; FOOTER_SIZE] = mmap[footer_start..]
            .try_into()
            .map_err(|_| SSTableReadError::InvalidFooter)?;
        let footer = SSTableFooter::from_bytes(&footer_bytes)?;

        // Validate footer
        let validator = SSTableFormatValidator::new(mmap.len() as u64);
        validator.validate_footer(&footer)?;

        // Load bloom filter if present
        let bloom_filter = if header.flags.contains(SSTableFlags::HAS_BLOOM_FILTER) {
            let bloom_data = &mmap[footer.bloom_offset as usize..footer.stats_offset as usize];
            Some(BloomFilter::from_bytes(bloom_data)?)
        } else {
            None
        };

        // Parse statistics
        let stats = Self::parse_stats(&mmap[footer.stats_offset as usize..footer.index_offset as usize])?;

        // Load index
        let index_data = &mmap[footer.index_offset as usize..footer_start];
        let index = IndexReader::new(index_data, footer.index_offset)?;

        Ok(Self {
            path,
            mmap,
            header,
            footer,
            bloom_filter,
            index,
            stats,
        })
    }

    /// Parse statistics section
    fn parse_stats(data: &[u8]) -> Result<SSTableStats, SSTableReadError> {
        if data.len() < 56 {
            return Err(SSTableReadError::InvalidStats);
        }

        let mut offset = 0;

        let key_count = u64::from_le_bytes(data[offset..offset+8].try_into().unwrap());
        offset += 8;

        let raw_size = u64::from_le_bytes(data[offset..offset+8].try_into().unwrap());
        offset += 8;

        let compressed_size = u64::from_le_bytes(data[offset..offset+8].try_into().unwrap());
        offset += 8;

        let block_count = u64::from_le_bytes(data[offset..offset+8].try_into().unwrap());
        offset += 8;

        let tombstone_count = u64::from_le_bytes(data[offset..offset+8].try_into().unwrap());
        offset += 8;

        let min_sequence = u64::from_le_bytes(data[offset..offset+8].try_into().unwrap());
        offset += 8;

        let max_sequence = u64::from_le_bytes(data[offset..offset+8].try_into().unwrap());
        offset += 8;

        // Min key
        let min_key_len = u32::from_le_bytes(data[offset..offset+4].try_into().unwrap()) as usize;
        offset += 4;
        let min_key = if min_key_len > 0 {
            Some(data[offset..offset+min_key_len].to_vec())
        } else {
            None
        };
        offset += min_key_len;

        // Max key
        let max_key_len = u32::from_le_bytes(data[offset..offset+4].try_into().unwrap()) as usize;
        offset += 4;
        let max_key = if max_key_len > 0 {
            Some(data[offset..offset+max_key_len].to_vec())
        } else {
            None
        };

        Ok(SSTableStats {
            key_count,
            raw_size,
            compressed_size,
            block_count,
            tombstone_count,
            min_sequence,
            max_sequence,
            min_key,
            max_key,
        })
    }

    /// Point lookup for a key
    pub fn get(&self, key: &[u8]) -> Result<LookupResult, SSTableReadError> {
        // Check bloom filter first
        if let Some(ref bloom) = self.bloom_filter {
            if !bloom.may_contain(key) {
                return Ok(LookupResult::NotFound);
            }
        }

        // Check key range
        if let Some(ref min_key) = self.stats.min_key {
            if key < min_key.as_slice() {
                return Ok(LookupResult::NotFound);
            }
        }
        if let Some(ref max_key) = self.stats.max_key {
            if key > max_key.as_slice() {
                return Ok(LookupResult::NotFound);
            }
        }

        // Find the block that may contain this key
        let block_handle = match self.index.find_block(key) {
            Some(h) => h,
            None => return Ok(LookupResult::NotFound),
        };

        // Load and search the block
        let block = self.load_block(&block_handle)?;
        let mut iter = block.seek(key);

        if iter.valid() && iter.key() == key {
            let value = iter.value().to_vec();
            if value.is_empty() && self.header.flags.contains(SSTableFlags::HAS_TOMBSTONES) {
                // Check if this is a tombstone (would need internal key format)
                // For now, treat empty values as potential tombstones
                Ok(LookupResult::Deleted)
            } else {
                Ok(LookupResult::Found(value))
            }
        } else {
            Ok(LookupResult::NotFound)
        }
    }

    /// Load a data block from the file
    fn load_block(&self, handle: &BlockHandle) -> Result<BlockReader, SSTableReadError> {
        let start = handle.offset as usize;
        let end = start + handle.size as usize;

        if end > self.mmap.len() {
            return Err(SSTableReadError::BlockOutOfBounds);
        }

        let block_data = &self.mmap[start..end];
        BlockReader::new(block_data).map_err(SSTableReadError::Format)
    }

    /// Create an iterator over all entries
    pub fn iter(&self) -> SSTableIterator<'_> {
        SSTableIterator::new(self)
    }

    /// Create an iterator starting at a specific key
    pub fn iter_from(&self, key: &[u8]) -> SSTableIterator<'_> {
        SSTableIterator::seek(self, key)
    }

    /// Create an iterator over a range of keys
    pub fn range<'a>(&'a self, start: &[u8], end: &[u8]) -> SSTableRangeIterator<'a> {
        SSTableRangeIterator::new(self, start.to_vec(), end.to_vec())
    }

    /// Get the path to the SSTable file
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Get the header
    pub fn header(&self) -> &SSTableHeader {
        &self.header
    }

    /// Get the statistics
    pub fn stats(&self) -> &SSTableStats {
        &self.stats
    }

    /// Get the file size
    pub fn file_size(&self) -> u64 {
        self.mmap.len() as u64
    }

    /// Check if this SSTable may contain the key (bloom filter check)
    pub fn may_contain(&self, key: &[u8]) -> bool {
        self.bloom_filter.as_ref()
            .map(|b| b.may_contain(key))
            .unwrap_or(true)
    }
}

unsafe impl Send for SSTableReader {}
unsafe impl Sync for SSTableReader {}
```

### Iterator

```rust
/// Iterator over all entries in an SSTable
pub struct SSTableIterator<'a> {
    reader: &'a SSTableReader,
    /// All block handles
    block_handles: Vec<BlockHandle>,
    /// Current block index
    current_block_idx: usize,
    /// Current block reader
    current_block: Option<BlockReader>,
    /// Current block iterator
    current_iter: Option<BlockIterator<'static>>,
    /// Whether we've reached the end
    exhausted: bool,
}

impl<'a> SSTableIterator<'a> {
    fn new(reader: &'a SSTableReader) -> Self {
        let block_handles = reader.index.all_blocks();

        let mut iter = Self {
            reader,
            block_handles,
            current_block_idx: 0,
            current_block: None,
            current_iter: None,
            exhausted: false,
        };

        iter.load_next_block();
        iter
    }

    fn seek(reader: &'a SSTableReader, key: &[u8]) -> Self {
        let block_handles = reader.index.all_blocks();

        // Find starting block
        let start_idx = match reader.index.find_block(key) {
            Some(handle) => {
                block_handles.iter()
                    .position(|h| h.offset == handle.offset)
                    .unwrap_or(0)
            }
            None => 0,
        };

        let mut iter = Self {
            reader,
            block_handles,
            current_block_idx: start_idx,
            current_block: None,
            current_iter: None,
            exhausted: false,
        };

        iter.load_next_block();

        // Seek within the block
        if let Some(ref mut block_iter) = iter.current_iter {
            block_iter.seek(key);
        }

        iter
    }

    fn load_next_block(&mut self) {
        if self.current_block_idx >= self.block_handles.len() {
            self.exhausted = true;
            return;
        }

        let handle = &self.block_handles[self.current_block_idx];
        match self.reader.load_block(handle) {
            Ok(block) => {
                // Need to use unsafe to extend lifetime
                // In production, use proper arena allocation
                let block_iter = block.iter();
                let static_iter: BlockIterator<'static> = unsafe {
                    std::mem::transmute(block_iter)
                };
                self.current_block = Some(block);
                self.current_iter = Some(static_iter);
            }
            Err(_) => {
                self.exhausted = true;
            }
        }
    }

    /// Check if iterator is at a valid position
    pub fn valid(&self) -> bool {
        !self.exhausted && self.current_iter.as_ref().map(|i| i.valid()).unwrap_or(false)
    }

    /// Get current key
    pub fn key(&self) -> Option<&[u8]> {
        self.current_iter.as_ref()
            .filter(|i| i.valid())
            .map(|i| i.key())
    }

    /// Get current value
    pub fn value(&self) -> Option<&[u8]> {
        self.current_iter.as_ref()
            .filter(|i| i.valid())
            .map(|i| i.value())
    }

    /// Move to next entry
    pub fn advance(&mut self) {
        if self.exhausted {
            return;
        }

        if let Some(ref mut iter) = self.current_iter {
            iter.next();
            if !iter.valid() {
                // Move to next block
                self.current_block_idx += 1;
                self.current_block = None;
                self.current_iter = None;
                self.load_next_block();
            }
        }
    }
}

impl<'a> Iterator for SSTableIterator<'a> {
    type Item = (Vec<u8>, Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        if !self.valid() {
            return None;
        }

        let key = self.key()?.to_vec();
        let value = self.value()?.to_vec();

        self.advance();

        Some((key, value))
    }
}

/// Iterator over a range of keys
pub struct SSTableRangeIterator<'a> {
    inner: SSTableIterator<'a>,
    end_key: Vec<u8>,
}

impl<'a> SSTableRangeIterator<'a> {
    fn new(reader: &'a SSTableReader, start: Vec<u8>, end: Vec<u8>) -> Self {
        let inner = SSTableIterator::seek(reader, &start);
        Self {
            inner,
            end_key: end,
        }
    }
}

impl<'a> Iterator for SSTableRangeIterator<'a> {
    type Item = (Vec<u8>, Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        if !self.inner.valid() {
            return None;
        }

        let key = self.inner.key()?;
        if key >= self.end_key.as_slice() {
            return None;
        }

        let result = (key.to_vec(), self.inner.value()?.to_vec());
        self.inner.advance();
        Some(result)
    }
}
```

### Errors

```rust
/// Errors during SSTable reading
#[derive(Debug, thiserror::Error)]
pub enum SSTableReadError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("File too small to be a valid SSTable")]
    FileTooSmall,

    #[error("Invalid header")]
    InvalidHeader,

    #[error("Invalid footer")]
    InvalidFooter,

    #[error("Invalid statistics section")]
    InvalidStats,

    #[error("Block offset out of bounds")]
    BlockOutOfBounds,

    #[error("Format error: {0}")]
    Format(#[from] FormatError),

    #[error("Bloom filter error: {0}")]
    BloomFilter(#[from] BloomFilterError),

    #[error("Index error: {0}")]
    Index(#[from] IndexError),
}
```

### Implementation Notes

- Memory-mapped I/O avoids explicit read calls and leverages OS page cache
- Bloom filter check eliminates disk access for non-existent keys
- Two-level index lookup: O(log n) where n is number of blocks
- Block iterator lifetime management requires careful handling
- Thread safety comes from immutability + mmap being inherently safe for reads

## Files to Create/Modify

| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/sstable/reader.rs` | Create | SSTable reader implementation |
| `ecsdb-storage/src/sstable/mod.rs` | Modify | Export reader types |
| `ecsdb-storage/Cargo.toml` | Modify | Add memmap2 dependency |

## Testing Requirements

- [ ] Unit tests for opening valid SSTable
- [ ] Unit tests for point lookups
- [ ] Unit tests for range iteration
- [ ] Unit tests for bloom filter optimization
- [ ] Tests for corrupted file handling
- [ ] Integration tests with writer
- [ ] Benchmark for read performance

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::sstable::writer::*;
    use tempfile::tempdir;

    fn create_test_sstable(dir: &Path, data: &[(Vec<u8>, Vec<u8>)]) -> PathBuf {
        let path = dir.join("test.sst");
        let config = SSTableWriterConfig::default();
        let mut writer = SSTableWriter::new(&path, config).unwrap();

        for (key, value) in data {
            writer.add(key, value).unwrap();
        }

        writer.finish().unwrap();
        path
    }

    #[test]
    fn test_open_and_read() {
        let dir = tempdir().unwrap();
        let data: Vec<_> = (0..100)
            .map(|i| (format!("key{:04}", i).into_bytes(), b"value".to_vec()))
            .collect();

        let path = create_test_sstable(dir.path(), &data);
        let reader = SSTableReader::open(&path).unwrap();

        assert_eq!(reader.stats().key_count, 100);
    }

    #[test]
    fn test_point_lookup() {
        let dir = tempdir().unwrap();
        let data: Vec<_> = (0..100)
            .map(|i| (format!("key{:04}", i).into_bytes(), format!("value{}", i).into_bytes()))
            .collect();

        let path = create_test_sstable(dir.path(), &data);
        let reader = SSTableReader::open(&path).unwrap();

        // Found
        match reader.get(b"key0050").unwrap() {
            LookupResult::Found(v) => assert_eq!(v, b"value50"),
            _ => panic!("Expected Found"),
        }

        // Not found
        match reader.get(b"key9999").unwrap() {
            LookupResult::NotFound => {}
            _ => panic!("Expected NotFound"),
        }
    }

    #[test]
    fn test_bloom_filter_optimization() {
        let dir = tempdir().unwrap();
        let data: Vec<_> = (0..10000)
            .map(|i| (format!("key{:06}", i).into_bytes(), b"v".to_vec()))
            .collect();

        let path = create_test_sstable(dir.path(), &data);
        let reader = SSTableReader::open(&path).unwrap();

        // Non-existent key should be caught by bloom filter
        assert!(!reader.may_contain(b"nonexistent_key_12345"));
    }

    #[test]
    fn test_iteration() {
        let dir = tempdir().unwrap();
        let data: Vec<_> = (0..100)
            .map(|i| (format!("key{:04}", i).into_bytes(), b"value".to_vec()))
            .collect();

        let path = create_test_sstable(dir.path(), &data);
        let reader = SSTableReader::open(&path).unwrap();

        let entries: Vec<_> = reader.iter().collect();
        assert_eq!(entries.len(), 100);
        assert_eq!(entries[0].0, b"key0000".to_vec());
        assert_eq!(entries[99].0, b"key0099".to_vec());
    }

    #[test]
    fn test_range_iteration() {
        let dir = tempdir().unwrap();
        let data: Vec<_> = (0..100)
            .map(|i| (format!("key{:04}", i).into_bytes(), b"value".to_vec()))
            .collect();

        let path = create_test_sstable(dir.path(), &data);
        let reader = SSTableReader::open(&path).unwrap();

        let entries: Vec<_> = reader.range(b"key0020", b"key0030").collect();
        assert_eq!(entries.len(), 10);
        assert_eq!(entries[0].0, b"key0020".to_vec());
        assert_eq!(entries[9].0, b"key0029".to_vec());
    }

    #[test]
    fn test_seek() {
        let dir = tempdir().unwrap();
        let data: Vec<_> = (0..100)
            .map(|i| (format!("key{:04}", i).into_bytes(), b"value".to_vec()))
            .collect();

        let path = create_test_sstable(dir.path(), &data);
        let reader = SSTableReader::open(&path).unwrap();

        let mut iter = reader.iter_from(b"key0050");
        assert!(iter.valid());
        assert_eq!(iter.key(), Some(b"key0050".as_slice()));
    }

    #[test]
    fn test_concurrent_reads() {
        use std::sync::Arc;
        use std::thread;

        let dir = tempdir().unwrap();
        let data: Vec<_> = (0..10000)
            .map(|i| (format!("key{:06}", i).into_bytes(), b"value".to_vec()))
            .collect();

        let path = create_test_sstable(dir.path(), &data);
        let reader = Arc::new(SSTableReader::open(&path).unwrap());

        let handles: Vec<_> = (0..4).map(|t| {
            let reader = Arc::clone(&reader);
            thread::spawn(move || {
                for i in 0..1000 {
                    let key = format!("key{:06}", (t * 1000 + i) % 10000);
                    let result = reader.get(key.as_bytes()).unwrap();
                    assert!(matches!(result, LookupResult::Found(_)));
                }
            })
        }).collect();

        for h in handles {
            h.join().unwrap();
        }
    }
}
```

## Definition of Done

- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Point lookup uses bloom filter
- [ ] Range scan works correctly
- [ ] Concurrent reads are safe
- [ ] Documentation complete
- [ ] Code reviewed and approved
