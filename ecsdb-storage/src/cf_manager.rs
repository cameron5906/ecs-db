//! Column Family Manager for dynamic component types.
//!
//! This module provides [`ColumnFamilyManager`], which handles dynamic creation
//! and lifecycle of column families for component types. When a new component
//! schema is registered, a corresponding column family is created automatically.
//!
//! # Column Family Naming
//!
//! - Reserved CFs: `_metadata`, `_edges`, `_schemas`, `_constraints`, `_bitmap_index`
//! - Component CFs: `component_<ComponentName>` (e.g., `component_Position`)
//!
//! # Thread Safety
//!
//! The manager uses `RwLock` for thread-safe access optimized for read-heavy
//! workloads. CF creation uses double-check locking to avoid race conditions.
//!
//! # Example
//!
//! ```rust,ignore
//! use std::sync::Arc;
//! use ecsdb_storage::cf_manager::ColumnFamilyManager;
//! use ecsdb_storage::fjall::{FjallStorageEngine, FjallConfig};
//!
//! let config = FjallConfig::new("./data");
//! let engine = Arc::new(FjallStorageEngine::open(config)?);
//! let cf_manager = ColumnFamilyManager::new(engine.clone()).await?;
//!
//! // Get or create CF for a component
//! let position_cf = cf_manager.get_or_create_cf("Position").await?;
//! // Returns "component_Position"
//!
//! // Write component data
//! engine.put(&position_cf, &entity_key, &position_data).await?;
//! ```
//!
//! Implementation: TICKET-02-012

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use ecsdb_core::component::ComponentTypeId;

use crate::engine::{column_families, StorageEngine, StorageError, StorageResult};

const COMPONENT_REGISTRY_KEY: &[u8] = b"__component_registry__";

/// Manages column families for component types.
///
/// Handles dynamic creation and lifecycle of column families for component types.
/// Reserved system CFs are created on initialization, and component CFs are
/// created lazily on first use.
///
/// # Thread Safety
///
/// This struct uses `RwLock` internally for thread-safe access. Most operations
/// (lookups) only require a read lock, making the manager efficient for
/// read-heavy workloads.
pub struct ColumnFamilyManager<E: StorageEngine> {
    /// Reference to the storage engine.
    engine: Arc<E>,

    /// Mapping from component name to CF name.
    component_cfs: RwLock<HashMap<String, String>>,

    /// Mapping from component type ID to component name (for reverse lookup).
    type_id_to_name: RwLock<HashMap<ComponentTypeId, String>>,

    /// List of reserved CF names.
    reserved_cfs: Vec<&'static str>,
}

impl<E: StorageEngine> ColumnFamilyManager<E> {
    /// Creates a new column family manager.
    ///
    /// Initializes reserved column families if they don't exist and loads
    /// any existing component CFs from storage.
    ///
    /// # Errors
    ///
    /// Returns an error if reserved CFs cannot be created or if listing
    /// existing CFs fails.
    pub async fn new(engine: Arc<E>) -> StorageResult<Self> {
        let manager = Self {
            engine,
            component_cfs: RwLock::new(HashMap::new()),
            type_id_to_name: RwLock::new(HashMap::new()),
            reserved_cfs: vec![
                column_families::METADATA,
                column_families::EDGES,
                column_families::SCHEMAS,
                column_families::CONSTRAINTS,
                column_families::BITMAP_INDEX,
            ],
        };

        manager.init_reserved_cfs().await?;
        manager.load_existing_cfs().await?;

        Ok(manager)
    }

    /// Initializes reserved column families if they don't exist.
    async fn init_reserved_cfs(&self) -> StorageResult<()> {
        for cf_name in &self.reserved_cfs {
            if !self.engine.column_family_exists(cf_name).await? {
                self.engine.create_column_family(cf_name).await?;
            }
        }
        Ok(())
    }

    /// Loads existing component CFs from the component registry in _metadata.
    async fn load_existing_cfs(&self) -> StorageResult<()> {
        let registry_data = self
            .engine
            .get(column_families::METADATA, COMPONENT_REGISTRY_KEY)
            .await?;

        if let Some(data) = registry_data {
            let component_names: Vec<String> =
                serde_json::from_slice(&data).map_err(|e| StorageError::Serialization(e.to_string()))?;

            for component_name in &component_names {
                let cf_name = column_families::component_cf(component_name);

                if !self.engine.column_family_exists(&cf_name).await? {
                    self.engine.create_column_family(&cf_name).await?;
                }
            }

            let mut component_cfs = self.component_cfs.write().unwrap();
            let mut type_id_to_name = self.type_id_to_name.write().unwrap();

            for component_name in component_names {
                let cf_name = column_families::component_cf(&component_name);
                let type_id = ComponentTypeId::from_name(&component_name);
                component_cfs.insert(component_name.clone(), cf_name);
                type_id_to_name.insert(type_id, component_name);
            }
        }

        Ok(())
    }

