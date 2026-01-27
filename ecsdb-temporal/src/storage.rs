//! Checkpoint storage layer.
//!
//! This module provides persistent storage for checkpoints and deltas,
//! using the underlying storage engine.
//!
//! This module will be implemented in TICKET-12-003.

use uuid::Uuid;

use crate::checkpoint::Checkpoint;
use crate::error::{CheckpointId, TemporalResult};
use crate::Timestamp;

/// Trait for checkpoint storage implementations.
pub trait CheckpointStorage: Send + Sync {
    /// Store a checkpoint.
    fn store_checkpoint(&self, checkpoint: &Checkpoint) -> TemporalResult<()>;

    /// Load a checkpoint by ID.
    fn load_checkpoint(&self, id: CheckpointId) -> TemporalResult<Option<Checkpoint>>;

    /// Find the checkpoint for an entity at or before a given timestamp.
    fn find_checkpoint_at(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
    ) -> TemporalResult<Option<Checkpoint>>;

    /// List all checkpoints for an entity within a time range.
    fn list_checkpoints(
        &self,
        entity_id: Uuid,
        start: Timestamp,
        end: Timestamp,
    ) -> TemporalResult<Vec<Checkpoint>>;

    /// Delete checkpoints older than a given timestamp.
    fn delete_before(&self, entity_id: Uuid, timestamp: Timestamp) -> TemporalResult<usize>;

    /// Get the latest checkpoint for an entity.
    fn latest_checkpoint(&self, entity_id: Uuid) -> TemporalResult<Option<Checkpoint>>;
}

/// In-memory checkpoint storage for testing.
#[derive(Debug, Default)]
pub struct InMemoryCheckpointStorage {
    checkpoints: parking_lot::RwLock<Vec<Checkpoint>>,
}

impl InMemoryCheckpointStorage {
    /// Create a new in-memory storage.
    pub fn new() -> Self {
        Self::default()
    }
}

impl CheckpointStorage for InMemoryCheckpointStorage {
    fn store_checkpoint(&self, checkpoint: &Checkpoint) -> TemporalResult<()> {
        self.checkpoints.write().push(checkpoint.clone());
        Ok(())
    }

    fn load_checkpoint(&self, id: CheckpointId) -> TemporalResult<Option<Checkpoint>> {
        Ok(self
            .checkpoints
            .read()
            .iter()
            .find(|c| c.id == id)
            .cloned())
    }

    fn find_checkpoint_at(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
    ) -> TemporalResult<Option<Checkpoint>> {
        Ok(self
            .checkpoints
            .read()
            .iter()
            .filter(|c| c.entity_id == entity_id && c.timestamp <= timestamp)
            .max_by_key(|c| c.timestamp)
            .cloned())
    }

    fn list_checkpoints(
        &self,
        entity_id: Uuid,
        start: Timestamp,
        end: Timestamp,
    ) -> TemporalResult<Vec<Checkpoint>> {
        Ok(self
            .checkpoints
            .read()
            .iter()
            .filter(|c| {
                c.entity_id == entity_id && c.timestamp >= start && c.timestamp < end
            })
            .cloned()
            .collect())
    }

    fn delete_before(&self, entity_id: Uuid, timestamp: Timestamp) -> TemporalResult<usize> {
        let mut checkpoints = self.checkpoints.write();
        let before_len = checkpoints.len();
        checkpoints.retain(|c| c.entity_id != entity_id || c.timestamp >= timestamp);
        Ok(before_len - checkpoints.len())
    }

    fn latest_checkpoint(&self, entity_id: Uuid) -> TemporalResult<Option<Checkpoint>> {
        Ok(self
            .checkpoints
            .read()
            .iter()
            .filter(|c| c.entity_id == entity_id)
            .max_by_key(|c| c.timestamp)
            .cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::EntitySnapshot;
    use crate::error::CheckpointId;

    #[test]
    fn test_in_memory_storage_store_and_load() {
        let storage = InMemoryCheckpointStorage::new();
        let checkpoint = Checkpoint::new(
            CheckpointId::new(1),
            Uuid::nil(),
            Timestamp::from_millis(1000),
            EntitySnapshot::new(),
        );

        storage.store_checkpoint(&checkpoint).unwrap();
        let loaded = storage.load_checkpoint(CheckpointId::new(1)).unwrap();

        assert!(loaded.is_some());
        assert_eq!(loaded.unwrap().id, CheckpointId::new(1));
    }

    #[test]
    fn test_in_memory_storage_find_at() {
        let storage = InMemoryCheckpointStorage::new();
        let entity_id = Uuid::new_v4();

        storage
            .store_checkpoint(&Checkpoint::new(
                CheckpointId::new(1),
                entity_id,
                Timestamp::from_millis(1000),
                EntitySnapshot::new(),
            ))
            .unwrap();

        storage
            .store_checkpoint(&Checkpoint::new(
                CheckpointId::new(2),
                entity_id,
                Timestamp::from_millis(2000),
                EntitySnapshot::new(),
            ))
            .unwrap();

        let found = storage
            .find_checkpoint_at(entity_id, Timestamp::from_millis(1500))
            .unwrap();
        assert_eq!(found.unwrap().id, CheckpointId::new(1));

        let found = storage
            .find_checkpoint_at(entity_id, Timestamp::from_millis(2500))
            .unwrap();
        assert_eq!(found.unwrap().id, CheckpointId::new(2));
    }

    #[test]
    fn test_in_memory_storage_latest() {
        let storage = InMemoryCheckpointStorage::new();
        let entity_id = Uuid::new_v4();

        storage
            .store_checkpoint(&Checkpoint::new(
                CheckpointId::new(1),
                entity_id,
                Timestamp::from_millis(1000),
                EntitySnapshot::new(),
            ))
            .unwrap();

        storage
            .store_checkpoint(&Checkpoint::new(
                CheckpointId::new(2),
                entity_id,
                Timestamp::from_millis(2000),
                EntitySnapshot::new(),
            ))
            .unwrap();

        let latest = storage.latest_checkpoint(entity_id).unwrap();
        assert_eq!(latest.unwrap().id, CheckpointId::new(2));
    }
}
