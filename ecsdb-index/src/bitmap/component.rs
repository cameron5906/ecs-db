//! Component bitmap index implementation.
//!
//! This module provides bitmap-based indexing for ECS component membership,
//! using RoaringBitmap for efficient compressed storage and fast set operations.

use std::collections::HashMap;

use parking_lot::RwLock;
use roaring::RoaringBitmap;
use serde::{Deserialize, Serialize};

use crate::traits::IndexError;

/// Component ID type.
pub type ComponentId = u32;

/// Entity ID type (maps to bitmap position).
///
/// Note: RoaringBitmap uses u32 internally, so entity IDs > u32::MAX
/// are not supported. For larger ID spaces, a segmented approach would be needed.
pub type EntityId = u64;

// ============================================================================
// ComponentBitmap - Single component's bitmap
// ============================================================================

/// A bitmap tracking which entities have a specific component.
///
/// Each bit position represents an entity ID, and a set bit indicates
/// the entity has this component.
///
/// # Example
///
/// ```rust
/// use ecsdb_index::bitmap::ComponentBitmap;
///
/// let mut bitmap = ComponentBitmap::new(1); // Component ID 1
/// bitmap.add(100); // Entity 100 has this component
/// bitmap.add(200); // Entity 200 has this component
///
/// assert!(bitmap.contains(100));
/// assert!(!bitmap.contains(150));
/// assert_eq!(bitmap.count(), 2);
/// ```
#[derive(Debug, Clone)]
pub struct ComponentBitmap {
    component_id: ComponentId,
    bitmap: RoaringBitmap,
    dirty: bool,
}

impl ComponentBitmap {
    /// Creates a new empty bitmap for a component.
    pub fn new(component_id: ComponentId) -> Self {
        Self {
            component_id,
            bitmap: RoaringBitmap::new(),
            dirty: false,
        }
    }

    /// Creates a bitmap from existing RoaringBitmap data.
    pub fn from_bitmap(component_id: ComponentId, bitmap: RoaringBitmap) -> Self {
        Self {
            component_id,
            bitmap,
            dirty: false,
        }
    }

    /// Returns the component ID this bitmap represents.
    pub fn component_id(&self) -> ComponentId {
        self.component_id
    }

    /// Adds an entity to this component's bitmap.
    ///
    /// Returns `true` if the entity was newly added, `false` if already present.
    /// Returns `false` if the entity ID exceeds u32::MAX.
    pub fn add(&mut self, entity_id: EntityId) -> bool {
        if entity_id > u32::MAX as u64 {
            return false;
        }

        let added = self.bitmap.insert(entity_id as u32);
        if added {
            self.dirty = true;
        }
        added
    }

    /// Removes an entity from this component's bitmap.
    ///
    /// Returns `true` if the entity was present and removed.
    pub fn remove(&mut self, entity_id: EntityId) -> bool {
        if entity_id > u32::MAX as u64 {
            return false;
        }

        let removed = self.bitmap.remove(entity_id as u32);
        if removed {
            self.dirty = true;
        }
        removed
    }

    /// Checks if an entity has this component.
    pub fn contains(&self, entity_id: EntityId) -> bool {
        if entity_id > u32::MAX as u64 {
            return false;
        }
        self.bitmap.contains(entity_id as u32)
    }

    /// Returns the number of entities with this component.
    pub fn count(&self) -> u64 {
        self.bitmap.len()
    }

    /// Returns `true` if no entities have this component.
    pub fn is_empty(&self) -> bool {
        self.bitmap.is_empty()
    }

    /// Returns an iterator over all entity IDs with this component.
    pub fn iter(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.bitmap.iter().map(|id| id as EntityId)
    }

    /// Returns a reference to the underlying RoaringBitmap.
    pub fn bitmap(&self) -> &RoaringBitmap {
        &self.bitmap
    }

    /// Returns a mutable reference to the underlying RoaringBitmap.
    ///
    /// Marks the bitmap as dirty.
    pub fn bitmap_mut(&mut self) -> &mut RoaringBitmap {
        self.dirty = true;
        &mut self.bitmap
    }

