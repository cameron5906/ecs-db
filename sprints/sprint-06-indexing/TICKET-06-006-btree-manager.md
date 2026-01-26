# TICKET-06-006: B-Tree Manager

## Summary
Implement the B-Tree manager that coordinates B-Tree operations, manages metadata, and provides the Index trait implementation.

## Priority
**Critical** - Integration layer for B-Tree usage

## Estimated Effort
**5 Story Points** (2-3 days)

## Dependencies
- TICKET-06-001 (Index Trait Definition)
- TICKET-06-003 (B-Tree Insert Operation)
- TICKET-06-004 (B-Tree Delete Operation)
- TICKET-06-005 (B-Tree Search and Range Scan)

## Description

The B-Tree Manager is the high-level interface that:
- Implements the Index trait for B-Trees
- Manages B-Tree metadata (root page, statistics)
- Coordinates insert, delete, and search operations
- Handles persistence and recovery
- Provides statistics and monitoring

### Responsibilities

| Component | Responsibility |
|-----------|----------------|
| BTreeManager | High-level API, trait implementation |
| BTreeInserter | Insert with split handling |
| BTreeDeleter | Delete with merge/redistribute |
| BTreeSearcher | Point lookup and range scan |
| BTreeMetadata | Tree configuration and stats |

## Technical Specification

### File Location
`ecsdb-index/src/btree/manager.rs`

### Implementation

