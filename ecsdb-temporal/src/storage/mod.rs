//! Checkpoint storage layer.
//!
//! This module provides persistent storage for checkpoints using a file-based
//! approach with a B-Tree index on (entity_id, timestamp) for efficient
//! temporal queries.
//!
//! # Storage Layout
//!
//! ```text
//! checkpoints/
//! ├── data/
//! │   ├── 0000000001.ckpt    # Checkpoint data files
//! │   ├── 0000000002.ckpt
//! │   └── ...
//! ├── index/
//! │   └── temporal.idx       # B-Tree index file
//! └── manifest.json          # Storage metadata
//! ```
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_temporal::storage::{FileCheckpointStorage, StorageConfig};
//! use ecsdb_temporal::checkpoint::CheckpointBuilder;
//! use uuid::Uuid;
//!
//! let storage = FileCheckpointStorage::new("./data/checkpoints", StorageConfig::default())?;
//! let entity_id = Uuid::new_v4();
//!
//! // Store a checkpoint
//! let checkpoint = CheckpointBuilder::new(entity_id)
//!     .component("Position", json!({"x": 10, "y": 20}))
//!     .build(storage.allocate_id());
//! storage.store(&checkpoint)?;
//!
//! // Query at a specific time
//! let state = storage.get_at(entity_id, Timestamp::now())?;
//! ```

pub mod index;

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::checkpoint::Checkpoint;
use crate::error::{CheckpointId, TemporalError, TemporalResult};
use crate::{TimeRange, Timestamp};

pub use index::{CheckpointLocation, TemporalKey};

/// Trait for checkpoint storage implementations.
pub trait CheckpointStorageTrait: Send + Sync {
    /// Store a checkpoint.
    fn store_checkpoint(&self, checkpoint: &Checkpoint) -> TemporalResult<CheckpointLocation>;

    /// Load a checkpoint by its location.
    fn load_checkpoint(&self, location: &CheckpointLocation) -> TemporalResult<Checkpoint>;

    /// Load a checkpoint by ID.
    fn load_checkpoint_by_id(&self, id: CheckpointId) -> TemporalResult<Option<Checkpoint>>;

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

    /// Get all checkpoints for an entity.
    fn get_history(&self, entity_id: Uuid) -> TemporalResult<Vec<Checkpoint>>;

    /// Allocate a new checkpoint ID.
    fn allocate_id(&self) -> CheckpointId;

    /// Get the total number of checkpoints.
    fn checkpoint_count(&self) -> usize;
}

/// Configuration for file-based checkpoint storage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageConfig {
    /// Maximum size of a single data file before rotation (bytes).
    pub max_file_size: u64,
    /// Whether to sync writes to disk immediately.
    pub sync_writes: bool,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            max_file_size: 64 * 1024 * 1024, // 64 MB
            sync_writes: true,
        }
    }
}

impl StorageConfig {
    /// Create a new storage config.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the maximum file size.
    pub fn with_max_file_size(mut self, size: u64) -> Self {
        self.max_file_size = size;
        self
    }

    /// Set whether to sync writes.
    pub fn with_sync_writes(mut self, sync: bool) -> Self {
        self.sync_writes = sync;
        self
    }
}

/// Statistics about checkpoint storage.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StorageStats {
    /// Total number of checkpoints stored.
    pub total_checkpoints: u64,
    /// Total bytes used by checkpoint data.
    pub total_bytes: u64,
    /// Number of data files.
    pub file_count: u64,
    /// Number of unique entities with checkpoints.
    pub entity_count: u64,
}

/// Internal representation of an open checkpoint data file.
struct CheckpointFile {
    file: File,
    id: u64,
    offset: u64,
}

/// Storage manifest containing metadata about the storage state.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StorageManifest {
    /// Next file ID to use.
    next_file_id: u64,
    /// Next checkpoint ID to allocate.
    next_checkpoint_id: u64,
    /// Configuration used.
    config: StorageConfig,
}

