//! Checkpoint creation logic.
//!
//! This module provides the `CheckpointCreator` which is responsible for
//! creating checkpoints based on trigger configuration and entity state.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde_json::Value as JsonValue;
use uuid::Uuid;

use super::{
    Checkpoint, CheckpointBuilder, CheckpointInfo, CheckpointReason, CheckpointTriggerConfig,
    EntityChangeTracker, EntitySnapshot, PendingChange, RelationshipDirection,
    RelationshipSnapshot,
};
use crate::error::{CheckpointId, TemporalError, TemporalResult};
use crate::storage::CheckpointStorageTrait;
use crate::Timestamp;

/// Trait for retrieving entity state for checkpoint creation.
///
/// This trait abstracts the entity storage layer, allowing the checkpoint
/// creator to retrieve the current state of entities without depending
/// on a specific storage implementation.
pub trait EntityStateProvider: Send + Sync {
    /// Get all component data for an entity.
    ///
    /// Returns a map of component type names to their JSON values.
    fn get_components(&self, entity_id: Uuid) -> TemporalResult<Vec<(String, JsonValue)>>;

    /// Get all relationships for an entity.
    ///
    /// Returns a list of (relationship_type, target_entity, direction) tuples.
    fn get_relationships(
        &self,
        entity_id: Uuid,
    ) -> TemporalResult<Vec<(String, Uuid, RelationshipDirection)>>;

    /// Check if an entity exists.
    fn entity_exists(&self, entity_id: Uuid) -> TemporalResult<bool>;
}

/// Creates checkpoints for entities based on trigger configuration.
///
/// The `CheckpointCreator` integrates with:
/// - `EntityStateProvider` to retrieve current entity state
/// - `CheckpointStorageTrait` to persist checkpoints
/// - `EntityChangeTracker` to track changes and checkpoint history
/// - `CheckpointTriggerConfig` to determine when checkpoints should be created
pub struct CheckpointCreator<S: CheckpointStorageTrait, P: EntityStateProvider> {
    /// Storage backend for persisting checkpoints.
    storage: Arc<S>,
    /// Provider for retrieving entity state.
    state_provider: Arc<P>,
    /// Change tracker for pending modifications.
    tracker: EntityChangeTracker,
    /// Configuration for checkpoint triggers.
    config: CheckpointTriggerConfig,
    /// Counter for generating checkpoint IDs.
    next_checkpoint_id: AtomicU64,
    /// Statistics about checkpoint creation.
    stats: CheckpointCreatorStats,
}

impl<S: CheckpointStorageTrait, P: EntityStateProvider> CheckpointCreator<S, P> {
    /// Create a new checkpoint creator.
    pub fn new(storage: Arc<S>, state_provider: Arc<P>, config: CheckpointTriggerConfig) -> Self {
        Self {
            storage,
            state_provider,
            tracker: EntityChangeTracker::new(),
            config,
            next_checkpoint_id: AtomicU64::new(1),
            stats: CheckpointCreatorStats::default(),
        }
    }

    /// Create a checkpoint creator with a custom starting checkpoint ID.
    pub fn with_starting_id(
        storage: Arc<S>,
        state_provider: Arc<P>,
        config: CheckpointTriggerConfig,
        starting_id: u64,
    ) -> Self {
        Self {
            storage,
            state_provider,
            tracker: EntityChangeTracker::new(),
            config,
            next_checkpoint_id: AtomicU64::new(starting_id),
            stats: CheckpointCreatorStats::default(),
        }
    }

    /// Get the trigger configuration.
    pub fn config(&self) -> &CheckpointTriggerConfig {
        &self.config
    }

    /// Get statistics about checkpoint creation.
    pub fn stats(&self) -> &CheckpointCreatorStats {
        &self.stats
    }

    /// Get the change tracker.
    pub fn tracker(&self) -> &EntityChangeTracker {
        &self.tracker
    }

