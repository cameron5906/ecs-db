//! Component data types for per-component storage.
//!
//! This module defines types for storing component data in per-type column families.
//! Each component type (e.g., Position, Velocity) gets its own column family,
//! enabling efficient queries like "all entities with Position" to load only
//! Position data.
//!
//! # Storage Layout
//!
//! Components are stored with keys that enable efficient range scans:
//!
//! ```text
//! Column Family: component_Position
//!   Key: [entity_uuid:16][version:8] -> Value: ComponentData (MessagePack)
//!
//! Column Family: component_Velocity
//!   Key: [entity_uuid:16][version:8] -> Value: ComponentData (MessagePack)
//! ```
//!
//! # Example
//!
//! ```
//! use ecsdb_core::component::{ComponentData, ComponentTypeId};
//! use uuid::Uuid;
//!
//! // Create a component type ID from a name
//! let type_id = ComponentTypeId::from_name("Position");
//!
//! // Create component data from JSON
//! let entity_id = Uuid::new_v4();
//! let json = serde_json::json!({"x": 10.0, "y": 20.0});
//! let component = ComponentData::from_json(
//!     entity_id,
//!     "Position",
//!     &json,
//!     1, // schema_version
//!     1, // txn_id
//! ).unwrap();
//!
//! // Get the storage key
//! let key = component.encode_key();
//! assert_eq!(key.len(), 24);
//! ```

use serde::{Deserialize, Serialize};
use std::fmt;
use std::hash::{Hash, Hasher};
use uuid::Uuid;

/// Unique identifier for a component type.
///
/// The ID is derived from hashing the component name, providing O(1) lookup
/// while maintaining human-readable names for debugging.
///
/// # Example
///
/// ```
/// use ecsdb_core::component::ComponentTypeId;
///
/// let position_id = ComponentTypeId::from_name("Position");
/// let velocity_id = ComponentTypeId::from_name("Velocity");
///
/// // Same name always produces same ID
/// assert_eq!(position_id, ComponentTypeId::from_name("Position"));
///
/// // Different names produce different IDs
/// assert_ne!(position_id, velocity_id);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ComponentTypeId(pub u32);

impl ComponentTypeId {
    /// Creates a ComponentTypeId from a component name.
    ///
    /// The name is hashed using the default hasher to produce a 32-bit ID.
    /// While collisions are theoretically possible, they are extremely rare
    /// in practice for reasonable component names.
    pub fn from_name(name: &str) -> Self {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        name.hash(&mut hasher);
        Self(hasher.finish() as u32)
    }

    /// Creates a ComponentTypeId from a raw u32 value.
    pub const fn new(id: u32) -> Self {
        Self(id)
    }

    /// Returns the raw u32 value.
    pub const fn as_u32(self) -> u32 {
        self.0
    }

    /// Returns the column family name for this component type.
    ///
    /// Column families are named `component_<Name>` to distinguish them
    /// from system column families like `_metadata`, `_edges`, etc.
    pub fn column_family_name(component_name: &str) -> String {
        format!("component_{}", component_name)
    }
}

impl fmt::Debug for ComponentTypeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ComponentTypeId({:#010x})", self.0)
    }
}

impl fmt::Display for ComponentTypeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#010x}", self.0)
    }
}

impl From<u32> for ComponentTypeId {
    fn from(id: u32) -> Self {
        Self(id)
    }
}

impl From<ComponentTypeId> for u32 {
    fn from(id: ComponentTypeId) -> Self {
        id.0
    }
}

/// Data for a single component attached to an entity.
///
/// Components are stored in per-type column families with versioning for
/// temporal queries. Each version of a component is a separate record,
/// enabling point-in-time queries.
///
/// # Key Format
///
/// Storage key: `[entity_id:16][version:8]` (24 bytes total)
///
/// - entity_id: UUID as 16 bytes (big-endian)
/// - version: u64 as 8 bytes (big-endian for lexicographic ordering)
///
/// # MVCC Visibility
///
/// The `xmin` and `xmax` fields implement PostgreSQL-style MVCC:
/// - `xmin`: Transaction ID that created this version
/// - `xmax`: Transaction ID that deleted this version (0 if still live)
///
/// # Serialization
///
/// Component data is serialized using MessagePack for ~30% smaller size
/// compared to JSON while maintaining full type fidelity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentData {
    /// The entity this component belongs to.
    pub entity_id: Uuid,

    /// Component type identifier (hash of component name).
    pub component_type: ComponentTypeId,

    /// Component type name (for debugging and column family lookup).
    pub component_name: String,

    /// Version number for temporal queries (monotonically increasing per component).
    /// Version 1 is the first version, 0 is invalid.
    pub version: u64,

    /// Serialized component data (MessagePack format).
    pub data: Vec<u8>,

    /// Schema version used when this component was written.
    /// Enables schema evolution and migration.
    pub schema_version: u32,

    /// Transaction ID that created this version (MVCC xmin).
    pub xmin: u64,

    /// Transaction ID that deleted this version (MVCC xmax).
    /// 0 indicates the version is still live.
    pub xmax: u64,
}

