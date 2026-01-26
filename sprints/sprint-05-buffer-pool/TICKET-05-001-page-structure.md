# TICKET-05-001: Page Structure

## Summary
Implement the 16KB slotted page structure with header, slot array, and free space management for variable-size tuples.

## Priority
**Critical** - Foundation for all page-based storage operations

## Estimated Effort
**5 Story Points** (2-3 days)

## Dependencies
- Sprint 02 (Storage Core Types)

## Description

The slotted page structure is the fundamental unit of storage in ECSdb's buffer pool. Each page is 16KB and uses the slotted page design that allows:
- Variable-size tuples without fragmentation
- Efficient space reclamation through compaction
- Stable tuple identifiers (slot numbers) despite internal movement
- Self-describing format with embedded metadata

### Page Layout

```
+------------------------------------------+
| Page Header (32 bytes)                    |
+------------------------------------------+
| Slot Array (grows downward)               |
| [slot0][slot1][slot2]...                  |
+------------------------------------------+
|                                           |
| Free Space                                |
|                                           |
+------------------------------------------+
| Tuple Data (grows upward from bottom)     |
| ....[tuple2][tuple1][tuple0]              |
+------------------------------------------+
```

### Header Layout (32 bytes)

```
+--------+--------+--------+--------+--------+--------+--------+--------+
| Page ID (8 bytes, LE)                                                 |
+--------+--------+--------+--------+--------+--------+--------+--------+
| Page Type| Flags | Slot Count (2)  | Free Space Start (2)             |
+--------+--------+--------+--------+--------+--------+--------+--------+
| Free Space End (2)| Free Space (2)  | Checksum (4 bytes)              |
+--------+--------+--------+--------+--------+--------+--------+--------+
| LSN (8 bytes, LE)                                                     |
+--------+--------+--------+--------+--------+--------+--------+--------+
```

### Slot Entry (4 bytes each)

```
+--------+--------+--------+--------+
| Offset (2 bytes) | Length (2 bytes)|
+--------+--------+--------+--------+
```

- Offset = 0 indicates a deleted/empty slot
- Offset points to tuple start within page
- Length is the tuple size in bytes

## Technical Specification

### File Location
`ecsdb-storage/src/page/mod.rs`
`ecsdb-storage/src/page/slotted.rs`

### Data Structures

