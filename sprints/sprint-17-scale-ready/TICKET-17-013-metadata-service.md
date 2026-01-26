# TICKET-17-013: Metadata Service Abstraction

## Summary
Implement a metadata service abstraction for distributing schema definitions and constraints across the cluster. This enables consistent schema management in distributed deployments.

## Priority
Medium

## Estimated Effort
5 story points

## Technical Details

### Metadata Types

```rust
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use serde::{Deserialize, Serialize};

/// Version number for metadata entries
pub type MetadataVersion = u64;

/// Schema definition for a component type
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentSchema {
    /// Unique identifier for this component type
    pub type_id: ComponentTypeId,

    /// Human-readable name
    pub name: String,

    /// Schema version
    pub version: MetadataVersion,

    /// Field definitions
    pub fields: Vec<FieldSchema>,

    /// Serialization format
    pub format: SerializationFormat,

    /// Size constraints
    pub size_constraints: Option<SizeConstraints>,

    /// Created timestamp
    pub created_at: SystemTime,

    /// Last modified timestamp
    pub modified_at: SystemTime,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldSchema {
    pub name: String,
    pub field_type: FieldType,
    pub nullable: bool,
    pub default_value: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum FieldType {
    Bool,
    I32,
    I64,
    F32,
    F64,
    String,
    Bytes,
    EntityId,
    Vec3,
    Quaternion,
    Custom { size: usize },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum SerializationFormat {
    Bincode,
    MessagePack,
    Json,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SizeConstraints {
    pub min_size: Option<usize>,
    pub max_size: Option<usize>,
    pub fixed_size: Option<usize>,
}

/// Archetype definition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchetypeSchema {
    /// Unique identifier
    pub archetype_id: ArchetypeId,

    /// Human-readable name
    pub name: Option<String>,

    /// Component types in this archetype
    pub components: Vec<ComponentTypeId>,

    /// Version
    pub version: MetadataVersion,

    /// Created timestamp
    pub created_at: SystemTime,
}

/// Constraint definition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConstraintDefinition {
    /// Unique identifier
    pub constraint_id: ConstraintId,

    /// Constraint type
    pub constraint_type: ConstraintType,

    /// Target component types
    pub target_components: Vec<ComponentTypeId>,

    /// Constraint parameters
    pub parameters: serde_json::Value,

    /// Is this constraint enforced?
    pub enforced: bool,

    /// Version
    pub version: MetadataVersion,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ConstraintType {
    /// Component must exist if another exists
    RequiredWith { required: ComponentTypeId },

    /// Component cannot exist with another
    ExclusiveWith { excluded: ComponentTypeId },

    /// Unique value constraint
    Unique { field: String },

    /// Foreign key to another entity
    ForeignKey { target_archetype: ArchetypeId },

    /// Value range constraint
    Range { field: String, min: f64, max: f64 },

    /// Custom constraint
    Custom { name: String },
}

/// Index definition for queries
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexDefinition {
    pub index_id: IndexId,
    pub name: String,
    pub index_type: IndexType,
    pub target_component: ComponentTypeId,
    pub fields: Vec<String>,
    pub version: MetadataVersion,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum IndexType {
    BTree,
    Hash,
    FullText,
    Spatial,
}
```

### Metadata Service Trait

```rust
use async_trait::async_trait;

/// Metadata entry wrapper with versioning
#[derive(Debug, Clone)]
pub struct MetadataEntry<T> {
    pub data: T,
    pub version: MetadataVersion,
    pub node_id: NodeId,
    pub timestamp: SystemTime,
}

/// Result of a metadata operation
#[derive(Debug)]
pub enum MetadataResult<T> {
    /// Successfully retrieved/modified
    Success(MetadataEntry<T>),

    /// Entry not found
    NotFound,

    /// Version conflict (optimistic locking)
    Conflict {
        current_version: MetadataVersion,
        requested_version: MetadataVersion,
    },

    /// Operation failed
    Error(MetadataError),
}

/// The main metadata service trait
#[async_trait]
pub trait MetadataService: Send + Sync {
    // Component schemas
    async fn get_component_schema(
        &self,
        type_id: ComponentTypeId,
    ) -> MetadataResult<ComponentSchema>;

    async fn register_component_schema(
        &self,
        schema: ComponentSchema,
    ) -> MetadataResult<ComponentSchema>;

    async fn update_component_schema(
        &self,
        schema: ComponentSchema,
        expected_version: MetadataVersion,
    ) -> MetadataResult<ComponentSchema>;

    async fn list_component_schemas(&self) -> Result<Vec<ComponentSchema>, MetadataError>;

    // Archetype schemas
    async fn get_archetype_schema(
        &self,
        archetype_id: ArchetypeId,
    ) -> MetadataResult<ArchetypeSchema>;

    async fn register_archetype_schema(
        &self,
        schema: ArchetypeSchema,
    ) -> MetadataResult<ArchetypeSchema>;

    async fn list_archetype_schemas(&self) -> Result<Vec<ArchetypeSchema>, MetadataError>;

    // Constraints
    async fn get_constraint(
        &self,
        constraint_id: ConstraintId,
    ) -> MetadataResult<ConstraintDefinition>;

    async fn register_constraint(
        &self,
        constraint: ConstraintDefinition,
    ) -> MetadataResult<ConstraintDefinition>;

    async fn list_constraints(&self) -> Result<Vec<ConstraintDefinition>, MetadataError>;

    async fn get_constraints_for_component(
        &self,
        type_id: ComponentTypeId,
    ) -> Result<Vec<ConstraintDefinition>, MetadataError>;

    // Indexes
    async fn get_index(&self, index_id: IndexId) -> MetadataResult<IndexDefinition>;

    async fn register_index(
        &self,
        index: IndexDefinition,
    ) -> MetadataResult<IndexDefinition>;

    async fn list_indexes(&self) -> Result<Vec<IndexDefinition>, MetadataError>;

    // Versioning
    async fn get_current_version(&self) -> MetadataVersion;

    async fn subscribe_to_changes(
        &self,
        from_version: MetadataVersion,
    ) -> Result<MetadataChangeStream, MetadataError>;

    // Health
    async fn health_check(&self) -> Result<(), MetadataError>;
}

#[derive(Debug, thiserror::Error)]
pub enum MetadataError {
    #[error("Schema not found: {0:?}")]
    SchemaNotFound(ComponentTypeId),

    #[error("Schema already exists: {0:?}")]
    SchemaAlreadyExists(ComponentTypeId),

    #[error("Version conflict: expected {expected}, found {found}")]
    VersionConflict { expected: MetadataVersion, found: MetadataVersion },

    #[error("Invalid schema: {0}")]
    InvalidSchema(String),

    #[error("Service unavailable: {0}")]
    Unavailable(String),

    #[error("Internal error: {0}")]
    Internal(String),
}
```