impl ComponentData {
    /// Creates a new component with the given data.
    ///
    /// The component starts at version 1 with `xmax = 0` (live).
    ///
    /// # Arguments
    ///
    /// * `entity_id` - UUID of the entity this component belongs to
    /// * `component_name` - Human-readable name of the component type
    /// * `data` - MessagePack-serialized component data
    /// * `schema_version` - Schema version for migration support
    /// * `txn_id` - Transaction ID creating this component (xmin)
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

    /// Creates a new version of this component with updated data.
    ///
    /// The version number is incremented automatically. The new version
    /// is created by the specified transaction.
    ///
    /// # Arguments
    ///
    /// * `data` - New MessagePack-serialized component data
    /// * `txn_id` - Transaction ID creating this version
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

    /// Creates a new version with updated schema version.
    ///
    /// Used during schema migrations when the data format changes.
    pub fn with_schema_version(&self, data: Vec<u8>, schema_version: u32, txn_id: u64) -> Self {
        Self {
            entity_id: self.entity_id,
            component_type: self.component_type,
            component_name: self.component_name.clone(),
            version: self.version + 1,
            data,
            schema_version,
            xmin: txn_id,
            xmax: 0,
        }
    }

    /// Encodes the storage key for this component.
    ///
    /// Key format: `[entity_id:16][version:8]` (24 bytes)
    ///
    /// Big-endian encoding ensures lexicographic ordering matches
    /// numeric ordering, enabling efficient range scans.
    pub fn encode_key(&self) -> [u8; 24] {
        let mut key = [0u8; 24];
        key[0..16].copy_from_slice(self.entity_id.as_bytes());
        key[16..24].copy_from_slice(&self.version.to_be_bytes());
        key
    }

    /// Decodes entity_id and version from a storage key.
    ///
    /// Returns `None` if the key is too short or malformed.
    pub fn decode_key(key: &[u8]) -> Option<(Uuid, u64)> {
        if key.len() < 24 {
            return None;
        }
        let entity_id = Uuid::from_slice(&key[0..16]).ok()?;
        let version = u64::from_be_bytes(key[16..24].try_into().ok()?);
        Some((entity_id, version))
    }

    /// Encodes a key prefix for all versions of a component on an entity.
    ///
    /// Use this with prefix scans to retrieve all versions of a component.
    pub fn encode_entity_prefix(entity_id: Uuid) -> [u8; 16] {
        let mut prefix = [0u8; 16];
        prefix.copy_from_slice(entity_id.as_bytes());
        prefix
    }

    /// Encodes a key for a specific entity and version.
    ///
    /// Useful when you know the exact version you want to retrieve.
    pub fn encode_key_for(entity_id: Uuid, version: u64) -> [u8; 24] {
        let mut key = [0u8; 24];
        key[0..16].copy_from_slice(entity_id.as_bytes());
        key[16..24].copy_from_slice(&version.to_be_bytes());
        key
    }

    /// Serializes the component to MessagePack bytes.
    ///
    /// # Panics
    ///
    /// Panics if serialization fails, which should not happen for valid ComponentData.
    pub fn to_bytes(&self) -> Vec<u8> {
        rmp_serde::to_vec(self).expect("ComponentData serialization should not fail")
    }

