# TICKET-04-007: SSTable Index Block

## Metadata
- **Sprint:** 04
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-04-004, TICKET-04-005
- **Blocks:** TICKET-04-008, TICKET-04-009

## Description

Implement the two-level index structure for SSTable files. The index enables efficient point lookups by mapping keys to data block locations. The two-level design keeps the top-level index in memory (small, ~1 entry per data block) while the full index block entries are loaded on demand.

The top-level index contains sparse entries pointing to ranges of keys within index blocks. The index blocks contain entries pointing to specific data blocks. This hierarchy reduces memory usage while maintaining O(log n) lookup complexity.

## Acceptance Criteria

- [ ] Two-level index structure (top-level + index blocks)
- [ ] Top-level index fits in memory (~1KB per 1000 data blocks)
- [ ] Index entries map last key of each data block to block handle
- [ ] Binary search at both levels for O(log n) lookups
- [ ] Support for prefix-compressed keys in index
- [ ] Index block builder for SSTable writer
- [ ] Index block reader for SSTable reader

## Technical Details

### File Location
`ecsdb-storage/src/sstable/index.rs`

### Index Structure

```
Two-Level Index:

Top-Level Index (in memory):
+--------------------+---------------------+---------------------+
| Entry 0            | Entry 1             | Entry N             |
| last_key: "key099" | last_key: "key199"  | last_key: "key999"  |
| block_handle: ...  | block_handle: ...   | block_handle: ...   |
+--------------------+---------------------+---------------------+
        |                   |                       |
        v                   v                       v
Index Block 0         Index Block 1           Index Block N
+----------------+    +----------------+      +----------------+
| data block 0   |    | data block 10  |      | data block 90  |
| data block 1   |    | data block 11  |      | data block 91  |
| ...            |    | ...            |      | ...            |
| data block 9   |    | data block 19  |      | data block 99  |
+----------------+    +----------------+      +----------------+
```

### Data Structures

```rust
use crate::sstable::format::BlockHandle;
use crate::sstable::block::{BlockBuilder, BlockReader, BlockConfig};

/// Entry in the index mapping a key to a data block
#[derive(Debug, Clone)]
pub struct IndexEntry {
    /// The last (largest) key in the referenced data block
    pub last_key: Vec<u8>,
    /// Handle to the data block
    pub block_handle: BlockHandle,
}

impl IndexEntry {
    pub fn new(last_key: Vec<u8>, block_handle: BlockHandle) -> Self {
        Self { last_key, block_handle }
    }

    /// Encode entry to bytes
    pub fn encode(&self, buf: &mut Vec<u8>) {
        // Key length (varint) + key + block handle
        encode_varint(buf, self.last_key.len() as u64);
        buf.extend_from_slice(&self.last_key);
        buf.extend_from_slice(&self.block_handle.to_bytes());
    }

    /// Decode entry from bytes
    pub fn decode(data: &[u8]) -> Option<(Self, usize)> {
        let (key_len, bytes_read) = decode_varint(data)?;
        let mut offset = bytes_read;

        if data.len() < offset + key_len as usize + BlockHandle::ENCODED_SIZE {
            return None;
        }

        let last_key = data[offset..offset + key_len as usize].to_vec();
        offset += key_len as usize;

        let block_handle = BlockHandle::from_bytes(&data[offset..]);
        offset += BlockHandle::ENCODED_SIZE;

        Some((Self { last_key, block_handle }, offset))
    }

    /// Encoded size
    pub fn encoded_size(&self) -> usize {
        varint_size(self.last_key.len() as u64)
            + self.last_key.len()
            + BlockHandle::ENCODED_SIZE
    }
}

/// Top-level index entry (sparse index over index blocks)
#[derive(Debug, Clone)]
pub struct TopLevelEntry {
    /// The last key covered by this index block
    pub last_key: Vec<u8>,
    /// Handle to the index block
    pub index_block_handle: BlockHandle,
}

/// Configuration for index building
#[derive(Debug, Clone)]
pub struct IndexConfig {
    /// Target size for index blocks
    pub index_block_size: usize,
    /// Entries per top-level index entry
    pub top_level_interval: usize,
}

impl Default for IndexConfig {
    fn default() -> Self {
        Self {
            index_block_size: 4 * 1024, // 4KB index blocks
            top_level_interval: 128,     // 1 top-level entry per 128 data blocks
        }
    }
}
```

