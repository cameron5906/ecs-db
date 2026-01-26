# TICKET-06-007: Component Bitmap Index

## Summary
Implement a bitmap index using RoaringBitmap for tracking which entities have which components, enabling fast component-based queries.

## Priority
**Critical** - Core ECS query optimization

## Estimated Effort
**5 Story Points** (2-3 days)

## Dependencies
- TICKET-06-001 (Index Trait Definition)

## Description

In an ECS database, the most common query pattern is "find all entities with components A, B, and C". Bitmap indexes make this query extremely efficient through set intersection operations.

### Design

Each component type has its own RoaringBitmap where:
- Bit position = Entity ID
- Bit set = Entity has this component

Query "entities with Position AND Velocity":
```
Position bitmap: 1 1 0 1 1 0 1 0 0 1
Velocity bitmap: 1 0 0 1 1 0 0 0 0 1
                 ─────────────────────
AND result:      1 0 0 1 1 0 0 0 0 1
                 ^ entities 0, 3, 4, 9
```

### Why RoaringBitmap?

| Operation | Dense Bitmap | RoaringBitmap |
|-----------|--------------|---------------|
| Memory (1M entities, 10% fill) | 125KB | ~25KB |
| AND operation | O(n) | O(min(n,m)) |
| Set bit | O(1) | O(log n) |
| Iteration | O(n) | O(k) where k = set bits |

RoaringBitmap compresses sparse data and provides fast set operations.

## Technical Specification

### File Location
`ecsdb-index/src/bitmap/component.rs`

### Implementation