impl Default for StorageManifest {
    fn default() -> Self {
        Self {
            next_file_id: 1,
            next_checkpoint_id: 1,
            config: StorageConfig::default(),
        }
    }
}

/// File-based checkpoint storage with B-Tree index.
///
/// Stores checkpoints in numbered data files with a B-Tree index for efficient
/// temporal lookups. Supports point-in-time queries, range queries, and entity
/// history retrieval.
pub struct FileCheckpointStorage {
    base_path: PathBuf,
    index: RwLock<BTreeMap<TemporalKey, CheckpointLocation>>,
    id_index: RwLock<BTreeMap<CheckpointId, TemporalKey>>,
    current_file_id: AtomicU64,
    current_file: RwLock<Option<CheckpointFile>>,
    next_checkpoint_id: AtomicU64,
    config: StorageConfig,
    total_bytes: AtomicU64,
}

impl FileCheckpointStorage {
    /// Create a new file-based checkpoint storage.
    ///
    /// Creates the necessary directories if they don't exist and recovers
    /// any existing state from the manifest.
    pub fn new(base_path: impl AsRef<Path>, config: StorageConfig) -> TemporalResult<Self> {
        let base_path = base_path.as_ref().to_path_buf();

        // Create directory structure
        fs::create_dir_all(base_path.join("data"))
            .map_err(|e| TemporalError::StorageError(format!("Failed to create data dir: {}", e)))?;
        fs::create_dir_all(base_path.join("index"))
            .map_err(|e| TemporalError::StorageError(format!("Failed to create index dir: {}", e)))?;

        let storage = Self {
            base_path: base_path.clone(),
            index: RwLock::new(BTreeMap::new()),
            id_index: RwLock::new(BTreeMap::new()),
            current_file_id: AtomicU64::new(1),
            current_file: RwLock::new(None),
            next_checkpoint_id: AtomicU64::new(1),
            config,
            total_bytes: AtomicU64::new(0),
        };

        // Try to recover from manifest
        storage.recover()?;

        Ok(storage)
    }

    /// Store a checkpoint and return its location.
    pub fn store(&self, checkpoint: &Checkpoint) -> TemporalResult<CheckpointLocation> {
        let data = checkpoint.to_bytes()?;
        let length = data.len() as u32;

        let (file_id, offset) = self.write_data(&data)?;

        let location = CheckpointLocation::new(file_id, offset, length);
        let key = TemporalKey::new(checkpoint.entity_id, checkpoint.timestamp);

        // Update both indexes
        self.index.write().insert(key, location);
        self.id_index.write().insert(checkpoint.id, key);

        // Update total bytes
        self.total_bytes
            .fetch_add(length as u64, AtomicOrdering::Relaxed);

        Ok(location)
    }

    /// Load a checkpoint from its location.
    pub fn load(&self, location: &CheckpointLocation) -> TemporalResult<Checkpoint> {
        let data = self.read_data(location)?;
        Checkpoint::from_bytes(&data)
    }

    /// Get the checkpoint at or before the given timestamp for an entity.
    pub fn get_at(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
    ) -> TemporalResult<Option<Checkpoint>> {
        let key = TemporalKey::new(entity_id, timestamp);

        let index = self.index.read();

        // Find the largest key <= the query key for this entity
        let location = index
            .range(..=key)
            .rev()
            .find(|(k, _)| k.entity_id == entity_id)
            .map(|(_, loc)| *loc);

        drop(index);

        match location {
            Some(loc) => Ok(Some(self.load(&loc)?)),
            None => Ok(None),
        }
    }

    /// Get all checkpoints for an entity within a time range.
    pub fn get_range(
        &self,
        entity_id: Uuid,
        range: TimeRange,
    ) -> TemporalResult<Vec<Checkpoint>> {
        let start_key = TemporalKey::new(entity_id, range.start);
        let end_key = TemporalKey::new(entity_id, range.end);

        let index = self.index.read();

        let locations: Vec<CheckpointLocation> = index
            .range(start_key..end_key)
            .filter(|(k, _)| k.entity_id == entity_id)
            .map(|(_, loc)| *loc)
            .collect();

        drop(index);

        let mut checkpoints = Vec::with_capacity(locations.len());
        for loc in locations {
            checkpoints.push(self.load(&loc)?);
        }

        Ok(checkpoints)
    }

