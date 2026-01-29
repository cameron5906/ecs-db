//! B-Tree node structure implementation.
//!
//! This module defines the B-Tree node structure for both internal and leaf nodes,
//! including serialization format and page layout.
//!
//! # Node Layout
//!
//! Each node is stored in a single 16KB page with the following layout:
//!
//! ```text
//! +------------------------------------------+
//! | Node Header (32 bytes)                   |
//! +------------------------------------------+
//! | Slot Array (variable, grows down)        |
//! +------------------------------------------+
//! | Free Space                               |
//! +------------------------------------------+
//! | Key/Value Data (grows up from bottom)    |
//! +------------------------------------------+
//! ```
//!
//! # Implementation: TICKET-06-002

use std::cmp::Ordering;
use std::fmt;

use ecsdb_storage::page::{PageId, PAGE_SIZE};

use crate::IndexError;

/// B-Tree node header size in bytes.
pub const NODE_HEADER_SIZE: usize = 32;

/// Minimum order for B-Tree (minimum children for internal nodes).
pub const MIN_ORDER: usize = 4;

/// Maximum key size (2KB).
pub const MAX_KEY_SIZE: usize = 2 * 1024;

/// Maximum value size for inline storage (8KB).
pub const MAX_INLINE_VALUE_SIZE: usize = 8 * 1024;

/// Slot entry size in bytes: offset (4) + key_len (2) + flags (2).
pub const SLOT_ENTRY_SIZE: usize = 8;

// =============================================================================
// NodeType
// =============================================================================

/// Type of B-Tree node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum NodeType {
    /// Internal node with keys and child pointers.
    Internal = 1,
    /// Leaf node with keys and values.
    Leaf = 2,
}

impl NodeType {
    /// Create from u8 value.
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(NodeType::Internal),
            2 => Some(NodeType::Leaf),
            _ => None,
        }
    }
}

impl fmt::Display for NodeType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NodeType::Internal => write!(f, "Internal"),
            NodeType::Leaf => write!(f, "Leaf"),
        }
    }
}

// =============================================================================
// EntryFlags
// =============================================================================

/// Flags for node entries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EntryFlags(pub u16);

impl EntryFlags {
    /// No flags set.
    pub const NONE: EntryFlags = EntryFlags(0);

    /// Key is prefix-compressed.
    pub const KEY_COMPRESSED: u16 = 0b0000_0001;
    /// Value is stored in overflow page.
    pub const VALUE_OVERFLOW: u16 = 0b0000_0010;
    /// Entry is deleted (tombstone).
    pub const DELETED: u16 = 0b0000_0100;

    /// Check if a flag is set.
    #[inline]
    pub fn has(&self, flag: u16) -> bool {
        (self.0 & flag) != 0
    }

    /// Set a flag.
    #[inline]
    pub fn set(&mut self, flag: u16) {
        self.0 |= flag;
    }

    /// Clear a flag.
    #[inline]
    pub fn clear(&mut self, flag: u16) {
        self.0 &= !flag;
    }

    /// Create from raw u16 value.
    #[inline]
    pub fn from_u16(value: u16) -> Self {
        Self(value)
    }
}

// =============================================================================
// NodeHeader
// =============================================================================

/// Node header stored at the beginning of each B-Tree page.
///
/// The header is 32 bytes and contains:
/// - Node type and flags (2 bytes)
/// - Key count (2 bytes)
/// - Parent page ID (8 bytes)
/// - Previous sibling (8 bytes)
/// - Next sibling (8 bytes)
/// - Free offset and data offset (4 bytes)
#[derive(Debug, Clone)]
pub struct NodeHeader {
    /// Type of node (internal or leaf).
    pub node_type: NodeType,
    /// Flags for the node.
    pub flags: u8,
    /// Number of keys in this node.
    pub key_count: u16,
    /// Parent page ID (null for root).
    pub parent_id: PageId,
    /// Previous sibling (for leaves, used in range scans).
    pub prev_sibling: PageId,
    /// Next sibling (for leaves, used in range scans).
    pub next_sibling: PageId,
    /// Offset to end of slot array (start of free space).
    pub free_offset: u16,
    /// Offset to start of key/value data (end of free space).
    pub data_offset: u16,
    /// Level in tree (0 = leaf).
    pub level: u16,
}

impl NodeHeader {
    /// Create a new leaf node header.
    pub fn new_leaf() -> Self {
        Self {
            node_type: NodeType::Leaf,
            flags: 0,
            key_count: 0,
            parent_id: PageId::null(),
            prev_sibling: PageId::null(),
            next_sibling: PageId::null(),
            free_offset: NODE_HEADER_SIZE as u16,
            data_offset: PAGE_SIZE as u16,
            level: 0,
        }
    }

    /// Create a new internal node header.
    pub fn new_internal(level: u16) -> Self {
        Self {
            node_type: NodeType::Internal,
            flags: 0,
            key_count: 0,
            parent_id: PageId::null(),
            prev_sibling: PageId::null(),
            next_sibling: PageId::null(),
            free_offset: NODE_HEADER_SIZE as u16,
            data_offset: PAGE_SIZE as u16,
            level,
        }
    }

    /// Serialize the header to a byte buffer.
    ///
    /// # Panics
    ///
    /// Panics if buf is smaller than NODE_HEADER_SIZE.
    pub fn serialize(&self, buf: &mut [u8]) {
        debug_assert!(buf.len() >= NODE_HEADER_SIZE);

        buf[0] = self.node_type as u8;
        buf[1] = self.flags;
        buf[2..4].copy_from_slice(&self.key_count.to_le_bytes());
        buf[4..12].copy_from_slice(&self.parent_id.as_u64().to_le_bytes());
        buf[12..20].copy_from_slice(&self.prev_sibling.as_u64().to_le_bytes());
        buf[20..28].copy_from_slice(&self.next_sibling.as_u64().to_le_bytes());
        buf[28..30].copy_from_slice(&self.free_offset.to_le_bytes());
        buf[30..32].copy_from_slice(&self.data_offset.to_le_bytes());
    }

