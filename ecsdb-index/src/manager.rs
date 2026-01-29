//! Index Manager for coordinating all index types.
//!
//! This module provides the central coordination layer for all indexes in ECSdb,
//! including primary entity index, component bitmap index, B-Tree indexes, and GIN indexes.
//!
//! # Responsibilities
//!
//! - Manages index lifecycle (create, drop, open, close)
//! - Routes operations to appropriate indexes
//! - Coordinates persistence across all indexes
//! - Maintains index metadata and statistics
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_index::manager::{IndexManager, IndexManagerBuilder};
//! use ecsdb_index::primary::EntityLocation;
//!
//! let manager = IndexManagerBuilder::new()
//!     .index_dir("./data/indexes")
//!     .persistent(false)
//!     .build()
//!     .unwrap();
//!
//! // Register an entity
//! manager.register_entity(1, EntityLocation::new(100, 0)).unwrap();
//!
//! // Add components
//! manager.add_component(1, 100).unwrap();
//! manager.add_component(1, 200).unwrap();
//!
//! // Query by components
//! let entities = manager.entities_with_components(&[100, 200]);
//! ```
//!
//! # Implementation: TICKET-06-014

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::RwLock;

use crate::bitmap::ComponentBitmapIndex;
use crate::btree::BTreeIndex;
use crate::gin::GinIndex;
use crate::primary::{EntityId, EntityLocation, PrimaryEntityIndex};
use crate::traits::{Index, IndexError, IndexType};

/// Configuration for the index manager
#[derive(Debug, Clone)]
pub struct IndexManagerConfig {
    /// Base directory for index storage
    pub index_dir: PathBuf,
    /// Auto-create primary and component indexes
    pub auto_create_system_indexes: bool,
    /// Enable persistence
    pub persistent: bool,
    /// Checkpoint interval in operations
    pub checkpoint_interval: usize,
}

impl IndexManagerConfig {
    /// Create a new configuration with the given index directory
    pub fn new(index_dir: impl Into<PathBuf>) -> Self {
        Self {
            index_dir: index_dir.into(),
            auto_create_system_indexes: true,
            persistent: true,
            checkpoint_interval: 10000,
        }
    }

    /// Create an in-memory configuration (no persistence)
    pub fn in_memory() -> Self {
        Self {
            index_dir: PathBuf::from("./index"),
            auto_create_system_indexes: true,
            persistent: false,
            checkpoint_interval: 10000,
        }
    }
}

impl Default for IndexManagerConfig {
    fn default() -> Self {
        Self {
            index_dir: PathBuf::from("./index"),
            auto_create_system_indexes: true,
            persistent: true,
            checkpoint_interval: 10000,
        }
    }
}

/// Metadata about an index
#[derive(Debug, Clone)]
pub struct IndexMetadata {
    /// Index name
    pub name: String,
    /// Type of index
    pub index_type: IndexType,
    /// Creation timestamp (seconds since UNIX epoch)
    pub created_at: u64,
    /// Number of entries
    pub entry_count: usize,
    /// Columns/paths indexed
    pub key_columns: Vec<String>,
    /// Whether this is a unique index
    pub unique: bool,
}

impl IndexMetadata {
    /// Create new metadata for an index
    pub fn new(name: impl Into<String>, index_type: IndexType) -> Self {
        Self {
            name: name.into(),
            index_type,
            created_at: current_timestamp(),
            entry_count: 0,
            key_columns: Vec::new(),
            unique: false,
        }
    }

    /// Create new metadata with unique flag
    pub fn with_unique(mut self, unique: bool) -> Self {
        self.unique = unique;
        self
    }

    /// Add key columns
    pub fn with_columns(mut self, columns: Vec<String>) -> Self {
        self.key_columns = columns;
        self
    }
}

/// The index manager - coordinates all index types
pub struct IndexManager {
    config: IndexManagerConfig,
    /// Primary entity index (entity ID -> location)
    primary: Arc<RwLock<PrimaryEntityIndex>>,
    /// Component bitmap index (component -> entities)
    component: Arc<RwLock<ComponentBitmapIndex>>,
    /// B-Tree indexes by name
    btree_indexes: RwLock<HashMap<String, Arc<BTreeIndex>>>,
    /// GIN indexes by name
    gin_indexes: RwLock<HashMap<String, Arc<GinIndex>>>,
    /// Index metadata
    metadata: RwLock<HashMap<String, IndexMetadata>>,
    /// Operation counter for checkpointing
    op_count: RwLock<usize>,
    /// Dirty flag for persistence
    dirty: RwLock<bool>,
}

