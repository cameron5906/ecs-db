//! Checkpoint structure and management.
//!
//! Checkpoints represent full snapshots of entity state at specific points in time.
//! They form the base for delta chains, allowing efficient reconstruction of
//! historical state.
//!
//! # Overview
//!
//! A checkpoint captures:
//! - The complete component state of an entity
//! - Relationship information (parent/child links)
//! - Metadata about when and why the checkpoint was created
//! - Links to previous checkpoints for chain traversal
//!
//! # Modules
//!
//! - [`creator`]: Checkpoint creation logic with entity state providers
//! - [`tracker`]: Entity change tracking for pending modifications
//! - [`trigger`]: Checkpoint trigger configuration and modes
//! - [`transaction`]: Transaction commit hooks for checkpoint creation
//!
//! # Example
//!
//! ```rust
//! use ecsdb_temporal::checkpoint::{CheckpointBuilder, CheckpointReason, RelationshipDirection};
//! use ecsdb_temporal::{CheckpointId, Timestamp};
//! use uuid::Uuid;
//! use serde_json::json;
//!
//! let entity_id = Uuid::new_v4();
//! let checkpoint = CheckpointBuilder::new(entity_id)
//!     .timestamp(Timestamp::from_millis(1704067200000))
//!     .component("Position", json!({"x": 10, "y": 20}))
//!     .component("Health", json!({"current": 100, "max": 100}))
//!     .reason(CheckpointReason::Initial)
//!     .build(CheckpointId::new(1));
//!
//! assert!(checkpoint.has_component("Position"));
//! assert_eq!(checkpoint.state_snapshot.component_count(), 2);
//! ```

pub mod creator;
pub mod tracker;
pub mod transaction;
pub mod trigger;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use uuid::Uuid;

use crate::error::{CheckpointId, TemporalError, TemporalResult};
use crate::Timestamp;

pub use creator::{CheckpointCreator, CheckpointCreatorStats, EntityStateProvider};
pub use tracker::{CheckpointInfo, EntityChangeTracker, PendingChange};
pub use transaction::{EntityModification, ModificationType, TransactionCheckpointHook};
pub use trigger::{CheckpointTriggerConfig, TriggerMode};

/// A checkpoint representing a full snapshot of entity state at a point in time.
///
/// Checkpoints are the foundation of temporal queries, providing complete
/// snapshots that can be used to reconstruct historical state or serve as
/// bases for delta chains.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Unique identifier for this checkpoint.
    pub id: CheckpointId,
    /// Entity this checkpoint belongs to.
    pub entity_id: Uuid,
    /// Timestamp when this state was captured.
    pub timestamp: Timestamp,
    /// Full state snapshot including all components and relationships.
    pub state_snapshot: EntitySnapshot,
    /// Metadata about checkpoint creation.
    pub metadata: CheckpointMetadata,
}

/// A snapshot of an entity's complete state.
///
/// Contains all components attached to the entity and any relationships
/// to other entities.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntitySnapshot {
    /// Component data keyed by component type name.
    pub components: BTreeMap<String, JsonValue>,
    /// Relationships to other entities.
    pub relationships: Vec<RelationshipSnapshot>,
}

/// A snapshot of a relationship to another entity.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelationshipSnapshot {
    /// Type of relationship (e.g., "owns", "manages", "contains").
    pub relationship_type: String,
    /// Target entity of the relationship.
    pub target_entity: Uuid,
    /// Direction of the relationship from this entity's perspective.
    pub direction: RelationshipDirection,
}

/// Direction of a relationship from the entity's perspective.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum RelationshipDirection {
    /// This entity is the parent/source of the relationship.
    Parent,
    /// This entity is the child/target of the relationship.
    Child,
}

/// Metadata about a checkpoint's creation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointMetadata {
    /// When the checkpoint was actually created (may differ from state timestamp).
    pub created_at: Timestamp,
    /// Transaction ID that created this checkpoint, if any.
    pub transaction_id: Option<u64>,
    /// Reason this checkpoint was created.
    pub reason: CheckpointReason,
    /// Previous checkpoint in the chain, if any.
    pub previous_checkpoint: Option<CheckpointId>,
    /// Estimated size of this checkpoint in bytes.
    pub size_bytes: u64,
}