    /// Deserialize a header from a byte buffer.
    pub fn deserialize(buf: &[u8]) -> Result<Self, IndexError> {
        if buf.len() < NODE_HEADER_SIZE {
            return Err(IndexError::Corruption(
                "Header too small".into(),
            ));
        }

        let node_type = NodeType::from_u8(buf[0])
            .ok_or_else(|| IndexError::Corruption("Invalid node type".into()))?;

        Ok(Self {
            node_type,
            flags: buf[1],
            key_count: u16::from_le_bytes(buf[2..4].try_into().unwrap()),
            parent_id: PageId::from_u64(u64::from_le_bytes(buf[4..12].try_into().unwrap())),
            prev_sibling: PageId::from_u64(u64::from_le_bytes(buf[12..20].try_into().unwrap())),
            next_sibling: PageId::from_u64(u64::from_le_bytes(buf[20..28].try_into().unwrap())),
            free_offset: u16::from_le_bytes(buf[28..30].try_into().unwrap()),
            data_offset: u16::from_le_bytes(buf[30..32].try_into().unwrap()),
            level: 0, // Computed from tree traversal or set explicitly
        })
    }

    /// Get available free space in the node.
    #[inline]
    pub fn free_space(&self) -> usize {
        (self.data_offset as usize).saturating_sub(self.free_offset as usize)
    }

    /// Check if this is a leaf node.
    #[inline]
    pub fn is_leaf(&self) -> bool {
        self.node_type == NodeType::Leaf
    }

    /// Check if this is an internal node.
    #[inline]
    pub fn is_internal(&self) -> bool {
        self.node_type == NodeType::Internal
    }
}

impl Default for NodeHeader {
    fn default() -> Self {
        Self::new_leaf()
    }
}

// =============================================================================
// SlotEntry
// =============================================================================

/// Slot entry in the node's slot array.
///
/// Each slot entry is 8 bytes and points to a key/value pair in the data area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotEntry {
    /// Offset to key/value data from page start.
    pub offset: u32,
    /// Length of key in bytes.
    pub key_len: u16,
    /// Flags for this entry.
    pub flags: EntryFlags,
}

impl SlotEntry {
    /// Create a new slot entry.
    pub fn new(offset: u32, key_len: u16) -> Self {
        Self {
            offset,
            key_len,
            flags: EntryFlags::NONE,
        }
    }

    /// Create a slot entry with flags.
    pub fn with_flags(offset: u32, key_len: u16, flags: EntryFlags) -> Self {
        Self { offset, key_len, flags }
    }

    /// Serialize to a fixed-size byte array.
    pub fn serialize(&self) -> [u8; SLOT_ENTRY_SIZE] {
        let mut buf = [0u8; SLOT_ENTRY_SIZE];
        buf[0..4].copy_from_slice(&self.offset.to_le_bytes());
        buf[4..6].copy_from_slice(&self.key_len.to_le_bytes());
        buf[6..8].copy_from_slice(&self.flags.0.to_le_bytes());
        buf
    }

    /// Deserialize from bytes.
    pub fn deserialize(buf: &[u8]) -> Self {
        debug_assert!(buf.len() >= SLOT_ENTRY_SIZE);

        Self {
            offset: u32::from_le_bytes(buf[0..4].try_into().unwrap()),
            key_len: u16::from_le_bytes(buf[4..6].try_into().unwrap()),
            flags: EntryFlags(u16::from_le_bytes(buf[6..8].try_into().unwrap())),
        }
    }

    /// Check if this entry is marked as deleted.
    #[inline]
    pub fn is_deleted(&self) -> bool {
        self.flags.has(EntryFlags::DELETED)
    }

    /// Check if value is in overflow page.
    #[inline]
    pub fn is_overflow(&self) -> bool {
        self.flags.has(EntryFlags::VALUE_OVERFLOW)
    }
}

// =============================================================================
// InternalCell
// =============================================================================

/// Cell in an internal (branch) node.
///
/// Contains a separator key and a child page pointer.
/// The child is the subtree containing keys >= this key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternalCell {
    /// The separator key.
    pub key: Vec<u8>,
    /// Page ID of child subtree (keys >= this key).
    pub child_id: PageId,
}

impl InternalCell {
    /// Create a new internal cell.
    pub fn new(key: Vec<u8>, child_id: PageId) -> Self {
        Self { key, child_id }
    }

    /// Get the serialized size of this cell.
    #[inline]
    pub fn serialized_size(&self) -> usize {
        self.key.len() + 8 // key + child_id (u64)
    }

    /// Serialize to a byte buffer.
    ///
    /// Layout: [key bytes...][child_id as u64]
    pub fn serialize(&self, buf: &mut [u8]) {
        let key_len = self.key.len();
        buf[0..key_len].copy_from_slice(&self.key);
        buf[key_len..key_len + 8].copy_from_slice(&self.child_id.as_u64().to_le_bytes());
    }

    /// Deserialize from bytes.
    pub fn deserialize(buf: &[u8], key_len: usize) -> Self {
        Self {
            key: buf[0..key_len].to_vec(),
            child_id: PageId::from_u64(u64::from_le_bytes(
                buf[key_len..key_len + 8].try_into().unwrap(),
            )),
        }
    }
}

// =============================================================================
// LeafValue
// =============================================================================

/// Value stored in a leaf cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeafValue {
    /// Inline value stored directly in the page.
    Inline(Vec<u8>),
    /// Overflow pointer to external storage for large values.
    Overflow {
        /// First overflow page.
        page_id: PageId,
        /// Total value length.
        total_len: u32,
    },
}

impl LeafValue {
    /// Create an inline value.
    pub fn inline(data: Vec<u8>) -> Self {
        LeafValue::Inline(data)
    }

    /// Create an overflow value.
    pub fn overflow(page_id: PageId, total_len: u32) -> Self {
        LeafValue::Overflow { page_id, total_len }
    }

    /// Check if this is an inline value.
    #[inline]
    pub fn is_inline(&self) -> bool {
        matches!(self, LeafValue::Inline(_))
    }

    /// Check if this is an overflow value.
    #[inline]
    pub fn is_overflow(&self) -> bool {
        matches!(self, LeafValue::Overflow { .. })
    }

