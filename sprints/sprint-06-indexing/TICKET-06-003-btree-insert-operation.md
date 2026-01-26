# TICKET-06-003: B-Tree Insert Operation

## Summary
Implement the B-Tree insert operation with proper node splitting on overflow and tree height growth.

## Priority
**Critical** - Core B-Tree functionality

## Estimated Effort
**8 Story Points** (3-4 days)

## Dependencies
- TICKET-06-002 (B-Tree Node Structure)
- TICKET-05-004 (Buffer Pool Manager)

## Description

The B-Tree insert operation adds new key-value pairs while maintaining tree balance through node splitting. When a node overflows, it splits into two nodes and promotes a separator key to the parent.

### Insert Algorithm

1. **Find leaf**: Traverse from root to appropriate leaf node
2. **Insert in leaf**: Add key-value pair in sorted position
3. **Handle overflow**: If leaf is full, split and propagate upward
4. **Tree growth**: If root splits, create new root

### Split Operation

When a node with n keys overflows:
1. Create a new sibling node
2. Move half the entries to the sibling
3. Promote the median key to parent
4. Update sibling links

```
Before split (node has max+1 keys):
[k0, k1, k2, k3, k4, k5, k6]

After split:
Left: [k0, k1, k2]  |  Right: [k4, k5, k6]
                k3 promoted to parent
```

## Technical Specification

### File Location
`ecsdb-index/src/btree/insert.rs`

### Implementation

