//! B-Tree manager and Index trait implementation.
//!
//! This module provides the high-level B-Tree interface that:
//! - Implements the Index trait for B-Trees
//! - Manages B-Tree metadata (root page, statistics)
//! - Coordinates insert, delete, and search operations
//! - Handles persistence and recovery
//! - Provides statistics and monitoring
//!
//! # Implementation: TICKET-06-006

use std::ops::RangeBounds;
use std::sync::Arc;

use parking_lot::RwLock;

use ecsdb_storage::buffer::BufferPoolManager;
use ecsdb_storage::page::{PageId, PAGE_SIZE};

use crate::btree::delete::BTreeDeleter;
use crate::btree::insert::BTreeInserter;
use crate::btree::node::BTreeNode;
use crate::btree::search::{BTreeRangeIterator, BTreeSearcher};
use crate::traits::{Index, IndexError, IndexStats, IndexType, PersistentIndex};

/// B-Tree configuration.
#[derive(Debug, Clone)]
pub struct BTreeConfig {
    /// Name of the index.
    pub name: String,
    /// Whether keys must be unique.
    pub unique: bool,
    /// Maximum key size in bytes.
    pub max_key_size: usize,
    /// Maximum inline value size.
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
    /// Create a new configuration with the given name.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Default::default()
        }
    }

    /// Set whether keys must be unique.
    pub fn unique(mut self, unique: bool) -> Self {
        self.unique = unique;
        self
    }

    /// Set the maximum key size.
    pub fn max_key_size(mut self, size: usize) -> Self {
        self.max_key_size = size;
        self
    }

    /// Set the maximum value size.
    pub fn max_value_size(mut self, size: usize) -> Self {
        self.max_value_size = size;
        self
    }
}

/// B-Tree metadata stored persistently.
#[derive(Debug, Clone)]
pub struct BTreeMetadata {
    /// Root page ID.
    pub root_page_id: PageId,
    /// Total number of entries.
    pub entry_count: u64,
    /// Number of leaf nodes.
    pub leaf_count: u64,
    /// Number of internal nodes.
    pub internal_count: u64,
    /// Tree height.
    pub height: u32,
    /// Configuration.
    pub config: BTreeConfig,
}

/// Magic number for metadata serialization.
const METADATA_MAGIC: &[u8; 8] = b"BTREE001";

impl BTreeMetadata {
    /// Create new metadata with the given configuration.
    pub fn new(config: BTreeConfig) -> Self {
        Self {
            root_page_id: PageId::null(),
            entry_count: 0,
            leaf_count: 0,
            internal_count: 0,
            height: 0,
            config,
        }
    }

    /// Serialize metadata to bytes.
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(256);

        // Magic number
        buf.extend_from_slice(METADATA_MAGIC);

        // Root page ID (as u64 using as_u64())
        buf.extend_from_slice(&self.root_page_id.as_u64().to_le_bytes());

        // Counts
        buf.extend_from_slice(&self.entry_count.to_le_bytes());
        buf.extend_from_slice(&self.leaf_count.to_le_bytes());
        buf.extend_from_slice(&self.internal_count.to_le_bytes());
        buf.extend_from_slice(&self.height.to_le_bytes());

        // Config: name
        let name_bytes = self.config.name.as_bytes();
        buf.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(name_bytes);

        // Config: unique, max sizes
        buf.push(self.config.unique as u8);
        buf.extend_from_slice(&(self.config.max_key_size as u32).to_le_bytes());
        buf.extend_from_slice(&(self.config.max_value_size as u32).to_le_bytes());