    /// Get the inline value bytes if this is an inline value.
    pub fn as_inline(&self) -> Option<&[u8]> {
        match self {
            LeafValue::Inline(data) => Some(data),
            LeafValue::Overflow { .. } => None,
        }
    }

    /// Get the serialized size of this value.
    pub fn serialized_size(&self) -> usize {
        match self {
            LeafValue::Inline(data) => 4 + data.len(), // length prefix + data
            LeafValue::Overflow { .. } => 12,          // page_id (8) + total_len (4)
        }
    }
}

// =============================================================================
// LeafCell
// =============================================================================

/// Cell in a leaf node.
///
/// Contains a key and its associated value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeafCell {
    /// The key.
    pub key: Vec<u8>,
    /// The value (inline or overflow pointer).
    pub value: LeafValue,
}

impl LeafCell {
    /// Create a leaf cell with an inline value.
    pub fn inline(key: Vec<u8>, value: Vec<u8>) -> Self {
        Self {
            key,
            value: LeafValue::Inline(value),
        }
    }

    /// Create a leaf cell with an overflow value.
    pub fn overflow(key: Vec<u8>, page_id: PageId, total_len: u32) -> Self {
        Self {
            key,
            value: LeafValue::Overflow { page_id, total_len },
        }
    }

    /// Get the serialized size of this cell.
    pub fn serialized_size(&self) -> usize {
        self.key.len() + self.value.serialized_size()
    }

    /// Serialize to a byte buffer.
    ///
    /// Layout for inline: [key bytes...][value_len: u32][value bytes...]
    /// Layout for overflow: [key bytes...][page_id: u64][total_len: u32]
    pub fn serialize(&self, buf: &mut [u8]) {
        let key_len = self.key.len();
        buf[0..key_len].copy_from_slice(&self.key);

        match &self.value {
            LeafValue::Inline(data) => {
                let val_len = data.len() as u32;
                buf[key_len..key_len + 4].copy_from_slice(&val_len.to_le_bytes());
                buf[key_len + 4..key_len + 4 + data.len()].copy_from_slice(data);
            }
            LeafValue::Overflow { page_id, total_len } => {
                buf[key_len..key_len + 8].copy_from_slice(&page_id.as_u64().to_le_bytes());
                buf[key_len + 8..key_len + 12].copy_from_slice(&total_len.to_le_bytes());
            }
        }
    }

    /// Deserialize from bytes.
    ///
    /// The `is_overflow` flag indicates whether the value is in an overflow page.
    pub fn deserialize(buf: &[u8], key_len: usize, is_overflow: bool) -> Self {
        let key = buf[0..key_len].to_vec();

        let value = if is_overflow {
            let page_id = PageId::from_u64(u64::from_le_bytes(
                buf[key_len..key_len + 8].try_into().unwrap(),
            ));
            let total_len = u32::from_le_bytes(buf[key_len + 8..key_len + 12].try_into().unwrap());
            LeafValue::Overflow { page_id, total_len }
        } else {
            let val_len = u32::from_le_bytes(buf[key_len..key_len + 4].try_into().unwrap()) as usize;
            LeafValue::Inline(buf[key_len + 4..key_len + 4 + val_len].to_vec())
        };

        Self { key, value }
    }
}

// =============================================================================
// BTreeNode
// =============================================================================

/// A B-Tree node wrapping a page.
///
/// The node provides methods for:
/// - Key lookup via binary search
/// - Reading keys and cells
/// - Split/merge decision helpers
/// - Iteration over keys
pub struct BTreeNode {
    /// The page ID of this node.
    pub page_id: PageId,
    /// Page data (16KB).
    data: Box<[u8; PAGE_SIZE]>,
    /// Cached header.
    header: NodeHeader,
}

impl BTreeNode {
    /// Create a new leaf node.
    pub fn new_leaf(page_id: PageId) -> Self {
        let mut data = Box::new([0u8; PAGE_SIZE]);
        let header = NodeHeader::new_leaf();
        header.serialize(&mut data[..]);

        Self { page_id, data, header }
    }

    /// Create a new internal node.
    pub fn new_internal(page_id: PageId, level: u16) -> Self {
        let mut data = Box::new([0u8; PAGE_SIZE]);
        let header = NodeHeader::new_internal(level);
        header.serialize(&mut data[..]);

        Self { page_id, data, header }
    }

    /// Load a node from page data.
    pub fn from_page(page_id: PageId, data: [u8; PAGE_SIZE]) -> Result<Self, IndexError> {
        let header = NodeHeader::deserialize(&data)?;
        Ok(Self {
            page_id,
            data: Box::new(data),
            header,
        })
    }

    /// Get the raw page data.
    #[inline]
    pub fn as_bytes(&self) -> &[u8; PAGE_SIZE] {
        &self.data
    }

    /// Get mutable page data.
    #[inline]
    pub fn as_bytes_mut(&mut self) -> &mut [u8; PAGE_SIZE] {
        &mut self.data
    }

    /// Get the header.
    #[inline]
    pub fn header(&self) -> &NodeHeader {
        &self.header
    }

    /// Get mutable header reference.
    #[inline]
    pub fn header_mut(&mut self) -> &mut NodeHeader {
        &mut self.header
    }

    /// Write the cached header back to page data.
    pub fn sync_header(&mut self) {
        self.header.serialize(&mut self.data[..]);
    }

    /// Get the number of keys in this node.
    #[inline]
    pub fn key_count(&self) -> usize {
        self.header.key_count as usize
    }

    /// Check if this is a leaf node.
    #[inline]
    pub fn is_leaf(&self) -> bool {
        self.header.is_leaf()
    }

    /// Check if this is an internal node.
    #[inline]
    pub fn is_internal(&self) -> bool {
        self.header.is_internal()
    }

    /// Get available free space for new entries.
    #[inline]
    pub fn free_space(&self) -> usize {
        self.header.free_space()
    }

    /// Get a slot entry at the given index.
    pub fn get_slot(&self, index: usize) -> Option<SlotEntry> {
        if index >= self.key_count() {
            return None;
        }

        let slot_offset = NODE_HEADER_SIZE + index * SLOT_ENTRY_SIZE;
        Some(SlotEntry::deserialize(&self.data[slot_offset..]))
    }