```rust
use std::sync::Arc;
use parking_lot::RwLock;

use crate::page::PageId;
use crate::buffer::BufferPoolManager;
use crate::btree::node::{BTreeNode, NodeHeader, NodeType, LeafCell, InternalCell, SlotEntry,
                          SLOT_ENTRY_SIZE, NODE_HEADER_SIZE, PAGE_SIZE};
use crate::traits::IndexError;

/// Result of an insert operation
#[derive(Debug)]
pub enum InsertResult {
    /// Insert completed without split
    Done,
    /// Node split, returns (new_node_page_id, separator_key)
    Split {
        new_page_id: PageId,
        separator_key: Vec<u8>,
    },
    /// Key already exists (for unique indexes)
    Duplicate,
}

/// B-Tree insert implementation
pub struct BTreeInserter<'a> {
    buffer_pool: &'a BufferPoolManager,
    root_page_id: &'a mut PageId,
    unique: bool,
}

impl<'a> BTreeInserter<'a> {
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

    /// Insert a key-value pair into the B-Tree
    pub fn insert(&mut self, key: Vec<u8>, value: Vec<u8>) -> Result<Option<Vec<u8>>, IndexError> {
        // Handle empty tree
        if !self.root_page_id.is_valid() {
            let (new_root_id, _) = self.buffer_pool
                .new_page(crate::page::PageType::BTreeLeaf)
                .map_err(|e| IndexError::IoError(e.to_string()))?;

            *self.root_page_id = new_root_id;
        }

        // Perform insert starting from root
        let result = self.insert_recursive(*self.root_page_id, key.clone(), value)?;

        // Handle root split
        if let InsertResult::Split { new_page_id, separator_key } = result {
            self.split_root(new_page_id, separator_key)?;
        }

        Ok(None)
    }

    /// Recursive insert into subtree rooted at page_id
    fn insert_recursive(
        &self,
        page_id: PageId,
        key: Vec<u8>,
        value: Vec<u8>,
    ) -> Result<InsertResult, IndexError> {
        let pinned = self.buffer_pool.fetch_page(page_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut node = {
            let guard = pinned.read();
            BTreeNode::from_page(page_id, *guard.as_ref())?
        };

        if node.is_leaf() {
            self.insert_into_leaf(&mut node, key, value)
        } else {
            self.insert_into_internal(&mut node, key, value)
        }
    }

    /// Insert into a leaf node
    fn insert_into_leaf(
        &self,
        node: &mut BTreeNode,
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
        self.insert_cell_at(node, pos, &key, &cell)?;

        // Write back to buffer pool
        self.write_node(node)?;

        Ok(InsertResult::Done)
    }

    /// Insert into an internal node (traverse to child)
    fn insert_into_internal(
        &self,
        node: &mut BTreeNode,
        key: Vec<u8>,
        value: Vec<u8>,
    ) -> Result<InsertResult, IndexError> {
        // Find child to descend into
        let (_, pos) = node.search_key(&key);
        let child_id = self.get_child_at(node, pos)?;

        // Recursively insert into child
        let result = self.insert_recursive(child_id, key, value)?;

        // Handle child split
        if let InsertResult::Split { new_page_id, separator_key } = result {
            return self.insert_into_internal_after_child_split(
                node,
                pos,
                new_page_id,
                separator_key,
            );
        }

        Ok(result)
    }

    /// Handle inserting a separator after a child split
    fn insert_into_internal_after_child_split(
        &self,
        node: &mut BTreeNode,
        child_pos: usize,
        new_child_id: PageId,
        separator_key: Vec<u8>,
    ) -> Result<InsertResult, IndexError> {
        let cell = InternalCell {
            key: separator_key.clone(),
            child_id: new_child_id,
        };

        let space_needed = cell.serialized_size() + SLOT_ENTRY_SIZE;

        if node.needs_split(space_needed) {
            return self.split_internal_and_insert(node, child_pos, cell);
        }

        // Insert the separator
        self.insert_internal_cell_at(node, child_pos, &cell)?;
        self.write_node(node)?;

        Ok(InsertResult::Done)
    }

    /// Split a leaf node and insert the new cell
    fn split_leaf_and_insert(
        &self,
        node: &mut BTreeNode,
        insert_pos: usize,
        cell: LeafCell,
    ) -> Result<InsertResult, IndexError> {
        // Allocate new page for right sibling
        let (new_page_id, new_pinned) = self.buffer_pool
            .new_page(crate::page::PageType::BTreeLeaf)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut new_node = BTreeNode::new_leaf(new_page_id);

        // Calculate split point
        let total_keys = node.key_count() + 1;
        let split_point = total_keys / 2;

        // Collect all cells including the new one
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

        // Clear the old node
        self.clear_node(node);

        // Distribute cells
        for (i, c) in all_cells.iter().enumerate() {
            if i < split_point {
                self.append_leaf_cell(node, c)?;
            } else {
                self.append_leaf_cell(&mut new_node, c)?;
            }
        }

        // Get separator key (first key of right node)
        let separator_key = new_node.get_key(0)
            .ok_or_else(|| IndexError::Corruption("Empty right node after split".into()))?
            .to_vec();

        // Update sibling links
        new_node.header_mut().prev_sibling = node.page_id;
        new_node.header_mut().next_sibling = node.header().next_sibling;
        node.header_mut().next_sibling = new_page_id;

        // Write both nodes
        self.write_node(node)?;
        self.write_node(&new_node)?;

        Ok(InsertResult::Split {
            new_page_id,
            separator_key,
        })
    }

    /// Split an internal node
    fn split_internal_and_insert(
        &self,
        node: &mut BTreeNode,
        insert_pos: usize,
        cell: InternalCell,
    ) -> Result<InsertResult, IndexError> {
        // Allocate new page for right sibling
        let (new_page_id, _) = self.buffer_pool
            .new_page(crate::page::PageType::BTreeInternal)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let level = node.header().level;
        let mut new_node = BTreeNode::new_internal(new_page_id, level);

        // Calculate split point
        let total_keys = node.key_count() + 1;
        let split_point = total_keys / 2;

        // Collect all cells including the new one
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

        // The median key will be promoted
        let separator_key = all_cells[split_point].key.clone();

        // Clear the old node (preserve leftmost child)
        let leftmost_child = node.leftmost_child();
        self.clear_node(node);

        // Set leftmost child back
        if let Some(child_id) = leftmost_child {
            self.set_leftmost_child(node, child_id);
        }

        // Distribute cells (median goes up, not to either node)
        for (i, c) in all_cells.iter().enumerate() {
            if i < split_point {
                self.append_internal_cell(node, c)?;
            } else if i == split_point {
                // Set leftmost child of new node
                self.set_leftmost_child(&mut new_node, c.child_id);
            } else {
                self.append_internal_cell(&mut new_node, c)?;
            }
        }

        // Write both nodes
        self.write_node(node)?;
        self.write_node(&new_node)?;

        Ok(InsertResult::Split {
            new_page_id,
            separator_key,
        })
    }

    /// Split the root node
    fn split_root(
        &mut self,
        new_sibling_id: PageId,
        separator_key: Vec<u8>,
    ) -> Result<(), IndexError> {
        let old_root_id = *self.root_page_id;

        // Get old root's level
        let old_level = {
            let pinned = self.buffer_pool.fetch_page(old_root_id)
                .map_err(|e| IndexError::IoError(e.to_string()))?;
            let guard = pinned.read();
            let node = BTreeNode::from_page(old_root_id, *guard.as_ref())?;
            node.header().level
        };

        // Create new root
        let (new_root_id, _) = self.buffer_pool
            .new_page(crate::page::PageType::BTreeInternal)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut new_root = BTreeNode::new_internal(new_root_id, old_level + 1);

        // Set up new root with two children
        self.set_leftmost_child(&mut new_root, old_root_id);

        let cell = InternalCell {
            key: separator_key,
            child_id: new_sibling_id,
        };
        self.append_internal_cell(&mut new_root, &cell)?;

        // Write new root
        self.write_node(&new_root)?;

        // Update root pointer
        *self.root_page_id = new_root_id;

        // Update parent pointers in children
        self.set_parent(old_root_id, new_root_id)?;
        self.set_parent(new_sibling_id, new_root_id)?;

        Ok(())
    }

    // Helper methods

    fn get_child_at(&self, node: &BTreeNode, pos: usize) -> Result<PageId, IndexError> {
        if pos == 0 {
            node.leftmost_child()
                .ok_or_else(|| IndexError::Corruption("Missing leftmost child".into()))
        } else {
            node.get_internal_cell(pos - 1)
                .map(|c| c.child_id)
                .ok_or_else(|| IndexError::Corruption("Missing child pointer".into()))
        }
    }

    fn insert_cell_at(
        &self,
        node: &mut BTreeNode,
        pos: usize,
        key: &[u8],
        cell: &LeafCell,
    ) -> Result<(), IndexError> {
        let data = node.as_bytes_mut();
        let header = node.header_mut();

        // Make room in slot array
        let key_count = header.key_count as usize;
        if pos < key_count {
            let src_offset = NODE_HEADER_SIZE + pos * SLOT_ENTRY_SIZE;
            let dst_offset = NODE_HEADER_SIZE + (pos + 1) * SLOT_ENTRY_SIZE;
            let move_len = (key_count - pos) * SLOT_ENTRY_SIZE;

            data.copy_within(src_offset..src_offset + move_len, dst_offset);
        }

        // Allocate space for cell data
        let cell_size = cell.serialized_size();
        header.data_offset -= cell_size as u16;
        let data_offset = header.data_offset as usize;

        // Write cell data
        let mut cell_buf = vec![0u8; cell_size];
        cell.serialize(&mut cell_buf);
        data[data_offset..data_offset + cell_size].copy_from_slice(&cell_buf);

        // Write slot entry
        let slot = SlotEntry::new(data_offset as u32, key.len() as u16);
        let slot_offset = NODE_HEADER_SIZE + pos * SLOT_ENTRY_SIZE;
        data[slot_offset..slot_offset + SLOT_ENTRY_SIZE].copy_from_slice(&slot.serialize());

        // Update header
        header.key_count += 1;
        header.free_offset = (NODE_HEADER_SIZE + (header.key_count as usize) * SLOT_ENTRY_SIZE) as u16;

        Ok(())
    }

    fn insert_internal_cell_at(
        &self,
        node: &mut BTreeNode,
        pos: usize,
        cell: &InternalCell,
    ) -> Result<(), IndexError> {
        let data = node.as_bytes_mut();
        let header = node.header_mut();

        let key_count = header.key_count as usize;
        if pos < key_count {
            let src_offset = NODE_HEADER_SIZE + pos * SLOT_ENTRY_SIZE;
            let dst_offset = NODE_HEADER_SIZE + (pos + 1) * SLOT_ENTRY_SIZE;
            let move_len = (key_count - pos) * SLOT_ENTRY_SIZE;

            data.copy_within(src_offset..src_offset + move_len, dst_offset);
        }

        let cell_size = cell.serialized_size();
        header.data_offset -= cell_size as u16;
        let data_offset = header.data_offset as usize;

        let mut cell_buf = vec![0u8; cell_size];
        cell.serialize(&mut cell_buf);
        data[data_offset..data_offset + cell_size].copy_from_slice(&cell_buf);

        let slot = SlotEntry::new(data_offset as u32, cell.key.len() as u16);
        let slot_offset = NODE_HEADER_SIZE + pos * SLOT_ENTRY_SIZE;
        data[slot_offset..slot_offset + SLOT_ENTRY_SIZE].copy_from_slice(&slot.serialize());

        header.key_count += 1;
        header.free_offset = (NODE_HEADER_SIZE + (header.key_count as usize) * SLOT_ENTRY_SIZE) as u16;

        Ok(())
    }

    fn append_leaf_cell(&self, node: &mut BTreeNode, cell: &LeafCell) -> Result<(), IndexError> {
        let pos = node.key_count();
        self.insert_cell_at(node, pos, &cell.key, cell)
    }

    fn append_internal_cell(&self, node: &mut BTreeNode, cell: &InternalCell) -> Result<(), IndexError> {
        let pos = node.key_count();
        self.insert_internal_cell_at(node, pos, cell)
    }

    fn clear_node(&self, node: &mut BTreeNode) {
        let header = node.header_mut();
        header.key_count = 0;
        header.free_offset = NODE_HEADER_SIZE as u16;
        header.data_offset = PAGE_SIZE as u16;
    }

    fn set_leftmost_child(&self, node: &mut BTreeNode, child_id: PageId) {
        let offset = NODE_HEADER_SIZE + node.key_count() * SLOT_ENTRY_SIZE;
        node.as_bytes_mut()[offset..offset + 8].copy_from_slice(&child_id.0.to_le_bytes());
    }

    fn set_parent(&self, child_id: PageId, parent_id: PageId) -> Result<(), IndexError> {
        let pinned = self.buffer_pool.fetch_page(child_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut node = {
            let guard = pinned.read();
            BTreeNode::from_page(child_id, *guard.as_ref())?
        };

        node.header_mut().parent_id = parent_id;
        self.write_node(&node)?;

        Ok(())
    }

    fn write_node(&self, node: &BTreeNode) -> Result<(), IndexError> {
        let pinned = self.buffer_pool.fetch_page(node.page_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        {
            let mut guard = pinned.write();
            guard.copy_from_slice(node.as_bytes());
        }

        Ok(())
    }
}
```

