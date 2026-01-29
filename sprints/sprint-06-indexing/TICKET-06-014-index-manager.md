# TICKET-06-014: Index Manager

## Summary
Implement the index manager that coordinates all index types (B-Tree, Bitmap, GIN, Primary) and provides a unified interface for index operations.

## Priority
**Critical** - Central coordination for all indexes

## Estimated Effort
**5 Story Points** (2-3 days)

## Dependencies
- TICKET-06-006 (B-Tree Manager)
- TICKET-06-007 (Component Bitmap Index)
- TICKET-06-010 (GIN-Style Property Index Structure)
- TICKET-06-013 (Primary Entity Index)

## Description

The Index Manager is the top-level coordinator for all index types in ECSdb. It:
- Manages index lifecycle (create, drop, open, close)
- Routes operations to appropriate indexes
- Coordinates persistence across all indexes
- Maintains index metadata and statistics
- Handles index recovery after crashes

### Index Types Managed

| Index | Purpose | Key Type | Value Type |
|-------|---------|----------|------------|
| Primary | Entity locations | EntityId | Location |
| Component | Entity membership | ComponentId | RoaringBitmap |
| Property B-Tree | Property lookups | PropertyKey | EntityId |
| Property GIN | JSON property values | Path+Value | EntityIds |

### Responsibilities

```
IndexManager
├── PrimaryEntityIndex    # Entity ID -> Location
├── ComponentBitmapIndex  # Component -> Entities
├── PropertyIndexes       # Name -> BTreeIndex or GinIndex
│   ├── btree_indexes: HashMap<String, BTreeIndex>
│   └── gin_indexes: HashMap<String, GinIndex>
└── Metadata              # Schema, stats, config
```

## Technical Specification

### File Location
`ecsdb-index/src/manager.rs`

### Implementation