    /// Get a mutable reference to the change tracker.
    pub fn tracker_mut(&mut self) -> &mut EntityChangeTracker {
        &mut self.tracker
    }

    /// Generate a new checkpoint ID.
    fn next_id(&self) -> CheckpointId {
        CheckpointId::new(self.next_checkpoint_id.fetch_add(1, Ordering::SeqCst))
    }

    /// Record a change to an entity.
    ///
    /// This notifies the creator that an entity was modified, which may
    /// trigger a checkpoint based on the configuration.
    pub fn record_change(&mut self, entity_id: Uuid, component_type: String, timestamp: Timestamp) {
        self.tracker.record_change(entity_id, component_type, timestamp);
    }

    /// Record that an entity was created.
    pub fn record_creation(&mut self, entity_id: Uuid, timestamp: Timestamp) {
        self.tracker.record_creation(entity_id, timestamp);
    }

    /// Record that an entity was deleted.
    pub fn record_deletion(&mut self, entity_id: Uuid, timestamp: Timestamp) {
        self.tracker.record_deletion(entity_id, timestamp);
    }

    /// Check if a checkpoint should be created for an entity.
    pub fn should_create_checkpoint(&self, entity_id: Uuid) -> bool {
        let pending = match self.tracker.get_pending(entity_id) {
            Some(p) if p.change_count > 0 => p,
            _ => return false,
        };

        // Check for creation/deletion special cases
        if pending.is_creation && self.config.checkpoint_on_create {
            return true;
        }
        if pending.is_deletion && self.config.checkpoint_on_delete {
            return true;
        }

        // Calculate time since last checkpoint
        let elapsed = self
            .tracker
            .time_since_checkpoint(entity_id, Timestamp::now())
            .unwrap_or(std::time::Duration::MAX);

        let changes = self.tracker.changes_since_checkpoint(entity_id);
        let delta_chain = self.tracker.delta_chain_length(entity_id);

        self.config.should_checkpoint(elapsed, changes, delta_chain)
    }

    /// Create a checkpoint for an entity.
    ///
    /// This creates a checkpoint capturing the current state of the entity
    /// and stores it in the checkpoint storage.
    pub fn create_checkpoint(
        &mut self,
        entity_id: Uuid,
        reason: CheckpointReason,
    ) -> TemporalResult<Checkpoint> {
        self.create_checkpoint_at(entity_id, reason, Timestamp::now(), None)
    }

    /// Create a checkpoint for an entity at a specific timestamp.
    pub fn create_checkpoint_at(
        &mut self,
        entity_id: Uuid,
        reason: CheckpointReason,
        timestamp: Timestamp,
        transaction_id: Option<u64>,
    ) -> TemporalResult<Checkpoint> {
        // Verify entity exists
        if !self.state_provider.entity_exists(entity_id)? {
            return Err(TemporalError::EntityNotFound(entity_id));
        }

        // Get entity state
        let components = self.state_provider.get_components(entity_id)?;
        let relationships = self.state_provider.get_relationships(entity_id)?;

        // Build snapshot
        let mut snapshot = EntitySnapshot::new();
        for (name, value) in components {
            snapshot.insert(name, value);
        }
        for (rel_type, target, direction) in relationships {
            snapshot = snapshot.with_relationship(RelationshipSnapshot {
                relationship_type: rel_type,
                target_entity: target,
                direction,
            });
        }

        // Get previous checkpoint ID
        let previous_id = self.tracker.last_checkpoint_id(entity_id);

        // Generate new checkpoint ID
        let checkpoint_id = self.next_id();

        // Build checkpoint
        let mut builder = CheckpointBuilder::new(entity_id)
            .timestamp(timestamp)
            .reason(reason);

        // Set components
        builder = builder.components(snapshot.components.clone());

        // Add relationships
        for rel in &snapshot.relationships {
            builder = builder.relationship(
                rel.relationship_type.clone(),
                rel.target_entity,
                rel.direction,
            );
        }

        if let Some(txn_id) = transaction_id {
            builder = builder.transaction(txn_id);
        }

        if let Some(prev_id) = previous_id {
            builder = builder.previous_checkpoint(prev_id);
        }

        let checkpoint = builder.build(checkpoint_id);

        // Store checkpoint
        self.storage.store_checkpoint(&checkpoint)?;

        // Update tracker
        self.tracker
            .record_checkpoint(entity_id, checkpoint_id, timestamp);
        self.tracker.reset_delta_chain(entity_id);

        // Update stats
        self.stats.checkpoints_created += 1;
        self.stats.bytes_stored += checkpoint.metadata.size_bytes;

        Ok(checkpoint)
    }

