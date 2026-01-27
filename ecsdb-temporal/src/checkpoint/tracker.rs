//! Entity change tracking for checkpoint creation.
//!
//! This module tracks pending changes to entities and maintains information
//! about when checkpoints were last created, enabling efficient checkpoint
//! trigger decisions.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CheckpointId;
use crate::Timestamp;

/// Tracks pending changes to entities for checkpoint creation.
///
/// The tracker maintains a record of which entities have been modified
/// since their last checkpoint, allowing the checkpoint creator to
/// efficiently determine which entities need new checkpoints.
#[derive(Debug, Default)]
pub struct EntityChangeTracker {
    /// Pending changes keyed by entity ID.
    pending_changes: HashMap<Uuid, PendingChange>,
    /// Information about the last checkpoint for each entity.
    checkpoint_info: HashMap<Uuid, CheckpointInfo>,
}

impl EntityChangeTracker {
    /// Create a new empty change tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a change to an entity.
    ///
    /// This adds the change to the pending changes for the entity.
    pub fn record_change(&mut self, entity_id: Uuid, component_type: String, timestamp: Timestamp) {
        let pending = self.pending_changes.entry(entity_id).or_default();
        pending.components_modified.push(component_type);
        pending.change_count += 1;
        pending.last_change = timestamp;

        if pending.first_change.as_millis() == 0 {
            pending.first_change = timestamp;
        }
    }

    /// Record that an entity was created.
    pub fn record_creation(&mut self, entity_id: Uuid, timestamp: Timestamp) {
        let pending = self.pending_changes.entry(entity_id).or_default();
        pending.is_creation = true;
        pending.first_change = timestamp;
        pending.last_change = timestamp;
        pending.change_count = 1;
    }

    /// Record that an entity was deleted.
    pub fn record_deletion(&mut self, entity_id: Uuid, timestamp: Timestamp) {
        let pending = self.pending_changes.entry(entity_id).or_default();
        pending.is_deletion = true;
        pending.last_change = timestamp;
        pending.change_count += 1;
    }

    /// Get pending changes for an entity.
    pub fn get_pending(&self, entity_id: Uuid) -> Option<&PendingChange> {
        self.pending_changes.get(&entity_id)
    }

    /// Check if an entity has pending changes.
    pub fn has_pending_changes(&self, entity_id: Uuid) -> bool {
        self.pending_changes
            .get(&entity_id)
            .is_some_and(|p| p.change_count > 0)
    }

    /// Get all entity IDs with pending changes.
    pub fn pending_entity_ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.pending_changes
            .iter()
            .filter(|(_, p)| p.change_count > 0)
            .map(|(id, _)| *id)
    }

    /// Get the number of entities with pending changes.
    pub fn pending_count(&self) -> usize {
        self.pending_changes
            .values()
            .filter(|p| p.change_count > 0)
            .count()
    }

    /// Clear pending changes for an entity after creating a checkpoint.
    pub fn clear_pending(&mut self, entity_id: Uuid) {
        self.pending_changes.remove(&entity_id);
    }

    /// Clear all pending changes.
    pub fn clear_all_pending(&mut self) {
        self.pending_changes.clear();
    }

    /// Record that a checkpoint was created for an entity.
    pub fn record_checkpoint(
        &mut self,
        entity_id: Uuid,
        checkpoint_id: CheckpointId,
        timestamp: Timestamp,
    ) {
        match self.checkpoint_info.entry(entity_id) {
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                let info = entry.get_mut();
                info.last_checkpoint_id = checkpoint_id;
                info.last_checkpoint_time = timestamp;
                info.checkpoint_count += 1;
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(CheckpointInfo::new(checkpoint_id, timestamp));
            }
        }

        // Clear pending changes for this entity
        self.clear_pending(entity_id);
    }

    /// Get checkpoint info for an entity.
    pub fn get_checkpoint_info(&self, entity_id: Uuid) -> Option<&CheckpointInfo> {
        self.checkpoint_info.get(&entity_id)
    }

    /// Get the last checkpoint ID for an entity.
    pub fn last_checkpoint_id(&self, entity_id: Uuid) -> Option<CheckpointId> {
        self.checkpoint_info.get(&entity_id).map(|i| i.last_checkpoint_id)
    }

    /// Get the time since the last checkpoint for an entity.
    pub fn time_since_checkpoint(&self, entity_id: Uuid, now: Timestamp) -> Option<std::time::Duration> {
        self.checkpoint_info
            .get(&entity_id)
            .map(|i| now.duration_since(i.last_checkpoint_time))
    }

    /// Get the number of changes since the last checkpoint for an entity.
    pub fn changes_since_checkpoint(&self, entity_id: Uuid) -> usize {
        self.pending_changes
            .get(&entity_id)
            .map(|p| p.change_count)
            .unwrap_or(0)
    }

    /// Get the delta chain length for an entity.
    pub fn delta_chain_length(&self, entity_id: Uuid) -> usize {
        self.checkpoint_info
            .get(&entity_id)
            .map(|i| i.delta_chain_length)
            .unwrap_or(0)
    }

    /// Increment the delta chain length for an entity.
    pub fn increment_delta_chain(&mut self, entity_id: Uuid) {
        if let Some(info) = self.checkpoint_info.get_mut(&entity_id) {
            info.delta_chain_length += 1;
        }
    }

    /// Reset the delta chain length for an entity (after a full checkpoint).
    pub fn reset_delta_chain(&mut self, entity_id: Uuid) {
        if let Some(info) = self.checkpoint_info.get_mut(&entity_id) {
            info.delta_chain_length = 0;
        }
    }

    /// Get the total number of tracked entities.
    pub fn tracked_entity_count(&self) -> usize {
        self.checkpoint_info.len()
    }
}

