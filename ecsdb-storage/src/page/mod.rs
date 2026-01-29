//! Page types and constants.
//!
//! This module defines page-related types and constants used throughout
//! the storage layer, including page IDs, page types, and the default page size.
//!
//! # Overview
//!
//! Pages are the fundamental unit of I/O and caching in the storage engine.
//! Each page is a fixed 16KB block with a 64-byte header containing metadata
//! such as page type, LSN, checksum, and free space tracking.
//!
//! # Page Layout
//!
//! ```text
//! +-------------------+
//! | PageHeader (64B)  |
//! +-------------------+
//! |                   |
//! |   Payload Data    |
//! |   (16320 bytes)   |
//! |                   |
//! +-------------------+
//! ```
//!
//! # Example
//!
//! ```
//! use ecsdb_storage::page::{PageId, PageHeader, PageType, PAGE_SIZE};
//!
//! // Create a page ID
//! let page_id = PageId::new(0, 42);
//! assert_eq!(page_id.file_offset(), 42 * PAGE_SIZE as u64);
//!
//! // Create a page header
//! let header = PageHeader::new(page_id, PageType::Data);
//! assert!(header.validate().is_ok());
//! ```
//!
//! Implementation: TICKET-02-007

pub mod slotted;

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::sequence::Lsn;

/// Page size in bytes (16 KB).
///
/// This size balances I/O efficiency with memory usage. 16KB is a common
/// choice that aligns well with filesystem block sizes and SSD page sizes.
pub const PAGE_SIZE: usize = 16 * 1024;

/// Page header size in bytes (64 bytes).
///
/// The header is fixed at 64 bytes for alignment and to leave maximum
/// space for payload data.
pub const PAGE_HEADER_SIZE: usize = 64;

/// Maximum payload size in a page (PAGE_SIZE - PAGE_HEADER_SIZE).
///
/// This is the usable space in a page after accounting for the header.
pub const PAGE_PAYLOAD_SIZE: usize = PAGE_SIZE - PAGE_HEADER_SIZE;

/// Magic number for page validation.
///
/// "ECSD" in ASCII (0x45 = 'E', 0x43 = 'C', 0x53 = 'S', 0x44 = 'D')
pub const PAGE_MAGIC: u32 = 0x4543_5344;

/// Current page format version.
///
/// Increment this when making breaking changes to the page format.
pub const PAGE_VERSION: u8 = 1;

/// Page type discriminator.
///
/// Each page in the storage engine has a type that determines how its
/// payload is interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum PageType {
    /// Uninitialized or free page.
    ///
    /// These pages are available for allocation.
    Free = 0,

    /// Data page containing entity/component records.
    ///
    /// Data pages store the actual row data for entities and components.
    Data = 1,

    /// Index page (B-tree node).
    ///
    /// Index pages store B-tree nodes for secondary indexes.
    Index = 2,

    /// Overflow page for large values.
    ///
    /// When a value exceeds the available space in a data page,
    /// it is stored in one or more overflow pages.
    Overflow = 3,

    /// WAL segment page.
    ///
    /// Write-ahead log pages for durability.
    Wal = 4,

    /// Metadata/catalog page.
    ///
    /// System catalog and metadata storage.
    Meta = 5,

    /// Bloom filter page.
    ///
    /// Bloom filter data for efficient negative lookups.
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

impl fmt::Display for PageType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PageType::Free => write!(f, "Free"),
            PageType::Data => write!(f, "Data"),
            PageType::Index => write!(f, "Index"),
            PageType::Overflow => write!(f, "Overflow"),
            PageType::Wal => write!(f, "WAL"),
            PageType::Meta => write!(f, "Meta"),
            PageType::Bloom => write!(f, "Bloom"),
        }
    }
}