impl IndexManager {
    /// Create a new index manager with the given configuration
    pub fn new(config: IndexManagerConfig) -> Result<Self, IndexError> {
        if config.persistent {
            std::fs::create_dir_all(&config.index_dir)
                .map_err(|e| IndexError::IoError(e.to_string()))?;
        }

        Ok(Self {
            config,
            primary: Arc::new(RwLock::new(PrimaryEntityIndex::new())),
            component: Arc::new(RwLock::new(ComponentBitmapIndex::new())),
            btree_indexes: RwLock::new(HashMap::new()),
            gin_indexes: RwLock::new(HashMap::new()),
            metadata: RwLock::new(HashMap::new()),
            op_count: RwLock::new(0),
            dirty: RwLock::new(false),
        })
    }

    /// Create an in-memory index manager (no persistence)
    pub fn in_memory() -> Self {
        Self::new(IndexManagerConfig::in_memory()).unwrap()
    }

    /// Get the configuration
    pub fn config(&self) -> &IndexManagerConfig {
        &self.config
    }

    /// Open existing indexes from disk
    pub fn open(&self) -> Result<(), IndexError> {
        if !self.config.persistent {
            return Ok(());
        }

        // Load primary index
        let primary_path = self.config.index_dir.join("primary.idx");
        if primary_path.exists() {
            let data = std::fs::read(&primary_path)
                .map_err(|e| IndexError::IoError(e.to_string()))?;
            let loaded = PrimaryEntityIndex::deserialize(&data)?;
            *self.primary.write() = loaded;
        }

        // Load component bitmap index
        let bitmap_path = self.config.index_dir.join("component.idx");
        if bitmap_path.exists() {
            let data = std::fs::read(&bitmap_path)
                .map_err(|e| IndexError::IoError(e.to_string()))?;
            let loaded = ComponentBitmapIndex::deserialize(&data)?;
            *self.component.write() = loaded;
        }

        // Load GIN index metadata (individual GIN indexes not persisted yet)
        // This will be expanded when TICKET-06-012 is implemented

        *self.dirty.write() = false;
        Ok(())
    }

    /// Close all indexes and flush to disk
    pub fn close(&self) -> Result<(), IndexError> {
        self.flush()
    }

    /// Flush all indexes to disk
    pub fn flush(&self) -> Result<(), IndexError> {
        if !self.config.persistent {
            return Ok(());
        }

        // Flush primary index
        let primary_data = self.primary.read().serialize();
        let primary_path = self.config.index_dir.join("primary.idx");
        std::fs::write(&primary_path, &primary_data)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        // Flush component bitmap
        let bitmap_data = self.component.read().serialize();
        let bitmap_path = self.config.index_dir.join("component.idx");
        std::fs::write(&bitmap_path, &bitmap_data)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        // GIN index persistence will be added with TICKET-06-012

        *self.op_count.write() = 0;
        *self.dirty.write() = false;
        Ok(())
    }

    /// Check if any indexes have unflushed changes
    pub fn is_dirty(&self) -> bool {
        *self.dirty.read()
    }

    /// Maybe checkpoint based on operation count
    fn maybe_checkpoint(&self) -> Result<(), IndexError> {
        *self.dirty.write() = true;

        let mut count = self.op_count.write();
        *count += 1;

        if *count >= self.config.checkpoint_interval && self.config.persistent {
            drop(count);
            self.flush()?;
        }

        Ok(())
    }

    // ========================================================================
    // Primary Index Operations
    // ========================================================================

    /// Register a new entity with its storage location
    pub fn register_entity(
        &self,
        entity_id: EntityId,
        location: EntityLocation,
    ) -> Result<(), IndexError> {
        self.primary.write().insert(entity_id, location);
        self.maybe_checkpoint()
    }

    /// Get an entity's storage location
    pub fn get_entity_location(&self, entity_id: EntityId) -> Option<EntityLocation> {
        self.primary.read().get(entity_id)
    }

    /// Check if an entity exists
    pub fn entity_exists(&self, entity_id: EntityId) -> bool {
        self.primary.read().contains(entity_id)
    }