/// Information about pending changes for an entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingChange {
    /// Components that have been modified.
    pub components_modified: Vec<String>,
    /// Number of changes since last checkpoint.
    pub change_count: usize,
    /// Timestamp of the first change in this batch.
    pub first_change: Timestamp,
    /// Timestamp of the most recent change.
    pub last_change: Timestamp,
    /// Whether this entity was just created.
    pub is_creation: bool,
    /// Whether this entity was deleted.
    pub is_deletion: bool,
}

impl Default for PendingChange {
    fn default() -> Self {
        Self {
            components_modified: Vec::new(),
            change_count: 0,
            first_change: Timestamp::EPOCH,
            last_change: Timestamp::EPOCH,
            is_creation: false,
            is_deletion: false,
        }
    }
}

impl PendingChange {
    /// Check if this pending change represents a creation.
    pub fn is_new_entity(&self) -> bool {
        self.is_creation
    }

    /// Check if this pending change represents a deletion.
    pub fn is_entity_deleted(&self) -> bool {
        self.is_deletion
    }

    /// Get the unique component types that were modified.
    pub fn unique_components(&self) -> Vec<&str> {
        let mut unique: Vec<&str> = self.components_modified.iter().map(|s| s.as_str()).collect();
        unique.sort();
        unique.dedup();
        unique
    }
}

/// Information about an entity's checkpoint history.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointInfo {
    /// ID of the last checkpoint created.
    pub last_checkpoint_id: CheckpointId,
    /// Timestamp of the last checkpoint.
    pub last_checkpoint_time: Timestamp,
    /// Total number of checkpoints created for this entity.
    pub checkpoint_count: u64,
    /// Current length of the delta chain since the last full checkpoint.
    pub delta_chain_length: usize,
}

