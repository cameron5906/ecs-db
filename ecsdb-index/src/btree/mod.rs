//! B-Tree index implementation.
//!
//! This module provides a B-Tree index for ordered data and range queries.
//! The B-Tree is the primary index structure in ECSdb, providing O(log n)
//! lookups, inserts, and deletes.
//!
//! # Components
//!
//! - [`node`] - B-Tree node structures (leaf and internal nodes)
//! - [`insert`] - Insert operation with node splitting
//! - [`delete`] - Delete operation with node merging/redistribution
//! - [`search`] - Search and range scan operations
//! - [`manager`] - High-level B-Tree index manager implementing Index trait
//!
//! # Implementation
//!
//! The B-Tree uses 16KB pages matching the buffer pool page size. Each node
//! is stored in a single page with a slotted page layout:
//!
//! ```text
//! [Header 32 bytes] | [Slot Array] | [Free Space] | [Key/Value Data]
//! ```
//!
//! # TICKET-06-002, TICKET-06-003, TICKET-06-004, TICKET-06-005, TICKET-06-006

pub mod delete;
pub mod insert;
pub mod manager;
pub mod node;
pub mod search;

pub use delete::{BTreeDeleter, DeleteResult, RebalanceResult};
pub use insert::{BTreeInserter, InsertResult};
pub use manager::{BTreeConfig, BTreeIndex, BTreeIterator, BTreeMetadata, TreeStats};
pub use node::{
    BTreeNode, EntryFlags, InternalCell, LeafCell, LeafValue, NodeHeader, NodeKeyIterator,
    NodeType, SlotEntry, MAX_INLINE_VALUE_SIZE, MAX_KEY_SIZE, MIN_ORDER, NODE_HEADER_SIZE,
    SLOT_ENTRY_SIZE,
};
pub use search::{BTreeRangeIterator, BTreeSearcher, LookupResult, RangeBound};
