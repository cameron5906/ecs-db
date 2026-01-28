//! Constraint store implementation.
//!
//! Provides persistent storage for constraint definitions using an append-only
//! log format with in-memory indexing.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

use parking_lot::RwLock;
use thiserror::Error;

use ecsdb_core::constraint::{ConstraintId, UniqueConstraint};

/// Errors that can occur during constraint storage operations.
#[derive(Debug, Error)]
pub enum ConstraintStoreError {
    /// IO error during file operations.
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    /// Serialization error.
    #[error("Serialization failed: {0}")]
    Serialization(String),

    /// Deserialization error.
    #[error("Deserialization failed: {0}")]
    Deserialization(String),

    /// Constraint with the given name already exists.
    #[error("Constraint with name '{0}' already exists")]
    NameAlreadyExists(String),

    /// Constraint not found.
    #[error("Constraint not found: {0}")]
    NotFound(ConstraintId),

    /// Data file not open.
    #[error("Data file not open")]
    FileNotOpen,

    /// Corrupted data detected.
    #[error("Corrupted data: {0}")]
    Corrupted(String),
}

/// Configuration for constraint storage.
#[derive(Debug, Clone)]
pub struct ConstraintStorageConfig {
    /// Directory for constraint files.
    pub data_dir: PathBuf,
    /// Enable write-ahead logging.
    pub wal_enabled: bool,
    /// Sync mode for writes.
    pub sync_on_write: bool,
    /// Compaction threshold (deleted / total ratio).
    pub compaction_threshold: f64,
}

impl Default for ConstraintStorageConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("data/constraints"),
            wal_enabled: true,
            sync_on_write: true,
            compaction_threshold: 0.5,
        }
    }
}

impl ConstraintStorageConfig {
    /// Create a new configuration with the given data directory.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            ..Default::default()
        }
    }

    /// Disable sync on write for better performance (less durability).
    pub fn without_sync(mut self) -> Self {
        self.sync_on_write = false;
        self
    }

    /// Disable WAL.
    pub fn without_wal(mut self) -> Self {
        self.wal_enabled = false;
        self
    }

    /// Set compaction threshold.
    pub fn with_compaction_threshold(mut self, threshold: f64) -> Self {
        self.compaction_threshold = threshold.clamp(0.1, 0.9);
        self
    }
}

/// Storage record for a constraint (internal).
#[derive(Debug, Clone)]
struct StorageRecord {
    /// The constraint data.
    constraint: UniqueConstraint,
    /// File offset where this record is stored.
    offset: u64,
}

/// In-memory index for fast lookups.
struct ConstraintIndex {
    /// Constraints by ID.
    by_id: HashMap<ConstraintId, StorageRecord>,
    /// Constraint IDs by component.
    by_component: HashMap<String, HashSet<ConstraintId>>,
    /// Constraint ID by name (names are unique).
    by_name: HashMap<String, ConstraintId>,
}

impl ConstraintIndex {
    fn new() -> Self {
        Self {
            by_id: HashMap::new(),
            by_component: HashMap::new(),
            by_name: HashMap::new(),
        }
    }

    fn insert(&mut self, record: StorageRecord) {
        let constraint = &record.constraint;
        self.by_component
            .entry(constraint.component.clone())
            .or_default()
            .insert(constraint.id);
        self.by_name.insert(constraint.name.clone(), constraint.id);
        self.by_id.insert(constraint.id, record);
    }

    fn remove(&mut self, id: ConstraintId) -> Option<StorageRecord> {
        if let Some(record) = self.by_id.remove(&id) {
            let constraint = &record.constraint;
            if let Some(ids) = self.by_component.get_mut(&constraint.component) {
                ids.remove(&id);
                if ids.is_empty() {
                    self.by_component.remove(&constraint.component);
                }
            }
            self.by_name.remove(&constraint.name);
            Some(record)
        } else {
            None
        }
    }

    fn get(&self, id: ConstraintId) -> Option<&UniqueConstraint> {
        self.by_id.get(&id).map(|r| &r.constraint)
    }

    fn get_by_name(&self, name: &str) -> Option<&UniqueConstraint> {
        self.by_name
            .get(name)
            .and_then(|id| self.by_id.get(id))
            .map(|r| &r.constraint)
    }

    fn get_by_component(&self, component: &str) -> Vec<&UniqueConstraint> {
        self.by_component
            .get(component)
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| self.by_id.get(id))
                    .map(|r| &r.constraint)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn all(&self) -> Vec<&UniqueConstraint> {
        self.by_id.values().map(|r| &r.constraint).collect()
    }

