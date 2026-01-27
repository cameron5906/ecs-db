//! Temporal index for efficient time-based lookups.
//!
//! The temporal index maps (entity_id, timestamp) composite keys to checkpoint
//! locations, enabling efficient point-in-time and range queries without
//! scanning all checkpoints.
//!
//! # Architecture
//!
//! The index uses a B-Tree structure with composite keys:
//!
//! ```text
//! B-Tree Organization:
//!                     ┌─────────────────────────┐
//!                     │      Root Node          │
//!                     │  [(E1,T3), (E2,T1)]     │
//!                     └───────────┬─────────────┘
//!                                 │
//!            ┌────────────────────┼────────────────────┐
//!            │                    │                    │
//!     ┌──────▼──────┐      ┌──────▼──────┐      ┌──────▼──────┐
//!     │ E1 history  │      │ E1-E2 mixed │      │ E2 history  │
//!     │ T1,T2,T3    │      │             │      │ T1,T2       │
//!     └─────────────┘      └─────────────┘      └─────────────┘
//!
//! Key Format: (entity_id: 16 bytes, timestamp: 8 bytes) = 24 bytes
//! Value: CheckpointLocation (20 bytes) + checkpoint_id (8 bytes) = 28 bytes
//! ```
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_temporal::index::{TemporalIndex, TemporalIndexKey, TemporalIndexValue};
//! use ecsdb_temporal::storage::CheckpointLocation;
//!
//! let index = TemporalIndex::new();
//!
//! // Insert an entry
//! let key = TemporalIndexKey::new(entity_id, timestamp);
//! let value = TemporalIndexValue::new(location, checkpoint_id);
//! index.insert(key, value);
//!
//! // Point-in-time lookup
//! let result = index.get_at_or_before(entity_id, timestamp);
//!
//! // Range query
//! let history = index.get_range(entity_id, start, end);
//! ```

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{CheckpointId, TemporalError, TemporalResult};
use crate::storage::CheckpointLocation;
use crate::Timestamp;

/// Magic bytes for index file format.
const INDEX_MAGIC: [u8; 4] = *b"TIDX";

/// Current index file format version.
const INDEX_VERSION: u32 = 1;

/// Composite key for temporal index lookups.
///
/// Keys are ordered first by entity_id, then by timestamp, enabling efficient
/// range queries for a single entity's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TemporalIndexKey {
    /// Entity this checkpoint belongs to.
    pub entity_id: Uuid,
    /// Timestamp of the checkpoint.
    pub timestamp: Timestamp,
}

impl TemporalIndexKey {
    /// Create a new temporal index key.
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
    pub fn encode(&self) -> [u8; 24] {
        let mut bytes = [0u8; 24];
        bytes[0..16].copy_from_slice(self.entity_id.as_bytes());
        bytes[16..24].copy_from_slice(&self.timestamp.as_millis().to_be_bytes());
        bytes
    }

    /// Deserialize a key from bytes.
    pub fn decode(bytes: &[u8; 24]) -> Self {
        let entity_id = Uuid::from_slice(&bytes[0..16]).expect("valid UUID bytes");
        let timestamp_ms = i64::from_be_bytes(bytes[16..24].try_into().expect("8 bytes"));
        Self {
            entity_id,
            timestamp: Timestamp::from_millis(timestamp_ms),
        }
    }

    /// Create a key representing the minimum timestamp for an entity.
    pub fn entity_min(entity_id: Uuid) -> Self {
        Self {
            entity_id,
            timestamp: Timestamp::MIN,
        }
    }

    /// Create a key representing the maximum timestamp for an entity.
    pub fn entity_max(entity_id: Uuid) -> Self {
        Self {
            entity_id,
            timestamp: Timestamp::MAX,
        }
    }
}

impl Ord for TemporalIndexKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match self.entity_id.cmp(&other.entity_id) {
            std::cmp::Ordering::Equal => self.timestamp.cmp(&other.timestamp),
            other => other,
        }
    }
}

impl PartialOrd for TemporalIndexKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Value stored in the temporal index.
///
/// Contains the location of the checkpoint data and its unique ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemporalIndexValue {
    /// Physical location of the checkpoint in storage.
    pub location: CheckpointLocation,
    /// Unique identifier for the checkpoint.
    pub checkpoint_id: u64,
}

impl TemporalIndexValue {
    /// Create a new temporal index value.
    pub fn new(location: CheckpointLocation, checkpoint_id: u64) -> Self {
        Self {
            location,
            checkpoint_id,
        }
    }