    /// Get the latest checkpoint for an entity.
    pub fn get_latest(&self, entity_id: Uuid) -> TemporalResult<Option<Checkpoint>> {
        let index = self.index.read();

        // Find the last key for this entity
        let location = index
            .iter()
            .rev()
            .find(|(k, _)| k.entity_id == entity_id)
            .map(|(_, loc)| *loc);

        drop(index);

        match location {
            Some(loc) => Ok(Some(self.load(&loc)?)),
            None => Ok(None),
        }
    }

    /// Get all checkpoints for an entity, ordered by timestamp.
    pub fn get_entity_history(&self, entity_id: Uuid) -> TemporalResult<Vec<Checkpoint>> {
        let index = self.index.read();

        let locations: Vec<CheckpointLocation> = index
            .iter()
            .filter(|(k, _)| k.entity_id == entity_id)
            .map(|(_, loc)| *loc)
            .collect();

        drop(index);

        let mut checkpoints = Vec::with_capacity(locations.len());
        for loc in locations {
            checkpoints.push(self.load(&loc)?);
        }

        Ok(checkpoints)
    }

    /// Allocate a new checkpoint ID.
    pub fn allocate_id(&self) -> CheckpointId {
        CheckpointId::new(
            self.next_checkpoint_id
                .fetch_add(1, AtomicOrdering::SeqCst),
        )
    }

    /// Get the total number of checkpoints.
    pub fn checkpoint_count(&self) -> usize {
        self.index.read().len()
    }

    /// Get the number of checkpoints for a specific entity.
    pub fn entity_checkpoint_count(&self, entity_id: Uuid) -> usize {
        self.index
            .read()
            .iter()
            .filter(|(k, _)| k.entity_id == entity_id)
            .count()
    }

    /// Get storage statistics.
    pub fn stats(&self) -> StorageStats {
        let index = self.index.read();

        let entity_count = index
            .keys()
            .map(|k| k.entity_id)
            .collect::<HashSet<_>>()
            .len();

        StorageStats {
            total_checkpoints: index.len() as u64,
            total_bytes: self.total_bytes.load(AtomicOrdering::Relaxed),
            file_count: self.current_file_id.load(AtomicOrdering::Relaxed),
            entity_count: entity_count as u64,
        }
    }

    /// Delete checkpoints for an entity before a given timestamp.
    pub fn delete_before(&self, entity_id: Uuid, timestamp: Timestamp) -> TemporalResult<usize> {
        let mut index = self.index.write();
        let mut id_index = self.id_index.write();

        let keys_to_remove: Vec<TemporalKey> = index
            .iter()
            .filter(|(k, _)| k.entity_id == entity_id && k.timestamp < timestamp)
            .map(|(k, _)| *k)
            .collect();

        let count = keys_to_remove.len();

        for key in &keys_to_remove {
            index.remove(key);
            // Also remove from ID index - find the checkpoint ID
            id_index.retain(|_, v| v != key);
        }

        Ok(count)
    }

    /// Write data to the current file, rotating if necessary.
    fn write_data(&self, data: &[u8]) -> TemporalResult<(u64, u64)> {
        let mut current_file = self.current_file.write();

        // Check if we need to create or rotate the file
        if current_file.is_none() || self.should_rotate(&current_file) {
            *current_file = Some(self.create_new_file()?);
        }

        let file = current_file.as_mut().unwrap();
        let offset = file.offset;

        file.file
            .write_all(data)
            .map_err(|e| TemporalError::StorageError(format!("Write failed: {}", e)))?;

        if self.config.sync_writes {
            file.file
                .sync_data()
                .map_err(|e| TemporalError::StorageError(format!("Sync failed: {}", e)))?;
        }

        file.offset += data.len() as u64;

        Ok((file.id, offset))
    }