```rust
use std::sync::Arc;
use std::ops::RangeBounds;
use parking_lot::RwLock;

use crate::page::PageId;
use crate::buffer::BufferPoolManager;
use crate::btree::node::BTreeNode;
use crate::btree::insert::BTreeInserter;
use crate::btree::delete::BTreeDeleter;
use crate::btree::search::{BTreeSearcher, BTreeRangeIterator};
use crate::traits::{Index, IndexKey, IndexValue, IndexType, IndexStats, IndexError,
                    MultiValueIndex, PersistentIndex};

/// B-Tree configuration
#[derive(Debug, Clone)]
pub struct BTreeConfig {
    /// Name of the index
    pub name: String,
    /// Whether keys must be unique
    pub unique: bool,
    /// Maximum key size in bytes
    pub max_key_size: usize,
    /// Maximum inline value size
    pub max_value_size: usize,
}

impl Default for BTreeConfig {
    fn default() -> Self {
        Self {
            name: String::from("btree"),
            unique: true,
            max_key_size: 2048,
            max_value_size: 8192,
        }
    }
}

impl BTreeConfig {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Default::default()
        }
    }

    pub fn unique(mut self, unique: bool) -> Self {
        self.unique = unique;
        self
    }
}

/// B-Tree metadata stored persistently
#[derive(Debug, Clone)]
pub struct BTreeMetadata {
    /// Root page ID
    pub root_page_id: PageId,
    /// Total number of entries
    pub entry_count: u64,
    /// Number of leaf nodes
    pub leaf_count: u64,
    /// Number of internal nodes
    pub internal_count: u64,
    /// Tree height
    pub height: u32,
    /// Configuration
    pub config: BTreeConfig,
}

impl BTreeMetadata {
    pub fn new(config: BTreeConfig) -> Self {
        Self {
            root_page_id: PageId::INVALID,
            entry_count: 0,
            leaf_count: 0,
            internal_count: 0,
            height: 0,
            config,
        }
    }

    /// Serialize metadata to bytes
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(256);

        // Magic number
        buf.extend_from_slice(b"BTREE001");

        // Root page ID
        buf.extend_from_slice(&self.root_page_id.0.to_le_bytes());

        // Counts
        buf.extend_from_slice(&self.entry_count.to_le_bytes());
        buf.extend_from_slice(&self.leaf_count.to_le_bytes());
        buf.extend_from_slice(&self.internal_count.to_le_bytes());
        buf.extend_from_slice(&self.height.to_le_bytes());

        // Config
        let name_bytes = self.config.name.as_bytes();
        buf.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(name_bytes);
        buf.push(self.config.unique as u8);
        buf.extend_from_slice(&(self.config.max_key_size as u32).to_le_bytes());
        buf.extend_from_slice(&(self.config.max_value_size as u32).to_le_bytes());

        buf
    }

    /// Deserialize metadata from bytes
    pub fn deserialize(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 48 {
            return Err(IndexError::DeserializationError("Metadata too short".into()));
        }

        if &data[0..8] != b"BTREE001" {
            return Err(IndexError::DeserializationError("Invalid magic".into()));
        }

        let root_page_id = PageId(u64::from_le_bytes(data[8..16].try_into().unwrap()));
        let entry_count = u64::from_le_bytes(data[16..24].try_into().unwrap());
        let leaf_count = u64::from_le_bytes(data[24..32].try_into().unwrap());
        let internal_count = u64::from_le_bytes(data[32..40].try_into().unwrap());
        let height = u32::from_le_bytes(data[40..44].try_into().unwrap());

        let name_len = u32::from_le_bytes(data[44..48].try_into().unwrap()) as usize;
        let name = String::from_utf8(data[48..48 + name_len].to_vec())
            .map_err(|e| IndexError::DeserializationError(e.to_string()))?;

        let offset = 48 + name_len;
        let unique = data[offset] != 0;
        let max_key_size = u32::from_le_bytes(data[offset + 1..offset + 5].try_into().unwrap()) as usize;
        let max_value_size = u32::from_le_bytes(data[offset + 5..offset + 9].try_into().unwrap()) as usize;

        Ok(Self {
            root_page_id,
            entry_count,
            leaf_count,
            internal_count,
            height,
            config: BTreeConfig {
                name,
                unique,
                max_key_size,
                max_value_size,
            },
        })
    }
}

/// The B-Tree index manager
pub struct BTreeIndex {
    /// Buffer pool for page access
    buffer_pool: Arc<BufferPoolManager>,
    /// Index metadata
    metadata: RwLock<BTreeMetadata>,
    /// Dirty flag for persistence
    dirty: RwLock<bool>,
}

impl BTreeIndex {
    /// Create a new B-Tree index
    pub fn new(buffer_pool: Arc<BufferPoolManager>, config: BTreeConfig) -> Self {
        Self {
            buffer_pool,
            metadata: RwLock::new(BTreeMetadata::new(config)),
            dirty: RwLock::new(false),
        }
    }

    /// Open an existing B-Tree from metadata
    pub fn open(buffer_pool: Arc<BufferPoolManager>, metadata: BTreeMetadata) -> Self {
        Self {
            buffer_pool,
            metadata: RwLock::new(metadata),
            dirty: RwLock::new(false),
        }
    }

    /// Get the root page ID
    pub fn root_page_id(&self) -> PageId {
        self.metadata.read().root_page_id
    }

    /// Get current entry count
    pub fn entry_count(&self) -> u64 {
        self.metadata.read().entry_count
    }

    /// Get tree height
    pub fn height(&self) -> u32 {
        self.metadata.read().height
    }

    /// Get metadata snapshot
    pub fn metadata(&self) -> BTreeMetadata {
        self.metadata.read().clone()
    }

    /// Mark index as dirty
    fn mark_dirty(&self) {
        *self.dirty.write() = true;
    }

    /// Increment entry count
    fn increment_count(&self) {
        self.metadata.write().entry_count += 1;
        self.mark_dirty();
    }

    /// Decrement entry count
    fn decrement_count(&self) {
        let mut meta = self.metadata.write();
        if meta.entry_count > 0 {
            meta.entry_count -= 1;
        }
        drop(meta);
        self.mark_dirty();
    }

    /// Update root page ID
    fn set_root(&self, page_id: PageId) {
        self.metadata.write().root_page_id = page_id;
        self.mark_dirty();
    }

    /// Compute tree statistics by traversing
    pub fn compute_stats(&self) -> Result<TreeStats, IndexError> {
        let root_id = self.root_page_id();
        if !root_id.is_valid() {
            return Ok(TreeStats::default());
        }

        let mut stats = TreeStats::default();
        self.traverse_for_stats(root_id, 0, &mut stats)?;
        Ok(stats)
    }

    fn traverse_for_stats(
        &self,
        page_id: PageId,
        level: u32,
        stats: &mut TreeStats,
    ) -> Result<(), IndexError> {
        let pinned = self.buffer_pool.fetch_page(page_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let node = {
            let guard = pinned.read();
            BTreeNode::from_page(page_id, *guard.as_ref())?
        };

        stats.max_level = stats.max_level.max(level);

        if node.is_leaf() {
            stats.leaf_nodes += 1;
            stats.entries += node.key_count() as u64;
            stats.total_key_bytes += self.sum_key_sizes(&node);
        } else {
            stats.internal_nodes += 1;

            // Traverse children
            for i in 0..=node.key_count() {
                let child_id = if i == 0 {
                    node.leftmost_child()
                        .ok_or_else(|| IndexError::Corruption("Missing leftmost".into()))?
                } else {
                    node.get_internal_cell(i - 1)
                        .map(|c| c.child_id)
                        .ok_or_else(|| IndexError::Corruption("Missing child".into()))?
                };

                self.traverse_for_stats(child_id, level + 1, stats)?;
            }
        }

        Ok(())
    }

    fn sum_key_sizes(&self, node: &BTreeNode) -> u64 {
        let mut total = 0u64;
        for i in 0..node.key_count() {
            if let Some(key) = node.get_key(i) {
                total += key.len() as u64;
            }
        }
        total
    }
}

/// Detailed tree statistics
#[derive(Debug, Clone, Default)]
pub struct TreeStats {
    pub leaf_nodes: u64,
    pub internal_nodes: u64,
    pub entries: u64,
    pub max_level: u32,
    pub total_key_bytes: u64,
}

impl TreeStats {
    pub fn total_nodes(&self) -> u64 {
        self.leaf_nodes + self.internal_nodes
    }

    pub fn height(&self) -> u32 {
        self.max_level + 1
    }

    pub fn avg_key_size(&self) -> f64 {
        if self.entries == 0 {
            0.0
        } else {
            self.total_key_bytes as f64 / self.entries as f64
        }
    }
}

/// Iterator wrapper for Index trait
pub struct BTreeIterator<'a> {
    inner: BTreeRangeIterator<'a>,
}

impl<'a> Iterator for BTreeIterator<'a> {
    type Item = (Vec<u8>, Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next()
    }
}

// Implement the Index trait
impl Index for BTreeIndex {
    type Key = Vec<u8>;
    type Value = Vec<u8>;
    type Iter<'a> = BTreeIterator<'a> where Self: 'a;

    fn name(&self) -> &str {
        &self.metadata.read().config.name
    }

    fn index_type(&self) -> IndexType {
        IndexType::BTree
    }

    fn insert(&mut self, key: Self::Key, value: Self::Value) -> Result<Option<Self::Value>, IndexError> {
        // Validate sizes
        let meta = self.metadata.read();
        if key.len() > meta.config.max_key_size {
            return Err(IndexError::KeyTooLarge {
                size: key.len(),
                max: meta.config.max_key_size,
            });
        }
        if value.len() > meta.config.max_value_size {
            return Err(IndexError::ValueTooLarge {
                size: value.len(),
                max: meta.config.max_value_size,
            });
        }
        let unique = meta.config.unique;
        drop(meta);

        let mut root_id = self.root_page_id();
        let mut inserter = BTreeInserter::new(&self.buffer_pool, &mut root_id, unique);

        let result = inserter.insert(key, value)?;

        // Update metadata
        if root_id != self.root_page_id() {
            self.set_root(root_id);
        }
        self.increment_count();

        Ok(result)
    }

    fn delete(&mut self, key: &Self::Key) -> Result<Option<Self::Value>, IndexError> {
        let mut root_id = self.root_page_id();
        if !root_id.is_valid() {
            return Ok(None);
        }

        let mut deleter = BTreeDeleter::new(&self.buffer_pool, &mut root_id);
        let result = deleter.delete(key)?;

        if root_id != self.root_page_id() {
            self.set_root(root_id);
        }

        if result.is_some() {
            self.decrement_count();
        }

        Ok(result)
    }

    fn get(&self, key: &Self::Key) -> Result<Option<Self::Value>, IndexError> {
        let searcher = BTreeSearcher::new(&self.buffer_pool, self.root_page_id());
        searcher.get(key)
    }

    fn range<'a, R>(&'a self, range: R) -> Result<Self::Iter<'a>, IndexError>
    where
        R: RangeBounds<Self::Key>,
    {
        let searcher = BTreeSearcher::new(&self.buffer_pool, self.root_page_id());
        let inner = searcher.range(range)?;
        Ok(BTreeIterator { inner })
    }

    fn scan<'a>(&'a self) -> Result<Self::Iter<'a>, IndexError> {
        self.range(..)
    }

    fn len(&self) -> usize {
        self.entry_count() as usize
    }

    fn clear(&mut self) -> Result<(), IndexError> {
        // Would need to traverse and free all pages
        let mut meta = self.metadata.write();
        meta.root_page_id = PageId::INVALID;
        meta.entry_count = 0;
        meta.leaf_count = 0;
        meta.internal_count = 0;
        meta.height = 0;
        drop(meta);

        self.mark_dirty();
        Ok(())
    }

    fn stats(&self) -> IndexStats {
        let meta = self.metadata.read();
        IndexStats {
            entry_count: meta.entry_count as usize,
            key_count: meta.entry_count as usize,
            depth: Some(meta.height as usize),
            node_count: (meta.leaf_count + meta.internal_count) as usize,
            memory_bytes: 0, // Would need to track
            disk_bytes: None,
            load_factor: 0.0, // Would need to compute
        }
    }
}

// Implement PersistentIndex trait
impl PersistentIndex for BTreeIndex {
    fn flush(&mut self) -> Result<(), IndexError> {
        if *self.dirty.read() {
            self.buffer_pool.flush_all()
                .map_err(|e| IndexError::IoError(e.to_string()))?;
            *self.dirty.write() = false;
        }
        Ok(())
    }

    fn load(&mut self) -> Result<(), IndexError> {
        // Metadata would be loaded from a separate storage location
        Ok(())
    }

    fn disk_size(&self) -> Result<u64, IndexError> {
        let meta = self.metadata.read();
        let pages = meta.leaf_count + meta.internal_count;
        Ok(pages * crate::page::PAGE_SIZE as u64)
    }

    fn is_dirty(&self) -> bool {
        *self.dirty.read()
    }
}
```

