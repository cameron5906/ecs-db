//! Slotted page implementation for variable-size tuples.
//!
//! This module implements the slotted page structure that supports:
//! - Variable-size tuples without fragmentation
//! - Efficient space reclamation through compaction
//! - Stable tuple identifiers (slot numbers) despite internal movement
//!
//! # Page Layout
//!
//! ```text
//! +------------------------------------------+
//! | Slotted Header (32 bytes)                |
//! +------------------------------------------+
//! | Slot Array (grows downward)              |
//! | [slot0][slot1][slot2]...                 |
//! +------------------------------------------+
//! |                                          |
//! | Free Space                               |
//! |                                          |
//! +------------------------------------------+
//! | Tuple Data (grows upward from bottom)    |
//! | ....[tuple2][tuple1][tuple0]             |
//! +------------------------------------------+
//! ```
//!
//! Implementation: TICKET-05-001

use std::fmt;

use super::{PageId, PAGE_SIZE};

/// Slotted page header size in bytes (32 bytes).
///
/// The header contains:
/// - page_id (8 bytes)
/// - page_type (1 byte)
/// - flags (1 byte)
/// - slot_count (2 bytes)
/// - free_space_start (2 bytes)
/// - free_space_end (2 bytes)
/// - free_space (2 bytes)
/// - checksum (4 bytes)
/// - padding (2 bytes)
/// - lsn (8 bytes)
pub const SLOTTED_HEADER_SIZE: usize = 32;

/// Slot entry size in bytes (4 bytes).
///
/// Each slot contains:
/// - offset (2 bytes): offset from page start to tuple data (0 = deleted)
/// - length (2 bytes): length of tuple data in bytes
pub const SLOT_SIZE: usize = 4;

/// Maximum tuple size in a slotted page.
///
/// This is the maximum payload that can fit in a single page, accounting for
/// the header and at least one slot entry.
pub const MAX_TUPLE_SIZE: usize = PAGE_SIZE - SLOTTED_HEADER_SIZE - SLOT_SIZE;

/// Slotted page type discriminator.
///
/// These types are specific to slotted page usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SlottedPageType {
    /// Free/unallocated page.
    Free = 0,
    /// Data page with entity/component tuples.
    Data = 1,
    /// B-Tree internal node page.
    BTreeInternal = 2,
    /// B-Tree leaf node page.
    BTreeLeaf = 3,
    /// Overflow page for large tuples.
    Overflow = 4,
    /// Free space map page.
    FreeSpaceMap = 5,
}

impl SlottedPageType {
    /// Convert from u8 value.
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Free),
            1 => Some(Self::Data),
            2 => Some(Self::BTreeInternal),
            3 => Some(Self::BTreeLeaf),
            4 => Some(Self::Overflow),
            5 => Some(Self::FreeSpaceMap),
            _ => None,
        }
    }
}

impl fmt::Display for SlottedPageType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Free => write!(f, "Free"),
            Self::Data => write!(f, "Data"),
            Self::BTreeInternal => write!(f, "BTreeInternal"),
            Self::BTreeLeaf => write!(f, "BTreeLeaf"),
            Self::Overflow => write!(f, "Overflow"),
            Self::FreeSpaceMap => write!(f, "FreeSpaceMap"),
        }
    }
}

/// Slotted page flags.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SlottedPageFlags(u8);

impl SlottedPageFlags {
    /// No flags set.
    pub const NONE: SlottedPageFlags = SlottedPageFlags(0);
    /// Page has been modified.
    pub const DIRTY: u8 = 0b0000_0001;
    /// Page is being compacted.
    pub const COMPACTING: u8 = 0b0000_0010;
    /// Page is full (hint flag).
    pub const FULL: u8 = 0b0000_0100;
    /// Page has overflow data.
    pub const HAS_OVERFLOW: u8 = 0b0000_1000;

    /// Create new empty flags.
    pub fn new() -> Self {
        Self(0)
    }

    /// Create flags with a specific flag set.
    pub fn with_flag(mut self, flag: u8) -> Self {
        self.0 |= flag;
        self
    }

    /// Set a flag.
    pub fn set(&mut self, flag: u8) {
        self.0 |= flag;
    }

    /// Clear a flag.
    pub fn clear(&mut self, flag: u8) {
        self.0 &= !flag;
    }

    /// Check if a flag is set.
    pub fn has(self, flag: u8) -> bool {
        (self.0 & flag) != 0
    }

    /// Get raw value.
    pub fn as_u8(self) -> u8 {
        self.0
    }

    /// Create from raw value.
    pub fn from_u8(value: u8) -> Self {
        Self(value)
    }

    /// Check if no flags are set.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// A slot entry in the slot array.
///
/// Each slot describes the location and size of a tuple within the page.
/// A slot with offset 0 indicates a deleted/empty slot that can be reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotEntry {
    /// Offset from page start to tuple data (0 = deleted/empty).
    pub offset: u16,
    /// Length of tuple data in bytes.
    pub length: u16,
}

impl SlotEntry {
    /// An empty/deleted slot entry.
    pub const EMPTY: SlotEntry = SlotEntry {
        offset: 0,
        length: 0,
    };

    /// Create a new slot entry.
    pub fn new(offset: u16, length: u16) -> Self {
        Self { offset, length }
    }

    /// Check if this slot is empty/deleted.
    pub fn is_empty(&self) -> bool {
        self.offset == 0
    }

    /// Serialize to bytes.
    pub fn serialize(&self) -> [u8; SLOT_SIZE] {
        let mut buf = [0u8; SLOT_SIZE];
        buf[0..2].copy_from_slice(&self.offset.to_le_bytes());
        buf[2..4].copy_from_slice(&self.length.to_le_bytes());
        buf
    }

    /// Deserialize from bytes.
    pub fn deserialize(data: &[u8]) -> Self {
        Self {
            offset: u16::from_le_bytes([data[0], data[1]]),
            length: u16::from_le_bytes([data[2], data[3]]),
        }
    }
}

/// A tuple identifier (page + slot).
///
/// This provides a stable identifier for a tuple that remains valid even if
/// the tuple is moved within the page during compaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TupleId {
    /// Page containing the tuple.
    pub page_id: PageId,
    /// Slot number within the page.
    pub slot_num: u16,
}

impl TupleId {
    /// Create a new tuple ID.
    pub fn new(page_id: PageId, slot_num: u16) -> Self {
        Self { page_id, slot_num }
    }

    /// Pack into a u64 for use as a key.
    ///
    /// Upper 48 bits: page_id.as_u64()
    /// Lower 16 bits: slot_num
    pub fn as_u64(&self) -> u64 {
        (self.page_id.as_u64() << 16) | (self.slot_num as u64)
    }
}

