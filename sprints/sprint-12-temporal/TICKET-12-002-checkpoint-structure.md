# TICKET-12-002: Checkpoint Structure

## Metadata
- **Sprint:** 12
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-12-001
- **Blocks:** TICKET-12-003, TICKET-12-004, TICKET-12-006

## Description
Define the `Checkpoint` struct that represents a snapshot of an entity's complete state at a specific point in time. Checkpoints capture the entity ID, timestamp, and full component state, serving as restoration points for temporal queries.

## Acceptance Criteria
- [ ] Checkpoint struct with id, entity_id, timestamp, and state_snapshot
- [ ] Efficient serialization for storage
- [ ] Component-level granularity in state snapshots
- [ ] Metadata support (creation reason, transaction ID)
- [ ] Comparison and ordering by timestamp

## Technical Details

### Checkpoint Structure
```rust
// ecsdb-temporal/src/checkpoint.rs

use crate::error::{CheckpointId, TemporalError, TemporalResult};
use crate::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    pub id: CheckpointId,
    pub entity_id: Uuid,
    pub timestamp: Timestamp,
    pub state_snapshot: EntitySnapshot,
    pub metadata: CheckpointMetadata,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntitySnapshot {
    pub components: BTreeMap<String, JsonValue>,
    pub relationships: Vec<RelationshipSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipSnapshot {
    pub relationship_type: String,
    pub target_entity: Uuid,
    pub direction: RelationshipDirection,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum RelationshipDirection {
    Parent,
    Child,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointMetadata {
    pub created_at: Timestamp,
    pub transaction_id: Option<u64>,
    pub reason: CheckpointReason,
    pub previous_checkpoint: Option<CheckpointId>,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum CheckpointReason {
    Initial,
    Modification,
    Scheduled,
    Manual,
    Migration,
}

impl Checkpoint {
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

    pub fn with_transaction(mut self, txn_id: u64) -> Self {
        self.metadata.transaction_id = Some(txn_id);
        self
    }

    pub fn with_reason(mut self, reason: CheckpointReason) -> Self {
        self.metadata.reason = reason;
        self
    }

    pub fn with_previous(mut self, prev: CheckpointId) -> Self {
        self.metadata.previous_checkpoint = Some(prev);
        self
    }

    pub fn get_component(&self, component_type: &str) -> Option<&JsonValue> {
        self.state_snapshot.components.get(component_type)
    }

    pub fn has_component(&self, component_type: &str) -> bool {
        self.state_snapshot.components.contains_key(component_type)
    }

    pub fn component_types(&self) -> impl Iterator<Item = &str> {
        self.state_snapshot.components.keys().map(|s| s.as_str())
    }

    fn estimate_size(snapshot: &EntitySnapshot) -> u64 {
        let components_size: usize = snapshot
            .components
            .iter()
            .map(|(k, v)| k.len() + v.to_string().len())
            .sum();

        let relationships_size = snapshot.relationships.len() * 64;

        (components_size + relationships_size) as u64
    }

    pub fn is_before(&self, other: &Checkpoint) -> bool {
        self.timestamp.is_before(other.timestamp)
    }

    pub fn is_after(&self, other: &Checkpoint) -> bool {
        self.timestamp.is_after(other.timestamp)
    }
}

impl EntitySnapshot {
    pub fn new() -> Self {
        Self {
            components: BTreeMap::new(),
            relationships: Vec::new(),
        }
    }

    pub fn with_component(mut self, component_type: String, value: JsonValue) -> Self {
        self.components.insert(component_type, value);
        self
    }

    pub fn with_relationship(mut self, rel: RelationshipSnapshot) -> Self {
        self.relationships.push(rel);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.components.is_empty() && self.relationships.is_empty()
    }

    pub fn component_count(&self) -> usize {
        self.components.len()
    }
}

impl Default for EntitySnapshot {
    fn default() -> Self {
        Self::new()
    }
}

impl CheckpointMetadata {
    pub fn is_initial(&self) -> bool {
        self.reason == CheckpointReason::Initial
    }
}
```