### Index Builder

```rust
/// Builder for creating the two-level index during SSTable construction
pub struct IndexBuilder {
    /// Configuration
    config: IndexConfig,
    /// Current index block being built
    current_block: Vec<IndexEntry>,
    /// Completed index blocks
    index_blocks: Vec<Vec<u8>>,
    /// Top-level index entries
    top_level: Vec<TopLevelEntry>,
    /// Running offset for index blocks
    current_offset: u64,
    /// Total entries added
    entry_count: usize,
}

impl IndexBuilder {
    /// Create a new index builder
    pub fn new(config: IndexConfig) -> Self {
        Self {
            config,
            current_block: Vec::new(),
            index_blocks: Vec::new(),
            top_level: Vec::new(),
            current_offset: 0,
            entry_count: 0,
        }
    }

    /// Add an entry for a data block
    pub fn add(&mut self, last_key: Vec<u8>, block_handle: BlockHandle) {
        self.current_block.push(IndexEntry::new(last_key, block_handle));
        self.entry_count += 1;

        // Check if we should flush the current index block
        if self.should_flush_block() {
            self.flush_index_block();
        }
    }

    /// Check if the current index block should be flushed
    fn should_flush_block(&self) -> bool {
        let size: usize = self.current_block.iter()
            .map(|e| e.encoded_size())
            .sum();
        size >= self.config.index_block_size
    }

    /// Flush current index block to completed blocks
    fn flush_index_block(&mut self) {
        if self.current_block.is_empty() {
            return;
        }

        // Encode index block
        let mut block_data = Vec::new();
        for entry in &self.current_block {
            entry.encode(&mut block_data);
        }

        // Record last key for top-level index
        let last_key = self.current_block.last().unwrap().last_key.clone();
        let block_size = block_data.len() as u64;

        // Add top-level entry
        self.top_level.push(TopLevelEntry {
            last_key,
            index_block_handle: BlockHandle::new(self.current_offset, block_size),
        });

        self.current_offset += block_size;
        self.index_blocks.push(block_data);
        self.current_block.clear();
    }

    /// Finish building and return the index data
    pub fn finish(mut self) -> IndexData {
        // Flush any remaining entries
        if !self.current_block.is_empty() {
            self.flush_index_block();
        }

        // Encode top-level index
        let mut top_level_data = Vec::new();

        // Write number of top-level entries
        encode_varint(&mut top_level_data, self.top_level.len() as u64);

        for entry in &self.top_level {
            encode_varint(&mut top_level_data, entry.last_key.len() as u64);
            top_level_data.extend_from_slice(&entry.last_key);
            top_level_data.extend_from_slice(&entry.index_block_handle.to_bytes());
        }

        IndexData {
            top_level: top_level_data,
            index_blocks: self.index_blocks,
            entry_count: self.entry_count,
        }
    }

    /// Get the number of entries
    pub fn entry_count(&self) -> usize {
        self.entry_count
    }
}

/// Completed index data ready for writing
pub struct IndexData {
    /// Encoded top-level index
    pub top_level: Vec<u8>,
    /// Encoded index blocks
    pub index_blocks: Vec<Vec<u8>>,
    /// Total number of entries
    pub entry_count: usize,
}

impl IndexData {
    /// Total size of all index data
    pub fn total_size(&self) -> usize {
        self.top_level.len()
            + self.index_blocks.iter().map(|b| b.len()).sum::<usize>()
    }

    /// Write all index data to a buffer
    pub fn write_to(&self, buf: &mut Vec<u8>) -> BlockHandle {
        let start_offset = buf.len() as u64;

        // Write index blocks first
        for block in &self.index_blocks {
            buf.extend_from_slice(block);
        }

        // Write top-level index
        let top_level_offset = buf.len();
        buf.extend_from_slice(&self.top_level);

        // Return handle to top-level index
        BlockHandle::new(
            start_offset + (top_level_offset - start_offset as usize) as u64,
            self.top_level.len() as u64,
        )
    }
}
```

### Index Reader