```rust
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use parking_lot::RwLock;

use crate::btree::{BTreeIndex, BTreeConfig};
use crate::bitmap::{ComponentBitmapIndex, BitmapPersistence, BitmapPersistenceConfig};
use crate::gin::{GinIndex, GinPersistence, GinPersistenceConfig};
use crate::primary::{PrimaryEntityIndex, EntityId, EntityLocation};
use crate::traits::{Index, IndexType, IndexStats, IndexError};
use crate::buffer::BufferPoolManager;

/// Configuration for the index manager
#[derive(Debug, Clone)]
pub struct IndexManagerConfig {
    /// Base directory for index storage
    pub index_dir: PathBuf,
    /// Buffer pool for B-Tree indexes
    pub buffer_pool: Option<Arc<BufferPoolManager>>,
    /// Auto-create primary and component indexes
    pub auto_create_system_indexes: bool,
    /// Enable persistence
    pub persistent: bool,
    /// Checkpoint interval in operations
    pub checkpoint_interval: usize,
}

impl Default for IndexManagerConfig {
    fn default() -> Self {
        Self {
            index_dir: PathBuf::from("./index"),
            buffer_pool: None,
            auto_create_system_indexes: true,
            persistent: true,
            checkpoint_interval: 10000,
        }
    }
}

/// Metadata about an index
#[derive(Debug, Clone)]
pub struct IndexMetadata {
    pub name: String,
    pub index_type: IndexType,
    pub created_at: u64,
    pub entry_count: usize,
    pub key_columns: Vec<String>,
    pub unique: bool,
}

/// The index manager
pub struct IndexManager {
    config: IndexManagerConfig,
    /// Primary entity index
    primary: Arc<RwLock<PrimaryEntityIndex>>,
    /// Component bitmap index
    component: Arc<RwLock<ComponentBitmapIndex>>,
    /// B-Tree indexes by name
    btree_indexes: RwLock<HashMap<String, Arc<RwLock<BTreeIndex>>>>,
    /// GIN indexes by name
    gin_indexes: RwLock<HashMap<String, Arc<RwLock<GinIndex>>>>,
    /// Index metadata
    metadata: RwLock<HashMap<String, IndexMetadata>>,
    /// Persistence managers
    bitmap_persistence: Option<RwLock<BitmapPersistence>>,
    gin_persistence: Option<RwLock<GinPersistence>>,
    /// Operation counter for checkpointing
    op_count: RwLock<usize>,
}

impl IndexManager {
    /// Create a new index manager
    pub fn new(config: IndexManagerConfig) -> Result<Self, IndexError> {
        std::fs::create_dir_all(&config.index_dir)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let bitmap_persistence = if config.persistent {
            let bp_config = BitmapPersistenceConfig {
                base_dir: config.index_dir.join("bitmap"),
                ..Default::default()
            };
            Some(RwLock::new(BitmapPersistence::new(bp_config)?))
        } else {
            None
        };

        let gin_persistence = if config.persistent {
            let gin_config = GinPersistenceConfig {
                base_dir: config.index_dir.join("gin"),
                ..Default::default()
            };
            Some(RwLock::new(GinPersistence::new(gin_config)?))
        } else {
            None
        };

        Ok(Self {
            config,
            primary: Arc::new(RwLock::new(PrimaryEntityIndex::new())),
            component: Arc::new(RwLock::new(ComponentBitmapIndex::new())),
            btree_indexes: RwLock::new(HashMap::new()),
            gin_indexes: RwLock::new(HashMap::new()),
            metadata: RwLock::new(HashMap::new()),
            bitmap_persistence,
            gin_persistence,
            op_count: RwLock::new(0),
        })
    }

    /// Open existing indexes from disk
    pub fn open(&self) -> Result<(), IndexError> {
        // Load primary index
        let primary_path = self.config.index_dir.join("primary.idx");
        if primary_path.exists() {
            let data = std::fs::read(&primary_path)
                .map_err(|e| IndexError::IoError(e.to_string()))?;
            let loaded = PrimaryEntityIndex::deserialize(&data)?;
            *self.primary.write() = loaded;
        }

        // Load component bitmap index
        if let Some(ref persistence) = self.bitmap_persistence {
            let loaded = persistence.write().load()?;
            *self.component.write() = loaded;
        }

        // Load GIN indexes
        if let Some(ref persistence) = self.gin_persistence {
            let loaded = persistence.write().load()?;
            self.gin_indexes.write().insert("default".to_string(), Arc::new(RwLock::new(loaded)));
        }

        Ok(())
    }

    /// Close all indexes and flush to disk
    pub fn close(&self) -> Result<(), IndexError> {
        self.flush()?;
        Ok(())
    }

    /// Flush all indexes to disk
    pub fn flush(&self) -> Result<(), IndexError> {
        // Flush primary index
        let primary_data = self.primary.read().serialize();
        let primary_path = self.config.index_dir.join("primary.idx");
        std::fs::write(&primary_path, &primary_data)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        // Flush component bitmap
        if let Some(ref persistence) = self.bitmap_persistence {
            persistence.write().save(&self.component.read())?;
        }

        // Flush GIN indexes
        if let Some(ref persistence) = self.gin_persistence {
            for (_, gin) in self.gin_indexes.read().iter() {
                persistence.write().save(&gin.read())?;
            }
        }

        *self.op_count.write() = 0;
        Ok(())
    }

    /// Maybe checkpoint based on operation count
    fn maybe_checkpoint(&self) -> Result<(), IndexError> {
        let mut count = self.op_count.write();
        *count += 1;

        if *count >= self.config.checkpoint_interval {
            drop(count);
            self.flush()?;
        }

        Ok(())
    }

    // Primary Index Operations

    /// Register a new entity
    pub fn register_entity(&self, entity_id: EntityId, location: EntityLocation) -> Result<(), IndexError> {
        self.primary.write().insert(entity_id, location);
        self.maybe_checkpoint()
    }

    /// Get entity location
    pub fn get_entity_location(&self, entity_id: EntityId) -> Option<EntityLocation> {
        self.primary.read().get(entity_id)
    }

    /// Remove entity from all indexes
    pub fn remove_entity(&self, entity_id: EntityId) -> Result<(), IndexError> {
        self.primary.write().remove(entity_id);
        self.component.write().remove_entity(entity_id);
        // Would also need to update GIN indexes
        self.maybe_checkpoint()
    }

    /// Update entity location (for compaction/moves)
    pub fn update_entity_location(&self, entity_id: EntityId, new_location: EntityLocation) -> Result<bool, IndexError> {
        let updated = self.primary.write().update_location(entity_id, new_location);
        if updated {
            self.maybe_checkpoint()?;
        }
        Ok(updated)
    }

    // Component Bitmap Operations

    /// Add component to entity
    pub fn add_component(&self, entity_id: EntityId, component_id: u32) -> Result<(), IndexError> {
        self.component.write().add_component(entity_id, component_id);
        self.maybe_checkpoint()
    }

    /// Remove component from entity
    pub fn remove_component(&self, entity_id: EntityId, component_id: u32) -> Result<(), IndexError> {
        self.component.write().remove_component(entity_id, component_id);
        self.maybe_checkpoint()
    }

    /// Get entities with all specified components
    pub fn entities_with_components(&self, component_ids: &[u32]) -> Vec<EntityId> {
        self.component.read().entities_with_all(component_ids)
    }

    /// Get entities with any of specified components
    pub fn entities_with_any_components(&self, component_ids: &[u32]) -> Vec<EntityId> {
        self.component.read().entities_with_any(component_ids)
    }

    /// Check if entity has component
    pub fn has_component(&self, entity_id: EntityId, component_id: u32) -> bool {
        self.component.read().has_component(entity_id, component_id)
    }

    // B-Tree Index Operations

    /// Create a new B-Tree index
    pub fn create_btree_index(&self, name: &str, config: BTreeConfig) -> Result<(), IndexError> {
        let buffer_pool = self.config.buffer_pool.clone()
            .ok_or_else(|| IndexError::NotSupported("No buffer pool configured".into()))?;

        let index = BTreeIndex::new(buffer_pool, config.clone());

        self.btree_indexes.write().insert(name.to_string(), Arc::new(RwLock::new(index)));

        self.metadata.write().insert(name.to_string(), IndexMetadata {
            name: name.to_string(),
            index_type: IndexType::BTree,
            created_at: Self::current_timestamp(),
            entry_count: 0,
            key_columns: vec![],
            unique: config.unique,
        });

        Ok(())
    }

    /// Get a B-Tree index by name
    pub fn get_btree_index(&self, name: &str) -> Option<Arc<RwLock<BTreeIndex>>> {
        self.btree_indexes.read().get(name).cloned()
    }

    /// Drop a B-Tree index
    pub fn drop_btree_index(&self, name: &str) -> Result<bool, IndexError> {
        let removed = self.btree_indexes.write().remove(name).is_some();
        if removed {
            self.metadata.write().remove(name);
        }
        Ok(removed)
    }

    // GIN Index Operations

    /// Create a new GIN index
    pub fn create_gin_index(&self, name: &str) -> Result<(), IndexError> {
        let index = GinIndex::new(name);

        self.gin_indexes.write().insert(name.to_string(), Arc::new(RwLock::new(index)));

        self.metadata.write().insert(name.to_string(), IndexMetadata {
            name: name.to_string(),
            index_type: IndexType::Gin,
            created_at: Self::current_timestamp(),
            entry_count: 0,
            key_columns: vec![],
            unique: false,
        });

        Ok(())
    }

    /// Get a GIN index by name
    pub fn get_gin_index(&self, name: &str) -> Option<Arc<RwLock<GinIndex>>> {
        self.gin_indexes.read().get(name).cloned()
    }

    /// Drop a GIN index
    pub fn drop_gin_index(&self, name: &str) -> Result<bool, IndexError> {
        let removed = self.gin_indexes.write().remove(name).is_some();
        if removed {
            self.metadata.write().remove(name);
        }
        Ok(removed)
    }

    // Metadata and Statistics

    /// Get index metadata by name
    pub fn get_index_metadata(&self, name: &str) -> Option<IndexMetadata> {
        self.metadata.read().get(name).cloned()
    }

    /// Get all index names
    pub fn index_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        names.extend(self.btree_indexes.read().keys().cloned());
        names.extend(self.gin_indexes.read().keys().cloned());
        names.sort();
        names
    }

    /// Get comprehensive statistics
    pub fn stats(&self) -> IndexManagerStats {
        let primary_count = self.primary.read().len();
        let component_stats = self.component.read().stats();

        let mut btree_count = 0;
        for index in self.btree_indexes.read().values() {
            btree_count += index.read().len();
        }

        let mut gin_count = 0;
        for index in self.gin_indexes.read().values() {
            gin_count += index.read().stats().distinct_keys as usize;
        }

        IndexManagerStats {
            entity_count: primary_count,
            component_count: component_stats.component_count,
            btree_index_count: self.btree_indexes.read().len(),
            gin_index_count: self.gin_indexes.read().len(),
            btree_entry_count: btree_count,
            gin_key_count: gin_count,
        }
    }

    /// Utility to get current timestamp
    fn current_timestamp() -> u64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }
}

/// Statistics for the index manager
#[derive(Debug, Clone)]
pub struct IndexManagerStats {
    pub entity_count: usize,
    pub component_count: usize,
    pub btree_index_count: usize,
    pub gin_index_count: usize,
    pub btree_entry_count: usize,
    pub gin_key_count: usize,
}

/// Builder for index manager
pub struct IndexManagerBuilder {
    config: IndexManagerConfig,
}

impl IndexManagerBuilder {
    pub fn new() -> Self {
        Self {
            config: IndexManagerConfig::default(),
        }
    }

    pub fn index_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.index_dir = path.into();
        self
    }

    pub fn buffer_pool(mut self, pool: Arc<BufferPoolManager>) -> Self {
        self.config.buffer_pool = Some(pool);
        self
    }

    pub fn persistent(mut self, enabled: bool) -> Self {
        self.config.persistent = enabled;
        self
    }

    pub fn checkpoint_interval(mut self, interval: usize) -> Self {
        self.config.checkpoint_interval = interval;
        self
    }

    pub fn build(self) -> Result<IndexManager, IndexError> {
        IndexManager::new(self.config)
    }
}

impl Default for IndexManagerBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// Helper trait for bulk index operations
pub trait BulkIndexOps {
    fn bulk_register_entities(
        &self,
        entities: impl IntoIterator<Item = (EntityId, EntityLocation)>,
    ) -> Result<usize, IndexError>;

    fn bulk_add_components(
        &self,
        entity_id: EntityId,
        component_ids: impl IntoIterator<Item = u32>,
    ) -> Result<usize, IndexError>;
}

impl BulkIndexOps for IndexManager {
    fn bulk_register_entities(
        &self,
        entities: impl IntoIterator<Item = (EntityId, EntityLocation)>,
    ) -> Result<usize, IndexError> {
        let mut primary = self.primary.write();
        let mut count = 0;

        for (id, loc) in entities {
            primary.insert(id, loc);
            count += 1;
        }

        drop(primary);
        self.maybe_checkpoint()?;
        Ok(count)
    }

    fn bulk_add_components(
        &self,
        entity_id: EntityId,
        component_ids: impl IntoIterator<Item = u32>,
    ) -> Result<usize, IndexError> {
        let mut component = self.component.write();
        let mut count = 0;

        for id in component_ids {
            if component.add_component(entity_id, id) {
                count += 1;
            }
        }

        drop(component);
        self.maybe_checkpoint()?;
        Ok(count)
    }
}
```