    /// Serialize the value to a fixed-size byte array.
    ///
    /// Format: [location: 20 bytes][checkpoint_id: 8 bytes LE]
    pub fn encode(&self) -> [u8; 28] {
        let mut bytes = [0u8; 28];
        bytes[0..20].copy_from_slice(&self.location.to_bytes());
        bytes[20..28].copy_from_slice(&self.checkpoint_id.to_le_bytes());
        bytes
    }

    /// Deserialize a value from bytes.
    pub fn decode(bytes: &[u8; 28]) -> Self {
        let location = CheckpointLocation::from_bytes(bytes[0..20].try_into().expect("20 bytes"));
        let checkpoint_id = u64::from_le_bytes(bytes[20..28].try_into().expect("8 bytes"));
        Self {
            location,
            checkpoint_id,
        }
    }
}

/// Statistics for the temporal index.
#[derive(Debug, Clone, Default)]
pub struct IndexStats {
    /// Total number of entries in the index.
    pub total_entries: usize,
    /// Number of unique entities in the index.
    pub unique_entities: usize,
    /// Number of point lookups performed.
    pub reads: u64,
    /// Number of inserts performed.
    pub writes: u64,
    /// Number of range scans performed.
    pub range_scans: u64,
}

/// Temporal index for efficient time-based checkpoint lookups.
///
/// Uses a B-tree structure for O(log n) lookups by composite key (entity_id, timestamp).
/// Supports concurrent access through `RwLock` and optional persistence to disk.
pub struct TemporalIndex {
    /// The B-tree storing all index entries.
    tree: RwLock<BTreeMap<TemporalIndexKey, TemporalIndexValue>>,
    /// Optional path for persistence.
    path: Option<PathBuf>,
    /// Index statistics.
    stats: RwLock<IndexStats>,
    /// Whether the index has unsaved changes.
    dirty: RwLock<bool>,
}

impl TemporalIndex {
    /// Create a new in-memory index.
    pub fn new() -> Self {
        Self {
            tree: RwLock::new(BTreeMap::new()),
            path: None,
            stats: RwLock::new(IndexStats::default()),
            dirty: RwLock::new(false),
        }
    }

    /// Open an index from a file, or create a new one if it doesn't exist.
    pub fn open(path: impl AsRef<Path>) -> TemporalResult<Self> {
        let path = path.as_ref().to_path_buf();

        let tree = if path.exists() {
            Self::load_from_file(&path)?
        } else {
            BTreeMap::new()
        };

        let unique_entities = tree
            .keys()
            .map(|k| k.entity_id)
            .collect::<std::collections::HashSet<_>>()
            .len();

        Ok(Self {
            stats: RwLock::new(IndexStats {
                total_entries: tree.len(),
                unique_entities,
                ..Default::default()
            }),
            tree: RwLock::new(tree),
            path: Some(path),
            dirty: RwLock::new(false),
        })
    }

    /// Load index data from a file.
    fn load_from_file(path: &Path) -> TemporalResult<BTreeMap<TemporalIndexKey, TemporalIndexValue>> {
        let file =
            File::open(path).map_err(|e| TemporalError::IndexError(format!("open: {}", e)))?;

        let mut reader = BufReader::new(file);
        let mut tree = BTreeMap::new();

        // Read and validate magic
        let mut magic = [0u8; 4];
        reader
            .read_exact(&mut magic)
            .map_err(|e| TemporalError::IndexError(format!("read magic: {}", e)))?;

        if magic != INDEX_MAGIC {
            return Err(TemporalError::IndexError(
                "Invalid index file magic".into(),
            ));
        }

        // Read version
        let mut version_bytes = [0u8; 4];
        reader
            .read_exact(&mut version_bytes)
            .map_err(|e| TemporalError::IndexError(format!("read version: {}", e)))?;

        let version = u32::from_le_bytes(version_bytes);
        if version > INDEX_VERSION {
            return Err(TemporalError::IndexError(format!(
                "Unsupported index version: {}",
                version
            )));
        }

        // Read entry count
        let mut count_bytes = [0u8; 8];
        reader
            .read_exact(&mut count_bytes)
            .map_err(|e| TemporalError::IndexError(format!("read count: {}", e)))?;

        let count = u64::from_le_bytes(count_bytes) as usize;

        // Read entries
        for _ in 0..count {
            let mut key_bytes = [0u8; 24];
            let mut value_bytes = [0u8; 28];

            reader
                .read_exact(&mut key_bytes)
                .map_err(|e| TemporalError::IndexError(format!("read key: {}", e)))?;
            reader
                .read_exact(&mut value_bytes)
                .map_err(|e| TemporalError::IndexError(format!("read value: {}", e)))?;

            let key = TemporalIndexKey::decode(&key_bytes);
            let value = TemporalIndexValue::decode(&value_bytes);

            tree.insert(key, value);
        }

        Ok(tree)
    }

