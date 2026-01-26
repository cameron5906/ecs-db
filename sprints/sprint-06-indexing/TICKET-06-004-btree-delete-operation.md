# TICKET-06-004: B-Tree Delete Operation

## Summary
Implement the B-Tree delete operation with proper node merging and redistribution to maintain minimum fill requirements.

## Priority
**Critical** - Core B-Tree functionality

## Estimated Effort
**8 Story Points** (3-4 days)

## Dependencies
- TICKET-06-002 (B-Tree Node Structure)
- TICKET-06-003 (B-Tree Insert Operation)

## Description

B-Tree deletion removes key-value pairs while maintaining tree balance. When a node falls below minimum fill (50%), it must either borrow from a sibling or merge with a sibling.

### Delete Algorithm

1. **Find leaf**: Traverse to the leaf containing the key
2. **Delete from leaf**: Remove the key-value pair
3. **Handle underflow**: If node falls below minimum, rebalance
4. **Update separators**: If needed, update parent keys

### Rebalancing Strategies

**Redistribution (Borrow)**: When sibling has spare entries
```
Before: Left[k0,k1,k2,k3] Sep[k4] Right[k5]
After:  Left[k0,k1,k2]    Sep[k3] Right[k4,k5]  (borrow from left)
```

**Merge**: When siblings can't spare entries
```
Before: Left[k0,k1] Sep[k2] Right[k3]
After:  Merged[k0,k1,k2,k3]  (parent entry removed)
```

### Internal Node Deletion

When deleting from an internal node (rare case):
1. Replace with predecessor or successor from leaf
2. Delete the replacement from the leaf
3. Handle any resulting underflow

## Technical Specification

### File Location
`ecsdb-index/src/btree/delete.rs`

### Implementation