    /// Returns `true` if the bitmap has been modified since last save.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Clears the dirty flag (call after persisting).
    pub fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    /// Marks the bitmap as dirty.
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Clears all entities from this bitmap.
    pub fn clear(&mut self) {
        if !self.bitmap.is_empty() {
            self.bitmap.clear();
            self.dirty = true;
        }
    }

    /// Returns the minimum entity ID in this bitmap, if any.
    pub fn min(&self) -> Option<EntityId> {
        self.bitmap.min().map(|id| id as EntityId)
    }

    /// Returns the maximum entity ID in this bitmap, if any.
    pub fn max(&self) -> Option<EntityId> {
        self.bitmap.max().map(|id| id as EntityId)
    }

    /// Serializes the bitmap to bytes.
    ///
    /// Format: [component_id: 4 bytes][bitmap data]
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&self.component_id.to_le_bytes());
        self.bitmap.serialize_into(&mut buf).expect("serialize to Vec cannot fail");
        buf
    }

    /// Deserializes a bitmap from bytes.
    pub fn deserialize(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 4 {
            return Err(IndexError::DeserializationError(
                "ComponentBitmap data too short".into(),
            ));
        }

        let component_id = u32::from_le_bytes(data[0..4].try_into().unwrap());
        let bitmap = RoaringBitmap::deserialize_from(&data[4..])
            .map_err(|e| IndexError::DeserializationError(e.to_string()))?;

        Ok(Self {
            component_id,
            bitmap,
            dirty: false,
        })
    }

    /// Returns statistics about this bitmap.
    pub fn stats(&self) -> BitmapStats {
        BitmapStats {
            component_id: self.component_id,
            cardinality: self.bitmap.len(),
            serialized_bytes: self.bitmap.serialized_size(),
            min_entity: self.bitmap.min(),
            max_entity: self.bitmap.max(),
        }
    }
}

// ============================================================================
// BitmapStats
// ============================================================================

/// Statistics for a single component bitmap.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BitmapStats {
    /// The component ID.
    pub component_id: ComponentId,
    /// Number of entities with this component.
    pub cardinality: u64,
    /// Size when serialized.
    pub serialized_bytes: usize,
    /// Minimum entity ID in the bitmap.
    pub min_entity: Option<u32>,
    /// Maximum entity ID in the bitmap.
    pub max_entity: Option<u32>,
}

// ============================================================================
// ComponentBitmapIndex - Manager for all component bitmaps
// ============================================================================

/// The component bitmap index manages all component bitmaps.
///
/// This is the main entry point for component-based queries, providing
/// efficient set operations across components.
///
/// # Thread Safety
///
/// All operations are thread-safe through internal RwLock synchronization.
///
/// # Example
///
/// ```rust
/// use ecsdb_index::bitmap::ComponentBitmapIndex;
///
/// let index = ComponentBitmapIndex::new();
///
/// // Entity 1 has Position (1) and Velocity (2)
/// index.add_component(1, 1);
/// index.add_component(1, 2);
///
/// // Entity 2 has only Position
/// index.add_component(2, 1);
///
/// // Find entities with both Position AND Velocity
/// let result = index.entities_with_all(&[1, 2]);
/// assert_eq!(result, vec![1]);
///
/// // Find entities with Position OR Velocity
/// let result = index.entities_with_any(&[1, 2]);
/// assert!(result.contains(&1));
/// assert!(result.contains(&2));
/// ```
pub struct ComponentBitmapIndex {
    bitmaps: RwLock<HashMap<ComponentId, ComponentBitmap>>,
}

impl ComponentBitmapIndex {
    /// Creates a new empty component bitmap index.
    pub fn new() -> Self {
        Self {
            bitmaps: RwLock::new(HashMap::new()),
        }
    }