    /// Persists the component registry to _metadata.
    async fn persist_registry(&self) -> StorageResult<()> {
        let component_names: Vec<String> = {
            let component_cfs = self.component_cfs.read().unwrap();
            component_cfs.keys().cloned().collect()
        };

        let data = serde_json::to_vec(&component_names)
            .map_err(|e| StorageError::Serialization(e.to_string()))?;

        self.engine
            .put(column_families::METADATA, COMPONENT_REGISTRY_KEY, &data)
            .await?;

        Ok(())
    }

    /// Gets or creates a column family for a component type.
    ///
    /// If the CF already exists, returns its name immediately. Otherwise,
    /// creates the CF in the storage engine and caches the mapping.
    ///
    /// # Arguments
    ///
    /// * `component_name` - Human-readable name of the component type
    ///
    /// # Returns
    ///
    /// The column family name (e.g., `component_Position`)
    ///
    /// # Errors
    ///
    /// Returns an error if the CF cannot be created in the storage engine.
    pub async fn get_or_create_cf(&self, component_name: &str) -> StorageResult<String> {
        {
            let component_cfs = self.component_cfs.read().unwrap();
            if let Some(cf_name) = component_cfs.get(component_name) {
                return Ok(cf_name.clone());
            }
        }

        let cf_name = column_families::component_cf(component_name);

        if !self.engine.column_family_exists(&cf_name).await? {
            self.engine.create_column_family(&cf_name).await?;
        }

        {
            let mut component_cfs = self.component_cfs.write().unwrap();
            if let Some(existing_cf) = component_cfs.get(component_name) {
                return Ok(existing_cf.clone());
            }

            let mut type_id_to_name = self.type_id_to_name.write().unwrap();

            component_cfs.insert(component_name.to_string(), cf_name.clone());
            let type_id = ComponentTypeId::from_name(component_name);
            type_id_to_name.insert(type_id, component_name.to_string());
        }

        self.persist_registry().await?;

        Ok(cf_name)
    }

    /// Gets the CF name for a component type (returns None if not registered).
    ///
    /// This is a read-only operation that does not create the CF.
    pub fn get_cf(&self, component_name: &str) -> Option<String> {
        self.component_cfs
            .read()
            .unwrap()
            .get(component_name)
            .cloned()
    }

    /// Gets the CF name for a component type ID.
    ///
    /// Performs a reverse lookup from type ID to component name, then
    /// returns the CF name.
    pub fn get_cf_by_type_id(&self, type_id: ComponentTypeId) -> Option<String> {
        let type_id_to_name = self.type_id_to_name.read().unwrap();
        let component_name = type_id_to_name.get(&type_id)?;
        self.get_cf(component_name)
    }

    /// Gets the component name from a CF name.
    ///
    /// Returns `None` if the CF name is not a component CF.
    pub fn component_name_from_cf(&self, cf_name: &str) -> Option<String> {
        column_families::extract_component_name(cf_name).map(|s| s.to_string())
    }

    /// Lists all registered component types.
    ///
    /// Returns the component names (not CF names).
    pub fn list_components(&self) -> Vec<String> {
        self.component_cfs.read().unwrap().keys().cloned().collect()
    }

    /// Checks if a component type is registered.
    pub fn is_registered(&self, component_name: &str) -> bool {
        self.component_cfs
            .read()
            .unwrap()
            .contains_key(component_name)
    }

