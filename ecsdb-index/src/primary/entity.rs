//! Primary entity index implementation.
//!
//! Maps entity IDs to their physical storage locations with O(1) lookup time.

use std::collections::HashMap;

use parking_lot::RwLock;

use crate::traits::IndexError;

/// Entity ID type
pub type EntityId = u64;

/// Page ID type
pub type PageId = u64;

/// Location of an entity in storage
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntityLocation {
    /// Page containing the entity data
    pub page_id: PageId,
    /// Slot number within the page
    pub slot_num: u16,
    /// Version for MVCC (0 = current)
    pub version: u64,
}

/// Tombstone marker for deleted entities
const TOMBSTONE_PAGE: u64 = u64::MAX - 1;

impl EntityLocation {
    /// Create a new entity location
    pub fn new(page_id: PageId, slot_num: u16) -> Self {
        Self {
            page_id,
            slot_num,
            version: 0,
        }
    }

    /// Create a location with explicit version
    pub fn with_version(page_id: PageId, slot_num: u16, version: u64) -> Self {
        Self {
            page_id,
            slot_num,
            version,
        }
    }

    /// Create a tombstone (deleted entity marker)
    pub fn tombstone() -> Self {
        Self {
            page_id: TOMBSTONE_PAGE,
            slot_num: 0,
            version: 0,
        }
    }

    /// Check if this is a tombstone
    pub fn is_tombstone(&self) -> bool {
        self.page_id == TOMBSTONE_PAGE
    }

    /// Check if this is a valid location
    pub fn is_valid(&self) -> bool {
        !self.is_tombstone()
    }

    /// Serialize to bytes (18 bytes: 8 page_id + 2 slot_num + 8 version)
    pub fn to_bytes(&self) -> [u8; 18] {
        let mut buf = [0u8; 18];
        buf[0..8].copy_from_slice(&self.page_id.to_le_bytes());
        buf[8..10].copy_from_slice(&self.slot_num.to_le_bytes());
        buf[10..18].copy_from_slice(&self.version.to_le_bytes());
        buf
    }

    /// Deserialize from bytes
    pub fn from_bytes(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 18 {
            return Err(IndexError::DeserializationError(
                "EntityLocation too short".into(),
            ));
        }

        Ok(Self {
            page_id: u64::from_le_bytes(data[0..8].try_into().unwrap()),
            slot_num: u16::from_le_bytes(data[8..10].try_into().unwrap()),
            version: u64::from_le_bytes(data[10..18].try_into().unwrap()),
        })
    }

    /// Serialized size in bytes
    pub const SERIALIZED_SIZE: usize = 18;
}

impl Default for EntityLocation {
    fn default() -> Self {
        Self::new(0, 0)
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
    const SEGMENT_SIZE: usize = 4096;

    fn new(base_id: EntityId) -> Self {
        Self {
            base_id,
            locations: vec![None; Self::SEGMENT_SIZE],
            count: 0,
        }
    }

    fn get(&self, entity_id: EntityId) -> Option<&EntityLocation> {
        if entity_id < self.base_id {
            return None;
        }
        let offset = (entity_id - self.base_id) as usize;
        if offset < self.locations.len() {
            self.locations[offset].as_ref()
        } else {
            None
        }
    }

    fn set(&mut self, entity_id: EntityId, location: EntityLocation) -> Option<EntityLocation> {
        if entity_id < self.base_id {
            return None;
        }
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
        if entity_id < self.base_id {
            return None;
        }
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

}

/// The primary entity index
///
/// Maps entity IDs to their physical storage locations using a hybrid
/// storage strategy that optimizes for both sparse and dense ID patterns.
pub struct PrimaryEntityIndex {
    /// Hash map for sparse entity IDs (when segments would be mostly empty)
    sparse: RwLock<HashMap<EntityId, EntityLocation>>,
    /// Dense segments for sequential entity ID ranges
    segments: RwLock<HashMap<u64, IndexSegment>>,
    /// Threshold for using segments vs sparse (fraction of segment that must be filled)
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
            segment_density_threshold: 0.25,
            stats: RwLock::new(PrimaryIndexStats::default()),
        }
    }