### Local Metadata Service

```rust
use parking_lot::RwLock;

/// In-memory metadata service for standalone mode
pub struct LocalMetadataService {
    component_schemas: RwLock<HashMap<ComponentTypeId, MetadataEntry<ComponentSchema>>>,
    archetype_schemas: RwLock<HashMap<ArchetypeId, MetadataEntry<ArchetypeSchema>>>,
    constraints: RwLock<HashMap<ConstraintId, MetadataEntry<ConstraintDefinition>>>,
    indexes: RwLock<HashMap<IndexId, MetadataEntry<IndexDefinition>>>,
    current_version: AtomicU64,
    local_node: NodeId,
}

impl LocalMetadataService {
    pub fn new() -> Self {
        Self {
            component_schemas: RwLock::new(HashMap::new()),
            archetype_schemas: RwLock::new(HashMap::new()),
            constraints: RwLock::new(HashMap::new()),
            indexes: RwLock::new(HashMap::new()),
            current_version: AtomicU64::new(0),
            local_node: NodeId::local(),
        }
    }

    fn next_version(&self) -> MetadataVersion {
        self.current_version.fetch_add(1, Ordering::SeqCst) + 1
    }
}

#[async_trait]
impl MetadataService for LocalMetadataService {
    async fn get_component_schema(
        &self,
        type_id: ComponentTypeId,
    ) -> MetadataResult<ComponentSchema> {
        let schemas = self.component_schemas.read();
        match schemas.get(&type_id) {
            Some(entry) => MetadataResult::Success(entry.clone()),
            None => MetadataResult::NotFound,
        }
    }

    async fn register_component_schema(
        &self,
        schema: ComponentSchema,
    ) -> MetadataResult<ComponentSchema> {
        let mut schemas = self.component_schemas.write();

        if schemas.contains_key(&schema.type_id) {
            return MetadataResult::Error(MetadataError::SchemaAlreadyExists(schema.type_id));
        }

        let version = self.next_version();
        let entry = MetadataEntry {
            data: ComponentSchema {
                version,
                ..schema
            },
            version,
            node_id: self.local_node.clone(),
            timestamp: SystemTime::now(),
        };

        let result = entry.clone();
        schemas.insert(entry.data.type_id, entry);

        MetadataResult::Success(result)
    }

    async fn update_component_schema(
        &self,
        schema: ComponentSchema,
        expected_version: MetadataVersion,
    ) -> MetadataResult<ComponentSchema> {
        let mut schemas = self.component_schemas.write();

        match schemas.get(&schema.type_id) {
            Some(existing) if existing.version != expected_version => {
                MetadataResult::Conflict {
                    current_version: existing.version,
                    requested_version: expected_version,
                }
            }
            Some(_) => {
                let version = self.next_version();
                let entry = MetadataEntry {
                    data: ComponentSchema {
                        version,
                        modified_at: SystemTime::now(),
                        ..schema
                    },
                    version,
                    node_id: self.local_node.clone(),
                    timestamp: SystemTime::now(),
                };

                let result = entry.clone();
                schemas.insert(entry.data.type_id, entry);

                MetadataResult::Success(result)
            }
            None => MetadataResult::NotFound,
        }
    }

    async fn list_component_schemas(&self) -> Result<Vec<ComponentSchema>, MetadataError> {
        let schemas = self.component_schemas.read();
        Ok(schemas.values().map(|e| e.data.clone()).collect())
    }

    // ... implement remaining methods similarly

    async fn get_current_version(&self) -> MetadataVersion {
        self.current_version.load(Ordering::SeqCst)
    }

    async fn subscribe_to_changes(
        &self,
        _from_version: MetadataVersion,
    ) -> Result<MetadataChangeStream, MetadataError> {
        // Local implementation doesn't need change streaming
        Err(MetadataError::Unavailable("Change streaming not supported in standalone mode".into()))
    }

    async fn health_check(&self) -> Result<(), MetadataError> {
        Ok(())
    }
}
```