    /// Returns the reserved CF name for metadata.
    pub fn metadata_cf(&self) -> &'static str {
        column_families::METADATA
    }

    /// Returns the reserved CF name for edges.
    pub fn edges_cf(&self) -> &'static str {
        column_families::EDGES
    }

    /// Returns the reserved CF name for schemas.
    pub fn schemas_cf(&self) -> &'static str {
        column_families::SCHEMAS
    }

    /// Returns the reserved CF name for constraints.
    pub fn constraints_cf(&self) -> &'static str {
        column_families::CONSTRAINTS
    }

    /// Returns the reserved CF name for bitmap index.
    pub fn bitmap_index_cf(&self) -> &'static str {
        column_families::BITMAP_INDEX
    }

    /// Gets all component CF names for batch operations.
    pub fn all_component_cfs(&self) -> Vec<String> {
        self.component_cfs
            .read()
            .unwrap()
            .values()
            .cloned()
            .collect()
    }

    /// Returns the list of reserved CF names.
    pub fn reserved_cf_names(&self) -> &[&'static str] {
        &self.reserved_cfs
    }

    /// Returns a reference to the underlying storage engine.
    pub fn engine(&self) -> &Arc<E> {
        &self.engine
    }

    /// Checks if a CF name is reserved (system use only).
    pub fn is_reserved_cf(&self, name: &str) -> bool {
        column_families::is_reserved(name)
    }

    /// Validates that a component name doesn't conflict with reserved names.
    ///
    /// # Errors
    ///
    /// Returns an error if the component name would create a CF that conflicts
    /// with a reserved CF name.
    pub fn validate_component_name(&self, component_name: &str) -> StorageResult<()> {
        let cf_name = column_families::component_cf(component_name);
        if column_families::is_reserved(&cf_name) {
            return Err(StorageError::InvalidOperation(format!(
                "component name '{}' would conflict with reserved CF",
                component_name
            )));
        }
        Ok(())
    }
}

/// Helper for working with multiple components in batch operations.
///
/// Collects component CFs for batch operations, creating them if needed.
pub struct ComponentBatch<'a, E: StorageEngine> {
    manager: &'a ColumnFamilyManager<E>,
    components: Vec<(String, String)>,
}

impl<'a, E: StorageEngine> ComponentBatch<'a, E> {
    /// Creates a new empty component batch.
    pub fn new(manager: &'a ColumnFamilyManager<E>) -> Self {
        Self {
            manager,
            components: Vec::new(),
        }
    }

    /// Adds a component to the batch (creates CF if needed).
    ///
    /// # Errors
    ///
    /// Returns an error if the CF cannot be created.
    pub async fn add(&mut self, component_name: &str) -> StorageResult<()> {
        let cf_name = self.manager.get_or_create_cf(component_name).await?;
        self.components
            .push((component_name.to_string(), cf_name));
        Ok(())
    }

    /// Gets the CF names for all components in the batch.
    pub fn cf_names(&self) -> Vec<&str> {
        self.components.iter().map(|(_, cf)| cf.as_str()).collect()
    }

    /// Gets the component names in the batch.
    pub fn component_names(&self) -> Vec<&str> {
        self.components
            .iter()
            .map(|(name, _)| name.as_str())
            .collect()
    }

    /// Returns the number of components in the batch.
    pub fn len(&self) -> usize {
        self.components.len()
    }

    /// Returns true if the batch is empty.
    pub fn is_empty(&self) -> bool {
        self.components.is_empty()
    }

    /// Clears all components from the batch.
    pub fn clear(&mut self) {
        self.components.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fjall::{FjallConfig, FjallStorageEngine};
    use tempfile::TempDir;

    struct TestFixture {
        _temp_dir: TempDir,
        engine: Arc<FjallStorageEngine>,
    }

    impl TestFixture {
        fn new() -> Self {
            let temp_dir = TempDir::new().unwrap();
            let config = FjallConfig::new(temp_dir.path());
            let engine = Arc::new(FjallStorageEngine::open(config).unwrap());
            Self {
                _temp_dir: temp_dir,
                engine,
            }
        }

        async fn with_manager() -> (Self, ColumnFamilyManager<FjallStorageEngine>) {
            let fixture = Self::new();
            let manager = ColumnFamilyManager::new(fixture.engine.clone()).await.unwrap();
            (fixture, manager)
        }
    }

    // =========================================================================
    // Initialization tests
    // =========================================================================

    #[tokio::test]
    async fn test_manager_creates_reserved_cfs() {
        let (fixture, _manager) = TestFixture::with_manager().await;

        assert!(fixture.engine.column_family_exists("_metadata").await.unwrap());
        assert!(fixture.engine.column_family_exists("_edges").await.unwrap());
        assert!(fixture.engine.column_family_exists("_schemas").await.unwrap());
        assert!(fixture.engine.column_family_exists("_constraints").await.unwrap());
        assert!(fixture.engine.column_family_exists("_bitmap_index").await.unwrap());
    }

    #[tokio::test]
    async fn test_manager_reserved_cf_accessors() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        assert_eq!(manager.metadata_cf(), "_metadata");
        assert_eq!(manager.edges_cf(), "_edges");
        assert_eq!(manager.schemas_cf(), "_schemas");
        assert_eq!(manager.constraints_cf(), "_constraints");
        assert_eq!(manager.bitmap_index_cf(), "_bitmap_index");
    }