    /// Set a slot entry at the given index.
    fn set_slot(&mut self, index: usize, slot: SlotEntry) {
        let slot_offset = NODE_HEADER_SIZE + index * SLOT_ENTRY_SIZE;
        self.data[slot_offset..slot_offset + SLOT_ENTRY_SIZE].copy_from_slice(&slot.serialize());
    }

    /// Get a key at the given index.
    pub fn get_key(&self, index: usize) -> Option<&[u8]> {
        let slot = self.get_slot(index)?;
        let start = slot.offset as usize;
        let end = start + slot.key_len as usize;

        if end > PAGE_SIZE {
            return None;
        }

        Some(&self.data[start..end])
    }

    /// Get a leaf cell at the given index.
    ///
    /// Returns None if this is not a leaf node or index is out of bounds.
    pub fn get_leaf_cell(&self, index: usize) -> Option<LeafCell> {
        if !self.is_leaf() {
            return None;
        }

        let slot = self.get_slot(index)?;
        let key_start = slot.offset as usize;
        let key_end = key_start + slot.key_len as usize;

        if key_end > PAGE_SIZE {
            return None;
        }

        let is_overflow = slot.is_overflow();
        let min_value_size = if is_overflow { 12 } else { 4 };

        if key_end + min_value_size > PAGE_SIZE {
            return None;
        }

        Some(LeafCell::deserialize(
            &self.data[key_start..],
            slot.key_len as usize,
            is_overflow,
        ))
    }

    /// Get an internal cell at the given index.
    ///
    /// Returns None if this is not an internal node or index is out of bounds.
    pub fn get_internal_cell(&self, index: usize) -> Option<InternalCell> {
        if self.is_leaf() {
            return None;
        }

        let slot = self.get_slot(index)?;
        let offset = slot.offset as usize;

        if offset + slot.key_len as usize + 8 > PAGE_SIZE {
            return None;
        }

        Some(InternalCell::deserialize(
            &self.data[offset..],
            slot.key_len as usize,
        ))
    }

    /// Binary search for a key.
    ///
    /// Returns `(found, index)`:
    /// - If found: index is the position of the key
    /// - If not found: index is where the key should be inserted
    pub fn search_key(&self, key: &[u8]) -> (bool, usize) {
        let count = self.key_count();
        if count == 0 {
            return (false, 0);
        }

        let mut left = 0;
        let mut right = count;

        while left < right {
            let mid = left + (right - left) / 2;
            let mid_key = match self.get_key(mid) {
                Some(k) => k,
                None => return (false, left),
            };

            match key.cmp(mid_key) {
                Ordering::Equal => return (true, mid),
                Ordering::Less => right = mid,
                Ordering::Greater => left = mid + 1,
            }
        }

        (false, left)
    }

    /// Get the leftmost child pointer (for internal nodes).
    ///
    /// In B-Trees, internal nodes have n keys and n+1 children.
    /// The leftmost child is stored separately after the slot array.
    pub fn get_leftmost_child(&self) -> Option<PageId> {
        if self.is_leaf() {
            return None;
        }

        // Leftmost child is stored right after the slot array
        let offset = NODE_HEADER_SIZE + self.key_count() * SLOT_ENTRY_SIZE;
        if offset + 8 > PAGE_SIZE {
            return None;
        }

        Some(PageId::from_u64(u64::from_le_bytes(
            self.data[offset..offset + 8].try_into().unwrap(),
        )))
    }

    /// Set the leftmost child pointer (for internal nodes).
    pub fn set_leftmost_child(&mut self, child_id: PageId) {
        if self.is_leaf() {
            return;
        }

        let offset = NODE_HEADER_SIZE + self.key_count() * SLOT_ENTRY_SIZE;
        self.data[offset..offset + 8].copy_from_slice(&child_id.as_u64().to_le_bytes());
    }

    /// Check if the node needs splitting to accommodate a new entry.
    pub fn needs_split(&self, new_entry_size: usize) -> bool {
        let required = new_entry_size + SLOT_ENTRY_SIZE;
        self.free_space() < required
    }

    /// Check if this node can merge with a sibling.
    ///
    /// Two nodes can merge if their combined data fits in a single page.
    pub fn can_merge_with(&self, sibling: &BTreeNode) -> bool {
        let my_used = (self.header.free_offset as usize - NODE_HEADER_SIZE)
            + (PAGE_SIZE - self.header.data_offset as usize);

        let sibling_used = (sibling.header.free_offset as usize - NODE_HEADER_SIZE)
            + (PAGE_SIZE - sibling.header.data_offset as usize);

        // Leave room for at least one slot
        let available = PAGE_SIZE - NODE_HEADER_SIZE - SLOT_ENTRY_SIZE;
        my_used + sibling_used < available
    }

    /// Get minimum number of keys for this node.
    ///
    /// Root nodes can have fewer keys than non-root nodes.
    pub fn min_keys(&self, is_root: bool) -> usize {
        if is_root {
            // Root can have just 1 key (leaf) or 1 key (internal with 2 children)
            1
        } else {
            // Non-root: approximately 50% fill
            // Estimate based on average entry size
            let max_keys = (PAGE_SIZE - NODE_HEADER_SIZE) / (SLOT_ENTRY_SIZE + 16);
            max_keys / 2
        }
    }

    /// Check if the node is underfull (needs rebalancing or merging).
    pub fn is_underfull(&self, is_root: bool) -> bool {
        self.key_count() < self.min_keys(is_root)
    }