        buf
    }

    /// Deserialize metadata from bytes.
    pub fn deserialize(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 48 {
            return Err(IndexError::DeserializationError(
                "Metadata too short".into(),
            ));
        }

        if &data[0..8] != METADATA_MAGIC {
            return Err(IndexError::DeserializationError("Invalid magic".into()));
        }

        let root_page_u64 = u64::from_le_bytes(data[8..16].try_into().unwrap());
        let root_page_id = PageId::from_u64(root_page_u64);

        let entry_count = u64::from_le_bytes(data[16..24].try_into().unwrap());
        let leaf_count = u64::from_le_bytes(data[24..32].try_into().unwrap());
        let internal_count = u64::from_le_bytes(data[32..40].try_into().unwrap());
        let height = u32::from_le_bytes(data[40..44].try_into().unwrap());

        let name_len = u32::from_le_bytes(data[44..48].try_into().unwrap()) as usize;

        if data.len() < 48 + name_len + 9 {
            return Err(IndexError::DeserializationError(
                "Metadata truncated".into(),
            ));
        }

        let name = String::from_utf8(data[48..48 + name_len].to_vec())
            .map_err(|e| IndexError::DeserializationError(e.to_string()))?;

        let offset = 48 + name_len;
        let unique = data[offset] != 0;
        let max_key_size =
            u32::from_le_bytes(data[offset + 1..offset + 5].try_into().unwrap()) as usize;
        let max_value_size =
            u32::from_le_bytes(data[offset + 5..offset + 9].try_into().unwrap()) as usize;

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

/// Detailed tree statistics.
#[derive(Debug, Clone, Default)]
pub struct TreeStats {
    /// Number of leaf nodes.
    pub leaf_nodes: u64,
    /// Number of internal nodes.
    pub internal_nodes: u64,
    /// Total number of entries.
    pub entries: u64,
    /// Maximum tree level (0-indexed).
    pub max_level: u32,
    /// Total bytes used by keys.
    pub total_key_bytes: u64,
}

impl TreeStats {
    /// Get the total number of nodes.
    pub fn total_nodes(&self) -> u64 {
        self.leaf_nodes + self.internal_nodes
    }

    /// Get the tree height (1-indexed).
    pub fn height(&self) -> u32 {
        if self.leaf_nodes == 0 && self.internal_nodes == 0 {
            0
        } else {
            self.max_level + 1
        }
    }

    /// Get the average key size.
    pub fn avg_key_size(&self) -> f64 {
        if self.entries == 0 {
            0.0
        } else {
            self.total_key_bytes as f64 / self.entries as f64
        }
    }
}

/// Iterator wrapper for Index trait.
pub struct BTreeIterator<'a> {
    inner: BTreeRangeIterator<'a>,
}

impl<'a> Iterator for BTreeIterator<'a> {
    type Item = (Vec<u8>, Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next()
    }
}

/// The B-Tree index manager.
///
/// Provides a high-level API for B-Tree operations and implements
/// the Index and PersistentIndex traits.
pub struct BTreeIndex {
    /// Buffer pool for page access.
    buffer_pool: Arc<BufferPoolManager>,
    /// Index metadata.
    metadata: RwLock<BTreeMetadata>,
    /// Dirty flag for persistence.
    dirty: RwLock<bool>,
}

impl BTreeIndex {
    /// Create a new B-Tree index.
    pub fn new(buffer_pool: Arc<BufferPoolManager>, config: BTreeConfig) -> Self {
        Self {
            buffer_pool,
            metadata: RwLock::new(BTreeMetadata::new(config)),
            dirty: RwLock::new(false),
        }
    }

    /// Open an existing B-Tree from metadata.
    pub fn open(buffer_pool: Arc<BufferPoolManager>, metadata: BTreeMetadata) -> Self {
        Self {
            buffer_pool,
            metadata: RwLock::new(metadata),
            dirty: RwLock::new(false),
        }
    }

    /// Get the root page ID.
    pub fn root_page_id(&self) -> PageId {
        self.metadata.read().root_page_id
    }

    /// Get the current entry count.
    pub fn entry_count(&self) -> u64 {
        self.metadata.read().entry_count
    }

    /// Get the tree height.
    pub fn height(&self) -> u32 {
        self.metadata.read().height
    }

    /// Get a snapshot of the metadata.
    pub fn metadata(&self) -> BTreeMetadata {
        self.metadata.read().clone()
    }

    /// Get the index configuration.
    pub fn config(&self) -> BTreeConfig {
        self.metadata.read().config.clone()
    }

    /// Mark the index as dirty.
    fn mark_dirty(&self) {
        *self.dirty.write() = true;
    }

    /// Increment the entry count.
    fn increment_count(&self) {
        self.metadata.write().entry_count += 1;
        self.mark_dirty();
    }

    /// Decrement the entry count.
    fn decrement_count(&self) {
        let mut meta = self.metadata.write();
        if meta.entry_count > 0 {
            meta.entry_count -= 1;
        }
        drop(meta);
        self.mark_dirty();
    }

    /// Update the root page ID.
    fn set_root(&self, page_id: PageId) {
        self.metadata.write().root_page_id = page_id;
        self.mark_dirty();
    }