impl fmt::Display for TupleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.page_id, self.slot_num)
    }
}

/// Slotted page header (32 bytes).
///
/// # Layout
///
/// | Offset | Field | Size | Description |
/// |--------|-------|------|-------------|
/// | 0-7 | page_id | 8 | Page identifier (packed u64) |
/// | 8 | page_type | 1 | Type of this page |
/// | 9 | flags | 1 | Page flags |
/// | 10-11 | slot_count | 2 | Number of slots |
/// | 12-13 | free_space_start | 2 | End of slot array |
/// | 14-15 | free_space_end | 2 | Start of tuple data |
/// | 16-17 | free_space | 2 | Total free bytes (including fragmented) |
/// | 18-21 | checksum | 4 | CRC32 checksum |
/// | 22-23 | _padding | 2 | Reserved/padding |
/// | 24-31 | lsn | 8 | Log sequence number |
#[derive(Debug, Clone)]
pub struct SlottedPageHeader {
    /// Page identifier.
    pub page_id: PageId,
    /// Type of this page.
    pub page_type: SlottedPageType,
    /// Page flags.
    pub flags: SlottedPageFlags,
    /// Number of slots (including deleted).
    pub slot_count: u16,
    /// Start of free space (end of slot array).
    pub free_space_start: u16,
    /// End of free space (start of tuple data).
    pub free_space_end: u16,
    /// Total free bytes (including fragmented).
    pub free_space: u16,
    /// CRC32 checksum of page contents.
    pub checksum: u32,
    /// Log sequence number of last modification.
    pub lsn: u64,
}

impl SlottedPageHeader {
    /// Create a new slotted page header.
    pub fn new(page_id: PageId, page_type: SlottedPageType) -> Self {
        Self {
            page_id,
            page_type,
            flags: SlottedPageFlags::NONE,
            slot_count: 0,
            free_space_start: SLOTTED_HEADER_SIZE as u16,
            free_space_end: PAGE_SIZE as u16,
            free_space: (PAGE_SIZE - SLOTTED_HEADER_SIZE) as u16,
            checksum: 0,
            lsn: 0,
        }
    }

    /// Serialize header to bytes.
    pub fn serialize(&self, buf: &mut [u8]) {
        buf[0..8].copy_from_slice(&self.page_id.as_u64().to_le_bytes());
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

    /// Deserialize header from bytes.
    pub fn deserialize(buf: &[u8]) -> Result<Self, SlottedPageError> {
        if buf.len() < SLOTTED_HEADER_SIZE {
            return Err(SlottedPageError::BufferTooSmall {
                expected: SLOTTED_HEADER_SIZE,
                actual: buf.len(),
            });
        }

        let page_type = SlottedPageType::from_u8(buf[8]).ok_or(SlottedPageError::InvalidPageType(buf[8]))?;

        Ok(Self {
            page_id: PageId::from_u64(u64::from_le_bytes(buf[0..8].try_into().unwrap())),
            page_type,
            flags: SlottedPageFlags::from_u8(buf[9]),
            slot_count: u16::from_le_bytes(buf[10..12].try_into().unwrap()),
            free_space_start: u16::from_le_bytes(buf[12..14].try_into().unwrap()),
            free_space_end: u16::from_le_bytes(buf[14..16].try_into().unwrap()),
            free_space: u16::from_le_bytes(buf[16..18].try_into().unwrap()),
            checksum: u32::from_le_bytes(buf[18..22].try_into().unwrap()),
            lsn: u64::from_le_bytes(buf[24..32].try_into().unwrap()),
        })
    }

    /// Calculate contiguous free space (between slot array and tuple data).
    pub fn contiguous_free_space(&self) -> u16 {
        self.free_space_end.saturating_sub(self.free_space_start)
    }
}

/// A 16KB slotted page.
///
/// The slotted page structure supports variable-size tuples with efficient
/// space management. Tuples are stored from the bottom of the page growing
/// upward, while the slot array grows downward from just after the header.
pub struct SlottedPage {
    data: Box<[u8; PAGE_SIZE]>,
}

impl SlottedPage {
    /// Create a new empty slotted page.
    pub fn new(page_id: PageId, page_type: SlottedPageType) -> Self {
        let mut data = Box::new([0u8; PAGE_SIZE]);
        let header = SlottedPageHeader::new(page_id, page_type);
        header.serialize(&mut data[..]);
        Self { data }
    }

    /// Create a slotted page from existing data.
    pub fn from_bytes(data: [u8; PAGE_SIZE]) -> Self {
        Self {
            data: Box::new(data),
        }
    }

    /// Get a reference to the raw page data.
    pub fn as_bytes(&self) -> &[u8; PAGE_SIZE] {
        &self.data
    }

    /// Get a mutable reference to the raw page data.
    pub fn as_bytes_mut(&mut self) -> &mut [u8; PAGE_SIZE] {
        &mut self.data
    }

    /// Copy raw data out.
    pub fn to_bytes(&self) -> [u8; PAGE_SIZE] {
        *self.data
    }

    /// Read the page header.
    pub fn header(&self) -> Result<SlottedPageHeader, SlottedPageError> {
        SlottedPageHeader::deserialize(&self.data[..])
    }

    /// Write the page header.
    pub fn set_header(&mut self, header: &SlottedPageHeader) {
        header.serialize(&mut self.data[..]);
    }

    /// Get the page ID.
    pub fn page_id(&self) -> PageId {
        PageId::from_u64(u64::from_le_bytes(self.data[0..8].try_into().unwrap()))
    }

    /// Get page type.
    pub fn page_type(&self) -> SlottedPageType {
        SlottedPageType::from_u8(self.data[8]).unwrap_or(SlottedPageType::Free)
    }

    /// Get the number of slots.
    pub fn slot_count(&self) -> u16 {
        u16::from_le_bytes([self.data[10], self.data[11]])
    }

    /// Set the slot count.
    fn set_slot_count(&mut self, count: u16) {
        self.data[10..12].copy_from_slice(&count.to_le_bytes());
    }

    /// Get free space start offset.
    fn free_space_start(&self) -> u16 {
        u16::from_le_bytes([self.data[12], self.data[13]])
    }

    /// Set free space start offset.
    fn set_free_space_start(&mut self, offset: u16) {
        self.data[12..14].copy_from_slice(&offset.to_le_bytes());
    }

    /// Get free space end offset.
    fn free_space_end(&self) -> u16 {
        u16::from_le_bytes([self.data[14], self.data[15]])
    }

    /// Set free space end offset.
    fn set_free_space_end(&mut self, offset: u16) {
        self.data[14..16].copy_from_slice(&offset.to_le_bytes());
    }