/// Unique identifier for a page within a file/tablespace.
///
/// A PageId combines a file identifier and a page number within that file.
/// This allows addressing pages across multiple files in the database.
///
/// # Example
///
/// ```
/// use ecsdb_storage::page::{PageId, PAGE_SIZE};
///
/// let page_id = PageId::new(0, 100);
/// assert_eq!(page_id.file_id, 0);
/// assert_eq!(page_id.page_num, 100);
/// assert_eq!(page_id.file_offset(), 100 * PAGE_SIZE as u64);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PageId {
    /// File/tablespace identifier.
    pub file_id: u32,
    /// Page number within the file.
    pub page_num: u32,
}

impl PageId {
    /// Creates a new PageId.
    ///
    /// # Arguments
    ///
    /// * `file_id` - The file/tablespace identifier
    /// * `page_num` - The page number within the file
    #[inline]
    pub const fn new(file_id: u32, page_num: u32) -> Self {
        Self { file_id, page_num }
    }

    /// Returns the null/invalid PageId.
    ///
    /// The null PageId uses u32::MAX for both fields and is used to
    /// represent an uninitialized or invalid page reference.
    #[inline]
    pub const fn null() -> Self {
        Self {
            file_id: u32::MAX,
            page_num: u32::MAX,
        }
    }

    /// Checks if this is a null PageId.
    #[inline]
    pub const fn is_null(&self) -> bool {
        self.file_id == u32::MAX && self.page_num == u32::MAX
    }

    /// Returns the byte offset of this page within its file.
    ///
    /// This is calculated as `page_num * PAGE_SIZE`.
    #[inline]
    pub const fn file_offset(&self) -> u64 {
        (self.page_num as u64) * (PAGE_SIZE as u64)
    }

    /// Returns the next page ID in sequence.
    ///
    /// This increments the page number while keeping the same file ID.
    #[inline]
    pub const fn next(&self) -> Self {
        Self {
            file_id: self.file_id,
            page_num: self.page_num + 1,
        }
    }

    /// Packs into a single u64 for use as a map key.
    ///
    /// The upper 32 bits contain the file_id and the lower 32 bits
    /// contain the page_num.
    #[inline]
    pub const fn as_u64(&self) -> u64 {
        ((self.file_id as u64) << 32) | (self.page_num as u64)
    }

    /// Unpacks from a u64.
    ///
    /// This is the inverse of [`as_u64`](Self::as_u64).
    #[inline]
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

/// Page header (64 bytes).
///
/// The page header contains metadata about the page including its type,
/// LSN of last modification, checksum, and free space tracking.
///
/// # Layout
///
/// | Bytes | Field | Size | Description |
/// |-------|-------|------|-------------|
/// | 0-3 | magic | 4 | Magic number (PAGE_MAGIC) |
/// | 4 | version | 1 | Page format version |
/// | 5 | page_type | 1 | Type of this page |
/// | 6-7 | flags | 2 | Page flags |
/// | 8-15 | page_id | 8 | Page identifier |
/// | 16-23 | lsn | 8 | LSN of last modification |
/// | 24-27 | checksum | 4 | CRC32 checksum |
/// | 28-29 | free_offset | 2 | Offset to start of free space |
/// | 30-31 | free_size | 2 | Size of contiguous free space |
/// | 32-35 | item_count | 4 | Number of items in this page |
/// | 36-39 | overflow_page | 4 | Next overflow page (if applicable) |
/// | 40-63 | _reserved | 24 | Reserved for future use |
///
/// # Example
///
/// ```
/// use ecsdb_storage::page::{PageHeader, PageId, PageType, PAGE_PAYLOAD_SIZE};
///
/// let header = PageHeader::new(PageId::new(0, 1), PageType::Data);
/// assert_eq!(header.available_space(), PAGE_PAYLOAD_SIZE);
/// assert!(header.validate().is_ok());
/// ```
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[repr(C)]
pub struct PageHeader {
    /// Magic number for validation.
    pub magic: u32,
    /// Page format version.
    pub version: u8,
    /// Type of this page.
    pub page_type: PageType,
    /// Page flags.
    pub flags: PageFlags,
    /// Page identifier.
    pub page_id: PageId,
    /// LSN of last modification.
    pub lsn: Lsn,
    /// CRC32 checksum of page contents.
    pub checksum: u32,
    /// Offset to start of free space.
    pub free_offset: u16,
    /// Size of contiguous free space.
    pub free_size: u16,
    /// Number of items in this page.
    pub item_count: u32,
    /// Next overflow page (if applicable).
    pub overflow_page: u32,
    /// Reserved for future use.
    pub _reserved: [u8; 24],
}

impl PageHeader {
    /// Creates a new page header with the given ID and type.
    ///
    /// The header is initialized with:
    /// - Magic number set to PAGE_MAGIC
    /// - Version set to PAGE_VERSION
    /// - Empty flags
    /// - Zero LSN
    /// - Zero checksum (to be computed later)
    /// - Free space starting after header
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