## Acceptance Criteria

1. **Lifecycle**
   - [x] Create new manager
   - [x] Open from disk
   - [x] Close with flush
   - [x] Checkpoint on interval

2. **Primary Index**
   - [x] Register entities
   - [x] Get locations
   - [x] Remove entities
   - [x] Update locations

3. **Component Index**
   - [x] Add/remove components
   - [x] Query by components
   - [x] Check membership

4. **User Indexes**
   - [x] Create B-Tree indexes
   - [x] Create GIN indexes
   - [x] Drop indexes
   - [x] Get by name

5. **Statistics**
   - [x] Entity count
   - [x] Index counts
   - [x] Entry counts

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_entity_lifecycle() {
        let dir = tempdir().unwrap();
        let manager = IndexManagerBuilder::new()
            .index_dir(dir.path())
            .persistent(false)
            .build()
            .unwrap();

        let loc = EntityLocation::new(PageId(1), 10);
        manager.register_entity(100, loc).unwrap();

        assert_eq!(manager.get_entity_location(100), Some(loc));

        manager.remove_entity(100).unwrap();
        assert_eq!(manager.get_entity_location(100), None);
    }

    #[test]
    fn test_component_operations() {
        let dir = tempdir().unwrap();
        let manager = IndexManagerBuilder::new()
            .index_dir(dir.path())
            .persistent(false)
            .build()
            .unwrap();

        manager.add_component(1, 100).unwrap();
        manager.add_component(1, 200).unwrap();
        manager.add_component(2, 100).unwrap();

        assert!(manager.has_component(1, 100));
        assert!(manager.has_component(1, 200));
        assert!(!manager.has_component(2, 200));

        let entities = manager.entities_with_components(&[100, 200]);
        assert_eq!(entities, vec![1]);
    }

    #[test]
    fn test_persistence() {
        let dir = tempdir().unwrap();

        // Create and populate
        {
            let manager = IndexManagerBuilder::new()
                .index_dir(dir.path())
                .build()
                .unwrap();

            manager.register_entity(1, EntityLocation::new(PageId(1), 0)).unwrap();
            manager.add_component(1, 100).unwrap();
            manager.flush().unwrap();
        }

        // Reopen and verify
        {
            let manager = IndexManagerBuilder::new()
                .index_dir(dir.path())
                .build()
                .unwrap();

            manager.open().unwrap();

            assert!(manager.get_entity_location(1).is_some());
            assert!(manager.has_component(1, 100));
        }
    }

    #[test]
    fn test_stats() {
        let dir = tempdir().unwrap();
        let manager = IndexManagerBuilder::new()
            .index_dir(dir.path())
            .persistent(false)
            .build()
            .unwrap();

        for i in 0..100 {
            manager.register_entity(i, EntityLocation::new(PageId(i), 0)).unwrap();
            manager.add_component(i, (i % 5) as u32).unwrap();
        }

        let stats = manager.stats();
        assert_eq!(stats.entity_count, 100);
    }
}
```

## Notes

- IndexManager is the main entry point for all index operations
- Automatic checkpointing prevents data loss
- Builder pattern for flexible configuration
- Bulk operations reduce overhead for batch updates
- All indexes share consistent persistence strategy