    /// Create checkpoints for all entities with pending changes that meet trigger criteria.
    ///
    /// Returns the list of created checkpoints.
    pub fn flush_pending(&mut self) -> TemporalResult<Vec<Checkpoint>> {
        let entity_ids: Vec<Uuid> = self.tracker.pending_entity_ids().collect();
        let mut checkpoints = Vec::new();

        for entity_id in entity_ids {
            if self.should_create_checkpoint(entity_id) {
                let pending = self.tracker.get_pending(entity_id).cloned();
                let reason = Self::reason_from_pending(pending.as_ref());

                match self.create_checkpoint(entity_id, reason) {
                    Ok(cp) => checkpoints.push(cp),
                    Err(TemporalError::EntityNotFound(_)) => {
                        // Entity was deleted, clear pending
                        self.tracker.clear_pending(entity_id);
                    }
                    Err(e) => return Err(e),
                }
            }
        }

        Ok(checkpoints)
    }

    /// Force a checkpoint for an entity regardless of trigger configuration.
    pub fn force_checkpoint(&mut self, entity_id: Uuid) -> TemporalResult<Checkpoint> {
        self.create_checkpoint(entity_id, CheckpointReason::Manual)
    }

    /// Determine the appropriate checkpoint reason from pending changes.
    fn reason_from_pending(pending: Option<&PendingChange>) -> CheckpointReason {
        match pending {
            Some(p) if p.is_creation => CheckpointReason::Initial,
            _ => CheckpointReason::Modification,
        }
    }

    /// Get checkpoint info for an entity.
    pub fn get_checkpoint_info(&self, entity_id: Uuid) -> Option<&CheckpointInfo> {
        self.tracker.get_checkpoint_info(entity_id)
    }
}

/// Statistics about checkpoint creation.
#[derive(Debug, Default, Clone)]
pub struct CheckpointCreatorStats {
    /// Total number of checkpoints created.
    pub checkpoints_created: u64,
    /// Total bytes stored across all checkpoints.
    pub bytes_stored: u64,
    /// Number of checkpoint creation failures.
    pub failures: u64,
}

