//! Checkpoint structure and management.
//!
//! Checkpoints represent full snapshots of entity state at specific points in time.
//! They form the base for delta chains, allowing efficient reconstruction of
//! historical state.
//!
//! This module will be implemented in TICKET-12-002.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CheckpointId;
use crate::Timestamp;

/// A checkpoint representing a full snapshot of entity state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Unique identifier for this checkpoint.
    pub id: CheckpointId,
    /// Entity this checkpoint belongs to.
    pub entity_id: Uuid,
    /// Timestamp when this checkpoint was created.
    pub timestamp: Timestamp,
    /// Full serialized state of the entity at this checkpoint.
    pub data: Vec<u8>,
    /// Previous checkpoint in the chain (if any).
    pub prev_checkpoint_id: Option<CheckpointId>,
}

impl Checkpoint {
    /// Create a new checkpoint.
    pub fn new(
        id: CheckpointId,
        entity_id: Uuid,
        timestamp: Timestamp,
        data: Vec<u8>,
    ) -> Self {
        Self {
            id,
            entity_id,
            timestamp,
            data,
            prev_checkpoint_id: None,
        }
    }

    /// Create a checkpoint with a reference to the previous checkpoint.
    pub fn with_previous(
        id: CheckpointId,
        entity_id: Uuid,
        timestamp: Timestamp,
        data: Vec<u8>,
        prev_checkpoint_id: CheckpointId,
    ) -> Self {
        Self {
            id,
            entity_id,
            timestamp,
            data,
            prev_checkpoint_id: Some(prev_checkpoint_id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_checkpoint_new() {
        let checkpoint = Checkpoint::new(
            CheckpointId::new(1),
            Uuid::nil(),
            Timestamp::from_millis(1000),
            vec![1, 2, 3],
        );
        assert_eq!(checkpoint.id, CheckpointId::new(1));
        assert_eq!(checkpoint.entity_id, Uuid::nil());
        assert_eq!(checkpoint.timestamp, Timestamp::from_millis(1000));
        assert_eq!(checkpoint.data, vec![1, 2, 3]);
        assert!(checkpoint.prev_checkpoint_id.is_none());
    }

    #[test]
    fn test_checkpoint_with_previous() {
        let checkpoint = Checkpoint::with_previous(
            CheckpointId::new(2),
            Uuid::nil(),
            Timestamp::from_millis(2000),
            vec![4, 5, 6],
            CheckpointId::new(1),
        );
        assert_eq!(checkpoint.id, CheckpointId::new(2));
        assert_eq!(checkpoint.prev_checkpoint_id, Some(CheckpointId::new(1)));
    }
}