    /// Compute tree statistics by traversing the tree.
    pub fn compute_stats(&self) -> Result<TreeStats, IndexError> {
        let root_id = self.root_page_id();
        if root_id.is_null() {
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
        let pinned = self
            .buffer_pool
            .fetch_page(page_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let node = {
            let guard = pinned.read();
            BTreeNode::from_page(page_id, *guard)?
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
                    node.get_leftmost_child()
                        .ok_or_else(|| IndexError::Corruption("Missing leftmost child".into()))?
                } else {
                    node.get_internal_cell(i - 1)
                        .map(|c| c.child_id)
                        .ok_or_else(|| IndexError::Corruption("Missing child pointer".into()))?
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

impl Index for BTreeIndex {
    type Key = Vec<u8>;
    type Value = Vec<u8>;
    type Iter<'a> = BTreeIterator<'a>;

    fn name(&self) -> &str {
        // We can't return a reference to data behind RwLock, so we use a static approach
        // This is a limitation - for now return a placeholder
        // In practice, name should be accessed via config()
        "btree"
    }

    fn index_type(&self) -> IndexType {
        IndexType::BTree
    }

    fn insert(
        &mut self,
        key: Self::Key,
        value: Self::Value,
    ) -> Result<Option<Self::Value>, IndexError> {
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

        // Check if key already exists for unique indexes and get old value
        let old_value = if unique && !root_id.is_null() {
            let searcher = BTreeSearcher::new(&self.buffer_pool, root_id);
            searcher.get(&key)?
        } else {
            None
        };

        // If unique and key exists, we still insert (replacing the value)
        // The BTreeInserter handles this by updating in place or returning Duplicate

        let mut inserter = BTreeInserter::new(&self.buffer_pool, &mut root_id, unique);
        let result = inserter.insert(key, value)?;

        // Update metadata if root changed
        if root_id != self.root_page_id() {
            self.set_root(root_id);
        }

        // Handle result
        match result {
            crate::btree::insert::InsertResult::Done
            | crate::btree::insert::InsertResult::Split { .. } => {
                if old_value.is_none() {
                    self.increment_count();
                }
                Ok(old_value)
            }
            crate::btree::insert::InsertResult::Duplicate => {
                // Key already exists in unique index, we didn't insert
                Err(IndexError::DuplicateKey("Key already exists".into()))
            }
        }
    }

    fn delete(&mut self, key: &Self::Key) -> Result<Option<Self::Value>, IndexError> {
        let mut root_id = self.root_page_id();
        if root_id.is_null() {
            return Ok(None);
        }

        // Get the value before deleting
        let old_value = {
            let searcher = BTreeSearcher::new(&self.buffer_pool, root_id);
            searcher.get(key)?
        };

        if old_value.is_none() {
            return Ok(None);
        }

        let mut deleter = BTreeDeleter::new(&self.buffer_pool, &mut root_id);
        deleter.delete(key)?;

        // Update root if changed
        if root_id != self.root_page_id() {
            self.set_root(root_id);
        }

        self.decrement_count();
        Ok(old_value)
    }

    fn get(&self, key: &Self::Key) -> Result<Option<Self::Value>, IndexError> {
        let root_id = self.root_page_id();
        if root_id.is_null() {
            return Ok(None);
        }

        let searcher = BTreeSearcher::new(&self.buffer_pool, root_id);
        searcher.get(key)
    }

    fn contains(&self, key: &Self::Key) -> Result<bool, IndexError> {
        let root_id = self.root_page_id();
        if root_id.is_null() {
            return Ok(false);
        }

        let searcher = BTreeSearcher::new(&self.buffer_pool, root_id);
        searcher.contains(key)
    }

    fn range<'a, R>(&'a self, range: R) -> Result<Self::Iter<'a>, IndexError>
    where
        R: RangeBounds<Self::Key>,
    {
        let root_id = self.root_page_id();
        let searcher = BTreeSearcher::new(&self.buffer_pool, root_id);
        let inner = searcher.range(range)?;
        Ok(BTreeIterator { inner })
    }

    fn scan<'a>(&'a self) -> Result<Self::Iter<'a>, IndexError> {
        self.range(..)
    }

    fn len(&self) -> usize {
        self.entry_count() as usize
    }

    fn is_empty(&self) -> bool {
        self.entry_count() == 0
    }

    fn clear(&mut self) -> Result<(), IndexError> {
        let mut meta = self.metadata.write();
        meta.root_page_id = PageId::null();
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
            memory_bytes: 0,
            disk_bytes: None,
            load_factor: 0.0,
        }
    }
}

impl PersistentIndex for BTreeIndex {
    fn flush(&mut self) -> Result<(), IndexError> {
        if *self.dirty.read() {
            self.buffer_pool
                .flush_all()
                .map_err(|e| IndexError::IoError(e.to_string()))?;
            *self.dirty.write() = false;
        }
        Ok(())
    }

