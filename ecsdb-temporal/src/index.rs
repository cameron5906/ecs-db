//! Temporal index for efficient time-based lookups.
//!
//! The temporal index maps timestamps to checkpoint IDs, enabling efficient
//! point-in-time and range queries without scanning all checkpoints.
//!
//! This module will be fully implemented in TICKET-12-009.

use std::collections::BTreeMap;

use uuid::Uuid;

use crate::error::{CheckpointId, TemporalResult};
use crate::Timestamp;

/// Index entry for a checkpoint.
#[derive(Debug, Clone)]
pub struct TemporalIndexEntry {
    /// Checkpoint ID.
    pub checkpoint_id: CheckpointId,
    /// Timestamp of the checkpoint.
    pub timestamp: Timestamp,
}

/// Temporal index for efficient time-based checkpoint lookups.
///
/// Uses a B-tree structure for O(log n) lookups by timestamp.
#[derive(Debug, Default)]
pub struct TemporalIndex {
    entries: BTreeMap<(Uuid, i64), CheckpointId>,
}

impl TemporalIndex {
    /// Create a new empty index.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an entry to the index.
    pub fn insert(&mut self, entity_id: Uuid, timestamp: Timestamp, checkpoint_id: CheckpointId) {
        self.entries
            .insert((entity_id, timestamp.as_millis()), checkpoint_id);
    }

    /// Find the checkpoint at or before a given timestamp.
    pub fn find_at(&self, entity_id: Uuid, timestamp: Timestamp) -> Option<CheckpointId> {
        self.entries
            .range(..(entity_id, timestamp.as_millis() + 1))
            .rev()
            .find(|((eid, _), _)| *eid == entity_id)
            .map(|(_, &cp_id)| cp_id)
    }

    /// Find all checkpoints in a time range.
    pub fn find_range(
        &self,
        entity_id: Uuid,
        start: Timestamp,
        end: Timestamp,
    ) -> Vec<CheckpointId> {
        self.entries
            .range((entity_id, start.as_millis())..(entity_id, end.as_millis()))
            .map(|(_, &cp_id)| cp_id)
            .collect()
    }

    /// Remove an entry from the index.
    pub fn remove(&mut self, entity_id: Uuid, timestamp: Timestamp) -> Option<CheckpointId> {
        self.entries.remove(&(entity_id, timestamp.as_millis()))
    }

    /// Get the total number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Check if the index is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Clear all entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Trait for temporal index implementations.
pub trait TemporalIndexStorage: Send + Sync {
    /// Insert an index entry.
    fn insert_entry(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
        checkpoint_id: CheckpointId,
    ) -> TemporalResult<()>;

    /// Find checkpoint at or before timestamp.
    fn find_at(&self, entity_id: Uuid, timestamp: Timestamp) -> TemporalResult<Option<CheckpointId>>;

    /// Find checkpoints in range.
    fn find_range(
        &self,
        entity_id: Uuid,
        start: Timestamp,
        end: Timestamp,
    ) -> TemporalResult<Vec<CheckpointId>>;

    /// Remove an entry.
    fn remove_entry(&self, entity_id: Uuid, timestamp: Timestamp) -> TemporalResult<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_temporal_index_new() {
        let index = TemporalIndex::new();
        assert!(index.is_empty());
        assert_eq!(index.len(), 0);
    }

    #[test]
    fn test_temporal_index_insert() {
        let mut index = TemporalIndex::new();
        let entity_id = Uuid::new_v4();

        index.insert(entity_id, Timestamp::from_millis(1000), CheckpointId::new(1));
        index.insert(entity_id, Timestamp::from_millis(2000), CheckpointId::new(2));

        assert_eq!(index.len(), 2);
    }

    #[test]
    fn test_temporal_index_find_at() {
        let mut index = TemporalIndex::new();
        let entity_id = Uuid::new_v4();

        index.insert(entity_id, Timestamp::from_millis(1000), CheckpointId::new(1));
        index.insert(entity_id, Timestamp::from_millis(2000), CheckpointId::new(2));

        assert_eq!(
            index.find_at(entity_id, Timestamp::from_millis(1500)),
            Some(CheckpointId::new(1))
        );
        assert_eq!(
            index.find_at(entity_id, Timestamp::from_millis(2500)),
            Some(CheckpointId::new(2))
        );
        assert_eq!(
            index.find_at(entity_id, Timestamp::from_millis(500)),
            None
        );
    }

    #[test]
    fn test_temporal_index_find_range() {
        let mut index = TemporalIndex::new();
        let entity_id = Uuid::new_v4();

        index.insert(entity_id, Timestamp::from_millis(1000), CheckpointId::new(1));
        index.insert(entity_id, Timestamp::from_millis(2000), CheckpointId::new(2));
        index.insert(entity_id, Timestamp::from_millis(3000), CheckpointId::new(3));

        let results = index.find_range(
            entity_id,
            Timestamp::from_millis(1500),
            Timestamp::from_millis(2500),
        );
        assert_eq!(results.len(), 1);
        assert_eq!(results[0], CheckpointId::new(2));
    }

    #[test]
    fn test_temporal_index_remove() {
        let mut index = TemporalIndex::new();
        let entity_id = Uuid::new_v4();

        index.insert(entity_id, Timestamp::from_millis(1000), CheckpointId::new(1));
        assert_eq!(index.len(), 1);

        let removed = index.remove(entity_id, Timestamp::from_millis(1000));
        assert_eq!(removed, Some(CheckpointId::new(1)));
        assert!(index.is_empty());
    }

    #[test]
    fn test_temporal_index_multiple_entities() {
        let mut index = TemporalIndex::new();
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        index.insert(entity1, Timestamp::from_millis(1000), CheckpointId::new(1));
        index.insert(entity2, Timestamp::from_millis(1000), CheckpointId::new(2));

        assert_eq!(
            index.find_at(entity1, Timestamp::from_millis(1500)),
            Some(CheckpointId::new(1))
        );
        assert_eq!(
            index.find_at(entity2, Timestamp::from_millis(1500)),
            Some(CheckpointId::new(2))
        );
    }

    #[test]
    fn test_temporal_index_clear() {
        let mut index = TemporalIndex::new();
        let entity_id = Uuid::new_v4();

        index.insert(entity_id, Timestamp::from_millis(1000), CheckpointId::new(1));
        assert!(!index.is_empty());

        index.clear();
        assert!(index.is_empty());
    }
}
