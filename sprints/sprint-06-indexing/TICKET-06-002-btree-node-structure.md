# TICKET-06-002: B-Tree Node Structure

## Summary
Define the B-Tree node structure for both internal and leaf nodes, including serialization format and page layout.

## Priority
**Critical** - Foundation for B-Tree operations

## Estimated Effort
**5 Story Points** (2-3 days)

## Dependencies
- TICKET-06-001 (Index Trait Definition)
- TICKET-05-001 (Page Structure)

## Description

B-Trees are the primary index structure in ECSdb, providing O(log n) lookups, inserts, and deletes. This ticket defines the node structure for both internal (branch) nodes and leaf nodes.

### B-Tree Properties

| Property | Value | Rationale |
|----------|-------|-----------|
| Order (m) | Dynamic | Based on key/value sizes |
| Page Size | 16KB | Matches buffer pool pages |
| Min Fill | 50% | Standard B-Tree property |
| Max Key Size | 2KB | Practical limit |
| Max Value Size | 8KB | For inline values |

### Node Types

**Internal Node**: Contains keys and child pointers
```
[key0] -> child0 | [key1] -> child1 | ... | [keyN] -> childN | -> childN+1
```

**Leaf Node**: Contains keys and values
```
[key0, val0] | [key1, val1] | ... | [keyN, valN] | -> next_leaf
```

### Page Layout

```
+------------------------------------------+
| Node Header (32 bytes)                    |
+------------------------------------------+
| Key/Pointer Array (variable)              |
+------------------------------------------+
| Free Space                                |
+------------------------------------------+
| Key/Value Data (grows from bottom)        |
+------------------------------------------+
```

## Technical Specification

### File Location
`ecsdb-index/src/btree/node.rs`

### Data Structures