    /// Read data from a specific location.
    fn read_data(&self, location: &CheckpointLocation) -> TemporalResult<Vec<u8>> {
        let path = self.data_file_path(location.file_id);

        let mut file = File::open(&path).map_err(|e| {
            TemporalError::StorageError(format!("Failed to open {}: {}", path.display(), e))
        })?;

        file.seek(SeekFrom::Start(location.offset)).map_err(|e| {
            TemporalError::StorageError(format!("Seek failed: {}", e))
        })?;

        let mut data = vec![0u8; location.length as usize];
        file.read_exact(&mut data).map_err(|e| {
            TemporalError::StorageError(format!("Read failed: {}", e))
        })?;

        Ok(data)
    }

    /// Check if the current file should be rotated.
    fn should_rotate(&self, current: &Option<CheckpointFile>) -> bool {
        match current {
            Some(file) => file.offset >= self.config.max_file_size,
            None => true,
        }
    }

    /// Create a new data file.
    fn create_new_file(&self) -> TemporalResult<CheckpointFile> {
        let file_id = self.current_file_id.fetch_add(1, AtomicOrdering::SeqCst);
        let path = self.data_file_path(file_id);

        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| {
                TemporalError::StorageError(format!("Failed to create {}: {}", path.display(), e))
            })?;

        Ok(CheckpointFile {
            file,
            id: file_id,
            offset: 0,
        })
    }

    /// Get the path to a data file.
    fn data_file_path(&self, file_id: u64) -> PathBuf {
        self.base_path
            .join("data")
            .join(format!("{:010}.ckpt", file_id))
    }

    /// Get the path to the manifest file.
    fn manifest_path(&self) -> PathBuf {
        self.base_path.join("manifest.json")
    }

    /// Recover state from the manifest and existing files.
    fn recover(&self) -> TemporalResult<()> {
        let manifest_path = self.manifest_path();

        if manifest_path.exists() {
            let content = fs::read_to_string(&manifest_path).map_err(|e| {
                TemporalError::StorageError(format!("Failed to read manifest: {}", e))
            })?;

            let manifest: StorageManifest = serde_json::from_str(&content).map_err(|e| {
                TemporalError::StorageError(format!("Failed to parse manifest: {}", e))
            })?;

            self.current_file_id
                .store(manifest.next_file_id, AtomicOrdering::SeqCst);
            self.next_checkpoint_id
                .store(manifest.next_checkpoint_id, AtomicOrdering::SeqCst);
        }

        Ok(())
    }

    /// Save the current state to the manifest.
    pub fn save_manifest(&self) -> TemporalResult<()> {
        let manifest = StorageManifest {
            next_file_id: self.current_file_id.load(AtomicOrdering::SeqCst),
            next_checkpoint_id: self.next_checkpoint_id.load(AtomicOrdering::SeqCst),
            config: self.config.clone(),
        };

        let content = serde_json::to_string_pretty(&manifest).map_err(|e| {
            TemporalError::StorageError(format!("Failed to serialize manifest: {}", e))
        })?;

        fs::write(self.manifest_path(), content).map_err(|e| {
            TemporalError::StorageError(format!("Failed to write manifest: {}", e))
        })?;

        Ok(())
    }

    /// Load a checkpoint by its ID.
    pub fn load_by_id(&self, id: CheckpointId) -> TemporalResult<Option<Checkpoint>> {
        let id_index = self.id_index.read();
        let key = id_index.get(&id).copied();
        drop(id_index);

        match key {
            Some(k) => {
                let index = self.index.read();
                let location = index.get(&k).copied();
                drop(index);

                match location {
                    Some(loc) => Ok(Some(self.load(&loc)?)),
                    None => Ok(None),
                }
            }
            None => Ok(None),
        }
    }
}

impl CheckpointStorageTrait for FileCheckpointStorage {
    fn store_checkpoint(&self, checkpoint: &Checkpoint) -> TemporalResult<CheckpointLocation> {
        self.store(checkpoint)
    }

