# TICKET-02-004: ComponentData Type (Revised)

## Metadata
- **Sprint:** 02
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-02-008
- **Blocks:** TICKET-02-005, TICKET-02-011

## Revision Notice
> **ARCHITECTURAL CHANGE**: This ticket has been revised to reflect the new storage architecture.
> - **Previous**: JsonbValue wrapper for entity state blob
> - **Revised**: ComponentData type for per-component storage in column families
>
> Entity no longer has a `state: JsonbValue` field. Components are stored separately in per-type column families.

## Description
Define a `ComponentData` structure that represents a single component attached to an entity. Each component type is stored in its own column family in fjall, enabling efficient queries like "all entities with Position" to load only Position data. The ComponentData type includes versioning for temporal queries.

## Acceptance Criteria
- [x] ComponentData struct defined with entity_id, component_type, version, data, and MVCC fields
- [x] ComponentTypeId for efficient component type identification
- [x] Binary serialization using MessagePack (faster than JSON)
- [x] Key encoding for column family storage: `entity_id:version`
- [x] Supports MVCC visibility via xmin/xmax
- [x] Conversion to/from serde_json::Value for query compatibility

## Technical Details

### Data Structures
```rust
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Unique identifier for a component type (derived from component name hash)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ComponentTypeId(pub u32);

impl ComponentTypeId {
    /// Create from component name (e.g., "Position", "Velocity")
    pub fn from_name(name: &str) -> Self {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        name.hash(&mut hasher);
        Self(hasher.finish() as u32)
    }

    /// Get the column family name for this component type
    pub fn column_family_name(&self, component_name: &str) -> String {
        format!("component_{}", component_name)
    }
}

/// Data for a single component attached to an entity
///
/// Stored in per-component-type column families with key format:
/// `[entity_id:16][version:8]`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentData {
    /// The entity this component belongs to
    pub entity_id: Uuid,

    /// Component type identifier
    pub component_type: ComponentTypeId,

    /// Component type name (for debugging and column family lookup)
    pub component_name: String,

    /// Version number for temporal queries (monotonically increasing per component)
    pub version: u64,

    /// Serialized component data (MessagePack format)
    pub data: Vec<u8>,

    /// Schema version used when this component was written
    pub schema_version: u32,

    /// MVCC: Transaction that created this version
    pub xmin: u64,

    /// MVCC: Transaction that deleted this version (0 if live)
    pub xmax: u64,
}

impl ComponentData {
    /// Create a new component with the given data
    pub fn new(
        entity_id: Uuid,
        component_name: &str,
        data: Vec<u8>,
        schema_version: u32,
        txn_id: u64,
    ) -> Self {
        Self {
            entity_id,
            component_type: ComponentTypeId::from_name(component_name),
            component_name: component_name.to_string(),
            version: 1,
            data,
            schema_version,
            xmin: txn_id,
            xmax: 0,
        }
    }

    /// Create a new version of this component
    pub fn new_version(&self, data: Vec<u8>, txn_id: u64) -> Self {
        Self {
            entity_id: self.entity_id,
            component_type: self.component_type,
            component_name: self.component_name.clone(),
            version: self.version + 1,
            data,
            schema_version: self.schema_version,
            xmin: txn_id,
            xmax: 0,
        }
    }

    /// Encode the storage key for this component
    /// Format: [entity_id:16][version:8] - big-endian for lexicographic ordering
    pub fn encode_key(&self) -> [u8; 24] {
        let mut key = [0u8; 24];
        key[0..16].copy_from_slice(self.entity_id.as_bytes());
        key[16..24].copy_from_slice(&self.version.to_be_bytes());
        key
    }

    /// Decode entity_id and version from a storage key
    pub fn decode_key(key: &[u8]) -> Option<(Uuid, u64)> {
        if key.len() < 24 {
            return None;
        }
        let entity_id = Uuid::from_slice(&key[0..16]).ok()?;
        let version = u64::from_be_bytes(key[16..24].try_into().ok()?);
        Some((entity_id, version))
    }

    /// Encode the key prefix for all versions of a component on an entity
    pub fn encode_entity_prefix(entity_id: Uuid) -> [u8; 16] {
        let mut prefix = [0u8; 16];
        prefix.copy_from_slice(entity_id.as_bytes());
        prefix
    }

    /// Serialize to bytes (MessagePack)
    pub fn to_bytes(&self) -> Vec<u8> {
        rmp_serde::to_vec(self).expect("ComponentData serialization should not fail")
    }

    /// Deserialize from bytes (MessagePack)
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, rmp_serde::decode::Error> {
        rmp_serde::from_slice(bytes)
    }

    /// Get the data as a JSON value (for query compatibility)
    pub fn to_json(&self) -> Result<serde_json::Value, rmp_serde::decode::Error> {
        rmp_serde::from_slice(&self.data)
    }

    /// Create from a JSON value
    pub fn from_json(
        entity_id: Uuid,
        component_name: &str,
        value: &serde_json::Value,
        schema_version: u32,
        txn_id: u64,
    ) -> Result<Self, rmp_serde::encode::Error> {
        let data = rmp_serde::to_vec(value)?;
        Ok(Self::new(entity_id, component_name, data, schema_version, txn_id))
    }

    /// Check if this component is visible to the given transaction snapshot
    pub fn is_visible(&self, snapshot_xmin: u64, snapshot_xmax: u64, active_txns: &[u64]) -> bool {
        // xmin must be committed and before snapshot
        if self.xmin >= snapshot_xmax || active_txns.contains(&self.xmin) {
            return false;
        }

        // xmax must be 0 (live) or aborted or after snapshot or in-progress
        self.xmax == 0
            || self.xmax >= snapshot_xmax
            || active_txns.contains(&self.xmax)
    }

    /// Approximate size in bytes
    pub fn size_bytes(&self) -> usize {
        16 + 4 + self.component_name.len() + 8 + self.data.len() + 4 + 8 + 8
    }
}

/// Lightweight reference to component data (for batch operations)
#[derive(Debug, Clone)]
pub struct ComponentRef {
    pub entity_id: Uuid,
    pub component_type: ComponentTypeId,
    pub version: u64,
}
```

### Implementation Notes
- Uses MessagePack (rmp_serde) instead of JSON for ~30% smaller serialization
- Key format enables efficient range scans for all versions of a component
- Entity prefix scan retrieves all versions for temporal queries
- MVCC visibility follows PostgreSQL semantics
- ComponentTypeId uses name hashing for O(1) lookup

### Storage Layout Example
```
Column Family: component_Position
  Key: [entity_uuid:16][version:8] -> Value: ComponentData (MessagePack)

Column Family: component_Velocity
  Key: [entity_uuid:16][version:8] -> Value: ComponentData (MessagePack)

Column Family: _metadata
  Key: [entity_uuid:16] -> Value: Entity struct (without component data)
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/component.rs` | Create | ComponentData and ComponentTypeId types |
| `ecsdb-core/src/lib.rs` | Modify | Export component module |
| `ecsdb-core/Cargo.toml` | Modify | Add rmp-serde dependency |

## Testing Requirements
- [x] Unit test: ComponentData creation and versioning
- [x] Unit test: Key encoding/decoding round-trip
- [x] Unit test: MessagePack serialization round-trip
- [x] Unit test: JSON conversion round-trip
- [x] Unit test: MVCC visibility rules
- [ ] Benchmark: MessagePack vs JSON serialization performance - deferred

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass
- [x] Documentation added for all public items
- [x] MessagePack serialization verified for space efficiency
- [x] Key encoding verified for correct lexicographic ordering