    /// Get total free space.
    pub fn free_space(&self) -> u16 {
        u16::from_le_bytes([self.data[16], self.data[17]])
    }

    /// Set total free space.
    fn set_free_space(&mut self, space: u16) {
        self.data[16..18].copy_from_slice(&space.to_le_bytes());
    }

    /// Get contiguous free space (between slot array and tuple data).
    pub fn contiguous_free_space(&self) -> u16 {
        self.free_space_end().saturating_sub(self.free_space_start())
    }

    /// Calculate space needed for a tuple (data + slot entry).
    pub fn space_needed(tuple_len: usize) -> usize {
        tuple_len + SLOT_SIZE
    }

    /// Check if page can accommodate a tuple of given size.
    pub fn can_fit(&self, tuple_len: usize) -> bool {
        let needed = Self::space_needed(tuple_len);
        self.contiguous_free_space() as usize >= needed
    }

    /// Calculate fragmented space (total free - contiguous free).
    ///
    /// Fragmented space is free space that exists within the tuple data area
    /// due to deleted tuples that haven't been compacted yet.
    pub fn fragmented_space(&self) -> u16 {
        self.free_space().saturating_sub(self.contiguous_free_space())
    }

    /// Check if compaction would be beneficial.
    ///
    /// Returns true if:
    /// - Fragmented space is more than 25% of total free space, AND
    /// - Fragmented space is at least 1KB
    pub fn needs_compaction(&self) -> bool {
        let fragmented = self.fragmented_space();
        let free = self.free_space();
        // Compact if more than 25% of free space is fragmented and at least 1KB
        fragmented >= 1024 && free > 0 && fragmented > free / 4
    }

    /// Get a slot entry by index.
    pub fn get_slot(&self, slot_num: u16) -> Result<SlotEntry, SlottedPageError> {
        if slot_num >= self.slot_count() {
            return Err(SlottedPageError::SlotOutOfRange {
                slot: slot_num,
                max: self.slot_count(),
            });
        }

        let offset = SLOTTED_HEADER_SIZE + (slot_num as usize * SLOT_SIZE);
        Ok(SlotEntry::deserialize(&self.data[offset..]))
    }

    /// Set a slot entry.
    fn set_slot(&mut self, slot_num: u16, entry: SlotEntry) {
        let offset = SLOTTED_HEADER_SIZE + (slot_num as usize * SLOT_SIZE);
        self.data[offset..offset + SLOT_SIZE].copy_from_slice(&entry.serialize());
    }

    /// Read tuple data for a slot.
    pub fn get_tuple(&self, slot_num: u16) -> Result<&[u8], SlottedPageError> {
        let slot = self.get_slot(slot_num)?;
        if slot.is_empty() {
            return Err(SlottedPageError::SlotEmpty(slot_num));
        }

        let start = slot.offset as usize;
        let end = start + slot.length as usize;

        if end > PAGE_SIZE {
            return Err(SlottedPageError::InvalidSlotOffset {
                slot: slot_num,
                offset: slot.offset,
                length: slot.length,
            });
        }

        Ok(&self.data[start..end])
    }

    /// Insert a tuple into the page.
    ///
    /// Returns the slot number where the tuple was inserted.
    pub fn insert(&mut self, tuple: &[u8]) -> Result<u16, SlottedPageError> {
        if tuple.len() > MAX_TUPLE_SIZE {
            return Err(SlottedPageError::TupleTooLarge { size: tuple.len() });
        }

        let needed = Self::space_needed(tuple.len());
        let contiguous = self.contiguous_free_space() as usize;

        if needed > contiguous {
            return Err(SlottedPageError::PageFull {
                needed,
                available: contiguous,
            });
        }

        // Find an empty slot or create a new one
        let slot_num = self.find_or_create_slot()?;

        // Allocate space for tuple (grows from bottom)
        let tuple_end = self.free_space_end();
        let tuple_start = tuple_end - tuple.len() as u16;

        // Copy tuple data
        let start = tuple_start as usize;
        let end = tuple_end as usize;
        self.data[start..end].copy_from_slice(tuple);

        // Update slot
        self.set_slot(slot_num, SlotEntry::new(tuple_start, tuple.len() as u16));

        // Update free space pointers
        self.set_free_space_end(tuple_start);

        // Update total free space
        let current_free = self.free_space();
        self.set_free_space(current_free - needed as u16);

        Ok(slot_num)
    }

    /// Find an empty slot or create a new one.
    fn find_or_create_slot(&mut self) -> Result<u16, SlottedPageError> {
        let slot_count = self.slot_count();

        // Look for an empty slot
        for i in 0..slot_count {
            if let Ok(slot) = self.get_slot(i) {
                if slot.is_empty() {
                    return Ok(i);
                }
            }
        }

        // Create a new slot
        let new_slot_num = slot_count;
        self.set_slot_count(slot_count + 1);

        // Update free space start (slot array grows)
        let new_free_start = SLOTTED_HEADER_SIZE as u16 + (slot_count + 1) * SLOT_SIZE as u16;
        self.set_free_space_start(new_free_start);

        Ok(new_slot_num)
    }

    /// Delete a tuple by marking its slot as empty.
    pub fn delete(&mut self, slot_num: u16) -> Result<(), SlottedPageError> {
        let slot = self.get_slot(slot_num)?;
        if slot.is_empty() {
            return Err(SlottedPageError::SlotEmpty(slot_num));
        }

        // Mark slot as empty
        self.set_slot(slot_num, SlotEntry::EMPTY);

        // Add tuple length to free space (fragmented)
        let current_free = self.free_space();
        self.set_free_space(current_free + slot.length);

        Ok(())
    }

    /// Update a tuple in place if it fits, otherwise relocate.
    pub fn update(&mut self, slot_num: u16, new_data: &[u8]) -> Result<(), SlottedPageError> {
        let slot = self.get_slot(slot_num)?;
        if slot.is_empty() {
            return Err(SlottedPageError::SlotEmpty(slot_num));
        }

        if new_data.len() > MAX_TUPLE_SIZE {
            return Err(SlottedPageError::TupleTooLarge {
                size: new_data.len(),
            });
        }

        // If new data fits in old space, update in place
        if new_data.len() <= slot.length as usize {
            let start = slot.offset as usize;
            self.data[start..start + new_data.len()].copy_from_slice(new_data);

            // Update slot length if smaller
            if new_data.len() < slot.length as usize {
                self.set_slot(slot_num, SlotEntry::new(slot.offset, new_data.len() as u16));
                // Add freed space to total
                let freed = slot.length - new_data.len() as u16;
                let current_free = self.free_space();
                self.set_free_space(current_free + freed);
            }
            return Ok(());
        }

        // Need more space - delete and reinsert
        self.delete(slot_num)?;

        // Check if we have enough contiguous space
        let needed = new_data.len();
        let contiguous = self.contiguous_free_space() as usize;

        if needed > contiguous {
            // Compact first
            self.compact()?;
        }

        // Now insert at the same slot
        let tuple_end = self.free_space_end();
        let tuple_start = tuple_end - new_data.len() as u16;

        let start = tuple_start as usize;
        let end = tuple_end as usize;
        self.data[start..end].copy_from_slice(new_data);

        self.set_slot(slot_num, SlotEntry::new(tuple_start, new_data.len() as u16));
        self.set_free_space_end(tuple_start);

        // Adjust free space (we already added slot.length when deleting)
        let current_free = self.free_space();
        self.set_free_space(current_free - new_data.len() as u16);

        Ok(())
    }

