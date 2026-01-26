# TICKET-02-012: Column Family Management for Dynamic Component Types

## Metadata
- **Sprint:** 02
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-02-011 (fjall StorageEngine Adapter)
- **Blocks:** TICKET-06-001, TICKET-07-003

## Description
Implement a ColumnFamilyManager that handles dynamic creation and lifecycle of column families for component types. When a new component schema is registered, a corresponding column family must be created. The manager tracks component-to-CF mappings and ensures consistency.

## Status: 🟢 Complete

## Acceptance Criteria
- [x] ColumnFamilyManager tracks all component column families
- [x] Automatic CF creation when new component schemas are registered
- [x] CF naming follows convention: `component_<ComponentName>`
- [x] Reserved CFs (_metadata, _edges, etc.) created on database init
- [x] Lazy initialization for component CFs
- [x] Thread-safe access to CF handles

## Implementation Notes
- Component registry persisted in `_metadata` CF under key `__component_registry__`
- Uses JSON serialization for registry persistence
- RwLock for thread-safety, optimized for read-heavy workloads
- 24 tests covering all functionality including concurrent access

## Technical Details

### Data Structures
```rust
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use crate::component::ComponentTypeId;
use crate::engine::{StorageEngine, StorageResult, column_families};

/// Manages column families for component types
pub struct ColumnFamilyManager<E: StorageEngine> {
    /// Reference to the storage engine
    engine: Arc<E>,

    /// Mapping from component name to CF name
    component_cfs: RwLock<HashMap<String, String>>,

    /// Mapping from component type ID to component name (for reverse lookup)
    type_id_to_name: RwLock<HashMap<ComponentTypeId, String>>,

    /// Set of reserved CF names
    reserved_cfs: Vec<&'static str>,
}

impl<E: StorageEngine> ColumnFamilyManager<E> {
    /// Create a new column family manager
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

        // Initialize reserved column families
        manager.init_reserved_cfs().await?;

        // Load existing component CFs from storage
        manager.load_existing_cfs().await?;

        Ok(manager)
    }

    /// Initialize reserved column families if they don't exist
    async fn init_reserved_cfs(&self) -> StorageResult<()> {
        for cf_name in &self.reserved_cfs {
            if !self.engine.column_family_exists(cf_name).await? {
                self.engine.create_column_family(cf_name).await?;
            }
        }
        Ok(())
    }

    /// Load existing component CFs from the schema storage
    async fn load_existing_cfs(&self) -> StorageResult<()> {
        let existing_cfs = self.engine.list_column_families().await?;

        let mut component_cfs = self.component_cfs.write().unwrap();
        let mut type_id_to_name = self.type_id_to_name.write().unwrap();

        for cf_name in existing_cfs {
            if cf_name.starts_with("component_") {
                let component_name = cf_name.strip_prefix("component_").unwrap().to_string();
                let type_id = ComponentTypeId::from_name(&component_name);

                component_cfs.insert(component_name.clone(), cf_name);
                type_id_to_name.insert(type_id, component_name);
            }
        }

        Ok(())
    }

    /// Get or create a column family for a component type
    pub async fn get_or_create_cf(&self, component_name: &str) -> StorageResult<String> {
        // Check if already exists
        {
            let component_cfs = self.component_cfs.read().unwrap();
            if let Some(cf_name) = component_cfs.get(component_name) {
                return Ok(cf_name.clone());
            }
        }

        // Create new CF
        let cf_name = column_families::component_cf(component_name);

        // Double-check with write lock
        let mut component_cfs = self.component_cfs.write().unwrap();
        if let Some(cf_name) = component_cfs.get(component_name) {
            return Ok(cf_name.clone());
        }

        // Create in storage engine
        if !self.engine.column_family_exists(&cf_name).await? {
            self.engine.create_column_family(&cf_name).await?;
        }

        // Update mappings
        component_cfs.insert(component_name.to_string(), cf_name.clone());

        let type_id = ComponentTypeId::from_name(component_name);
        self.type_id_to_name.write().unwrap().insert(type_id, component_name.to_string());

        Ok(cf_name)
    }

    /// Get the CF name for a component type (returns None if not registered)
    pub fn get_cf(&self, component_name: &str) -> Option<String> {
        self.component_cfs.read().unwrap().get(component_name).cloned()
    }

    /// Get the CF name for a component type ID
    pub fn get_cf_by_type_id(&self, type_id: ComponentTypeId) -> Option<String> {
        let type_id_to_name = self.type_id_to_name.read().unwrap();
        let component_name = type_id_to_name.get(&type_id)?;
        self.get_cf(component_name)
    }

    /// Get the component name from a CF name
    pub fn component_name_from_cf(&self, cf_name: &str) -> Option<String> {
        cf_name.strip_prefix("component_").map(|s| s.to_string())
    }

    /// List all registered component types
    pub fn list_components(&self) -> Vec<String> {
        self.component_cfs.read().unwrap().keys().cloned().collect()
    }

    /// Check if a component type is registered
    pub fn is_registered(&self, component_name: &str) -> bool {
        self.component_cfs.read().unwrap().contains_key(component_name)
    }

    /// Get the reserved CF name for metadata
    pub fn metadata_cf(&self) -> &'static str {
        column_families::METADATA
    }

    /// Get the reserved CF name for edges
    pub fn edges_cf(&self) -> &'static str {
        column_families::EDGES
    }

    /// Get the reserved CF name for schemas
    pub fn schemas_cf(&self) -> &'static str {
        column_families::SCHEMAS
    }

    /// Get the reserved CF name for constraints
    pub fn constraints_cf(&self) -> &'static str {
        column_families::CONSTRAINTS
    }

    /// Get the reserved CF name for bitmap index
    pub fn bitmap_index_cf(&self) -> &'static str {
        column_families::BITMAP_INDEX
    }

    /// Get all component CFs for a batch operation
    pub fn all_component_cfs(&self) -> Vec<String> {
        self.component_cfs.read().unwrap().values().cloned().collect()
    }
}

/// Helper for working with multiple components
pub struct ComponentBatch<'a, E: StorageEngine> {
    manager: &'a ColumnFamilyManager<E>,
    components: Vec<(String, String)>, // (component_name, cf_name)
}

impl<'a, E: StorageEngine> ComponentBatch<'a, E> {
    pub fn new(manager: &'a ColumnFamilyManager<E>) -> Self {
        Self {
            manager,
            components: Vec::new(),
        }
    }

    /// Add a component to the batch (creates CF if needed)
    pub async fn add(&mut self, component_name: &str) -> StorageResult<()> {
        let cf_name = self.manager.get_or_create_cf(component_name).await?;
        self.components.push((component_name.to_string(), cf_name));
        Ok(())
    }

    /// Get the CF names for all components in the batch
    pub fn cf_names(&self) -> Vec<&str> {
        self.components.iter().map(|(_, cf)| cf.as_str()).collect()
    }
}
```