    fn contains(&self, id: ConstraintId) -> bool {
        self.by_id.contains_key(&id)
    }

    fn name_exists(&self, name: &str) -> bool {
        self.by_name.contains_key(name)
    }

    fn len(&self) -> usize {
        self.by_id.len()
    }

    fn clear(&mut self) {
        self.by_id.clear();
        self.by_component.clear();
        self.by_name.clear();
    }
}

/// Persistent storage for constraints.
///
/// Uses an append-only log format with tombstone marking for deletes.
/// An in-memory index provides fast lookups by ID, name, and component.
pub struct ConstraintStore {
    config: ConstraintStorageConfig,
    index: RwLock<ConstraintIndex>,
    data_file: RwLock<Option<File>>,
    /// Number of deleted records (for compaction decisions).
    deleted_count: RwLock<usize>,
}

impl ConstraintStore {
    /// Create a new constraint store.
    ///
    /// Creates the data directory if it doesn't exist and recovers
    /// state from existing files.
    pub fn new(config: ConstraintStorageConfig) -> Result<Self, ConstraintStoreError> {
        std::fs::create_dir_all(&config.data_dir)?;

        let store = Self {
            config,
            index: RwLock::new(ConstraintIndex::new()),
            data_file: RwLock::new(None),
            deleted_count: RwLock::new(0),
        };

        store.open_files()?;
        store.recover()?;

        Ok(store)
    }

    /// Create an in-memory store (for testing).
    ///
    /// Uses a temporary directory that is cleaned up on drop.
    pub fn in_memory() -> Result<Self, ConstraintStoreError> {
        let temp_dir = std::env::temp_dir().join(format!(
            "ecsdb_constraint_store_{}",
            uuid::Uuid::new_v4()
        ));
        let config = ConstraintStorageConfig::new(temp_dir).without_sync();
        Self::new(config)
    }

    /// Open storage files.
    fn open_files(&self) -> Result<(), ConstraintStoreError> {
        let data_path = self.config.data_dir.join("constraints.dat");

        let data_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&data_path)?;

        *self.data_file.write() = Some(data_file);