```rust
use std::mem;

/// Page size constant (16KB)
pub const PAGE_SIZE: usize = 16 * 1024;

/// Page header size in bytes
pub const PAGE_HEADER_SIZE: usize = 32;

/// Slot entry size in bytes
pub const SLOT_SIZE: usize = 4;

/// Maximum tuple size (page size - header - one slot)
pub const MAX_TUPLE_SIZE: usize = PAGE_SIZE - PAGE_HEADER_SIZE - SLOT_SIZE;

/// Unique identifier for a page within the database
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PageId(pub u64);

impl PageId {
    pub const INVALID: PageId = PageId(u64::MAX);

    pub fn is_valid(self) -> bool {
        self.0 != u64::MAX
    }

    pub fn as_u64(self) -> u64 {
        self.0
    }
}

/// Types of pages in the database
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PageType {
    /// Free/unallocated page
    Free = 0,
    /// Data page with slotted tuples
    Data = 1,
    /// B-Tree internal node
    BTreeInternal = 2,
    /// B-Tree leaf node
    BTreeLeaf = 3,
    /// Overflow page for large tuples
    Overflow = 4,
    /// Free space map page
    FreeSpaceMap = 5,
}

impl PageType {
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(PageType::Free),
            1 => Some(PageType::Data),
            2 => Some(PageType::BTreeInternal),
            3 => Some(PageType::BTreeLeaf),
            4 => Some(PageType::Overflow),
            5 => Some(PageType::FreeSpaceMap),
            _ => None,
        }
    }
}

/// Page flags
#[derive(Debug, Clone, Copy, Default)]
pub struct PageFlags(u8);

impl PageFlags {
    pub const NONE: PageFlags = PageFlags(0);
    /// Page has been modified
    pub const DIRTY: u8 = 0b0000_0001;
    /// Page is being compacted
    pub const COMPACTING: u8 = 0b0000_0010;
    /// Page is full (hint flag)
    pub const FULL: u8 = 0b0000_0100;

    pub fn new() -> Self {
        Self(0)
    }

    pub fn with_flag(mut self, flag: u8) -> Self {
        self.0 |= flag;
        self
    }

    pub fn clear_flag(&mut self, flag: u8) {
        self.0 &= !flag;
    }

    pub fn has_flag(self, flag: u8) -> bool {
        (self.0 & flag) != 0
    }

    pub fn as_u8(self) -> u8 {
        self.0
    }

    pub fn from_u8(value: u8) -> Self {
        Self(value)
    }
}

/// A slot entry in the slot array
#[derive(Debug, Clone, Copy)]
pub struct SlotEntry {
    /// Offset from page start to tuple data (0 = deleted)
    pub offset: u16,
    /// Length of tuple data in bytes
    pub length: u16,
}

impl SlotEntry {
    pub const EMPTY: SlotEntry = SlotEntry { offset: 0, length: 0 };

    pub fn new(offset: u16, length: u16) -> Self {
        Self { offset, length }
    }

    pub fn is_empty(&self) -> bool {
        self.offset == 0
    }

    pub fn serialize(&self) -> [u8; SLOT_SIZE] {
        let mut buf = [0u8; SLOT_SIZE];
        buf[0..2].copy_from_slice(&self.offset.to_le_bytes());
        buf[2..4].copy_from_slice(&self.length.to_le_bytes());
        buf
    }

    pub fn deserialize(data: &[u8]) -> Self {
        Self {
            offset: u16::from_le_bytes([data[0], data[1]]),
            length: u16::from_le_bytes([data[2], data[3]]),
        }
    }
}

/// A tuple identifier (page + slot)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TupleId {
    pub page_id: PageId,
    pub slot_num: u16,
}

impl TupleId {
    pub fn new(page_id: PageId, slot_num: u16) -> Self {
        Self { page_id, slot_num }
    }
}

/// Page header structure
#[derive(Debug, Clone)]
pub struct PageHeader {
    /// Unique page identifier
    pub page_id: PageId,
    /// Type of this page
    pub page_type: PageType,
    /// Page flags
    pub flags: PageFlags,
    /// Number of slots (including deleted)
    pub slot_count: u16,
    /// Start of free space (end of slot array)
    pub free_space_start: u16,
    /// End of free space (start of tuple data)
    pub free_space_end: u16,
    /// Total free bytes (including fragmented)
    pub free_space: u16,
    /// CRC32 checksum of page contents
    pub checksum: u32,
    /// Log sequence number of last modification
    pub lsn: u64,
}

impl PageHeader {
    pub fn new(page_id: PageId, page_type: PageType) -> Self {
        Self {
            page_id,
            page_type,
            flags: PageFlags::NONE,
            slot_count: 0,
            free_space_start: PAGE_HEADER_SIZE as u16,
            free_space_end: PAGE_SIZE as u16,
            free_space: (PAGE_SIZE - PAGE_HEADER_SIZE) as u16,
            checksum: 0,
            lsn: 0,
        }
    }

    /// Serialize header to bytes
    pub fn serialize(&self, buf: &mut [u8]) {
        buf[0..8].copy_from_slice(&self.page_id.0.to_le_bytes());
        buf[8] = self.page_type as u8;
        buf[9] = self.flags.as_u8();
        buf[10..12].copy_from_slice(&self.slot_count.to_le_bytes());
        buf[12..14].copy_from_slice(&self.free_space_start.to_le_bytes());
        buf[14..16].copy_from_slice(&self.free_space_end.to_le_bytes());
        buf[16..18].copy_from_slice(&self.free_space.to_le_bytes());
        buf[18..22].copy_from_slice(&self.checksum.to_le_bytes());
        buf[22..24].copy_from_slice(&[0u8; 2]); // padding
        buf[24..32].copy_from_slice(&self.lsn.to_le_bytes());
    }

    /// Deserialize header from bytes
    pub fn deserialize(buf: &[u8]) -> Result<Self, PageError> {
        if buf.len() < PAGE_HEADER_SIZE {
            return Err(PageError::BufferTooSmall {
                expected: PAGE_HEADER_SIZE,
                actual: buf.len(),
            });
        }

        let page_type = PageType::from_u8(buf[8])
            .ok_or(PageError::InvalidPageType(buf[8]))?;

        Ok(Self {
            page_id: PageId(u64::from_le_bytes(buf[0..8].try_into().unwrap())),
            page_type,
            flags: PageFlags::from_u8(buf[9]),
            slot_count: u16::from_le_bytes(buf[10..12].try_into().unwrap()),
            free_space_start: u16::from_le_bytes(buf[12..14].try_into().unwrap()),
            free_space_end: u16::from_le_bytes(buf[14..16].try_into().unwrap()),
            free_space: u16::from_le_bytes(buf[16..18].try_into().unwrap()),
            checksum: u32::from_le_bytes(buf[18..22].try_into().unwrap()),
            lsn: u64::from_le_bytes(buf[24..32].try_into().unwrap()),
        })
    }

    /// Calculate contiguous free space (between slot array and tuple data)
    pub fn contiguous_free_space(&self) -> u16 {
        self.free_space_end.saturating_sub(self.free_space_start)
    }
}

/// A 16KB slotted page
pub struct SlottedPage {
    data: Box<[u8; PAGE_SIZE]>,
}

impl SlottedPage {
    /// Create a new empty page
    pub fn new(page_id: PageId, page_type: PageType) -> Self {
        let mut data = Box::new([0u8; PAGE_SIZE]);
        let header = PageHeader::new(page_id, page_type);
        header.serialize(&mut data[..]);
        Self { data }
    }

    /// Create a page from existing data
    pub fn from_bytes(data: [u8; PAGE_SIZE]) -> Self {
        Self { data: Box::new(data) }
    }

    /// Get a reference to the raw page data
    pub fn as_bytes(&self) -> &[u8; PAGE_SIZE] {
        &self.data
    }

    /// Get a mutable reference to the raw page data
    pub fn as_bytes_mut(&mut self) -> &mut [u8; PAGE_SIZE] {
        &mut self.data
    }

    /// Read the page header
    pub fn header(&self) -> Result<PageHeader, PageError> {
        PageHeader::deserialize(&self.data[..])
    }

    /// Write the page header
    pub fn set_header(&mut self, header: &PageHeader) {
        header.serialize(&mut self.data[..]);
    }

    /// Get the number of slots
    pub fn slot_count(&self) -> u16 {
        u16::from_le_bytes([self.data[10], self.data[11]])
    }

    /// Get a slot entry by index
    pub fn get_slot(&self, slot_num: u16) -> Result<SlotEntry, PageError> {
        if slot_num >= self.slot_count() {
            return Err(PageError::SlotOutOfRange {
                slot: slot_num,
                max: self.slot_count(),
            });
        }

        let offset = PAGE_HEADER_SIZE + (slot_num as usize * SLOT_SIZE);
        Ok(SlotEntry::deserialize(&self.data[offset..]))
    }

    /// Set a slot entry
    fn set_slot(&mut self, slot_num: u16, entry: SlotEntry) {
        let offset = PAGE_HEADER_SIZE + (slot_num as usize * SLOT_SIZE);
        self.data[offset..offset + SLOT_SIZE].copy_from_slice(&entry.serialize());
    }

    /// Read tuple data for a slot
    pub fn get_tuple(&self, slot_num: u16) -> Result<&[u8], PageError> {
        let slot = self.get_slot(slot_num)?;
        if slot.is_empty() {
            return Err(PageError::SlotEmpty(slot_num));
        }

        let start = slot.offset as usize;
        let end = start + slot.length as usize;

        if end > PAGE_SIZE {
            return Err(PageError::InvalidSlotOffset {
                slot: slot_num,
                offset: slot.offset,
                length: slot.length,
            });
        }

        Ok(&self.data[start..end])
    }

    /// Get the page ID
    pub fn page_id(&self) -> PageId {
        PageId(u64::from_le_bytes(self.data[0..8].try_into().unwrap()))
    }

    /// Get page type
    pub fn page_type(&self) -> PageType {
        PageType::from_u8(self.data[8]).unwrap_or(PageType::Free)
    }

    /// Get free space start offset
    fn free_space_start(&self) -> u16 {
        u16::from_le_bytes([self.data[12], self.data[13]])
    }

    /// Set free space start offset
    fn set_free_space_start(&mut self, offset: u16) {
        self.data[12..14].copy_from_slice(&offset.to_le_bytes());
    }

    /// Get free space end offset
    fn free_space_end(&self) -> u16 {
        u16::from_le_bytes([self.data[14], self.data[15]])
    }

    /// Set free space end offset
    fn set_free_space_end(&mut self, offset: u16) {
        self.data[14..16].copy_from_slice(&offset.to_le_bytes());
    }

    /// Get total free space
    pub fn free_space(&self) -> u16 {
        u16::from_le_bytes([self.data[16], self.data[17]])
    }

    /// Set total free space
    fn set_free_space(&mut self, space: u16) {
        self.data[16..18].copy_from_slice(&space.to_le_bytes());
    }

    /// Set slot count
    fn set_slot_count(&mut self, count: u16) {
        self.data[10..12].copy_from_slice(&count.to_le_bytes());
    }

    /// Get contiguous free space
    pub fn contiguous_free_space(&self) -> u16 {
        self.free_space_end().saturating_sub(self.free_space_start())
    }

    /// Calculate space needed for a tuple (data + slot entry)
    pub fn space_needed(tuple_len: usize) -> usize {
        tuple_len + SLOT_SIZE
    }

    /// Check if page can accommodate a tuple of given size
    pub fn can_fit(&self, tuple_len: usize) -> bool {
        let needed = Self::space_needed(tuple_len);
        self.contiguous_free_space() as usize >= needed
    }

    /// Update the LSN
    pub fn set_lsn(&mut self, lsn: u64) {
        self.data[24..32].copy_from_slice(&lsn.to_le_bytes());
    }

    /// Get the LSN
    pub fn lsn(&self) -> u64 {
        u64::from_le_bytes(self.data[24..32].try_into().unwrap())
    }

    /// Calculate and set checksum
    pub fn update_checksum(&mut self) {
        self.data[18..22].copy_from_slice(&[0u8; 4]);
        let checksum = crc32fast::hash(&self.data[..]);
        self.data[18..22].copy_from_slice(&checksum.to_le_bytes());
    }

    /// Verify checksum
    pub fn verify_checksum(&self) -> bool {
        let stored = u32::from_le_bytes(self.data[18..22].try_into().unwrap());
        let mut temp = self.data.clone();
        temp[18..22].copy_from_slice(&[0u8; 4]);
        let computed = crc32fast::hash(&temp[..]);
        stored == computed
    }

    /// Iterate over all valid (non-empty) slots
    pub fn iter_tuples(&self) -> impl Iterator<Item = (u16, &[u8])> {
        let slot_count = self.slot_count();
        (0..slot_count).filter_map(move |i| {
            self.get_tuple(i).ok().map(|data| (i, data))
        })
    }
}

/// Errors related to page operations
#[derive(Debug, thiserror::Error)]
pub enum PageError {
    #[error("Buffer too small: expected {expected}, got {actual}")]
    BufferTooSmall { expected: usize, actual: usize },

    #[error("Invalid page type: {0}")]
    InvalidPageType(u8),

    #[error("Slot {slot} out of range (max {max})")]
    SlotOutOfRange { slot: u16, max: u16 },

    #[error("Slot {0} is empty")]
    SlotEmpty(u16),

    #[error("Invalid slot offset: slot {slot}, offset {offset}, length {length}")]
    InvalidSlotOffset { slot: u16, offset: u16, length: u16 },

    #[error("Tuple too large: {size} bytes (max {MAX_TUPLE_SIZE})")]
    TupleTooLarge { size: usize },

    #[error("Page full: need {needed} bytes, have {available}")]
    PageFull { needed: usize, available: usize },

    #[error("Checksum mismatch")]
    ChecksumMismatch,
}
```

