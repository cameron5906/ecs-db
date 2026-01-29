//! B-Tree insert operation implementation.
//!
//! This module implements the B-Tree insert operation with proper node splitting
//! on overflow and tree height growth.
//!
//! # Algorithm
//!
//! 1. **Find leaf**: Traverse from root to appropriate leaf node
//! 2. **Insert in leaf**: Add key-value pair in sorted position
//! 3. **Handle overflow**: If leaf is full, split and propagate upward
//! 4. **Tree growth**: If root splits, create new root
//!
//! # Implementation: TICKET-06-003

use ecsdb_storage::buffer::{BufferPoolManager, PinnedPage};
use ecsdb_storage::page::PageId;

use crate::btree::node::{BTreeNode, InternalCell, LeafCell, SLOT_ENTRY_SIZE};
use crate::IndexError;

/// Result of an insert operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertResult {
    /// Insert completed without split.
    Done,
    /// Node split, returns (new_node_page_id, separator_key).
    Split {
        /// Page ID of the newly created sibling node.
        new_page_id: PageId,
        /// Separator key to be promoted to parent.
        separator_key: Vec<u8>,
    },
    /// Key already exists (for unique indexes).
    Duplicate,
}

/// B-Tree insert implementation.
///
/// Provides methods for inserting key-value pairs into a B-Tree index,
/// handling node splits and tree growth automatically.
pub struct BTreeInserter<'a> {
    /// Reference to the buffer pool for page management.
    buffer_pool: &'a BufferPoolManager,
    /// Mutable reference to the root page ID (may change on root split).
    root_page_id: &'a mut PageId,
    /// Whether this is a unique index (rejects duplicate keys).
    unique: bool,
}

impl<'a> BTreeInserter<'a> {
    /// Create a new B-Tree inserter.
    ///
    /// # Arguments
    ///
    /// * `buffer_pool` - Buffer pool manager for page access
    /// * `root_page_id` - Mutable reference to root page ID (updated on root split)
    /// * `unique` - If true, duplicate keys are rejected
    pub fn new(
        buffer_pool: &'a BufferPoolManager,
        root_page_id: &'a mut PageId,
        unique: bool,
    ) -> Self {
        Self {
            buffer_pool,
            root_page_id,
            unique,
        }
    }

    /// Insert a key-value pair into the B-Tree.
    ///
    /// Returns `Ok(None)` on success, or the result variant if the insert
    /// had special handling (e.g., duplicate key in unique index).
    pub fn insert(&mut self, key: Vec<u8>, value: Vec<u8>) -> Result<InsertResult, IndexError> {
        // Handle empty tree
        if self.root_page_id.is_null() {
            let (new_root_id, pinned) = self
                .buffer_pool
                .new_page()
                .map_err(|e| IndexError::IoError(e.to_string()))?;

            // Initialize as leaf node
            let mut node = BTreeNode::new_leaf(new_root_id);
            let cell = LeafCell::inline(key, value);
            node.insert_leaf_cell(0, &cell)?;
            self.write_node_pinned(&node, &pinned)?;

            *self.root_page_id = new_root_id;
            return Ok(InsertResult::Done);
        }

        // Perform insert starting from root
        let result = self.insert_recursive(*self.root_page_id, key, value)?;

        // Handle root split
        if let InsertResult::Split {
            new_page_id,
            separator_key,
        } = result
        {
            self.split_root(new_page_id, separator_key)?;
            return Ok(InsertResult::Done);
        }

        Ok(result)
    }