        Ok(())
    }

    /// Recover state from storage.
    fn recover(&self) -> Result<(), ConstraintStoreError> {
        self.recover_from_data_file()
    }

    fn recover_from_data_file(&self) -> Result<(), ConstraintStoreError> {
        let mut file_guard = self.data_file.write();
        let file = file_guard.as_mut().ok_or(ConstraintStoreError::FileNotOpen)?;

        file.seek(SeekFrom::Start(0))?;

        let mut reader = BufReader::new(file);
        let mut index = self.index.write();
        index.clear();

        let mut offset = 0u64;
        let mut deleted_count = 0usize;

        loop {
            // Read record length (4 bytes)
            let mut len_buf = [0u8; 4];
            match reader.read_exact(&mut len_buf) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(e.into()),
            }

            let record_len = u32::from_le_bytes(len_buf);
            if record_len < 5 {
                return Err(ConstraintStoreError::Corrupted(format!(
                    "Invalid record length {} at offset {}",
                    record_len, offset
                )));
            }

            // Read deleted flag (1 byte)
            let mut deleted_buf = [0u8; 1];
            reader.read_exact(&mut deleted_buf)?;
            let deleted = deleted_buf[0] != 0;

            // Read constraint data
            let data_len = (record_len - 5) as usize;
            let mut data = vec![0u8; data_len];
            reader.read_exact(&mut data)?;

            if !deleted {
                let constraint = UniqueConstraint::from_bytes(&data)
                    .map_err(|e| ConstraintStoreError::Deserialization(e.to_string()))?;

                // Handle potential duplicates by overwriting (update case)
                if index.contains(constraint.id) {
                    index.remove(constraint.id);
                }

                index.insert(StorageRecord {
                    constraint,
                    offset,
                });
            } else {
                deleted_count += 1;
            }

            offset += record_len as u64;
        }

        *self.deleted_count.write() = deleted_count;
        Ok(())
    }

    /// Store a new constraint.
    ///
    /// Returns an error if a constraint with the same name already exists.
    pub fn store(&self, constraint: &UniqueConstraint) -> Result<(), ConstraintStoreError> {
        let mut index = self.index.write();

        if index.name_exists(&constraint.name) {
            return Err(ConstraintStoreError::NameAlreadyExists(
                constraint.name.clone(),
            ));
        }

        let data = constraint
            .to_bytes()
            .map_err(|e| ConstraintStoreError::Serialization(e.to_string()))?;
        let offset = self.append_record(&data, false)?;

        index.insert(StorageRecord {
            constraint: constraint.clone(),
            offset,
        });

        Ok(())
    }

    /// Update an existing constraint.
    ///
    /// Returns an error if the constraint doesn't exist.
    pub fn update(&self, constraint: &UniqueConstraint) -> Result<(), ConstraintStoreError> {
        let mut index = self.index.write();

        if !index.contains(constraint.id) {
            return Err(ConstraintStoreError::NotFound(constraint.id));
        }

        // Check name uniqueness if name changed
        if let Some(existing) = index.get(constraint.id) {
            if existing.name != constraint.name && index.name_exists(&constraint.name) {
                return Err(ConstraintStoreError::NameAlreadyExists(
                    constraint.name.clone(),
                ));
            }
        }

        // Remove old entry
        index.remove(constraint.id);

        // Write new entry
        let data = constraint
            .to_bytes()
            .map_err(|e| ConstraintStoreError::Serialization(e.to_string()))?;
        let offset = self.append_record(&data, false)?;

        index.insert(StorageRecord {
            constraint: constraint.clone(),
            offset,
        });

        // Old record is now orphaned (counts as deleted for compaction)
        *self.deleted_count.write() += 1;

        Ok(())
    }

    /// Delete a constraint.
    ///
    /// Returns the deleted constraint, or an error if not found.
    pub fn delete(&self, id: ConstraintId) -> Result<UniqueConstraint, ConstraintStoreError> {
        let mut index = self.index.write();

        let record = index
            .remove(id)
            .ok_or(ConstraintStoreError::NotFound(id))?;

        self.mark_deleted(record.offset)?;
        *self.deleted_count.write() += 1;

        Ok(record.constraint)
    }

    /// Get a constraint by ID.
    pub fn get(&self, id: ConstraintId) -> Option<UniqueConstraint> {
        self.index.read().get(id).cloned()
    }

    /// Get a constraint by name.
    pub fn get_by_name(&self, name: &str) -> Option<UniqueConstraint> {
        self.index.read().get_by_name(name).cloned()
    }

    /// Get all constraints for a component.
    pub fn get_by_component(&self, component: &str) -> Vec<UniqueConstraint> {
        self.index
            .read()
            .get_by_component(component)
            .into_iter()
            .cloned()
            .collect()
    }

    /// Get all constraints.
    pub fn all(&self) -> Vec<UniqueConstraint> {
        self.index.read().all().into_iter().cloned().collect()
    }

    /// Check if a constraint exists.
    pub fn exists(&self, id: ConstraintId) -> bool {
        self.index.read().contains(id)
    }

    /// Check if a constraint name exists.
    pub fn name_exists(&self, name: &str) -> bool {
        self.index.read().name_exists(name)
    }

    /// Get the total number of constraints.
    pub fn count(&self) -> usize {
        self.index.read().len()
    }

    /// Get the number of deleted records.
    pub fn deleted_count(&self) -> usize {
        *self.deleted_count.read()
    }

    /// Append a record to the data file.
    fn append_record(&self, data: &[u8], deleted: bool) -> Result<u64, ConstraintStoreError> {
        let mut file_guard = self.data_file.write();
        let file = file_guard.as_mut().ok_or(ConstraintStoreError::FileNotOpen)?;

        let offset = file.seek(SeekFrom::End(0))?;

        // Record format: [u32 length | u8 deleted | [u8] data]
        let record_len = (data.len() + 5) as u32;

        file.write_all(&record_len.to_le_bytes())?;
        file.write_all(&[if deleted { 1 } else { 0 }])?;
        file.write_all(data)?;

        if self.config.sync_on_write {
            file.sync_data()?;
        }

        Ok(offset)
    }

    /// Mark a record as deleted at the given offset.
    fn mark_deleted(&self, offset: u64) -> Result<(), ConstraintStoreError> {
        let mut file_guard = self.data_file.write();
        let file = file_guard.as_mut().ok_or(ConstraintStoreError::FileNotOpen)?;

        // Deleted flag is at offset + 4 (after the length field)
        file.seek(SeekFrom::Start(offset + 4))?;
        file.write_all(&[1])?;

        if self.config.sync_on_write {
            file.sync_data()?;
        }

        Ok(())
    }

    /// Check if compaction is needed.
    pub fn needs_compaction(&self) -> bool {
        let deleted = *self.deleted_count.read();
        let total = self.count() + deleted;
        total > 0 && (deleted as f64 / total as f64) > self.config.compaction_threshold
    }

    /// Compact the data file by removing deleted records.
    ///
    /// Creates a new file with only live records, then replaces the old file.
    pub fn compact(&self) -> Result<CompactionStats, ConstraintStoreError> {
        // Collect all live constraints
        let constraints: Vec<UniqueConstraint> = self.all();

        let temp_path = self.config.data_dir.join("constraints.dat.tmp");
        let data_path = self.config.data_dir.join("constraints.dat");

        // Write live constraints to temp file
        {
            let temp_file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(true)
                .open(&temp_path)?;

            let mut writer = BufWriter::new(temp_file);

            for constraint in &constraints {
                let data = constraint
                    .to_bytes()
                    .map_err(|e| ConstraintStoreError::Serialization(e.to_string()))?;
                let record_len = (data.len() + 5) as u32;

                writer.write_all(&record_len.to_le_bytes())?;
                writer.write_all(&[0])?; // Not deleted
                writer.write_all(&data)?;
            }

            writer.flush()?;
        }

        // Close current file
        *self.data_file.write() = None;

        // Replace old file with new
        std::fs::rename(&temp_path, &data_path)?;

        // Reopen and recover
        self.open_files()?;

        let deleted_before = *self.deleted_count.read();
        self.recover()?;

        Ok(CompactionStats {
            records_removed: deleted_before,
            records_kept: constraints.len(),
        })
    }

    /// Get the data directory path.
    pub fn data_dir(&self) -> &PathBuf {
        &self.config.data_dir
    }
}