/// Reason a checkpoint was created.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum CheckpointReason {
    /// Initial checkpoint when entity was created.
    Initial,
    /// Checkpoint due to entity modification.
    #[default]
    Modification,
    /// Scheduled checkpoint (e.g., periodic snapshots).
    Scheduled,
    /// Manually triggered checkpoint.
    Manual,
    /// Checkpoint created during schema migration.
    Migration,
}

impl Checkpoint {
    /// Create a new checkpoint with default metadata.
    ///
    /// The checkpoint will have:
    /// - `created_at` set to now
    /// - `reason` set to `Modification`
    /// - No transaction ID or previous checkpoint
    pub fn new(
        id: CheckpointId,
        entity_id: Uuid,
        timestamp: Timestamp,
        state_snapshot: EntitySnapshot,
    ) -> Self {
        let size_bytes = Self::estimate_size(&state_snapshot);

        Self {
            id,
            entity_id,
            timestamp,
            state_snapshot,
            metadata: CheckpointMetadata {
                created_at: Timestamp::now(),
                transaction_id: None,
                reason: CheckpointReason::Modification,
                previous_checkpoint: None,
                size_bytes,
            },
        }
    }

    /// Set the transaction ID that created this checkpoint.
    pub fn with_transaction(mut self, txn_id: u64) -> Self {
        self.metadata.transaction_id = Some(txn_id);
        self
    }

    /// Set the reason for this checkpoint.
    pub fn with_reason(mut self, reason: CheckpointReason) -> Self {
        self.metadata.reason = reason;
        self
    }

    /// Set the previous checkpoint in the chain.
    pub fn with_previous(mut self, prev: CheckpointId) -> Self {
        self.metadata.previous_checkpoint = Some(prev);
        self
    }

    /// Get a component's data by type name.
    pub fn get_component(&self, component_type: &str) -> Option<&JsonValue> {
        self.state_snapshot.components.get(component_type)
    }

    /// Check if this checkpoint contains a specific component.
    pub fn has_component(&self, component_type: &str) -> bool {
        self.state_snapshot.components.contains_key(component_type)
    }

    /// Iterate over all component type names in this checkpoint.
    pub fn component_types(&self) -> impl Iterator<Item = &str> {
        self.state_snapshot.components.keys().map(|s| s.as_str())
    }

    /// Estimate the size of an entity snapshot in bytes.
    pub(crate) fn estimate_size(snapshot: &EntitySnapshot) -> u64 {
        let components_size: usize = snapshot
            .components
            .iter()
            .map(|(k, v)| k.len() + v.to_string().len())
            .sum();

        let relationships_size = snapshot.relationships.len() * 64;

        (components_size + relationships_size) as u64
    }

    /// Check if this checkpoint is before another in time.
    pub fn is_before(&self, other: &Checkpoint) -> bool {
        self.timestamp.is_before(other.timestamp)
    }

    /// Check if this checkpoint is after another in time.
    pub fn is_after(&self, other: &Checkpoint) -> bool {
        self.timestamp.is_after(other.timestamp)
    }

    /// Serialize this checkpoint to bytes.
    ///
    /// Uses the compact format internally to avoid issues with JSON values
    /// and bincode's `deserialize_any` limitation.
    pub fn to_bytes(&self) -> TemporalResult<Vec<u8>> {
        let compact = CompactCheckpoint::from(self);
        compact.to_bytes()
    }

    /// Deserialize a checkpoint from bytes.
    pub fn from_bytes(bytes: &[u8]) -> TemporalResult<Self> {
        let compact = CompactCheckpoint::from_bytes(bytes)?;
        compact.to_checkpoint()
    }

    /// Serialize this checkpoint to JSON.
    pub fn to_json(&self) -> TemporalResult<String> {
        serde_json::to_string(self).map_err(|e| TemporalError::SerializationError(e.to_string()))
    }

    /// Serialize this checkpoint to pretty-printed JSON.
    pub fn to_json_pretty(&self) -> TemporalResult<String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| TemporalError::SerializationError(e.to_string()))
    }

    /// Deserialize a checkpoint from JSON.
    pub fn from_json(json: &str) -> TemporalResult<Self> {
        serde_json::from_str(json).map_err(|e| TemporalError::SerializationError(e.to_string()))
    }
}

impl EntitySnapshot {
    /// Create a new empty entity snapshot.
    pub fn new() -> Self {
        Self {
            components: BTreeMap::new(),
            relationships: Vec::new(),
        }
    }

