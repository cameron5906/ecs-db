# TICKET-05-008: Page Layout for SSTable Blocks

## Metadata
- **Sprint:** 05
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-05-001 (Page Structure), TICKET-04-004 (SSTable File Format)
- **Blocks:** TICKET-04-009 (SSTable Reader)

## Description

Define how SSTable data blocks map to buffer pool pages. SSTable blocks are typically larger than individual key-value pairs but need to be efficiently cached in the buffer pool. This ticket establishes the relationship between SSTable block structure and page-based caching.

Key considerations:
1. SSTable blocks may not align exactly with page boundaries
2. Need efficient block-to-page mapping
3. Must support compression at the block level
4. Index blocks vs data blocks may have different characteristics

## Acceptance Criteria

- [ ] Clear mapping between SSTable blocks and buffer pool pages
- [ ] Block alignment strategy defined
- [ ] Compression handled correctly at block/page boundary
- [ ] Efficient block caching in buffer pool
- [ ] Support for both data blocks and index blocks
- [ ] Block read/write path integrates with buffer pool

## Technical Details

### File Location
`ecsdb-storage/src/sstable/block_cache.rs`

### Design Decision: Block Size = Page Size

For simplicity and cache efficiency, we align SSTable block size with page size:
- Page size: 16KB
- Data block target size: 16KB (one page)
- Index block: Variable, but page-aligned

This means:
- Each data block fits exactly in one buffer pool page
- No partial block loading
- Simple page ID = file offset / page size mapping

### Data Structures

