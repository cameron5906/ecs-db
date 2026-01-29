# TICKET-06-013: Primary Entity Index

## Summary
Implement the primary entity index that maps entity IDs to their physical storage locations, enabling O(1) entity lookups.

## Priority
**Critical** - Required for entity access

## Estimated Effort
**5 Story Points** (2-3 days)

## Dependencies
- TICKET-06-001 (Index Trait Definition)
- TICKET-05-001 (Page Structure)

## Description

The Primary Entity Index is the fundamental index that maps every entity ID to its storage location. This enables:
- O(1) entity lookups by ID
- Tracking entity existence
- Supporting entity deletion and updates

### Design Choices

| Approach | Lookup | Memory | Persistence |
|----------|--------|--------|-------------|
| Hash Table | O(1) avg | High | Complex |
| B-Tree | O(log n) | Moderate | Standard |
| Array | O(1) | Very High | Simple |

We use a hybrid approach:
- Hash table for in-memory hot path
- B-Tree for persistence and range queries
- Sparse array segments for dense entity ID ranges

### Entity Location

```rust
struct EntityLocation {
    page_id: u64,    // Which page contains the entity
    slot_num: u16,   // Slot within the page
    version: u64,    // MVCC version (future use)
}
```

## Technical Specification

### File Location
`ecsdb-index/src/primary/entity.rs`

### Implementation