### Checkpoint Builder
```rust
// ecsdb-temporal/src/checkpoint.rs (continued)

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

    pub fn timestamp(mut self, ts: Timestamp) -> Self {
        self.timestamp = ts;
        self
    }

    pub fn component(mut self, name: impl Into<String>, value: JsonValue) -> Self {
        self.components.insert(name.into(), value);
        self
    }

    pub fn components(mut self, components: BTreeMap<String, JsonValue>) -> Self {
        self.components = components;
        self
    }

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

    pub fn transaction(mut self, txn_id: u64) -> Self {
        self.transaction_id = Some(txn_id);
        self
    }

    pub fn reason(mut self, reason: CheckpointReason) -> Self {
        self.reason = reason;
        self
    }

    pub fn previous_checkpoint(mut self, prev: CheckpointId) -> Self {
        self.previous = Some(prev);
        self
    }

    pub fn build(self, id: CheckpointId) -> Checkpoint {
        let snapshot = EntitySnapshot {
            components: self.components,
            relationships: self.relationships,
        };

        let mut checkpoint = Checkpoint::new(id, self.entity_id, self.timestamp, snapshot)
            .with_reason(self.reason);

        if let Some(txn_id) = self.transaction_id {
            checkpoint = checkpoint.with_transaction(txn_id);
        }

        if let Some(prev) = self.previous {
            checkpoint = checkpoint.with_previous(prev);
        }

        checkpoint
    }
}
```

### Serialization
```rust
// ecsdb-temporal/src/checkpoint.rs (continued)

impl Checkpoint {
    pub fn to_bytes(&self) -> TemporalResult<Vec<u8>> {
        bincode::serialize(self)
            .map_err(|e| TemporalError::SerializationError(e.to_string()))
    }

    pub fn from_bytes(bytes: &[u8]) -> TemporalResult<Self> {
        bincode::deserialize(bytes)
            .map_err(|e| TemporalError::SerializationError(e.to_string()))
    }

    pub fn to_json(&self) -> TemporalResult<String> {
        serde_json::to_string(self)
            .map_err(|e| TemporalError::SerializationError(e.to_string()))
    }

    pub fn from_json(json: &str) -> TemporalResult<Self> {
        serde_json::from_str(json)
            .map_err(|e| TemporalError::SerializationError(e.to_string()))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactCheckpoint {
    pub id: u64,
    pub entity_id: [u8; 16],
    pub timestamp_ms: i64,
    pub components_json: String,
}

impl From<&Checkpoint> for CompactCheckpoint {
    fn from(cp: &Checkpoint) -> Self {
        Self {
            id: cp.id.0,
            entity_id: *cp.entity_id.as_bytes(),
            timestamp_ms: cp.timestamp.as_millis(),
            components_json: serde_json::to_string(&cp.state_snapshot.components)
                .unwrap_or_default(),
        }
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-temporal/src/checkpoint.rs` | Create | Checkpoint struct and builder |
| `ecsdb-temporal/src/lib.rs` | Modify | Add checkpoint module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_checkpoint_creation() {
        let entity_id = Uuid::new_v4();
        let checkpoint = CheckpointBuilder::new(entity_id)
            .component("Position", serde_json::json!({"x": 10, "y": 20}))
            .component("Health", serde_json::json!({"current": 100, "max": 100}))
            .reason(CheckpointReason::Initial)
            .build(CheckpointId::new(1));

        assert_eq!(checkpoint.entity_id, entity_id);
        assert!(checkpoint.has_component("Position"));
        assert!(checkpoint.has_component("Health"));
        assert!(!checkpoint.has_component("Unknown"));
        assert_eq!(checkpoint.state_snapshot.component_count(), 2);
    }

    #[test]
    fn test_checkpoint_serialization() {
        let entity_id = Uuid::new_v4();
        let checkpoint = CheckpointBuilder::new(entity_id)
            .component("Test", serde_json::json!({"value": 42}))
            .build(CheckpointId::new(1));

        let bytes = checkpoint.to_bytes().unwrap();
        let restored = Checkpoint::from_bytes(&bytes).unwrap();

        assert_eq!(restored.entity_id, entity_id);
        assert_eq!(restored.id.0, 1);
        assert!(restored.has_component("Test"));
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
    }

    #[test]
    fn test_entity_snapshot_builder() {
        let target = Uuid::new_v4();
        let snapshot = EntitySnapshot::new()
            .with_component("Position".to_string(), serde_json::json!({"x": 0}))
            .with_relationship(RelationshipSnapshot {
                relationship_type: "parent".to_string(),
                target_entity: target,
                direction: RelationshipDirection::Parent,
            });

        assert_eq!(snapshot.component_count(), 1);
        assert_eq!(snapshot.relationships.len(), 1);
    }
}
```

## Performance Considerations
- BTreeMap for components enables efficient iteration and lookup
- Bincode serialization is compact and fast
- Size estimation helps with storage planning
- Optional previous_checkpoint enables delta chain traversal

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Serialization round-trip verified
- [ ] Documentation added for public types