```rust
use std::sync::Arc;
use parking_lot::RwLock;

use crate::page::{PageId, PAGE_SIZE};
use crate::buffer::{BufferPoolManager, PinnedPage};
use crate::compression::{Compressor, CompressionCodec};

/// Block identifier within an SSTable
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockHandle {
    /// File ID (SSTable identifier)
    pub file_id: u64,
    /// Offset within the file
    pub offset: u64,
    /// Size of the block (compressed if applicable)
    pub size: u64,
    /// Whether the block is compressed
    pub compression: CompressionCodec,
}

impl BlockHandle {
    pub fn new(file_id: u64, offset: u64, size: u64, compression: CompressionCodec) -> Self {
        Self {
            file_id,
            offset,
            size,
            compression,
        }
    }

    /// Calculate the page ID for buffer pool
    /// Uses file_id as high bits, block offset as low bits
    pub fn to_page_id(&self) -> PageId {
        // Combine file_id and offset into page_id
        // High 24 bits: file_id, Low 40 bits: offset / PAGE_SIZE
        let block_num = self.offset / PAGE_SIZE as u64;
        let page_id = (self.file_id << 40) | block_num;
        PageId(page_id)
    }

    /// Reconstruct block handle from page ID
    pub fn from_page_id(page_id: PageId, size: u64, compression: CompressionCodec) -> Self {
        let file_id = page_id.0 >> 40;
        let block_num = page_id.0 & 0xFF_FFFF_FFFF;
        let offset = block_num * PAGE_SIZE as u64;
        Self::new(file_id, offset, size, compression)
    }
}

/// A block ready to be written to SSTable
#[derive(Debug)]
pub struct BlockBuilder {
    /// Block data being built
    data: Vec<u8>,
    /// Keys in this block (for restart points)
    keys: Vec<Vec<u8>>,
    /// Restart point interval
    restart_interval: usize,
    /// Current key count since last restart
    keys_since_restart: usize,
    /// Restart point offsets
    restart_offsets: Vec<u32>,
    /// Target block size
    target_size: usize,
}

impl BlockBuilder {
    /// Create a new block builder
    pub fn new(target_size: usize, restart_interval: usize) -> Self {
        Self {
            data: Vec::with_capacity(target_size),
            keys: Vec::new(),
            restart_interval,
            keys_since_restart: 0,
            restart_offsets: vec![0], // First key is always a restart point
            target_size,
        }
    }

    /// Add a key-value pair to the block
    pub fn add(&mut self, key: &[u8], value: &[u8]) -> bool {
        // Check if block is full
        let entry_size = 4 + 4 + key.len() + value.len(); // shared + unshared + key + value
        if !self.data.is_empty() && self.data.len() + entry_size > self.target_size {
            return false;
        }

        // Determine prefix sharing
        let (shared, unshared) = if self.keys_since_restart == 0 {
            // Restart point: no sharing
            self.restart_offsets.push(self.data.len() as u32);
            (0, key.len())
        } else {
            // Share prefix with previous key
            let prev_key = self.keys.last().unwrap();
            let shared = common_prefix_length(prev_key, key);
            (shared, key.len() - shared)
        };

        // Write entry
        // Format: shared_len(varint) | unshared_len(varint) | value_len(varint) | unshared_key | value
        self.write_varint(shared);
        self.write_varint(unshared);
        self.write_varint(value.len());
        self.data.extend_from_slice(&key[shared..]);
        self.data.extend_from_slice(value);

        // Update state
        self.keys.push(key.to_vec());
        self.keys_since_restart += 1;

        if self.keys_since_restart >= self.restart_interval {
            self.keys_since_restart = 0;
        }

        true
    }

    /// Check if the block is empty
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Estimate current size
    pub fn estimated_size(&self) -> usize {
        self.data.len() + self.restart_offsets.len() * 4 + 4
    }

    /// Build the final block
    pub fn finish(mut self) -> Vec<u8> {
        // Append restart offsets
        for offset in &self.restart_offsets {
            self.data.extend_from_slice(&offset.to_le_bytes());
        }

        // Append restart count
        let restart_count = self.restart_offsets.len() as u32;
        self.data.extend_from_slice(&restart_count.to_le_bytes());

        self.data
    }

    fn write_varint(&mut self, mut n: usize) {
        while n >= 128 {
            self.data.push((n as u8) | 128);
            n >>= 7;
        }
        self.data.push(n as u8);
    }
}

/// A decoded block for reading
pub struct Block {
    /// Raw block data (decompressed)
    data: Vec<u8>,
    /// Restart point offsets
    restart_offsets: Vec<u32>,
}

impl Block {
    /// Parse a block from raw bytes
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, BlockError> {
        if data.len() < 4 {
            return Err(BlockError::TooSmall);
        }

        // Read restart count from end
        let restart_count = u32::from_le_bytes(
            data[data.len() - 4..].try_into().unwrap()
        ) as usize;

        if data.len() < 4 + restart_count * 4 {
            return Err(BlockError::InvalidRestartCount);
        }

        // Read restart offsets
        let restart_start = data.len() - 4 - restart_count * 4;
        let mut restart_offsets = Vec::with_capacity(restart_count);

        for i in 0..restart_count {
            let offset = u32::from_le_bytes(
                data[restart_start + i * 4..restart_start + (i + 1) * 4]
                    .try_into()
                    .unwrap()
            );
            restart_offsets.push(offset);
        }

        Ok(Self {
            data,
            restart_offsets,
        })
    }

    /// Create an iterator over the block's entries
    pub fn iter(&self) -> BlockIterator<'_> {
        BlockIterator::new(self)
    }

    /// Binary search for a key in this block
    pub fn seek(&self, target: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
        // Binary search restart points
        let restart_idx = self.restart_offsets
            .binary_search_by(|&offset| {
                let key = self.read_key_at(offset as usize);
                key.as_slice().cmp(target)
            })
            .unwrap_or_else(|i| i.saturating_sub(1));

        // Linear scan from restart point
        let mut iter = BlockIterator::new_at(self, restart_idx);

        while let Some((key, value)) = iter.next() {
            if key.as_slice() >= target {
                return Some((key, value));
            }
        }

        None
    }

    fn read_key_at(&self, offset: usize) -> Vec<u8> {
        let mut pos = offset;
        let (shared, consumed) = read_varint(&self.data[pos..]);
        pos += consumed;
        let (unshared, consumed) = read_varint(&self.data[pos..]);
        pos += consumed;
        let (_value_len, consumed) = read_varint(&self.data[pos..]);
        pos += consumed;

        // For restart points, shared is always 0
        self.data[pos..pos + unshared].to_vec()
    }
}

/// Iterator over block entries
pub struct BlockIterator<'a> {
    block: &'a Block,
    offset: usize,
    current_key: Vec<u8>,
    restart_idx: usize,
}

impl<'a> BlockIterator<'a> {
    fn new(block: &'a Block) -> Self {
        Self {
            block,
            offset: 0,
            current_key: Vec::new(),
            restart_idx: 0,
        }
    }

    fn new_at(block: &'a Block, restart_idx: usize) -> Self {
        let offset = block.restart_offsets.get(restart_idx)
            .copied()
            .unwrap_or(0) as usize;
        Self {
            block,
            offset,
            current_key: Vec::new(),
            restart_idx,
        }
    }

    fn data_end(&self) -> usize {
        self.block.data.len() - 4 - self.block.restart_offsets.len() * 4
    }
}

impl<'a> Iterator for BlockIterator<'a> {
    type Item = (Vec<u8>, Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.offset >= self.data_end() {
            return None;
        }

        // Read varints
        let (shared, consumed) = read_varint(&self.block.data[self.offset..]);
        self.offset += consumed;

        let (unshared, consumed) = read_varint(&self.block.data[self.offset..]);
        self.offset += consumed;

        let (value_len, consumed) = read_varint(&self.block.data[self.offset..]);
        self.offset += consumed;

        // Build key
        self.current_key.truncate(shared);
        self.current_key.extend_from_slice(
            &self.block.data[self.offset..self.offset + unshared]
        );
        self.offset += unshared;

        // Read value
        let value = self.block.data[self.offset..self.offset + value_len].to_vec();
        self.offset += value_len;

        Some((self.current_key.clone(), value))
    }
}

/// Block cache using buffer pool
pub struct BlockCache {
    buffer_pool: Arc<BufferPoolManager>,
    compressor: Compressor,
}

impl BlockCache {
    pub fn new(buffer_pool: Arc<BufferPoolManager>) -> Self {
        Self {
            buffer_pool,
            compressor: Compressor::new(Default::default()),
        }
    }

    /// Read a block from cache or disk
    pub fn get_block(&self, handle: &BlockHandle) -> Result<Block, BlockError> {
        let page_id = handle.to_page_id();

        // Try to get from buffer pool
        let page = self.buffer_pool.fetch_page(page_id)
            .map_err(|e| BlockError::BufferPoolError(e.to_string()))?;

        // Read and decompress
        let compressed_data = page.read()[..handle.size as usize].to_vec();

        let data = if handle.compression == CompressionCodec::None {
            compressed_data
        } else {
            self.compressor.decompress(&compressed_data, handle.compression)
                .map_err(|e| BlockError::DecompressionError(e.to_string()))?
        };

        Block::from_bytes(data)
    }
}

/// Errors from block operations
#[derive(Debug, thiserror::Error)]
pub enum BlockError {
    #[error("Block too small to be valid")]
    TooSmall,
    #[error("Invalid restart count")]
    InvalidRestartCount,
    #[error("Buffer pool error: {0}")]
    BufferPoolError(String),
    #[error("Decompression error: {0}")]
    DecompressionError(String),
}

// Utility functions
fn common_prefix_length(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

fn read_varint(data: &[u8]) -> (usize, usize) {
    let mut result = 0usize;
    let mut shift = 0;
    let mut consumed = 0;

    for &byte in data {
        consumed += 1;
        result |= ((byte & 0x7f) as usize) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
    }

    (result, consumed)
}
```

## Files to Create/Modify

| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/sstable/block_cache.rs` | Create | Block caching with buffer pool |
| `ecsdb-storage/src/sstable/block.rs` | Create | Block builder and reader |
| `ecsdb-storage/src/sstable/mod.rs` | Modify | Export new modules |

## Testing Requirements

- [ ] Unit tests for BlockBuilder add/finish
- [ ] Unit tests for Block parsing
- [ ] Unit tests for BlockIterator
- [ ] Unit tests for binary search (seek)
- [ ] Unit tests for BlockHandle page ID conversion
- [ ] Integration test with buffer pool

## Definition of Done

- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Block size aligns with page size
- [ ] Compression works correctly
- [ ] Documentation complete
- [ ] Code reviewed and approved