    /// Compact the page by removing fragmented space.
    pub fn compact(&mut self) -> Result<(), SlottedPageError> {
        let slot_count = self.slot_count();
        if slot_count == 0 {
            return Ok(());
        }

        // Collect all valid tuples with their slot numbers
        let mut tuples: Vec<(u16, Vec<u8>)> = Vec::new();
        for i in 0..slot_count {
            if let Ok(slot) = self.get_slot(i) {
                if !slot.is_empty() {
                    if let Ok(data) = self.get_tuple(i) {
                        tuples.push((i, data.to_vec()));
                    }
                }
            }
        }

        // Reset tuple area
        let mut tuple_end = PAGE_SIZE as u16;

        // Rewrite tuples from bottom
        for (slot_num, tuple_data) in tuples {
            let tuple_start = tuple_end - tuple_data.len() as u16;
            let start = tuple_start as usize;
            let end = tuple_end as usize;
            self.data[start..end].copy_from_slice(&tuple_data);

            self.set_slot(slot_num, SlotEntry::new(tuple_start, tuple_data.len() as u16));
            tuple_end = tuple_start;
        }

        // Update free space end
        self.set_free_space_end(tuple_end);

        // Recalculate free space (now all contiguous)
        let free_start = self.free_space_start();
        self.set_free_space(tuple_end - free_start);

        Ok(())
    }

    /// Get the LSN.
    pub fn lsn(&self) -> u64 {
        u64::from_le_bytes(self.data[24..32].try_into().unwrap())
    }

    /// Set the LSN.
    pub fn set_lsn(&mut self, lsn: u64) {
        self.data[24..32].copy_from_slice(&lsn.to_le_bytes());
    }

    /// Calculate and set checksum.
    pub fn update_checksum(&mut self) {
        // Zero out checksum field before computing
        self.data[18..22].copy_from_slice(&[0u8; 4]);
        let checksum = crc32fast::hash(&self.data[..]);
        self.data[18..22].copy_from_slice(&checksum.to_le_bytes());
    }

    /// Verify checksum.
    pub fn verify_checksum(&self) -> bool {
        let stored = u32::from_le_bytes(self.data[18..22].try_into().unwrap());
        let mut temp = *self.data;
        temp[18..22].copy_from_slice(&[0u8; 4]);
        let computed = crc32fast::hash(&temp[..]);
        stored == computed
    }

    /// Iterate over all valid (non-empty) tuples.
    pub fn iter_tuples(&self) -> impl Iterator<Item = (u16, &[u8])> {
        let slot_count = self.slot_count();
        (0..slot_count).filter_map(move |i| self.get_tuple(i).ok().map(|data| (i, data)))
    }

    /// Count the number of valid (non-empty) tuples.
    pub fn tuple_count(&self) -> usize {
        let slot_count = self.slot_count();
        (0..slot_count)
            .filter(|&i| {
                self.get_slot(i)
                    .map(|s| !s.is_empty())
                    .unwrap_or(false)
            })
            .count()
    }

    /// Get statistics about the page.
    pub fn stats(&self) -> PageStats {
        let slot_count = self.slot_count();
        let mut tuple_count = 0u16;
        let mut tuple_bytes = 0usize;

        for i in 0..slot_count {
            if let Ok(slot) = self.get_slot(i) {
                if !slot.is_empty() {
                    tuple_count += 1;
                    tuple_bytes += slot.length as usize;
                }
            }
        }

        PageStats {
            page_id: self.page_id(),
            page_type: self.page_type(),
            slot_count,
            tuple_count,
            tuple_bytes,
            free_space: self.free_space() as usize,
            contiguous_free: self.contiguous_free_space() as usize,
            fragmented_space: self.fragmented_space() as usize,
        }
    }
}

impl Clone for SlottedPage {
    fn clone(&self) -> Self {
        Self {
            data: self.data.clone(),
        }
    }
}

impl fmt::Debug for SlottedPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlottedPage")
            .field("page_id", &self.page_id())
            .field("page_type", &self.page_type())
            .field("slot_count", &self.slot_count())
            .field("free_space", &self.free_space())
            .field("contiguous_free", &self.contiguous_free_space())
            .finish()
    }
}

/// Statistics about a slotted page.
#[derive(Debug, Clone)]
pub struct PageStats {
    /// Page identifier.
    pub page_id: PageId,
    /// Type of page.
    pub page_type: SlottedPageType,
    /// Number of slots (including empty).
    pub slot_count: u16,
    /// Number of valid tuples.
    pub tuple_count: u16,
    /// Total bytes used by tuple data.
    pub tuple_bytes: usize,
    /// Total free space (including fragmented).
    pub free_space: usize,
    /// Contiguous free space available.
    pub contiguous_free: usize,
    /// Fragmented (non-contiguous) free space.
    pub fragmented_space: usize,
}

impl PageStats {
    /// Calculate page utilization (0.0 - 1.0).
    ///
    /// This measures how much of the page is used by actual tuple data
    /// and metadata (header + slots).
    pub fn utilization(&self) -> f64 {
        let used = self.tuple_bytes + (self.slot_count as usize * SLOT_SIZE) + SLOTTED_HEADER_SIZE;
        used as f64 / PAGE_SIZE as f64
    }

    /// Calculate fill ratio (0.0 - 1.0).
    ///
    /// This measures what fraction of available space is used.
    pub fn fill_ratio(&self) -> f64 {
        let available = PAGE_SIZE - SLOTTED_HEADER_SIZE;
        let used = self.tuple_bytes + (self.slot_count as usize * SLOT_SIZE);
        used as f64 / available as f64
    }

    /// Calculate fragmentation ratio (0.0 - 1.0).
    ///
    /// Returns the fraction of free space that is fragmented.
    pub fn fragmentation_ratio(&self) -> f64 {
        if self.free_space == 0 {
            0.0
        } else {
            self.fragmented_space as f64 / self.free_space as f64
        }
    }
}