    /// Create a new primary index with custom density threshold
    pub fn with_density_threshold(threshold: f64) -> Self {
        Self {
            sparse: RwLock::new(HashMap::new()),
            segments: RwLock::new(HashMap::new()),
            segment_density_threshold: threshold.clamp(0.0, 1.0),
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
            let old = segment.set(entity_id, location);
            self.update_stats(old.is_none());
            return old;
        }

        // No segment - check sparse first
        let mut sparse = self.sparse.write();

        // Count how many entities would be in this segment if we created it
        let base = Self::segment_base(segment_key);
        let end = base.saturating_add(IndexSegment::SEGMENT_SIZE as u64);
        let mut would_contain = 0;
        for id in base..end {
            if sparse.contains_key(&id) {
                would_contain += 1;
            }
        }

        // Including the new one if it's not already in sparse
        if !sparse.contains_key(&entity_id) {
            would_contain += 1;
        }

        let density = would_contain as f64 / IndexSegment::SEGMENT_SIZE as f64;

        if density >= self.segment_density_threshold {
            // Create segment and migrate entries
            let mut segment = IndexSegment::new(base);

            for id in base..end {
                if let Some(loc) = sparse.remove(&id) {
                    segment.set(id, loc);
                }
            }

            let old = segment.set(entity_id, location);
            segments.insert(segment_key, segment);
            self.update_stats(old.is_none());
            old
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
        sparse
            .get(&entity_id)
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

    /// Mark an entity as deleted with a tombstone
    pub fn mark_deleted(&self, entity_id: EntityId) -> Option<EntityLocation> {
        if let Some(old) = self.get(entity_id) {
            self.insert(entity_id, EntityLocation::tombstone());
            self.update_stats_remove();
            Some(old)
        } else {
            None
        }
    }

    /// Check if an entity exists
    pub fn contains(&self, entity_id: EntityId) -> bool {
        self.get(entity_id).is_some()
    }

    /// Get all entity IDs (sorted)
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
    pub fn update_location(
        &self,
        entity_id: EntityId,
        new_location: EntityLocation,
    ) -> bool {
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

    /// Clear all entries
    pub fn clear(&self) {
        self.segments.write().clear();
        self.sparse.write().clear();
        *self.stats.write() = PrimaryIndexStats::default();
    }

    /// Serialize the index to bytes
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

    /// Deserialize the index from bytes
    pub fn deserialize(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 8 {
            return Err(IndexError::DeserializationError("Data too short".into()));
        }

        let count = u64::from_le_bytes(data[0..8].try_into().unwrap()) as usize;
        let index = Self::new();

        let entry_size = 8 + EntityLocation::SERIALIZED_SIZE;
        let mut offset = 8;

        for _ in 0..count {
            if offset + entry_size > data.len() {
                return Err(IndexError::DeserializationError("Truncated entry".into()));
            }

            let id = u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap());
            let loc = EntityLocation::from_bytes(&data[offset + 8..offset + entry_size])?;

            index.insert(id, loc);
            offset += entry_size;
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
    /// Total number of valid entities
    pub entity_count: usize,
    /// Number of dense segments in use
    pub segment_count: usize,
    /// Number of sparse entries (not in segments)
    pub sparse_count: usize,
}

impl PrimaryIndexStats {
    /// Calculate memory usage estimate
    pub fn estimated_memory_bytes(&self) -> usize {
        // Each segment: SEGMENT_SIZE * Option<EntityLocation> + overhead
        let segment_mem = self.segment_count
            * (IndexSegment::SEGMENT_SIZE * std::mem::size_of::<Option<EntityLocation>>() + 32);

        // Sparse: HashMap overhead + entries
        let sparse_mem =
            self.sparse_count * (std::mem::size_of::<EntityId>() + std::mem::size_of::<EntityLocation>() + 16);

        segment_mem + sparse_mem
    }
}

/// Primary index with generation tracking for safe iteration
///
/// Tracks modifications to detect concurrent changes during iteration.
pub struct VersionedPrimaryIndex {
    inner: PrimaryEntityIndex,
    generation: RwLock<u64>,
}

impl VersionedPrimaryIndex {
    /// Create a new versioned primary index
    pub fn new() -> Self {
        Self {
            inner: PrimaryEntityIndex::new(),
            generation: RwLock::new(0),
        }
    }

    /// Insert an entity location
    pub fn insert(&self, entity_id: EntityId, location: EntityLocation) -> Option<EntityLocation> {
        *self.generation.write() += 1;
        self.inner.insert(entity_id, location)
    }

    /// Get an entity location
    pub fn get(&self, entity_id: EntityId) -> Option<EntityLocation> {
        self.inner.get(entity_id)
    }

    /// Remove an entity
    pub fn remove(&self, entity_id: EntityId) -> Option<EntityLocation> {
        *self.generation.write() += 1;
        self.inner.remove(entity_id)
    }

    /// Check if an entity exists
    pub fn contains(&self, entity_id: EntityId) -> bool {
        self.inner.contains(entity_id)
    }

    /// Get the current generation (modification count)
    pub fn generation(&self) -> u64 {
        *self.generation.read()
    }

    /// Get entity count
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Check if empty
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Get all entity IDs
    pub fn entity_ids(&self) -> Vec<EntityId> {
        self.inner.entity_ids()
    }

    /// Get statistics
    pub fn stats(&self) -> PrimaryIndexStats {
        self.inner.stats()
    }

    /// Clear all entries
    pub fn clear(&self) {
        *self.generation.write() += 1;
        self.inner.clear();
    }

    /// Serialize the index
    pub fn serialize(&self) -> Vec<u8> {
        self.inner.serialize()
    }

    /// Deserialize the index
    pub fn deserialize(data: &[u8]) -> Result<Self, IndexError> {
        Ok(Self {
            inner: PrimaryEntityIndex::deserialize(data)?,
            generation: RwLock::new(0),
        })
    }

    /// Get a reference to the inner index
    pub fn inner(&self) -> &PrimaryEntityIndex {
        &self.inner
    }
}

impl Default for VersionedPrimaryIndex {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // EntityLocation tests
    // ========================================================================

    #[test]
    fn test_entity_location_new() {
        let loc = EntityLocation::new(100, 42);
        assert_eq!(loc.page_id, 100);
        assert_eq!(loc.slot_num, 42);
        assert_eq!(loc.version, 0);
    }

    #[test]
    fn test_entity_location_with_version() {
        let loc = EntityLocation::with_version(100, 42, 5);
        assert_eq!(loc.page_id, 100);
        assert_eq!(loc.slot_num, 42);
        assert_eq!(loc.version, 5);
    }

    #[test]
    fn test_entity_location_tombstone() {
        let loc = EntityLocation::tombstone();
        assert!(loc.is_tombstone());
        assert!(!loc.is_valid());
    }

    #[test]
    fn test_entity_location_valid() {
        let loc = EntityLocation::new(100, 42);
        assert!(loc.is_valid());
        assert!(!loc.is_tombstone());
    }

    #[test]
    fn test_entity_location_serialization() {
        let loc = EntityLocation::with_version(123456789, 12345, 987654321);
        let bytes = loc.to_bytes();
        assert_eq!(bytes.len(), EntityLocation::SERIALIZED_SIZE);

        let restored = EntityLocation::from_bytes(&bytes).unwrap();
        assert_eq!(loc.page_id, restored.page_id);
        assert_eq!(loc.slot_num, restored.slot_num);
        assert_eq!(loc.version, restored.version);
    }

    #[test]
    fn test_entity_location_serialization_too_short() {
        let bytes = [0u8; 10];
        let result = EntityLocation::from_bytes(&bytes);
        assert!(result.is_err());
    }

    // ========================================================================
    // PrimaryEntityIndex basic tests
    // ========================================================================

    #[test]
    fn test_insert_get() {
        let index = PrimaryEntityIndex::new();
        let loc = EntityLocation::new(1, 10);

        index.insert(100, loc);
        let retrieved = index.get(100).unwrap();

        assert_eq!(retrieved.page_id, 1);
        assert_eq!(retrieved.slot_num, 10);
    }

    #[test]
    fn test_insert_update() {
        let index = PrimaryEntityIndex::new();
        let loc1 = EntityLocation::new(1, 10);
        let loc2 = EntityLocation::new(2, 20);

        index.insert(100, loc1);
        let old = index.insert(100, loc2);

        assert_eq!(old.unwrap().page_id, 1);
        assert_eq!(index.get(100).unwrap().page_id, 2);
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn test_get_nonexistent() {
        let index = PrimaryEntityIndex::new();
        assert!(index.get(100).is_none());
    }

    #[test]
    fn test_remove() {
        let index = PrimaryEntityIndex::new();
        let loc = EntityLocation::new(1, 10);

        index.insert(100, loc);
        assert!(index.contains(100));

        let removed = index.remove(100);
        assert!(removed.is_some());
        assert!(!index.contains(100));
        assert_eq!(index.len(), 0);
    }

    #[test]
    fn test_remove_nonexistent() {
        let index = PrimaryEntityIndex::new();
        assert!(index.remove(100).is_none());
    }

    #[test]
    fn test_contains() {
        let index = PrimaryEntityIndex::new();
        let loc = EntityLocation::new(1, 10);

        assert!(!index.contains(100));
        index.insert(100, loc);
        assert!(index.contains(100));
    }

    #[test]
    fn test_mark_deleted() {
        let index = PrimaryEntityIndex::new();
        let loc = EntityLocation::new(1, 10);

        index.insert(100, loc);
        let old = index.mark_deleted(100);

        assert_eq!(old.unwrap().page_id, 1);
        assert!(!index.contains(100));
    }

    #[test]
    fn test_mark_deleted_nonexistent() {
        let index = PrimaryEntityIndex::new();
        assert!(index.mark_deleted(100).is_none());
    }

    #[test]
    fn test_update_location() {
        let index = PrimaryEntityIndex::new();
        let loc1 = EntityLocation::new(1, 10);
        let loc2 = EntityLocation::new(2, 20);

        index.insert(100, loc1);
        assert!(index.update_location(100, loc2));
        assert_eq!(index.get(100).unwrap().page_id, 2);
    }

    #[test]
    fn test_update_location_nonexistent() {
        let index = PrimaryEntityIndex::new();
        let loc = EntityLocation::new(1, 10);
        assert!(!index.update_location(100, loc));
    }

    #[test]
    fn test_len_and_is_empty() {
        let index = PrimaryEntityIndex::new();
        assert!(index.is_empty());
        assert_eq!(index.len(), 0);

        index.insert(100, EntityLocation::new(1, 0));
        assert!(!index.is_empty());
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn test_clear() {
        let index = PrimaryEntityIndex::new();
        for i in 0..10 {
            index.insert(i, EntityLocation::new(i, 0));
        }
        assert_eq!(index.len(), 10);

        index.clear();
        assert!(index.is_empty());
        assert_eq!(index.len(), 0);
    }

    // ========================================================================
    // Segment creation tests
    // ========================================================================

    #[test]
    fn test_segment_creation() {
        let index = PrimaryEntityIndex::new();

        // Insert enough entities in a range to trigger segment creation
        // With 25% threshold and SEGMENT_SIZE=4096, need ~1024 entities
        for i in 0..1500 {
            index.insert(i, EntityLocation::new(i, 0));
        }

        let stats = index.stats();
        assert!(stats.segment_count > 0, "Expected segments to be created");
    }

    #[test]
    fn test_sparse_storage() {
        let index = PrimaryEntityIndex::new();

        // Insert scattered entities that shouldn't trigger segment creation
        for i in 0..10 {
            index.insert(i * 10000, EntityLocation::new(i, 0));
        }

        let stats = index.stats();
        assert_eq!(stats.segment_count, 0, "Expected no segments");
        assert_eq!(stats.sparse_count, 10);
    }

    #[test]
    fn test_custom_density_threshold() {
        let index = PrimaryEntityIndex::with_density_threshold(0.5);

        // With 50% threshold, need ~2048 entities in segment to trigger
        for i in 0..1000 {
            index.insert(i, EntityLocation::new(i, 0));
        }

        let stats = index.stats();
        assert_eq!(stats.segment_count, 0, "Should not have created segments at 50% threshold");
    }

    // ========================================================================
    // Iteration tests
    // ========================================================================

    #[test]
    fn test_entity_ids() {
        let index = PrimaryEntityIndex::new();

        index.insert(50, EntityLocation::new(1, 0));
        index.insert(10, EntityLocation::new(2, 0));
        index.insert(30, EntityLocation::new(3, 0));

        let ids = index.entity_ids();
        assert_eq!(ids, vec![10, 30, 50]);
    }

    #[test]
    fn test_iter() {
        let index = PrimaryEntityIndex::new();

        index.insert(50, EntityLocation::new(50, 0));
        index.insert(10, EntityLocation::new(10, 0));
        index.insert(30, EntityLocation::new(30, 0));

        let entries: Vec<_> = index.iter().collect();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].0, 10);
        assert_eq!(entries[1].0, 30);
        assert_eq!(entries[2].0, 50);
    }

    #[test]
    fn test_iter_excludes_tombstones() {
        let index = PrimaryEntityIndex::new();

        index.insert(10, EntityLocation::new(10, 0));
        index.insert(20, EntityLocation::new(20, 0));
        index.insert(30, EntityLocation::new(30, 0));
        index.mark_deleted(20);

        let ids = index.entity_ids();
        assert_eq!(ids, vec![10, 30]);
    }

    // ========================================================================
    // Serialization tests
    // ========================================================================

    #[test]
    fn test_serialization_roundtrip() {
        let index = PrimaryEntityIndex::new();

        for i in 0..100 {
            index.insert(i * 10, EntityLocation::new(i, i as u16));
        }

        let data = index.serialize();
        let restored = PrimaryEntityIndex::deserialize(&data).unwrap();

        assert_eq!(restored.len(), index.len());

        for i in 0..100u64 {
            let orig = index.get(i * 10).unwrap();
            let rest = restored.get(i * 10).unwrap();
            assert_eq!(orig.page_id, rest.page_id);
            assert_eq!(orig.slot_num, rest.slot_num);
        }
    }

    #[test]
    fn test_serialization_empty() {
        let index = PrimaryEntityIndex::new();
        let data = index.serialize();
        let restored = PrimaryEntityIndex::deserialize(&data).unwrap();
        assert!(restored.is_empty());
    }

    #[test]
    fn test_deserialization_too_short() {
        let data = [0u8; 4];
        let result = PrimaryEntityIndex::deserialize(&data);
        assert!(result.is_err());
    }

    #[test]
    fn test_deserialization_truncated_entry() {
        let mut data = Vec::new();
        data.extend_from_slice(&1u64.to_le_bytes()); // count = 1
        data.extend_from_slice(&100u64.to_le_bytes()); // entity_id
        // Missing location bytes

        let result = PrimaryEntityIndex::deserialize(&data);
        assert!(result.is_err());
    }

    // ========================================================================
    // Statistics tests
    // ========================================================================

    #[test]
    fn test_stats() {
        let index = PrimaryEntityIndex::new();

        for i in 0..10 {
            index.insert(i * 10000, EntityLocation::new(i, 0));
        }

        let stats = index.stats();
        assert_eq!(stats.entity_count, 10);
        assert_eq!(stats.sparse_count, 10);
        assert_eq!(stats.segment_count, 0);
    }

    #[test]
    fn test_stats_memory_estimate() {
        let stats = PrimaryIndexStats {
            entity_count: 1000,
            segment_count: 2,
            sparse_count: 500,
        };

        let mem = stats.estimated_memory_bytes();
        assert!(mem > 0);
    }

    // ========================================================================
    // VersionedPrimaryIndex tests
    // ========================================================================

    #[test]
    fn test_versioned_insert_get() {
        let index = VersionedPrimaryIndex::new();
        let loc = EntityLocation::new(1, 10);

        let gen_before = index.generation();
        index.insert(100, loc);
        let gen_after = index.generation();

        assert!(gen_after > gen_before);
        assert_eq!(index.get(100).unwrap().page_id, 1);
    }

    #[test]
    fn test_versioned_remove() {
        let index = VersionedPrimaryIndex::new();
        index.insert(100, EntityLocation::new(1, 10));

        let gen_before = index.generation();
        index.remove(100);
        let gen_after = index.generation();

        assert!(gen_after > gen_before);
        assert!(!index.contains(100));
    }

    #[test]
    fn test_versioned_generation_unchanged_on_get() {
        let index = VersionedPrimaryIndex::new();
        index.insert(100, EntityLocation::new(1, 10));

        let gen_before = index.generation();
        index.get(100);
        let gen_after = index.generation();

        assert_eq!(gen_before, gen_after);
    }

    #[test]
    fn test_versioned_clear() {
        let index = VersionedPrimaryIndex::new();
        for i in 0..10 {
            index.insert(i, EntityLocation::new(i, 0));
        }

        let gen_before = index.generation();
        index.clear();
        let gen_after = index.generation();

        assert!(gen_after > gen_before);
        assert!(index.is_empty());
    }

    #[test]
    fn test_versioned_serialization() {
        let index = VersionedPrimaryIndex::new();
        for i in 0..10 {
            index.insert(i, EntityLocation::new(i, 0));
        }

        let data = index.serialize();
        let restored = VersionedPrimaryIndex::deserialize(&data).unwrap();

        assert_eq!(restored.len(), index.len());
        assert_eq!(restored.generation(), 0); // Generation resets on deserialize
    }

    #[test]
    fn test_versioned_entity_ids() {
        let index = VersionedPrimaryIndex::new();
        index.insert(30, EntityLocation::new(3, 0));
        index.insert(10, EntityLocation::new(1, 0));
        index.insert(20, EntityLocation::new(2, 0));

        let ids = index.entity_ids();
        assert_eq!(ids, vec![10, 20, 30]);
    }

    // ========================================================================
    // Edge case tests
    // ========================================================================

    #[test]
    fn test_max_entity_id() {
        let index = PrimaryEntityIndex::new();
        let max_id = u64::MAX - 1; // Avoid tombstone page
        let loc = EntityLocation::new(1, 1);

        index.insert(max_id, loc);
        assert!(index.contains(max_id));
        assert_eq!(index.get(max_id).unwrap().page_id, 1);
    }

    #[test]
    fn test_zero_entity_id() {
        let index = PrimaryEntityIndex::new();
        let loc = EntityLocation::new(1, 1);

        index.insert(0, loc);
        assert!(index.contains(0));
        assert_eq!(index.get(0).unwrap().page_id, 1);
    }

    #[test]
    fn test_tombstone_not_visible() {
        let index = PrimaryEntityIndex::new();
        index.insert(100, EntityLocation::tombstone());

        assert!(!index.contains(100));
        assert!(index.get(100).is_none());
    }

    #[test]
    fn test_many_inserts_and_removes() {
        let index = PrimaryEntityIndex::new();

        // Insert 1000 entities
        for i in 0..1000 {
            index.insert(i, EntityLocation::new(i, i as u16 % 256));
        }
        assert_eq!(index.len(), 1000);

        // Remove every other entity
        for i in (0..1000).step_by(2) {
            index.remove(i);
        }
        assert_eq!(index.len(), 500);

        // Verify remaining entities
        for i in 0..1000 {
            if i % 2 == 1 {
                assert!(index.contains(i), "Entity {} should exist", i);
            } else {
                assert!(!index.contains(i), "Entity {} should not exist", i);
            }
        }
    }

    #[test]
    fn test_sequential_inserts() {
        let index = PrimaryEntityIndex::new();

        for i in 0..5000 {
            index.insert(i, EntityLocation::new(i / 100, (i % 100) as u16));
        }

        assert_eq!(index.len(), 5000);

        // Verify all entries
        for i in 0..5000 {
            let loc = index.get(i).unwrap();
            assert_eq!(loc.page_id, i / 100);
            assert_eq!(loc.slot_num, (i % 100) as u16);
        }
    }

    #[test]
    fn test_reverse_inserts() {
        let index = PrimaryEntityIndex::new();

        for i in (0..1000).rev() {
            index.insert(i, EntityLocation::new(i, 0));
        }

        assert_eq!(index.len(), 1000);
        let ids = index.entity_ids();
        for (expected, actual) in (0..1000).zip(ids.iter()) {
            assert_eq!(expected, *actual);
        }
    }

    #[test]
    fn test_random_access_pattern() {
        let index = PrimaryEntityIndex::new();

        // Insert with gaps
        let ids: Vec<u64> = vec![100, 5000, 50, 10000, 1, 999, 500];
        for &id in &ids {
            index.insert(id, EntityLocation::new(id, 0));
        }

        assert_eq!(index.len(), ids.len());

        for &id in &ids {
            assert!(index.contains(id));
        }
    }
}