impl CheckpointInfo {
    /// Create new checkpoint info.
    pub fn new(checkpoint_id: CheckpointId, timestamp: Timestamp) -> Self {
        Self {
            last_checkpoint_id: checkpoint_id,
            last_checkpoint_time: timestamp,
            checkpoint_count: 1,
            delta_chain_length: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tracker_new() {
        let tracker = EntityChangeTracker::new();
        assert_eq!(tracker.pending_count(), 0);
        assert_eq!(tracker.tracked_entity_count(), 0);
    }

    #[test]
    fn test_record_change() {
        let mut tracker = EntityChangeTracker::new();
        let entity_id = Uuid::new_v4();

        tracker.record_change(entity_id, "Position".to_string(), Timestamp::from_millis(1000));

        assert!(tracker.has_pending_changes(entity_id));
        assert_eq!(tracker.pending_count(), 1);

        let pending = tracker.get_pending(entity_id).unwrap();
        assert_eq!(pending.change_count, 1);
        assert_eq!(pending.components_modified, vec!["Position"]);
    }

    #[test]
    fn test_record_multiple_changes() {
        let mut tracker = EntityChangeTracker::new();
        let entity_id = Uuid::new_v4();

        tracker.record_change(entity_id, "Position".to_string(), Timestamp::from_millis(1000));
        tracker.record_change(entity_id, "Velocity".to_string(), Timestamp::from_millis(2000));
        tracker.record_change(entity_id, "Position".to_string(), Timestamp::from_millis(3000));

        let pending = tracker.get_pending(entity_id).unwrap();
        assert_eq!(pending.change_count, 3);
        assert_eq!(pending.first_change, Timestamp::from_millis(1000));
        assert_eq!(pending.last_change, Timestamp::from_millis(3000));

        let unique = pending.unique_components();
        assert_eq!(unique, vec!["Position", "Velocity"]);
    }

    #[test]
    fn test_record_creation() {
        let mut tracker = EntityChangeTracker::new();
        let entity_id = Uuid::new_v4();

        tracker.record_creation(entity_id, Timestamp::from_millis(1000));

        let pending = tracker.get_pending(entity_id).unwrap();
        assert!(pending.is_new_entity());
        assert!(!pending.is_entity_deleted());
    }

    #[test]
    fn test_record_deletion() {
        let mut tracker = EntityChangeTracker::new();
        let entity_id = Uuid::new_v4();

        tracker.record_change(entity_id, "Position".to_string(), Timestamp::from_millis(1000));
        tracker.record_deletion(entity_id, Timestamp::from_millis(2000));

        let pending = tracker.get_pending(entity_id).unwrap();
        assert!(pending.is_entity_deleted());
        assert_eq!(pending.change_count, 2);
    }

    #[test]
    fn test_clear_pending() {
        let mut tracker = EntityChangeTracker::new();
        let entity_id = Uuid::new_v4();

        tracker.record_change(entity_id, "Position".to_string(), Timestamp::from_millis(1000));
        assert!(tracker.has_pending_changes(entity_id));

        tracker.clear_pending(entity_id);
        assert!(!tracker.has_pending_changes(entity_id));
    }

    #[test]
    fn test_clear_all_pending() {
        let mut tracker = EntityChangeTracker::new();
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        tracker.record_change(entity1, "Position".to_string(), Timestamp::from_millis(1000));
        tracker.record_change(entity2, "Health".to_string(), Timestamp::from_millis(1000));

        assert_eq!(tracker.pending_count(), 2);

        tracker.clear_all_pending();
        assert_eq!(tracker.pending_count(), 0);
    }

    #[test]
    fn test_pending_entity_ids() {
        let mut tracker = EntityChangeTracker::new();
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();
        let entity3 = Uuid::new_v4();

        tracker.record_change(entity1, "Position".to_string(), Timestamp::from_millis(1000));
        tracker.record_change(entity2, "Health".to_string(), Timestamp::from_millis(1000));
        tracker.record_change(entity3, "Score".to_string(), Timestamp::from_millis(1000));

        let ids: Vec<_> = tracker.pending_entity_ids().collect();
        assert_eq!(ids.len(), 3);
        assert!(ids.contains(&entity1));
        assert!(ids.contains(&entity2));
        assert!(ids.contains(&entity3));
    }

    #[test]
    fn test_record_checkpoint() {
        let mut tracker = EntityChangeTracker::new();
        let entity_id = Uuid::new_v4();

        tracker.record_change(entity_id, "Position".to_string(), Timestamp::from_millis(1000));
        tracker.record_checkpoint(entity_id, CheckpointId::new(1), Timestamp::from_millis(2000));

        // Pending changes should be cleared
        assert!(!tracker.has_pending_changes(entity_id));

        // Checkpoint info should be recorded
        let info = tracker.get_checkpoint_info(entity_id).unwrap();
        assert_eq!(info.last_checkpoint_id, CheckpointId::new(1));
        assert_eq!(info.checkpoint_count, 1);
    }

    #[test]
    fn test_multiple_checkpoints() {
        let mut tracker = EntityChangeTracker::new();
        let entity_id = Uuid::new_v4();

        tracker.record_checkpoint(entity_id, CheckpointId::new(1), Timestamp::from_millis(1000));
        tracker.record_checkpoint(entity_id, CheckpointId::new(2), Timestamp::from_millis(2000));
        tracker.record_checkpoint(entity_id, CheckpointId::new(3), Timestamp::from_millis(3000));

        let info = tracker.get_checkpoint_info(entity_id).unwrap();
        assert_eq!(info.last_checkpoint_id, CheckpointId::new(3));
        assert_eq!(info.checkpoint_count, 3);
    }

    #[test]
    fn test_last_checkpoint_id() {
        let mut tracker = EntityChangeTracker::new();
        let entity_id = Uuid::new_v4();

        assert!(tracker.last_checkpoint_id(entity_id).is_none());

        tracker.record_checkpoint(entity_id, CheckpointId::new(42), Timestamp::from_millis(1000));
        assert_eq!(tracker.last_checkpoint_id(entity_id), Some(CheckpointId::new(42)));
    }

    #[test]
    fn test_time_since_checkpoint() {
        let mut tracker = EntityChangeTracker::new();
        let entity_id = Uuid::new_v4();

        assert!(tracker.time_since_checkpoint(entity_id, Timestamp::now()).is_none());

        tracker.record_checkpoint(entity_id, CheckpointId::new(1), Timestamp::from_millis(1000));

        let duration = tracker
            .time_since_checkpoint(entity_id, Timestamp::from_millis(3000))
            .unwrap();
        assert_eq!(duration, std::time::Duration::from_millis(2000));
    }

    #[test]
    fn test_changes_since_checkpoint() {
        let mut tracker = EntityChangeTracker::new();
        let entity_id = Uuid::new_v4();

        assert_eq!(tracker.changes_since_checkpoint(entity_id), 0);

        tracker.record_change(entity_id, "Position".to_string(), Timestamp::from_millis(1000));
        tracker.record_change(entity_id, "Health".to_string(), Timestamp::from_millis(2000));

        assert_eq!(tracker.changes_since_checkpoint(entity_id), 2);
    }

    #[test]
    fn test_delta_chain_length() {
        let mut tracker = EntityChangeTracker::new();
        let entity_id = Uuid::new_v4();

        // No checkpoint info yet
        assert_eq!(tracker.delta_chain_length(entity_id), 0);

        // Create initial checkpoint
        tracker.record_checkpoint(entity_id, CheckpointId::new(1), Timestamp::from_millis(1000));
        assert_eq!(tracker.delta_chain_length(entity_id), 0);

        // Increment delta chain
        tracker.increment_delta_chain(entity_id);
        tracker.increment_delta_chain(entity_id);
        tracker.increment_delta_chain(entity_id);
        assert_eq!(tracker.delta_chain_length(entity_id), 3);

        // Reset delta chain
        tracker.reset_delta_chain(entity_id);
        assert_eq!(tracker.delta_chain_length(entity_id), 0);
    }

    #[test]
    fn test_tracked_entity_count() {
        let mut tracker = EntityChangeTracker::new();

        tracker.record_checkpoint(Uuid::new_v4(), CheckpointId::new(1), Timestamp::from_millis(1000));
        tracker.record_checkpoint(Uuid::new_v4(), CheckpointId::new(2), Timestamp::from_millis(1000));
        tracker.record_checkpoint(Uuid::new_v4(), CheckpointId::new(3), Timestamp::from_millis(1000));

        assert_eq!(tracker.tracked_entity_count(), 3);
    }

    #[test]
    fn test_checkpoint_info_new() {
        let info = CheckpointInfo::new(CheckpointId::new(1), Timestamp::from_millis(1000));

        assert_eq!(info.last_checkpoint_id, CheckpointId::new(1));
        assert_eq!(info.last_checkpoint_time, Timestamp::from_millis(1000));
        assert_eq!(info.checkpoint_count, 1);
        assert_eq!(info.delta_chain_length, 0);
    }

    #[test]
    fn test_pending_change_default() {
        let pending = PendingChange::default();

        assert!(pending.components_modified.is_empty());
        assert_eq!(pending.change_count, 0);
        assert!(!pending.is_creation);
        assert!(!pending.is_deletion);
    }
}