```rust
/// Reader for the two-level index
pub struct IndexReader {
    /// Top-level index entries (kept in memory)
    top_level: Vec<TopLevelEntry>,
    /// Raw index data for loading index blocks on demand
    index_data: Vec<u8>,
    /// Base offset of index blocks in the file
    base_offset: u64,
}

impl IndexReader {
    /// Create an index reader from raw bytes
    pub fn new(data: &[u8], base_offset: u64) -> Result<Self, IndexError> {
        let top_level = Self::parse_top_level(data)?;

        Ok(Self {
            top_level,
            index_data: data.to_vec(),
            base_offset,
        })
    }

    /// Parse the top-level index
    fn parse_top_level(data: &[u8]) -> Result<Vec<TopLevelEntry>, IndexError> {
        let mut entries = Vec::new();
        let mut offset = 0;

        // Read entry count
        let (count, bytes_read) = decode_varint(&data[offset..])
            .ok_or(IndexError::InvalidData("Failed to read entry count".into()))?;
        offset += bytes_read;

        for _ in 0..count {
            // Read key length
            let (key_len, bytes_read) = decode_varint(&data[offset..])
                .ok_or(IndexError::InvalidData("Failed to read key length".into()))?;
            offset += bytes_read;

            // Read key
            if offset + key_len as usize > data.len() {
                return Err(IndexError::InvalidData("Key exceeds data length".into()));
            }
            let last_key = data[offset..offset + key_len as usize].to_vec();
            offset += key_len as usize;

            // Read block handle
            if offset + BlockHandle::ENCODED_SIZE > data.len() {
                return Err(IndexError::InvalidData("Block handle exceeds data".into()));
            }
            let index_block_handle = BlockHandle::from_bytes(&data[offset..]);
            offset += BlockHandle::ENCODED_SIZE;

            entries.push(TopLevelEntry { last_key, index_block_handle });
        }

        Ok(entries)
    }

    /// Find the data block that may contain the given key
    pub fn find_block(&self, key: &[u8]) -> Option<BlockHandle> {
        // Binary search top-level index
        let top_idx = self.top_level
            .binary_search_by(|e| e.last_key.as_slice().cmp(key))
            .unwrap_or_else(|i| i);

        if top_idx >= self.top_level.len() {
            return None;
        }

        // Load the index block
        let entry = &self.top_level[top_idx];
        let index_block = self.load_index_block(&entry.index_block_handle)?;

        // Binary search within index block
        index_block.binary_search_by(|e| e.last_key.as_slice().cmp(key))
            .map(|i| index_block[i].block_handle)
            .or_else(|i| {
                if i < index_block.len() {
                    Some(index_block[i].block_handle)
                } else {
                    None
                }
            })
    }

    /// Load an index block from the raw data
    fn load_index_block(&self, handle: &BlockHandle) -> Option<Vec<IndexEntry>> {
        let start = (handle.offset - self.base_offset) as usize;
        let end = start + handle.size as usize;

        if end > self.index_data.len() {
            return None;
        }

        let block_data = &self.index_data[start..end];
        let mut entries = Vec::new();
        let mut offset = 0;

        while offset < block_data.len() {
            if let Some((entry, bytes_read)) = IndexEntry::decode(&block_data[offset..]) {
                entries.push(entry);
                offset += bytes_read;
            } else {
                break;
            }
        }

        Some(entries)
    }

    /// Get all data block handles in order
    pub fn all_blocks(&self) -> Vec<BlockHandle> {
        let mut handles = Vec::new();

        for top_entry in &self.top_level {
            if let Some(index_block) = self.load_index_block(&top_entry.index_block_handle) {
                for entry in index_block {
                    handles.push(entry.block_handle);
                }
            }
        }

        handles
    }

    /// Get the number of top-level entries
    pub fn top_level_count(&self) -> usize {
        self.top_level.len()
    }

    /// Get memory usage of the in-memory index
    pub fn memory_usage(&self) -> usize {
        self.top_level.iter()
            .map(|e| e.last_key.len() + std::mem::size_of::<TopLevelEntry>())
            .sum()
    }
}

/// Errors related to index operations
#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("Invalid index data: {0}")]
    InvalidData(String),

    #[error("Index block not found")]
    BlockNotFound,
}
```

### Helper Functions

```rust
/// Encode a varint into a buffer
fn encode_varint(buf: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        buf.push((value as u8) | 0x80);
        value >>= 7;
    }
    buf.push(value as u8);
}

/// Decode a varint from bytes
fn decode_varint(data: &[u8]) -> Option<(u64, usize)> {
    let mut result = 0u64;
    let mut shift = 0;

    for (i, &byte) in data.iter().enumerate() {
        result |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Some((result, i + 1));
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }

    None
}

/// Calculate the size of a varint
fn varint_size(value: u64) -> usize {
    let mut v = value;
    let mut size = 1;
    while v >= 0x80 {
        v >>= 7;
        size += 1;
    }
    size
}
```