    /// Deserializes a component from MessagePack bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, rmp_serde::decode::Error> {
        rmp_serde::from_slice(bytes)
    }

    /// Returns the component data as a JSON value.
    ///
    /// This deserializes the MessagePack data into a JSON value for
    /// query compatibility and debugging.
    pub fn to_json(&self) -> Result<serde_json::Value, rmp_serde::decode::Error> {
        rmp_serde::from_slice(&self.data)
    }

    /// Creates a component from a JSON value.
    ///
    /// The JSON value is serialized to MessagePack for storage.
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

    /// Checks if this component is visible to the given transaction snapshot.
    ///
    /// Implements PostgreSQL-style MVCC visibility rules:
    /// - xmin must be committed and before the snapshot's xmax
    /// - xmin must not be in the snapshot's active transactions list
    /// - xmax must be 0 (live) OR >= snapshot's xmax OR in active transactions
    ///
    /// # Arguments
    ///
    /// * `snapshot_xmin` - Minimum transaction ID in the snapshot (unused but kept for API)
    /// * `snapshot_xmax` - Maximum transaction ID at snapshot time
    /// * `active_txns` - List of transaction IDs that were active at snapshot time
    pub fn is_visible(&self, _snapshot_xmin: u64, snapshot_xmax: u64, active_txns: &[u64]) -> bool {
        // xmin must be committed and before snapshot
        if self.xmin >= snapshot_xmax || active_txns.contains(&self.xmin) {
            return false;
        }

        // xmax must be 0 (live) or uncommitted or after snapshot
        self.xmax == 0 || self.xmax >= snapshot_xmax || active_txns.contains(&self.xmax)
    }

    /// Simplified visibility check: is this version visible to the given transaction?
    ///
    /// This is a simpler check that only looks at xmin/xmax bounds.
    /// For full MVCC, use `is_visible()` with active transaction tracking.
    pub fn is_visible_to(&self, txn_id: u64) -> bool {
        self.xmin <= txn_id && (self.xmax == 0 || txn_id < self.xmax)
    }

    /// Marks this component version as deleted by the given transaction.
    pub fn mark_deleted(&mut self, txn_id: u64) {
        self.xmax = txn_id;
    }

    /// Sets the MVCC transaction bounds.
    pub fn set_mvcc_bounds(&mut self, xmin: u64, xmax: u64) {
        self.xmin = xmin;
        self.xmax = xmax;
    }

    /// Returns the approximate size of this component in bytes.
    ///
    /// Useful for memory management and cache eviction policies.
    pub fn size_bytes(&self) -> usize {
        // entity_id(16) + component_type(4) + component_name(len) + version(8)
        // + data(len) + schema_version(4) + xmin(8) + xmax(8)
        16 + 4 + self.component_name.len() + 8 + self.data.len() + 4 + 8 + 8
    }

    /// Returns true if this component version is live (not deleted).
    pub fn is_live(&self) -> bool {
        self.xmax == 0
    }

    /// Returns the column family name for this component's type.
    pub fn column_family(&self) -> String {
        ComponentTypeId::column_family_name(&self.component_name)
    }
}

impl PartialEq for ComponentData {
    fn eq(&self, other: &Self) -> bool {
        self.entity_id == other.entity_id
            && self.component_type == other.component_type
            && self.version == other.version
    }
}

impl Eq for ComponentData {}

impl std::hash::Hash for ComponentData {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.entity_id.hash(state);
        self.component_type.hash(state);
        self.version.hash(state);
    }
}

/// Lightweight reference to component data.
///
/// Used for batch operations where you don't need the full component data,
/// only enough information to locate it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ComponentRef {
    /// The entity this component belongs to.
    pub entity_id: Uuid,

    /// Component type identifier.
    pub component_type: ComponentTypeId,

    /// Version number.
    pub version: u64,
}

impl ComponentRef {
    /// Creates a new component reference.
    pub fn new(entity_id: Uuid, component_type: ComponentTypeId, version: u64) -> Self {
        Self {
            entity_id,
            component_type,
            version,
        }
    }

    /// Creates a reference from a ComponentData.
    pub fn from_component(component: &ComponentData) -> Self {
        Self {
            entity_id: component.entity_id,
            component_type: component.component_type,
            version: component.version,
        }
    }

    /// Encodes the storage key for this component reference.
    pub fn encode_key(&self) -> [u8; 24] {
        ComponentData::encode_key_for(self.entity_id, self.version)
    }
}

