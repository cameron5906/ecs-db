//! Transaction commit hooks for checkpoint creation.
//!
//! This module provides integration between the transaction system and
//! checkpoint creation, allowing checkpoints to be created atomically
//! as part of transaction commits.

use std::sync::Arc;

use parking_lot::Mutex;
use uuid::Uuid;

use super::{CheckpointCreator, CheckpointReason};
use crate::error::TemporalResult;
use crate::storage::CheckpointStorageTrait;
use crate::Timestamp;

use super::creator::EntityStateProvider;

/// Hook for creating checkpoints during transaction commits.
///
/// This hook integrates with the transaction system to create checkpoints
/// for modified entities when transactions commit. It ensures that:
///
/// 1. Checkpoints are created with the correct transaction ID
/// 2. All modified entities get checkpoints if configured
/// 3. Checkpoint creation is atomic with the transaction
///
/// # Usage
///
/// The hook is designed to be called during transaction commit:
///
/// ```rust,ignore
/// // During transaction commit
/// let hook = TransactionCheckpointHook::new(creator);
/// hook.on_commit(txn_id, modified_entities, timestamp)?;
/// ```
pub struct TransactionCheckpointHook<S: CheckpointStorageTrait, P: EntityStateProvider> {
    /// The checkpoint creator to use for creating checkpoints.
    creator: Arc<Mutex<CheckpointCreator<S, P>>>,
}

impl<S: CheckpointStorageTrait, P: EntityStateProvider> TransactionCheckpointHook<S, P> {
    /// Create a new transaction checkpoint hook.
    pub fn new(creator: Arc<Mutex<CheckpointCreator<S, P>>>) -> Self {
        Self { creator }
    }

    /// Called when a transaction commits.
    ///
    /// Creates checkpoints for all modified entities with the transaction ID.
    pub fn on_commit(
        &self,
        transaction_id: u64,
        modified_entities: &[EntityModification],
        timestamp: Timestamp,
    ) -> TemporalResult<Vec<Uuid>> {
        let mut creator = self.creator.lock();
        let mut checkpointed = Vec::new();

        for modification in modified_entities {
            // Determine checkpoint reason based on modification type
            let reason = match modification.modification_type {
                ModificationType::Created => CheckpointReason::Initial,
                ModificationType::Updated => CheckpointReason::Modification,
                ModificationType::Deleted => {
                    // For deletions, we may still want to record the final state
                    // before deletion, depending on configuration
                    if creator.config().checkpoint_on_delete {
                        CheckpointReason::Modification
                    } else {
                        continue;
                    }
                }
            };

            // Create checkpoint with transaction ID
            match creator.create_checkpoint_at(
                modification.entity_id,
                reason,
                timestamp,
                Some(transaction_id),
            ) {
                Ok(_) => checkpointed.push(modification.entity_id),
                Err(crate::error::TemporalError::EntityNotFound(_)) => {
                    // Entity was deleted, skip
                    continue;
                }
                Err(e) => return Err(e),
            }
        }

        Ok(checkpointed)
    }

    /// Called when a transaction is rolled back.
    ///
    /// Clears any pending changes for the modified entities without
    /// creating checkpoints.
    pub fn on_rollback(&self, modified_entities: &[EntityModification]) {
        let mut creator = self.creator.lock();
        for modification in modified_entities {
            creator.tracker_mut().clear_pending(modification.entity_id);
        }
    }

    /// Record entity modifications during a transaction.
    ///
    /// This should be called as entities are modified within the transaction
    /// to track which entities need checkpoints on commit.
    pub fn record_modification(
        &self,
        entity_id: Uuid,
        modification_type: ModificationType,
        component: Option<String>,
        timestamp: Timestamp,
    ) {
        let mut creator = self.creator.lock();

        match modification_type {
            ModificationType::Created => {
                creator.record_creation(entity_id, timestamp);
            }
            ModificationType::Updated => {
                if let Some(component) = component {
                    creator.record_change(entity_id, component, timestamp);
                }
            }
            ModificationType::Deleted => {
                creator.record_deletion(entity_id, timestamp);
            }
        }
    }
}