    /// Add a component to this snapshot.
    pub fn with_component(mut self, component_type: String, value: JsonValue) -> Self {
        self.components.insert(component_type, value);
        self
    }

    /// Add a relationship to this snapshot.
    pub fn with_relationship(mut self, rel: RelationshipSnapshot) -> Self {
        self.relationships.push(rel);
        self
    }

    /// Check if this snapshot is empty (no components or relationships).
    pub fn is_empty(&self) -> bool {
        self.components.is_empty() && self.relationships.is_empty()
    }

    /// Get the number of components in this snapshot.
    pub fn component_count(&self) -> usize {
        self.components.len()
    }

    /// Get the number of relationships in this snapshot.
    pub fn relationship_count(&self) -> usize {
        self.relationships.len()
    }

    /// Get a component by type name.
    pub fn get(&self, component_type: &str) -> Option<&JsonValue> {
        self.components.get(component_type)
    }

    /// Insert or update a component.
    pub fn insert(&mut self, component_type: String, value: JsonValue) -> Option<JsonValue> {
        self.components.insert(component_type, value)
    }

    /// Remove a component by type name.
    pub fn remove(&mut self, component_type: &str) -> Option<JsonValue> {
        self.components.remove(component_type)
    }

    /// Iterate over all components.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &JsonValue)> {
        self.components.iter()
    }
}

impl Default for EntitySnapshot {
    fn default() -> Self {
        Self::new()
    }
}

impl CheckpointMetadata {
    /// Check if this is an initial checkpoint.
    pub fn is_initial(&self) -> bool {
        self.reason == CheckpointReason::Initial
    }

    /// Check if this checkpoint was created within a transaction.
    pub fn has_transaction(&self) -> bool {
        self.transaction_id.is_some()
    }

    /// Check if this checkpoint has a predecessor.
    pub fn has_previous(&self) -> bool {
        self.previous_checkpoint.is_some()
    }
}

/// Builder for creating checkpoints with a fluent API.
///
/// # Example
///
/// ```rust
/// use ecsdb_temporal::checkpoint::{CheckpointBuilder, CheckpointReason};
/// use ecsdb_temporal::{CheckpointId, Timestamp};
/// use uuid::Uuid;
/// use serde_json::json;
///
/// let checkpoint = CheckpointBuilder::new(Uuid::new_v4())
///     .timestamp(Timestamp::from_millis(1000))
///     .component("Position", json!({"x": 0, "y": 0}))
///     .transaction(42)
///     .reason(CheckpointReason::Initial)
///     .build(CheckpointId::new(1));
/// ```
pub struct CheckpointBuilder {
    entity_id: Uuid,
    timestamp: Timestamp,
    components: BTreeMap<String, JsonValue>,
    relationships: Vec<RelationshipSnapshot>,
    transaction_id: Option<u64>,
    reason: CheckpointReason,
    previous: Option<CheckpointId>,
}

impl CheckpointBuilder {
    /// Create a new builder for the given entity.
    pub fn new(entity_id: Uuid) -> Self {
        Self {
            entity_id,
            timestamp: Timestamp::now(),
            components: BTreeMap::new(),
            relationships: Vec::new(),
            transaction_id: None,
            reason: CheckpointReason::Modification,
            previous: None,
        }
    }

    /// Set the timestamp for the checkpoint.
    pub fn timestamp(mut self, ts: Timestamp) -> Self {
        self.timestamp = ts;
        self
    }

    /// Add a component to the checkpoint.
    pub fn component(mut self, name: impl Into<String>, value: JsonValue) -> Self {
        self.components.insert(name.into(), value);
        self
    }

    /// Set all components at once, replacing any previously added.
    pub fn components(mut self, components: BTreeMap<String, JsonValue>) -> Self {
        self.components = components;
        self
    }

    /// Add a relationship to the checkpoint.
    pub fn relationship(
        mut self,
        rel_type: impl Into<String>,
        target: Uuid,
        direction: RelationshipDirection,
    ) -> Self {
        self.relationships.push(RelationshipSnapshot {
            relationship_type: rel_type.into(),
            target_entity: target,
            direction,
        });
        self
    }

    /// Set the transaction ID.
    pub fn transaction(mut self, txn_id: u64) -> Self {
        self.transaction_id = Some(txn_id);
        self
    }