    /// Remove entity from all indexes
    pub fn remove_entity(&self, entity_id: EntityId) -> Result<(), IndexError> {
        self.primary.write().remove(entity_id);
        self.component.write().remove_entity(entity_id);
        self.maybe_checkpoint()
    }

    /// Update entity location (for compaction/moves)
    pub fn update_entity_location(
        &self,
        entity_id: EntityId,
        new_location: EntityLocation,
    ) -> Result<bool, IndexError> {
        let updated = self.primary.write().update_location(entity_id, new_location);
        if updated {
            self.maybe_checkpoint()?;
        }
        Ok(updated)
    }

    /// Get all entity IDs
    pub fn entity_ids(&self) -> Vec<EntityId> {
        self.primary.read().entity_ids()
    }

    /// Get entity count
    pub fn entity_count(&self) -> usize {
        self.primary.read().len()
    }

    // ========================================================================
    // Component Bitmap Operations
    // ========================================================================

    /// Add a component to an entity
    pub fn add_component(&self, entity_id: EntityId, component_id: u32) -> Result<(), IndexError> {
        self.component.write().add_component(entity_id, component_id);
        self.maybe_checkpoint()
    }

    /// Remove a component from an entity
    pub fn remove_component(
        &self,
        entity_id: EntityId,
        component_id: u32,
    ) -> Result<(), IndexError> {
        self.component.write().remove_component(entity_id, component_id);
        self.maybe_checkpoint()
    }

    /// Check if an entity has a component
    pub fn has_component(&self, entity_id: EntityId, component_id: u32) -> bool {
        self.component.read().has_component(entity_id, component_id)
    }

    /// Get entities that have all specified components
    pub fn entities_with_components(&self, component_ids: &[u32]) -> Vec<EntityId> {
        self.component.read().entities_with_all(component_ids)
    }

    /// Get entities that have any of the specified components
    pub fn entities_with_any_components(&self, component_ids: &[u32]) -> Vec<EntityId> {
        self.component.read().entities_with_any(component_ids)
    }

    /// Get all components for an entity
    pub fn get_components(&self, entity_id: EntityId) -> Vec<u32> {
        self.component.read().get_components(entity_id)
    }

    /// Get the component index (for advanced queries)
    pub fn component_index(&self) -> Arc<RwLock<ComponentBitmapIndex>> {
        Arc::clone(&self.component)
    }

    // ========================================================================
    // B-Tree Index Operations
    // ========================================================================

    /// Create a new B-Tree index
    pub fn create_btree_index(
        &self,
        name: &str,
        index: BTreeIndex,
        unique: bool,
    ) -> Result<(), IndexError> {
        if self.btree_indexes.read().contains_key(name) {
            return Err(IndexError::DuplicateKey(format!(
                "B-Tree index '{}' already exists",
                name
            )));
        }

        self.btree_indexes
            .write()
            .insert(name.to_string(), Arc::new(index));

        self.metadata.write().insert(
            name.to_string(),
            IndexMetadata::new(name, IndexType::BTree).with_unique(unique),
        );

        Ok(())
    }