    /// Validates the page header.
    ///
    /// Checks that:
    /// - Magic number matches PAGE_MAGIC
    /// - Version is not newer than PAGE_VERSION
    ///
    /// # Errors
    ///
    /// Returns [`PageError::InvalidMagic`] if the magic number is wrong,
    /// or [`PageError::UnsupportedVersion`] if the version is too new.
    pub fn validate(&self) -> Result<(), PageError> {
        if self.magic != PAGE_MAGIC {
            return Err(PageError::InvalidMagic(self.magic));
        }
        if self.version > PAGE_VERSION {
            return Err(PageError::UnsupportedVersion(self.version));
        }
        Ok(())
    }

    /// Returns the available space for new items.
    #[inline]
    pub fn available_space(&self) -> usize {
        self.free_size as usize
    }

    /// Checks if the page has enough space for the given size.
    #[inline]
    pub fn has_space(&self, size: usize) -> bool {
        self.free_size as usize >= size
    }

    /// Returns whether this page is dirty (modified in memory).
    #[inline]
    pub fn is_dirty(&self) -> bool {
        self.flags.has(PageFlags::DIRTY)
    }

    /// Marks this page as dirty.
    #[inline]
    pub fn set_dirty(&mut self) {
        self.flags.set(PageFlags::DIRTY);
    }

    /// Clears the dirty flag.
    #[inline]
    pub fn clear_dirty(&mut self) {
        self.flags.clear(PageFlags::DIRTY);
    }

    /// Returns whether this page is pinned (cannot be evicted).
    #[inline]
    pub fn is_pinned(&self) -> bool {
        self.flags.has(PageFlags::PINNED)
    }

    /// Returns whether this page contains compressed data.
    #[inline]
    pub fn is_compressed(&self) -> bool {
        self.flags.has(PageFlags::COMPRESSED)
    }

    /// Returns whether this is a leaf node (for index pages).
    #[inline]
    pub fn is_leaf(&self) -> bool {
        self.flags.has(PageFlags::LEAF)
    }
}

impl Default for PageHeader {
    fn default() -> Self {
        Self::new(PageId::null(), PageType::Free)
    }
}

/// Page flags bitfield.
///
/// Flags are stored as a 16-bit value with individual bits representing
/// different page states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(transparent)]
pub struct PageFlags(u16);

impl PageFlags {
    /// Page is dirty (modified in memory).
    pub const DIRTY: u16 = 0x0001;
    /// Page is pinned (cannot be evicted).
    pub const PINNED: u16 = 0x0002;
    /// Page contains compressed data.
    pub const COMPRESSED: u16 = 0x0004;
    /// Page is a leaf node (for index pages).
    pub const LEAF: u16 = 0x0008;
    /// Page has been checksum verified.
    pub const VERIFIED: u16 = 0x0010;