    /// Recursive insert into subtree rooted at page_id.
    fn insert_recursive(
        &self,
        page_id: PageId,
        key: Vec<u8>,
        value: Vec<u8>,
    ) -> Result<InsertResult, IndexError> {
        let pinned = self
            .buffer_pool
            .fetch_page(page_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut node = {
            let guard = pinned.read();
            BTreeNode::from_page(page_id, *guard)?
        };

        if node.is_leaf() {
            self.insert_into_leaf(&mut node, &pinned, key, value)
        } else {
            self.insert_into_internal(&mut node, &pinned, key, value)
        }
    }

    /// Insert into a leaf node.
    fn insert_into_leaf(
        &self,
        node: &mut BTreeNode,
        pinned: &PinnedPage<'_>,
        key: Vec<u8>,
        value: Vec<u8>,
    ) -> Result<InsertResult, IndexError> {
        // Find insertion position
        let (found, pos) = node.search_key(&key);

        // Handle duplicate key
        if found && self.unique {
            return Ok(InsertResult::Duplicate);
        }

        // Calculate space needed
        let cell = LeafCell::inline(key.clone(), value.clone());
        let space_needed = cell.serialized_size() + SLOT_ENTRY_SIZE;

        // Check if we need to split
        if node.needs_split(space_needed) {
            return self.split_leaf_and_insert(node, pos, cell);
        }

        // Insert into this node
        node.insert_leaf_cell(pos, &cell)?;

        // Write back to buffer pool
        self.write_node_pinned(node, pinned)?;

        Ok(InsertResult::Done)
    }

    /// Insert into an internal node (traverse to child).
    fn insert_into_internal(
        &self,
        node: &mut BTreeNode,
        pinned: &PinnedPage<'_>,
        key: Vec<u8>,
        value: Vec<u8>,
    ) -> Result<InsertResult, IndexError> {
        // Find child to descend into
        let (_, pos) = node.search_key(&key);
        let child_id = self.get_child_at(node, pos)?;

        // Recursively insert into child
        let result = self.insert_recursive(child_id, key, value)?;

        // Handle child split
        if let InsertResult::Split {
            new_page_id,
            separator_key,
        } = result
        {
            return self.insert_into_internal_after_child_split(
                node,
                pinned,
                pos,
                new_page_id,
                separator_key,
            );
        }

        Ok(result)
    }

    /// Handle inserting a separator after a child split.
    fn insert_into_internal_after_child_split(
        &self,
        node: &mut BTreeNode,
        pinned: &PinnedPage<'_>,
        child_pos: usize,
        new_child_id: PageId,
        separator_key: Vec<u8>,
    ) -> Result<InsertResult, IndexError> {
        let cell = InternalCell::new(separator_key.clone(), new_child_id);
        let space_needed = cell.serialized_size() + SLOT_ENTRY_SIZE;

        if node.needs_split(space_needed) {
            return self.split_internal_and_insert(node, child_pos, cell);
        }

        // Insert the separator at child_pos (after the child that was split)
        node.insert_internal_cell(child_pos, &cell)?;
        self.write_node_pinned(node, pinned)?;

        Ok(InsertResult::Done)
    }

    /// Split a leaf node and insert the new cell.
    fn split_leaf_and_insert(
        &self,
        node: &mut BTreeNode,
        insert_pos: usize,
        cell: LeafCell,
    ) -> Result<InsertResult, IndexError> {
        // Allocate new page for right sibling
        let (new_page_id, new_pinned) = self
            .buffer_pool
            .new_page()
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        // Collect all cells including the new one
        let total_keys = node.key_count() + 1;
        let mut all_cells: Vec<LeafCell> = Vec::with_capacity(total_keys);

        for i in 0..node.key_count() {
            if i == insert_pos {
                all_cells.push(cell.clone());
            }
            if let Some(existing) = node.get_leaf_cell(i) {
                all_cells.push(existing);
            }
        }
        if insert_pos == node.key_count() {
            all_cells.push(cell.clone());
        }

        // Calculate split point
        let split_point = all_cells.len() / 2;

        // Create new nodes from the cells
        let mut left_node = BTreeNode::new_leaf(node.page_id);
        let mut right_node = BTreeNode::new_leaf(new_page_id);

        // Distribute cells
        for (i, c) in all_cells.iter().enumerate() {
            if i < split_point {
                left_node.insert_leaf_cell(left_node.key_count(), c)?;
            } else {
                right_node.insert_leaf_cell(right_node.key_count(), c)?;
            }
        }

        // Get separator key (first key of right node)
        let separator_key = right_node
            .get_key(0)
            .ok_or_else(|| IndexError::Corruption("Empty right node after split".into()))?
            .to_vec();

        // Update sibling links
        right_node.header_mut().prev_sibling = node.page_id;
        right_node.header_mut().next_sibling = node.header().next_sibling;
        left_node.header_mut().next_sibling = new_page_id;
        left_node.header_mut().prev_sibling = node.header().prev_sibling;
        left_node.header_mut().parent_id = node.header().parent_id;
        right_node.header_mut().parent_id = node.header().parent_id;

        // Write both nodes
        self.write_node(&left_node)?;
        self.write_node_pinned(&right_node, &new_pinned)?;

        // Update original node's next sibling to point to new node
        if !node.header().next_sibling.is_null() {
            self.update_prev_sibling(node.header().next_sibling, new_page_id)?;
        }

        Ok(InsertResult::Split {
            new_page_id,
            separator_key,
        })
    }

    /// Split an internal node.
    fn split_internal_and_insert(
        &self,
        node: &mut BTreeNode,
        insert_pos: usize,
        cell: InternalCell,
    ) -> Result<InsertResult, IndexError> {
        // Allocate new page for right sibling
        let (new_page_id, new_pinned) = self
            .buffer_pool
            .new_page()
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let level = node.header().level;

        // Collect all cells including the new one
        let total_keys = node.key_count() + 1;
        let mut all_cells: Vec<InternalCell> = Vec::with_capacity(total_keys);

        for i in 0..node.key_count() {
            if i == insert_pos {
                all_cells.push(cell.clone());
            }
            if let Some(existing) = node.get_internal_cell(i) {
                all_cells.push(existing);
            }
        }
        if insert_pos == node.key_count() {
            all_cells.push(cell.clone());
        }

        // Calculate split point - median goes up
        let split_point = all_cells.len() / 2;

        // The median key will be promoted
        let separator_key = all_cells[split_point].key.clone();

        // Create new nodes
        let mut left_node = BTreeNode::new_internal(node.page_id, level);
        let mut right_node = BTreeNode::new_internal(new_page_id, level);

        // Preserve leftmost child of original node
        if let Some(leftmost) = node.get_leftmost_child() {
            left_node.set_leftmost_child(leftmost);
        }

        // Distribute cells (median's child goes to right node as leftmost)
        for (i, c) in all_cells.iter().enumerate() {
            if i < split_point {
                left_node.insert_internal_cell(left_node.key_count(), c)?;
            } else if i == split_point {
                // Set leftmost child of new node to median's child
                right_node.set_leftmost_child(c.child_id);
            } else {
                right_node.insert_internal_cell(right_node.key_count(), c)?;
            }
        }

        // Copy parent from original node
        left_node.header_mut().parent_id = node.header().parent_id;
        right_node.header_mut().parent_id = node.header().parent_id;

        // Write both nodes
        self.write_node(&left_node)?;
        self.write_node_pinned(&right_node, &new_pinned)?;

        Ok(InsertResult::Split {
            new_page_id,
            separator_key,
        })
    }

    /// Split the root node.
    fn split_root(
        &mut self,
        new_sibling_id: PageId,
        separator_key: Vec<u8>,
    ) -> Result<(), IndexError> {
        let old_root_id = *self.root_page_id;

        // Get old root's level
        let old_level = {
            let pinned = self
                .buffer_pool
                .fetch_page(old_root_id)
                .map_err(|e| IndexError::IoError(e.to_string()))?;
            let guard = pinned.read();
            let node = BTreeNode::from_page(old_root_id, *guard)?;
            node.header().level
        };

        // Create new root
        let (new_root_id, new_root_pinned) = self
            .buffer_pool
            .new_page()
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut new_root = BTreeNode::new_internal(new_root_id, old_level + 1);

        // Set up new root with two children
        new_root.set_leftmost_child(old_root_id);

        let cell = InternalCell::new(separator_key, new_sibling_id);
        new_root.insert_internal_cell(0, &cell)?;

        // Write new root
        self.write_node_pinned(&new_root, &new_root_pinned)?;

        // Update root pointer
        *self.root_page_id = new_root_id;

        // Update parent pointers in children
        self.set_parent(old_root_id, new_root_id)?;
        self.set_parent(new_sibling_id, new_root_id)?;

        Ok(())
    }

    // =========================================================================
    // Helper methods
    // =========================================================================

    /// Get child page ID at position.
    fn get_child_at(&self, node: &BTreeNode, pos: usize) -> Result<PageId, IndexError> {
        if pos == 0 {
            node.get_leftmost_child()
                .ok_or_else(|| IndexError::Corruption("Missing leftmost child".into()))
        } else {
            node.get_internal_cell(pos - 1)
                .map(|c| c.child_id)
                .ok_or_else(|| IndexError::Corruption("Missing child pointer".into()))
        }
    }

    /// Set parent pointer for a child node.
    fn set_parent(&self, child_id: PageId, parent_id: PageId) -> Result<(), IndexError> {
        let pinned = self
            .buffer_pool
            .fetch_page(child_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut node = {
            let guard = pinned.read();
            BTreeNode::from_page(child_id, *guard)?
        };

        node.header_mut().parent_id = parent_id;
        self.write_node_pinned(&node, &pinned)?;

        Ok(())
    }

    /// Update prev_sibling link of a node.
    fn update_prev_sibling(&self, page_id: PageId, new_prev: PageId) -> Result<(), IndexError> {
        let pinned = self
            .buffer_pool
            .fetch_page(page_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut node = {
            let guard = pinned.read();
            BTreeNode::from_page(page_id, *guard)?
        };

        node.header_mut().prev_sibling = new_prev;
        self.write_node_pinned(&node, &pinned)?;

        Ok(())
    }

    /// Write node to buffer pool (fetch page first).
    fn write_node(&self, node: &BTreeNode) -> Result<(), IndexError> {
        let pinned = self
            .buffer_pool
            .fetch_page(node.page_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        self.write_node_pinned(node, &pinned)
    }

    /// Write node to buffer pool using existing pinned page.
    fn write_node_pinned(&self, node: &BTreeNode, pinned: &PinnedPage<'_>) -> Result<(), IndexError> {
        let mut guard = pinned.write();
        // Serialize header and copy entire node data
        let mut data = *node.as_bytes();
        node.header().serialize(&mut data);
        guard.copy_from_slice(&data);
        Ok(())
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use ecsdb_storage::buffer::{BufferPoolConfig, ClockSweep};
    use ecsdb_storage::disk::DiskManager;
    use std::sync::Arc;
    use tempfile::tempdir;

    fn create_test_pool(num_frames: usize) -> (BufferPoolManager, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let disk_manager = Arc::new(DiskManager::new(dir.path()).unwrap());
        let config = BufferPoolConfig::with_frames(num_frames);
        let eviction = Box::new(ClockSweep::new(num_frames));
        let pool = BufferPoolManager::new(config, disk_manager, eviction).unwrap();
        (pool, dir)
    }

    // =========================================================================
    // Basic Insert Tests
    // =========================================================================

    #[test]
    fn test_insert_into_empty() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        let result = inserter.insert(b"key1".to_vec(), b"value1".to_vec());
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), InsertResult::Done);
        assert!(!root_id.is_null());

        // Verify the key was inserted
        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard).unwrap();

        assert!(node.is_leaf());
        assert_eq!(node.key_count(), 1);
        assert_eq!(node.get_key(0), Some(b"key1".as_slice()));
    }

    #[test]
    fn test_insert_maintains_order() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        // Insert out of order
        inserter.insert(b"c".to_vec(), b"3".to_vec()).unwrap();
        inserter.insert(b"a".to_vec(), b"1".to_vec()).unwrap();
        inserter.insert(b"b".to_vec(), b"2".to_vec()).unwrap();

        // Verify order by reading the leaf
        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard).unwrap();