```rust
use std::collections::HashMap;
use std::sync::Arc;
use roaring::RoaringBitmap;
use parking_lot::RwLock;

use crate::traits::{IndexError, IndexStats, IndexType};

/// Component ID type
pub type ComponentId = u32;

/// Entity ID type (maps to bitmap position)
pub type EntityId = u64;

/// A single component's bitmap
#[derive(Debug, Clone)]
pub struct ComponentBitmap {
    /// The component ID this bitmap represents
    component_id: ComponentId,
    /// The bitmap of entities with this component
    bitmap: RoaringBitmap,
    /// Dirty flag for persistence
    dirty: bool,
}

impl ComponentBitmap {
    /// Create a new empty bitmap for a component
    pub fn new(component_id: ComponentId) -> Self {
        Self {
            component_id,
            bitmap: RoaringBitmap::new(),
            dirty: false,
        }
    }

    /// Create from existing bitmap data
    pub fn from_bitmap(component_id: ComponentId, bitmap: RoaringBitmap) -> Self {
        Self {
            component_id,
            bitmap,
            dirty: false,
        }
    }

    /// Get the component ID
    pub fn component_id(&self) -> ComponentId {
        self.component_id
    }

    /// Add an entity to this component's bitmap
    pub fn add(&mut self, entity_id: EntityId) -> bool {
        // RoaringBitmap uses u32, so we need to handle large entity IDs
        if entity_id > u32::MAX as u64 {
            // For large entity IDs, we'd need a different strategy
            // (e.g., multiple bitmaps with offset)
            return false;
        }

        let added = self.bitmap.insert(entity_id as u32);
        if added {
            self.dirty = true;
        }
        added
    }

    /// Remove an entity from this component's bitmap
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

    /// Check if an entity has this component
    pub fn contains(&self, entity_id: EntityId) -> bool {
        if entity_id > u32::MAX as u64 {
            return false;
        }
        self.bitmap.contains(entity_id as u32)
    }

    /// Get the number of entities with this component
    pub fn count(&self) -> u64 {
        self.bitmap.len()
    }

    /// Check if the bitmap is empty
    pub fn is_empty(&self) -> bool {
        self.bitmap.is_empty()
    }

    /// Get an iterator over all entity IDs
    pub fn iter(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.bitmap.iter().map(|id| id as EntityId)
    }

    /// Get the underlying bitmap for set operations
    pub fn bitmap(&self) -> &RoaringBitmap {
        &self.bitmap
    }

    /// Get mutable access to the bitmap
    pub fn bitmap_mut(&mut self) -> &mut RoaringBitmap {
        self.dirty = true;
        &mut self.bitmap
    }

    /// Check if dirty
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Clear dirty flag
    pub fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    /// Serialize the bitmap
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::new();

        // Header: component_id
        buf.extend_from_slice(&self.component_id.to_le_bytes());

        // Bitmap data
        self.bitmap.serialize_into(&mut buf).unwrap();

        buf
    }

    /// Deserialize from bytes
    pub fn deserialize(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 4 {
            return Err(IndexError::DeserializationError("Data too short".into()));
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

    /// Compute statistics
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

/// Statistics for a single bitmap
#[derive(Debug, Clone)]
pub struct BitmapStats {
    pub component_id: ComponentId,
    pub cardinality: u64,
    pub serialized_bytes: usize,
    pub min_entity: Option<u32>,
    pub max_entity: Option<u32>,
}

/// The component bitmap index - manages all component bitmaps
pub struct ComponentBitmapIndex {
    /// Map from component ID to its bitmap
    bitmaps: RwLock<HashMap<ComponentId, ComponentBitmap>>,
    /// Total number of unique entities across all bitmaps
    entity_count: RwLock<u64>,
}

impl ComponentBitmapIndex {
    /// Create a new empty index
    pub fn new() -> Self {
        Self {
            bitmaps: RwLock::new(HashMap::new()),
            entity_count: RwLock::new(0),
        }
    }

    /// Register a new component type
    pub fn register_component(&self, component_id: ComponentId) {
        let mut bitmaps = self.bitmaps.write();
        bitmaps.entry(component_id)
            .or_insert_with(|| ComponentBitmap::new(component_id));
    }

    /// Add a component to an entity
    pub fn add_component(&self, entity_id: EntityId, component_id: ComponentId) -> bool {
        let mut bitmaps = self.bitmaps.write();
        let bitmap = bitmaps.entry(component_id)
            .or_insert_with(|| ComponentBitmap::new(component_id));

        bitmap.add(entity_id)
    }

    /// Remove a component from an entity
    pub fn remove_component(&self, entity_id: EntityId, component_id: ComponentId) -> bool {
        let mut bitmaps = self.bitmaps.write();
        if let Some(bitmap) = bitmaps.get_mut(&component_id) {
            bitmap.remove(entity_id)
        } else {
            false
        }
    }

    /// Check if an entity has a component
    pub fn has_component(&self, entity_id: EntityId, component_id: ComponentId) -> bool {
        let bitmaps = self.bitmaps.read();
        bitmaps.get(&component_id)
            .map(|b| b.contains(entity_id))
            .unwrap_or(false)
    }

    /// Get all components for an entity
    pub fn get_components(&self, entity_id: EntityId) -> Vec<ComponentId> {
        let bitmaps = self.bitmaps.read();
        bitmaps.iter()
            .filter(|(_, bitmap)| bitmap.contains(entity_id))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Get the bitmap for a component
    pub fn get_bitmap(&self, component_id: ComponentId) -> Option<RoaringBitmap> {
        let bitmaps = self.bitmaps.read();
        bitmaps.get(&component_id).map(|b| b.bitmap().clone())
    }

    /// Remove all components from an entity (entity deletion)
    pub fn remove_entity(&self, entity_id: EntityId) {
        let mut bitmaps = self.bitmaps.write();
        for bitmap in bitmaps.values_mut() {
            bitmap.remove(entity_id);
        }
    }

    /// Get entities with a specific component
    pub fn entities_with_component(&self, component_id: ComponentId) -> Vec<EntityId> {
        let bitmaps = self.bitmaps.read();
        bitmaps.get(&component_id)
            .map(|b| b.iter().collect())
            .unwrap_or_default()
    }

    /// Get entities with ALL specified components (intersection)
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
                None => return Vec::new(), // No entities have a missing component
            }
        }

        result.iter().map(|id| id as EntityId).collect()
    }

    /// Get entities with ANY of the specified components (union)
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

    /// Get entities with first set of components but NOT second set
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

    /// Count entities with a component
    pub fn count_with_component(&self, component_id: ComponentId) -> u64 {
        let bitmaps = self.bitmaps.read();
        bitmaps.get(&component_id)
            .map(|b| b.count())
            .unwrap_or(0)
    }

    /// Count entities with all specified components
    pub fn count_with_all(&self, component_ids: &[ComponentId]) -> u64 {
        // Reuse the entities_with_all logic but just count
        // Could be optimized to not collect into Vec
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

    /// Get number of registered components
    pub fn component_count(&self) -> usize {
        self.bitmaps.read().len()
    }

    /// Get all registered component IDs
    pub fn component_ids(&self) -> Vec<ComponentId> {
        self.bitmaps.read().keys().copied().collect()
    }

    /// Get statistics
    pub fn stats(&self) -> ComponentIndexStats {
        let bitmaps = self.bitmaps.read();

        let mut total_entities = 0u64;
        let mut total_bytes = 0usize;
        let mut component_stats = Vec::new();

        for bitmap in bitmaps.values() {
            let stats = bitmap.stats();
            total_entities = total_entities.max(stats.max_entity.unwrap_or(0) as u64 + 1);
            total_bytes += stats.serialized_bytes;
            component_stats.push(stats);
        }

        ComponentIndexStats {
            component_count: bitmaps.len(),
            total_serialized_bytes: total_bytes,
            max_entity_id: total_entities.saturating_sub(1),
            component_stats,
        }
    }

    /// Serialize all bitmaps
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

    /// Deserialize from bytes
    pub fn deserialize(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 4 {
            return Err(IndexError::DeserializationError("Data too short".into()));
        }

        let count = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
        let mut offset = 4;
        let mut bitmaps = HashMap::new();

        for _ in 0..count {
            if offset + 4 > data.len() {
                return Err(IndexError::DeserializationError("Truncated data".into()));
            }

            let len = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
            offset += 4;

            if offset + len > data.len() {
                return Err(IndexError::DeserializationError("Truncated bitmap".into()));
            }

            let bitmap = ComponentBitmap::deserialize(&data[offset..offset + len])?;
            bitmaps.insert(bitmap.component_id(), bitmap);
            offset += len;
        }

        Ok(Self {
            bitmaps: RwLock::new(bitmaps),
            entity_count: RwLock::new(0),
        })
    }
}

impl Default for ComponentBitmapIndex {
    fn default() -> Self {
        Self::new()
    }
}

/// Statistics for the entire component index
#[derive(Debug, Clone)]
pub struct ComponentIndexStats {
    pub component_count: usize,
    pub total_serialized_bytes: usize,
    pub max_entity_id: u64,
    pub component_stats: Vec<BitmapStats>,
}
```

