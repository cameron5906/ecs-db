# TICKET-05-002: Page Operations

## Summary
Implement tuple insert, delete, update, and compaction operations on slotted pages.

## Priority
**Critical** - Required for all data manipulation

## Estimated Effort
**5 Story Points** (2-3 days)

## Dependencies
- TICKET-05-001 (Page Structure)

## Description

This ticket implements the core operations for manipulating tuples within slotted pages:
- **Insert**: Add a new tuple, allocating a slot and space
- **Delete**: Mark a slot as empty, reclaiming space
- **Update**: Replace tuple data (may require delete + insert)
- **Compaction**: Defragment page by moving tuples

These operations maintain page invariants and handle edge cases like page full conditions and fragmented space.

### Operation Semantics

**Insert:**
1. Check if tuple fits (needs space for data + slot entry)
2. Find or create slot (reuse empty slot or add new)
3. Allocate space from free space end (grows upward)
4. Copy tuple data and update slot
5. Update header (free space counters)

**Delete:**
1. Validate slot exists and is not empty
2. Mark slot as empty (offset = 0)
3. Update free space counter (don't move data yet)
4. Increment fragmented space

**Update:**
1. If new size fits in old location, update in place
2. If new size > old, delete and insert
3. If new size < old, update in place (creates fragment)

**Compaction:**
1. Collect all valid tuples
2. Rewrite from bottom of page (contiguous)
3. Update all slot offsets
4. Reset free space pointers

## Technical Specification

### File Location
`ecsdb-storage/src/page/slotted.rs` (extends TICKET-05-001)

### Implementation

```rust
impl SlottedPage {
    /// Insert a tuple into the page
    /// Returns the slot number where the tuple was inserted
    pub fn insert(&mut self, tuple: &[u8]) -> Result<u16, PageError> {
        let tuple_len = tuple.len();

        if tuple_len > MAX_TUPLE_SIZE {
            return Err(PageError::TupleTooLarge { size: tuple_len });
        }

        let space_needed = Self::space_needed(tuple_len);
        let contiguous = self.contiguous_free_space() as usize;

        if contiguous < space_needed {
            return Err(PageError::PageFull {
                needed: space_needed,
                available: contiguous,
            });
        }

        // Find an empty slot or create a new one
        let slot_num = self.find_or_create_slot()?;

        // Allocate space for tuple (grows upward from bottom)
        let tuple_offset = self.free_space_end() - tuple_len as u16;

        // Write tuple data
        self.data[tuple_offset as usize..tuple_offset as usize + tuple_len]
            .copy_from_slice(tuple);

        // Update slot entry
        self.set_slot(slot_num, SlotEntry::new(tuple_offset, tuple_len as u16));

        // Update header
        self.set_free_space_end(tuple_offset);
        let new_free_space = self.free_space() - tuple_len as u16
            - if slot_num >= self.slot_count() { SLOT_SIZE as u16 } else { 0 };
        self.set_free_space(new_free_space);

        Ok(slot_num)
    }

    /// Find an empty slot or create a new one
    fn find_or_create_slot(&mut self) -> Result<u16, PageError> {
        let slot_count = self.slot_count();

        // Look for an empty slot to reuse
        for i in 0..slot_count {
            if let Ok(slot) = self.get_slot(i) {
                if slot.is_empty() {
                    return Ok(i);
                }
            }
        }

        // Create new slot
        let new_slot_num = slot_count;
        let new_slot_end = PAGE_HEADER_SIZE + ((new_slot_num + 1) as usize * SLOT_SIZE);

        // Check if adding a slot would overflow into tuple data
        if new_slot_end > self.free_space_end() as usize {
            return Err(PageError::PageFull {
                needed: SLOT_SIZE,
                available: 0,
            });
        }

        // Initialize the new slot as empty first
        self.set_slot(new_slot_num, SlotEntry::EMPTY);
        self.set_slot_count(new_slot_num + 1);
        self.set_free_space_start(new_slot_end as u16);

        Ok(new_slot_num)
    }

    /// Delete a tuple from the page
    pub fn delete(&mut self, slot_num: u16) -> Result<(), PageError> {
        let slot = self.get_slot(slot_num)?;

        if slot.is_empty() {
            return Err(PageError::SlotEmpty(slot_num));
        }

        // Mark slot as empty
        self.set_slot(slot_num, SlotEntry::EMPTY);

        // Update free space (the space is now fragmented)
        let new_free_space = self.free_space() + slot.length;
        self.set_free_space(new_free_space);

        // If this was the last tuple (at free_space_end), we can reclaim it
        if slot.offset == self.free_space_end() {
            self.set_free_space_end(slot.offset + slot.length);
        }

        Ok(())
    }

    /// Update a tuple in the page
    /// If the new data doesn't fit in the old location, this may fail
    /// requiring a delete + insert on a different page
    pub fn update(&mut self, slot_num: u16, new_data: &[u8]) -> Result<(), PageError> {
        let slot = self.get_slot(slot_num)?;

        if slot.is_empty() {
            return Err(PageError::SlotEmpty(slot_num));
        }

        let old_len = slot.length as usize;
        let new_len = new_data.len();

        if new_len > MAX_TUPLE_SIZE {
            return Err(PageError::TupleTooLarge { size: new_len });
        }

        if new_len <= old_len {
            // Update in place - may create internal fragmentation
            self.data[slot.offset as usize..slot.offset as usize + new_len]
                .copy_from_slice(new_data);

            // Update slot length
            self.set_slot(slot_num, SlotEntry::new(slot.offset, new_len as u16));

            // Freed space becomes fragmented
            let freed = old_len - new_len;
            let new_free_space = self.free_space() + freed as u16;
            self.set_free_space(new_free_space);

            Ok(())
        } else {
            // Need more space - try to allocate new location
            let extra_needed = new_len - old_len;
            let contiguous = self.contiguous_free_space() as usize;

            if contiguous < new_len {
                return Err(PageError::PageFull {
                    needed: new_len,
                    available: contiguous,
                });
            }

            // Delete old data (mark slot as empty temporarily)
            let old_free_space = self.free_space();
            self.set_slot(slot_num, SlotEntry::EMPTY);

            // Allocate new space
            let tuple_offset = self.free_space_end() - new_len as u16;
            self.data[tuple_offset as usize..tuple_offset as usize + new_len]
                .copy_from_slice(new_data);

            // Update slot with new location
            self.set_slot(slot_num, SlotEntry::new(tuple_offset, new_len as u16));

            // Update free space
            self.set_free_space_end(tuple_offset);
            let new_free_space = old_free_space + old_len as u16 - new_len as u16;
            self.set_free_space(new_free_space);

            Ok(())
        }
    }

    /// Calculate fragmented space (total free - contiguous free)
    pub fn fragmented_space(&self) -> u16 {
        self.free_space().saturating_sub(self.contiguous_free_space())
    }

    /// Check if compaction would be beneficial
    pub fn needs_compaction(&self) -> bool {
        let fragmented = self.fragmented_space();
        // Compact if more than 25% of total free space is fragmented
        // and fragmented space is at least 1KB
        fragmented > 1024 && fragmented > self.free_space() / 4
    }

    /// Compact the page by defragmenting tuple storage
    /// Returns the amount of space reclaimed
    pub fn compact(&mut self) -> u16 {
        let slot_count = self.slot_count();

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

        let free_before = self.free_space();

        // Reset free space end to bottom of page
        let mut write_offset = PAGE_SIZE as u16;

        // Rewrite tuples from bottom, updating slots
        for (slot_num, data) in tuples {
            let len = data.len() as u16;
            write_offset -= len;

            self.data[write_offset as usize..write_offset as usize + len as usize]
                .copy_from_slice(&data);
            self.set_slot(slot_num, SlotEntry::new(write_offset, len));
        }

        // Update header
        self.set_free_space_end(write_offset);
        let new_free_space = write_offset - self.free_space_start();
        self.set_free_space(new_free_space);

        new_free_space.saturating_sub(free_before)
    }

    /// Get statistics about the page
    pub fn stats(&self) -> PageStats {
        let slot_count = self.slot_count();
        let mut tuple_count = 0;
        let mut tuple_bytes = 0;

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

/// Statistics about a page
#[derive(Debug, Clone)]
pub struct PageStats {
    pub page_id: PageId,
    pub page_type: PageType,
    pub slot_count: u16,
    pub tuple_count: u16,
    pub tuple_bytes: usize,
    pub free_space: usize,
    pub contiguous_free: usize,
    pub fragmented_space: usize,
}

impl PageStats {
    /// Calculate page utilization (0.0 - 1.0)
    pub fn utilization(&self) -> f64 {
        let used = self.tuple_bytes + (self.slot_count as usize * SLOT_SIZE) + PAGE_HEADER_SIZE;
        used as f64 / PAGE_SIZE as f64
    }
}

/// Builder for inserting multiple tuples efficiently
pub struct PageBuilder {
    page: SlottedPage,
}

impl PageBuilder {
    pub fn new(page_id: PageId) -> Self {
        Self {
            page: SlottedPage::new(page_id, PageType::Data),
        }
    }

    /// Try to insert a tuple, returns false if page is full
    pub fn try_insert(&mut self, tuple: &[u8]) -> bool {
        self.page.insert(tuple).is_ok()
    }

    /// Check remaining space
    pub fn remaining_space(&self) -> usize {
        self.page.contiguous_free_space() as usize
    }

    /// Build the final page
    pub fn build(mut self) -> SlottedPage {
        self.page.update_checksum();
        self.page
    }
}
```

## Acceptance Criteria

1. **Insert Operation**
   - [ ] Successfully inserts tuples up to MAX_TUPLE_SIZE
   - [ ] Returns correct slot number
   - [ ] Reuses empty slots when available
   - [ ] Creates new slots when needed
   - [ ] Updates free space counters correctly
   - [ ] Returns PageFull error when insufficient space

2. **Delete Operation**
   - [ ] Marks slot as empty (offset = 0)
   - [ ] Updates free space counter
   - [ ] Handles already-empty slots gracefully
   - [ ] Slot number remains valid for future reuse

3. **Update Operation**
   - [ ] In-place update when new data fits
   - [ ] Relocates tuple when new data is larger
   - [ ] Handles shrinking tuples (creates fragment)
   - [ ] Returns error when page cannot accommodate growth

4. **Compaction**
   - [ ] Defragments all tuple data
   - [ ] Maintains slot-to-tuple mapping
   - [ ] Reclaims all fragmented space
   - [ ] Preserves all valid tuples

5. **Statistics**
   - [ ] Accurate tuple count
   - [ ] Accurate free space reporting
   - [ ] Fragmented space calculation correct

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_insert_and_read() {
        let mut page = SlottedPage::new(PageId(1), PageType::Data);

        let tuple1 = b"Hello, World!";
        let slot1 = page.insert(tuple1).unwrap();

        let tuple2 = b"Second tuple here";
        let slot2 = page.insert(tuple2).unwrap();

        assert_eq!(page.get_tuple(slot1).unwrap(), tuple1);
        assert_eq!(page.get_tuple(slot2).unwrap(), tuple2);
        assert_eq!(page.slot_count(), 2);
    }

    #[test]
    fn test_delete_and_reuse_slot() {
        let mut page = SlottedPage::new(PageId(1), PageType::Data);

        let slot0 = page.insert(b"first").unwrap();
        let slot1 = page.insert(b"second").unwrap();
        let slot2 = page.insert(b"third").unwrap();

        page.delete(slot1).unwrap();

        // New insert should reuse slot1
        let slot_new = page.insert(b"new").unwrap();
        assert_eq!(slot_new, slot1);
    }

    #[test]
    fn test_update_in_place() {
        let mut page = SlottedPage::new(PageId(1), PageType::Data);

        let slot = page.insert(b"original data here").unwrap();
        page.update(slot, b"shorter").unwrap();

        assert_eq!(page.get_tuple(slot).unwrap(), b"shorter");
    }

    #[test]
    fn test_update_grow() {
        let mut page = SlottedPage::new(PageId(1), PageType::Data);

        let slot = page.insert(b"small").unwrap();
        page.update(slot, b"much larger data than before").unwrap();

        assert_eq!(page.get_tuple(slot).unwrap(), b"much larger data than before");
    }

    #[test]
    fn test_compaction() {
        let mut page = SlottedPage::new(PageId(1), PageType::Data);

        let slot0 = page.insert(b"keep this one").unwrap();
        let slot1 = page.insert(b"delete this one").unwrap();
        let slot2 = page.insert(b"keep this too").unwrap();

        let free_before = page.free_space();
        page.delete(slot1).unwrap();

        // Should have fragmented space now
        assert!(page.fragmented_space() > 0);

        page.compact();

        // Fragmented space should be zero
        assert_eq!(page.fragmented_space(), 0);

        // Tuples should still be readable
        assert_eq!(page.get_tuple(slot0).unwrap(), b"keep this one");
        assert_eq!(page.get_tuple(slot2).unwrap(), b"keep this too");
        assert!(page.get_tuple(slot1).is_err()); // slot1 is empty
    }

    #[test]
    fn test_page_full() {
        let mut page = SlottedPage::new(PageId(1), PageType::Data);

        // Fill page with large tuples
        let large_tuple = vec![0u8; 4000];
        let mut count = 0;
        while page.insert(&large_tuple).is_ok() {
            count += 1;
        }

        // Should fit at least 3 tuples (16KB / 4KB)
        assert!(count >= 3);

        // Next insert should fail
        assert!(matches!(
            page.insert(&large_tuple),
            Err(PageError::PageFull { .. })
        ));
    }

    #[test]
    fn test_stats() {
        let mut page = SlottedPage::new(PageId(1), PageType::Data);

        page.insert(b"tuple one").unwrap();
        page.insert(b"tuple two").unwrap();
        page.insert(b"tuple three").unwrap();

        let stats = page.stats();
        assert_eq!(stats.slot_count, 3);
        assert_eq!(stats.tuple_count, 3);
        assert_eq!(stats.tuple_bytes, 9 + 9 + 11); // "tuple one" etc
        assert!(stats.utilization() > 0.0);
    }

    #[test]
    fn test_page_builder() {
        let mut builder = PageBuilder::new(PageId(1));

        let tuples: Vec<&[u8]> = vec![
            b"first tuple",
            b"second tuple",
            b"third tuple",
        ];

        for tuple in &tuples {
            assert!(builder.try_insert(tuple));
        }

        let page = builder.build();
        assert_eq!(page.slot_count(), 3);
        assert!(page.verify_checksum());
    }
}
```

## Notes

- Slot reuse minimizes slot array growth
- Compaction is triggered based on fragmentation threshold
- In-place updates preferred when possible to avoid fragmentation
- PageBuilder provides efficient bulk insertion
- All operations maintain page invariants