impl From<&ComponentData> for ComponentRef {
    fn from(component: &ComponentData) -> Self {
        Self::from_component(component)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // =========================================================================
    // ComponentTypeId tests
    // =========================================================================

    #[test]
    fn test_component_type_id_from_name() {
        let id1 = ComponentTypeId::from_name("Position");
        let id2 = ComponentTypeId::from_name("Position");
        let id3 = ComponentTypeId::from_name("Velocity");

        assert_eq!(id1, id2);
        assert_ne!(id1, id3);
    }

    #[test]
    fn test_component_type_id_deterministic() {
        // Same name should always produce same ID
        let ids: Vec<ComponentTypeId> = (0..100)
            .map(|_| ComponentTypeId::from_name("TestComponent"))
            .collect();

        let first = ids[0];
        assert!(ids.iter().all(|&id| id == first));
    }

    #[test]
    fn test_component_type_id_new() {
        let id = ComponentTypeId::new(12345);
        assert_eq!(id.as_u32(), 12345);
    }

    #[test]
    fn test_component_type_id_display() {
        let id = ComponentTypeId::new(0x12345678);
        assert_eq!(format!("{}", id), "0x12345678");
    }

    #[test]
    fn test_component_type_id_debug() {
        let id = ComponentTypeId::new(0xABCD);
        let debug = format!("{:?}", id);
        assert!(debug.contains("ComponentTypeId"));
        assert!(debug.contains("0x0000abcd"));
    }

    #[test]
    fn test_column_family_name() {
        assert_eq!(
            ComponentTypeId::column_family_name("Position"),
            "component_Position"
        );
        assert_eq!(
            ComponentTypeId::column_family_name("Velocity"),
            "component_Velocity"
        );
    }

    #[test]
    fn test_component_type_id_conversions() {
        let original: u32 = 42;
        let id: ComponentTypeId = original.into();
        let back: u32 = id.into();
        assert_eq!(original, back);
    }

    // =========================================================================
    // ComponentData creation tests
    // =========================================================================

    #[test]
    fn test_component_data_new() {
        let entity_id = Uuid::new_v4();
        let data = vec![1, 2, 3, 4];
        let component = ComponentData::new(entity_id, "Position", data.clone(), 1, 100);

        assert_eq!(component.entity_id, entity_id);
        assert_eq!(component.component_type, ComponentTypeId::from_name("Position"));
        assert_eq!(component.component_name, "Position");
        assert_eq!(component.version, 1);
        assert_eq!(component.data, data);
        assert_eq!(component.schema_version, 1);
        assert_eq!(component.xmin, 100);
        assert_eq!(component.xmax, 0);
        assert!(component.is_live());
    }

    #[test]
    fn test_component_data_new_version() {
        let entity_id = Uuid::new_v4();
        let component = ComponentData::new(entity_id, "Position", vec![1, 2], 1, 100);
        let new_version = component.new_version(vec![3, 4, 5], 200);

        assert_eq!(new_version.entity_id, entity_id);
        assert_eq!(new_version.component_name, "Position");
        assert_eq!(new_version.version, 2);
        assert_eq!(new_version.data, vec![3, 4, 5]);
        assert_eq!(new_version.schema_version, 1); // Unchanged
        assert_eq!(new_version.xmin, 200);
        assert_eq!(new_version.xmax, 0);
    }

    #[test]
    fn test_component_data_with_schema_version() {
        let entity_id = Uuid::new_v4();
        let component = ComponentData::new(entity_id, "Position", vec![1, 2], 1, 100);
        let migrated = component.with_schema_version(vec![3, 4, 5], 2, 300);

        assert_eq!(migrated.version, 2);
        assert_eq!(migrated.schema_version, 2);
        assert_eq!(migrated.xmin, 300);
    }

    // =========================================================================
    // Key encoding tests
    // =========================================================================

    #[test]
    fn test_key_encoding_roundtrip() {
        let entity_id = Uuid::new_v4();
        let version: u64 = 12345;
        let component = ComponentData::new(entity_id, "Test", vec![], 1, 1);
        let component = ComponentData {
            version,
            ..component
        };

        let key = component.encode_key();
        let (decoded_id, decoded_version) = ComponentData::decode_key(&key).unwrap();

        assert_eq!(decoded_id, entity_id);
        assert_eq!(decoded_version, version);
    }

    #[test]
    fn test_key_encoding_length() {
        let entity_id = Uuid::new_v4();
        let component = ComponentData::new(entity_id, "Test", vec![], 1, 1);
        let key = component.encode_key();

        assert_eq!(key.len(), 24);
    }

    #[test]
    fn test_decode_key_too_short() {
        let short_key = [0u8; 20];
        assert!(ComponentData::decode_key(&short_key).is_none());
    }

    #[test]
    fn test_entity_prefix_encoding() {
        let entity_id = Uuid::new_v4();
        let prefix = ComponentData::encode_entity_prefix(entity_id);

        assert_eq!(prefix.len(), 16);
        assert_eq!(&prefix[..], entity_id.as_bytes());
    }

    #[test]
    fn test_key_lexicographic_ordering() {
        let entity_id = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();

        let key1 = ComponentData::encode_key_for(entity_id, 1);
        let key2 = ComponentData::encode_key_for(entity_id, 2);
        let key3 = ComponentData::encode_key_for(entity_id, 100);

        // Lexicographic comparison should match numeric ordering
        assert!(key1 < key2);
        assert!(key2 < key3);
    }

    #[test]
    fn test_key_ordering_different_entities() {
        let entity1 = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
        let entity2 = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();

        let key1 = ComponentData::encode_key_for(entity1, 100);
        let key2 = ComponentData::encode_key_for(entity2, 1);

        // Different entity, so entity comparison wins
        assert!(key1 < key2);
    }

    // =========================================================================
    // Serialization tests
    // =========================================================================

    #[test]
    fn test_messagepack_roundtrip() {
        let entity_id = Uuid::new_v4();
        let original = ComponentData::new(entity_id, "Position", vec![1, 2, 3], 1, 100);

        let bytes = original.to_bytes();
        let restored = ComponentData::from_bytes(&bytes).unwrap();

        assert_eq!(original.entity_id, restored.entity_id);
        assert_eq!(original.component_type, restored.component_type);
        assert_eq!(original.component_name, restored.component_name);
        assert_eq!(original.version, restored.version);
        assert_eq!(original.data, restored.data);
        assert_eq!(original.schema_version, restored.schema_version);
        assert_eq!(original.xmin, restored.xmin);
        assert_eq!(original.xmax, restored.xmax);
    }

    #[test]
    fn test_json_conversion_roundtrip() {
        let entity_id = Uuid::new_v4();
        let json_value = json!({
            "x": 10.5,
            "y": 20.5,
            "z": 30.5
        });

        let component =
            ComponentData::from_json(entity_id, "Position", &json_value, 1, 100).unwrap();

        let restored_json = component.to_json().unwrap();

        assert_eq!(json_value, restored_json);
    }

    #[test]
    fn test_json_complex_types() {
        let entity_id = Uuid::new_v4();
        let json_value = json!({
            "name": "test",
            "values": [1, 2, 3],
            "nested": {
                "a": true,
                "b": null
            }
        });

        let component =
            ComponentData::from_json(entity_id, "Complex", &json_value, 1, 100).unwrap();

        let restored = component.to_json().unwrap();
        assert_eq!(json_value, restored);
    }

    // =========================================================================
    // MVCC visibility tests
    // =========================================================================

    #[test]
    fn test_is_visible_to_simple() {
        let entity_id = Uuid::new_v4();
        let mut component = ComponentData::new(entity_id, "Test", vec![], 1, 100);

        // Live component (xmax = 0) is visible to any txn after xmin
        assert!(component.is_visible_to(100));
        assert!(component.is_visible_to(200));
        assert!(!component.is_visible_to(50)); // Before xmin

        // After deletion
        component.mark_deleted(150);
        assert!(component.is_visible_to(100)); // At xmin, before xmax
        assert!(component.is_visible_to(149)); // Before xmax
        assert!(!component.is_visible_to(150)); // At xmax
        assert!(!component.is_visible_to(200)); // After xmax
    }

    #[test]
    fn test_is_visible_mvcc() {
        let entity_id = Uuid::new_v4();
        let component = ComponentData::new(entity_id, "Test", vec![], 1, 100);

        // Live component, snapshot at txn 200, no active transactions
        assert!(component.is_visible(0, 200, &[]));

        // Component created by active transaction - not visible
        assert!(!component.is_visible(0, 200, &[100]));

        // Component created after snapshot - not visible
        let late_component = ComponentData::new(entity_id, "Test", vec![], 1, 250);
        assert!(!late_component.is_visible(0, 200, &[]));
    }

    #[test]
    fn test_is_visible_deleted_component() {
        let entity_id = Uuid::new_v4();
        let mut component = ComponentData::new(entity_id, "Test", vec![], 1, 100);
        component.mark_deleted(150);

        // Snapshot before deletion - visible
        assert!(component.is_visible(0, 140, &[]));

        // Snapshot after deletion - not visible (xmax committed before snapshot)
        assert!(!component.is_visible(0, 200, &[]));

        // Deletion in progress - still visible
        assert!(component.is_visible(0, 200, &[150]));
    }

    #[test]
    fn test_mark_deleted() {
        let entity_id = Uuid::new_v4();
        let mut component = ComponentData::new(entity_id, "Test", vec![], 1, 100);

        assert!(component.is_live());
        assert_eq!(component.xmax, 0);

        component.mark_deleted(200);

        assert!(!component.is_live());
        assert_eq!(component.xmax, 200);
    }

    #[test]
    fn test_set_mvcc_bounds() {
        let entity_id = Uuid::new_v4();
        let mut component = ComponentData::new(entity_id, "Test", vec![], 1, 100);

        component.set_mvcc_bounds(50, 150);

        assert_eq!(component.xmin, 50);
        assert_eq!(component.xmax, 150);
    }

    // =========================================================================
    // Other ComponentData tests
    // =========================================================================

    #[test]
    fn test_size_bytes() {
        let entity_id = Uuid::new_v4();
        let component = ComponentData::new(entity_id, "Position", vec![1, 2, 3, 4, 5], 1, 100);

        let size = component.size_bytes();
        // 16 + 4 + 8("Position") + 8 + 5(data) + 4 + 8 + 8 = 61
        assert_eq!(size, 61);
    }

    #[test]
    fn test_column_family() {
        let entity_id = Uuid::new_v4();
        let component = ComponentData::new(entity_id, "Position", vec![], 1, 100);

        assert_eq!(component.column_family(), "component_Position");
    }

    #[test]
    fn test_component_data_equality() {
        let entity_id = Uuid::new_v4();
        let c1 = ComponentData::new(entity_id, "Test", vec![1, 2, 3], 1, 100);
        let c2 = ComponentData::new(entity_id, "Test", vec![4, 5, 6], 1, 100); // Different data

        // Equality is based on entity_id, component_type, version only
        assert_eq!(c1, c2);

        let c3 = c1.new_version(vec![1, 2, 3], 200);
        assert_ne!(c1, c3); // Different version
    }

    #[test]
    fn test_component_data_hash() {
        use std::collections::HashSet;

        let entity_id = Uuid::new_v4();
        let c1 = ComponentData::new(entity_id, "Test", vec![1], 1, 100);
        let c2 = ComponentData::new(entity_id, "Test", vec![2], 1, 100);
        let c3 = c1.new_version(vec![1], 200);

        let mut set = HashSet::new();
        set.insert(c1.clone());

        assert!(set.contains(&c1));
        assert!(set.contains(&c2)); // Same hash (entity_id, type, version)
        assert!(!set.contains(&c3)); // Different version
    }

    // =========================================================================
    // ComponentRef tests
    // =========================================================================

    #[test]
    fn test_component_ref_new() {
        let entity_id = Uuid::new_v4();
        let type_id = ComponentTypeId::from_name("Test");
        let reference = ComponentRef::new(entity_id, type_id, 5);

        assert_eq!(reference.entity_id, entity_id);
        assert_eq!(reference.component_type, type_id);
        assert_eq!(reference.version, 5);
    }

    #[test]
    fn test_component_ref_from_component() {
        let entity_id = Uuid::new_v4();
        let component = ComponentData::new(entity_id, "Test", vec![], 1, 100);
        let reference = ComponentRef::from_component(&component);

        assert_eq!(reference.entity_id, component.entity_id);
        assert_eq!(reference.component_type, component.component_type);
        assert_eq!(reference.version, component.version);
    }

    #[test]
    fn test_component_ref_from_trait() {
        let entity_id = Uuid::new_v4();
        let component = ComponentData::new(entity_id, "Test", vec![], 1, 100);
        let reference: ComponentRef = (&component).into();

        assert_eq!(reference.entity_id, component.entity_id);
    }

    #[test]
    fn test_component_ref_encode_key() {
        let entity_id = Uuid::new_v4();
        let type_id = ComponentTypeId::from_name("Test");
        let reference = ComponentRef::new(entity_id, type_id, 42);

        let key = reference.encode_key();
        let (decoded_id, decoded_version) = ComponentData::decode_key(&key).unwrap();

        assert_eq!(decoded_id, entity_id);
        assert_eq!(decoded_version, 42);
    }

    #[test]
    fn test_component_ref_serialization() {
        let entity_id = Uuid::new_v4();
        let type_id = ComponentTypeId::from_name("Test");
        let reference = ComponentRef::new(entity_id, type_id, 1);

        let json = serde_json::to_string(&reference).unwrap();
        let restored: ComponentRef = serde_json::from_str(&json).unwrap();

        assert_eq!(reference, restored);
    }
}