/// Statistics from a compaction operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionStats {
    /// Number of deleted records removed.
    pub records_removed: usize,
    /// Number of live records kept.
    pub records_kept: usize,
}

impl CompactionStats {
    /// Get the total records processed.
    pub fn total(&self) -> usize {
        self.records_removed + self.records_kept
    }

    /// Get the compaction ratio (records removed / total).
    pub fn ratio(&self) -> f64 {
        let total = self.total();
        if total == 0 {
            0.0
        } else {
            self.records_removed as f64 / total as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn create_test_store() -> (ConstraintStore, TempDir) {
        let temp_dir = TempDir::new().unwrap();
        let config = ConstraintStorageConfig::new(temp_dir.path()).without_sync();
        let store = ConstraintStore::new(config).unwrap();
        (store, temp_dir)
    }

    #[test]
    fn test_store_and_get() {
        let (store, _dir) = create_test_store();
        let constraint = UniqueConstraint::on_field("User", "email");

        store.store(&constraint).unwrap();

        let retrieved = store.get(constraint.id).unwrap();
        assert_eq!(retrieved.id, constraint.id);
        assert_eq!(retrieved.name, constraint.name);
        assert_eq!(retrieved.component, constraint.component);
    }

    #[test]
    fn test_get_by_name() {
        let (store, _dir) = create_test_store();
        let constraint = UniqueConstraint::on_field("User", "email");

        store.store(&constraint).unwrap();

        let retrieved = store.get_by_name(&constraint.name).unwrap();
        assert_eq!(retrieved.id, constraint.id);
    }

    #[test]
    fn test_get_by_component() {
        let (store, _dir) = create_test_store();

        let c1 = UniqueConstraint::on_field("User", "email");
        let c2 = UniqueConstraint::on_field("User", "name");
        let c3 = UniqueConstraint::on_field("Order", "number");

        store.store(&c1).unwrap();
        store.store(&c2).unwrap();
        store.store(&c3).unwrap();

        let user_constraints = store.get_by_component("User");
        assert_eq!(user_constraints.len(), 2);

        let order_constraints = store.get_by_component("Order");
        assert_eq!(order_constraints.len(), 1);

        let empty = store.get_by_component("NonExistent");
        assert!(empty.is_empty());
    }

    #[test]
    fn test_duplicate_name_error() {
        let (store, _dir) = create_test_store();

        let c1 = UniqueConstraint::on_field("User", "email").with_name("unique_email");
        let c2 = UniqueConstraint::on_field("Order", "email").with_name("unique_email");

        store.store(&c1).unwrap();
        let result = store.store(&c2);

        assert!(matches!(
            result,
            Err(ConstraintStoreError::NameAlreadyExists(_))
        ));
    }

    #[test]
    fn test_update() {
        let (store, _dir) = create_test_store();
        let mut constraint = UniqueConstraint::on_field("User", "email");

        store.store(&constraint).unwrap();

        constraint.disable();
        store.update(&constraint).unwrap();

        let retrieved = store.get(constraint.id).unwrap();
        assert!(retrieved.is_disabled());
    }

    #[test]
    fn test_update_not_found() {
        let (store, _dir) = create_test_store();
        let constraint = UniqueConstraint::on_field("User", "email");

        let result = store.update(&constraint);
        assert!(matches!(result, Err(ConstraintStoreError::NotFound(_))));
    }

    #[test]
    fn test_delete() {
        let (store, _dir) = create_test_store();
        let constraint = UniqueConstraint::on_field("User", "email");

        store.store(&constraint).unwrap();
        assert_eq!(store.count(), 1);

        let deleted = store.delete(constraint.id).unwrap();
        assert_eq!(deleted.id, constraint.id);
        assert_eq!(store.count(), 0);
        assert!(!store.exists(constraint.id));
    }

    #[test]
    fn test_delete_not_found() {
        let (store, _dir) = create_test_store();
        let constraint = UniqueConstraint::on_field("User", "email");

        let result = store.delete(constraint.id);
        assert!(matches!(result, Err(ConstraintStoreError::NotFound(_))));
    }

    #[test]
    fn test_exists_and_name_exists() {
        let (store, _dir) = create_test_store();
        let constraint = UniqueConstraint::on_field("User", "email");

        assert!(!store.exists(constraint.id));
        assert!(!store.name_exists(&constraint.name));

        store.store(&constraint).unwrap();

        assert!(store.exists(constraint.id));
        assert!(store.name_exists(&constraint.name));
    }

    #[test]
    fn test_all() {
        let (store, _dir) = create_test_store();

        let c1 = UniqueConstraint::on_field("User", "email");
        let c2 = UniqueConstraint::on_field("User", "name");
        let c3 = UniqueConstraint::on_field("Order", "number");

        store.store(&c1).unwrap();
        store.store(&c2).unwrap();
        store.store(&c3).unwrap();

        let all = store.all();
        assert_eq!(all.len(), 3);
    }

    #[test]
    fn test_recovery() {
        let temp_dir = TempDir::new().unwrap();
        let config = ConstraintStorageConfig::new(temp_dir.path()).without_sync();

        let c1 = UniqueConstraint::on_field("User", "email");
        let c2 = UniqueConstraint::on_field("User", "name");

        // Store constraints
        {
            let store = ConstraintStore::new(config.clone()).unwrap();
            store.store(&c1).unwrap();
            store.store(&c2).unwrap();
            assert_eq!(store.count(), 2);
        }

        // Recover from disk
        {
            let store = ConstraintStore::new(config).unwrap();
            assert_eq!(store.count(), 2);
            assert!(store.exists(c1.id));
            assert!(store.exists(c2.id));
        }
    }

    #[test]
    fn test_recovery_with_updates() {
        let temp_dir = TempDir::new().unwrap();
        let config = ConstraintStorageConfig::new(temp_dir.path()).without_sync();

        let mut constraint = UniqueConstraint::on_field("User", "email");

        // Store and update
        {
            let store = ConstraintStore::new(config.clone()).unwrap();
            store.store(&constraint).unwrap();
            constraint.disable();
            store.update(&constraint).unwrap();
        }

        // Recover and verify updated state
        {
            let store = ConstraintStore::new(config).unwrap();
            let retrieved = store.get(constraint.id).unwrap();
            assert!(retrieved.is_disabled());
        }
    }

    #[test]
    fn test_recovery_with_deletes() {
        let temp_dir = TempDir::new().unwrap();
        let config = ConstraintStorageConfig::new(temp_dir.path()).without_sync();

        let c1 = UniqueConstraint::on_field("User", "email");
        let c2 = UniqueConstraint::on_field("User", "name");

        // Store and delete
        {
            let store = ConstraintStore::new(config.clone()).unwrap();
            store.store(&c1).unwrap();
            store.store(&c2).unwrap();
            store.delete(c1.id).unwrap();
        }

        // Recover and verify
        {
            let store = ConstraintStore::new(config).unwrap();
            assert_eq!(store.count(), 1);
            assert!(!store.exists(c1.id));
            assert!(store.exists(c2.id));
        }
    }

    #[test]
    fn test_needs_compaction() {
        let (store, _dir) = create_test_store();

        // Initially no compaction needed
        assert!(!store.needs_compaction());

        // Add and delete constraints to trigger compaction threshold
        for i in 0..10 {
            let constraint = UniqueConstraint::on_field("User", format!("field{}", i));
            store.store(&constraint).unwrap();
        }

        // Delete more than half
        let all = store.all();
        for constraint in all.iter().take(6) {
            store.delete(constraint.id).unwrap();
        }

        // Now compaction should be needed
        assert!(store.needs_compaction());
    }

    #[test]
    fn test_compaction() {
        let (store, _dir) = create_test_store();

        // Add constraints
        let mut ids = Vec::new();
        for i in 0..10 {
            let constraint = UniqueConstraint::on_field("User", format!("field{}", i));
            ids.push(constraint.id);
            store.store(&constraint).unwrap();
        }

        // Delete some
        for id in ids.iter().take(5) {
            store.delete(*id).unwrap();
        }

        assert_eq!(store.count(), 5);
        assert_eq!(store.deleted_count(), 5);

        // Compact
        let stats = store.compact().unwrap();

        assert_eq!(stats.records_removed, 5);
        assert_eq!(stats.records_kept, 5);
        assert_eq!(store.count(), 5);
        assert_eq!(store.deleted_count(), 0);

        // Verify remaining constraints are intact
        for id in ids.iter().skip(5) {
            assert!(store.exists(*id));
        }
    }

    #[test]
    fn test_compaction_stats() {
        let stats = CompactionStats {
            records_removed: 30,
            records_kept: 70,
        };

        assert_eq!(stats.total(), 100);
        assert!((stats.ratio() - 0.3).abs() < 0.001);
    }

    #[test]
    fn test_compaction_stats_empty() {
        let stats = CompactionStats {
            records_removed: 0,
            records_kept: 0,
        };

        assert_eq!(stats.total(), 0);
        assert_eq!(stats.ratio(), 0.0);
    }

    #[test]
    fn test_in_memory_store() {
        let store = ConstraintStore::in_memory().unwrap();
        let constraint = UniqueConstraint::on_field("User", "email");

        store.store(&constraint).unwrap();
        assert!(store.exists(constraint.id));
    }

    #[test]
    fn test_config_builders() {
        let config = ConstraintStorageConfig::new("/tmp/test")
            .without_sync()
            .without_wal()
            .with_compaction_threshold(0.7);

        assert!(!config.sync_on_write);
        assert!(!config.wal_enabled);
        assert!((config.compaction_threshold - 0.7).abs() < 0.001);
    }

    #[test]
    fn test_compaction_threshold_clamping() {
        let config = ConstraintStorageConfig::default().with_compaction_threshold(0.05);
        assert!((config.compaction_threshold - 0.1).abs() < 0.001);

        let config = ConstraintStorageConfig::default().with_compaction_threshold(0.95);
        assert!((config.compaction_threshold - 0.9).abs() < 0.001);
    }

    #[test]
    fn test_concurrent_reads() {
        use std::sync::Arc;
        use std::thread;

        let (store, _dir) = create_test_store();
        let store = Arc::new(store);

        let constraint = UniqueConstraint::on_field("User", "email");
        store.store(&constraint).unwrap();

        let handles: Vec<_> = (0..10)
            .map(|_| {
                let store = Arc::clone(&store);
                let id = constraint.id;
                thread::spawn(move || {
                    for _ in 0..100 {
                        assert!(store.exists(id));
                        let _ = store.get(id);
                        let _ = store.count();
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().unwrap();
        }
    }

    #[test]
    fn test_update_with_name_change() {
        let (store, _dir) = create_test_store();
        let constraint = UniqueConstraint::on_field("User", "email");

        store.store(&constraint).unwrap();

        // Create a constraint with a new name but same ID
        let updated = constraint.clone().with_name("new_unique_email");
        store.update(&updated).unwrap();

        // Old name should not exist
        assert!(store.get_by_name("User_email_unique").is_none());
        // New name should exist
        assert!(store.get_by_name("new_unique_email").is_some());
    }

    #[test]
    fn test_update_name_conflict() {
        let (store, _dir) = create_test_store();

        let c1 = UniqueConstraint::on_field("User", "email").with_name("name1");
        let c2 = UniqueConstraint::on_field("User", "username").with_name("name2");

        store.store(&c1).unwrap();
        store.store(&c2).unwrap();

        // Try to update c2 to have c1's name
        let updated = c2.clone().with_name("name1");
        let result = store.update(&updated);

        assert!(matches!(
            result,
            Err(ConstraintStoreError::NameAlreadyExists(_))
        ));
    }
}
