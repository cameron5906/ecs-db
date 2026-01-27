//! Index key types for temporal checkpoint storage.
//!
//! Provides composite key types for efficient B-Tree indexing of checkpoints
//! by entity ID and timestamp.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::Timestamp;

/// Composite key for temporal index lookups.
///
/// Keys are ordered first by entity_id, then by timestamp, enabling efficient
/// range queries for a single entity's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TemporalKey {
    /// Entity this checkpoint belongs to.
    pub entity_id: Uuid,
    /// Timestamp of the checkpoint.
    pub timestamp: Timestamp,
}

impl TemporalKey {
    /// Create a new temporal key.
    pub fn new(entity_id: Uuid, timestamp: Timestamp) -> Self {
        Self {
            entity_id,
            timestamp,
        }
    }

    /// Serialize the key to a fixed-size byte array.
    ///
    /// Format: [entity_id: 16 bytes][timestamp_ms: 8 bytes BE]
    /// Big-endian for timestamp ensures lexicographic ordering matches temporal ordering.
    pub fn to_bytes(&self) -> [u8; 24] {
        let mut bytes = [0u8; 24];
        bytes[0..16].copy_from_slice(self.entity_id.as_bytes());
        bytes[16..24].copy_from_slice(&self.timestamp.as_millis().to_be_bytes());
        bytes
    }

    /// Deserialize a key from bytes.
    pub fn from_bytes(bytes: &[u8; 24]) -> Self {
        let entity_id = Uuid::from_slice(&bytes[0..16]).expect("valid UUID bytes");
        let timestamp_ms = i64::from_be_bytes(bytes[16..24].try_into().expect("8 bytes"));
        Self {
            entity_id,
            timestamp: Timestamp::from_millis(timestamp_ms),
        }
    }

    /// Get just the entity ID portion as bytes (for prefix scanning).
    pub fn entity_prefix(entity_id: Uuid) -> [u8; 16] {
        *entity_id.as_bytes()
    }
}

impl Ord for TemporalKey {
    fn cmp(&self, other: &Self) -> Ordering {
        match self.entity_id.cmp(&other.entity_id) {
            Ordering::Equal => self.timestamp.cmp(&other.timestamp),
            other => other,
        }
    }
}

impl PartialOrd for TemporalKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Location of a checkpoint within the storage files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointLocation {
    /// ID of the data file containing this checkpoint.
    pub file_id: u64,
    /// Byte offset within the file.
    pub offset: u64,
    /// Length of the serialized checkpoint in bytes.
    pub length: u32,
}

impl CheckpointLocation {
    /// Create a new checkpoint location.
    pub fn new(file_id: u64, offset: u64, length: u32) -> Self {
        Self {
            file_id,
            offset,
            length,
        }
    }

    /// Serialize the location to a fixed-size byte array.
    ///
    /// Format: [file_id: 8 bytes LE][offset: 8 bytes LE][length: 4 bytes LE]
    pub fn to_bytes(&self) -> [u8; 20] {
        let mut bytes = [0u8; 20];
        bytes[0..8].copy_from_slice(&self.file_id.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.offset.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.length.to_le_bytes());
        bytes
    }

    /// Deserialize a location from bytes.
    pub fn from_bytes(bytes: &[u8; 20]) -> Self {
        Self {
            file_id: u64::from_le_bytes(bytes[0..8].try_into().expect("8 bytes")),
            offset: u64::from_le_bytes(bytes[8..16].try_into().expect("8 bytes")),
            length: u32::from_le_bytes(bytes[16..20].try_into().expect("4 bytes")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_temporal_key_new() {
        let entity_id = Uuid::new_v4();
        let timestamp = Timestamp::from_millis(1000);
        let key = TemporalKey::new(entity_id, timestamp);

        assert_eq!(key.entity_id, entity_id);
        assert_eq!(key.timestamp, timestamp);
    }

    #[test]
    fn test_temporal_key_bytes_roundtrip() {
        let entity_id = Uuid::new_v4();
        let timestamp = Timestamp::from_millis(1704067200000);
        let key = TemporalKey::new(entity_id, timestamp);

        let bytes = key.to_bytes();
        let restored = TemporalKey::from_bytes(&bytes);

        assert_eq!(restored.entity_id, entity_id);
        assert_eq!(restored.timestamp, timestamp);
    }

    #[test]
    fn test_temporal_key_ordering_same_entity() {
        let entity_id = Uuid::new_v4();
        let k1 = TemporalKey::new(entity_id, Timestamp::from_millis(100));
        let k2 = TemporalKey::new(entity_id, Timestamp::from_millis(200));
        let k3 = TemporalKey::new(entity_id, Timestamp::from_millis(300));

        assert!(k1 < k2);
        assert!(k2 < k3);
        assert!(k1 < k3);
    }

    #[test]
    fn test_temporal_key_ordering_different_entities() {
        let entity1 = Uuid::from_u128(1);
        let entity2 = Uuid::from_u128(2);

        let k1 = TemporalKey::new(entity1, Timestamp::from_millis(100));
        let k2 = TemporalKey::new(entity1, Timestamp::from_millis(200));
        let k3 = TemporalKey::new(entity2, Timestamp::from_millis(50));

        assert!(k1 < k2);
        assert!(k2 < k3);
    }

    #[test]
    fn test_temporal_key_entity_prefix() {
        let entity_id = Uuid::new_v4();
        let prefix = TemporalKey::entity_prefix(entity_id);
        assert_eq!(&prefix, entity_id.as_bytes());
    }

    #[test]
    fn test_checkpoint_location_new() {
        let loc = CheckpointLocation::new(1, 1024, 256);
        assert_eq!(loc.file_id, 1);
        assert_eq!(loc.offset, 1024);
        assert_eq!(loc.length, 256);
    }

    #[test]
    fn test_checkpoint_location_bytes_roundtrip() {
        let loc = CheckpointLocation::new(42, 8192, 512);
        let bytes = loc.to_bytes();
        let restored = CheckpointLocation::from_bytes(&bytes);

        assert_eq!(restored.file_id, 42);
        assert_eq!(restored.offset, 8192);
        assert_eq!(restored.length, 512);
    }

    #[test]
    fn test_checkpoint_location_max_values() {
        let loc = CheckpointLocation::new(u64::MAX, u64::MAX, u32::MAX);
        let bytes = loc.to_bytes();
        let restored = CheckpointLocation::from_bytes(&bytes);

        assert_eq!(restored.file_id, u64::MAX);
        assert_eq!(restored.offset, u64::MAX);
        assert_eq!(restored.length, u32::MAX);
    }
}