### Implementation Notes

- Top-level index is sparse: ~1 entry per index block (128 data blocks)
- For 1M data blocks, top-level has ~8K entries, using ~200KB memory
- Two binary searches: O(log(top_level)) + O(log(index_block))
- Index blocks can be cached in the buffer pool for hot SSTables
- Last key in each block is stored uncompressed for binary search

## Files to Create/Modify

| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/sstable/index.rs` | Create | Index implementation |
| `ecsdb-storage/src/sstable/mod.rs` | Modify | Export index types |

## Testing Requirements

- [ ] Unit tests for index entry encoding/decoding
- [ ] Unit tests for index builder
- [ ] Unit tests for index reader binary search
- [ ] Unit tests for two-level lookup
- [ ] Integration test with multiple index blocks
- [ ] Benchmark for lookup performance

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_index_entry_roundtrip() {
        let entry = IndexEntry::new(
            b"last_key_in_block".to_vec(),
            BlockHandle::new(12345, 16384),
        );

        let mut buf = Vec::new();
        entry.encode(&mut buf);

        let (decoded, bytes_read) = IndexEntry::decode(&buf).unwrap();
        assert_eq!(decoded.last_key, entry.last_key);
        assert_eq!(decoded.block_handle.offset, entry.block_handle.offset);
        assert_eq!(decoded.block_handle.size, entry.block_handle.size);
        assert_eq!(bytes_read, buf.len());
    }

    #[test]
    fn test_index_builder() {
        let config = IndexConfig {
            index_block_size: 256, // Small for testing
            top_level_interval: 4,
        };
        let mut builder = IndexBuilder::new(config);

        // Add entries for 20 data blocks
        for i in 0..20 {
            builder.add(
                format!("key_{:04}", (i + 1) * 100).into_bytes(),
                BlockHandle::new(i * 16384, 16384),
            );
        }

        let index_data = builder.finish();
        assert_eq!(index_data.entry_count, 20);
        assert!(index_data.index_blocks.len() > 1);
    }

    #[test]
    fn test_index_reader_lookup() {
        let config = IndexConfig::default();
        let mut builder = IndexBuilder::new(config);

        // Add entries
        for i in 0..100 {
            builder.add(
                format!("key_{:04}", (i + 1) * 10).into_bytes(),
                BlockHandle::new(i * 16384, 16384),
            );
        }

        let index_data = builder.finish();

        // Write to buffer
        let mut buf = Vec::new();
        let top_handle = index_data.write_to(&mut buf);

        // Read back
        let reader = IndexReader::new(&buf, 0).unwrap();

        // Lookup existing key
        let handle = reader.find_block(b"key_0500").unwrap();
        // Should find block containing keys up to key_0500
        assert!(handle.offset > 0);

        // Lookup key before all others
        let handle = reader.find_block(b"key_0005");
        assert!(handle.is_some());
    }

    #[test]
    fn test_all_blocks() {
        let config = IndexConfig::default();
        let mut builder = IndexBuilder::new(config);

        for i in 0..50 {
            builder.add(
                format!("key_{:04}", i).into_bytes(),
                BlockHandle::new(i * 1000, 1000),
            );
        }

        let index_data = builder.finish();
        let mut buf = Vec::new();
        index_data.write_to(&mut buf);

        let reader = IndexReader::new(&buf, 0).unwrap();
        let blocks = reader.all_blocks();

        assert_eq!(blocks.len(), 50);
        for (i, block) in blocks.iter().enumerate() {
            assert_eq!(block.offset, i as u64 * 1000);
        }
    }

    #[test]
    fn test_varint() {
        let test_values = [0, 1, 127, 128, 255, 256, 16383, 16384, u64::MAX];

        for value in test_values {
            let mut buf = Vec::new();
            encode_varint(&mut buf, value);

            let (decoded, _) = decode_varint(&buf).unwrap();
            assert_eq!(decoded, value, "Failed for value {}", value);
        }
    }
}
```

## Definition of Done

- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Binary search correctness verified
- [ ] Memory usage within targets
- [ ] Documentation complete
- [ ] Code reviewed and approved
