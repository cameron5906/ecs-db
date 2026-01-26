# TICKET-07-011: Schema Version Tracking Per Entity

## Metadata
- **Sprint:** 07
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-07-001, TICKET-07-003, TICKET-07-008
- **Blocks:** Sprint 12 (Temporal), Sprint 15 (gRPC Server)

## Description
Implement tracking of which schema version was used when an entity's component was created or modified. This is essential for schema migrations, temporal queries (to know which schema to use for historical data), and ensuring data integrity when schemas evolve.

The architecture plan specifies: "Entities store schema version used at creation" and "Schema version tracking per entity" as part of Phase 1.

## Acceptance Criteria
- [ ] Store schema version reference with each component in entity state
- [ ] Automatic schema version tagging on insert
- [ ] Schema version preservation on update (unless explicitly migrated)
- [ ] Query capability to find entities by schema version
- [ ] Bulk operations to list entities using deprecated schema versions
- [ ] Integration with validation to use correct schema version

## Technical Details

### Data Structures
```rust
use std::collections::HashMap;
use uuid::Uuid;
use serde::{Deserialize, Serialize};
use crate::component::{SchemaId, SchemaVersion};

/// Tracks which schema version was used for each component in an entity
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntitySchemaVersions {
    /// Map of component name to schema version used
    pub component_versions: HashMap<String, SchemaVersion>,
    /// When this tracking was last updated
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

impl EntitySchemaVersions {
    pub fn new() -> Self {
        Self {
            component_versions: HashMap::new(),
            updated_at: chrono::Utc::now(),
        }
    }

    pub fn set_version(&mut self, component: impl Into<String>, version: SchemaVersion) {
        self.component_versions.insert(component.into(), version);
        self.updated_at = chrono::Utc::now();
    }

    pub fn get_version(&self, component: &str) -> Option<&SchemaVersion> {
        self.component_versions.get(component)
    }

    pub fn remove_component(&mut self, component: &str) {
        self.component_versions.remove(component);
        self.updated_at = chrono::Utc::now();
    }

    pub fn components(&self) -> impl Iterator<Item = (&String, &SchemaVersion)> {
        self.component_versions.iter()
    }
}

/// Extended entity metadata that includes schema version tracking
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityMetadata {
    pub entity_id: Uuid,
    pub schema_versions: EntitySchemaVersions,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub modified_at: chrono::DateTime<chrono::Utc>,
}

/// Query filter for finding entities by schema version
#[derive(Debug, Clone)]
pub struct SchemaVersionQuery {
    /// Component to filter by
    pub component: String,
    /// Version to match (exact)
    pub version: Option<SchemaVersion>,
    /// Find entities using versions older than this
    pub older_than: Option<SchemaVersion>,
    /// Find entities using deprecated schemas
    pub deprecated_only: bool,
}

impl SchemaVersionQuery {
    pub fn new(component: impl Into<String>) -> Self {
        Self {
            component: component.into(),
            version: None,
            older_than: None,
            deprecated_only: false,
        }
    }

    pub fn with_version(mut self, version: SchemaVersion) -> Self {
        self.version = Some(version);
        self
    }

    pub fn older_than(mut self, version: SchemaVersion) -> Self {
        self.older_than = Some(version);
        self
    }

    pub fn deprecated_only(mut self) -> Self {
        self.deprecated_only = true;
        self
    }
}

/// Result of schema version queries
#[derive(Debug, Clone)]
pub struct SchemaVersionQueryResult {
    pub entity_id: Uuid,
    pub component: String,
    pub current_version: SchemaVersion,
    pub latest_version: SchemaVersion,
    pub needs_migration: bool,
    pub is_deprecated: bool,
}
```

### Interfaces/Traits
```rust
use async_trait::async_trait;

/// Service for tracking entity schema versions
#[async_trait]
pub trait EntitySchemaTracker: Send + Sync {
    /// Record schema version used for a component in an entity
    async fn record_version(
        &self,
        entity_id: Uuid,
        component: &str,
        version: SchemaVersion,
    ) -> Result<(), SchemaError>;

    /// Get schema versions used by an entity
    async fn get_versions(&self, entity_id: Uuid) -> Result<EntitySchemaVersions, SchemaError>;

    /// Get schema version for a specific component in an entity
    async fn get_component_version(
        &self,
        entity_id: Uuid,
        component: &str,
    ) -> Result<Option<SchemaVersion>, SchemaError>;

    /// Find entities using specific schema versions
    async fn find_by_version(
        &self,
        query: SchemaVersionQuery,
    ) -> Result<Vec<SchemaVersionQueryResult>, SchemaError>;

    /// Count entities using a specific schema version
    async fn count_by_version(
        &self,
        component: &str,
        version: &SchemaVersion,
    ) -> Result<usize, SchemaError>;

    /// Find entities that need migration to latest version
    async fn find_needing_migration(
        &self,
        component: &str,
    ) -> Result<Vec<Uuid>, SchemaError>;

    /// Bulk update schema versions after migration
    async fn bulk_update_version(
        &self,
        entity_ids: &[Uuid],
        component: &str,
        new_version: SchemaVersion,
    ) -> Result<usize, SchemaError>;
}
```

### Storage Key Format
```rust
/// Key format for entity schema version storage
/// Format: "_entity_schema:{entity_id}:{component}"
pub struct EntitySchemaKey {
    pub entity_id: Uuid,
    pub component: String,
}

impl EntitySchemaKey {
    pub fn encode(&self) -> Vec<u8> {
        format!("_entity_schema:{}:{}", self.entity_id, self.component).into_bytes()
    }

    pub fn prefix_for_entity(entity_id: Uuid) -> Vec<u8> {
        format!("_entity_schema:{}:", entity_id).into_bytes()
    }

    pub fn prefix_all() -> Vec<u8> {
        b"_entity_schema:".to_vec()
    }
}
```

### Implementation Notes
- Schema versions stored separately from entity state for efficient querying
- Lazy loading of version data to minimize overhead on reads
- Index on (component, version) for efficient migration queries
- Batch operations for bulk migration scenarios
- Consider caching frequently accessed entity schema versions

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-schema/src/tracking.rs` | Create | Entity schema version tracking |
| `ecsdb-schema/src/lib.rs` | Modify | Export tracking module |

## Testing Requirements
- [ ] Unit tests for EntitySchemaVersions operations
- [ ] Unit tests for version queries
- [ ] Integration tests with entity mutations
- [ ] Tests for bulk migration scenarios
- [ ] Performance tests for large entity counts

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types
- [ ] Code reviewed