```rust
use std::collections::HashMap;
use std::sync::Arc;
use parking_lot::RwLock;

use crate::page::PageId;
use crate::traits::{Index, IndexType, IndexStats, IndexError};

/// Entity ID type
pub type EntityId = u64;

/// Location of an entity in storage
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityLocation {
    /// Page containing the entity data
    pub page_id: PageId,
    /// Slot number within the page
    pub slot_num: u16,
    /// Version for MVCC (0 = current)
    pub version: u64,
}

impl EntityLocation {
    pub fn new(page_id: PageId, slot_num: u16) -> Self {
        Self {
            page_id,
            slot_num,
            version: 0,
        }
    }

    pub fn with_version(page_id: PageId, slot_num: u16, version: u64) -> Self {
        Self { page_id, slot_num, version }
    }

    /// Check if this is a valid location
    pub fn is_valid(&self) -> bool {
        self.page_id.is_valid()
    }

    /// Serialize to bytes
    pub fn to_bytes(&self) -> [u8; 18] {
        let mut buf = [0u8; 18];
        buf[0..8].copy_from_slice(&self.page_id.0.to_le_bytes());
        buf[8..10].copy_from_slice(&self.slot_num.to_le_bytes());
        buf[10..18].copy_from_slice(&self.version.to_le_bytes());
        buf
    }

    /// Deserialize from bytes
    pub fn from_bytes(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 18 {
            return Err(IndexError::DeserializationError("Location too short".into()));
        }

        Ok(Self {
            page_id: PageId(u64::from_le_bytes(data[0..8].try_into().unwrap())),
            slot_num: u16::from_le_bytes(data[8..10].try_into().unwrap()),
            version: u64::from_le_bytes(data[10..18].try_into().unwrap()),
        })
    }
}

/// Tombstone marker for deleted entities
const TOMBSTONE_PAGE: u64 = u64::MAX - 1;

impl EntityLocation {
    /// Create a tombstone (deleted entity marker)
    pub fn tombstone() -> Self {
        Self {
            page_id: PageId(TOMBSTONE_PAGE),
            slot_num: 0,
            version: 0,
        }
    }

    /// Check if this is a tombstone
    pub fn is_tombstone(&self) -> bool {
        self.page_id.0 == TOMBSTONE_PAGE
    }
}

/// A segment of the primary index (handles a range of entity IDs)
struct IndexSegment {
    /// Base entity ID for this segment
    base_id: EntityId,
    /// Locations indexed by (entity_id - base_id)
    locations: Vec<Option<EntityLocation>>,
    /// Number of valid entries
    count: usize,
}

impl IndexSegment {
    const SEGMENT_SIZE: usize = 4096; // Entities per segment

    fn new(base_id: EntityId) -> Self {
        Self {
            base_id,
            locations: vec![None; Self::SEGMENT_SIZE],
            count: 0,
        }
    }

    fn get(&self, entity_id: EntityId) -> Option<&EntityLocation> {
        let offset = (entity_id - self.base_id) as usize;
        if offset < self.locations.len() {
            self.locations[offset].as_ref()
        } else {
            None
        }
    }

    fn set(&mut self, entity_id: EntityId, location: EntityLocation) -> Option<EntityLocation> {
        let offset = (entity_id - self.base_id) as usize;
        if offset < self.locations.len() {
            let old = self.locations[offset].take();
            if old.is_none() {
                self.count += 1;
            }
            self.locations[offset] = Some(location);
            old
        } else {
            None
        }
    }

    fn remove(&mut self, entity_id: EntityId) -> Option<EntityLocation> {
        let offset = (entity_id - self.base_id) as usize;
        if offset < self.locations.len() {
            if self.locations[offset].is_some() {
                self.count -= 1;
            }
            self.locations[offset].take()
        } else {
            None
        }
    }

    fn contains(&self, entity_id: EntityId) -> bool {
        self.get(entity_id)
            .map(|loc| !loc.is_tombstone())
            .unwrap_or(false)
    }
}

/// The primary entity index
pub struct PrimaryEntityIndex {
    /// Hash map for sparse entity IDs (when segments would be mostly empty)
    sparse: RwLock<HashMap<EntityId, EntityLocation>>,
    /// Dense segments for sequential entity ID ranges
    segments: RwLock<HashMap<u64, IndexSegment>>,
    /// Threshold for using segments vs sparse
    segment_density_threshold: f64,
    /// Statistics
    stats: RwLock<PrimaryIndexStats>,
}

impl PrimaryEntityIndex {
    /// Create a new primary index
    pub fn new() -> Self {
        Self {
            sparse: RwLock::new(HashMap::new()),
            segments: RwLock::new(HashMap::new()),
            segment_density_threshold: 0.25, // Use segments if 25% full
            stats: RwLock::new(PrimaryIndexStats::default()),
        }
    }

    /// Get segment key for an entity ID
    fn segment_key(entity_id: EntityId) -> u64 {
        entity_id / IndexSegment::SEGMENT_SIZE as u64
    }

    /// Get base ID for a segment
    fn segment_base(segment_key: u64) -> EntityId {
        segment_key * IndexSegment::SEGMENT_SIZE as u64
    }

    /// Insert or update an entity's location
    pub fn insert(&self, entity_id: EntityId, location: EntityLocation) -> Option<EntityLocation> {
        let segment_key = Self::segment_key(entity_id);

        // Check if we should use segment or sparse storage
        let mut segments = self.segments.write();

        if let Some(segment) = segments.get_mut(&segment_key) {
            // Existing segment
            let old = segment.set(entity_id, location);
            self.update_stats(old.is_none());
            return old;
        }

        // No segment - check sparse first
        let mut sparse = self.sparse.write();

        // Count how many entities would be in this segment if we created it
        let base = Self::segment_base(segment_key);
        let mut would_contain = 0;
        for id in base..base + IndexSegment::SEGMENT_SIZE as u64 {
            if sparse.contains_key(&id) {
                would_contain += 1;
            }
        }

        // Including the new one
        would_contain += 1;

        let density = would_contain as f64 / IndexSegment::SEGMENT_SIZE as f64;

        if density >= self.segment_density_threshold {
            // Create segment and migrate entries
            let mut segment = IndexSegment::new(base);

            for id in base..base + IndexSegment::SEGMENT_SIZE as u64 {
                if let Some(loc) = sparse.remove(&id) {
                    segment.set(id, loc);
                }
            }

            segment.set(entity_id, location);
            segments.insert(segment_key, segment);
            self.update_stats(true);
            None
        } else {
            // Use sparse storage
            let old = sparse.insert(entity_id, location);
            self.update_stats(old.is_none());
            old
        }
    }

    /// Get an entity's location
    pub fn get(&self, entity_id: EntityId) -> Option<EntityLocation> {
        let segment_key = Self::segment_key(entity_id);

        // Check segment first
        {
            let segments = self.segments.read();
            if let Some(segment) = segments.get(&segment_key) {
                if let Some(loc) = segment.get(entity_id) {
                    if !loc.is_tombstone() {
                        return Some(*loc);
                    }
                }
                return None;
            }
        }

        // Check sparse
        let sparse = self.sparse.read();
        sparse.get(&entity_id)
            .filter(|loc| !loc.is_tombstone())
            .copied()
    }

    /// Remove an entity
    pub fn remove(&self, entity_id: EntityId) -> Option<EntityLocation> {
        let segment_key = Self::segment_key(entity_id);

        // Check segment first
        {
            let mut segments = self.segments.write();
            if let Some(segment) = segments.get_mut(&segment_key) {
                if let Some(old) = segment.remove(entity_id) {
                    self.update_stats_remove();
                    return Some(old);
                }
                return None;
            }
        }

        // Check sparse
        let mut sparse = self.sparse.write();
        let old = sparse.remove(&entity_id);
        if old.is_some() {
            self.update_stats_remove();
        }
        old
    }

    /// Check if an entity exists
    pub fn contains(&self, entity_id: EntityId) -> bool {
        self.get(entity_id).is_some()
    }

    /// Get all entity IDs
    pub fn entity_ids(&self) -> Vec<EntityId> {
        let mut ids = Vec::new();

        // From segments
        {
            let segments = self.segments.read();
            for segment in segments.values() {
                for (i, loc) in segment.locations.iter().enumerate() {
                    if let Some(loc) = loc {
                        if !loc.is_tombstone() {
                            ids.push(segment.base_id + i as u64);
                        }
                    }
                }
            }
        }

        // From sparse
        {
            let sparse = self.sparse.read();
            for (&id, loc) in sparse.iter() {
                if !loc.is_tombstone() {
                    ids.push(id);
                }
            }
        }

        ids.sort();
        ids
    }

    /// Get entity count
    pub fn len(&self) -> usize {
        self.stats.read().entity_count
    }

    /// Check if empty
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Update a location (for entity moves)
    pub fn update_location(&self, entity_id: EntityId, new_location: EntityLocation) -> bool {
        if self.contains(entity_id) {
            self.insert(entity_id, new_location);
            true
        } else {
            false
        }
    }

    /// Iterate over all entities
    pub fn iter(&self) -> impl Iterator<Item = (EntityId, EntityLocation)> {
        let mut entries = Vec::new();

        // Collect from segments
        {
            let segments = self.segments.read();
            for segment in segments.values() {
                for (i, loc) in segment.locations.iter().enumerate() {
                    if let Some(loc) = loc {
                        if !loc.is_tombstone() {
                            entries.push((segment.base_id + i as u64, *loc));
                        }
                    }
                }
            }
        }

        // Collect from sparse
        {
            let sparse = self.sparse.read();
            for (&id, loc) in sparse.iter() {
                if !loc.is_tombstone() {
                    entries.push((id, *loc));
                }
            }
        }

        entries.sort_by_key(|(id, _)| *id);
        entries.into_iter()
    }

    fn update_stats(&self, is_new: bool) {
        if is_new {
            let mut stats = self.stats.write();
            stats.entity_count += 1;
        }
    }

    fn update_stats_remove(&self) {
        let mut stats = self.stats.write();
        if stats.entity_count > 0 {
            stats.entity_count -= 1;
        }
    }

    /// Get statistics
    pub fn stats(&self) -> PrimaryIndexStats {
        let segments = self.segments.read();
        let sparse = self.sparse.read();

        let mut stats = self.stats.read().clone();
        stats.segment_count = segments.len();
        stats.sparse_count = sparse.len();
        stats
    }

    /// Serialize the index
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::new();

        // Write all entries
        let entries: Vec<(EntityId, EntityLocation)> = self.iter().collect();

        buf.extend_from_slice(&(entries.len() as u64).to_le_bytes());

        for (id, loc) in entries {
            buf.extend_from_slice(&id.to_le_bytes());
            buf.extend_from_slice(&loc.to_bytes());
        }

        buf
    }

    /// Deserialize the index
    pub fn deserialize(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 8 {
            return Err(IndexError::DeserializationError("Data too short".into()));
        }

        let count = u64::from_le_bytes(data[0..8].try_into().unwrap()) as usize;
        let index = Self::new();

        let mut offset = 8;
        for _ in 0..count {
            if offset + 26 > data.len() {
                return Err(IndexError::DeserializationError("Truncated entry".into()));
            }

            let id = u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap());
            let loc = EntityLocation::from_bytes(&data[offset + 8..offset + 26])?;

            index.insert(id, loc);
            offset += 26;
        }

        Ok(index)
    }
}

impl Default for PrimaryEntityIndex {
    fn default() -> Self {
        Self::new()
    }
}

/// Statistics for the primary index
#[derive(Debug, Clone, Default)]
pub struct PrimaryIndexStats {
    pub entity_count: usize,
    pub segment_count: usize,
    pub sparse_count: usize,
}

/// Primary index with generation tracking for safe iteration
pub struct VersionedPrimaryIndex {
    inner: PrimaryEntityIndex,
    generation: RwLock<u64>,
}

impl VersionedPrimaryIndex {
    pub fn new() -> Self {
        Self {
            inner: PrimaryEntityIndex::new(),
            generation: RwLock::new(0),
        }
    }

    pub fn insert(&self, entity_id: EntityId, location: EntityLocation) -> Option<EntityLocation> {
        *self.generation.write() += 1;
        self.inner.insert(entity_id, location)
    }

    pub fn get(&self, entity_id: EntityId) -> Option<EntityLocation> {
        self.inner.get(entity_id)
    }

    pub fn remove(&self, entity_id: EntityId) -> Option<EntityLocation> {
        *self.generation.write() += 1;
        self.inner.remove(entity_id)
    }

    pub fn generation(&self) -> u64 {
        *self.generation.read()
    }
}

impl Default for VersionedPrimaryIndex {
    fn default() -> Self {
        Self::new()
    }
}
```