```rust
use std::mem;
use crate::page::{PageId, PAGE_SIZE};
use crate::traits::{IndexKey, IndexValue, IndexError};

/// B-Tree node header size
pub const NODE_HEADER_SIZE: usize = 32;

/// Minimum order for B-Tree (minimum children for internal nodes)
pub const MIN_ORDER: usize = 4;

/// Maximum key size (2KB)
pub const MAX_KEY_SIZE: usize = 2 * 1024;

/// Maximum value size for inline storage (8KB)
pub const MAX_INLINE_VALUE_SIZE: usize = 8 * 1024;

/// Slot entry size in node
pub const SLOT_ENTRY_SIZE: usize = 8; // offset (4) + length (2) + flags (2)

/// Node type identifier
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum NodeType {
    /// Internal node with keys and child pointers
    Internal = 1,
    /// Leaf node with keys and values
    Leaf = 2,
}

impl NodeType {
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(NodeType::Internal),
            2 => Some(NodeType::Leaf),
            _ => None,
        }
    }
}

/// Flags for node entries
#[derive(Debug, Clone, Copy, Default)]
pub struct EntryFlags(u16);

impl EntryFlags {
    pub const NONE: EntryFlags = EntryFlags(0);
    /// Key is prefix-compressed
    pub const KEY_COMPRESSED: u16 = 0b0000_0001;
    /// Value is stored in overflow page
    pub const VALUE_OVERFLOW: u16 = 0b0000_0010;
    /// Entry is deleted (tombstone)
    pub const DELETED: u16 = 0b0000_0100;

    pub fn has(&self, flag: u16) -> bool {
        (self.0 & flag) != 0
    }

    pub fn set(&mut self, flag: u16) {
        self.0 |= flag;
    }

    pub fn clear(&mut self, flag: u16) {
        self.0 &= !flag;
    }
}

/// Node header stored at the beginning of each B-Tree page
#[derive(Debug, Clone)]
pub struct NodeHeader {
    /// Type of node (internal or leaf)
    pub node_type: NodeType,
    /// Flags for the node
    pub flags: u8,
    /// Number of keys in this node
    pub key_count: u16,
    /// Parent page ID (0 for root)
    pub parent_id: PageId,
    /// Previous sibling (for leaves)
    pub prev_sibling: PageId,
    /// Next sibling (for leaves)
    pub next_sibling: PageId,
    /// Free space offset (end of slot array)
    pub free_offset: u16,
    /// Data offset (start of key/value data)
    pub data_offset: u16,
    /// Level in tree (0 = leaf)
    pub level: u16,
}

impl NodeHeader {
    pub fn new_leaf() -> Self {
        Self {
            node_type: NodeType::Leaf,
            flags: 0,
            key_count: 0,
            parent_id: PageId::INVALID,
            prev_sibling: PageId::INVALID,
            next_sibling: PageId::INVALID,
            free_offset: NODE_HEADER_SIZE as u16,
            data_offset: PAGE_SIZE as u16,
            level: 0,
        }
    }

    pub fn new_internal(level: u16) -> Self {
        Self {
            node_type: NodeType::Internal,
            flags: 0,
            key_count: 0,
            parent_id: PageId::INVALID,
            prev_sibling: PageId::INVALID,
            next_sibling: PageId::INVALID,
            free_offset: NODE_HEADER_SIZE as u16,
            data_offset: PAGE_SIZE as u16,
            level,
        }
    }

    pub fn serialize(&self, buf: &mut [u8]) {
        buf[0] = self.node_type as u8;
        buf[1] = self.flags;
        buf[2..4].copy_from_slice(&self.key_count.to_le_bytes());
        buf[4..12].copy_from_slice(&self.parent_id.0.to_le_bytes());
        buf[12..20].copy_from_slice(&self.prev_sibling.0.to_le_bytes());
        buf[20..28].copy_from_slice(&self.next_sibling.0.to_le_bytes());
        buf[28..30].copy_from_slice(&self.free_offset.to_le_bytes());
        buf[30..32].copy_from_slice(&self.data_offset.to_le_bytes());
    }

    pub fn deserialize(buf: &[u8]) -> Result<Self, IndexError> {
        if buf.len() < NODE_HEADER_SIZE {
            return Err(IndexError::Corruption("Header too small".into()));
        }

        let node_type = NodeType::from_u8(buf[0])
            .ok_or_else(|| IndexError::Corruption("Invalid node type".into()))?;

        Ok(Self {
            node_type,
            flags: buf[1],
            key_count: u16::from_le_bytes(buf[2..4].try_into().unwrap()),
            parent_id: PageId(u64::from_le_bytes(buf[4..12].try_into().unwrap())),
            prev_sibling: PageId(u64::from_le_bytes(buf[12..20].try_into().unwrap())),
            next_sibling: PageId(u64::from_le_bytes(buf[20..28].try_into().unwrap())),
            free_offset: u16::from_le_bytes(buf[28..30].try_into().unwrap()),
            data_offset: u16::from_le_bytes(buf[30..32].try_into().unwrap()),
            level: 0, // Computed from tree traversal
        })
    }

    pub fn free_space(&self) -> usize {
        (self.data_offset as usize).saturating_sub(self.free_offset as usize)
    }

    pub fn is_leaf(&self) -> bool {
        self.node_type == NodeType::Leaf
    }
}

/// Slot entry in the node's slot array
#[derive(Debug, Clone, Copy)]
pub struct SlotEntry {
    /// Offset to key/value data from page start
    pub offset: u32,
    /// Length of key
    pub key_len: u16,
    /// Flags for this entry
    pub flags: EntryFlags,
}

impl SlotEntry {
    pub fn new(offset: u32, key_len: u16) -> Self {
        Self {
            offset,
            key_len,
            flags: EntryFlags::NONE,
        }
    }

    pub fn serialize(&self) -> [u8; SLOT_ENTRY_SIZE] {
        let mut buf = [0u8; SLOT_ENTRY_SIZE];
        buf[0..4].copy_from_slice(&self.offset.to_le_bytes());
        buf[4..6].copy_from_slice(&self.key_len.to_le_bytes());
        buf[6..8].copy_from_slice(&self.flags.0.to_le_bytes());
        buf
    }

    pub fn deserialize(buf: &[u8]) -> Self {
        Self {
            offset: u32::from_le_bytes(buf[0..4].try_into().unwrap()),
            key_len: u16::from_le_bytes(buf[4..6].try_into().unwrap()),
            flags: EntryFlags(u16::from_le_bytes(buf[6..8].try_into().unwrap())),
        }
    }
}

/// Internal node cell (for internal/branch nodes)
#[derive(Debug, Clone)]
pub struct InternalCell {
    /// The separator key
    pub key: Vec<u8>,
    /// Page ID of right child (left child is implicit)
    pub child_id: PageId,
}

impl InternalCell {
    pub fn serialized_size(&self) -> usize {
        self.key.len() + 8 // key + child_id
    }

    pub fn serialize(&self, buf: &mut [u8]) {
        let key_len = self.key.len();
        buf[0..key_len].copy_from_slice(&self.key);
        buf[key_len..key_len + 8].copy_from_slice(&self.child_id.0.to_le_bytes());
    }

    pub fn deserialize(buf: &[u8], key_len: usize) -> Self {
        Self {
            key: buf[0..key_len].to_vec(),
            child_id: PageId(u64::from_le_bytes(buf[key_len..key_len + 8].try_into().unwrap())),
        }
    }
}

/// Leaf node cell
#[derive(Debug, Clone)]
pub struct LeafCell {
    /// The key
    pub key: Vec<u8>,
    /// The value (inline or overflow pointer)
    pub value: LeafValue,
}

/// Value stored in a leaf cell
#[derive(Debug, Clone)]
pub enum LeafValue {
    /// Inline value stored directly
    Inline(Vec<u8>),
    /// Overflow pointer to external storage
    Overflow {
        /// First overflow page
        page_id: PageId,
        /// Total value length
        total_len: u32,
    },
}

impl LeafCell {
    pub fn inline(key: Vec<u8>, value: Vec<u8>) -> Self {
        Self {
            key,
            value: LeafValue::Inline(value),
        }
    }

    pub fn serialized_size(&self) -> usize {
        let value_size = match &self.value {
            LeafValue::Inline(v) => 4 + v.len(), // length prefix + data
            LeafValue::Overflow { .. } => 12, // page_id + total_len
        };
        self.key.len() + value_size
    }

    pub fn serialize(&self, buf: &mut [u8]) {
        let key_len = self.key.len();
        buf[0..key_len].copy_from_slice(&self.key);

        match &self.value {
            LeafValue::Inline(v) => {
                let val_len = v.len() as u32;
                buf[key_len..key_len + 4].copy_from_slice(&val_len.to_le_bytes());
                buf[key_len + 4..key_len + 4 + v.len()].copy_from_slice(v);
            }
            LeafValue::Overflow { page_id, total_len } => {
                buf[key_len..key_len + 8].copy_from_slice(&page_id.0.to_le_bytes());
                buf[key_len + 8..key_len + 12].copy_from_slice(&total_len.to_le_bytes());
            }
        }
    }
}

/// A B-Tree node (wraps a page)
pub struct BTreeNode {
    /// The page ID of this node
    pub page_id: PageId,
    /// Page data
    data: Box<[u8; PAGE_SIZE]>,
    /// Cached header
    header: NodeHeader,
}

impl BTreeNode {
    /// Create a new leaf node
    pub fn new_leaf(page_id: PageId) -> Self {
        let mut data = Box::new([0u8; PAGE_SIZE]);
        let header = NodeHeader::new_leaf();
        header.serialize(&mut data[..]);

        Self { page_id, data, header }
    }

    /// Create a new internal node
    pub fn new_internal(page_id: PageId, level: u16) -> Self {
        let mut data = Box::new([0u8; PAGE_SIZE]);
        let header = NodeHeader::new_internal(level);
        header.serialize(&mut data[..]);

        Self { page_id, data, header }
    }

    /// Load a node from page data
    pub fn from_page(page_id: PageId, data: [u8; PAGE_SIZE]) -> Result<Self, IndexError> {
        let header = NodeHeader::deserialize(&data)?;
        Ok(Self {
            page_id,
            data: Box::new(data),
            header,
        })
    }

    /// Get the page data
    pub fn as_bytes(&self) -> &[u8; PAGE_SIZE] {
        &self.data
    }

    /// Get mutable page data
    pub fn as_bytes_mut(&mut self) -> &mut [u8; PAGE_SIZE] {
        &mut self.data
    }

    /// Get the header
    pub fn header(&self) -> &NodeHeader {
        &self.header
    }

    /// Get mutable header
    pub fn header_mut(&mut self) -> &mut NodeHeader {
        &mut self.header
    }

    /// Write header back to page
    pub fn sync_header(&mut self) {
        self.header.serialize(&mut self.data[..]);
    }

    /// Get number of keys
    pub fn key_count(&self) -> usize {
        self.header.key_count as usize
    }

    /// Check if node is a leaf
    pub fn is_leaf(&self) -> bool {
        self.header.is_leaf()
    }

    /// Get available space for new entries
    pub fn free_space(&self) -> usize {
        self.header.free_space()
    }

    /// Get a slot entry
    pub fn get_slot(&self, index: usize) -> Option<SlotEntry> {
        if index >= self.key_count() {
            return None;
        }

        let slot_offset = NODE_HEADER_SIZE + index * SLOT_ENTRY_SIZE;
        Some(SlotEntry::deserialize(&self.data[slot_offset..]))
    }

    /// Set a slot entry
    fn set_slot(&mut self, index: usize, slot: SlotEntry) {
        let slot_offset = NODE_HEADER_SIZE + index * SLOT_ENTRY_SIZE;
        self.data[slot_offset..slot_offset + SLOT_ENTRY_SIZE]
            .copy_from_slice(&slot.serialize());
    }

    /// Get a key at the given index
    pub fn get_key(&self, index: usize) -> Option<&[u8]> {
        let slot = self.get_slot(index)?;
        let start = slot.offset as usize;
        let end = start + slot.key_len as usize;

        if end > PAGE_SIZE {
            return None;
        }

        Some(&self.data[start..end])
    }

    /// Get a key-value pair at the given index (for leaf nodes)
    pub fn get_leaf_cell(&self, index: usize) -> Option<LeafCell> {
        if !self.is_leaf() {
            return None;
        }

        let slot = self.get_slot(index)?;
        let key_start = slot.offset as usize;
        let key_end = key_start + slot.key_len as usize;

        let key = self.data[key_start..key_end].to_vec();

        // Read value
        let value = if slot.flags.has(EntryFlags::VALUE_OVERFLOW) {
            let page_id = PageId(u64::from_le_bytes(
                self.data[key_end..key_end + 8].try_into().unwrap()
            ));
            let total_len = u32::from_le_bytes(
                self.data[key_end + 8..key_end + 12].try_into().unwrap()
            );
            LeafValue::Overflow { page_id, total_len }
        } else {
            let val_len = u32::from_le_bytes(
                self.data[key_end..key_end + 4].try_into().unwrap()
            ) as usize;
            LeafValue::Inline(self.data[key_end + 4..key_end + 4 + val_len].to_vec())
        };

        Some(LeafCell { key, value })
    }

    /// Get an internal cell at the given index
    pub fn get_internal_cell(&self, index: usize) -> Option<InternalCell> {
        if self.is_leaf() {
            return None;
        }

        let slot = self.get_slot(index)?;
        Some(InternalCell::deserialize(
            &self.data[slot.offset as usize..],
            slot.key_len as usize,
        ))
    }

    /// Binary search for a key, returns (found, index)
    /// If found: index is the position of the key
    /// If not found: index is where the key should be inserted
    pub fn search_key(&self, key: &[u8]) -> (bool, usize) {
        let count = self.key_count();
        if count == 0 {
            return (false, 0);
        }

        let mut left = 0;
        let mut right = count;

        while left < right {
            let mid = left + (right - left) / 2;
            let mid_key = self.get_key(mid).unwrap();

            match key.cmp(mid_key) {
                std::cmp::Ordering::Equal => return (true, mid),
                std::cmp::Ordering::Less => right = mid,
                std::cmp::Ordering::Greater => left = mid + 1,
            }
        }

        (false, left)
    }

    /// Get leftmost child pointer (for internal nodes)
    pub fn leftmost_child(&self) -> Option<PageId> {
        if self.is_leaf() || self.key_count() == 0 {
            return None;
        }

        // Leftmost child is stored after the header in internal nodes
        let offset = NODE_HEADER_SIZE + self.key_count() * SLOT_ENTRY_SIZE;
        Some(PageId(u64::from_le_bytes(
            self.data[offset..offset + 8].try_into().unwrap()
        )))
    }

    /// Check if node needs splitting
    pub fn needs_split(&self, new_entry_size: usize) -> bool {
        let required = new_entry_size + SLOT_ENTRY_SIZE;
        self.free_space() < required
    }

    /// Check if node can merge with sibling
    pub fn can_merge_with(&self, sibling: &BTreeNode) -> bool {
        let my_used = self.header.free_offset as usize - NODE_HEADER_SIZE +
                      (PAGE_SIZE - self.header.data_offset as usize);
        let sibling_used = sibling.header.free_offset as usize - NODE_HEADER_SIZE +
                          (PAGE_SIZE - sibling.header.data_offset as usize);

        let available = PAGE_SIZE - NODE_HEADER_SIZE - SLOT_ENTRY_SIZE; // Leave room for one slot
        my_used + sibling_used < available
    }

    /// Get minimum fill threshold
    pub fn min_keys(&self, is_root: bool) -> usize {
        if is_root {
            if self.is_leaf() { 1 } else { 1 }
        } else {
            // Approximately 50% fill
            let max_keys = (PAGE_SIZE - NODE_HEADER_SIZE) / (SLOT_ENTRY_SIZE + 16); // Rough estimate
            max_keys / 2
        }
    }
}

/// Iterator over keys in a node
pub struct NodeKeyIterator<'a> {
    node: &'a BTreeNode,
    index: usize,
}

impl<'a> Iterator for NodeKeyIterator<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.node.key_count() {
            return None;
        }

        let key = self.node.get_key(self.index)?;
        self.index += 1;
        Some(key)
    }
}

impl BTreeNode {
    pub fn keys(&self) -> NodeKeyIterator<'_> {
        NodeKeyIterator { node: self, index: 0 }
    }
}
```