### Distributed Metadata Service (Skeleton)

```rust
/// Distributed metadata service for cluster mode
pub struct DistributedMetadataService {
    /// Local cache of metadata
    cache: LocalMetadataService,

    /// Leader node for metadata coordination
    leader: RwLock<Option<NodeId>>,

    /// Local node ID
    local_node: NodeId,

    /// Configuration
    config: DistributedMetadataConfig,
}

#[derive(Debug, Clone)]
pub struct DistributedMetadataConfig {
    /// Cache TTL
    pub cache_ttl: Duration,

    /// Sync interval
    pub sync_interval: Duration,

    /// Quorum size for writes
    pub write_quorum: usize,
}

impl DistributedMetadataService {
    pub fn new(local_node: NodeId, config: DistributedMetadataConfig) -> Self {
        Self {
            cache: LocalMetadataService::new(),
            leader: RwLock::new(None),
            local_node,
            config,
        }
    }

    /// Check if this node is the metadata leader
    pub fn is_leader(&self) -> bool {
        self.leader.read()
            .as_ref()
            .map(|l| l == &self.local_node)
            .unwrap_or(false)
    }

    /// Sync metadata from leader
    pub async fn sync_from_leader(&self) -> Result<(), MetadataError> {
        // TODO: Implement metadata sync protocol
        Ok(())
    }
}

#[async_trait]
impl MetadataService for DistributedMetadataService {
    async fn get_component_schema(
        &self,
        type_id: ComponentTypeId,
    ) -> MetadataResult<ComponentSchema> {
        // Try local cache first
        match self.cache.get_component_schema(type_id).await {
            MetadataResult::Success(entry) => MetadataResult::Success(entry),
            MetadataResult::NotFound => {
                // TODO: Fetch from leader
                MetadataResult::NotFound
            }
            other => other,
        }
    }

    async fn register_component_schema(
        &self,
        schema: ComponentSchema,
    ) -> MetadataResult<ComponentSchema> {
        if !self.is_leader() {
            // TODO: Forward to leader
            return MetadataResult::Error(MetadataError::Unavailable(
                "Not the metadata leader".into()
            ));
        }

        // Register locally and replicate
        self.cache.register_component_schema(schema).await
    }

    // ... implement remaining methods with leader forwarding

    async fn get_current_version(&self) -> MetadataVersion {
        self.cache.get_current_version().await
    }

    async fn subscribe_to_changes(
        &self,
        from_version: MetadataVersion,
    ) -> Result<MetadataChangeStream, MetadataError> {
        // TODO: Implement change streaming
        Err(MetadataError::Unavailable("Not implemented".into()))
    }

    async fn health_check(&self) -> Result<(), MetadataError> {
        // TODO: Check leader connectivity
        Ok(())
    }
}
```

### Metadata Change Stream

```rust
use tokio::sync::broadcast;

/// Stream of metadata changes
pub struct MetadataChangeStream {
    receiver: broadcast::Receiver<MetadataChange>,
}

#[derive(Debug, Clone)]
pub enum MetadataChange {
    ComponentSchemaAdded(ComponentSchema),
    ComponentSchemaUpdated { old: ComponentSchema, new: ComponentSchema },
    ArchetypeSchemaAdded(ArchetypeSchema),
    ConstraintAdded(ConstraintDefinition),
    ConstraintRemoved(ConstraintId),
    IndexAdded(IndexDefinition),
    IndexRemoved(IndexId),
}

impl MetadataChangeStream {
    pub async fn next(&mut self) -> Option<MetadataChange> {
        self.receiver.recv().await.ok()
    }
}
```

## Acceptance Criteria
- [ ] `MetadataService` trait with schema, constraint, and index operations
- [ ] `ComponentSchema`, `ArchetypeSchema`, `ConstraintDefinition` types
- [ ] Version-based optimistic concurrency control
- [ ] `LocalMetadataService` for standalone mode
- [ ] `DistributedMetadataService` skeleton for cluster mode
- [ ] Change streaming interface for metadata updates
- [ ] Index definition support
- [ ] Serialization/deserialization of all metadata types
- [ ] Health check interface
- [ ] Unit tests for local metadata service

## Dependencies
- TICKET-17-009: ClusterConfig

## Blocked By
- None

## Notes
- Local service is fully functional for standalone mode
- Distributed service skeleton provides interface for future implementation
- Optimistic locking prevents concurrent modification conflicts
- Change streaming enables cache invalidation across nodes