    /// Get a B-Tree index by name
    pub fn get_btree_index(&self, name: &str) -> Option<Arc<BTreeIndex>> {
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

    /// List all B-Tree index names
    pub fn btree_index_names(&self) -> Vec<String> {
        self.btree_indexes.read().keys().cloned().collect()
    }

    // ========================================================================
    // GIN Index Operations
    // ========================================================================

    /// Create a new GIN index
    pub fn create_gin_index(&self, name: &str) -> Result<(), IndexError> {
        if self.gin_indexes.read().contains_key(name) {
            return Err(IndexError::DuplicateKey(format!(
                "GIN index '{}' already exists",
                name
            )));
        }

        let index = GinIndex::new(name);

        self.gin_indexes
            .write()
            .insert(name.to_string(), Arc::new(index));

        self.metadata.write().insert(
            name.to_string(),
            IndexMetadata::new(name, IndexType::Gin),
        );

        Ok(())
    }

    /// Get a GIN index by name
    pub fn get_gin_index(&self, name: &str) -> Option<Arc<GinIndex>> {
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

    /// List all GIN index names
    pub fn gin_index_names(&self) -> Vec<String> {
        self.gin_indexes.read().keys().cloned().collect()
    }

    // ========================================================================
    // Metadata and Statistics
    // ========================================================================

    /// Get index metadata by name
    pub fn get_index_metadata(&self, name: &str) -> Option<IndexMetadata> {
        self.metadata.read().get(name).cloned()
    }

    /// Get all index names (B-Tree and GIN)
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
        let primary_stats = self.primary.read().stats();
        let component_stats = self.component.read().stats();

        let btree_count = self.btree_indexes.read().len();
        let mut btree_entry_count = 0;
        for index in self.btree_indexes.read().values() {
            btree_entry_count += index.len();
        }

        let gin_count = self.gin_indexes.read().len();
        let mut gin_key_count = 0;
        for index in self.gin_indexes.read().values() {
            gin_key_count += index.stats().distinct_keys as usize;
        }

        IndexManagerStats {
            entity_count: primary_count,
            primary_segment_count: primary_stats.segment_count,
            primary_sparse_count: primary_stats.sparse_count,
            component_count: component_stats.component_count,
            btree_index_count: btree_count,
            btree_entry_count,
            gin_index_count: gin_count,
            gin_key_count,
        }
    }

    /// Get access to the primary index (for advanced operations)
    pub fn primary_index(&self) -> Arc<RwLock<PrimaryEntityIndex>> {
        Arc::clone(&self.primary)
    }
}

impl Default for IndexManager {
    fn default() -> Self {
        Self::in_memory()
    }
}

/// Statistics for the index manager
#[derive(Debug, Clone, Default)]
pub struct IndexManagerStats {
    /// Number of registered entities
    pub entity_count: usize,
    /// Number of dense segments in primary index
    pub primary_segment_count: usize,
    /// Number of sparse entries in primary index
    pub primary_sparse_count: usize,
    /// Number of registered component types
    pub component_count: usize,
    /// Number of B-Tree indexes
    pub btree_index_count: usize,
    /// Total entries across all B-Tree indexes
    pub btree_entry_count: usize,
    /// Number of GIN indexes
    pub gin_index_count: usize,
    /// Total distinct keys across all GIN indexes
    pub gin_key_count: usize,
}

/// Builder for IndexManager
pub struct IndexManagerBuilder {
    config: IndexManagerConfig,
}

impl IndexManagerBuilder {
    /// Create a new builder with default configuration
    pub fn new() -> Self {
        Self {
            config: IndexManagerConfig::default(),
        }
    }

    /// Set the index directory
    pub fn index_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.index_dir = path.into();
        self
    }

    /// Enable or disable persistence
    pub fn persistent(mut self, enabled: bool) -> Self {
        self.config.persistent = enabled;
        self
    }

    /// Set the checkpoint interval
    pub fn checkpoint_interval(mut self, interval: usize) -> Self {
        self.config.checkpoint_interval = interval;
        self
    }

    /// Enable or disable auto-creation of system indexes
    pub fn auto_create_system_indexes(mut self, enabled: bool) -> Self {
        self.config.auto_create_system_indexes = enabled;
        self
    }

    /// Build the IndexManager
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
    /// Register multiple entities in bulk
    fn bulk_register_entities(
        &self,
        entities: impl IntoIterator<Item = (EntityId, EntityLocation)>,
    ) -> Result<usize, IndexError>;

    /// Add multiple components to an entity in bulk
    fn bulk_add_components(
        &self,
        entity_id: EntityId,
        component_ids: impl IntoIterator<Item = u32>,
    ) -> Result<usize, IndexError>;

    /// Remove an entity from all indexes in bulk (multiple entities)
    fn bulk_remove_entities(
        &self,
        entity_ids: impl IntoIterator<Item = EntityId>,
    ) -> Result<usize, IndexError>;
}

impl BulkIndexOps for IndexManager {
    fn bulk_register_entities(
        &self,
        entities: impl IntoIterator<Item = (EntityId, EntityLocation)>,
    ) -> Result<usize, IndexError> {
        let primary = self.primary.write();
        let mut count = 0;

        for (id, loc) in entities {
            primary.insert(id, loc);
            count += 1;
        }

        drop(primary);
        *self.dirty.write() = true;
        self.maybe_checkpoint()?;
        Ok(count)
    }