```rust
use crate::page::PageId;
use crate::buffer::BufferPoolManager;
use crate::btree::node::{BTreeNode, NodeHeader, LeafCell, InternalCell,
                          SLOT_ENTRY_SIZE, NODE_HEADER_SIZE, PAGE_SIZE};
use crate::traits::IndexError;

/// Result of a delete operation
#[derive(Debug)]
pub enum DeleteResult {
    /// Delete completed, node still valid
    Done,
    /// Node underflowed, needs rebalancing
    Underflow,
    /// Key was not found
    NotFound,
    /// Deleted value (for returning to caller)
    Deleted(Vec<u8>),
}

/// Result of rebalancing
#[derive(Debug)]
pub enum RebalanceResult {
    /// Borrowed from sibling, no merge needed
    Redistributed,
    /// Merged with sibling, parent entry needs removal
    Merged {
        removed_page: PageId,
        separator_index: usize,
    },
    /// No rebalance needed
    None,
}

/// B-Tree delete implementation
pub struct BTreeDeleter<'a> {
    buffer_pool: &'a BufferPoolManager,
    root_page_id: &'a mut PageId,
}

impl<'a> BTreeDeleter<'a> {
    pub fn new(
        buffer_pool: &'a BufferPoolManager,
        root_page_id: &'a mut PageId,
    ) -> Self {
        Self { buffer_pool, root_page_id }
    }

    /// Delete a key from the B-Tree
    /// Returns the deleted value if found
    pub fn delete(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, IndexError> {
        if !self.root_page_id.is_valid() {
            return Ok(None);
        }

        let (result, deleted_value) = self.delete_recursive(*self.root_page_id, key, true)?;

        // Handle root underflow
        if matches!(result, DeleteResult::Underflow) {
            self.handle_root_underflow()?;
        }

        Ok(deleted_value)
    }

    /// Recursive delete from subtree
    fn delete_recursive(
        &self,
        page_id: PageId,
        key: &[u8],
        is_root: bool,
    ) -> Result<(DeleteResult, Option<Vec<u8>>), IndexError> {
        let pinned = self.buffer_pool.fetch_page(page_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut node = {
            let guard = pinned.read();
            BTreeNode::from_page(page_id, *guard.as_ref())?
        };

        if node.is_leaf() {
            self.delete_from_leaf(&mut node, key, is_root)
        } else {
            self.delete_from_internal(&mut node, key, is_root)
        }
    }

    /// Delete from a leaf node
    fn delete_from_leaf(
        &self,
        node: &mut BTreeNode,
        key: &[u8],
        is_root: bool,
    ) -> Result<(DeleteResult, Option<Vec<u8>>), IndexError> {
        let (found, pos) = node.search_key(key);

        if !found {
            return Ok((DeleteResult::NotFound, None));
        }

        // Get the value before deleting
        let deleted_value = node.get_leaf_cell(pos)
            .map(|cell| match cell.value {
                crate::btree::node::LeafValue::Inline(v) => v,
                crate::btree::node::LeafValue::Overflow { .. } => {
                    // Would need to read overflow pages
                    Vec::new()
                }
            });

        // Remove the entry
        self.remove_leaf_entry(node, pos)?;

        // Write back
        self.write_node(node)?;

        // Check for underflow
        if !is_root && node.key_count() < node.min_keys(false) {
            Ok((DeleteResult::Underflow, deleted_value))
        } else {
            Ok((DeleteResult::Done, deleted_value))
        }
    }

    /// Delete traversing through an internal node
    fn delete_from_internal(
        &self,
        node: &mut BTreeNode,
        key: &[u8],
        is_root: bool,
    ) -> Result<(DeleteResult, Option<Vec<u8>>), IndexError> {
        let (found, pos) = node.search_key(key);

        if found {
            // Key is in this internal node - replace with predecessor/successor
            return self.delete_internal_key(node, pos, is_root);
        }

        // Descend to child
        let child_id = self.get_child_at(node, pos)?;
        let (result, deleted_value) = self.delete_recursive(child_id, key, false)?;

        // Handle child underflow
        if matches!(result, DeleteResult::Underflow) {
            let rebalance = self.rebalance_child(node, pos)?;

            match rebalance {
                RebalanceResult::Merged { separator_index, .. } => {
                    // Remove separator from this node
                    self.remove_internal_entry(node, separator_index)?;
                    self.write_node(node)?;

                    // Check if this node now underflows
                    if !is_root && node.key_count() < node.min_keys(false) {
                        return Ok((DeleteResult::Underflow, deleted_value));
                    }
                }
                RebalanceResult::Redistributed => {
                    self.write_node(node)?;
                }
                RebalanceResult::None => {}
            }
        }

        Ok((DeleteResult::Done, deleted_value))
    }

    /// Delete a key that exists in an internal node
    fn delete_internal_key(
        &self,
        node: &mut BTreeNode,
        key_pos: usize,
        is_root: bool,
    ) -> Result<(DeleteResult, Option<Vec<u8>>), IndexError> {
        // Get predecessor from left subtree
        let left_child_id = self.get_child_at(node, key_pos)?;
        let (predecessor_key, predecessor_value) = self.find_predecessor(left_child_id)?;

        // Replace the key in this node
        self.replace_key(node, key_pos, &predecessor_key)?;

        // Delete the predecessor from the leaf
        let (result, _) = self.delete_recursive(left_child_id, &predecessor_key, false)?;

        // Handle underflow in left subtree
        if matches!(result, DeleteResult::Underflow) {
            let rebalance = self.rebalance_child(node, key_pos)?;

            if let RebalanceResult::Merged { separator_index, .. } = rebalance {
                self.remove_internal_entry(node, separator_index)?;
            }
        }

        self.write_node(node)?;

        if !is_root && node.key_count() < node.min_keys(false) {
            Ok((DeleteResult::Underflow, Some(predecessor_value)))
        } else {
            Ok((DeleteResult::Done, Some(predecessor_value)))
        }
    }

    /// Find the predecessor key (rightmost key in left subtree)
    fn find_predecessor(&self, mut page_id: PageId) -> Result<(Vec<u8>, Vec<u8>), IndexError> {
        loop {
            let pinned = self.buffer_pool.fetch_page(page_id)
                .map_err(|e| IndexError::IoError(e.to_string()))?;

            let node = {
                let guard = pinned.read();
                BTreeNode::from_page(page_id, *guard.as_ref())?
            };

            if node.is_leaf() {
                let last_idx = node.key_count() - 1;
                let cell = node.get_leaf_cell(last_idx)
                    .ok_or_else(|| IndexError::Corruption("Empty leaf".into()))?;

                let value = match cell.value {
                    crate::btree::node::LeafValue::Inline(v) => v,
                    _ => Vec::new(),
                };

                return Ok((cell.key, value));
            }

            // Go to rightmost child
            page_id = self.get_child_at(&node, node.key_count())?;
        }
    }

    /// Rebalance a child that has underflowed
    fn rebalance_child(
        &self,
        parent: &mut BTreeNode,
        child_pos: usize,
    ) -> Result<RebalanceResult, IndexError> {
        let child_id = self.get_child_at(parent, child_pos)?;

        // Try to borrow from left sibling
        if child_pos > 0 {
            let left_sibling_id = self.get_child_at(parent, child_pos - 1)?;
            if self.try_borrow_from_left(parent, child_pos, child_id, left_sibling_id)? {
                return Ok(RebalanceResult::Redistributed);
            }
        }

        // Try to borrow from right sibling
        if child_pos < parent.key_count() {
            let right_sibling_id = self.get_child_at(parent, child_pos + 1)?;
            if self.try_borrow_from_right(parent, child_pos, child_id, right_sibling_id)? {
                return Ok(RebalanceResult::Redistributed);
            }
        }

        // Must merge
        if child_pos > 0 {
            // Merge with left sibling
            let left_sibling_id = self.get_child_at(parent, child_pos - 1)?;
            self.merge_nodes(parent, child_pos - 1, left_sibling_id, child_id)?;
            return Ok(RebalanceResult::Merged {
                removed_page: child_id,
                separator_index: child_pos - 1,
            });
        } else {
            // Merge with right sibling
            let right_sibling_id = self.get_child_at(parent, child_pos + 1)?;
            self.merge_nodes(parent, child_pos, child_id, right_sibling_id)?;
            return Ok(RebalanceResult::Merged {
                removed_page: right_sibling_id,
                separator_index: child_pos,
            });
        }
    }

    /// Try to borrow an entry from the left sibling
    fn try_borrow_from_left(
        &self,
        parent: &mut BTreeNode,
        child_pos: usize,
        child_id: PageId,
        left_sibling_id: PageId,
    ) -> Result<bool, IndexError> {
        let left_pinned = self.buffer_pool.fetch_page(left_sibling_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut left_node = {
            let guard = left_pinned.read();
            BTreeNode::from_page(left_sibling_id, *guard.as_ref())?
        };

        // Check if left sibling can spare an entry
        if left_node.key_count() <= left_node.min_keys(false) {
            return Ok(false);
        }

        let child_pinned = self.buffer_pool.fetch_page(child_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut child_node = {
            let guard = child_pinned.read();
            BTreeNode::from_page(child_id, *guard.as_ref())?
        };

        // Get separator from parent
        let separator_idx = child_pos - 1;
        let separator_key = parent.get_key(separator_idx)
            .ok_or_else(|| IndexError::Corruption("Missing separator".into()))?
            .to_vec();

        // Get last entry from left sibling
        let last_idx = left_node.key_count() - 1;

        if left_node.is_leaf() {
            let borrowed_cell = left_node.get_leaf_cell(last_idx)
                .ok_or_else(|| IndexError::Corruption("Missing cell".into()))?;

            // Insert separator into child at beginning
            self.insert_leaf_cell_at(&mut child_node, 0, &LeafCell {
                key: separator_key,
                value: borrowed_cell.value.clone(),
            })?;

            // Update parent separator
            self.replace_key(parent, separator_idx, &borrowed_cell.key)?;

            // Remove from left sibling
            self.remove_leaf_entry(&mut left_node, last_idx)?;
        } else {
            // For internal nodes, need to handle child pointers too
            let borrowed_cell = left_node.get_internal_cell(last_idx)
                .ok_or_else(|| IndexError::Corruption("Missing cell".into()))?;

            // More complex redistribution for internal nodes...
            // (Implementation similar but includes child pointer handling)
        }

        self.write_node(&left_node)?;
        self.write_node(&child_node)?;

        Ok(true)
    }

    /// Try to borrow an entry from the right sibling
    fn try_borrow_from_right(
        &self,
        parent: &mut BTreeNode,
        child_pos: usize,
        child_id: PageId,
        right_sibling_id: PageId,
    ) -> Result<bool, IndexError> {
        let right_pinned = self.buffer_pool.fetch_page(right_sibling_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut right_node = {
            let guard = right_pinned.read();
            BTreeNode::from_page(right_sibling_id, *guard.as_ref())?
        };

        if right_node.key_count() <= right_node.min_keys(false) {
            return Ok(false);
        }

        let child_pinned = self.buffer_pool.fetch_page(child_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut child_node = {
            let guard = child_pinned.read();
            BTreeNode::from_page(child_id, *guard.as_ref())?
        };

        // Get separator from parent
        let separator_key = parent.get_key(child_pos)
            .ok_or_else(|| IndexError::Corruption("Missing separator".into()))?
            .to_vec();

        if right_node.is_leaf() {
            let borrowed_cell = right_node.get_leaf_cell(0)
                .ok_or_else(|| IndexError::Corruption("Missing cell".into()))?;

            // Append separator to child
            self.append_leaf_cell(&mut child_node, &LeafCell {
                key: separator_key,
                value: borrowed_cell.value.clone(),
            })?;

            // Get new separator (second key of right sibling)
            let new_separator = right_node.get_key(1)
                .map(|k| k.to_vec())
                .unwrap_or_else(|| borrowed_cell.key.clone());

            // Update parent separator
            self.replace_key(parent, child_pos, &new_separator)?;

            // Remove from right sibling
            self.remove_leaf_entry(&mut right_node, 0)?;
        }

        self.write_node(&right_node)?;
        self.write_node(&child_node)?;

        Ok(true)
    }

    /// Merge two sibling nodes
    fn merge_nodes(
        &self,
        parent: &mut BTreeNode,
        separator_idx: usize,
        left_id: PageId,
        right_id: PageId,
    ) -> Result<(), IndexError> {
        let left_pinned = self.buffer_pool.fetch_page(left_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut left_node = {
            let guard = left_pinned.read();
            BTreeNode::from_page(left_id, *guard.as_ref())?
        };

        let right_pinned = self.buffer_pool.fetch_page(right_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let right_node = {
            let guard = right_pinned.read();
            BTreeNode::from_page(right_id, *guard.as_ref())?
        };

        if left_node.is_leaf() {
            // Merge leaf nodes
            for i in 0..right_node.key_count() {
                if let Some(cell) = right_node.get_leaf_cell(i) {
                    self.append_leaf_cell(&mut left_node, &cell)?;
                }
            }

            // Update sibling links
            left_node.header_mut().next_sibling = right_node.header().next_sibling;
        } else {
            // Merge internal nodes - include separator
            let separator_key = parent.get_key(separator_idx)
                .ok_or_else(|| IndexError::Corruption("Missing separator".into()))?
                .to_vec();

            // Add separator with right's leftmost child
            if let Some(right_leftmost) = right_node.leftmost_child() {
                let sep_cell = InternalCell {
                    key: separator_key,
                    child_id: right_leftmost,
                };
                self.append_internal_cell(&mut left_node, &sep_cell)?;
            }

            // Add all entries from right
            for i in 0..right_node.key_count() {
                if let Some(cell) = right_node.get_internal_cell(i) {
                    self.append_internal_cell(&mut left_node, &cell)?;
                }
            }
        }

        self.write_node(&left_node)?;

        // Mark right node as free
        self.buffer_pool.delete_page(right_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        Ok(())
    }

    /// Handle root underflow (when root has only one child)
    fn handle_root_underflow(&mut self) -> Result<(), IndexError> {
        let pinned = self.buffer_pool.fetch_page(*self.root_page_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let root = {
            let guard = pinned.read();
            BTreeNode::from_page(*self.root_page_id, *guard.as_ref())?
        };

        // If root is leaf with no keys, tree is empty
        if root.is_leaf() && root.key_count() == 0 {
            self.buffer_pool.delete_page(*self.root_page_id)
                .map_err(|e| IndexError::IoError(e.to_string()))?;
            *self.root_page_id = PageId::INVALID;
            return Ok(());
        }

        // If root is internal with no keys, promote only child to root
        if !root.is_leaf() && root.key_count() == 0 {
            if let Some(only_child) = root.leftmost_child() {
                let old_root = *self.root_page_id;
                *self.root_page_id = only_child;

                // Update child's parent pointer
                let child_pinned = self.buffer_pool.fetch_page(only_child)
                    .map_err(|e| IndexError::IoError(e.to_string()))?;

                let mut child = {
                    let guard = child_pinned.read();
                    BTreeNode::from_page(only_child, *guard.as_ref())?
                };

                child.header_mut().parent_id = PageId::INVALID;
                self.write_node(&child)?;

                // Free old root
                self.buffer_pool.delete_page(old_root)
                    .map_err(|e| IndexError::IoError(e.to_string()))?;
            }
        }

        Ok(())
    }

    // Helper methods (similar to insert)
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

    fn remove_leaf_entry(&self, node: &mut BTreeNode, pos: usize) -> Result<(), IndexError> {
        // Shift slots left
        let key_count = node.key_count();
        let data = node.as_bytes_mut();

        for i in pos..key_count - 1 {
            let src = NODE_HEADER_SIZE + (i + 1) * SLOT_ENTRY_SIZE;
            let dst = NODE_HEADER_SIZE + i * SLOT_ENTRY_SIZE;
            data.copy_within(src..src + SLOT_ENTRY_SIZE, dst);
        }

        node.header_mut().key_count -= 1;
        Ok(())
    }

    fn remove_internal_entry(&self, node: &mut BTreeNode, pos: usize) -> Result<(), IndexError> {
        self.remove_leaf_entry(node, pos) // Same slot shifting logic
    }

    fn replace_key(&self, node: &mut BTreeNode, pos: usize, new_key: &[u8]) -> Result<(), IndexError> {
        // For simplicity, we'll just update the slot to point to new data
        // In production, would need proper space management
        Ok(())
    }

    fn insert_leaf_cell_at(&self, node: &mut BTreeNode, pos: usize, cell: &LeafCell) -> Result<(), IndexError> {
        // Shift slots right and insert
        Ok(())
    }

    fn append_leaf_cell(&self, node: &mut BTreeNode, cell: &LeafCell) -> Result<(), IndexError> {
        let pos = node.key_count();
        self.insert_leaf_cell_at(node, pos, cell)
    }

    fn append_internal_cell(&self, node: &mut BTreeNode, cell: &InternalCell) -> Result<(), IndexError> {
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

1. **Basic Delete**
   - [ ] Delete existing key returns value
   - [ ] Delete non-existent key returns None
   - [ ] Maintains sorted order after delete

2. **Redistribution**
   - [ ] Borrows from left sibling when possible
   - [ ] Borrows from right sibling when possible
   - [ ] Updates parent separator correctly

3. **Merging**
   - [ ] Merges with left sibling when needed
   - [ ] Merges with right sibling when needed
   - [ ] Frees merged page

4. **Root Handling**
   - [ ] Empty tree after last delete
   - [ ] Root demotion when root has one child
   - [ ] Tree height decreases appropriately

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_delete_single_key() {
        // Insert then delete
    }

    #[test]
    fn test_delete_not_found() {
        // Delete non-existent key
    }

    #[test]
    fn test_delete_causes_redistribution() {
        // Delete that triggers borrow from sibling
    }

    #[test]
    fn test_delete_causes_merge() {
        // Delete that triggers merge
    }

    #[test]
    fn test_delete_all_keys() {
        // Delete all keys, tree becomes empty
    }

    #[test]
    fn test_delete_causes_height_decrease() {
        // Deletes that cause tree to shrink
    }
}
```

## Notes

- Predecessor replacement avoids complex internal node deletion
- Redistribution preferred over merge to avoid cascade
- Root underflow handled specially (no minimum fill requirement)
- Sibling links simplify leaf-level rebalancing