    /// Creates an index with pre-allocated capacity for the given number of components.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            bitmaps: RwLock::new(HashMap::with_capacity(capacity)),
        }
    }

    /// Registers a new component type (creates an empty bitmap).
    ///
    /// This is optional - components are auto-registered on first use.
    pub fn register_component(&self, component_id: ComponentId) {
        let mut bitmaps = self.bitmaps.write();
        bitmaps
            .entry(component_id)
            .or_insert_with(|| ComponentBitmap::new(component_id));
    }

    /// Adds a component to an entity.
    ///
    /// Returns `true` if the component was newly added to the entity.
    pub fn add_component(&self, entity_id: EntityId, component_id: ComponentId) -> bool {
        let mut bitmaps = self.bitmaps.write();
        let bitmap = bitmaps
            .entry(component_id)
            .or_insert_with(|| ComponentBitmap::new(component_id));
        bitmap.add(entity_id)
    }

    /// Removes a component from an entity.
    ///
    /// Returns `true` if the entity had the component and it was removed.
    pub fn remove_component(&self, entity_id: EntityId, component_id: ComponentId) -> bool {
        let mut bitmaps = self.bitmaps.write();
        if let Some(bitmap) = bitmaps.get_mut(&component_id) {
            bitmap.remove(entity_id)
        } else {
            false
        }
    }

    /// Checks if an entity has a specific component.
    pub fn has_component(&self, entity_id: EntityId, component_id: ComponentId) -> bool {
        let bitmaps = self.bitmaps.read();
        bitmaps
            .get(&component_id)
            .map(|b| b.contains(entity_id))
            .unwrap_or(false)
    }

    /// Gets all component IDs for an entity.
    pub fn get_components(&self, entity_id: EntityId) -> Vec<ComponentId> {
        let bitmaps = self.bitmaps.read();
        bitmaps
            .iter()
            .filter(|(_, bitmap)| bitmap.contains(entity_id))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Gets a clone of the bitmap for a component.
    pub fn get_bitmap(&self, component_id: ComponentId) -> Option<RoaringBitmap> {
        let bitmaps = self.bitmaps.read();
        bitmaps.get(&component_id).map(|b| b.bitmap().clone())
    }

    /// Removes all components from an entity (for entity deletion).
    pub fn remove_entity(&self, entity_id: EntityId) {
        let mut bitmaps = self.bitmaps.write();
        for bitmap in bitmaps.values_mut() {
            bitmap.remove(entity_id);
        }
    }

    /// Gets all entities with a specific component.
    pub fn entities_with_component(&self, component_id: ComponentId) -> Vec<EntityId> {
        let bitmaps = self.bitmaps.read();
        bitmaps
            .get(&component_id)
            .map(|b| b.iter().collect())
            .unwrap_or_default()
    }

    /// Gets entities with ALL specified components (intersection).
    ///
    /// Returns entities that have every component in the list.
    /// Returns empty if any component has no entities or component_ids is empty.
    pub fn entities_with_all(&self, component_ids: &[ComponentId]) -> Vec<EntityId> {
        if component_ids.is_empty() {
            return Vec::new();
        }

        let bitmaps = self.bitmaps.read();

        // Start with first component's bitmap
        let mut result = match bitmaps.get(&component_ids[0]) {
            Some(b) => b.bitmap().clone(),
            None => return Vec::new(),
        };

        // Intersect with remaining components
        for &component_id in &component_ids[1..] {
            match bitmaps.get(&component_id) {
                Some(b) => result &= b.bitmap(),
                None => return Vec::new(),
            }
        }

        result.iter().map(|id| id as EntityId).collect()
    }

    /// Gets entities with ANY of the specified components (union).
    ///
    /// Returns entities that have at least one component in the list.
    pub fn entities_with_any(&self, component_ids: &[ComponentId]) -> Vec<EntityId> {
        if component_ids.is_empty() {
            return Vec::new();
        }

        let bitmaps = self.bitmaps.read();
        let mut result = RoaringBitmap::new();

        for &component_id in component_ids {
            if let Some(b) = bitmaps.get(&component_id) {
                result |= b.bitmap();
            }
        }

        result.iter().map(|id| id as EntityId).collect()
    }

    /// Gets entities with specified components but NOT excluded components.
    ///
    /// Returns entities that have all `with_components` and none of `without_components`.
    pub fn entities_with_without(
        &self,
        with_components: &[ComponentId],
        without_components: &[ComponentId],
    ) -> Vec<EntityId> {
        if with_components.is_empty() {
            return Vec::new();
        }

        let bitmaps = self.bitmaps.read();

        // Get entities with required components
        let mut result = match bitmaps.get(&with_components[0]) {
            Some(b) => b.bitmap().clone(),
            None => return Vec::new(),
        };

        for &component_id in &with_components[1..] {
            match bitmaps.get(&component_id) {
                Some(b) => result &= b.bitmap(),
                None => return Vec::new(),
            }
        }

        // Remove entities with excluded components
        for &component_id in without_components {
            if let Some(b) = bitmaps.get(&component_id) {
                result -= b.bitmap();
            }
        }

        result.iter().map(|id| id as EntityId).collect()
    }

    /// Counts entities with a specific component.
    pub fn count_with_component(&self, component_id: ComponentId) -> u64 {
        let bitmaps = self.bitmaps.read();
        bitmaps.get(&component_id).map(|b| b.count()).unwrap_or(0)
    }

    /// Counts entities with all specified components.
    pub fn count_with_all(&self, component_ids: &[ComponentId]) -> u64 {
        if component_ids.is_empty() {
            return 0;
        }

        let bitmaps = self.bitmaps.read();

        let mut result = match bitmaps.get(&component_ids[0]) {
            Some(b) => b.bitmap().clone(),
            None => return 0,
        };

        for &component_id in &component_ids[1..] {
            match bitmaps.get(&component_id) {
                Some(b) => result &= b.bitmap(),
                None => return 0,
            }
        }

        result.len()
    }

    /// Counts entities with any of the specified components.
    pub fn count_with_any(&self, component_ids: &[ComponentId]) -> u64 {
        if component_ids.is_empty() {
            return 0;
        }

        let bitmaps = self.bitmaps.read();
        let mut result = RoaringBitmap::new();

        for &component_id in component_ids {
            if let Some(b) = bitmaps.get(&component_id) {
                result |= b.bitmap();
            }
        }

        result.len()
    }

    /// Returns the number of registered component types.
    pub fn component_count(&self) -> usize {
        self.bitmaps.read().len()
    }

    /// Returns all registered component IDs.
    pub fn component_ids(&self) -> Vec<ComponentId> {
        self.bitmaps.read().keys().copied().collect()
    }

    /// Checks if a component type is registered.
    pub fn has_component_type(&self, component_id: ComponentId) -> bool {
        self.bitmaps.read().contains_key(&component_id)
    }

    /// Clears all data from the index.
    pub fn clear(&self) {
        self.bitmaps.write().clear();
    }

    /// Clears all entities from a specific component's bitmap.
    pub fn clear_component(&self, component_id: ComponentId) {
        let mut bitmaps = self.bitmaps.write();
        if let Some(bitmap) = bitmaps.get_mut(&component_id) {
            bitmap.clear();
        }
    }

    /// Removes a component type entirely from the index.
    pub fn remove_component_type(&self, component_id: ComponentId) -> bool {
        self.bitmaps.write().remove(&component_id).is_some()
    }

    /// Returns statistics about the entire index.
    pub fn stats(&self) -> ComponentIndexStats {
        let bitmaps = self.bitmaps.read();

        let mut total_bytes = 0usize;
        let mut max_entity_id = 0u64;
        let mut component_stats = Vec::with_capacity(bitmaps.len());

        for bitmap in bitmaps.values() {
            let stats = bitmap.stats();
            if let Some(max) = stats.max_entity {
                max_entity_id = max_entity_id.max(max as u64);
            }
            total_bytes += stats.serialized_bytes;
            component_stats.push(stats);
        }

        ComponentIndexStats {
            component_count: bitmaps.len(),
            total_serialized_bytes: total_bytes,
            max_entity_id,
            component_stats,
        }
    }

    /// Serializes the entire index to bytes.
    ///
    /// Format: [count: 4 bytes][bitmap_len: 4 bytes][bitmap_data]...
    pub fn serialize(&self) -> Vec<u8> {
        let bitmaps = self.bitmaps.read();
        let mut buf = Vec::new();

        // Header: number of bitmaps
        buf.extend_from_slice(&(bitmaps.len() as u32).to_le_bytes());

        // Each bitmap with length prefix
        for bitmap in bitmaps.values() {
            let data = bitmap.serialize();
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
            buf.extend_from_slice(&data);
        }

        buf
    }

    /// Deserializes an index from bytes.
    pub fn deserialize(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 4 {
            return Err(IndexError::DeserializationError(
                "ComponentBitmapIndex data too short".into(),
            ));
        }

        let count = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
        let mut offset = 4;
        let mut bitmaps = HashMap::with_capacity(count);

        for _ in 0..count {
            if offset + 4 > data.len() {
                return Err(IndexError::DeserializationError(
                    "Truncated bitmap length".into(),
                ));
            }

            let len = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
            offset += 4;

            if offset + len > data.len() {
                return Err(IndexError::DeserializationError(
                    "Truncated bitmap data".into(),
                ));
            }

            let bitmap = ComponentBitmap::deserialize(&data[offset..offset + len])?;
            bitmaps.insert(bitmap.component_id(), bitmap);
            offset += len;
        }

        Ok(Self {
            bitmaps: RwLock::new(bitmaps),
        })
    }

    /// Returns true if any bitmaps have been modified.
    pub fn is_dirty(&self) -> bool {
        self.bitmaps.read().values().any(|b| b.is_dirty())
    }

    /// Clears all dirty flags.
    pub fn clear_dirty(&self) {
        let mut bitmaps = self.bitmaps.write();
        for bitmap in bitmaps.values_mut() {
            bitmap.clear_dirty();
        }
    }

    /// Returns component IDs with dirty bitmaps.
    pub fn dirty_components(&self) -> Vec<ComponentId> {
        self.bitmaps
            .read()
            .iter()
            .filter(|(_, b)| b.is_dirty())
            .map(|(id, _)| *id)
            .collect()
    }
}