    fn load(&mut self) -> Result<(), IndexError> {
        Ok(())
    }

    fn disk_size(&self) -> Result<u64, IndexError> {
        let meta = self.metadata.read();
        let pages = meta.leaf_count + meta.internal_count;
        Ok(pages * PAGE_SIZE as u64)
    }

    fn is_dirty(&self) -> bool {
        *self.dirty.read()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecsdb_storage::buffer::{BufferPoolConfig, ClockSweep};
    use ecsdb_storage::disk::DiskManager;
    use std::sync::Arc;
    use tempfile::tempdir;

    fn create_test_pool() -> (Arc<BufferPoolManager>, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let disk_manager = Arc::new(DiskManager::new(dir.path()).unwrap());
        let config = BufferPoolConfig::with_frames(100);
        let eviction = Box::new(ClockSweep::new(100));
        let pool = Arc::new(BufferPoolManager::new(config, disk_manager, eviction).unwrap());
        (pool, dir)
    }

    #[test]
    fn test_btree_config_default() {
        let config = BTreeConfig::default();
        assert_eq!(config.name, "btree");
        assert!(config.unique);
        assert_eq!(config.max_key_size, 2048);
        assert_eq!(config.max_value_size, 8192);
    }

    #[test]
    fn test_btree_config_builder() {
        let config = BTreeConfig::new("my_index")
            .unique(false)
            .max_key_size(1024)
            .max_value_size(4096);

        assert_eq!(config.name, "my_index");
        assert!(!config.unique);
        assert_eq!(config.max_key_size, 1024);
        assert_eq!(config.max_value_size, 4096);
    }

    #[test]
    fn test_metadata_new() {
        let config = BTreeConfig::new("test");
        let meta = BTreeMetadata::new(config);

        assert!(meta.root_page_id.is_null());
        assert_eq!(meta.entry_count, 0);
        assert_eq!(meta.leaf_count, 0);
        assert_eq!(meta.internal_count, 0);
        assert_eq!(meta.height, 0);
        assert_eq!(meta.config.name, "test");
    }

    #[test]
    fn test_metadata_serialization_roundtrip() {
        let config = BTreeConfig::new("my_index")
            .unique(false)
            .max_key_size(1024)
            .max_value_size(4096);

        let mut meta = BTreeMetadata::new(config);
        meta.root_page_id = PageId::new(1, 42);
        meta.entry_count = 1000;
        meta.leaf_count = 50;
        meta.internal_count = 5;
        meta.height = 3;

        let bytes = meta.serialize();
        let restored = BTreeMetadata::deserialize(&bytes).unwrap();

        assert_eq!(restored.root_page_id, meta.root_page_id);
        assert_eq!(restored.entry_count, meta.entry_count);
        assert_eq!(restored.leaf_count, meta.leaf_count);
        assert_eq!(restored.internal_count, meta.internal_count);
        assert_eq!(restored.height, meta.height);
        assert_eq!(restored.config.name, meta.config.name);
        assert_eq!(restored.config.unique, meta.config.unique);
        assert_eq!(restored.config.max_key_size, meta.config.max_key_size);
        assert_eq!(restored.config.max_value_size, meta.config.max_value_size);
    }

    #[test]
    fn test_metadata_deserialize_too_short() {
        let bytes = vec![0u8; 10];
        let result = BTreeMetadata::deserialize(&bytes);
        assert!(matches!(result, Err(IndexError::DeserializationError(_))));
    }

    #[test]
    fn test_metadata_deserialize_invalid_magic() {
        let mut bytes = vec![0u8; 100];
        bytes[0..8].copy_from_slice(b"BADMAGIC");
        let result = BTreeMetadata::deserialize(&bytes);
        assert!(matches!(result, Err(IndexError::DeserializationError(_))));
    }

    #[test]
    fn test_tree_stats_default() {
        let stats = TreeStats::default();
        assert_eq!(stats.leaf_nodes, 0);
        assert_eq!(stats.internal_nodes, 0);
        assert_eq!(stats.entries, 0);
        assert_eq!(stats.max_level, 0);
        assert_eq!(stats.total_key_bytes, 0);
    }

    #[test]
    fn test_tree_stats_calculations() {
        let stats = TreeStats {
            leaf_nodes: 10,
            internal_nodes: 5,
            entries: 100,
            max_level: 2,
            total_key_bytes: 500,
        };

        assert_eq!(stats.total_nodes(), 15);
        assert_eq!(stats.height(), 3);
        assert!((stats.avg_key_size() - 5.0).abs() < 0.001);
    }

    #[test]
    fn test_tree_stats_empty_avg() {
        let stats = TreeStats::default();
        assert!((stats.avg_key_size() - 0.0).abs() < 0.001);
    }

    #[test]
    fn test_tree_stats_height_empty() {
        let stats = TreeStats::default();
        assert_eq!(stats.height(), 0);
    }

    #[test]
    fn test_create_index() {
        let (pool, _dir) = create_test_pool();
        let config = BTreeConfig::new("test_idx");
        let index = BTreeIndex::new(pool, config);

        assert_eq!(index.len(), 0);
        assert!(index.is_empty());
        assert!(index.root_page_id().is_null());
    }

    #[test]
    fn test_insert_and_get() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default());