    /// Save the index to disk.
    ///
    /// Returns an error if no path is configured.
    pub fn save(&self) -> TemporalResult<()> {
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| TemporalError::IndexError("No path configured".into()))?;

        let tree = self.tree.read();

        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)
            .map_err(|e| TemporalError::IndexError(format!("create file: {}", e)))?;

        let mut writer = BufWriter::new(file);

        // Write magic
        writer
            .write_all(&INDEX_MAGIC)
            .map_err(|e| TemporalError::IndexError(format!("write magic: {}", e)))?;

        // Write version
        writer
            .write_all(&INDEX_VERSION.to_le_bytes())
            .map_err(|e| TemporalError::IndexError(format!("write version: {}", e)))?;

        // Write entry count
        writer
            .write_all(&(tree.len() as u64).to_le_bytes())
            .map_err(|e| TemporalError::IndexError(format!("write count: {}", e)))?;

        // Write entries
        for (key, value) in tree.iter() {
            writer
                .write_all(&key.encode())
                .map_err(|e| TemporalError::IndexError(format!("write key: {}", e)))?;
            writer
                .write_all(&value.encode())
                .map_err(|e| TemporalError::IndexError(format!("write value: {}", e)))?;
        }

        writer
            .flush()
            .map_err(|e| TemporalError::IndexError(format!("flush: {}", e)))?;

        *self.dirty.write() = false;

        Ok(())
    }

    /// Insert an entry into the index.
    pub fn insert(&self, key: TemporalIndexKey, value: TemporalIndexValue) {
        let mut tree = self.tree.write();
        let is_new_entity = !tree.keys().any(|k| k.entity_id == key.entity_id);

        tree.insert(key, value);

        let mut stats = self.stats.write();
        stats.total_entries = tree.len();
        stats.writes += 1;
        if is_new_entity {
            stats.unique_entities += 1;
        }

        *self.dirty.write() = true;
    }

    /// Get an entry by exact key.
    pub fn get(&self, key: &TemporalIndexKey) -> Option<TemporalIndexValue> {
        self.stats.write().reads += 1;
        self.tree.read().get(key).copied()
    }

    /// Find the entry at or before a given timestamp for an entity.
    ///
    /// This is the key operation for point-in-time queries.
    pub fn get_at_or_before(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
    ) -> Option<(TemporalIndexKey, TemporalIndexValue)> {
        self.stats.write().reads += 1;

        let tree = self.tree.read();
        let key = TemporalIndexKey::new(entity_id, timestamp);

        // Find the largest key <= the target key for this entity
        tree.range(..=key)
            .rev()
            .find(|(k, _)| k.entity_id == entity_id)
            .map(|(k, v)| (*k, *v))
    }

    /// Get all entries in a time range for an entity.
    ///
    /// The range is inclusive of start and exclusive of end: `[start, end)`.
    pub fn get_range(
        &self,
        entity_id: Uuid,
        start: Timestamp,
        end: Timestamp,
    ) -> Vec<(TemporalIndexKey, TemporalIndexValue)> {
        self.stats.write().range_scans += 1;

        let tree = self.tree.read();
        let start_key = TemporalIndexKey::new(entity_id, start);
        let end_key = TemporalIndexKey::new(entity_id, end);

        tree.range(start_key..end_key)
            .filter(|(k, _)| k.entity_id == entity_id)
            .map(|(k, v)| (*k, *v))
            .collect()
    }

    /// Get all entries for an entity (its complete history).
    pub fn get_entity_history(
        &self,
        entity_id: Uuid,
    ) -> Vec<(TemporalIndexKey, TemporalIndexValue)> {
        self.stats.write().range_scans += 1;

        let tree = self.tree.read();
        let start = TemporalIndexKey::entity_min(entity_id);
        let end = TemporalIndexKey::entity_max(entity_id);

        tree.range(start..=end)
            .filter(|(k, _)| k.entity_id == entity_id)
            .map(|(k, v)| (*k, *v))
            .collect()
    }

    /// Get the latest entry for an entity.
    pub fn get_latest(&self, entity_id: Uuid) -> Option<(TemporalIndexKey, TemporalIndexValue)> {
        self.get_at_or_before(entity_id, Timestamp::MAX)
    }

    /// Count the number of entries for an entity.
    pub fn entity_count(&self, entity_id: Uuid) -> usize {
        let tree = self.tree.read();
        let start = TemporalIndexKey::entity_min(entity_id);
        let end = TemporalIndexKey::entity_max(entity_id);

        tree.range(start..=end)
            .filter(|(k, _)| k.entity_id == entity_id)
            .count()
    }

    /// Remove an entry from the index.
    pub fn remove(&self, key: &TemporalIndexKey) -> Option<TemporalIndexValue> {
        let mut tree = self.tree.write();
        let result = tree.remove(key);

        if result.is_some() {
            // Check if this was the last entry for this entity
            let entity_still_exists = tree.keys().any(|k| k.entity_id == key.entity_id);

            let mut stats = self.stats.write();
            stats.total_entries = tree.len();
            if !entity_still_exists {
                stats.unique_entities = stats.unique_entities.saturating_sub(1);
            }

            *self.dirty.write() = true;
        }

        result
    }

    /// Get current index statistics.
    pub fn stats(&self) -> IndexStats {
        self.stats.read().clone()
    }

    /// Get the total number of entries.
    pub fn len(&self) -> usize {
        self.tree.read().len()
    }

    /// Check if the index is empty.
    pub fn is_empty(&self) -> bool {
        self.tree.read().is_empty()
    }

    /// Check if the index has unsaved changes.
    pub fn is_dirty(&self) -> bool {
        *self.dirty.read()
    }

    /// Save the index if it has unsaved changes.
    ///
    /// Returns `true` if a save was performed, `false` otherwise.
    pub fn sync_if_dirty(&self) -> TemporalResult<bool> {
        if self.is_dirty() {
            self.save()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Clear all entries from the index.
    pub fn clear(&self) {
        let mut tree = self.tree.write();
        tree.clear();

        let mut stats = self.stats.write();
        stats.total_entries = 0;
        stats.unique_entities = 0;

        *self.dirty.write() = true;
    }

    /// Get an iterator over all entities in the index.
    pub fn entities(&self) -> Vec<Uuid> {
        self.tree
            .read()
            .keys()
            .map(|k| k.entity_id)
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect()
    }
}

impl Default for TemporalIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TemporalIndex {
    fn drop(&mut self) {
        if self.is_dirty() && self.path.is_some() {
            let _ = self.save();
        }
    }
}

/// Index entry for backward compatibility with simple checkpoint ID lookups.
#[derive(Debug, Clone)]
pub struct TemporalIndexEntry {
    /// Checkpoint ID.
    pub checkpoint_id: CheckpointId,
    /// Timestamp of the checkpoint.
    pub timestamp: Timestamp,
}

/// Trait for temporal index storage implementations.
///
/// Allows different storage backends (in-memory, file-based, LSM-tree, etc.).
pub trait TemporalIndexStorage: Send + Sync {
    /// Insert an index entry.
    fn insert_entry(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
        checkpoint_id: CheckpointId,
    ) -> TemporalResult<()>;

    /// Find checkpoint at or before timestamp.
    fn find_at(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
    ) -> TemporalResult<Option<CheckpointId>>;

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

/// In-memory implementation of TemporalIndexStorage.
pub struct InMemoryIndexStorage {
    index: TemporalIndex,
}

impl InMemoryIndexStorage {
    /// Create a new in-memory index storage.
    pub fn new() -> Self {
        Self {
            index: TemporalIndex::new(),
        }
    }
}

impl Default for InMemoryIndexStorage {
    fn default() -> Self {
        Self::new()
    }
}

impl TemporalIndexStorage for InMemoryIndexStorage {
    fn insert_entry(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
        checkpoint_id: CheckpointId,
    ) -> TemporalResult<()> {
        let key = TemporalIndexKey::new(entity_id, timestamp);
        let value = TemporalIndexValue::new(
            CheckpointLocation::new(0, 0, 0), // Placeholder location
            checkpoint_id.as_u64(),
        );
        self.index.insert(key, value);
        Ok(())
    }

    fn find_at(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
    ) -> TemporalResult<Option<CheckpointId>> {
        Ok(self
            .index
            .get_at_or_before(entity_id, timestamp)
            .map(|(_, v)| CheckpointId::new(v.checkpoint_id)))
    }

    fn find_range(
        &self,
        entity_id: Uuid,
        start: Timestamp,
        end: Timestamp,
    ) -> TemporalResult<Vec<CheckpointId>> {
        Ok(self
            .index
            .get_range(entity_id, start, end)
            .into_iter()
            .map(|(_, v)| CheckpointId::new(v.checkpoint_id))
            .collect())
    }

    fn remove_entry(&self, entity_id: Uuid, timestamp: Timestamp) -> TemporalResult<()> {
        let key = TemporalIndexKey::new(entity_id, timestamp);
        self.index.remove(&key);
        Ok(())
    }
}

/// File-based implementation of TemporalIndexStorage.
pub struct FileIndexStorage {
    index: TemporalIndex,
}

impl FileIndexStorage {
    /// Open or create a file-based index storage.
    pub fn open(path: impl AsRef<Path>) -> TemporalResult<Self> {
        Ok(Self {
            index: TemporalIndex::open(path)?,
        })
    }

    /// Force a save of the index to disk.
    pub fn save(&self) -> TemporalResult<()> {
        self.index.save()
    }

    /// Get the underlying index for direct access.
    pub fn index(&self) -> &TemporalIndex {
        &self.index
    }
}

impl TemporalIndexStorage for FileIndexStorage {
    fn insert_entry(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
        checkpoint_id: CheckpointId,
    ) -> TemporalResult<()> {
        let key = TemporalIndexKey::new(entity_id, timestamp);
        let value = TemporalIndexValue::new(
            CheckpointLocation::new(0, 0, 0), // Placeholder location
            checkpoint_id.as_u64(),
        );
        self.index.insert(key, value);
        Ok(())
    }

    fn find_at(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
    ) -> TemporalResult<Option<CheckpointId>> {
        Ok(self
            .index
            .get_at_or_before(entity_id, timestamp)
            .map(|(_, v)| CheckpointId::new(v.checkpoint_id)))
    }

    fn find_range(
        &self,
        entity_id: Uuid,
        start: Timestamp,
        end: Timestamp,
    ) -> TemporalResult<Vec<CheckpointId>> {
        Ok(self
            .index
            .get_range(entity_id, start, end)
            .into_iter()
            .map(|(_, v)| CheckpointId::new(v.checkpoint_id))
            .collect())
    }

    fn remove_entry(&self, entity_id: Uuid, timestamp: Timestamp) -> TemporalResult<()> {
        let key = TemporalIndexKey::new(entity_id, timestamp);
        self.index.remove(&key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_temporal_index_key_new() {
        let entity_id = Uuid::new_v4();
        let timestamp = Timestamp::from_millis(1000);
        let key = TemporalIndexKey::new(entity_id, timestamp);

        assert_eq!(key.entity_id, entity_id);
        assert_eq!(key.timestamp, timestamp);
    }

    #[test]
    fn test_temporal_index_key_encode_decode() {
        let entity_id = Uuid::new_v4();
        let timestamp = Timestamp::from_millis(1704067200000);
        let key = TemporalIndexKey::new(entity_id, timestamp);

        let bytes = key.encode();
        let restored = TemporalIndexKey::decode(&bytes);

        assert_eq!(restored.entity_id, entity_id);
        assert_eq!(restored.timestamp, timestamp);
    }

    #[test]
    fn test_temporal_index_key_entity_bounds() {
        let entity_id = Uuid::new_v4();

        let min_key = TemporalIndexKey::entity_min(entity_id);
        assert_eq!(min_key.entity_id, entity_id);
        assert_eq!(min_key.timestamp, Timestamp::MIN);

        let max_key = TemporalIndexKey::entity_max(entity_id);
        assert_eq!(max_key.entity_id, entity_id);
        assert_eq!(max_key.timestamp, Timestamp::MAX);
    }

    #[test]
    fn test_temporal_index_key_ordering_same_entity() {
        let entity_id = Uuid::new_v4();
        let k1 = TemporalIndexKey::new(entity_id, Timestamp::from_millis(100));
        let k2 = TemporalIndexKey::new(entity_id, Timestamp::from_millis(200));
        let k3 = TemporalIndexKey::new(entity_id, Timestamp::from_millis(300));

        assert!(k1 < k2);
        assert!(k2 < k3);
        assert!(k1 < k3);
    }

    #[test]
    fn test_temporal_index_key_ordering_different_entities() {
        let entity1 = Uuid::from_u128(1);
        let entity2 = Uuid::from_u128(2);

        let k1 = TemporalIndexKey::new(entity1, Timestamp::from_millis(100));
        let k2 = TemporalIndexKey::new(entity1, Timestamp::from_millis(200));
        let k3 = TemporalIndexKey::new(entity2, Timestamp::from_millis(50));

        assert!(k1 < k2);
        assert!(k2 < k3); // entity2 > entity1
    }

    #[test]
    fn test_temporal_index_value_new() {
        let location = CheckpointLocation::new(1, 1024, 256);
        let value = TemporalIndexValue::new(location, 42);

        assert_eq!(value.location, location);
        assert_eq!(value.checkpoint_id, 42);
    }

    #[test]
    fn test_temporal_index_value_encode_decode() {
        let location = CheckpointLocation::new(42, 8192, 512);
        let value = TemporalIndexValue::new(location, 123);

        let bytes = value.encode();
        let restored = TemporalIndexValue::decode(&bytes);

        assert_eq!(restored.location.file_id, 42);
        assert_eq!(restored.location.offset, 8192);
        assert_eq!(restored.location.length, 512);
        assert_eq!(restored.checkpoint_id, 123);
    }

    #[test]
    fn test_temporal_index_new() {
        let index = TemporalIndex::new();
        assert!(index.is_empty());
        assert_eq!(index.len(), 0);
    }

    #[test]
    fn test_temporal_index_insert_get() {
        let index = TemporalIndex::new();

        let entity_id = Uuid::new_v4();
        let key = TemporalIndexKey::new(entity_id, Timestamp::from_millis(1000));
        let value = TemporalIndexValue::new(CheckpointLocation::new(1, 0, 100), 1);

        index.insert(key, value);

        let result = index.get(&key).unwrap();
        assert_eq!(result.checkpoint_id, 1);
    }

    #[test]
    fn test_temporal_index_get_at_or_before() {
        let index = TemporalIndex::new();
        let entity_id = Uuid::new_v4();

        for i in [1000i64, 2000, 3000] {
            let key = TemporalIndexKey::new(entity_id, Timestamp::from_millis(i));
            let value = TemporalIndexValue::new(
                CheckpointLocation::new(1, i as u64, 100),
                i as u64,
            );
            index.insert(key, value);
        }

        // Query between two timestamps
        let (key, value) = index
            .get_at_or_before(entity_id, Timestamp::from_millis(2500))
            .unwrap();

        assert_eq!(key.timestamp.as_millis(), 2000);
        assert_eq!(value.checkpoint_id, 2000);

        // Query at exact timestamp
        let (key, value) = index
            .get_at_or_before(entity_id, Timestamp::from_millis(2000))
            .unwrap();

        assert_eq!(key.timestamp.as_millis(), 2000);
        assert_eq!(value.checkpoint_id, 2000);

        // Query before first timestamp
        let result = index.get_at_or_before(entity_id, Timestamp::from_millis(500));
        assert!(result.is_none());
    }

    #[test]
    fn test_temporal_index_get_range() {
        let index = TemporalIndex::new();
        let entity_id = Uuid::new_v4();

        for i in 0..10 {
            let key = TemporalIndexKey::new(entity_id, Timestamp::from_millis(i * 1000));
            let value =
                TemporalIndexValue::new(CheckpointLocation::new(1, i as u64, 100), i as u64);
            index.insert(key, value);
        }

        let results = index.get_range(
            entity_id,
            Timestamp::from_millis(2000),
            Timestamp::from_millis(7000),
        );

        assert_eq!(results.len(), 5); // 2000, 3000, 4000, 5000, 6000
    }

    #[test]
    fn test_temporal_index_get_entity_history() {
        let index = TemporalIndex::new();
        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let key = TemporalIndexKey::new(entity_id, Timestamp::from_millis(i * 1000));
            let value =
                TemporalIndexValue::new(CheckpointLocation::new(1, i as u64, 100), i as u64);
            index.insert(key, value);
        }

        let history = index.get_entity_history(entity_id);
        assert_eq!(history.len(), 5);

        // Verify order
        for (i, (key, value)) in history.iter().enumerate() {
            assert_eq!(key.timestamp.as_millis(), i as i64 * 1000);
            assert_eq!(value.checkpoint_id, i as u64);
        }
    }

    #[test]
    fn test_temporal_index_get_latest() {
        let index = TemporalIndex::new();
        let entity_id = Uuid::new_v4();

        for i in [1000i64, 2000, 3000] {
            let key = TemporalIndexKey::new(entity_id, Timestamp::from_millis(i));
            let value =
                TemporalIndexValue::new(CheckpointLocation::new(1, i as u64, 100), i as u64);
            index.insert(key, value);
        }

        let (key, value) = index.get_latest(entity_id).unwrap();
        assert_eq!(key.timestamp.as_millis(), 3000);
        assert_eq!(value.checkpoint_id, 3000);
    }

    #[test]
    fn test_temporal_index_entity_count() {
        let index = TemporalIndex::new();
        let entity_id = Uuid::new_v4();

        assert_eq!(index.entity_count(entity_id), 0);

        for i in 0..5 {
            let key = TemporalIndexKey::new(entity_id, Timestamp::from_millis(i * 1000));
            let value =
                TemporalIndexValue::new(CheckpointLocation::new(1, i as u64, 100), i as u64);
            index.insert(key, value);
        }

        assert_eq!(index.entity_count(entity_id), 5);
    }

    #[test]
    fn test_temporal_index_remove() {
        let index = TemporalIndex::new();
        let entity_id = Uuid::new_v4();
        let key = TemporalIndexKey::new(entity_id, Timestamp::from_millis(1000));
        let value = TemporalIndexValue::new(CheckpointLocation::new(1, 0, 100), 1);

        index.insert(key, value);
        assert_eq!(index.len(), 1);

        let removed = index.remove(&key).unwrap();
        assert_eq!(removed.checkpoint_id, 1);
        assert!(index.is_empty());
    }

    #[test]
    fn test_temporal_index_stats() {
        let index = TemporalIndex::new();
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        // Insert entries
        for i in 0..3 {
            let key = TemporalIndexKey::new(entity1, Timestamp::from_millis(i * 1000));
            let value =
                TemporalIndexValue::new(CheckpointLocation::new(1, i as u64, 100), i as u64);
            index.insert(key, value);
        }

        for i in 0..2 {
            let key = TemporalIndexKey::new(entity2, Timestamp::from_millis(i * 1000));
            let value =
                TemporalIndexValue::new(CheckpointLocation::new(1, i as u64, 100), i as u64);
            index.insert(key, value);
        }

        // Perform some reads
        index.get(&TemporalIndexKey::new(entity1, Timestamp::from_millis(0)));
        index.get_at_or_before(entity1, Timestamp::from_millis(1500));

        // Perform a range scan
        index.get_range(entity1, Timestamp::from_millis(0), Timestamp::from_millis(5000));

        let stats = index.stats();
        assert_eq!(stats.total_entries, 5);
        assert_eq!(stats.unique_entities, 2);
        assert_eq!(stats.writes, 5);
        assert!(stats.reads >= 2);
        assert!(stats.range_scans >= 1);
    }

    #[test]
    fn test_temporal_index_dirty_flag() {
        let index = TemporalIndex::new();
        assert!(!index.is_dirty());

        let entity_id = Uuid::new_v4();
        let key = TemporalIndexKey::new(entity_id, Timestamp::from_millis(1000));
        let value = TemporalIndexValue::new(CheckpointLocation::new(1, 0, 100), 1);

        index.insert(key, value);
        assert!(index.is_dirty());
    }

    #[test]
    fn test_temporal_index_clear() {
        let index = TemporalIndex::new();
        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let key = TemporalIndexKey::new(entity_id, Timestamp::from_millis(i * 1000));
            let value =
                TemporalIndexValue::new(CheckpointLocation::new(1, i as u64, 100), i as u64);
            index.insert(key, value);
        }

        assert_eq!(index.len(), 5);

        index.clear();
        assert!(index.is_empty());
        assert!(index.is_dirty());
    }

    #[test]
    fn test_temporal_index_entities() {
        let index = TemporalIndex::new();
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();
        let entity3 = Uuid::new_v4();

        index.insert(
            TemporalIndexKey::new(entity1, Timestamp::from_millis(1000)),
            TemporalIndexValue::new(CheckpointLocation::new(1, 0, 100), 1),
        );
        index.insert(
            TemporalIndexKey::new(entity2, Timestamp::from_millis(1000)),
            TemporalIndexValue::new(CheckpointLocation::new(1, 0, 100), 2),
        );
        index.insert(
            TemporalIndexKey::new(entity3, Timestamp::from_millis(1000)),
            TemporalIndexValue::new(CheckpointLocation::new(1, 0, 100), 3),
        );

        let entities = index.entities();
        assert_eq!(entities.len(), 3);
        assert!(entities.contains(&entity1));
        assert!(entities.contains(&entity2));
        assert!(entities.contains(&entity3));
    }

    #[test]
    fn test_temporal_index_multiple_entities() {
        let index = TemporalIndex::new();
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        index.insert(
            TemporalIndexKey::new(entity1, Timestamp::from_millis(1000)),
            TemporalIndexValue::new(CheckpointLocation::new(1, 0, 100), 1),
        );
        index.insert(
            TemporalIndexKey::new(entity2, Timestamp::from_millis(1000)),
            TemporalIndexValue::new(CheckpointLocation::new(1, 0, 100), 2),
        );

        // Each entity has its own history
        let (_, v1) = index
            .get_at_or_before(entity1, Timestamp::from_millis(1500))
            .unwrap();
        let (_, v2) = index
            .get_at_or_before(entity2, Timestamp::from_millis(1500))
            .unwrap();

        assert_eq!(v1.checkpoint_id, 1);
        assert_eq!(v2.checkpoint_id, 2);
    }

    #[test]
    fn test_temporal_index_persistence() {
        let temp_dir = TempDir::new().unwrap();
        let path = temp_dir.path().join("test.idx");

        let entity_id = Uuid::new_v4();

        // Create and populate index
        {
            let index = TemporalIndex::open(&path).unwrap();

            for i in 0..5 {
                let key = TemporalIndexKey::new(entity_id, Timestamp::from_millis(i * 1000));
                let value =
                    TemporalIndexValue::new(CheckpointLocation::new(1, i as u64, 100), i as u64);
                index.insert(key, value);
            }

            index.save().unwrap();
        }

        // Reopen and verify
        {
            let index = TemporalIndex::open(&path).unwrap();
            assert_eq!(index.len(), 5);

            let history = index.get_entity_history(entity_id);
            assert_eq!(history.len(), 5);

            // Verify order and values
            for (i, (key, value)) in history.iter().enumerate() {
                assert_eq!(key.timestamp.as_millis(), i as i64 * 1000);
                assert_eq!(value.checkpoint_id, i as u64);
            }
        }
    }

    #[test]
    fn test_temporal_index_persistence_empty() {
        let temp_dir = TempDir::new().unwrap();
        let path = temp_dir.path().join("empty.idx");

        // Create empty index
        {
            let index = TemporalIndex::open(&path).unwrap();
            assert!(index.is_empty());
            index.save().unwrap();
        }

        // Reopen
        {
            let index = TemporalIndex::open(&path).unwrap();
            assert!(index.is_empty());
        }
    }

    #[test]
    fn test_temporal_index_sync_if_dirty() {
        let temp_dir = TempDir::new().unwrap();
        let path = temp_dir.path().join("sync.idx");

        let index = TemporalIndex::open(&path).unwrap();

        // Initially not dirty, no save needed
        assert!(!index.sync_if_dirty().unwrap());

        // Insert makes it dirty
        let entity_id = Uuid::new_v4();
        index.insert(
            TemporalIndexKey::new(entity_id, Timestamp::from_millis(1000)),
            TemporalIndexValue::new(CheckpointLocation::new(1, 0, 100), 1),
        );

        // Now dirty, should save
        assert!(index.sync_if_dirty().unwrap());
        assert!(!index.is_dirty());

        // No longer dirty
        assert!(!index.sync_if_dirty().unwrap());
    }

    #[test]
    fn test_in_memory_index_storage() {
        let storage = InMemoryIndexStorage::new();
        let entity_id = Uuid::new_v4();

        storage
            .insert_entry(entity_id, Timestamp::from_millis(1000), CheckpointId::new(1))
            .unwrap();
        storage
            .insert_entry(entity_id, Timestamp::from_millis(2000), CheckpointId::new(2))
            .unwrap();

        let result = storage
            .find_at(entity_id, Timestamp::from_millis(1500))
            .unwrap();
        assert_eq!(result, Some(CheckpointId::new(1)));

        let range = storage
            .find_range(
                entity_id,
                Timestamp::from_millis(0),
                Timestamp::from_millis(3000),
            )
            .unwrap();
        assert_eq!(range.len(), 2);

        storage
            .remove_entry(entity_id, Timestamp::from_millis(1000))
            .unwrap();
        let result = storage
            .find_at(entity_id, Timestamp::from_millis(1500))
            .unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_file_index_storage() {
        let temp_dir = TempDir::new().unwrap();
        let path = temp_dir.path().join("file_storage.idx");

        let entity_id = Uuid::new_v4();

        {
            let storage = FileIndexStorage::open(&path).unwrap();

            storage
                .insert_entry(entity_id, Timestamp::from_millis(1000), CheckpointId::new(1))
                .unwrap();
            storage
                .insert_entry(entity_id, Timestamp::from_millis(2000), CheckpointId::new(2))
                .unwrap();

            let result = storage
                .find_at(entity_id, Timestamp::from_millis(1500))
                .unwrap();
            assert_eq!(result, Some(CheckpointId::new(1)));

            storage.save().unwrap();
        }

        // Reopen and verify persistence
        {
            let storage = FileIndexStorage::open(&path).unwrap();

            let result = storage
                .find_at(entity_id, Timestamp::from_millis(1500))
                .unwrap();
            assert_eq!(result, Some(CheckpointId::new(1)));
        }
    }
}