    /// Creates an empty flags value (no flags set).
    #[inline]
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Creates flags from a raw u16 value.
    #[inline]
    pub const fn from_bits(bits: u16) -> Self {
        Self(bits)
    }

    /// Returns the raw bits.
    #[inline]
    pub const fn bits(&self) -> u16 {
        self.0
    }

    /// Checks if a flag is set.
    #[inline]
    pub const fn has(&self, flag: u16) -> bool {
        (self.0 & flag) != 0
    }

    /// Sets a flag.
    #[inline]
    pub fn set(&mut self, flag: u16) {
        self.0 |= flag;
    }

    /// Clears a flag.
    #[inline]
    pub fn clear(&mut self, flag: u16) {
        self.0 &= !flag;
    }

    /// Toggles a flag.
    #[inline]
    pub fn toggle(&mut self, flag: u16) {
        self.0 ^= flag;
    }

    /// Returns true if no flags are set.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.0 == 0
    }
}

impl Default for PageFlags {
    fn default() -> Self {
        Self::empty()
    }
}

/// Error type for page operations.
#[derive(Debug, thiserror::Error)]
pub enum PageError {
    /// Invalid page magic number.
    #[error("invalid page magic: expected {:#X}, got {:#X}", PAGE_MAGIC, .0)]
    InvalidMagic(u32),

    /// Unsupported page version.
    #[error("unsupported page version: {0}")]
    UnsupportedVersion(u8),

    /// Checksum mismatch.
    #[error("checksum mismatch: expected {expected:#X}, got {actual:#X}")]
    ChecksumMismatch {
        /// Expected checksum value.
        expected: u32,
        /// Actual computed checksum.
        actual: u32,
    },

    /// Page overflow (not enough space).
    #[error("page overflow: need {needed} bytes, have {available}")]
    Overflow {
        /// Bytes needed.
        needed: usize,
        /// Bytes available.
        available: usize,
    },

    /// Corrupted page data.
    #[error("corrupted page: {0}")]
    Corrupted(String),
}

/// Aligns a value up to the next page boundary.
///
/// If the value is already page-aligned, it is returned unchanged.
///
/// # Example
///
/// ```
/// use ecsdb_storage::page::{align_to_page, PAGE_SIZE};
///
/// assert_eq!(align_to_page(0), 0);
/// assert_eq!(align_to_page(1), PAGE_SIZE);
/// assert_eq!(align_to_page(PAGE_SIZE), PAGE_SIZE);
/// assert_eq!(align_to_page(PAGE_SIZE + 1), PAGE_SIZE * 2);
/// ```
#[inline]
pub const fn align_to_page(value: usize) -> usize {
    (value + PAGE_SIZE - 1) & !(PAGE_SIZE - 1)
}

/// Calculates the number of pages needed to store the given number of bytes.
///
/// # Example
///
/// ```
/// use ecsdb_storage::page::{pages_needed, PAGE_SIZE};
///
/// assert_eq!(pages_needed(0), 0);
/// assert_eq!(pages_needed(1), 1);
/// assert_eq!(pages_needed(PAGE_SIZE), 1);
/// assert_eq!(pages_needed(PAGE_SIZE + 1), 2);
/// ```
#[inline]
pub const fn pages_needed(size: usize) -> usize {
    size.div_ceil(PAGE_SIZE)
}

/// Checks if a value is page-aligned.
///
/// # Example
///
/// ```
/// use ecsdb_storage::page::{is_page_aligned, PAGE_SIZE};
///
/// assert!(is_page_aligned(0));
/// assert!(is_page_aligned(PAGE_SIZE));
/// assert!(is_page_aligned(PAGE_SIZE * 2));
/// assert!(!is_page_aligned(1));
/// assert!(!is_page_aligned(PAGE_SIZE + 1));
/// ```
#[inline]
pub const fn is_page_aligned(value: usize) -> bool {
    value & (PAGE_SIZE - 1) == 0
}