        let result = index
            .insert(b"key".to_vec(), b"value".to_vec())
            .unwrap();
        assert!(result.is_none());

        let value = index.get(&b"key".to_vec()).unwrap();
        assert_eq!(value, Some(b"value".to_vec()));
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn test_insert_multiple() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default());

        for i in 0..10 {
            let key = format!("key{:03}", i).into_bytes();
            let value = format!("value{}", i).into_bytes();
            index.insert(key, value).unwrap();
        }

        assert_eq!(index.len(), 10);

        for i in 0..10 {
            let key = format!("key{:03}", i).into_bytes();
            let expected = format!("value{}", i).into_bytes();
            let value = index.get(&key).unwrap();
            assert_eq!(value, Some(expected));
        }
    }

    #[test]
    fn test_insert_duplicate_unique() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default().unique(true));

        index.insert(b"key".to_vec(), b"value1".to_vec()).unwrap();
        let result = index.insert(b"key".to_vec(), b"value2".to_vec());

        assert!(matches!(result, Err(IndexError::DuplicateKey(_))));
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn test_insert_key_too_large() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default().max_key_size(10));

        let key = vec![0u8; 100];
        let result = index.insert(key, b"value".to_vec());

        assert!(matches!(result, Err(IndexError::KeyTooLarge { .. })));
    }

    #[test]
    fn test_insert_value_too_large() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default().max_value_size(10));

        let value = vec![0u8; 100];
        let result = index.insert(b"key".to_vec(), value);

        assert!(matches!(result, Err(IndexError::ValueTooLarge { .. })));
    }

    #[test]
    fn test_delete() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default());

        index.insert(b"key".to_vec(), b"value".to_vec()).unwrap();
        assert_eq!(index.len(), 1);

        let deleted = index.delete(&b"key".to_vec()).unwrap();
        assert_eq!(deleted, Some(b"value".to_vec()));
        assert_eq!(index.len(), 0);

        let value = index.get(&b"key".to_vec()).unwrap();
        assert!(value.is_none());
    }

    #[test]
    fn test_delete_nonexistent() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default());

        let deleted = index.delete(&b"key".to_vec()).unwrap();
        assert!(deleted.is_none());
    }

    #[test]
    fn test_contains() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default());

        assert!(!index.contains(&b"key".to_vec()).unwrap());

        index.insert(b"key".to_vec(), b"value".to_vec()).unwrap();
        assert!(index.contains(&b"key".to_vec()).unwrap());

        index.delete(&b"key".to_vec()).unwrap();
        assert!(!index.contains(&b"key".to_vec()).unwrap());
    }

    #[test]
    fn test_scan() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default());

        for i in 0..5 {
            let key = format!("key{}", i).into_bytes();
            let value = format!("val{}", i).into_bytes();
            index.insert(key, value).unwrap();
        }

        let entries: Vec<_> = index.scan().unwrap().collect();
        assert_eq!(entries.len(), 5);

        // Keys should be in sorted order
        for i in 0..5 {
            let expected_key = format!("key{}", i).into_bytes();
            assert_eq!(entries[i].0, expected_key);
        }
    }

    #[test]
    fn test_range() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default());

        for i in 0..10 {
            let key = format!("key{:02}", i).into_bytes();
            let value = format!("val{}", i).into_bytes();
            index.insert(key, value).unwrap();
        }

        // Range from key03 to key07 (exclusive end)
        let start = b"key03".to_vec();
        let end = b"key07".to_vec();
        let entries: Vec<_> = index.range(start..end).unwrap().collect();

        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].0, b"key03".to_vec());
        assert_eq!(entries[3].0, b"key06".to_vec());
    }

    #[test]
    fn test_range_inclusive() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default());

        for i in 0..10 {
            let key = format!("key{:02}", i).into_bytes();
            let value = format!("val{}", i).into_bytes();
            index.insert(key, value).unwrap();
        }

        // Range from key03 to key07 (inclusive end)
        let start = b"key03".to_vec();
        let end = b"key07".to_vec();
        let entries: Vec<_> = index.range(start..=end).unwrap().collect();

        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0].0, b"key03".to_vec());
        assert_eq!(entries[4].0, b"key07".to_vec());
    }

    #[test]
    fn test_clear() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default());

        for i in 0..10 {
            let key = format!("key{}", i).into_bytes();
            index.insert(key, b"value".to_vec()).unwrap();
        }

        assert_eq!(index.len(), 10);

        index.clear().unwrap();

        assert_eq!(index.len(), 0);
        assert!(index.is_empty());
        assert!(index.root_page_id().is_null());
    }

    #[test]
    fn test_index_type() {
        let (pool, _dir) = create_test_pool();
        let index = BTreeIndex::new(pool, BTreeConfig::default());
        assert_eq!(index.index_type(), IndexType::BTree);
    }

    #[test]
    fn test_stats() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default());

        for i in 0..100 {
            let key = format!("key{:03}", i).into_bytes();
            let value = format!("value{}", i).into_bytes();
            index.insert(key, value).unwrap();
        }

        let stats = index.stats();
        assert_eq!(stats.entry_count, 100);
        assert_eq!(stats.key_count, 100);
    }

    #[test]
    fn test_compute_stats() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default());

        // Empty tree
        let stats = index.compute_stats().unwrap();
        assert_eq!(stats.entries, 0);
        assert_eq!(stats.height(), 0);

        // Add some entries
        for i in 0..20 {
            let key = format!("key{:03}", i).into_bytes();
            let value = format!("value{}", i).into_bytes();
            index.insert(key, value).unwrap();
        }

        let stats = index.compute_stats().unwrap();
        assert_eq!(stats.entries, 20);
        assert!(stats.leaf_nodes >= 1);
        assert!(stats.height() >= 1);
    }

    #[test]
    fn test_persistent_index_dirty() {
        let (pool, _dir) = create_test_pool();
        let mut index = BTreeIndex::new(pool, BTreeConfig::default());

        assert!(!index.is_dirty());

        index.insert(b"key".to_vec(), b"value".to_vec()).unwrap();
        assert!(index.is_dirty());

        index.flush().unwrap();
        assert!(!index.is_dirty());
    }

    #[test]
    fn test_persistent_index_disk_size() {
        let (pool, _dir) = create_test_pool();
        let index = BTreeIndex::new(pool, BTreeConfig::default());

        let size = index.disk_size().unwrap();
        assert_eq!(size, 0); // No pages allocated yet
    }

    #[test]
    fn test_open_existing() {
        let (pool, _dir) = create_test_pool();
        let config = BTreeConfig::new("reopened");

        let mut meta = BTreeMetadata::new(config);
        meta.root_page_id = PageId::new(0, 5);
        meta.entry_count = 100;

        let index = BTreeIndex::open(pool, meta);

        assert_eq!(index.root_page_id(), PageId::new(0, 5));
        assert_eq!(index.entry_count(), 100);
        assert_eq!(index.config().name, "reopened");
    }

    #[test]
    fn test_metadata_accessor() {
        let (pool, _dir) = create_test_pool();
        let config = BTreeConfig::new("test_meta");
        let index = BTreeIndex::new(pool, config);

        let meta = index.metadata();
        assert_eq!(meta.config.name, "test_meta");
    }
}