/// Represents a modification to an entity within a transaction.
#[derive(Debug, Clone)]
pub struct EntityModification {
    /// The entity that was modified.
    pub entity_id: Uuid,
    /// Type of modification.
    pub modification_type: ModificationType,
    /// Components that were modified (for updates).
    pub modified_components: Vec<String>,
}

impl EntityModification {
    /// Create a new entity modification record.
    pub fn new(entity_id: Uuid, modification_type: ModificationType) -> Self {
        Self {
            entity_id,
            modification_type,
            modified_components: Vec::new(),
        }
    }

    /// Create a modification for entity creation.
    pub fn created(entity_id: Uuid) -> Self {
        Self::new(entity_id, ModificationType::Created)
    }

    /// Create a modification for entity update.
    pub fn updated(entity_id: Uuid) -> Self {
        Self::new(entity_id, ModificationType::Updated)
    }

    /// Create a modification for entity deletion.
    pub fn deleted(entity_id: Uuid) -> Self {
        Self::new(entity_id, ModificationType::Deleted)
    }

    /// Add a modified component.
    pub fn with_component(mut self, component: String) -> Self {
        self.modified_components.push(component);
        self
    }
}

/// Type of modification made to an entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModificationType {
    /// Entity was created.
    Created,
    /// Entity was updated (components modified).
    Updated,
    /// Entity was deleted.
    Deleted,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::CheckpointTriggerConfig;
    use crate::storage::InMemoryCheckpointStorage;
    use serde_json::Value as JsonValue;
    use std::collections::HashMap;
    use std::sync::RwLock;

    use super::super::RelationshipDirection;

    struct MockStateProvider {
        entities: RwLock<HashMap<Uuid, Vec<(String, JsonValue)>>>,
    }

    impl MockStateProvider {
        fn new() -> Self {
            Self {
                entities: RwLock::new(HashMap::new()),
            }
        }

        fn add_entity(&self, entity_id: Uuid) {
            self.entities
                .write()
                .unwrap()
                .insert(entity_id, Vec::new());
        }
    }

    impl EntityStateProvider for MockStateProvider {
        fn get_components(&self, entity_id: Uuid) -> TemporalResult<Vec<(String, JsonValue)>> {
            self.entities
                .read()
                .unwrap()
                .get(&entity_id)
                .cloned()
                .ok_or(crate::error::TemporalError::EntityNotFound(entity_id))
        }

        fn get_relationships(
            &self,
            _entity_id: Uuid,
        ) -> TemporalResult<Vec<(String, Uuid, RelationshipDirection)>> {
            Ok(Vec::new())
        }

        fn entity_exists(&self, entity_id: Uuid) -> TemporalResult<bool> {
            Ok(self.entities.read().unwrap().contains_key(&entity_id))
        }
    }

    #[test]
    fn test_on_commit_creates_checkpoints() {
        let storage = Arc::new(InMemoryCheckpointStorage::new());
        let provider = Arc::new(MockStateProvider::new());
        let config = CheckpointTriggerConfig::on_every_change();

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();
        provider.add_entity(entity1);
        provider.add_entity(entity2);

        let creator = Arc::new(Mutex::new(CheckpointCreator::new(
            storage.clone(),
            provider,
            config,
        )));

        let hook = TransactionCheckpointHook::new(creator);

        let modifications = vec![
            EntityModification::created(entity1),
            EntityModification::updated(entity2),
        ];

        let checkpointed = hook
            .on_commit(42, &modifications, Timestamp::now())
            .unwrap();

        assert_eq!(checkpointed.len(), 2);
        assert!(checkpointed.contains(&entity1));
        assert!(checkpointed.contains(&entity2));

        // Verify checkpoints were stored
        let cp1 = storage.latest_checkpoint(entity1).unwrap().unwrap();
        assert_eq!(cp1.metadata.transaction_id, Some(42));

        let cp2 = storage.latest_checkpoint(entity2).unwrap().unwrap();
        assert_eq!(cp2.metadata.transaction_id, Some(42));
    }

    #[test]
    fn test_on_commit_skips_deleted_without_config() {
        let storage = Arc::new(InMemoryCheckpointStorage::new());
        let provider = Arc::new(MockStateProvider::new());
        let config = CheckpointTriggerConfig::on_every_change().with_checkpoint_on_delete(false);

        let entity = Uuid::new_v4();
        provider.add_entity(entity);

        let creator = Arc::new(Mutex::new(CheckpointCreator::new(
            storage.clone(),
            provider,
            config,
        )));

        let hook = TransactionCheckpointHook::new(creator);

        let modifications = vec![EntityModification::deleted(entity)];

        let checkpointed = hook
            .on_commit(42, &modifications, Timestamp::now())
            .unwrap();

        assert!(checkpointed.is_empty());
    }

    #[test]
    fn test_on_rollback_clears_pending() {
        let storage = Arc::new(InMemoryCheckpointStorage::new());
        let provider = Arc::new(MockStateProvider::new());
        let config = CheckpointTriggerConfig::on_every_change();

        let entity = Uuid::new_v4();
        provider.add_entity(entity);

        let creator = Arc::new(Mutex::new(CheckpointCreator::new(
            storage.clone(),
            provider,
            config,
        )));

        let hook = TransactionCheckpointHook::new(creator.clone());

        // Record some changes
        hook.record_modification(
            entity,
            ModificationType::Updated,
            Some("Position".to_string()),
            Timestamp::now(),
        );

        // Verify pending changes exist
        {
            let c = creator.lock();
            assert!(c.tracker().has_pending_changes(entity));
        }

        // Rollback
        let modifications = vec![EntityModification::updated(entity)];
        hook.on_rollback(&modifications);

        // Verify pending changes cleared
        {
            let c = creator.lock();
            assert!(!c.tracker().has_pending_changes(entity));
        }
    }

    #[test]
    fn test_record_modification() {
        let storage = Arc::new(InMemoryCheckpointStorage::new());
        let provider = Arc::new(MockStateProvider::new());
        let config = CheckpointTriggerConfig::on_every_change();

        let entity = Uuid::new_v4();
        provider.add_entity(entity);

        let creator = Arc::new(Mutex::new(CheckpointCreator::new(
            storage.clone(),
            provider,
            config,
        )));

        let hook = TransactionCheckpointHook::new(creator.clone());

        // Record creation
        hook.record_modification(entity, ModificationType::Created, None, Timestamp::now());

        {
            let c = creator.lock();
            let pending = c.tracker().get_pending(entity).unwrap();
            assert!(pending.is_creation);
        }
    }

    #[test]
    fn test_on_commit_handles_missing_entity() {
        let storage = Arc::new(InMemoryCheckpointStorage::new());
        let provider = Arc::new(MockStateProvider::new());
        let config = CheckpointTriggerConfig::on_every_change();

        let entity = Uuid::new_v4();
        // Don't add entity to provider - simulates deletion

        let creator = Arc::new(Mutex::new(CheckpointCreator::new(
            storage.clone(),
            provider,
            config,
        )));

        let hook = TransactionCheckpointHook::new(creator);

        let modifications = vec![EntityModification::updated(entity)];

        let checkpointed = hook
            .on_commit(42, &modifications, Timestamp::now())
            .unwrap();

        // Should skip the missing entity without error
        assert!(checkpointed.is_empty());
    }

    #[test]
    fn test_entity_modification_builders() {
        let entity = Uuid::new_v4();

        let created = EntityModification::created(entity);
        assert_eq!(created.modification_type, ModificationType::Created);

        let updated = EntityModification::updated(entity).with_component("Position".to_string());
        assert_eq!(updated.modification_type, ModificationType::Updated);
        assert_eq!(updated.modified_components, vec!["Position"]);

        let deleted = EntityModification::deleted(entity);
        assert_eq!(deleted.modification_type, ModificationType::Deleted);
    }

    #[test]
    fn test_modification_type_equality() {
        assert_eq!(ModificationType::Created, ModificationType::Created);
        assert_ne!(ModificationType::Created, ModificationType::Updated);
        assert_ne!(ModificationType::Updated, ModificationType::Deleted);
    }
}
