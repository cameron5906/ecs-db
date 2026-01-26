# TICKET-02-007: Page Types and Constants

## Metadata
- **Sprint:** 02
- **Priority:** P0
- **Complexity:** S
- **Depends On:** TICKET-02-008, TICKET-02-010
- **Blocks:** TICKET-04-001, TICKET-05-001

## Description
Define the fundamental page types and constants for the storage engine. Pages are the unit of I/O and caching, with a fixed 16KB size. This ticket establishes PageId, page header structure, and related constants that will be used by buffer pool, SSTable, and WAL implementations.

## Status: 🟢 Complete

## Acceptance Criteria
- [x] PAGE_SIZE constant defined as 16KB (16384 bytes)
- [x] PageId type for unique page identification
- [x] Page header structure with metadata fields
- [x] Page type enumeration (Data, Index, Overflow, etc.)
- [x] Checksum integration for page integrity
- [x] Alignment utilities for page boundaries

## Technical Details

### Data Structures
```rust
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::sequence::Lsn;

/// Page size in bytes (16 KB)
pub const PAGE_SIZE: usize = 16 * 1024;

/// Usable space in a page after header
pub const PAGE_HEADER_SIZE: usize = 64;

/// Maximum payload size in a page
pub const PAGE_PAYLOAD_SIZE: usize = PAGE_SIZE - PAGE_HEADER_SIZE;

/// Magic number for page validation
pub const PAGE_MAGIC: u32 = 0x45435344; // "ECSD"

/// Current page format version
pub const PAGE_VERSION: u8 = 1;

/// Page type discriminator
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum PageType {
    /// Uninitialized/free page
    Free = 0,
    /// Data page containing entity/component records
    Data = 1,
    /// Index page (B-tree node)
    Index = 2,
    /// Overflow page for large values
    Overflow = 3,
    /// WAL segment page
    Wal = 4,
    /// Metadata/catalog page
    Meta = 5,
    /// Bloom filter page
    Bloom = 6,
}

impl From<u8> for PageType {
    fn from(value: u8) -> Self {
        match value {
            0 => PageType::Free,
            1 => PageType::Data,
            2 => PageType::Index,
            3 => PageType::Overflow,
            4 => PageType::Wal,
            5 => PageType::Meta,
            6 => PageType::Bloom,
            _ => PageType::Free,
        }
    }
}

/// Unique identifier for a page within a file/tablespace
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PageId {
    /// File/tablespace identifier
    pub file_id: u32,
    /// Page number within the file
    pub page_num: u32,
}

impl PageId {
    /// Creates a new PageId
    pub const fn new(file_id: u32, page_num: u32) -> Self {
        Self { file_id, page_num }
    }

    /// Returns the null/invalid PageId
    pub const fn null() -> Self {
        Self {
            file_id: u32::MAX,
            page_num: u32::MAX,
        }
    }

    /// Checks if this is a null PageId
    pub const fn is_null(&self) -> bool {
        self.file_id == u32::MAX && self.page_num == u32::MAX
    }

    /// Returns the byte offset of this page within its file
    pub const fn file_offset(&self) -> u64 {
        (self.page_num as u64) * (PAGE_SIZE as u64)
    }

    /// Returns the next page ID in sequence
    pub const fn next(&self) -> Self {
        Self {
            file_id: self.file_id,
            page_num: self.page_num + 1,
        }
    }

    /// Packs into a single u64 for use as map key
    pub const fn as_u64(&self) -> u64 {
        ((self.file_id as u64) << 32) | (self.page_num as u64)
    }

    /// Unpacks from a u64
    pub const fn from_u64(value: u64) -> Self {
        Self {
            file_id: (value >> 32) as u32,
            page_num: value as u32,
        }
    }
}

impl fmt::Debug for PageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PageId({}/{})", self.file_id, self.page_num)
    }
}

impl fmt::Display for PageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.file_id, self.page_num)
    }
}

/// Page header (64 bytes)
///
/// Layout:
/// - Bytes 0-3: Magic number (4 bytes)
/// - Byte 4: Version (1 byte)
/// - Byte 5: Page type (1 byte)
/// - Bytes 6-7: Flags (2 bytes)
/// - Bytes 8-15: Page ID (8 bytes)
/// - Bytes 16-23: LSN of last modification (8 bytes)
/// - Bytes 24-27: Checksum (4 bytes)
/// - Bytes 28-29: Free space offset (2 bytes)
/// - Bytes 30-31: Free space size (2 bytes)
/// - Bytes 32-35: Item count (4 bytes)
/// - Bytes 36-39: Next overflow page (4 bytes)
/// - Bytes 40-63: Reserved (24 bytes)
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[repr(C)]
pub struct PageHeader {
    /// Magic number for validation
    pub magic: u32,
    /// Page format version
    pub version: u8,
    /// Type of this page
    pub page_type: PageType,
    /// Page flags
    pub flags: PageFlags,
    /// Page identifier
    pub page_id: PageId,
    /// LSN of last modification
    pub lsn: Lsn,
    /// CRC32 checksum of page contents
    pub checksum: u32,
    /// Offset to start of free space
    pub free_offset: u16,
    /// Size of contiguous free space
    pub free_size: u16,
    /// Number of items in this page
    pub item_count: u32,
    /// Next overflow page (if applicable)
    pub overflow_page: u32,
    /// Reserved for future use
    pub _reserved: [u8; 24],
}

impl PageHeader {
    /// Creates a new page header
    pub fn new(page_id: PageId, page_type: PageType) -> Self {
        Self {
            magic: PAGE_MAGIC,
            version: PAGE_VERSION,
            page_type,
            flags: PageFlags::empty(),
            page_id,
            lsn: Lsn::zero(),
            checksum: 0,
            free_offset: PAGE_HEADER_SIZE as u16,
            free_size: PAGE_PAYLOAD_SIZE as u16,
            item_count: 0,
            overflow_page: 0,
            _reserved: [0u8; 24],
        }
    }

    /// Validates the page header
    pub fn validate(&self) -> Result<(), PageError> {
        if self.magic != PAGE_MAGIC {
            return Err(PageError::InvalidMagic(self.magic));
        }
        if self.version > PAGE_VERSION {
            return Err(PageError::UnsupportedVersion(self.version));
        }
        Ok(())
    }

    /// Returns the available space for new items
    pub fn available_space(&self) -> usize {
        self.free_size as usize
    }

    /// Checks if the page has enough space for the given size
    pub fn has_space(&self, size: usize) -> bool {
        self.free_size as usize >= size
    }
}

impl Default for PageHeader {
    fn default() -> Self {
        Self::new(PageId::null(), PageType::Free)
    }
}

/// Page flags bitfield
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(transparent)]
pub struct PageFlags(u16);

impl PageFlags {
    /// No flags set
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Page is dirty (modified in memory)
    pub const DIRTY: u16 = 0x0001;
    /// Page is pinned (cannot be evicted)
    pub const PINNED: u16 = 0x0002;
    /// Page contains compressed data
    pub const COMPRESSED: u16 = 0x0004;
    /// Page is a leaf node (for index pages)
    pub const LEAF: u16 = 0x0008;
    /// Page has been checksum verified
    pub const VERIFIED: u16 = 0x0010;

    /// Checks if a flag is set
    pub const fn has(&self, flag: u16) -> bool {
        (self.0 & flag) != 0
    }

    /// Sets a flag
    pub fn set(&mut self, flag: u16) {
        self.0 |= flag;
    }

    /// Clears a flag
    pub fn clear(&mut self, flag: u16) {
        self.0 &= !flag;
    }
}

/// Error type for page operations
#[derive(Debug, thiserror::Error)]
pub enum PageError {
    #[error("invalid page magic: expected {:#X}, got {:#X}", PAGE_MAGIC, .0)]
    InvalidMagic(u32),

    #[error("unsupported page version: {0}")]
    UnsupportedVersion(u8),

    #[error("checksum mismatch: expected {expected:#X}, got {actual:#X}")]
    ChecksumMismatch { expected: u32, actual: u32 },

    #[error("page overflow: need {needed} bytes, have {available}")]
    Overflow { needed: usize, available: usize },

    #[error("corrupted page: {0}")]
    Corrupted(String),
}

/// Aligns a value up to page boundary
pub const fn align_to_page(value: usize) -> usize {
    (value + PAGE_SIZE - 1) & !(PAGE_SIZE - 1)
}

/// Calculates the number of pages needed for the given size
pub const fn pages_needed(size: usize) -> usize {
    (size + PAGE_SIZE - 1) / PAGE_SIZE
}

/// Checks if a value is page-aligned
pub const fn is_page_aligned(value: usize) -> bool {
    value & (PAGE_SIZE - 1) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_page_header_size() {
        assert_eq!(std::mem::size_of::<PageHeader>(), PAGE_HEADER_SIZE);
    }

    #[test]
    fn test_alignment() {
        assert_eq!(align_to_page(0), 0);
        assert_eq!(align_to_page(1), PAGE_SIZE);
        assert_eq!(align_to_page(PAGE_SIZE), PAGE_SIZE);
        assert_eq!(align_to_page(PAGE_SIZE + 1), PAGE_SIZE * 2);
    }

    #[test]
    fn test_pages_needed() {
        assert_eq!(pages_needed(0), 0);
        assert_eq!(pages_needed(1), 1);
        assert_eq!(pages_needed(PAGE_SIZE), 1);
        assert_eq!(pages_needed(PAGE_SIZE + 1), 2);
    }
}
```

### Implementation Notes
- 16KB page size balances I/O efficiency with memory usage
- Page header is fixed at 64 bytes for alignment
- `#[repr(C)]` ensures consistent memory layout
- PageId packing to u64 enables efficient hash map keys
- Magic number "ECSD" for quick corruption detection
- Reserved bytes allow future header extensions

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/page.rs` | Create | Page types, constants, and utilities |
| `ecsdb-storage/src/lib.rs` | Modify | Export page module |

## Testing Requirements
- [x] Unit test: PageHeader size matches constant
- [x] Unit test: PageId offset calculation
- [x] Unit test: Alignment utilities
- [x] Unit test: PageFlags operations
- [x] Unit test: Header validation
- [x] Unit test: Serialization round-trip

## Implementation Notes
- 40 tests covering all types, constants, and utilities
- PageHeader is exactly 64 bytes (verified with size_of assertion)
- All utility functions are `const fn` for compile-time usage
- Additional utilities: `page_number_for_offset`, `offset_within_page`

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass
- [x] Documentation added for all public items
- [x] Memory layout verified with size_of assertions
- [x] Constants reviewed for optimal I/O patterns