## Acceptance Criteria

1. **NodeHeader**
   - [ ] Supports leaf and internal node types
   - [ ] Serialization fits in 32 bytes
   - [ ] Parent/sibling links for tree maintenance
   - [ ] Free space tracking

2. **SlotEntry**
   - [ ] Fixed 8-byte slot entries
   - [ ] Offset, length, and flags
   - [ ] Proper serialization

3. **Cell Types**
   - [ ] InternalCell for branch nodes
   - [ ] LeafCell for leaf nodes
   - [ ] Overflow value support

4. **BTreeNode**
   - [ ] Binary search for keys
   - [ ] Key/value access methods
   - [ ] Split/merge decision helpers
   - [ ] Proper page layout

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_node_header_serialization() {
        let header = NodeHeader::new_leaf();
        let mut buf = [0u8; NODE_HEADER_SIZE];
        header.serialize(&mut buf);

        let restored = NodeHeader::deserialize(&buf).unwrap();
        assert_eq!(restored.node_type, NodeType::Leaf);
        assert_eq!(restored.key_count, 0);
    }

    #[test]
    fn test_slot_entry() {
        let slot = SlotEntry::new(1000, 50);
        let bytes = slot.serialize();
        let restored = SlotEntry::deserialize(&bytes);

        assert_eq!(restored.offset, 1000);
        assert_eq!(restored.key_len, 50);
    }

    #[test]
    fn test_new_leaf_node() {
        let node = BTreeNode::new_leaf(PageId(1));

        assert!(node.is_leaf());
        assert_eq!(node.key_count(), 0);
        assert!(node.free_space() > PAGE_SIZE / 2);
    }

    #[test]
    fn test_new_internal_node() {
        let node = BTreeNode::new_internal(PageId(1), 1);

        assert!(!node.is_leaf());
        assert_eq!(node.header().level, 1);
    }

    #[test]
    fn test_binary_search_empty() {
        let node = BTreeNode::new_leaf(PageId(1));
        let (found, index) = node.search_key(b"key");

        assert!(!found);
        assert_eq!(index, 0);
    }

    #[test]
    fn test_internal_cell_serialization() {
        let cell = InternalCell {
            key: b"test_key".to_vec(),
            child_id: PageId(42),
        };

        let size = cell.serialized_size();
        let mut buf = vec![0u8; size];
        cell.serialize(&mut buf);

        let restored = InternalCell::deserialize(&buf, 8);
        assert_eq!(restored.key, b"test_key");
        assert_eq!(restored.child_id, PageId(42));
    }

    #[test]
    fn test_leaf_cell_inline() {
        let cell = LeafCell::inline(b"key".to_vec(), b"value".to_vec());

        assert_eq!(cell.key, b"key");
        match &cell.value {
            LeafValue::Inline(v) => assert_eq!(v, b"value"),
            _ => panic!("Expected inline value"),
        }
    }

    #[test]
    fn test_can_merge() {
        let node1 = BTreeNode::new_leaf(PageId(1));
        let node2 = BTreeNode::new_leaf(PageId(2));

        // Two empty nodes should be mergeable
        assert!(node1.can_merge_with(&node2));
    }
}
```

## Notes

- Page layout uses slotted page design from Sprint 05
- Keys are stored in sorted order for binary search
- Internal nodes store n keys and n+1 child pointers
- Overflow support for large values prevents page overflow
- Sibling links enable efficient range scans on leaves