    /// Set the checkpoint reason.
    pub fn reason(mut self, reason: CheckpointReason) -> Self {
        self.reason = reason;
        self
    }

    /// Set the previous checkpoint ID.
    pub fn previous_checkpoint(mut self, prev: CheckpointId) -> Self {
        self.previous = Some(prev);
        self
    }

    /// Build the checkpoint with the given ID.
    pub fn build(self, id: CheckpointId) -> Checkpoint {
        let snapshot = EntitySnapshot {
            components: self.components,
            relationships: self.relationships,
        };

        let mut checkpoint =
            Checkpoint::new(id, self.entity_id, self.timestamp, snapshot).with_reason(self.reason);

        if let Some(txn_id) = self.transaction_id {
            checkpoint = checkpoint.with_transaction(txn_id);
        }

        if let Some(prev) = self.previous {
            checkpoint = checkpoint.with_previous(prev);
        }

        checkpoint
    }
}

/// A compact representation of a checkpoint for efficient storage.
///
/// This format stores components as a single JSON string and uses
/// raw bytes for the entity ID, reducing serialization overhead.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactCheckpoint {
    /// Checkpoint ID as raw u64.
    pub id: u64,
    /// Entity ID as raw bytes.
    pub entity_id: [u8; 16],
    /// Timestamp in milliseconds.
    pub timestamp_ms: i64,
    /// Components serialized as a JSON string.
    pub components_json: String,
    /// Relationships serialized as a JSON string.
    pub relationships_json: String,
    /// Previous checkpoint ID, if any.
    pub previous_id: Option<u64>,
    /// Checkpoint reason.
    pub reason: CheckpointReason,
    /// Transaction ID, if any.
    pub transaction_id: Option<u64>,
}

impl From<&Checkpoint> for CompactCheckpoint {
    fn from(cp: &Checkpoint) -> Self {
        Self {
            id: cp.id.0,
            entity_id: *cp.entity_id.as_bytes(),
            timestamp_ms: cp.timestamp.as_millis(),
            components_json: serde_json::to_string(&cp.state_snapshot.components)
                .unwrap_or_default(),
            relationships_json: serde_json::to_string(&cp.state_snapshot.relationships)
                .unwrap_or_default(),
            previous_id: cp.metadata.previous_checkpoint.map(|id| id.0),
            reason: cp.metadata.reason,
            transaction_id: cp.metadata.transaction_id,
        }
    }
}

impl CompactCheckpoint {
    /// Convert back to a full Checkpoint.
    pub fn to_checkpoint(&self) -> TemporalResult<Checkpoint> {
        let entity_id = Uuid::from_bytes(self.entity_id);

        let components: BTreeMap<String, JsonValue> = serde_json::from_str(&self.components_json)
            .map_err(|e| TemporalError::SerializationError(e.to_string()))?;

        let relationships: Vec<RelationshipSnapshot> =
            serde_json::from_str(&self.relationships_json)
                .map_err(|e| TemporalError::SerializationError(e.to_string()))?;

        let snapshot = EntitySnapshot {
            components,
            relationships,
        };

        let size_bytes = Checkpoint::estimate_size(&snapshot);

        Ok(Checkpoint {
            id: CheckpointId::new(self.id),
            entity_id,
            timestamp: Timestamp::from_millis(self.timestamp_ms),
            state_snapshot: snapshot,
            metadata: CheckpointMetadata {
                created_at: Timestamp::from_millis(self.timestamp_ms),
                transaction_id: self.transaction_id,
                reason: self.reason,
                previous_checkpoint: self.previous_id.map(CheckpointId::new),
                size_bytes,
            },
        })
    }

    /// Serialize to bytes using bincode.
    pub fn to_bytes(&self) -> TemporalResult<Vec<u8>> {
        bincode::serialize(self).map_err(|e| TemporalError::SerializationError(e.to_string()))
    }