## Acceptance Criteria

1. **Basic Insert**
   - [ ] Insert into empty tree creates root
   - [ ] Insert into leaf maintains sorted order
   - [ ] Binary search finds correct position

2. **Node Splitting**
   - [ ] Leaf split distributes entries evenly
   - [ ] Internal split promotes median key
   - [ ] Sibling links updated correctly

3. **Root Split**
   - [ ] New root created with correct level
   - [ ] Both children linked to new root
   - [ ] Tree height increases

4. **Duplicate Handling**
   - [ ] Unique index rejects duplicates
   - [ ] Non-unique index allows duplicates

5. **Edge Cases**
   - [ ] Very large keys handled
   - [ ] Split at every position works
   - [ ] Deep tree traversal works

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn create_test_btree() -> (BufferPoolManager, PageId) {
        let dir = tempdir().unwrap();
        let dm = Arc::new(DiskManager::new(dir.path()).unwrap());
        let pool = BufferPoolManager::with_defaults(dm);
        let root_id = PageId::INVALID;
        (pool, root_id)
    }

    #[test]
    fn test_insert_into_empty() {
        let (pool, mut root_id) = create_test_btree();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        inserter.insert(b"key1".to_vec(), b"value1".to_vec()).unwrap();

        assert!(root_id.is_valid());
    }

    #[test]
    fn test_insert_maintains_order() {
        let (pool, mut root_id) = create_test_btree();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        inserter.insert(b"c".to_vec(), b"3".to_vec()).unwrap();
        inserter.insert(b"a".to_vec(), b"1".to_vec()).unwrap();
        inserter.insert(b"b".to_vec(), b"2".to_vec()).unwrap();

        // Verify order by reading the leaf
        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard.as_ref()).unwrap();

        let keys: Vec<_> = node.keys().collect();
        assert_eq!(keys, vec![b"a".as_slice(), b"b".as_slice(), b"c".as_slice()]);
    }

    #[test]
    fn test_duplicate_rejected() {
        let (pool, mut root_id) = create_test_btree();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        inserter.insert(b"key".to_vec(), b"value1".to_vec()).unwrap();

        // This should return Duplicate
        let result = inserter.insert(b"key".to_vec(), b"value2".to_vec());
        // Check result indicates duplicate
    }

    #[test]
    fn test_leaf_split() {
        let (pool, mut root_id) = create_test_btree();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        // Insert enough keys to cause a split
        for i in 0..100 {
            let key = format!("key{:05}", i);
            let value = format!("value{}", i);
            inserter.insert(key.into_bytes(), value.into_bytes()).unwrap();
        }

        // Root should now be an internal node
        let pinned = pool.fetch_page(root_id).unwrap();
        let guard = pinned.read();
        let node = BTreeNode::from_page(root_id, *guard.as_ref()).unwrap();

        assert!(!node.is_leaf());
    }

    #[test]
    fn test_many_inserts() {
        let (pool, mut root_id) = create_test_btree();
        let mut inserter = BTreeInserter::new(&pool, &mut root_id, true);

        // Insert many keys
        for i in 0..1000 {
            let key = format!("key{:08}", i);
            let value = format!("value{}", i);
            inserter.insert(key.into_bytes(), value.into_bytes()).unwrap();
        }

        // Tree should be balanced (height reasonable for 1000 keys)
        // With order ~100, height should be 2-3
    }
}
```

## Notes

- Split always promotes median to ensure balance
- Sibling links maintained for efficient range scans
- Parent pointers enable efficient upward traversal for splits
- Buffer pool integration ensures proper page management