impl Default for ComponentBitmapIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ComponentBitmapIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let bitmaps = self.bitmaps.read();
        f.debug_struct("ComponentBitmapIndex")
            .field("component_count", &bitmaps.len())
            .field(
                "total_entities",
                &bitmaps.values().map(|b| b.count()).sum::<u64>(),
            )
            .finish()
    }
}

// ============================================================================
// ComponentIndexStats
// ============================================================================

/// Statistics for the entire component bitmap index.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentIndexStats {
    /// Number of registered component types.
    pub component_count: usize,
    /// Total serialized size in bytes.
    pub total_serialized_bytes: usize,
    /// Maximum entity ID across all bitmaps.
    pub max_entity_id: u64,
    /// Per-component statistics.
    pub component_stats: Vec<BitmapStats>,
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // ComponentBitmap tests
    // ========================================================================

    #[test]
    fn test_component_bitmap_new() {
        let bitmap = ComponentBitmap::new(42);
        assert_eq!(bitmap.component_id(), 42);
        assert!(bitmap.is_empty());
        assert_eq!(bitmap.count(), 0);
        assert!(!bitmap.is_dirty());
    }

    #[test]
    fn test_component_bitmap_add() {
        let mut bitmap = ComponentBitmap::new(1);
        assert!(bitmap.add(100));
        assert!(!bitmap.add(100)); // Already present
        assert!(bitmap.contains(100));
        assert_eq!(bitmap.count(), 1);
        assert!(bitmap.is_dirty());
    }

    #[test]
    fn test_component_bitmap_remove() {
        let mut bitmap = ComponentBitmap::new(1);
        bitmap.add(100);
        bitmap.clear_dirty();

        assert!(bitmap.remove(100));
        assert!(!bitmap.remove(100)); // Already removed
        assert!(!bitmap.contains(100));
        assert!(bitmap.is_dirty());
    }

    #[test]
    fn test_component_bitmap_large_entity_id() {
        let mut bitmap = ComponentBitmap::new(1);
        let large_id = (u32::MAX as u64) + 1;

        assert!(!bitmap.add(large_id));
        assert!(!bitmap.contains(large_id));
        assert!(!bitmap.remove(large_id));
    }

    #[test]
    fn test_component_bitmap_iter() {
        let mut bitmap = ComponentBitmap::new(1);
        bitmap.add(1);
        bitmap.add(5);
        bitmap.add(10);

        let ids: Vec<_> = bitmap.iter().collect();
        assert_eq!(ids, vec![1, 5, 10]);
    }

    #[test]
    fn test_component_bitmap_min_max() {
        let mut bitmap = ComponentBitmap::new(1);
        assert!(bitmap.min().is_none());
        assert!(bitmap.max().is_none());

        bitmap.add(50);
        bitmap.add(10);
        bitmap.add(100);

        assert_eq!(bitmap.min(), Some(10));
        assert_eq!(bitmap.max(), Some(100));
    }

    #[test]
    fn test_component_bitmap_clear() {
        let mut bitmap = ComponentBitmap::new(1);
        bitmap.add(1);
        bitmap.add(2);
        bitmap.clear_dirty();

        bitmap.clear();
        assert!(bitmap.is_empty());
        assert!(bitmap.is_dirty());
    }

    #[test]
    fn test_component_bitmap_serialization() {
        let mut bitmap = ComponentBitmap::new(42);
        bitmap.add(1);
        bitmap.add(100);
        bitmap.add(1000);

        let data = bitmap.serialize();
        let restored = ComponentBitmap::deserialize(&data).unwrap();

        assert_eq!(restored.component_id(), 42);
        assert!(restored.contains(1));
        assert!(restored.contains(100));
        assert!(restored.contains(1000));
        assert!(!restored.contains(500));
    }

    #[test]
    fn test_component_bitmap_deserialize_too_short() {
        let data = vec![1, 2, 3]; // Less than 4 bytes
        let result = ComponentBitmap::deserialize(&data);
        assert!(matches!(result, Err(IndexError::DeserializationError(_))));
    }

    #[test]
    fn test_component_bitmap_stats() {
        let mut bitmap = ComponentBitmap::new(5);
        bitmap.add(10);
        bitmap.add(20);
        bitmap.add(30);

        let stats = bitmap.stats();
        assert_eq!(stats.component_id, 5);
        assert_eq!(stats.cardinality, 3);
        assert_eq!(stats.min_entity, Some(10));
        assert_eq!(stats.max_entity, Some(30));
        assert!(stats.serialized_bytes > 0);
    }

    #[test]
    fn test_component_bitmap_from_bitmap() {
        let mut rb = RoaringBitmap::new();
        rb.insert(1);
        rb.insert(2);

        let bitmap = ComponentBitmap::from_bitmap(10, rb);
        assert_eq!(bitmap.component_id(), 10);
        assert!(bitmap.contains(1));
        assert!(bitmap.contains(2));
        assert!(!bitmap.is_dirty());
    }

    // ========================================================================
    // ComponentBitmapIndex tests
    // ========================================================================

    #[test]
    fn test_index_new() {
        let index = ComponentBitmapIndex::new();
        assert_eq!(index.component_count(), 0);
        assert!(!index.is_dirty());
    }

    #[test]
    fn test_index_add_remove_component() {
        let index = ComponentBitmapIndex::new();

        assert!(index.add_component(1, 100));
        assert!(index.has_component(1, 100));

        assert!(index.remove_component(1, 100));
        assert!(!index.has_component(1, 100));
    }

    #[test]
    fn test_index_get_components() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(1, 200);
        index.add_component(1, 300);

        let mut components = index.get_components(1);
        components.sort();
        assert_eq!(components, vec![100, 200, 300]);

        assert!(index.get_components(999).is_empty());
    }

    #[test]
    fn test_index_remove_entity() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(1, 200);
        index.add_component(2, 100);

        index.remove_entity(1);

        assert!(!index.has_component(1, 100));
        assert!(!index.has_component(1, 200));
        assert!(index.has_component(2, 100));
    }

    #[test]
    fn test_index_entities_with_all() {
        let index = ComponentBitmapIndex::new();

        // Entity 1 has Position(1) and Velocity(2)
        index.add_component(1, 1);
        index.add_component(1, 2);

        // Entity 2 has only Position
        index.add_component(2, 1);

        // Entity 3 has Position and Velocity
        index.add_component(3, 1);
        index.add_component(3, 2);

        let mut result = index.entities_with_all(&[1, 2]);
        result.sort();
        assert_eq!(result, vec![1, 3]);

        // Empty if component doesn't exist
        assert!(index.entities_with_all(&[999]).is_empty());

        // Empty for empty input
        assert!(index.entities_with_all(&[]).is_empty());
    }

    #[test]
    fn test_index_entities_with_any() {
        let index = ComponentBitmapIndex::new();

        index.add_component(1, 1);
        index.add_component(2, 2);
        index.add_component(3, 3);

        let mut result = index.entities_with_any(&[1, 2]);
        result.sort();
        assert_eq!(result, vec![1, 2]);

        // Empty for empty input
        assert!(index.entities_with_any(&[]).is_empty());
    }

    #[test]
    fn test_index_entities_with_without() {
        let index = ComponentBitmapIndex::new();

        index.add_component(1, 1);
        index.add_component(1, 2); // Has excluded component
        index.add_component(2, 1);
        index.add_component(3, 1);
        index.add_component(3, 2); // Has excluded component

        let result = index.entities_with_without(&[1], &[2]);
        assert_eq!(result, vec![2]);

        // Empty for empty with_components
        assert!(index.entities_with_without(&[], &[2]).is_empty());
    }

    #[test]
    fn test_index_count_operations() {
        let index = ComponentBitmapIndex::new();

        index.add_component(1, 1);
        index.add_component(2, 1);
        index.add_component(3, 1);
        index.add_component(1, 2);
        index.add_component(2, 2);

        assert_eq!(index.count_with_component(1), 3);
        assert_eq!(index.count_with_component(2), 2);
        assert_eq!(index.count_with_component(999), 0);

        assert_eq!(index.count_with_all(&[1, 2]), 2);
        assert_eq!(index.count_with_all(&[1]), 3);
        assert_eq!(index.count_with_all(&[]), 0);

        assert_eq!(index.count_with_any(&[1, 2]), 3);
        assert_eq!(index.count_with_any(&[]), 0);
    }

    #[test]
    fn test_index_component_management() {
        let index = ComponentBitmapIndex::new();

        index.register_component(100);
        assert!(index.has_component_type(100));
        assert_eq!(index.component_count(), 1);

        index.add_component(1, 200);
        let mut ids = index.component_ids();
        ids.sort();
        assert_eq!(ids, vec![100, 200]);

        assert!(index.remove_component_type(100));
        assert!(!index.has_component_type(100));
    }

    #[test]
    fn test_index_clear() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(2, 200);

        index.clear();
        assert_eq!(index.component_count(), 0);
    }

    #[test]
    fn test_index_clear_component() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(2, 100);
        index.add_component(1, 200);

        index.clear_component(100);
        assert_eq!(index.count_with_component(100), 0);
        assert_eq!(index.count_with_component(200), 1);
    }

    #[test]
    fn test_index_serialization() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(2, 100);
        index.add_component(1, 200);

        let data = index.serialize();
        let restored = ComponentBitmapIndex::deserialize(&data).unwrap();

        assert!(restored.has_component(1, 100));
        assert!(restored.has_component(2, 100));
        assert!(restored.has_component(1, 200));
        assert!(!restored.has_component(2, 200));
    }

    #[test]
    fn test_index_deserialize_too_short() {
        let data = vec![1, 2, 3]; // Less than 4 bytes
        let result = ComponentBitmapIndex::deserialize(&data);
        assert!(matches!(result, Err(IndexError::DeserializationError(_))));
    }

    #[test]
    fn test_index_deserialize_truncated_length() {
        let mut data = Vec::new();
        data.extend_from_slice(&1u32.to_le_bytes()); // Says 1 bitmap
        // But no length for the bitmap
        let result = ComponentBitmapIndex::deserialize(&data);
        assert!(matches!(result, Err(IndexError::DeserializationError(_))));
    }

    #[test]
    fn test_index_deserialize_truncated_data() {
        let mut data = Vec::new();
        data.extend_from_slice(&1u32.to_le_bytes()); // 1 bitmap
        data.extend_from_slice(&100u32.to_le_bytes()); // Says 100 bytes
        data.extend_from_slice(&[1, 2, 3]); // But only 3 bytes
        let result = ComponentBitmapIndex::deserialize(&data);
        assert!(matches!(result, Err(IndexError::DeserializationError(_))));
    }

    #[test]
    fn test_index_stats() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(100, 100);
        index.add_component(1, 200);

        let stats = index.stats();
        assert_eq!(stats.component_count, 2);
        assert_eq!(stats.max_entity_id, 100);
        assert_eq!(stats.component_stats.len(), 2);
    }

    #[test]
    fn test_index_dirty_tracking() {
        let index = ComponentBitmapIndex::new();

        assert!(!index.is_dirty());

        index.add_component(1, 100);
        assert!(index.is_dirty());

        let dirty = index.dirty_components();
        assert_eq!(dirty, vec![100]);

        index.clear_dirty();
        assert!(!index.is_dirty());
        assert!(index.dirty_components().is_empty());
    }

    #[test]
    fn test_index_get_bitmap() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(2, 100);

        let bitmap = index.get_bitmap(100).unwrap();
        assert_eq!(bitmap.len(), 2);

        assert!(index.get_bitmap(999).is_none());
    }

    #[test]
    fn test_index_debug() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(2, 100);

        let debug = format!("{:?}", index);
        assert!(debug.contains("ComponentBitmapIndex"));
        assert!(debug.contains("component_count"));
    }

    #[test]
    fn test_index_default() {
        let index = ComponentBitmapIndex::default();
        assert_eq!(index.component_count(), 0);
    }

    #[test]
    fn test_index_with_capacity() {
        let index = ComponentBitmapIndex::with_capacity(100);
        assert_eq!(index.component_count(), 0);
    }

    #[test]
    fn test_index_entities_with_component() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(5, 100);
        index.add_component(10, 100);

        let entities = index.entities_with_component(100);
        assert_eq!(entities, vec![1, 5, 10]);

        assert!(index.entities_with_component(999).is_empty());
    }

    #[test]
    fn test_bitmap_stats_serialization() {
        let stats = BitmapStats {
            component_id: 42,
            cardinality: 1000,
            serialized_bytes: 256,
            min_entity: Some(1),
            max_entity: Some(999),
        };

        let json = serde_json::to_string(&stats).unwrap();
        let restored: BitmapStats = serde_json::from_str(&json).unwrap();
        assert_eq!(stats.component_id, restored.component_id);
        assert_eq!(stats.cardinality, restored.cardinality);
    }

    #[test]
    fn test_component_index_stats_serialization() {
        let stats = ComponentIndexStats {
            component_count: 5,
            total_serialized_bytes: 1024,
            max_entity_id: 10000,
            component_stats: vec![],
        };

        let json = serde_json::to_string(&stats).unwrap();
        let restored: ComponentIndexStats = serde_json::from_str(&json).unwrap();
        assert_eq!(stats.component_count, restored.component_count);
    }
}