    fn load_checkpoint(&self, location: &CheckpointLocation) -> TemporalResult<Checkpoint> {
        self.load(location)
    }

    fn load_checkpoint_by_id(&self, id: CheckpointId) -> TemporalResult<Option<Checkpoint>> {
        self.load_by_id(id)
    }

    fn find_checkpoint_at(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
    ) -> TemporalResult<Option<Checkpoint>> {
        self.get_at(entity_id, timestamp)
    }

    fn list_checkpoints(
        &self,
        entity_id: Uuid,
        start: Timestamp,
        end: Timestamp,
    ) -> TemporalResult<Vec<Checkpoint>> {
        let range = TimeRange::new(start, end)?;
        self.get_range(entity_id, range)
    }

    fn delete_before(&self, entity_id: Uuid, timestamp: Timestamp) -> TemporalResult<usize> {
        self.delete_before(entity_id, timestamp)
    }

    fn latest_checkpoint(&self, entity_id: Uuid) -> TemporalResult<Option<Checkpoint>> {
        self.get_latest(entity_id)
    }

    fn get_history(&self, entity_id: Uuid) -> TemporalResult<Vec<Checkpoint>> {
        self.get_entity_history(entity_id)
    }

    fn allocate_id(&self) -> CheckpointId {
        self.allocate_id()
    }

    fn checkpoint_count(&self) -> usize {
        self.checkpoint_count()
    }
}

/// In-memory checkpoint storage for testing.
#[derive(Debug, Default)]
pub struct InMemoryCheckpointStorage {
    index: RwLock<BTreeMap<TemporalKey, Checkpoint>>,
    id_index: RwLock<BTreeMap<CheckpointId, TemporalKey>>,
    next_id: AtomicU64,
}

impl InMemoryCheckpointStorage {
    /// Create a new in-memory storage.
    pub fn new() -> Self {
        Self {
            index: RwLock::new(BTreeMap::new()),
            id_index: RwLock::new(BTreeMap::new()),
            next_id: AtomicU64::new(1),
        }
    }
}

impl CheckpointStorageTrait for InMemoryCheckpointStorage {
    fn store_checkpoint(&self, checkpoint: &Checkpoint) -> TemporalResult<CheckpointLocation> {
        let key = TemporalKey::new(checkpoint.entity_id, checkpoint.timestamp);
        self.index.write().insert(key, checkpoint.clone());
        self.id_index.write().insert(checkpoint.id, key);
        Ok(CheckpointLocation::new(0, 0, 0))
    }

    fn load_checkpoint(&self, _location: &CheckpointLocation) -> TemporalResult<Checkpoint> {
        Err(TemporalError::StorageError(
            "InMemoryCheckpointStorage does not support load by location".to_string(),
        ))
    }

    fn load_checkpoint_by_id(&self, id: CheckpointId) -> TemporalResult<Option<Checkpoint>> {
        let id_index = self.id_index.read();
        let key = id_index.get(&id).copied();
        drop(id_index);

        match key {
            Some(k) => Ok(self.index.read().get(&k).cloned()),
            None => Ok(None),
        }
    }

    fn find_checkpoint_at(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
    ) -> TemporalResult<Option<Checkpoint>> {
        let key = TemporalKey::new(entity_id, timestamp);
        let index = self.index.read();

        Ok(index
            .range(..=key)
            .rev()
            .find(|(k, _)| k.entity_id == entity_id)
            .map(|(_, cp)| cp.clone()))
    }

    fn list_checkpoints(
        &self,
        entity_id: Uuid,
        start: Timestamp,
        end: Timestamp,
    ) -> TemporalResult<Vec<Checkpoint>> {
        let start_key = TemporalKey::new(entity_id, start);
        let end_key = TemporalKey::new(entity_id, end);

        Ok(self
            .index
            .read()
            .range(start_key..end_key)
            .filter(|(k, _)| k.entity_id == entity_id)
            .map(|(_, cp)| cp.clone())
            .collect())
    }