## Acceptance Criteria

1. **Page Constants**
   - [ ] PAGE_SIZE is 16KB (16384 bytes)
   - [ ] PAGE_HEADER_SIZE is 32 bytes
   - [ ] SLOT_SIZE is 4 bytes

2. **PageId Type**
   - [ ] PageId wraps u64 with INVALID constant
   - [ ] Implements equality, hashing, ordering

3. **PageType Enum**
   - [ ] All page types defined (Free, Data, BTree*, Overflow, FreeSpaceMap)
   - [ ] from_u8 conversion works correctly

4. **SlotEntry**
   - [ ] 4-byte serialization (2 offset + 2 length)
   - [ ] Empty slot detection (offset == 0)

5. **PageHeader**
   - [ ] All fields properly serialized/deserialized
   - [ ] Little-endian byte order
   - [ ] Checksum field present

6. **SlottedPage**
   - [ ] 16KB backing array
   - [ ] Header read/write operations
   - [ ] Slot array read operations
   - [ ] Tuple data read operations
   - [ ] Free space tracking
   - [ ] LSN tracking
   - [ ] Checksum computation and verification

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_new_page_initialization() {
        let page = SlottedPage::new(PageId(42), PageType::Data);
        let header = page.header().unwrap();

        assert_eq!(header.page_id, PageId(42));
        assert_eq!(header.page_type, PageType::Data);
        assert_eq!(header.slot_count, 0);
        assert_eq!(header.free_space_start, PAGE_HEADER_SIZE as u16);
        assert_eq!(header.free_space_end, PAGE_SIZE as u16);
    }

    #[test]
    fn test_slot_entry_serialization() {
        let entry = SlotEntry::new(1000, 256);
        let bytes = entry.serialize();
        let restored = SlotEntry::deserialize(&bytes);

        assert_eq!(restored.offset, 1000);
        assert_eq!(restored.length, 256);
    }

    #[test]
    fn test_page_type_conversion() {
        for pt in [
            PageType::Free,
            PageType::Data,
            PageType::BTreeInternal,
            PageType::BTreeLeaf,
            PageType::Overflow,
            PageType::FreeSpaceMap,
        ] {
            assert_eq!(PageType::from_u8(pt as u8), Some(pt));
        }
        assert_eq!(PageType::from_u8(255), None);
    }

    #[test]
    fn test_checksum_verification() {
        let mut page = SlottedPage::new(PageId(1), PageType::Data);
        page.update_checksum();
        assert!(page.verify_checksum());

        page.as_bytes_mut()[100] ^= 0xFF;
        assert!(!page.verify_checksum());
    }

    #[test]
    fn test_free_space_calculation() {
        let page = SlottedPage::new(PageId(1), PageType::Data);

        let expected_free = (PAGE_SIZE - PAGE_HEADER_SIZE) as u16;
        assert_eq!(page.free_space(), expected_free);
        assert_eq!(page.contiguous_free_space(), expected_free);
    }

    #[test]
    fn test_page_from_bytes() {
        let mut original = SlottedPage::new(PageId(123), PageType::Data);
        original.set_lsn(999);
        original.update_checksum();

        let bytes = *original.as_bytes();
        let restored = SlottedPage::from_bytes(bytes);

        assert_eq!(restored.page_id(), PageId(123));
        assert_eq!(restored.lsn(), 999);
        assert!(restored.verify_checksum());
    }
}
```

## Dependencies

```toml
# In ecsdb-storage/Cargo.toml
[dependencies]
crc32fast = "1.3"
thiserror = "1.0"
```

## Notes

- 16KB page size balances I/O efficiency with memory overhead
- Slotted page design allows stable TupleIds even when tuples are compacted
- Checksum protects against storage corruption
- LSN enables recovery coordination with WAL
- Free space tracking includes both contiguous and fragmented space