    /// Get an iterator over keys in this node.
    pub fn keys(&self) -> NodeKeyIterator<'_> {
        NodeKeyIterator { node: self, index: 0 }
    }

    /// Insert a leaf cell into this node.
    ///
    /// Returns an error if there's not enough space.
    pub fn insert_leaf_cell(&mut self, index: usize, cell: &LeafCell) -> Result<(), IndexError> {
        if !self.is_leaf() {
            return Err(IndexError::NotSupported(
                "Cannot insert leaf cell into internal node".into(),
            ));
        }

        let cell_size = cell.serialized_size();
        let required = cell_size + SLOT_ENTRY_SIZE;

        if self.free_space() < required {
            return Err(IndexError::IndexFull);
        }

        // Allocate space for cell data (grows from bottom)
        let new_data_offset = self.header.data_offset as usize - cell_size;
        cell.serialize(&mut self.data[new_data_offset..]);

        // Create slot entry
        let is_overflow = cell.value.is_overflow();
        let mut flags = EntryFlags::NONE;
        if is_overflow {
            flags.set(EntryFlags::VALUE_OVERFLOW);
        }
        let slot = SlotEntry::with_flags(new_data_offset as u32, cell.key.len() as u16, flags);

        // Shift existing slots to make room
        let count = self.key_count();
        if index < count {
            let src_start = NODE_HEADER_SIZE + index * SLOT_ENTRY_SIZE;
            let src_end = NODE_HEADER_SIZE + count * SLOT_ENTRY_SIZE;
            let dst_start = NODE_HEADER_SIZE + (index + 1) * SLOT_ENTRY_SIZE;
            self.data.copy_within(src_start..src_end, dst_start);
        }

        // Write the new slot
        self.set_slot(index, slot);

        // Update header
        self.header.key_count += 1;
        self.header.free_offset += SLOT_ENTRY_SIZE as u16;
        self.header.data_offset = new_data_offset as u16;
        self.sync_header();

        Ok(())
    }

    /// Insert an internal cell into this node.
    ///
    /// Returns an error if there's not enough space.
    pub fn insert_internal_cell(
        &mut self,
        index: usize,
        cell: &InternalCell,
    ) -> Result<(), IndexError> {
        if !self.is_internal() {
            return Err(IndexError::NotSupported(
                "Cannot insert internal cell into leaf node".into(),
            ));
        }

        let cell_size = cell.serialized_size();
        let required = cell_size + SLOT_ENTRY_SIZE;

        if self.free_space() < required {
            return Err(IndexError::IndexFull);
        }

        // Allocate space for cell data
        let new_data_offset = self.header.data_offset as usize - cell_size;
        cell.serialize(&mut self.data[new_data_offset..]);

        // Create slot entry
        let slot = SlotEntry::new(new_data_offset as u32, cell.key.len() as u16);

        // Shift existing slots
        let count = self.key_count();
        if index < count {
            let src_start = NODE_HEADER_SIZE + index * SLOT_ENTRY_SIZE;
            let src_end = NODE_HEADER_SIZE + count * SLOT_ENTRY_SIZE;
            let dst_start = NODE_HEADER_SIZE + (index + 1) * SLOT_ENTRY_SIZE;
            self.data.copy_within(src_start..src_end, dst_start);
        }

        // Write new slot
        self.set_slot(index, slot);

        // Update header
        self.header.key_count += 1;
        self.header.free_offset += SLOT_ENTRY_SIZE as u16;
        self.header.data_offset = new_data_offset as u16;
        self.sync_header();

        Ok(())
    }
}

impl fmt::Debug for BTreeNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BTreeNode")
            .field("page_id", &self.page_id)
            .field("node_type", &self.header.node_type)
            .field("key_count", &self.header.key_count)
            .field("level", &self.header.level)
            .field("free_space", &self.free_space())
            .finish()
    }
}

// =============================================================================
// NodeKeyIterator
// =============================================================================

/// Iterator over keys in a B-Tree node.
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

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.node.key_count().saturating_sub(self.index);
        (remaining, Some(remaining))
    }
}