### Implementation Notes
- Lazy initialization: CFs are created on first use
- Thread-safe via RwLock for read-heavy workloads
- Reserved CFs are created on database init
- Component name to CF name mapping is deterministic
- TypeId allows efficient reverse lookup

### Usage Example
```rust
let engine = Arc::new(FjallStorageEngine::open(config)?);
let cf_manager = ColumnFamilyManager::new(engine.clone()).await?;

// Get or create CF for a component
let position_cf = cf_manager.get_or_create_cf("Position").await?;
// Returns "component_Position"

// Write component data
engine.put(&position_cf, &entity_key, &position_data).await?;

// Batch component operations
let mut batch = ComponentBatch::new(&cf_manager);
batch.add("Position").await?;
batch.add("Velocity").await?;
// Use batch.cf_names() for multi-CF operations
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/cf_manager.rs` | Create | ColumnFamilyManager implementation |
| `ecsdb-storage/src/lib.rs` | Modify | Export cf_manager module |

## Testing Requirements
- [ ] Unit test: Reserved CFs created on init
- [ ] Unit test: Component CF creation
- [ ] Unit test: Get existing CF (no duplicate creation)
- [ ] Unit test: Component name from CF name parsing
- [ ] Unit test: Thread-safe concurrent access
- [ ] Integration test: Full lifecycle with schema registration

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public items
- [ ] CF creation is idempotent
- [ ] No CF name collisions with reserved names