/// Calculates the page number for a given byte offset.
///
/// # Example
///
/// ```
/// use ecsdb_storage::page::{page_number_for_offset, PAGE_SIZE};
///
/// assert_eq!(page_number_for_offset(0), 0);
/// assert_eq!(page_number_for_offset(PAGE_SIZE as u64 - 1), 0);
/// assert_eq!(page_number_for_offset(PAGE_SIZE as u64), 1);
/// assert_eq!(page_number_for_offset(PAGE_SIZE as u64 * 5 + 100), 5);
/// ```
#[inline]
pub const fn page_number_for_offset(offset: u64) -> u32 {
    (offset / PAGE_SIZE as u64) as u32
}

/// Calculates the offset within a page for a given byte offset.
///
/// # Example
///
/// ```
/// use ecsdb_storage::page::{offset_within_page, PAGE_SIZE};
///
/// assert_eq!(offset_within_page(0), 0);
/// assert_eq!(offset_within_page(100), 100);
/// assert_eq!(offset_within_page(PAGE_SIZE as u64), 0);
/// assert_eq!(offset_within_page(PAGE_SIZE as u64 + 100), 100);
/// ```
#[inline]
pub const fn offset_within_page(offset: u64) -> usize {
    (offset % PAGE_SIZE as u64) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    // =========================================================================
    // Constants tests
    // =========================================================================

    #[test]
    fn test_page_constants() {
        assert_eq!(PAGE_SIZE, 16 * 1024);
        assert_eq!(PAGE_HEADER_SIZE, 64);
        assert_eq!(PAGE_PAYLOAD_SIZE, PAGE_SIZE - PAGE_HEADER_SIZE);
        assert_eq!(PAGE_MAGIC, 0x4543_5344);
        assert_eq!(PAGE_VERSION, 1);
    }

    #[test]
    fn test_page_size_is_power_of_two() {
        assert!(PAGE_SIZE.is_power_of_two());
    }

    #[test]
    fn test_page_header_size() {
        // PageHeader must be exactly PAGE_HEADER_SIZE bytes for correct memory layout
        assert_eq!(
            std::mem::size_of::<PageHeader>(),
            PAGE_HEADER_SIZE,
            "PageHeader size mismatch: expected {}, got {}",
            PAGE_HEADER_SIZE,
            std::mem::size_of::<PageHeader>()
        );
    }

    // =========================================================================
    // PageType tests
    // =========================================================================

    #[test]
    fn test_page_type_from_u8() {
        assert_eq!(PageType::from(0), PageType::Free);
        assert_eq!(PageType::from(1), PageType::Data);
        assert_eq!(PageType::from(2), PageType::Index);
        assert_eq!(PageType::from(3), PageType::Overflow);
        assert_eq!(PageType::from(4), PageType::Wal);
        assert_eq!(PageType::from(5), PageType::Meta);
        assert_eq!(PageType::from(6), PageType::Bloom);
        assert_eq!(PageType::from(255), PageType::Free); // Unknown maps to Free
    }

    #[test]
    fn test_page_type_display() {
        assert_eq!(format!("{}", PageType::Free), "Free");
        assert_eq!(format!("{}", PageType::Data), "Data");
        assert_eq!(format!("{}", PageType::Index), "Index");
        assert_eq!(format!("{}", PageType::Overflow), "Overflow");
        assert_eq!(format!("{}", PageType::Wal), "WAL");
        assert_eq!(format!("{}", PageType::Meta), "Meta");
        assert_eq!(format!("{}", PageType::Bloom), "Bloom");
    }

    #[test]
    fn test_page_type_serialization() {
        let page_type = PageType::Data;
        let json = serde_json::to_string(&page_type).unwrap();
        let deserialized: PageType = serde_json::from_str(&json).unwrap();
        assert_eq!(page_type, deserialized);
    }

    // =========================================================================
    // PageId tests
    // =========================================================================

    #[test]
    fn test_page_id_new() {
        let id = PageId::new(1, 42);
        assert_eq!(id.file_id, 1);
        assert_eq!(id.page_num, 42);
    }

    #[test]
    fn test_page_id_null() {
        let null = PageId::null();
        assert!(null.is_null());
        assert_eq!(null.file_id, u32::MAX);
        assert_eq!(null.page_num, u32::MAX);
    }

    #[test]
    fn test_page_id_is_not_null() {
        let id = PageId::new(0, 0);
        assert!(!id.is_null());
    }

    #[test]
    fn test_page_id_file_offset() {
        let id = PageId::new(0, 0);
        assert_eq!(id.file_offset(), 0);

        let id = PageId::new(0, 1);
        assert_eq!(id.file_offset(), PAGE_SIZE as u64);

        let id = PageId::new(0, 100);
        assert_eq!(id.file_offset(), 100 * PAGE_SIZE as u64);
    }

    #[test]
    fn test_page_id_next() {
        let id = PageId::new(5, 10);
        let next = id.next();
        assert_eq!(next.file_id, 5);
        assert_eq!(next.page_num, 11);
    }

    #[test]
    fn test_page_id_as_u64() {
        let id = PageId::new(0x1234_5678, 0xABCD_EF01);
        let packed = id.as_u64();
        assert_eq!(packed, 0x1234_5678_ABCD_EF01);
    }

    #[test]
    fn test_page_id_from_u64() {
        let packed: u64 = 0x1234_5678_ABCD_EF01;
        let id = PageId::from_u64(packed);
        assert_eq!(id.file_id, 0x1234_5678);
        assert_eq!(id.page_num, 0xABCD_EF01);
    }

    #[test]
    fn test_page_id_roundtrip() {
        let original = PageId::new(12345, 67890);
        let packed = original.as_u64();
        let unpacked = PageId::from_u64(packed);
        assert_eq!(original, unpacked);
    }

    #[test]
    fn test_page_id_ordering() {
        let id1 = PageId::new(0, 0);
        let id2 = PageId::new(0, 1);
        let id3 = PageId::new(1, 0);
        assert!(id1 < id2);
        assert!(id2 < id3);
    }

    #[test]
    fn test_page_id_display() {
        let id = PageId::new(1, 42);
        assert_eq!(format!("{}", id), "1/42");
    }

    #[test]
    fn test_page_id_debug() {
        let id = PageId::new(1, 42);
        assert_eq!(format!("{:?}", id), "PageId(1/42)");
    }

    #[test]
    fn test_page_id_serialization() {
        let id = PageId::new(100, 200);
        let json = serde_json::to_string(&id).unwrap();
        let deserialized: PageId = serde_json::from_str(&json).unwrap();
        assert_eq!(id, deserialized);
    }

    // =========================================================================
    // PageHeader tests
    // =========================================================================

    #[test]
    fn test_page_header_new() {
        let id = PageId::new(0, 1);
        let header = PageHeader::new(id, PageType::Data);

        assert_eq!(header.magic, PAGE_MAGIC);
        assert_eq!(header.version, PAGE_VERSION);
        assert_eq!(header.page_type, PageType::Data);
        assert!(header.flags.is_empty());
        assert_eq!(header.page_id, id);
        assert_eq!(header.checksum, 0);
        assert_eq!(header.free_offset, PAGE_HEADER_SIZE as u16);
        assert_eq!(header.free_size, PAGE_PAYLOAD_SIZE as u16);
        assert_eq!(header.item_count, 0);
        assert_eq!(header.overflow_page, 0);
    }

    #[test]
    fn test_page_header_default() {
        let header = PageHeader::default();
        assert_eq!(header.page_type, PageType::Free);
        assert!(header.page_id.is_null());
    }

    #[test]
    fn test_page_header_validate_success() {
        let header = PageHeader::new(PageId::new(0, 0), PageType::Data);
        assert!(header.validate().is_ok());
    }

    #[test]
    fn test_page_header_validate_invalid_magic() {
        let mut header = PageHeader::new(PageId::new(0, 0), PageType::Data);
        header.magic = 0xDEADBEEF;
        let result = header.validate();
        assert!(matches!(result, Err(PageError::InvalidMagic(0xDEADBEEF))));
    }

    #[test]
    fn test_page_header_validate_unsupported_version() {
        let mut header = PageHeader::new(PageId::new(0, 0), PageType::Data);
        header.version = PAGE_VERSION + 1;
        let result = header.validate();
        assert!(matches!(
            result,
            Err(PageError::UnsupportedVersion(v)) if v == PAGE_VERSION + 1
        ));
    }

    #[test]
    fn test_page_header_available_space() {
        let header = PageHeader::new(PageId::new(0, 0), PageType::Data);
        assert_eq!(header.available_space(), PAGE_PAYLOAD_SIZE);
    }

    #[test]
    fn test_page_header_has_space() {
        let header = PageHeader::new(PageId::new(0, 0), PageType::Data);
        assert!(header.has_space(1));
        assert!(header.has_space(PAGE_PAYLOAD_SIZE));
        assert!(!header.has_space(PAGE_PAYLOAD_SIZE + 1));
    }

    #[test]
    fn test_page_header_dirty_flag() {
        let mut header = PageHeader::new(PageId::new(0, 0), PageType::Data);
        assert!(!header.is_dirty());

        header.set_dirty();
        assert!(header.is_dirty());

        header.clear_dirty();
        assert!(!header.is_dirty());
    }

    #[test]
    fn test_page_header_serialization() {
        let header = PageHeader::new(PageId::new(1, 2), PageType::Index);
        let json = serde_json::to_string(&header).unwrap();
        let deserialized: PageHeader = serde_json::from_str(&json).unwrap();

        assert_eq!(header.magic, deserialized.magic);
        assert_eq!(header.version, deserialized.version);
        assert_eq!(header.page_type, deserialized.page_type);
        assert_eq!(header.page_id, deserialized.page_id);
    }

    // =========================================================================
    // PageFlags tests
    // =========================================================================

    #[test]
    fn test_page_flags_empty() {
        let flags = PageFlags::empty();
        assert!(flags.is_empty());
        assert_eq!(flags.bits(), 0);
    }

    #[test]
    fn test_page_flags_from_bits() {
        let flags = PageFlags::from_bits(0x0005);
        assert!(flags.has(PageFlags::DIRTY));
        assert!(!flags.has(PageFlags::PINNED));
        assert!(flags.has(PageFlags::COMPRESSED));
    }

    #[test]
    fn test_page_flags_set() {
        let mut flags = PageFlags::empty();
        flags.set(PageFlags::DIRTY);
        assert!(flags.has(PageFlags::DIRTY));
        assert!(!flags.has(PageFlags::PINNED));
    }

    #[test]
    fn test_page_flags_clear() {
        let mut flags = PageFlags::from_bits(PageFlags::DIRTY | PageFlags::PINNED);
        flags.clear(PageFlags::DIRTY);
        assert!(!flags.has(PageFlags::DIRTY));
        assert!(flags.has(PageFlags::PINNED));
    }

    #[test]
    fn test_page_flags_toggle() {
        let mut flags = PageFlags::empty();
        flags.toggle(PageFlags::DIRTY);
        assert!(flags.has(PageFlags::DIRTY));
        flags.toggle(PageFlags::DIRTY);
        assert!(!flags.has(PageFlags::DIRTY));
    }

    #[test]
    fn test_page_flags_default() {
        let flags = PageFlags::default();
        assert!(flags.is_empty());
    }

    #[test]
    fn test_page_flags_serialization() {
        let flags = PageFlags::from_bits(PageFlags::DIRTY | PageFlags::LEAF);
        let json = serde_json::to_string(&flags).unwrap();
        let deserialized: PageFlags = serde_json::from_str(&json).unwrap();
        assert_eq!(flags, deserialized);
    }

    // =========================================================================
    // Alignment utility tests
    // =========================================================================

    #[test]
    fn test_align_to_page() {
        assert_eq!(align_to_page(0), 0);
        assert_eq!(align_to_page(1), PAGE_SIZE);
        assert_eq!(align_to_page(PAGE_SIZE - 1), PAGE_SIZE);
        assert_eq!(align_to_page(PAGE_SIZE), PAGE_SIZE);
        assert_eq!(align_to_page(PAGE_SIZE + 1), PAGE_SIZE * 2);
        assert_eq!(align_to_page(PAGE_SIZE * 3), PAGE_SIZE * 3);
        assert_eq!(align_to_page(PAGE_SIZE * 3 + 1), PAGE_SIZE * 4);
    }

    #[test]
    fn test_pages_needed() {
        assert_eq!(pages_needed(0), 0);
        assert_eq!(pages_needed(1), 1);
        assert_eq!(pages_needed(PAGE_SIZE - 1), 1);
        assert_eq!(pages_needed(PAGE_SIZE), 1);
        assert_eq!(pages_needed(PAGE_SIZE + 1), 2);
        assert_eq!(pages_needed(PAGE_SIZE * 5), 5);
        assert_eq!(pages_needed(PAGE_SIZE * 5 + 1), 6);
    }

    #[test]
    fn test_is_page_aligned() {
        assert!(is_page_aligned(0));
        assert!(is_page_aligned(PAGE_SIZE));
        assert!(is_page_aligned(PAGE_SIZE * 2));
        assert!(is_page_aligned(PAGE_SIZE * 100));
        assert!(!is_page_aligned(1));
        assert!(!is_page_aligned(PAGE_SIZE - 1));
        assert!(!is_page_aligned(PAGE_SIZE + 1));
    }

    #[test]
    fn test_page_number_for_offset() {
        assert_eq!(page_number_for_offset(0), 0);
        assert_eq!(page_number_for_offset(PAGE_SIZE as u64 - 1), 0);
        assert_eq!(page_number_for_offset(PAGE_SIZE as u64), 1);
        assert_eq!(page_number_for_offset(PAGE_SIZE as u64 + 1), 1);
        assert_eq!(page_number_for_offset(PAGE_SIZE as u64 * 5), 5);
        assert_eq!(page_number_for_offset(PAGE_SIZE as u64 * 5 + 100), 5);
    }

    #[test]
    fn test_offset_within_page() {
        assert_eq!(offset_within_page(0), 0);
        assert_eq!(offset_within_page(100), 100);
        assert_eq!(offset_within_page(PAGE_SIZE as u64 - 1), PAGE_SIZE - 1);
        assert_eq!(offset_within_page(PAGE_SIZE as u64), 0);
        assert_eq!(offset_within_page(PAGE_SIZE as u64 + 100), 100);
        assert_eq!(offset_within_page(PAGE_SIZE as u64 * 5 + 500), 500);
    }

    // =========================================================================
    // PageError tests
    // =========================================================================

    #[test]
    fn test_page_error_display() {
        let err = PageError::InvalidMagic(0xDEADBEEF);
        assert!(err.to_string().contains("invalid page magic"));

        let err = PageError::UnsupportedVersion(99);
        assert!(err.to_string().contains("unsupported page version: 99"));

        let err = PageError::ChecksumMismatch {
            expected: 0x1234,
            actual: 0x5678,
        };
        assert!(err.to_string().contains("checksum mismatch"));

        let err = PageError::Overflow {
            needed: 1000,
            available: 500,
        };
        assert!(err.to_string().contains("page overflow"));

        let err = PageError::Corrupted("test error".to_string());
        assert!(err.to_string().contains("corrupted page: test error"));
    }
}