## Acceptance Criteria

1. **Index Trait Implementation**
   - [ ] insert() adds entries
   - [ ] delete() removes entries
   - [ ] get() finds entries
   - [ ] range() scans ranges
   - [ ] len() returns count

2. **Metadata Management**
   - [ ] Tracks root page ID
   - [ ] Tracks entry count
   - [ ] Serialization/deserialization
   - [ ] Dirty tracking

3. **Configuration**
   - [ ] Unique/non-unique option
   - [ ] Key/value size limits
   - [ ] Named indexes

4. **Statistics**
   - [ ] Entry count accurate
   - [ ] Node counts available
   - [ ] Tree height tracked

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_create_index() {
        let pool = create_test_pool();
        let config = BTreeConfig::new("test_idx");
        let index = BTreeIndex::new(pool, config);

        assert_eq!(index.name(), "test_idx");
        assert_eq!(index.len(), 0);
    }

    #[test]
    fn test_insert_and_get() {
        let pool = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default());

        index.insert(b"key".to_vec(), b"value".to_vec()).unwrap();
        let result = index.get(&b"key".to_vec()).unwrap();

        assert_eq!(result, Some(b"value".to_vec()));
    }

    #[test]
    fn test_metadata_persistence() {
        let meta = BTreeMetadata::new(BTreeConfig::new("test"));
        let bytes = meta.serialize();
        let restored = BTreeMetadata::deserialize(&bytes).unwrap();

        assert_eq!(restored.config.name, "test");
    }

    #[test]
    fn test_stats() {
        let pool = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default());

        for i in 0..100 {
            let key = format!("key{:03}", i).into_bytes();
            let value = format!("value{}", i).into_bytes();
            index.insert(key, value).unwrap();
        }

        let stats = index.stats();
        assert_eq!(stats.entry_count, 100);
    }
}
```

## Notes

- BTreeIndex is the public API for B-Tree usage
- Metadata persistence enables recovery
- Statistics help with query planning
- Dirty tracking optimizes flush operations