/// Builder for efficiently inserting multiple tuples into a page.
///
/// This provides a convenient interface for bulk loading data into a page,
/// automatically handling page full conditions.
pub struct PageBuilder {
    page: SlottedPage,
}

impl PageBuilder {
    /// Create a new PageBuilder for a data page.
    pub fn new(page_id: PageId) -> Self {
        Self {
            page: SlottedPage::new(page_id, SlottedPageType::Data),
        }
    }

    /// Create a PageBuilder with a specific page type.
    pub fn with_type(page_id: PageId, page_type: SlottedPageType) -> Self {
        Self {
            page: SlottedPage::new(page_id, page_type),
        }
    }

    /// Try to insert a tuple into the page.
    ///
    /// Returns true if the tuple was inserted, false if the page is full.
    pub fn try_insert(&mut self, tuple: &[u8]) -> bool {
        self.page.insert(tuple).is_ok()
    }

    /// Insert a tuple, returning the slot number.
    ///
    /// Returns None if the page is full.
    pub fn insert(&mut self, tuple: &[u8]) -> Option<u16> {
        self.page.insert(tuple).ok()
    }

    /// Get the remaining contiguous space in the page.
    pub fn remaining_space(&self) -> usize {
        self.page.contiguous_free_space() as usize
    }

    /// Check if the page can fit a tuple of the given size.
    pub fn can_fit(&self, tuple_len: usize) -> bool {
        self.page.can_fit(tuple_len)
    }

    /// Get the current number of tuples in the page.
    pub fn tuple_count(&self) -> usize {
        self.page.tuple_count()
    }

    /// Build the final page, updating the checksum.
    pub fn build(mut self) -> SlottedPage {
        self.page.update_checksum();
        self.page
    }

    /// Build the page without updating the checksum.
    pub fn build_unchecked(self) -> SlottedPage {
        self.page
    }
}

/// Errors related to slotted page operations.
#[derive(Debug, thiserror::Error)]
pub enum SlottedPageError {
    /// Buffer too small for header.
    #[error("buffer too small: expected {expected}, got {actual}")]
    BufferTooSmall {
        /// Expected size.
        expected: usize,
        /// Actual size.
        actual: usize,
    },

    /// Invalid page type.
    #[error("invalid page type: {0}")]
    InvalidPageType(u8),

    /// Slot number out of range.
    #[error("slot {slot} out of range (max {max})")]
    SlotOutOfRange {
        /// Requested slot.
        slot: u16,
        /// Maximum valid slot.
        max: u16,
    },

    /// Slot is empty/deleted.
    #[error("slot {0} is empty")]
    SlotEmpty(u16),

    /// Invalid slot offset/length.
    #[error("invalid slot offset: slot {slot}, offset {offset}, length {length}")]
    InvalidSlotOffset {
        /// Slot number.
        slot: u16,
        /// Offset value.
        offset: u16,
        /// Length value.
        length: u16,
    },

    /// Tuple too large for page.
    #[error("tuple too large: {size} bytes (max {MAX_TUPLE_SIZE})")]
    TupleTooLarge {
        /// Tuple size.
        size: usize,
    },

    /// Page full (not enough space).
    #[error("page full: need {needed} bytes, have {available}")]
    PageFull {
        /// Bytes needed.
        needed: usize,
        /// Bytes available.
        available: usize,
    },

    /// Checksum mismatch.
    #[error("checksum mismatch")]
    ChecksumMismatch,
}

#[cfg(test)]
mod tests {
    use super::*;

    // =========================================================================
    // Constants tests
    // =========================================================================

    #[test]
    fn test_slotted_constants() {
        assert_eq!(PAGE_SIZE, 16 * 1024);
        assert_eq!(SLOTTED_HEADER_SIZE, 32);
        assert_eq!(SLOT_SIZE, 4);
        assert_eq!(MAX_TUPLE_SIZE, PAGE_SIZE - SLOTTED_HEADER_SIZE - SLOT_SIZE);
    }

    // =========================================================================
    // SlottedPageType tests
    // =========================================================================

    #[test]
    fn test_slotted_page_type_from_u8() {
        assert_eq!(SlottedPageType::from_u8(0), Some(SlottedPageType::Free));
        assert_eq!(SlottedPageType::from_u8(1), Some(SlottedPageType::Data));
        assert_eq!(SlottedPageType::from_u8(2), Some(SlottedPageType::BTreeInternal));
        assert_eq!(SlottedPageType::from_u8(3), Some(SlottedPageType::BTreeLeaf));
        assert_eq!(SlottedPageType::from_u8(4), Some(SlottedPageType::Overflow));
        assert_eq!(SlottedPageType::from_u8(5), Some(SlottedPageType::FreeSpaceMap));
        assert_eq!(SlottedPageType::from_u8(255), None);
    }

    #[test]
    fn test_slotted_page_type_display() {
        assert_eq!(format!("{}", SlottedPageType::Free), "Free");
        assert_eq!(format!("{}", SlottedPageType::Data), "Data");
        assert_eq!(format!("{}", SlottedPageType::BTreeInternal), "BTreeInternal");
    }

    // =========================================================================
    // SlottedPageFlags tests
    // =========================================================================

    #[test]
    fn test_slotted_page_flags() {
        let mut flags = SlottedPageFlags::new();
        assert!(flags.is_empty());

        flags.set(SlottedPageFlags::DIRTY);
        assert!(flags.has(SlottedPageFlags::DIRTY));
        assert!(!flags.has(SlottedPageFlags::FULL));

        flags.clear(SlottedPageFlags::DIRTY);
        assert!(!flags.has(SlottedPageFlags::DIRTY));
    }

    #[test]
    fn test_slotted_page_flags_with_flag() {
        let flags = SlottedPageFlags::NONE
            .with_flag(SlottedPageFlags::DIRTY)
            .with_flag(SlottedPageFlags::FULL);

        assert!(flags.has(SlottedPageFlags::DIRTY));
        assert!(flags.has(SlottedPageFlags::FULL));
    }

    // =========================================================================
    // SlotEntry tests
    // =========================================================================

    #[test]
    fn test_slot_entry_new() {
        let entry = SlotEntry::new(1000, 256);
        assert_eq!(entry.offset, 1000);
        assert_eq!(entry.length, 256);
        assert!(!entry.is_empty());
    }

    #[test]
    fn test_slot_entry_empty() {
        let entry = SlotEntry::EMPTY;
        assert!(entry.is_empty());
        assert_eq!(entry.offset, 0);
        assert_eq!(entry.length, 0);
    }

    #[test]
    fn test_slot_entry_serialization() {
        let entry = SlotEntry::new(1000, 256);
        let bytes = entry.serialize();
        let restored = SlotEntry::deserialize(&bytes);

        assert_eq!(restored.offset, 1000);
        assert_eq!(restored.length, 256);
    }