impl<'a> ExactSizeIterator for NodeKeyIterator<'a> {}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // =========================================================================
    // NodeType tests
    // =========================================================================

    #[test]
    fn test_node_type_from_u8() {
        assert_eq!(NodeType::from_u8(1), Some(NodeType::Internal));
        assert_eq!(NodeType::from_u8(2), Some(NodeType::Leaf));
        assert_eq!(NodeType::from_u8(0), None);
        assert_eq!(NodeType::from_u8(3), None);
        assert_eq!(NodeType::from_u8(255), None);
    }

    #[test]
    fn test_node_type_display() {
        assert_eq!(format!("{}", NodeType::Internal), "Internal");
        assert_eq!(format!("{}", NodeType::Leaf), "Leaf");
    }

    // =========================================================================
    // EntryFlags tests
    // =========================================================================

    #[test]
    fn test_entry_flags_default() {
        let flags = EntryFlags::default();
        assert_eq!(flags.0, 0);
        assert!(!flags.has(EntryFlags::KEY_COMPRESSED));
        assert!(!flags.has(EntryFlags::VALUE_OVERFLOW));
        assert!(!flags.has(EntryFlags::DELETED));
    }

    #[test]
    fn test_entry_flags_set_clear() {
        let mut flags = EntryFlags::NONE;

        flags.set(EntryFlags::VALUE_OVERFLOW);
        assert!(flags.has(EntryFlags::VALUE_OVERFLOW));
        assert!(!flags.has(EntryFlags::DELETED));

        flags.set(EntryFlags::DELETED);
        assert!(flags.has(EntryFlags::VALUE_OVERFLOW));
        assert!(flags.has(EntryFlags::DELETED));

        flags.clear(EntryFlags::VALUE_OVERFLOW);
        assert!(!flags.has(EntryFlags::VALUE_OVERFLOW));
        assert!(flags.has(EntryFlags::DELETED));
    }

    // =========================================================================
    // NodeHeader tests
    // =========================================================================

    #[test]
    fn test_node_header_new_leaf() {
        let header = NodeHeader::new_leaf();

        assert_eq!(header.node_type, NodeType::Leaf);
        assert!(header.is_leaf());
        assert!(!header.is_internal());
        assert_eq!(header.key_count, 0);
        assert_eq!(header.level, 0);
        assert!(header.parent_id.is_null());
        assert!(header.prev_sibling.is_null());
        assert!(header.next_sibling.is_null());
    }

    #[test]
    fn test_node_header_new_internal() {
        let header = NodeHeader::new_internal(3);

        assert_eq!(header.node_type, NodeType::Internal);
        assert!(!header.is_leaf());
        assert!(header.is_internal());
        assert_eq!(header.key_count, 0);
        assert_eq!(header.level, 3);
    }

    #[test]
    fn test_node_header_serialization() {
        let mut header = NodeHeader::new_leaf();
        header.key_count = 42;
        header.parent_id = PageId::new(1, 100);
        header.prev_sibling = PageId::new(1, 99);
        header.next_sibling = PageId::new(1, 101);
        header.free_offset = 256;
        header.data_offset = 15000;

        let mut buf = [0u8; NODE_HEADER_SIZE];
        header.serialize(&mut buf);

        let restored = NodeHeader::deserialize(&buf).unwrap();

        assert_eq!(restored.node_type, NodeType::Leaf);
        assert_eq!(restored.key_count, 42);
        assert_eq!(restored.parent_id, PageId::new(1, 100));
        assert_eq!(restored.prev_sibling, PageId::new(1, 99));
        assert_eq!(restored.next_sibling, PageId::new(1, 101));
        assert_eq!(restored.free_offset, 256);
        assert_eq!(restored.data_offset, 15000);
    }

    #[test]
    fn test_node_header_internal_serialization() {
        let header = NodeHeader::new_internal(5);
        let mut buf = [0u8; NODE_HEADER_SIZE];
        header.serialize(&mut buf);

        let restored = NodeHeader::deserialize(&buf).unwrap();
        assert_eq!(restored.node_type, NodeType::Internal);
    }

    #[test]
    fn test_node_header_deserialize_too_small() {
        let buf = [0u8; 16]; // Too small
        let result = NodeHeader::deserialize(&buf);
        assert!(matches!(result, Err(IndexError::Corruption(_))));
    }

    #[test]
    fn test_node_header_deserialize_invalid_type() {
        let mut buf = [0u8; NODE_HEADER_SIZE];
        buf[0] = 99; // Invalid node type

        let result = NodeHeader::deserialize(&buf);
        assert!(matches!(result, Err(IndexError::Corruption(_))));
    }

    #[test]
    fn test_node_header_free_space() {
        let mut header = NodeHeader::new_leaf();
        header.free_offset = 100;
        header.data_offset = 15000;

        assert_eq!(header.free_space(), 14900);
    }

    #[test]
    fn test_node_header_free_space_saturating() {
        let mut header = NodeHeader::new_leaf();
        header.free_offset = 1000;
        header.data_offset = 500; // Invalid: data_offset < free_offset

        assert_eq!(header.free_space(), 0);
    }

    // =========================================================================
    // SlotEntry tests
    // =========================================================================

    #[test]
    fn test_slot_entry_new() {
        let slot = SlotEntry::new(1000, 50);

        assert_eq!(slot.offset, 1000);
        assert_eq!(slot.key_len, 50);
        assert_eq!(slot.flags, EntryFlags::NONE);
        assert!(!slot.is_deleted());
        assert!(!slot.is_overflow());
    }

    #[test]
    fn test_slot_entry_with_flags() {
        let mut flags = EntryFlags::NONE;
        flags.set(EntryFlags::VALUE_OVERFLOW);
        let slot = SlotEntry::with_flags(2000, 100, flags);

        assert_eq!(slot.offset, 2000);
        assert_eq!(slot.key_len, 100);
        assert!(slot.is_overflow());
    }

    #[test]
    fn test_slot_entry_serialization() {
        let slot = SlotEntry::new(12345, 678);
        let bytes = slot.serialize();
        let restored = SlotEntry::deserialize(&bytes);

        assert_eq!(restored.offset, 12345);
        assert_eq!(restored.key_len, 678);
        assert_eq!(restored.flags, EntryFlags::NONE);
    }

    #[test]
    fn test_slot_entry_serialization_with_flags() {
        let mut flags = EntryFlags::NONE;
        flags.set(EntryFlags::DELETED);
        flags.set(EntryFlags::VALUE_OVERFLOW);
        let slot = SlotEntry::with_flags(5000, 200, flags);

        let bytes = slot.serialize();
        let restored = SlotEntry::deserialize(&bytes);

        assert_eq!(restored.offset, 5000);
        assert_eq!(restored.key_len, 200);
        assert!(restored.is_deleted());
        assert!(restored.is_overflow());
    }

    // =========================================================================
    // InternalCell tests
    // =========================================================================

    #[test]
    fn test_internal_cell_new() {
        let cell = InternalCell::new(b"test_key".to_vec(), PageId::new(1, 42));

        assert_eq!(cell.key, b"test_key");
        assert_eq!(cell.child_id, PageId::new(1, 42));
    }

    #[test]
    fn test_internal_cell_serialized_size() {
        let cell = InternalCell::new(b"key".to_vec(), PageId::new(0, 0));
        assert_eq!(cell.serialized_size(), 3 + 8); // key len + page_id
    }

    #[test]
    fn test_internal_cell_serialization() {
        let cell = InternalCell::new(b"test_key".to_vec(), PageId::new(1, 42));

        let size = cell.serialized_size();
        let mut buf = vec![0u8; size];
        cell.serialize(&mut buf);

        let restored = InternalCell::deserialize(&buf, 8);

        assert_eq!(restored.key, b"test_key");
        assert_eq!(restored.child_id, PageId::new(1, 42));
    }

    // =========================================================================
    // LeafValue tests
    // =========================================================================

    #[test]
    fn test_leaf_value_inline() {
        let value = LeafValue::inline(b"hello".to_vec());

        assert!(value.is_inline());
        assert!(!value.is_overflow());
        assert_eq!(value.as_inline(), Some(b"hello".as_slice()));
        assert_eq!(value.serialized_size(), 4 + 5); // length prefix + data
    }

    #[test]
    fn test_leaf_value_overflow() {
        let value = LeafValue::overflow(PageId::new(1, 100), 50000);

        assert!(!value.is_inline());
        assert!(value.is_overflow());
        assert_eq!(value.as_inline(), None);
        assert_eq!(value.serialized_size(), 12); // page_id + total_len
    }

    // =========================================================================
    // LeafCell tests
    // =========================================================================

    #[test]
    fn test_leaf_cell_inline() {
        let cell = LeafCell::inline(b"key".to_vec(), b"value".to_vec());

        assert_eq!(cell.key, b"key");
        assert!(cell.value.is_inline());
        assert_eq!(cell.value.as_inline(), Some(b"value".as_slice()));
    }

    #[test]
    fn test_leaf_cell_overflow() {
        let cell = LeafCell::overflow(b"key".to_vec(), PageId::new(1, 50), 100000);

        assert_eq!(cell.key, b"key");
        assert!(cell.value.is_overflow());
    }

    #[test]
    fn test_leaf_cell_serialized_size() {
        let cell = LeafCell::inline(b"key".to_vec(), b"value".to_vec());
        // key (3) + value_len (4) + value (5)
        assert_eq!(cell.serialized_size(), 3 + 4 + 5);
    }

    #[test]
    fn test_leaf_cell_serialization_inline() {
        let cell = LeafCell::inline(b"mykey".to_vec(), b"myvalue".to_vec());

        let size = cell.serialized_size();
        let mut buf = vec![0u8; size];
        cell.serialize(&mut buf);

        let restored = LeafCell::deserialize(&buf, 5, false);

        assert_eq!(restored.key, b"mykey");
        assert_eq!(restored.value.as_inline(), Some(b"myvalue".as_slice()));
    }

    #[test]
    fn test_leaf_cell_serialization_overflow() {
        let cell = LeafCell::overflow(b"bigkey".to_vec(), PageId::new(2, 200), 999999);

        let size = cell.serialized_size();
        let mut buf = vec![0u8; size];
        cell.serialize(&mut buf);

        let restored = LeafCell::deserialize(&buf, 6, true);

        assert_eq!(restored.key, b"bigkey");
        match restored.value {
            LeafValue::Overflow { page_id, total_len } => {
                assert_eq!(page_id, PageId::new(2, 200));
                assert_eq!(total_len, 999999);
            }
            _ => panic!("Expected overflow value"),
        }
    }

    // =========================================================================
    // BTreeNode tests
    // =========================================================================

    #[test]
    fn test_btree_node_new_leaf() {
        let node = BTreeNode::new_leaf(PageId::new(0, 1));

        assert!(node.is_leaf());
        assert!(!node.is_internal());
        assert_eq!(node.key_count(), 0);
        assert!(node.free_space() > PAGE_SIZE / 2);
        assert_eq!(node.page_id, PageId::new(0, 1));
    }

    #[test]
    fn test_btree_node_new_internal() {
        let node = BTreeNode::new_internal(PageId::new(0, 1), 2);

        assert!(!node.is_leaf());
        assert!(node.is_internal());
        assert_eq!(node.header().level, 2);
    }

    #[test]
    fn test_btree_node_from_page() {
        let original = BTreeNode::new_leaf(PageId::new(0, 1));
        let page_data = *original.as_bytes();

        let loaded = BTreeNode::from_page(PageId::new(0, 1), page_data).unwrap();

        assert!(loaded.is_leaf());
        assert_eq!(loaded.key_count(), 0);
    }

    #[test]
    fn test_btree_node_search_key_empty() {
        let node = BTreeNode::new_leaf(PageId::new(0, 1));
        let (found, index) = node.search_key(b"any_key");

        assert!(!found);
        assert_eq!(index, 0);
    }

    #[test]
    fn test_btree_node_insert_leaf_cell() {
        let mut node = BTreeNode::new_leaf(PageId::new(0, 1));

        let cell = LeafCell::inline(b"key1".to_vec(), b"value1".to_vec());
        node.insert_leaf_cell(0, &cell).unwrap();

        assert_eq!(node.key_count(), 1);
        assert_eq!(node.get_key(0), Some(b"key1".as_slice()));

        let retrieved = node.get_leaf_cell(0).unwrap();
        assert_eq!(retrieved.key, b"key1");
        assert_eq!(retrieved.value.as_inline(), Some(b"value1".as_slice()));
    }

    #[test]
    fn test_btree_node_insert_multiple_cells() {
        let mut node = BTreeNode::new_leaf(PageId::new(0, 1));

        // Insert cells in sorted order
        let cells = vec![
            LeafCell::inline(b"aaa".to_vec(), b"val_a".to_vec()),
            LeafCell::inline(b"bbb".to_vec(), b"val_b".to_vec()),
            LeafCell::inline(b"ccc".to_vec(), b"val_c".to_vec()),
        ];

        for (i, cell) in cells.iter().enumerate() {
            node.insert_leaf_cell(i, cell).unwrap();
        }

        assert_eq!(node.key_count(), 3);
        assert_eq!(node.get_key(0), Some(b"aaa".as_slice()));
        assert_eq!(node.get_key(1), Some(b"bbb".as_slice()));
        assert_eq!(node.get_key(2), Some(b"ccc".as_slice()));
    }

    #[test]
    fn test_btree_node_insert_middle() {
        let mut node = BTreeNode::new_leaf(PageId::new(0, 1));

        // Insert "aaa" and "ccc"
        node.insert_leaf_cell(0, &LeafCell::inline(b"aaa".to_vec(), b"a".to_vec()))
            .unwrap();
        node.insert_leaf_cell(1, &LeafCell::inline(b"ccc".to_vec(), b"c".to_vec()))
            .unwrap();

        // Insert "bbb" in the middle
        node.insert_leaf_cell(1, &LeafCell::inline(b"bbb".to_vec(), b"b".to_vec()))
            .unwrap();

        assert_eq!(node.key_count(), 3);
        assert_eq!(node.get_key(0), Some(b"aaa".as_slice()));
        assert_eq!(node.get_key(1), Some(b"bbb".as_slice()));
        assert_eq!(node.get_key(2), Some(b"ccc".as_slice()));
    }

    #[test]
    fn test_btree_node_search_key_found() {
        let mut node = BTreeNode::new_leaf(PageId::new(0, 1));

        let keys = vec![b"aaa", b"bbb", b"ccc", b"ddd", b"eee"];
        for (i, key) in keys.iter().enumerate() {
            let cell = LeafCell::inline(key.to_vec(), b"value".to_vec());
            node.insert_leaf_cell(i, &cell).unwrap();
        }

        let (found, index) = node.search_key(b"ccc");
        assert!(found);
        assert_eq!(index, 2);
    }

    #[test]
    fn test_btree_node_search_key_not_found() {
        let mut node = BTreeNode::new_leaf(PageId::new(0, 1));

        let keys = vec![b"aaa", b"ccc", b"eee"];
        for (i, key) in keys.iter().enumerate() {
            let cell = LeafCell::inline(key.to_vec(), b"value".to_vec());
            node.insert_leaf_cell(i, &cell).unwrap();
        }

        // Search for key that doesn't exist
        let (found, index) = node.search_key(b"bbb");
        assert!(!found);
        assert_eq!(index, 1); // Should be inserted at position 1
    }

    #[test]
    fn test_btree_node_keys_iterator() {
        let mut node = BTreeNode::new_leaf(PageId::new(0, 1));

        for (i, key) in [b"key1", b"key2", b"key3"].iter().enumerate() {
            let cell = LeafCell::inline(key.to_vec(), b"val".to_vec());
            node.insert_leaf_cell(i, &cell).unwrap();
        }

        let keys: Vec<&[u8]> = node.keys().collect();
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[0], b"key1");
        assert_eq!(keys[1], b"key2");
        assert_eq!(keys[2], b"key3");
    }

    #[test]
    fn test_btree_node_keys_iterator_size_hint() {
        let mut node = BTreeNode::new_leaf(PageId::new(0, 1));

        for i in 0..5 {
            let cell = LeafCell::inline(format!("key{}", i).into_bytes(), b"val".to_vec());
            node.insert_leaf_cell(i, &cell).unwrap();
        }

        let mut iter = node.keys();
        assert_eq!(iter.size_hint(), (5, Some(5)));

        iter.next();
        assert_eq!(iter.size_hint(), (4, Some(4)));

        assert_eq!(iter.len(), 4);
    }

    #[test]
    fn test_btree_node_insert_internal_cell() {
        let mut node = BTreeNode::new_internal(PageId::new(0, 1), 1);

        let cell = InternalCell::new(b"separator".to_vec(), PageId::new(0, 10));
        node.insert_internal_cell(0, &cell).unwrap();

        assert_eq!(node.key_count(), 1);

        let retrieved = node.get_internal_cell(0).unwrap();
        assert_eq!(retrieved.key, b"separator");
        assert_eq!(retrieved.child_id, PageId::new(0, 10));
    }

    #[test]
    fn test_btree_node_leftmost_child() {
        let mut node = BTreeNode::new_internal(PageId::new(0, 1), 1);

        // Set leftmost child
        node.set_leftmost_child(PageId::new(0, 5));

        assert_eq!(node.get_leftmost_child(), Some(PageId::new(0, 5)));
    }

    #[test]
    fn test_btree_node_leftmost_child_leaf_returns_none() {
        let node = BTreeNode::new_leaf(PageId::new(0, 1));
        assert_eq!(node.get_leftmost_child(), None);
    }

    #[test]
    fn test_btree_node_needs_split() {
        let node = BTreeNode::new_leaf(PageId::new(0, 1));

        // Small entry should fit
        assert!(!node.needs_split(100));

        // Entry larger than free space should not fit
        assert!(node.needs_split(PAGE_SIZE));
    }

    #[test]
    fn test_btree_node_can_merge() {
        let node1 = BTreeNode::new_leaf(PageId::new(0, 1));
        let node2 = BTreeNode::new_leaf(PageId::new(0, 2));

        // Two empty nodes should be mergeable
        assert!(node1.can_merge_with(&node2));
    }

    #[test]
    fn test_btree_node_min_keys() {
        let node = BTreeNode::new_leaf(PageId::new(0, 1));

        // Root can have just 1 key
        assert_eq!(node.min_keys(true), 1);

        // Non-root needs more keys
        assert!(node.min_keys(false) > 1);
    }

    #[test]
    fn test_btree_node_is_underfull() {
        let node = BTreeNode::new_leaf(PageId::new(0, 1));

        // Empty root is not underfull (can have 1 key)
        assert!(node.is_underfull(true));

        // But empty non-root is underfull
        assert!(node.is_underfull(false));
    }

    #[test]
    fn test_btree_node_debug() {
        let node = BTreeNode::new_leaf(PageId::new(0, 42));
        let debug = format!("{:?}", node);

        assert!(debug.contains("BTreeNode"));
        assert!(debug.contains("page_id"));
        assert!(debug.contains("Leaf"));
    }

    #[test]
    fn test_btree_node_insert_leaf_cell_into_internal_fails() {
        let mut node = BTreeNode::new_internal(PageId::new(0, 1), 1);
        let cell = LeafCell::inline(b"key".to_vec(), b"val".to_vec());

        let result = node.insert_leaf_cell(0, &cell);
        assert!(matches!(result, Err(IndexError::NotSupported(_))));
    }

    #[test]
    fn test_btree_node_insert_internal_cell_into_leaf_fails() {
        let mut node = BTreeNode::new_leaf(PageId::new(0, 1));
        let cell = InternalCell::new(b"key".to_vec(), PageId::new(0, 5));

        let result = node.insert_internal_cell(0, &cell);
        assert!(matches!(result, Err(IndexError::NotSupported(_))));
    }

    #[test]
    fn test_btree_node_get_leaf_cell_from_internal_returns_none() {
        let node = BTreeNode::new_internal(PageId::new(0, 1), 1);
        assert!(node.get_leaf_cell(0).is_none());
    }

    #[test]
    fn test_btree_node_get_internal_cell_from_leaf_returns_none() {
        let node = BTreeNode::new_leaf(PageId::new(0, 1));
        assert!(node.get_internal_cell(0).is_none());
    }

    #[test]
    fn test_btree_node_overflow_value_cell() {
        let mut node = BTreeNode::new_leaf(PageId::new(0, 1));

        let cell = LeafCell::overflow(b"bigkey".to_vec(), PageId::new(1, 100), 1000000);
        node.insert_leaf_cell(0, &cell).unwrap();

        let retrieved = node.get_leaf_cell(0).unwrap();
        assert_eq!(retrieved.key, b"bigkey");
        assert!(retrieved.value.is_overflow());

        match retrieved.value {
            LeafValue::Overflow { page_id, total_len } => {
                assert_eq!(page_id, PageId::new(1, 100));
                assert_eq!(total_len, 1000000);
            }
            _ => panic!("Expected overflow"),
        }
    }
}