## Acceptance Criteria

1. **Basic Operations**
   - [x] Insert entity with location
   - [x] Get entity location
   - [x] Remove entity
   - [x] Contains check

2. **Storage Strategy**
   - [x] Segments for dense ID ranges
   - [x] Sparse map for scattered IDs
   - [x] Automatic migration between

3. **Iteration**
   - [x] Get all entity IDs
   - [x] Iterate with locations
   - [x] Sorted order

4. **Persistence**
   - [x] Serialize to bytes
   - [x] Deserialize correctly
   - [x] Handle tombstones

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_insert_get() {
        let index = PrimaryEntityIndex::new();
        let loc = EntityLocation::new(PageId(1), 10);

        index.insert(100, loc);
        let retrieved = index.get(100).unwrap();

        assert_eq!(retrieved.page_id, PageId(1));
        assert_eq!(retrieved.slot_num, 10);
    }

    #[test]
    fn test_remove() {
        let index = PrimaryEntityIndex::new();
        let loc = EntityLocation::new(PageId(1), 10);

        index.insert(100, loc);
        assert!(index.contains(100));

        index.remove(100);
        assert!(!index.contains(100));
    }

    #[test]
    fn test_segment_creation() {
        let index = PrimaryEntityIndex::new();

        // Insert enough entities in a range to trigger segment creation
        for i in 0..1500 {
            index.insert(i, EntityLocation::new(PageId(i), 0));
        }

        let stats = index.stats();
        assert!(stats.segment_count > 0);
    }

    #[test]
    fn test_serialization() {
        let index = PrimaryEntityIndex::new();

        for i in 0..100 {
            index.insert(i * 10, EntityLocation::new(PageId(i), i as u16));
        }

        let data = index.serialize();
        let restored = PrimaryEntityIndex::deserialize(&data).unwrap();

        assert_eq!(restored.len(), index.len());

        for i in 0..100 {
            let orig = index.get(i * 10).unwrap();
            let rest = restored.get(i * 10).unwrap();
            assert_eq!(orig, rest);
        }
    }

    #[test]
    fn test_iteration_order() {
        let index = PrimaryEntityIndex::new();

        index.insert(50, EntityLocation::new(PageId(1), 0));
        index.insert(10, EntityLocation::new(PageId(2), 0));
        index.insert(30, EntityLocation::new(PageId(3), 0));

        let ids: Vec<_> = index.entity_ids();
        assert_eq!(ids, vec![10, 30, 50]);
    }
}
```

## Notes

- Hybrid storage optimizes for both sparse and dense entity ID patterns
- Segments reduce memory for sequential IDs
- Tombstones enable soft deletes
- Version tracking for safe concurrent iteration