    // =========================================================================
    // TupleId tests
    // =========================================================================

    #[test]
    fn test_tuple_id_new() {
        let page_id = PageId::new(1, 42);
        let tuple_id = TupleId::new(page_id, 5);

        assert_eq!(tuple_id.page_id, page_id);
        assert_eq!(tuple_id.slot_num, 5);
    }

    #[test]
    fn test_tuple_id_display() {
        let page_id = PageId::new(1, 42);
        let tuple_id = TupleId::new(page_id, 5);
        assert_eq!(format!("{}", tuple_id), "1/42:5");
    }

    // =========================================================================
    // SlottedPageHeader tests
    // =========================================================================

    #[test]
    fn test_slotted_page_header_new() {
        let page_id = PageId::new(0, 42);
        let header = SlottedPageHeader::new(page_id, SlottedPageType::Data);

        assert_eq!(header.page_id, page_id);
        assert_eq!(header.page_type, SlottedPageType::Data);
        assert!(header.flags.is_empty());
        assert_eq!(header.slot_count, 0);
        assert_eq!(header.free_space_start, SLOTTED_HEADER_SIZE as u16);
        assert_eq!(header.free_space_end, PAGE_SIZE as u16);
    }

    #[test]
    fn test_slotted_page_header_serialization() {
        let page_id = PageId::new(1, 100);
        let mut header = SlottedPageHeader::new(page_id, SlottedPageType::Data);
        header.lsn = 999;
        header.slot_count = 5;

        let mut buf = [0u8; SLOTTED_HEADER_SIZE];
        header.serialize(&mut buf);

        let restored = SlottedPageHeader::deserialize(&buf).unwrap();
        assert_eq!(restored.page_id, page_id);
        assert_eq!(restored.page_type, SlottedPageType::Data);
        assert_eq!(restored.lsn, 999);
        assert_eq!(restored.slot_count, 5);
    }

    #[test]
    fn test_slotted_page_header_contiguous_free_space() {
        let header = SlottedPageHeader::new(PageId::new(0, 0), SlottedPageType::Data);
        let expected = PAGE_SIZE as u16 - SLOTTED_HEADER_SIZE as u16;
        assert_eq!(header.contiguous_free_space(), expected);
    }

    // =========================================================================
    // SlottedPage basic tests
    // =========================================================================

    #[test]
    fn test_slotted_page_new() {
        let page = SlottedPage::new(PageId::new(0, 42), SlottedPageType::Data);
        let header = page.header().unwrap();

        assert_eq!(header.page_id, PageId::new(0, 42));
        assert_eq!(header.page_type, SlottedPageType::Data);
        assert_eq!(header.slot_count, 0);
        assert_eq!(header.free_space_start, SLOTTED_HEADER_SIZE as u16);
        assert_eq!(header.free_space_end, PAGE_SIZE as u16);
    }

    #[test]
    fn test_slotted_page_from_bytes() {
        let original = SlottedPage::new(PageId::new(1, 123), SlottedPageType::Data);
        let bytes = original.to_bytes();
        let restored = SlottedPage::from_bytes(bytes);

        assert_eq!(restored.page_id(), PageId::new(1, 123));
        assert_eq!(restored.page_type(), SlottedPageType::Data);
    }