    fn bulk_add_components(
        &self,
        entity_id: EntityId,
        component_ids: impl IntoIterator<Item = u32>,
    ) -> Result<usize, IndexError> {
        let component = self.component.write();
        let mut count = 0;

        for id in component_ids {
            if component.add_component(entity_id, id) {
                count += 1;
            }
        }

        drop(component);
        *self.dirty.write() = true;
        self.maybe_checkpoint()?;
        Ok(count)
    }

    fn bulk_remove_entities(
        &self,
        entity_ids: impl IntoIterator<Item = EntityId>,
    ) -> Result<usize, IndexError> {
        let primary = self.primary.write();
        let component = self.component.write();
        let mut count = 0;

        for entity_id in entity_ids {
            if primary.remove(entity_id).is_some() {
                component.remove_entity(entity_id);
                count += 1;
            }
        }

        drop(primary);
        drop(component);
        *self.dirty.write() = true;
        self.maybe_checkpoint()?;
        Ok(count)
    }
}

/// Get current timestamp in seconds since UNIX epoch
fn current_timestamp() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    // ========================================================================
    // Configuration tests
    // ========================================================================

    #[test]
    fn test_config_default() {
        let config = IndexManagerConfig::default();
        assert!(config.persistent);
        assert!(config.auto_create_system_indexes);
        assert_eq!(config.checkpoint_interval, 10000);
    }

    #[test]
    fn test_config_in_memory() {
        let config = IndexManagerConfig::in_memory();
        assert!(!config.persistent);
    }

    #[test]
    fn test_config_new() {
        let config = IndexManagerConfig::new("/tmp/test");
        assert_eq!(config.index_dir, PathBuf::from("/tmp/test"));
    }

    // ========================================================================
    // IndexMetadata tests
    // ========================================================================

    #[test]
    fn test_metadata_new() {
        let meta = IndexMetadata::new("test", IndexType::BTree);
        assert_eq!(meta.name, "test");
        assert_eq!(meta.index_type, IndexType::BTree);
        assert!(!meta.unique);
    }

    #[test]
    fn test_metadata_with_unique() {
        let meta = IndexMetadata::new("test", IndexType::BTree).with_unique(true);
        assert!(meta.unique);
    }

    #[test]
    fn test_metadata_with_columns() {
        let meta = IndexMetadata::new("test", IndexType::BTree)
            .with_columns(vec!["col1".to_string(), "col2".to_string()]);
        assert_eq!(meta.key_columns.len(), 2);
    }

    // ========================================================================
    // Builder tests
    // ========================================================================

    #[test]
    fn test_builder_default() {
        let dir = tempdir().unwrap();
        let manager = IndexManagerBuilder::new()
            .index_dir(dir.path())
            .persistent(false)
            .build()
            .unwrap();

        assert!(!manager.config.persistent);
    }

    #[test]
    fn test_builder_all_options() {
        let dir = tempdir().unwrap();
        let manager = IndexManagerBuilder::new()
            .index_dir(dir.path())
            .persistent(false)
            .checkpoint_interval(5000)
            .auto_create_system_indexes(false)
            .build()
            .unwrap();

        assert_eq!(manager.config.checkpoint_interval, 5000);
        assert!(!manager.config.auto_create_system_indexes);
    }

    // ========================================================================
    // Entity lifecycle tests
    // ========================================================================

    #[test]
    fn test_register_entity() {
        let manager = IndexManager::in_memory();
        let loc = EntityLocation::new(100, 10);

        manager.register_entity(1, loc).unwrap();

        let retrieved = manager.get_entity_location(1).unwrap();
        assert_eq!(retrieved.page_id, 100);
        assert_eq!(retrieved.slot_num, 10);
    }

    #[test]
    fn test_entity_exists() {
        let manager = IndexManager::in_memory();

        assert!(!manager.entity_exists(1));
        manager.register_entity(1, EntityLocation::new(1, 0)).unwrap();
        assert!(manager.entity_exists(1));
    }

    #[test]
    fn test_remove_entity() {
        let manager = IndexManager::in_memory();
        let loc = EntityLocation::new(100, 10);

        manager.register_entity(1, loc).unwrap();
        manager.add_component(1, 100).unwrap();

        manager.remove_entity(1).unwrap();

        assert!(!manager.entity_exists(1));
        assert!(!manager.has_component(1, 100));
    }

    #[test]
    fn test_update_entity_location() {
        let manager = IndexManager::in_memory();

        manager.register_entity(1, EntityLocation::new(100, 10)).unwrap();
        let updated = manager.update_entity_location(1, EntityLocation::new(200, 20)).unwrap();

        assert!(updated);
        let loc = manager.get_entity_location(1).unwrap();
        assert_eq!(loc.page_id, 200);
        assert_eq!(loc.slot_num, 20);
    }

    #[test]
    fn test_update_nonexistent_entity() {
        let manager = IndexManager::in_memory();
        let updated = manager.update_entity_location(1, EntityLocation::new(200, 20)).unwrap();
        assert!(!updated);
    }

    #[test]
    fn test_entity_ids() {
        let manager = IndexManager::in_memory();

        manager.register_entity(30, EntityLocation::new(3, 0)).unwrap();
        manager.register_entity(10, EntityLocation::new(1, 0)).unwrap();
        manager.register_entity(20, EntityLocation::new(2, 0)).unwrap();

        let ids = manager.entity_ids();
        assert_eq!(ids, vec![10, 20, 30]);
    }

    #[test]
    fn test_entity_count() {
        let manager = IndexManager::in_memory();

        assert_eq!(manager.entity_count(), 0);

        for i in 0..10 {
            manager.register_entity(i, EntityLocation::new(i, 0)).unwrap();
        }

        assert_eq!(manager.entity_count(), 10);
    }

    // ========================================================================
    // Component operations tests
    // ========================================================================

    #[test]
    fn test_add_component() {
        let manager = IndexManager::in_memory();

        manager.add_component(1, 100).unwrap();

        assert!(manager.has_component(1, 100));
        assert!(!manager.has_component(1, 200));
    }

    #[test]
    fn test_remove_component() {
        let manager = IndexManager::in_memory();

        manager.add_component(1, 100).unwrap();
        manager.remove_component(1, 100).unwrap();

        assert!(!manager.has_component(1, 100));
    }

    #[test]
    fn test_entities_with_components() {
        let manager = IndexManager::in_memory();

        manager.add_component(1, 100).unwrap();
        manager.add_component(1, 200).unwrap();
        manager.add_component(2, 100).unwrap();

        let entities = manager.entities_with_components(&[100, 200]);
        assert_eq!(entities, vec![1]);
    }

    #[test]
    fn test_entities_with_any_components() {
        let manager = IndexManager::in_memory();

        manager.add_component(1, 100).unwrap();
        manager.add_component(2, 200).unwrap();
        manager.add_component(3, 300).unwrap();

        let mut entities = manager.entities_with_any_components(&[100, 200]);
        entities.sort();
        assert_eq!(entities, vec![1, 2]);
    }

    #[test]
    fn test_get_components() {
        let manager = IndexManager::in_memory();

        manager.add_component(1, 100).unwrap();
        manager.add_component(1, 200).unwrap();
        manager.add_component(1, 300).unwrap();

        let mut components = manager.get_components(1);
        components.sort();
        assert_eq!(components, vec![100, 200, 300]);
    }

    // ========================================================================
    // GIN index tests
    // ========================================================================

    #[test]
    fn test_create_gin_index() {
        let manager = IndexManager::in_memory();

        manager.create_gin_index("props").unwrap();

        assert!(manager.get_gin_index("props").is_some());
        assert!(manager.get_gin_index("other").is_none());
    }

    #[test]
    fn test_create_duplicate_gin_index() {
        let manager = IndexManager::in_memory();

        manager.create_gin_index("props").unwrap();
        let result = manager.create_gin_index("props");

        assert!(result.is_err());
    }

    #[test]
    fn test_drop_gin_index() {
        let manager = IndexManager::in_memory();

        manager.create_gin_index("props").unwrap();
        let dropped = manager.drop_gin_index("props").unwrap();

        assert!(dropped);
        assert!(manager.get_gin_index("props").is_none());
    }

    #[test]
    fn test_gin_index_names() {
        let manager = IndexManager::in_memory();

        manager.create_gin_index("gin1").unwrap();
        manager.create_gin_index("gin2").unwrap();

        let mut names = manager.gin_index_names();
        names.sort();
        assert_eq!(names, vec!["gin1", "gin2"]);
    }

    // ========================================================================
    // Statistics tests
    // ========================================================================

    #[test]
    fn test_stats() {
        let manager = IndexManager::in_memory();

        for i in 0..100 {
            manager.register_entity(i, EntityLocation::new(i / 10, (i % 10) as u16)).unwrap();
            manager.add_component(i, (i % 5) as u32).unwrap();
        }

        manager.create_gin_index("test").unwrap();

        let stats = manager.stats();
        assert_eq!(stats.entity_count, 100);
        assert_eq!(stats.component_count, 5);
        assert_eq!(stats.gin_index_count, 1);
    }

    // ========================================================================
    // Metadata tests
    // ========================================================================

    #[test]
    fn test_get_index_metadata() {
        let manager = IndexManager::in_memory();

        manager.create_gin_index("test").unwrap();

        let meta = manager.get_index_metadata("test").unwrap();
        assert_eq!(meta.name, "test");
        assert_eq!(meta.index_type, IndexType::Gin);
    }

    #[test]
    fn test_index_names() {
        let manager = IndexManager::in_memory();

        manager.create_gin_index("gin1").unwrap();
        manager.create_gin_index("gin2").unwrap();

        let names = manager.index_names();
        assert_eq!(names.len(), 2);
    }

    // ========================================================================
    // Persistence tests
    // ========================================================================

    #[test]
    fn test_persistence_roundtrip() {
        let dir = tempdir().unwrap();

        // Create and populate
        {
            let manager = IndexManagerBuilder::new()
                .index_dir(dir.path())
                .persistent(true)
                .build()
                .unwrap();

            manager.register_entity(1, EntityLocation::new(100, 10)).unwrap();
            manager.add_component(1, 100).unwrap();
            manager.add_component(1, 200).unwrap();
            manager.flush().unwrap();
        }

        // Reopen and verify
        {
            let manager = IndexManagerBuilder::new()
                .index_dir(dir.path())
                .persistent(true)
                .build()
                .unwrap();

            manager.open().unwrap();

            let loc = manager.get_entity_location(1).unwrap();
            assert_eq!(loc.page_id, 100);
            assert!(manager.has_component(1, 100));
            assert!(manager.has_component(1, 200));
        }
    }

    #[test]
    fn test_dirty_flag() {
        let manager = IndexManager::in_memory();

        assert!(!manager.is_dirty());
        manager.register_entity(1, EntityLocation::new(1, 0)).unwrap();
        assert!(manager.is_dirty());
    }

    // ========================================================================
    // Bulk operations tests
    // ========================================================================

    #[test]
    fn test_bulk_register_entities() {
        let manager = IndexManager::in_memory();

        let entities: Vec<_> = (0..100)
            .map(|i| (i, EntityLocation::new(i / 10, (i % 10) as u16)))
            .collect();

        let count = manager.bulk_register_entities(entities).unwrap();

        assert_eq!(count, 100);
        assert_eq!(manager.entity_count(), 100);
    }

    #[test]
    fn test_bulk_add_components() {
        let manager = IndexManager::in_memory();

        let count = manager.bulk_add_components(1, [100, 200, 300]).unwrap();

        assert_eq!(count, 3);
        assert!(manager.has_component(1, 100));
        assert!(manager.has_component(1, 200));
        assert!(manager.has_component(1, 300));
    }

    #[test]
    fn test_bulk_remove_entities() {
        let manager = IndexManager::in_memory();

        for i in 0..10 {
            manager.register_entity(i, EntityLocation::new(i, 0)).unwrap();
            manager.add_component(i, 100).unwrap();
        }

        let count = manager.bulk_remove_entities([2, 4, 6, 8]).unwrap();

        assert_eq!(count, 4);
        assert_eq!(manager.entity_count(), 6);
        assert!(!manager.entity_exists(2));
        assert!(manager.entity_exists(3));
    }

    // ========================================================================
    // Checkpoint tests
    // ========================================================================

    #[test]
    fn test_checkpoint_interval() {
        let dir = tempdir().unwrap();

        let manager = IndexManagerBuilder::new()
            .index_dir(dir.path())
            .persistent(true)
            .checkpoint_interval(5)
            .build()
            .unwrap();

        // Insert 4 entities (shouldn't trigger checkpoint)
        for i in 0..4 {
            manager.register_entity(i, EntityLocation::new(i, 0)).unwrap();
        }

        assert!(manager.is_dirty());

        // Insert 5th entity (should trigger checkpoint and clear dirty)
        manager.register_entity(5, EntityLocation::new(5, 0)).unwrap();

        // After checkpoint, dirty should be false
        assert!(!manager.is_dirty());
    }
}