    fn delete_before(&self, entity_id: Uuid, timestamp: Timestamp) -> TemporalResult<usize> {
        let mut index = self.index.write();
        let mut id_index = self.id_index.write();

        let keys_to_remove: Vec<TemporalKey> = index
            .iter()
            .filter(|(k, _)| k.entity_id == entity_id && k.timestamp < timestamp)
            .map(|(k, _)| *k)
            .collect();

        let count = keys_to_remove.len();

        for key in &keys_to_remove {
            if let Some(cp) = index.remove(key) {
                id_index.remove(&cp.id);
            }
        }

        Ok(count)
    }

    fn latest_checkpoint(&self, entity_id: Uuid) -> TemporalResult<Option<Checkpoint>> {
        Ok(self
            .index
            .read()
            .iter()
            .rev()
            .find(|(k, _)| k.entity_id == entity_id)
            .map(|(_, cp)| cp.clone()))
    }

    fn get_history(&self, entity_id: Uuid) -> TemporalResult<Vec<Checkpoint>> {
        Ok(self
            .index
            .read()
            .iter()
            .filter(|(k, _)| k.entity_id == entity_id)
            .map(|(_, cp)| cp.clone())
            .collect())
    }

    fn allocate_id(&self) -> CheckpointId {
        CheckpointId::new(self.next_id.fetch_add(1, AtomicOrdering::SeqCst))
    }

    fn checkpoint_count(&self) -> usize {
        self.index.read().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::{CheckpointBuilder, EntitySnapshot};
    use tempfile::TempDir;

    #[test]
    fn test_storage_config_default() {
        let config = StorageConfig::default();
        assert_eq!(config.max_file_size, 64 * 1024 * 1024);
        assert!(config.sync_writes);
    }

    #[test]
    fn test_storage_config_builder() {
        let config = StorageConfig::new()
            .with_max_file_size(1024)
            .with_sync_writes(false);

        assert_eq!(config.max_file_size, 1024);
        assert!(!config.sync_writes);
    }

    #[test]
    fn test_file_storage_store_and_load() {
        let temp_dir = TempDir::new().unwrap();
        let storage =
            FileCheckpointStorage::new(temp_dir.path(), StorageConfig::default()).unwrap();

        let entity_id = Uuid::new_v4();
        let checkpoint = CheckpointBuilder::new(entity_id)
            .component("Test", serde_json::json!({"value": 42}))
            .build(storage.allocate_id());

        let location = storage.store(&checkpoint).unwrap();
        let loaded = storage.load(&location).unwrap();

        assert_eq!(loaded.entity_id, entity_id);
        assert!(loaded.has_component("Test"));
    }

    #[test]
    fn test_file_storage_get_at_timestamp() {
        let temp_dir = TempDir::new().unwrap();
        let storage =
            FileCheckpointStorage::new(temp_dir.path(), StorageConfig::default()).unwrap();

        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Value", serde_json::json!({"v": i}))
                .build(storage.allocate_id());
            storage.store(&cp).unwrap();
        }

        // Query at 2500ms should return checkpoint at 2000ms
        let cp = storage
            .get_at(entity_id, Timestamp::from_millis(2500))
            .unwrap()
            .unwrap();
        assert_eq!(cp.get_component("Value").unwrap()["v"], 2);

        // Query at 0ms should return checkpoint at 0ms
        let cp = storage
            .get_at(entity_id, Timestamp::from_millis(0))
            .unwrap()
            .unwrap();
        assert_eq!(cp.get_component("Value").unwrap()["v"], 0);

        // Query before any checkpoint should return None
        let cp = storage.get_at(entity_id, Timestamp::from_millis(-1)).unwrap();
        assert!(cp.is_none());
    }

    #[test]
    fn test_file_storage_get_range() {
        let temp_dir = TempDir::new().unwrap();
        let storage =
            FileCheckpointStorage::new(temp_dir.path(), StorageConfig::default()).unwrap();

        let entity_id = Uuid::new_v4();

        for i in 0..10 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .build(storage.allocate_id());
            storage.store(&cp).unwrap();
        }