    #[test]
    fn test_slotted_page_free_space() {
        let page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);
        let expected = PAGE_SIZE - SLOTTED_HEADER_SIZE;
        assert_eq!(page.free_space() as usize, expected);
        assert_eq!(page.contiguous_free_space() as usize, expected);
    }

    // =========================================================================
    // SlottedPage insert/get tests
    // =========================================================================

    #[test]
    fn test_slotted_page_insert_single() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);
        let data = b"Hello, World!";

        let slot = page.insert(data).unwrap();
        assert_eq!(slot, 0);
        assert_eq!(page.slot_count(), 1);

        let retrieved = page.get_tuple(slot).unwrap();
        assert_eq!(retrieved, data);
    }

    #[test]
    fn test_slotted_page_insert_multiple() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        let slot0 = page.insert(b"First").unwrap();
        let slot1 = page.insert(b"Second").unwrap();
        let slot2 = page.insert(b"Third").unwrap();

        assert_eq!(slot0, 0);
        assert_eq!(slot1, 1);
        assert_eq!(slot2, 2);
        assert_eq!(page.slot_count(), 3);

        assert_eq!(page.get_tuple(0).unwrap(), b"First");
        assert_eq!(page.get_tuple(1).unwrap(), b"Second");
        assert_eq!(page.get_tuple(2).unwrap(), b"Third");
    }

    #[test]
    fn test_slotted_page_insert_large() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);
        let large_data = vec![0xABu8; 8000];

        let slot = page.insert(&large_data).unwrap();
        let retrieved = page.get_tuple(slot).unwrap();
        assert_eq!(retrieved, &large_data[..]);
    }

    #[test]
    fn test_slotted_page_insert_too_large() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);
        let too_large = vec![0u8; MAX_TUPLE_SIZE + 1];

        let result = page.insert(&too_large);
        assert!(matches!(result, Err(SlottedPageError::TupleTooLarge { .. })));
    }

    #[test]
    fn test_slotted_page_insert_page_full() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        // Fill the page with large tuples
        let large_data = vec![0u8; 4000];
        while page.can_fit(large_data.len()) {
            page.insert(&large_data).unwrap();
        }

        let result = page.insert(&large_data);
        assert!(matches!(result, Err(SlottedPageError::PageFull { .. })));
    }

    // =========================================================================
    // SlottedPage delete tests
    // =========================================================================

    #[test]
    fn test_slotted_page_delete() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        page.insert(b"First").unwrap();
        let slot1 = page.insert(b"Second").unwrap();
        page.insert(b"Third").unwrap();

        page.delete(slot1).unwrap();

        // Slot 1 should now be empty
        let result = page.get_tuple(slot1);
        assert!(matches!(result, Err(SlottedPageError::SlotEmpty(1))));

        // Other slots still valid
        assert_eq!(page.get_tuple(0).unwrap(), b"First");
        assert_eq!(page.get_tuple(2).unwrap(), b"Third");
    }

    #[test]
    fn test_slotted_page_delete_reuse_slot() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        page.insert(b"First").unwrap();
        let slot1 = page.insert(b"Second").unwrap();
        page.insert(b"Third").unwrap();

        page.delete(slot1).unwrap();

        // Insert should reuse slot 1
        let new_slot = page.insert(b"New").unwrap();
        assert_eq!(new_slot, slot1);
        assert_eq!(page.get_tuple(new_slot).unwrap(), b"New");
    }

    // =========================================================================
    // SlottedPage update tests
    // =========================================================================

    #[test]
    fn test_slotted_page_update_smaller() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        let slot = page.insert(b"Hello, World!").unwrap();
        page.update(slot, b"Hi!").unwrap();

        assert_eq!(page.get_tuple(slot).unwrap(), b"Hi!");
    }

    #[test]
    fn test_slotted_page_update_same_size() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        let slot = page.insert(b"AAAA").unwrap();
        page.update(slot, b"BBBB").unwrap();

        assert_eq!(page.get_tuple(slot).unwrap(), b"BBBB");
    }

    #[test]
    fn test_slotted_page_update_larger() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        let slot = page.insert(b"Hi!").unwrap();
        page.update(slot, b"Hello, World!").unwrap();

        assert_eq!(page.get_tuple(slot).unwrap(), b"Hello, World!");
    }

    // =========================================================================
    // SlottedPage compaction tests
    // =========================================================================

    #[test]
    fn test_slotted_page_compact() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        // Insert several tuples
        page.insert(b"AAAA").unwrap();
        let slot1 = page.insert(b"BBBBBBBB").unwrap();
        page.insert(b"CCCC").unwrap();

        // Delete middle tuple to create fragmentation
        page.delete(slot1).unwrap();

        let free_before = page.free_space();
        let contiguous_before = page.contiguous_free_space();

        // Compact
        page.compact().unwrap();

        // Free space should be the same, but now all contiguous
        assert_eq!(page.free_space(), free_before);
        assert!(page.contiguous_free_space() > contiguous_before);

        // Data should still be accessible
        assert_eq!(page.get_tuple(0).unwrap(), b"AAAA");
        assert_eq!(page.get_tuple(2).unwrap(), b"CCCC");
    }

    // =========================================================================
    // SlottedPage checksum tests
    // =========================================================================

    #[test]
    fn test_slotted_page_checksum() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);
        page.insert(b"Test data").unwrap();

        page.update_checksum();
        assert!(page.verify_checksum());
    }

    #[test]
    fn test_slotted_page_checksum_corrupted() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);
        page.insert(b"Test data").unwrap();
        page.update_checksum();

        // Corrupt the data
        page.as_bytes_mut()[100] ^= 0xFF;

        assert!(!page.verify_checksum());
    }

    // =========================================================================
    // SlottedPage LSN tests
    // =========================================================================

    #[test]
    fn test_slotted_page_lsn() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        assert_eq!(page.lsn(), 0);

        page.set_lsn(12345);
        assert_eq!(page.lsn(), 12345);
    }

    // =========================================================================
    // SlottedPage iterator tests
    // =========================================================================

    #[test]
    fn test_slotted_page_iter_tuples() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        page.insert(b"First").unwrap();
        page.insert(b"Second").unwrap();
        let slot2 = page.insert(b"Third").unwrap();
        page.delete(slot2).unwrap();

        let tuples: Vec<_> = page.iter_tuples().collect();
        assert_eq!(tuples.len(), 2);
        assert_eq!(tuples[0], (0, &b"First"[..]));
        assert_eq!(tuples[1], (1, &b"Second"[..]));
    }

    #[test]
    fn test_slotted_page_tuple_count() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        page.insert(b"First").unwrap();
        page.insert(b"Second").unwrap();
        let slot2 = page.insert(b"Third").unwrap();

        assert_eq!(page.tuple_count(), 3);

        page.delete(slot2).unwrap();
        assert_eq!(page.tuple_count(), 2);
    }

    // =========================================================================
    // SlottedPage can_fit tests
    // =========================================================================

    #[test]
    fn test_slotted_page_can_fit() {
        let page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        assert!(page.can_fit(100));
        assert!(page.can_fit(MAX_TUPLE_SIZE - SLOT_SIZE));
        assert!(!page.can_fit(PAGE_SIZE)); // Too large
    }

    #[test]
    fn test_slotted_page_space_needed() {
        assert_eq!(SlottedPage::space_needed(100), 100 + SLOT_SIZE);
        assert_eq!(SlottedPage::space_needed(0), SLOT_SIZE);
    }

    // =========================================================================
    // SlottedPage error tests
    // =========================================================================

    #[test]
    fn test_slot_out_of_range() {
        let page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        let result = page.get_slot(0);
        assert!(matches!(result, Err(SlottedPageError::SlotOutOfRange { slot: 0, max: 0 })));
    }

    #[test]
    fn test_slotted_page_debug() {
        let page = SlottedPage::new(PageId::new(1, 42), SlottedPageType::Data);
        let debug_str = format!("{:?}", page);
        assert!(debug_str.contains("SlottedPage"));
        assert!(debug_str.contains("page_id"));
    }

    #[test]
    fn test_slotted_page_clone() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);
        page.insert(b"Test").unwrap();

        let cloned = page.clone();
        assert_eq!(cloned.page_id(), page.page_id());
        assert_eq!(cloned.get_tuple(0).unwrap(), page.get_tuple(0).unwrap());
    }

    // =========================================================================
    // Fragmented space tests
    // =========================================================================

    #[test]
    fn test_fragmented_space_empty_page() {
        let page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);
        assert_eq!(page.fragmented_space(), 0);
    }

    #[test]
    fn test_fragmented_space_after_delete() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        page.insert(b"First tuple").unwrap();
        let slot1 = page.insert(b"Second tuple to delete").unwrap();
        page.insert(b"Third tuple").unwrap();

        // Before delete: no fragmentation
        assert_eq!(page.fragmented_space(), 0);

        // Delete middle tuple
        page.delete(slot1).unwrap();

        // After delete: fragmented space should equal deleted tuple length
        assert!(page.fragmented_space() > 0);
    }

    #[test]
    fn test_fragmented_space_after_compact() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        page.insert(b"First").unwrap();
        let slot1 = page.insert(b"Second").unwrap();
        page.insert(b"Third").unwrap();

        page.delete(slot1).unwrap();
        assert!(page.fragmented_space() > 0);

        page.compact().unwrap();
        assert_eq!(page.fragmented_space(), 0);
    }

    // =========================================================================
    // Needs compaction tests
    // =========================================================================

    #[test]
    fn test_needs_compaction_empty_page() {
        let page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);
        assert!(!page.needs_compaction());
    }

    #[test]
    fn test_needs_compaction_small_fragmentation() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        // Insert small tuples and delete one
        page.insert(b"Small").unwrap();
        let slot1 = page.insert(b"Delete").unwrap();
        page.insert(b"Keep").unwrap();

        page.delete(slot1).unwrap();

        // Small fragmentation (< 1KB) should not trigger compaction
        assert!(!page.needs_compaction());
    }

    #[test]
    fn test_needs_compaction_large_fragmentation() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        // Fill most of the page so that fragmented space becomes > 25% of free space
        let large_data = vec![0u8; 3000];
        page.insert(&large_data).unwrap();
        let slot1 = page.insert(&large_data).unwrap();
        let slot2 = page.insert(&large_data).unwrap();
        page.insert(&large_data).unwrap();

        // Delete two tuples to create significant fragmentation (6KB)
        page.delete(slot1).unwrap();
        page.delete(slot2).unwrap();

        // Fragmented space is now ~6KB
        // Free space is ~6KB + some contiguous space
        // 6KB fragmented / ~8KB total free > 25%, so compaction should be needed
        let fragmented = page.fragmented_space();
        let free = page.free_space();

        // Verify our test setup: fragmented >= 1024 and fragmented > free/4
        assert!(fragmented >= 1024, "fragmented={} should be >= 1024", fragmented);
        assert!(page.needs_compaction(), "fragmented={}, free={}, need fragmented > {}", fragmented, free, free/4);
    }

    // =========================================================================
    // PageStats tests
    // =========================================================================

    #[test]
    fn test_page_stats_empty() {
        let page = SlottedPage::new(PageId::new(0, 42), SlottedPageType::Data);
        let stats = page.stats();

        assert_eq!(stats.page_id, PageId::new(0, 42));
        assert_eq!(stats.page_type, SlottedPageType::Data);
        assert_eq!(stats.slot_count, 0);
        assert_eq!(stats.tuple_count, 0);
        assert_eq!(stats.tuple_bytes, 0);
        assert!(stats.free_space > 0);
        assert_eq!(stats.fragmented_space, 0);
    }

    #[test]
    fn test_page_stats_with_tuples() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        page.insert(b"tuple one").unwrap();  // 9 bytes
        page.insert(b"tuple two").unwrap();  // 9 bytes
        page.insert(b"tuple three").unwrap(); // 11 bytes

        let stats = page.stats();

        assert_eq!(stats.slot_count, 3);
        assert_eq!(stats.tuple_count, 3);
        assert_eq!(stats.tuple_bytes, 9 + 9 + 11);
    }

    #[test]
    fn test_page_stats_utilization() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        // Insert some data
        let data = vec![0u8; 1000];
        page.insert(&data).unwrap();

        let stats = page.stats();
        let utilization = stats.utilization();

        // Utilization should be between 0 and 1
        assert!(utilization > 0.0);
        assert!(utilization < 1.0);

        // Should account for header + slot + data
        let expected_used = SLOTTED_HEADER_SIZE + SLOT_SIZE + 1000;
        let expected_util = expected_used as f64 / PAGE_SIZE as f64;
        assert!((utilization - expected_util).abs() < 0.001);
    }

    #[test]
    fn test_page_stats_fill_ratio() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        let data = vec![0u8; 1000];
        page.insert(&data).unwrap();

        let stats = page.stats();
        let fill = stats.fill_ratio();

        assert!(fill > 0.0);
        assert!(fill < 1.0);
    }

    #[test]
    fn test_page_stats_fragmentation_ratio() {
        let mut page = SlottedPage::new(PageId::new(0, 0), SlottedPageType::Data);

        page.insert(b"First").unwrap();
        let slot1 = page.insert(b"Second").unwrap();
        page.insert(b"Third").unwrap();

        // No fragmentation initially
        let stats = page.stats();
        assert_eq!(stats.fragmentation_ratio(), 0.0);

        // Delete to create fragmentation
        page.delete(slot1).unwrap();

        let stats = page.stats();
        assert!(stats.fragmentation_ratio() > 0.0);
        assert!(stats.fragmentation_ratio() <= 1.0);
    }

    // =========================================================================
    // PageBuilder tests
    // =========================================================================

    #[test]
    fn test_page_builder_new() {
        let builder = PageBuilder::new(PageId::new(0, 42));
        assert!(builder.remaining_space() > 0);
        assert_eq!(builder.tuple_count(), 0);
    }

    #[test]
    fn test_page_builder_with_type() {
        let builder = PageBuilder::with_type(PageId::new(0, 0), SlottedPageType::BTreeLeaf);
        let page = builder.build();
        assert_eq!(page.page_type(), SlottedPageType::BTreeLeaf);
    }

    #[test]
    fn test_page_builder_try_insert() {
        let mut builder = PageBuilder::new(PageId::new(0, 0));

        assert!(builder.try_insert(b"First tuple"));
        assert!(builder.try_insert(b"Second tuple"));
        assert!(builder.try_insert(b"Third tuple"));

        assert_eq!(builder.tuple_count(), 3);
    }

    #[test]
    fn test_page_builder_insert() {
        let mut builder = PageBuilder::new(PageId::new(0, 0));

        let slot0 = builder.insert(b"First");
        let slot1 = builder.insert(b"Second");

        assert_eq!(slot0, Some(0));
        assert_eq!(slot1, Some(1));
    }

    #[test]
    fn test_page_builder_can_fit() {
        let builder = PageBuilder::new(PageId::new(0, 0));

        assert!(builder.can_fit(100));
        assert!(builder.can_fit(1000));
        assert!(!builder.can_fit(PAGE_SIZE)); // Too large
    }

    #[test]
    fn test_page_builder_fill_page() {
        let mut builder = PageBuilder::new(PageId::new(0, 0));

        let large_data = vec![0u8; 4000];
        let mut count = 0;

        while builder.try_insert(&large_data) {
            count += 1;
        }

        // Should fit at least 3 large tuples
        assert!(count >= 3);

        // Next insert should fail
        assert!(!builder.try_insert(&large_data));
        assert!(builder.insert(&large_data).is_none());
    }

    #[test]
    fn test_page_builder_build() {
        let mut builder = PageBuilder::new(PageId::new(0, 42));

        builder.try_insert(b"First tuple");
        builder.try_insert(b"Second tuple");

        let page = builder.build();

        assert_eq!(page.page_id(), PageId::new(0, 42));
        assert_eq!(page.tuple_count(), 2);
        assert!(page.verify_checksum());
    }

    #[test]
    fn test_page_builder_build_unchecked() {
        let mut builder = PageBuilder::new(PageId::new(0, 0));

        builder.try_insert(b"Test");

        let page = builder.build_unchecked();

        // Checksum was not computed
        assert!(!page.verify_checksum());
    }

    #[test]
    fn test_page_builder_remaining_space() {
        let mut builder = PageBuilder::new(PageId::new(0, 0));

        let initial_space = builder.remaining_space();

        builder.try_insert(b"Some data here");

        // Space should decrease
        assert!(builder.remaining_space() < initial_space);
    }
}
