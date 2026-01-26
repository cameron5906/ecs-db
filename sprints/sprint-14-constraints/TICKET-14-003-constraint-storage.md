# TICKET-14-003: Constraint Storage

## Metadata
- **Sprint:** 14
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-14-001
- **Blocks:** TICKET-14-005, TICKET-14-011

## Description
Implement persistent storage for constraint definitions. Constraints must survive system restarts and be loaded during initialization. The storage layer handles serialization, indexing by component for fast lookup, and maintains consistency between constraint metadata and the constraint index.

## Acceptance Criteria
- [ ] `ConstraintStore` for persistent constraint storage
- [ ] Efficient lookup by constraint ID
- [ ] Efficient lookup by component name
- [ ] Atomic create/update/delete operations
- [ ] Recovery from storage on startup
- [ ] Compaction for removed constraints
- [ ] Write-ahead logging integration

## Technical Details

### Data Structures
```rust
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use parking_lot::RwLock;

use crate::constraint::{
    ConstraintError, ConstraintId, ConstraintStatus, UniqueConstraint,
};

/// Configuration for constraint storage
#[derive(Debug, Clone)]
pub struct ConstraintStorageConfig {
    /// Directory for constraint files
    pub data_dir: PathBuf,
    /// Enable write-ahead logging
    pub wal_enabled: bool,
    /// Sync mode for writes
    pub sync_on_write: bool,
    /// Maximum constraints per file (for sharding)
    pub max_constraints_per_file: usize,
}

impl Default for ConstraintStorageConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("data/constraints"),
            wal_enabled: true,
            sync_on_write: true,
            max_constraints_per_file: 1000,
        }
    }
}

/// Storage record for a constraint
#[derive(Debug, Clone)]
struct StorageRecord {
    /// The constraint data
    constraint: UniqueConstraint,
    /// File offset where this record is stored
    offset: u64,
    /// Record size in bytes
    size: u32,
    /// Whether this record is deleted (tombstone)
    deleted: bool,
}

/// In-memory index for fast lookups
struct ConstraintIndex {
    /// Constraints by ID
    by_id: HashMap<ConstraintId, StorageRecord>,
    /// Constraint IDs by component
    by_component: HashMap<String, HashSet<ConstraintId>>,
    /// Constraint ID by name (names are unique)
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
            .or_insert_with(HashSet::new)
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
}

/// Persistent storage for constraints
pub struct ConstraintStore {
    config: ConstraintStorageConfig,
    index: RwLock<ConstraintIndex>,
    data_file: RwLock<Option<File>>,
    wal_file: RwLock<Option<File>>,
    /// Number of deleted records (for compaction decisions)
    deleted_count: RwLock<usize>,
}

impl ConstraintStore {
    /// Create a new constraint store
    pub fn new(config: ConstraintStorageConfig) -> Result<Self, ConstraintError> {
        std::fs::create_dir_all(&config.data_dir)
            .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

        let store = Self {
            config,
            index: RwLock::new(ConstraintIndex::new()),
            data_file: RwLock::new(None),
            wal_file: RwLock::new(None),
            deleted_count: RwLock::new(0),
        };

        store.open_files()?;
        store.recover()?;

        Ok(store)
    }

    /// Open storage files
    fn open_files(&self) -> Result<(), ConstraintError> {
        let data_path = self.config.data_dir.join("constraints.dat");
        let wal_path = self.config.data_dir.join("constraints.wal");

        let data_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(&data_path)
            .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

        *self.data_file.write() = Some(data_file);

        if self.config.wal_enabled {
            let wal_file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .append(true)
                .open(&wal_path)
                .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

            *self.wal_file.write() = Some(wal_file);
        }

        Ok(())
    }

    /// Recover state from storage
    fn recover(&self) -> Result<(), ConstraintError> {
        self.recover_from_data_file()?;
        if self.config.wal_enabled {
            self.recover_from_wal()?;
        }
        Ok(())
    }

    fn recover_from_data_file(&self) -> Result<(), ConstraintError> {
        let mut file_guard = self.data_file.write();
        let file = file_guard.as_mut().ok_or_else(|| {
            ConstraintError::SerializationFailed("Data file not open".to_string())
        })?;

        file.seek(SeekFrom::Start(0))
            .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

        let mut reader = BufReader::new(file);
        let mut index = self.index.write();
        let mut offset = 0u64;
        let mut deleted_count = 0usize;

        loop {
            let mut len_buf = [0u8; 4];
            match reader.read_exact(&mut len_buf) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(ConstraintError::DeserializationFailed(e.to_string())),
            }

            let record_len = u32::from_le_bytes(len_buf);

            let mut deleted_buf = [0u8; 1];
            reader
                .read_exact(&mut deleted_buf)
                .map_err(|e| ConstraintError::DeserializationFailed(e.to_string()))?;
            let deleted = deleted_buf[0] != 0;

            let mut data = vec![0u8; (record_len - 5) as usize];
            reader
                .read_exact(&mut data)
                .map_err(|e| ConstraintError::DeserializationFailed(e.to_string()))?;

            if !deleted {
                let constraint = UniqueConstraint::from_bytes(&data)?;
                index.insert(StorageRecord {
                    constraint,
                    offset,
                    size: record_len,
                    deleted: false,
                });
            } else {
                deleted_count += 1;
            }

            offset += record_len as u64;
        }

        *self.deleted_count.write() = deleted_count;
        Ok(())
    }

    fn recover_from_wal(&self) -> Result<(), ConstraintError> {
        Ok(())
    }

    /// Store a new constraint
    pub fn store(&self, constraint: &UniqueConstraint) -> Result<(), ConstraintError> {
        let mut index = self.index.write();

        if index.name_exists(&constraint.name) {
            return Err(ConstraintError::AlreadyExists(constraint.name.clone()));
        }

        let data = constraint.to_bytes()?;
        let offset = self.append_record(&data, false)?;

        index.insert(StorageRecord {
            constraint: constraint.clone(),
            offset,
            size: (data.len() + 5) as u32,
            deleted: false,
        });

        Ok(())
    }

    /// Update a constraint
    pub fn update(&self, constraint: &UniqueConstraint) -> Result<(), ConstraintError> {
        let mut index = self.index.write();

        if !index.contains(constraint.id) {
            return Err(ConstraintError::NotFound(constraint.id));
        }

        index.remove(constraint.id);

        let data = constraint.to_bytes()?;
        let offset = self.append_record(&data, false)?;

        index.insert(StorageRecord {
            constraint: constraint.clone(),
            offset,
            size: (data.len() + 5) as u32,
            deleted: false,
        });

        *self.deleted_count.write() += 1;

        Ok(())
    }

    /// Delete a constraint
    pub fn delete(&self, id: ConstraintId) -> Result<UniqueConstraint, ConstraintError> {
        let mut index = self.index.write();

        let record = index.remove(id).ok_or(ConstraintError::NotFound(id))?;

        self.mark_deleted(record.offset)?;
        *self.deleted_count.write() += 1;

        Ok(record.constraint)
    }

    /// Get a constraint by ID
    pub fn get(&self, id: ConstraintId) -> Option<UniqueConstraint> {
        self.index.read().get(id).cloned()
    }

    /// Get a constraint by name
    pub fn get_by_name(&self, name: &str) -> Option<UniqueConstraint> {
        self.index.read().get_by_name(name).cloned()
    }

    /// Get constraints for a component
    pub fn get_by_component(&self, component: &str) -> Vec<UniqueConstraint> {
        self.index
            .read()
            .get_by_component(component)
            .into_iter()
            .cloned()
            .collect()
    }

    /// Get all constraints
    pub fn all(&self) -> Vec<UniqueConstraint> {
        self.index.read().all().into_iter().cloned().collect()
    }

    /// Check if constraint exists
    pub fn exists(&self, id: ConstraintId) -> bool {
        self.index.read().contains(id)
    }

    /// Check if name exists
    pub fn name_exists(&self, name: &str) -> bool {
        self.index.read().name_exists(name)
    }

    /// Get total constraint count
    pub fn count(&self) -> usize {
        self.index.read().len()
    }

    /// Append a record to the data file
    fn append_record(&self, data: &[u8], deleted: bool) -> Result<u64, ConstraintError> {
        let mut file_guard = self.data_file.write();
        let file = file_guard.as_mut().ok_or_else(|| {
            ConstraintError::SerializationFailed("Data file not open".to_string())
        })?;

        let offset = file
            .seek(SeekFrom::End(0))
            .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

        let record_len = (data.len() + 5) as u32;

        file.write_all(&record_len.to_le_bytes())
            .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

        file.write_all(&[if deleted { 1 } else { 0 }])
            .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

        file.write_all(data)
            .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

        if self.config.sync_on_write {
            file.sync_data()
                .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;
        }

        Ok(offset)
    }

    /// Mark a record as deleted
    fn mark_deleted(&self, offset: u64) -> Result<(), ConstraintError> {
        let mut file_guard = self.data_file.write();
        let file = file_guard.as_mut().ok_or_else(|| {
            ConstraintError::SerializationFailed("Data file not open".to_string())
        })?;

        file.seek(SeekFrom::Start(offset + 4))
            .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

        file.write_all(&[1])
            .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

        if self.config.sync_on_write {
            file.sync_data()
                .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;
        }

        Ok(())
    }

    /// Check if compaction is needed
    pub fn needs_compaction(&self) -> bool {
        let deleted = *self.deleted_count.read();
        let total = self.count() + deleted;
        total > 0 && (deleted as f64 / total as f64) > 0.5
    }

    /// Compact the data file
    pub fn compact(&self) -> Result<CompactionStats, ConstraintError> {
        let index = self.index.read();
        let constraints: Vec<UniqueConstraint> = index.all().into_iter().cloned().collect();
        drop(index);

        let temp_path = self.config.data_dir.join("constraints.dat.tmp");

        {
            let temp_file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(true)
                .open(&temp_path)
                .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

            let mut writer = BufWriter::new(temp_file);

            for constraint in &constraints {
                let data = constraint.to_bytes()?;
                let record_len = (data.len() + 5) as u32;

                writer
                    .write_all(&record_len.to_le_bytes())
                    .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;
                writer
                    .write_all(&[0])
                    .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;
                writer
                    .write_all(&data)
                    .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;
            }

            writer
                .flush()
                .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;
        }

        let data_path = self.config.data_dir.join("constraints.dat");

        *self.data_file.write() = None;

        std::fs::rename(&temp_path, &data_path)
            .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

        self.open_files()?;

        let deleted = *self.deleted_count.read();
        *self.deleted_count.write() = 0;

        self.recover()?;

        Ok(CompactionStats {
            records_removed: deleted,
            records_kept: constraints.len(),
        })
    }
}

/// Statistics from compaction
#[derive(Debug, Clone)]
pub struct CompactionStats {
    pub records_removed: usize,
    pub records_kept: usize,
}
```

### Implementation Notes
- Append-only log format for durability
- In-memory index rebuilt from log on startup
- Deleted records marked but not removed until compaction
- Compaction rewrites file without deleted records
- WAL integration for crash recovery (placeholder)
- Sync on write ensures durability at cost of performance
- Consider adding checksums for data integrity

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/constraint/store.rs` | Create | ConstraintStore implementation |
| `ecsdb-storage/src/constraint/mod.rs` | Create | Constraint storage module |

## Testing Requirements
- [ ] Unit tests for store/retrieve operations
- [ ] Unit tests for update operations
- [ ] Unit tests for delete operations
- [ ] Unit tests for recovery from file
- [ ] Unit tests for compaction
- [ ] Unit tests for index lookups
- [ ] Crash recovery simulation tests
- [ ] Concurrent access tests

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