impl CheckpointCreatorStats {
    /// Reset all statistics to zero.
    pub fn reset(&mut self) {
        self.checkpoints_created = 0;
        self.bytes_stored = 0;
        self.failures = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::InMemoryCheckpointStorage;
    use std::collections::HashMap;
    use std::sync::RwLock;

    /// Mock entity state provider for testing.
    struct MockStateProvider {
        entities: RwLock<HashMap<Uuid, MockEntity>>,
    }

    struct MockEntity {
        components: Vec<(String, JsonValue)>,
        relationships: Vec<(String, Uuid, RelationshipDirection)>,
    }

    impl MockStateProvider {
        fn new() -> Self {
            Self {
                entities: RwLock::new(HashMap::new()),
            }
        }

        fn add_entity(&self, entity_id: Uuid) {
            self.entities.write().unwrap().insert(
                entity_id,
                MockEntity {
                    components: Vec::new(),
                    relationships: Vec::new(),
                },
            );
        }

        fn add_component(&self, entity_id: Uuid, name: &str, value: JsonValue) {
            if let Some(entity) = self.entities.write().unwrap().get_mut(&entity_id) {
                entity.components.push((name.to_string(), value));
            }
        }
    }

    impl EntityStateProvider for MockStateProvider {
        fn get_components(&self, entity_id: Uuid) -> TemporalResult<Vec<(String, JsonValue)>> {
            let entities = self.entities.read().unwrap();
            entities
                .get(&entity_id)
                .map(|e| e.components.clone())
                .ok_or(TemporalError::EntityNotFound(entity_id))
        }

        fn get_relationships(
            &self,
            entity_id: Uuid,
        ) -> TemporalResult<Vec<(String, Uuid, RelationshipDirection)>> {
            let entities = self.entities.read().unwrap();
            entities
                .get(&entity_id)
                .map(|e| e.relationships.clone())
                .ok_or(TemporalError::EntityNotFound(entity_id))
        }

        fn entity_exists(&self, entity_id: Uuid) -> TemporalResult<bool> {
            Ok(self.entities.read().unwrap().contains_key(&entity_id))
        }
    }

    #[test]
    fn test_create_checkpoint() {
        let storage = Arc::new(InMemoryCheckpointStorage::new());
        let provider = Arc::new(MockStateProvider::new());
        let config = CheckpointTriggerConfig::on_every_change();

        let entity_id = Uuid::new_v4();
        provider.add_entity(entity_id);
        provider.add_component(entity_id, "Position", serde_json::json!({"x": 10, "y": 20}));

        let mut creator = CheckpointCreator::new(storage.clone(), provider, config);
        let checkpoint = creator
            .create_checkpoint(entity_id, CheckpointReason::Initial)
            .unwrap();

        assert_eq!(checkpoint.entity_id, entity_id);
        assert!(checkpoint.has_component("Position"));
        assert_eq!(checkpoint.metadata.reason, CheckpointReason::Initial);
        assert_eq!(creator.stats().checkpoints_created, 1);
    }

    #[test]
    fn test_create_checkpoint_nonexistent_entity() {
        let storage = Arc::new(InMemoryCheckpointStorage::new());
        let provider = Arc::new(MockStateProvider::new());
        let config = CheckpointTriggerConfig::on_every_change();

        let mut creator = CheckpointCreator::new(storage, provider, config);
        let result = creator.create_checkpoint(Uuid::new_v4(), CheckpointReason::Initial);

        assert!(matches!(result, Err(TemporalError::EntityNotFound(_))));
    }

    #[test]
    fn test_record_and_flush() {
        let storage = Arc::new(InMemoryCheckpointStorage::new());
        let provider = Arc::new(MockStateProvider::new());
        let config = CheckpointTriggerConfig::on_every_change();

        let entity_id = Uuid::new_v4();
        provider.add_entity(entity_id);
        provider.add_component(entity_id, "Health", serde_json::json!({"value": 100}));

        let mut creator = CheckpointCreator::new(storage.clone(), provider, config);

        // Record changes
        creator.record_change(entity_id, "Health".to_string(), Timestamp::now());
        assert!(creator.tracker().has_pending_changes(entity_id));

        // Flush pending
        let checkpoints = creator.flush_pending().unwrap();
        assert_eq!(checkpoints.len(), 1);
        assert!(!creator.tracker().has_pending_changes(entity_id));
    }

    #[test]
    fn test_creation_checkpoint() {
        let storage = Arc::new(InMemoryCheckpointStorage::new());
        let provider = Arc::new(MockStateProvider::new());
        let config = CheckpointTriggerConfig::on_every_change();

        let entity_id = Uuid::new_v4();
        provider.add_entity(entity_id);

        let mut creator = CheckpointCreator::new(storage.clone(), provider, config);

        creator.record_creation(entity_id, Timestamp::now());
        assert!(creator.should_create_checkpoint(entity_id));

        let checkpoints = creator.flush_pending().unwrap();
        assert_eq!(checkpoints.len(), 1);
        assert_eq!(checkpoints[0].metadata.reason, CheckpointReason::Initial);
    }

    #[test]
    fn test_force_checkpoint() {
        let storage = Arc::new(InMemoryCheckpointStorage::new());
        let provider = Arc::new(MockStateProvider::new());
        let config = CheckpointTriggerConfig::change_count(100); // High threshold

        let entity_id = Uuid::new_v4();
        provider.add_entity(entity_id);

        let mut creator = CheckpointCreator::new(storage.clone(), provider, config);

        // Record one change - not enough to trigger
        creator.record_change(entity_id, "Test".to_string(), Timestamp::now());
        assert!(!creator.should_create_checkpoint(entity_id));

        // Force checkpoint anyway
        let checkpoint = creator.force_checkpoint(entity_id).unwrap();
        assert_eq!(checkpoint.metadata.reason, CheckpointReason::Manual);
    }

    #[test]
    fn test_checkpoint_with_transaction() {
        let storage = Arc::new(InMemoryCheckpointStorage::new());
        let provider = Arc::new(MockStateProvider::new());
        let config = CheckpointTriggerConfig::on_every_change();

        let entity_id = Uuid::new_v4();
        provider.add_entity(entity_id);

        let mut creator = CheckpointCreator::new(storage.clone(), provider, config);
        let checkpoint = creator
            .create_checkpoint_at(
                entity_id,
                CheckpointReason::Modification,
                Timestamp::from_millis(1000),
                Some(42),
            )
            .unwrap();

        assert_eq!(checkpoint.metadata.transaction_id, Some(42));
        assert_eq!(checkpoint.timestamp, Timestamp::from_millis(1000));
    }

    #[test]
    fn test_checkpoint_chaining() {
        let storage = Arc::new(InMemoryCheckpointStorage::new());
        let provider = Arc::new(MockStateProvider::new());
        let config = CheckpointTriggerConfig::on_every_change();

        let entity_id = Uuid::new_v4();
        provider.add_entity(entity_id);

        let mut creator = CheckpointCreator::new(storage.clone(), provider, config);

        // First checkpoint
        let cp1 = creator
            .create_checkpoint(entity_id, CheckpointReason::Initial)
            .unwrap();
        assert!(cp1.metadata.previous_checkpoint.is_none());

        // Second checkpoint
        let cp2 = creator
            .create_checkpoint(entity_id, CheckpointReason::Modification)
            .unwrap();
        assert_eq!(cp2.metadata.previous_checkpoint, Some(cp1.id));

        // Third checkpoint
        let cp3 = creator
            .create_checkpoint(entity_id, CheckpointReason::Modification)
            .unwrap();
        assert_eq!(cp3.metadata.previous_checkpoint, Some(cp2.id));
    }

    #[test]
    fn test_stats_reset() {
        let mut stats = CheckpointCreatorStats {
            checkpoints_created: 10,
            bytes_stored: 1000,
            failures: 2,
        };

        stats.reset();

        assert_eq!(stats.checkpoints_created, 0);
        assert_eq!(stats.bytes_stored, 0);
        assert_eq!(stats.failures, 0);
    }

    #[test]
    fn test_multiple_entities() {
        let storage = Arc::new(InMemoryCheckpointStorage::new());
        let provider = Arc::new(MockStateProvider::new());
        let config = CheckpointTriggerConfig::on_every_change();

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();
        provider.add_entity(entity1);
        provider.add_entity(entity2);

        let mut creator = CheckpointCreator::new(storage.clone(), provider, config);

        creator.record_change(entity1, "A".to_string(), Timestamp::now());
        creator.record_change(entity2, "B".to_string(), Timestamp::now());

        let checkpoints = creator.flush_pending().unwrap();
        assert_eq!(checkpoints.len(), 2);
        assert_eq!(creator.stats().checkpoints_created, 2);
    }
}