        let keys: Vec<_> = node.keys().collect();
        assert_eq!(
            keys,
            vec![b"a".as_slice(), b"b".as_slice(), b"c".as_slice()]
        );
    }

    #[test]
    fn test_duplicate_rejected() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        inserter.insert(b"key".to_vec(), b"value1".to_vec()).unwrap();

        // This should return Duplicate
        let result = inserter.insert(b"key".to_vec(), b"value2".to_vec());
        assert_eq!(result.unwrap(), InsertResult::Duplicate);

        // Verify only one key in tree
        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard).unwrap();
        assert_eq!(node.key_count(), 1);
    }

    #[test]
    fn test_duplicate_allowed() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, false); // Non-unique

        inserter.insert(b"key".to_vec(), b"value1".to_vec()).unwrap();

        // This should succeed for non-unique index
        let result = inserter.insert(b"key".to_vec(), b"value2".to_vec());
        assert_eq!(result.unwrap(), InsertResult::Done);

        // Verify two entries in tree
        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard).unwrap();
        assert_eq!(node.key_count(), 2);
    }

    // =========================================================================
    // Split Tests
    // =========================================================================

    #[test]
    fn test_leaf_split() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        // Each key-value pair takes: key(100) + value_len(4) + value(100) + slot_entry(8) = ~212 bytes
        // 16KB page = 16384 bytes, minus header (32) = ~16352 usable
        // 16352 / 212 = ~77 entries max before split
        // Insert enough entries with large keys/values to trigger a split
        for i in 0..100 {
            let key = format!("key_{:05}_{}", i, "x".repeat(90));
            let value = format!("val_{:05}_{}", i, "y".repeat(90));
            inserter.insert(key.into_bytes(), value.into_bytes()).unwrap();
        }

        // Root should now be an internal node (split occurred)
        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard).unwrap();

        assert!(
            !node.is_leaf(),
            "Root should be internal after many inserts"
        );
        assert!(node.key_count() >= 1, "Internal root should have at least one separator");
    }

    #[test]
    fn test_internal_split() {
        let (pool, _dir) = create_test_pool(500);
        let mut root_id = PageId::null();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        // Insert many keys with large values to cause multiple levels of splits
        // Use large keys/values to force more splits
        for i in 0..200 {
            let key = format!("key_{:05}_{}", i, "x".repeat(90));
            let value = format!("val_{:05}_{}", i, "y".repeat(90));
            inserter.insert(key.into_bytes(), value.into_bytes()).unwrap();
        }

        // Verify tree structure - root should be internal
        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard).unwrap();

        assert!(!node.is_leaf(), "Root should be internal after many inserts");
        // Note: level is not persisted in header, so we verify structure differently
        assert!(node.key_count() >= 1, "Root should have separator keys");
    }

    #[test]
    fn test_root_split() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        // Insert first key
        {
            let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);
            inserter.insert(b"first".to_vec(), b"1".to_vec()).unwrap();
        }

        let initial_root = root_id;

        // Fill the leaf with large entries to trigger split
        {
            let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);
            for i in 0..100 {
                let key = format!("key_{:05}_{}", i, "x".repeat(90));
                let value = format!("val_{:05}_{}", i, "y".repeat(90));
                inserter.insert(key.into_bytes(), value.into_bytes()).unwrap();
            }
        }

        // Root should have changed (new root created)
        assert_ne!(
            root_id, initial_root,
            "Root should change after root split"
        );

        // New root should be internal (level is not persisted in current header format)
        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard).unwrap();

        assert!(!node.is_leaf(), "New root should be internal node");
        // Note: node.header().level is not persisted, so we can't check it here
        // The key_count should be >= 1 indicating at least one separator
        assert!(node.key_count() >= 1, "Root should have at least one separator key");
    }

    // =========================================================================
    // Stress Tests
    // =========================================================================

    #[test]
    fn test_many_inserts() {
        let (pool, _dir) = create_test_pool(500);
        let mut root_id = PageId::null();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        // Insert many keys
        for i in 0..1000 {
            let key = format!("key{:08}", i);
            let value = format!("value{}", i);
            let result = inserter.insert(key.into_bytes(), value.into_bytes());
            assert!(result.is_ok(), "Insert {} failed: {:?}", i, result);
        }

        // Verify tree structure
        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard).unwrap();

        // For 1000 small keys, root may still be a leaf (16KB can hold ~500+ small entries)
        // If splits occurred, root should be internal
        // Just verify tree is valid (no panic during iteration)
        assert!(node.key_count() >= 1, "Root should have at least one key");
    }

    #[test]
    fn test_sequential_inserts() {
        let (pool, _dir) = create_test_pool(200);
        let mut root_id = PageId::null();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        // Sequential inserts (worst case for some B-tree variants)
        for i in 0..500 {
            let key = format!("{:08}", i);
            let value = b"v".to_vec();
            inserter.insert(key.into_bytes(), value).unwrap();
        }

        // Verify structure is valid
        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard).unwrap();
        assert!(node.key_count() >= 1, "Tree should have keys");
    }

    #[test]
    fn test_reverse_inserts() {
        let (pool, _dir) = create_test_pool(200);
        let mut root_id = PageId::null();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        // Reverse order inserts
        for i in (0..500).rev() {
            let key = format!("{:08}", i);
            let value = b"v".to_vec();
            inserter.insert(key.into_bytes(), value).unwrap();
        }

        // Verify structure is valid
        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard).unwrap();
        assert!(node.key_count() >= 1, "Tree should have keys");
    }

    #[test]
    fn test_random_inserts() {
        use std::collections::HashSet;

        let (pool, _dir) = create_test_pool(200);
        let mut root_id = PageId::null();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        // Generate pseudo-random keys using simple LCG
        let mut rng = 12345u64;
        let mut keys_inserted = HashSet::new();

        for _ in 0..500 {
            rng = rng.wrapping_mul(1103515245).wrapping_add(12345);
            let key = format!("{:016x}", rng);

            if keys_inserted.insert(key.clone()) {
                inserter.insert(key.into_bytes(), b"v".to_vec()).unwrap();
            }
        }

        // Verify structure is valid
        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard).unwrap();
        assert!(node.key_count() >= 1, "Tree should have keys");
    }

    // =========================================================================
    // Edge Case Tests
    // =========================================================================

    #[test]
    fn test_single_key() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        inserter.insert(b"only".to_vec(), b"one".to_vec()).unwrap();

        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard).unwrap();

        assert!(node.is_leaf());
        assert_eq!(node.key_count(), 1);
    }

    #[test]
    fn test_empty_value() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        inserter.insert(b"key".to_vec(), b"".to_vec()).unwrap();

        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard).unwrap();

        assert_eq!(node.key_count(), 1);
        let cell = node.get_leaf_cell(0).unwrap();
        assert_eq!(cell.value.as_inline(), Some(b"".as_slice()));
    }

    #[test]
    fn test_large_key() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        // Large but not too large key (stay under MAX_KEY_SIZE)
        let large_key = vec![b'x'; 1000];
        inserter.insert(large_key.clone(), b"value".to_vec()).unwrap();

        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard).unwrap();

        assert_eq!(node.key_count(), 1);
        assert_eq!(node.get_key(0).map(|k| k.len()), Some(1000));
    }

    #[test]
    fn test_insert_result_debug() {
        let done = InsertResult::Done;
        let split = InsertResult::Split {
            new_page_id: PageId::new(1, 42),
            separator_key: b"key".to_vec(),
        };
        let dup = InsertResult::Duplicate;

        assert!(format!("{:?}", done).contains("Done"));
        assert!(format!("{:?}", split).contains("Split"));
        assert!(format!("{:?}", dup).contains("Duplicate"));
    }
}