    #[tokio::test]
    async fn test_reserved_cf_names() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        let reserved = manager.reserved_cf_names();
        assert_eq!(reserved.len(), 5);
        assert!(reserved.contains(&"_metadata"));
        assert!(reserved.contains(&"_edges"));
    }

    #[tokio::test]
    async fn test_is_reserved_cf() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        assert!(manager.is_reserved_cf("_metadata"));
        assert!(manager.is_reserved_cf("_edges"));
        assert!(!manager.is_reserved_cf("component_Position"));
        assert!(!manager.is_reserved_cf("Position"));
    }

    // =========================================================================
    // Component CF creation tests
    // =========================================================================

    #[tokio::test]
    async fn test_get_or_create_cf_new() {
        let (fixture, manager) = TestFixture::with_manager().await;

        let cf_name = manager.get_or_create_cf("Position").await.unwrap();

        assert_eq!(cf_name, "component_Position");
        assert!(fixture.engine.column_family_exists("component_Position").await.unwrap());
    }

    #[tokio::test]
    async fn test_get_or_create_cf_existing() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        let cf1 = manager.get_or_create_cf("Velocity").await.unwrap();
        let cf2 = manager.get_or_create_cf("Velocity").await.unwrap();

        assert_eq!(cf1, cf2);
        assert_eq!(cf1, "component_Velocity");
    }

    #[tokio::test]
    async fn test_get_cf_not_registered() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        assert!(manager.get_cf("NonExistent").is_none());
    }

    #[tokio::test]
    async fn test_get_cf_registered() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        manager.get_or_create_cf("Health").await.unwrap();
        let cf = manager.get_cf("Health");

        assert_eq!(cf, Some("component_Health".to_string()));
    }

    #[tokio::test]
    async fn test_multiple_components() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        manager.get_or_create_cf("Position").await.unwrap();
        manager.get_or_create_cf("Velocity").await.unwrap();
        manager.get_or_create_cf("Health").await.unwrap();

        let mut components = manager.list_components();
        components.sort();

        assert_eq!(components, vec!["Health", "Position", "Velocity"]);
    }

    // =========================================================================
    // Type ID lookup tests
    // =========================================================================

    #[tokio::test]
    async fn test_get_cf_by_type_id() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        manager.get_or_create_cf("Position").await.unwrap();

        let type_id = ComponentTypeId::from_name("Position");
        let cf = manager.get_cf_by_type_id(type_id);

        assert_eq!(cf, Some("component_Position".to_string()));
    }

    #[tokio::test]
    async fn test_get_cf_by_type_id_not_found() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        let type_id = ComponentTypeId::from_name("Unknown");
        let cf = manager.get_cf_by_type_id(type_id);

        assert!(cf.is_none());
    }

    // =========================================================================
    // Component name parsing tests
    // =========================================================================

    #[tokio::test]
    async fn test_component_name_from_cf() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        assert_eq!(
            manager.component_name_from_cf("component_Position"),
            Some("Position".to_string())
        );
        assert_eq!(
            manager.component_name_from_cf("component_Velocity"),
            Some("Velocity".to_string())
        );
        assert!(manager.component_name_from_cf("_metadata").is_none());
        assert!(manager.component_name_from_cf("Position").is_none());
    }

    // =========================================================================
    // Registration tests
    // =========================================================================

    #[tokio::test]
    async fn test_is_registered() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        assert!(!manager.is_registered("Position"));

        manager.get_or_create_cf("Position").await.unwrap();

        assert!(manager.is_registered("Position"));
        assert!(!manager.is_registered("Velocity"));
    }

    #[tokio::test]
    async fn test_all_component_cfs() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        manager.get_or_create_cf("A").await.unwrap();
        manager.get_or_create_cf("B").await.unwrap();
        manager.get_or_create_cf("C").await.unwrap();

        let mut cfs = manager.all_component_cfs();
        cfs.sort();

        assert_eq!(cfs, vec!["component_A", "component_B", "component_C"]);
    }

    // =========================================================================
    // Validation tests
    // =========================================================================

    #[tokio::test]
    async fn test_validate_component_name_valid() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        assert!(manager.validate_component_name("Position").is_ok());
        assert!(manager.validate_component_name("MyComponent").is_ok());
    }

    // =========================================================================
    // Persistence tests
    // =========================================================================

    #[tokio::test]
    async fn test_load_existing_cfs_on_reopen() {
        let temp_dir = TempDir::new().unwrap();
        let path = temp_dir.path().to_path_buf();

        {
            let config = FjallConfig::new(&path);
            let engine = Arc::new(FjallStorageEngine::open(config).unwrap());
            let manager = ColumnFamilyManager::new(engine.clone()).await.unwrap();

            manager.get_or_create_cf("Position").await.unwrap();
            manager.get_or_create_cf("Velocity").await.unwrap();
            engine.flush().await.unwrap();
        }

        {
            let config = FjallConfig::new(&path);
            let engine = Arc::new(FjallStorageEngine::open(config).unwrap());
            let manager = ColumnFamilyManager::new(engine).await.unwrap();

            assert!(manager.is_registered("Position"));
            assert!(manager.is_registered("Velocity"));
            assert_eq!(manager.get_cf("Position"), Some("component_Position".to_string()));
        }
    }

    // =========================================================================
    // Engine accessor tests
    // =========================================================================

    #[tokio::test]
    async fn test_engine_accessor() {
        let (fixture, manager) = TestFixture::with_manager().await;

        let engine = manager.engine();
        assert_eq!(engine.name(), fixture.engine.name());
    }

    // =========================================================================
    // ComponentBatch tests
    // =========================================================================

    #[tokio::test]
    async fn test_component_batch_new() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        let batch = ComponentBatch::new(&manager);
        assert!(batch.is_empty());
        assert_eq!(batch.len(), 0);
    }

    #[tokio::test]
    async fn test_component_batch_add() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        let mut batch = ComponentBatch::new(&manager);
        batch.add("Position").await.unwrap();
        batch.add("Velocity").await.unwrap();

        assert_eq!(batch.len(), 2);
        assert!(!batch.is_empty());
    }

    #[tokio::test]
    async fn test_component_batch_cf_names() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        let mut batch = ComponentBatch::new(&manager);
        batch.add("Position").await.unwrap();
        batch.add("Velocity").await.unwrap();

        let cf_names = batch.cf_names();
        assert_eq!(cf_names.len(), 2);
        assert!(cf_names.contains(&"component_Position"));
        assert!(cf_names.contains(&"component_Velocity"));
    }

    #[tokio::test]
    async fn test_component_batch_component_names() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        let mut batch = ComponentBatch::new(&manager);
        batch.add("Position").await.unwrap();
        batch.add("Health").await.unwrap();

        let names = batch.component_names();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"Position"));
        assert!(names.contains(&"Health"));
    }

    #[tokio::test]
    async fn test_component_batch_clear() {
        let (_fixture, manager) = TestFixture::with_manager().await;

        let mut batch = ComponentBatch::new(&manager);
        batch.add("Position").await.unwrap();
        batch.add("Velocity").await.unwrap();

        batch.clear();

        assert!(batch.is_empty());
        assert_eq!(batch.len(), 0);
    }

    // =========================================================================
    // Concurrent access tests
    // =========================================================================

    #[tokio::test]
    async fn test_concurrent_get_or_create() {
        let (_fixture, manager) = TestFixture::with_manager().await;
        let manager = Arc::new(manager);

        let mut handles = vec![];
        for i in 0..10 {
            let m = manager.clone();
            let handle = tokio::spawn(async move {
                m.get_or_create_cf(&format!("Component{}", i)).await.unwrap()
            });
            handles.push(handle);
        }

        let results: Vec<_> = futures::future::join_all(handles)
            .await
            .into_iter()
            .map(|r| r.unwrap())
            .collect();

        for (i, cf_name) in results.iter().enumerate() {
            assert_eq!(*cf_name, format!("component_Component{}", i));
        }

        assert_eq!(manager.list_components().len(), 10);
    }

    #[tokio::test]
    async fn test_concurrent_same_component() {
        let (_fixture, manager) = TestFixture::with_manager().await;
        let manager = Arc::new(manager);

        let mut handles = vec![];
        for _ in 0..10 {
            let m = manager.clone();
            let handle = tokio::spawn(async move {
                m.get_or_create_cf("SharedComponent").await.unwrap()
            });
            handles.push(handle);
        }

        let results: Vec<_> = futures::future::join_all(handles)
            .await
            .into_iter()
            .map(|r| r.unwrap())
            .collect();

        assert!(results.iter().all(|r| r == "component_SharedComponent"));

        let components = manager.list_components();
        assert_eq!(components.len(), 1);
        assert!(components.contains(&"SharedComponent".to_string()));
    }
}