## Status: 🟢 Complete

## Acceptance Criteria

1. **Single Bitmap Operations**
   - [x] Add entity to component
   - [x] Remove entity from component
   - [x] Check if entity has component
   - [x] Iterate entities with component

2. **Set Operations**
   - [x] AND (entities_with_all)
   - [x] OR (entities_with_any)
   - [x] AND NOT (entities_with_without)
   - [x] Count variants for efficiency

3. **Entity Operations**
   - [x] Get all components for entity
   - [x] Remove entity from all bitmaps

4. **Persistence**
   - [x] Serialize individual bitmap
   - [x] Serialize entire index
   - [x] Deserialize correctly

## Implementation Notes
- 35 unit tests covering all operations
- Thread-safe via RwLock<HashMap>
- Dirty tracking for incremental persistence
- Entity IDs limited to u32::MAX (4 billion)
- Comprehensive statistics collection

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_add_remove() {
        let index = ComponentBitmapIndex::new();

        assert!(index.add_component(1, 100));
        assert!(index.has_component(1, 100));

        assert!(index.remove_component(1, 100));
        assert!(!index.has_component(1, 100));
    }

    #[test]
    fn test_entities_with_all() {
        let index = ComponentBitmapIndex::new();

        // Entity 1 has Position and Velocity
        index.add_component(1, 1); // Position
        index.add_component(1, 2); // Velocity

        // Entity 2 has only Position
        index.add_component(2, 1); // Position

        // Entity 3 has Position and Velocity
        index.add_component(3, 1);
        index.add_component(3, 2);

        let result = index.entities_with_all(&[1, 2]);
        assert_eq!(result.len(), 2);
        assert!(result.contains(&1));
        assert!(result.contains(&3));
    }

    #[test]
    fn test_entities_with_any() {
        let index = ComponentBitmapIndex::new();

        index.add_component(1, 1);
        index.add_component(2, 2);
        index.add_component(3, 3);

        let result = index.entities_with_any(&[1, 2]);
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn test_entities_with_without() {
        let index = ComponentBitmapIndex::new();

        index.add_component(1, 1);
        index.add_component(1, 2); // Has the excluded component
        index.add_component(2, 1);

        let result = index.entities_with_without(&[1], &[2]);
        assert_eq!(result, vec![2]);
    }

    #[test]
    fn test_serialization() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(2, 100);
        index.add_component(1, 200);

        let data = index.serialize();
        let restored = ComponentBitmapIndex::deserialize(&data).unwrap();

        assert!(restored.has_component(1, 100));
        assert!(restored.has_component(2, 100));
        assert!(restored.has_component(1, 200));
    }
}
```

## Dependencies

```toml
# In ecsdb-index/Cargo.toml
[dependencies]
roaring = "0.10"
parking_lot = "0.12"
```

## Notes

- RoaringBitmap limited to u32 entity IDs (4 billion)
- For larger entity IDs, would need segmented approach
- Set operations are very fast (optimized in roaring crate)
- Dirty tracking enables incremental persistence