    /// Deserialize from bytes.
    pub fn from_bytes(bytes: &[u8]) -> TemporalResult<Self> {
        bincode::deserialize(bytes).map_err(|e| TemporalError::SerializationError(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_checkpoint_new() {
        let entity_id = Uuid::new_v4();
        let snapshot =
            EntitySnapshot::new().with_component("Test".to_string(), json!({"value": 42}));

        let checkpoint = Checkpoint::new(
            CheckpointId::new(1),
            entity_id,
            Timestamp::from_millis(1000),
            snapshot,
        );

        assert_eq!(checkpoint.id, CheckpointId::new(1));
        assert_eq!(checkpoint.entity_id, entity_id);
        assert_eq!(checkpoint.timestamp, Timestamp::from_millis(1000));
        assert!(checkpoint.has_component("Test"));
        assert_eq!(checkpoint.metadata.reason, CheckpointReason::Modification);
    }

    #[test]
    fn test_checkpoint_builder() {
        let entity_id = Uuid::new_v4();
        let checkpoint = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", json!({"x": 10, "y": 20}))
            .component("Health", json!({"current": 100, "max": 100}))
            .reason(CheckpointReason::Initial)
            .build(CheckpointId::new(1));

        assert_eq!(checkpoint.entity_id, entity_id);
        assert!(checkpoint.has_component("Position"));
        assert!(checkpoint.has_component("Health"));
        assert!(!checkpoint.has_component("Unknown"));
        assert_eq!(checkpoint.state_snapshot.component_count(), 2);
        assert_eq!(checkpoint.metadata.reason, CheckpointReason::Initial);
    }

    #[test]
    fn test_checkpoint_builder_with_transaction() {
        let checkpoint = CheckpointBuilder::new(Uuid::new_v4())
            .transaction(42)
            .build(CheckpointId::new(1));

        assert_eq!(checkpoint.metadata.transaction_id, Some(42));
    }

    #[test]
    fn test_checkpoint_builder_with_previous() {
        let checkpoint = CheckpointBuilder::new(Uuid::new_v4())
            .previous_checkpoint(CheckpointId::new(5))
            .build(CheckpointId::new(6));

        assert_eq!(
            checkpoint.metadata.previous_checkpoint,
            Some(CheckpointId::new(5))
        );
    }

    #[test]
    fn test_checkpoint_builder_with_relationship() {
        let target = Uuid::new_v4();
        let checkpoint = CheckpointBuilder::new(Uuid::new_v4())
            .relationship("parent", target, RelationshipDirection::Parent)
            .build(CheckpointId::new(1));

        assert_eq!(checkpoint.state_snapshot.relationships.len(), 1);
        assert_eq!(
            checkpoint.state_snapshot.relationships[0].target_entity,
            target
        );
        assert_eq!(
            checkpoint.state_snapshot.relationships[0].direction,
            RelationshipDirection::Parent
        );
    }

    #[test]
    fn test_checkpoint_serialization_bincode() {
        let entity_id = Uuid::new_v4();
        let checkpoint = CheckpointBuilder::new(entity_id)
            .component("Test", json!({"value": 42}))
            .build(CheckpointId::new(1));

        let bytes = checkpoint.to_bytes().unwrap();
        let restored = Checkpoint::from_bytes(&bytes).unwrap();

        assert_eq!(restored.entity_id, entity_id);
        assert_eq!(restored.id, CheckpointId::new(1));
        assert!(restored.has_component("Test"));
    }

    #[test]
    fn test_checkpoint_serialization_json() {
        let entity_id = Uuid::new_v4();
        let checkpoint = CheckpointBuilder::new(entity_id)
            .component("Test", json!({"value": 42}))
            .reason(CheckpointReason::Initial)
            .build(CheckpointId::new(1));

        let json = checkpoint.to_json().unwrap();
        let restored = Checkpoint::from_json(&json).unwrap();

        assert_eq!(restored.entity_id, entity_id);
        assert_eq!(restored.id, CheckpointId::new(1));
        assert_eq!(restored.metadata.reason, CheckpointReason::Initial);
    }

    #[test]
    fn test_checkpoint_ordering() {
        let entity_id = Uuid::new_v4();
        let ts1 = Timestamp::from_millis(1000);
        let ts2 = Timestamp::from_millis(2000);

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(ts1)
            .build(CheckpointId::new(1));

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(ts2)
            .build(CheckpointId::new(2));

        assert!(cp1.is_before(&cp2));
        assert!(cp2.is_after(&cp1));
        assert!(!cp1.is_after(&cp2));
        assert!(!cp2.is_before(&cp1));
    }

    #[test]
    fn test_checkpoint_get_component() {
        let checkpoint = CheckpointBuilder::new(Uuid::new_v4())
            .component("Position", json!({"x": 10, "y": 20}))
            .build(CheckpointId::new(1));

        let position = checkpoint.get_component("Position").unwrap();
        assert_eq!(position["x"], 10);
        assert_eq!(position["y"], 20);

        assert!(checkpoint.get_component("Unknown").is_none());
    }

    #[test]
    fn test_checkpoint_component_types() {
        let checkpoint = CheckpointBuilder::new(Uuid::new_v4())
            .component("Alpha", json!({}))
            .component("Beta", json!({}))
            .component("Gamma", json!({}))
            .build(CheckpointId::new(1));

        let types: Vec<&str> = checkpoint.component_types().collect();
        assert_eq!(types, vec!["Alpha", "Beta", "Gamma"]);
    }

    #[test]
    fn test_entity_snapshot_new() {
        let snapshot = EntitySnapshot::new();
        assert!(snapshot.is_empty());
        assert_eq!(snapshot.component_count(), 0);
        assert_eq!(snapshot.relationship_count(), 0);
    }

    #[test]
    fn test_entity_snapshot_with_component() {
        let snapshot =
            EntitySnapshot::new().with_component("Position".to_string(), json!({"x": 0, "y": 0}));

        assert!(!snapshot.is_empty());
        assert_eq!(snapshot.component_count(), 1);
        assert!(snapshot.get("Position").is_some());
    }

    #[test]
    fn test_entity_snapshot_with_relationship() {
        let target = Uuid::new_v4();
        let snapshot = EntitySnapshot::new().with_relationship(RelationshipSnapshot {
            relationship_type: "parent".to_string(),
            target_entity: target,
            direction: RelationshipDirection::Parent,
        });

        assert!(!snapshot.is_empty());
        assert_eq!(snapshot.relationship_count(), 1);
    }

    #[test]
    fn test_entity_snapshot_insert_remove() {
        let mut snapshot = EntitySnapshot::new();

        snapshot.insert("Test".to_string(), json!({"value": 1}));
        assert_eq!(snapshot.component_count(), 1);

        let old = snapshot.insert("Test".to_string(), json!({"value": 2}));
        assert_eq!(old.unwrap()["value"], 1);
        assert_eq!(snapshot.get("Test").unwrap()["value"], 2);

        let removed = snapshot.remove("Test");
        assert!(removed.is_some());
        assert_eq!(snapshot.component_count(), 0);
    }

    #[test]
    fn test_entity_snapshot_iter() {
        let snapshot = EntitySnapshot::new()
            .with_component("A".to_string(), json!(1))
            .with_component("B".to_string(), json!(2));

        let items: Vec<_> = snapshot.iter().collect();
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn test_checkpoint_metadata_helpers() {
        let checkpoint = CheckpointBuilder::new(Uuid::new_v4())
            .reason(CheckpointReason::Initial)
            .transaction(42)
            .previous_checkpoint(CheckpointId::new(1))
            .build(CheckpointId::new(2));

        assert!(checkpoint.metadata.is_initial());
        assert!(checkpoint.metadata.has_transaction());
        assert!(checkpoint.metadata.has_previous());

        let checkpoint2 = CheckpointBuilder::new(Uuid::new_v4())
            .reason(CheckpointReason::Modification)
            .build(CheckpointId::new(1));

        assert!(!checkpoint2.metadata.is_initial());
        assert!(!checkpoint2.metadata.has_transaction());
        assert!(!checkpoint2.metadata.has_previous());
    }

    #[test]
    fn test_checkpoint_reason_default() {
        assert_eq!(CheckpointReason::default(), CheckpointReason::Modification);
    }

    #[test]
    fn test_relationship_direction_equality() {
        assert_eq!(RelationshipDirection::Parent, RelationshipDirection::Parent);
        assert_ne!(RelationshipDirection::Parent, RelationshipDirection::Child);
    }

    #[test]
    fn test_compact_checkpoint_roundtrip() {
        let entity_id = Uuid::new_v4();
        let target = Uuid::new_v4();

        let checkpoint = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", json!({"x": 10, "y": 20}))
            .relationship("parent", target, RelationshipDirection::Parent)
            .transaction(42)
            .reason(CheckpointReason::Initial)
            .previous_checkpoint(CheckpointId::new(1))
            .build(CheckpointId::new(2));

        let compact = CompactCheckpoint::from(&checkpoint);
        let restored = compact.to_checkpoint().unwrap();

        assert_eq!(restored.id, checkpoint.id);
        assert_eq!(restored.entity_id, checkpoint.entity_id);
        assert_eq!(restored.timestamp, checkpoint.timestamp);
        assert_eq!(
            restored.state_snapshot.component_count(),
            checkpoint.state_snapshot.component_count()
        );
        assert_eq!(
            restored.state_snapshot.relationship_count(),
            checkpoint.state_snapshot.relationship_count()
        );
        assert_eq!(restored.metadata.reason, checkpoint.metadata.reason);
        assert_eq!(
            restored.metadata.transaction_id,
            checkpoint.metadata.transaction_id
        );
        assert_eq!(
            restored.metadata.previous_checkpoint,
            checkpoint.metadata.previous_checkpoint
        );
    }

    #[test]
    fn test_compact_checkpoint_serialization() {
        let checkpoint = CheckpointBuilder::new(Uuid::new_v4())
            .component("Test", json!({"value": 42}))
            .build(CheckpointId::new(1));

        let compact = CompactCheckpoint::from(&checkpoint);
        let bytes = compact.to_bytes().unwrap();
        let restored = CompactCheckpoint::from_bytes(&bytes).unwrap();

        assert_eq!(restored.id, compact.id);
        assert_eq!(restored.entity_id, compact.entity_id);
        assert_eq!(restored.timestamp_ms, compact.timestamp_ms);
    }

    #[test]
    fn test_checkpoint_size_estimation() {
        let snapshot = EntitySnapshot::new()
            .with_component("Small".to_string(), json!({"a": 1}))
            .with_component("Large".to_string(), json!({"data": "x".repeat(1000)}));

        let checkpoint = Checkpoint::new(
            CheckpointId::new(1),
            Uuid::new_v4(),
            Timestamp::now(),
            snapshot,
        );

        assert!(checkpoint.metadata.size_bytes > 1000);
    }

    #[test]
    fn test_checkpoint_json_pretty() {
        let checkpoint = CheckpointBuilder::new(Uuid::new_v4())
            .component("Test", json!({"value": 42}))
            .build(CheckpointId::new(1));

        let pretty = checkpoint.to_json_pretty().unwrap();
        assert!(pretty.contains('\n'));
        assert!(pretty.contains("  "));
    }

    #[test]
    fn test_checkpoint_with_methods() {
        let checkpoint = Checkpoint::new(
            CheckpointId::new(1),
            Uuid::new_v4(),
            Timestamp::now(),
            EntitySnapshot::new(),
        )
        .with_transaction(100)
        .with_reason(CheckpointReason::Manual)
        .with_previous(CheckpointId::new(0));

        assert_eq!(checkpoint.metadata.transaction_id, Some(100));
        assert_eq!(checkpoint.metadata.reason, CheckpointReason::Manual);
        assert_eq!(
            checkpoint.metadata.previous_checkpoint,
            Some(CheckpointId::new(0))
        );
    }

    #[test]
    fn test_entity_snapshot_default() {
        let snapshot = EntitySnapshot::default();
        assert!(snapshot.is_empty());
    }

    #[test]
    fn test_checkpoint_reason_serialization() {
        let reasons = vec![
            CheckpointReason::Initial,
            CheckpointReason::Modification,
            CheckpointReason::Scheduled,
            CheckpointReason::Manual,
            CheckpointReason::Migration,
        ];

        for reason in reasons {
            let json = serde_json::to_string(&reason).unwrap();
            let restored: CheckpointReason = serde_json::from_str(&json).unwrap();
            assert_eq!(restored, reason);
        }
    }

    #[test]
    fn test_relationship_snapshot_serialization() {
        let rel = RelationshipSnapshot {
            relationship_type: "owns".to_string(),
            target_entity: Uuid::new_v4(),
            direction: RelationshipDirection::Parent,
        };

        let json = serde_json::to_string(&rel).unwrap();
        let restored: RelationshipSnapshot = serde_json::from_str(&json).unwrap();

        assert_eq!(restored.relationship_type, rel.relationship_type);
        assert_eq!(restored.target_entity, rel.target_entity);
        assert_eq!(restored.direction, rel.direction);
    }
}