        let range =
            TimeRange::new(Timestamp::from_millis(2000), Timestamp::from_millis(7000)).unwrap();

        let checkpoints = storage.get_range(entity_id, range).unwrap();
        assert_eq!(checkpoints.len(), 5); // 2000, 3000, 4000, 5000, 6000
    }

    #[test]
    fn test_file_storage_get_latest() {
        let temp_dir = TempDir::new().unwrap();
        let storage =
            FileCheckpointStorage::new(temp_dir.path(), StorageConfig::default()).unwrap();

        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Value", serde_json::json!({"v": i}))
                .build(storage.allocate_id());
            storage.store(&cp).unwrap();
        }

        let latest = storage.get_latest(entity_id).unwrap().unwrap();
        assert_eq!(latest.get_component("Value").unwrap()["v"], 4);
    }

    #[test]
    fn test_file_storage_get_history() {
        let temp_dir = TempDir::new().unwrap();
        let storage =
            FileCheckpointStorage::new(temp_dir.path(), StorageConfig::default()).unwrap();

        let entity_id = Uuid::new_v4();

        for i in 0..3 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .build(storage.allocate_id());
            storage.store(&cp).unwrap();
        }

        let history = storage.get_entity_history(entity_id).unwrap();
        assert_eq!(history.len(), 3);
    }

    #[test]
    fn test_file_storage_multiple_entities() {
        let temp_dir = TempDir::new().unwrap();
        let storage =
            FileCheckpointStorage::new(temp_dir.path(), StorageConfig::default()).unwrap();

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        for i in 0..3 {
            let cp1 = CheckpointBuilder::new(entity1)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Entity", serde_json::json!({"id": 1}))
                .build(storage.allocate_id());
            storage.store(&cp1).unwrap();

            let cp2 = CheckpointBuilder::new(entity2)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Entity", serde_json::json!({"id": 2}))
                .build(storage.allocate_id());
            storage.store(&cp2).unwrap();
        }

        assert_eq!(storage.checkpoint_count(), 6);
        assert_eq!(storage.entity_checkpoint_count(entity1), 3);
        assert_eq!(storage.entity_checkpoint_count(entity2), 3);

        let latest1 = storage.get_latest(entity1).unwrap().unwrap();
        assert_eq!(latest1.get_component("Entity").unwrap()["id"], 1);

        let latest2 = storage.get_latest(entity2).unwrap().unwrap();
        assert_eq!(latest2.get_component("Entity").unwrap()["id"], 2);
    }

    #[test]
    fn test_file_storage_stats() {
        let temp_dir = TempDir::new().unwrap();
        let storage =
            FileCheckpointStorage::new(temp_dir.path(), StorageConfig::default()).unwrap();

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity1)
                .timestamp(Timestamp::from_millis(i * 1000))
                .build(storage.allocate_id());
            storage.store(&cp).unwrap();
        }

        for i in 0..3 {
            let cp = CheckpointBuilder::new(entity2)
                .timestamp(Timestamp::from_millis(i * 1000))
                .build(storage.allocate_id());
            storage.store(&cp).unwrap();
        }

        let stats = storage.stats();
        assert_eq!(stats.total_checkpoints, 8);
        assert_eq!(stats.entity_count, 2);
        assert!(stats.total_bytes > 0);
    }

    #[test]
    fn test_file_storage_delete_before() {
        let temp_dir = TempDir::new().unwrap();
        let storage =
            FileCheckpointStorage::new(temp_dir.path(), StorageConfig::default()).unwrap();

        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .build(storage.allocate_id());
            storage.store(&cp).unwrap();
        }

        assert_eq!(storage.checkpoint_count(), 5);

        let deleted = storage
            .delete_before(entity_id, Timestamp::from_millis(3000))
            .unwrap();
        assert_eq!(deleted, 3); // 0, 1000, 2000

        assert_eq!(storage.checkpoint_count(), 2); // 3000, 4000
    }

    #[test]
    fn test_file_storage_load_by_id() {
        let temp_dir = TempDir::new().unwrap();
        let storage =
            FileCheckpointStorage::new(temp_dir.path(), StorageConfig::default()).unwrap();

        let entity_id = Uuid::new_v4();
        let id = storage.allocate_id();
        let checkpoint = CheckpointBuilder::new(entity_id)
            .component("Test", serde_json::json!({"value": 42}))
            .build(id);

        storage.store(&checkpoint).unwrap();

        let loaded = storage.load_by_id(id).unwrap().unwrap();
        assert_eq!(loaded.id, id);
        assert_eq!(loaded.entity_id, entity_id);

        let not_found = storage.load_by_id(CheckpointId::new(999)).unwrap();
        assert!(not_found.is_none());
    }

    #[test]
    fn test_file_storage_file_rotation() {
        let temp_dir = TempDir::new().unwrap();
        let config = StorageConfig::new().with_max_file_size(100); // Very small for testing
        let storage = FileCheckpointStorage::new(temp_dir.path(), config).unwrap();

        let entity_id = Uuid::new_v4();

        // Store enough checkpoints to trigger rotation
        for i in 0..10 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Data", serde_json::json!({"large": "x".repeat(50)}))
                .build(storage.allocate_id());
            storage.store(&cp).unwrap();
        }

        let stats = storage.stats();
        assert!(stats.file_count > 1);

        // Verify we can still read all checkpoints
        let history = storage.get_entity_history(entity_id).unwrap();
        assert_eq!(history.len(), 10);
    }

    #[test]
    fn test_in_memory_storage_store_and_load() {
        let storage = InMemoryCheckpointStorage::new();
        let entity_id = Uuid::new_v4();

        let checkpoint = Checkpoint::new(
            storage.allocate_id(),
            entity_id,
            Timestamp::from_millis(1000),
            EntitySnapshot::new(),
        );

        storage.store_checkpoint(&checkpoint).unwrap();
        let loaded = storage.load_checkpoint_by_id(checkpoint.id).unwrap();

        assert!(loaded.is_some());
        assert_eq!(loaded.unwrap().id, checkpoint.id);
    }

    #[test]
    fn test_in_memory_storage_find_at() {
        let storage = InMemoryCheckpointStorage::new();
        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Value", serde_json::json!({"v": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp).unwrap();
        }

        let found = storage
            .find_checkpoint_at(entity_id, Timestamp::from_millis(2500))
            .unwrap()
            .unwrap();
        assert_eq!(found.get_component("Value").unwrap()["v"], 2);
    }

    #[test]
    fn test_in_memory_storage_latest() {
        let storage = InMemoryCheckpointStorage::new();
        let entity_id = Uuid::new_v4();

        for i in 0..3 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Value", serde_json::json!({"v": i}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp).unwrap();
        }

        let latest = storage.latest_checkpoint(entity_id).unwrap().unwrap();
        assert_eq!(latest.get_component("Value").unwrap()["v"], 2);
    }

    #[test]
    fn test_in_memory_storage_delete_before() {
        let storage = InMemoryCheckpointStorage::new();
        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp).unwrap();
        }

        let deleted = storage
            .delete_before(entity_id, Timestamp::from_millis(3000))
            .unwrap();
        assert_eq!(deleted, 3);
        assert_eq!(storage.checkpoint_count(), 2);
    }

    #[test]
    fn test_temporal_key_ordering() {
        let entity1 = Uuid::from_u128(1);
        let entity2 = Uuid::from_u128(2);

        let k1 = TemporalKey::new(entity1, Timestamp::from_millis(100));
        let k2 = TemporalKey::new(entity1, Timestamp::from_millis(200));
        let k3 = TemporalKey::new(entity2, Timestamp::from_millis(50));

        assert!(k1 < k2);
        assert!(k2 < k3);
    }
}
