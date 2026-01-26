# TICKET-06-009: Bitmap Index Persistence

## Summary
Implement persistence layer for bitmap indexes including serialization, checkpointing, and recovery.

## Priority
**High** - Required for durability

## Estimated Effort
**5 Story Points** (2-3 days)

## Dependencies
- TICKET-06-007 (Component Bitmap Index)
- TICKET-05-006 (Disk Manager)

## Description

Bitmap indexes need to be persisted to survive restarts. This ticket implements:
- Efficient serialization using RoaringBitmap's native format
- Incremental updates (dirty tracking)
- Checkpoint creation
- Recovery from checkpoints
- WAL integration for atomicity

### Storage Strategy

| Approach | Pros | Cons |
|----------|------|------|
| Full snapshot | Simple, consistent | Slow for large indexes |
| Incremental | Fast updates | Complex recovery |
| WAL-based | Atomic, crash-safe | Storage overhead |

We use a hybrid: periodic snapshots with WAL for recent changes.

### File Layout

```
index/
├── bitmap/
│   ├── bitmap_meta.idx      # Metadata (component list, stats)
│   ├── bitmap_data.idx      # Serialized bitmaps
│   └── bitmap_wal/          # Write-ahead log for changes
│       ├── 00000001.wal
│       └── 00000002.wal
```

## Technical Specification

### File Location
`ecsdb-index/src/bitmap/persistence.rs`

### Implementation

```rust
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::collections::HashMap;

use crate::bitmap::component::{ComponentBitmapIndex, ComponentBitmap, ComponentId, EntityId};
use crate::traits::IndexError;

/// Magic number for bitmap index files
const BITMAP_MAGIC: &[u8; 8] = b"ECSBITM1";

/// File format version
const BITMAP_VERSION: u32 = 1;

/// WAL record types
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WalRecordType {
    /// Add entity to component bitmap
    Add = 1,
    /// Remove entity from component bitmap
    Remove = 2,
    /// Clear entire component bitmap
    Clear = 3,
    /// Checkpoint marker
    Checkpoint = 10,
}

/// A single WAL record
#[derive(Debug, Clone)]
pub struct BitmapWalRecord {
    pub record_type: WalRecordType,
    pub component_id: ComponentId,
    pub entity_id: EntityId,
    pub timestamp: u64,
}

impl BitmapWalRecord {
    pub fn add(component_id: ComponentId, entity_id: EntityId) -> Self {
        Self {
            record_type: WalRecordType::Add,
            component_id,
            entity_id,
            timestamp: Self::current_timestamp(),
        }
    }

    pub fn remove(component_id: ComponentId, entity_id: EntityId) -> Self {
        Self {
            record_type: WalRecordType::Remove,
            component_id,
            entity_id,
            timestamp: Self::current_timestamp(),
        }
    }

    fn current_timestamp() -> u64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
    }

    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(21);
        buf.push(self.record_type as u8);
        buf.extend_from_slice(&self.component_id.to_le_bytes());
        buf.extend_from_slice(&self.entity_id.to_le_bytes());
        buf.extend_from_slice(&self.timestamp.to_le_bytes());
        buf
    }

    pub fn deserialize(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 21 {
            return Err(IndexError::DeserializationError("Record too short".into()));
        }

        let record_type = match data[0] {
            1 => WalRecordType::Add,
            2 => WalRecordType::Remove,
            3 => WalRecordType::Clear,
            10 => WalRecordType::Checkpoint,
            _ => return Err(IndexError::DeserializationError("Invalid record type".into())),
        };

        Ok(Self {
            record_type,
            component_id: u32::from_le_bytes(data[1..5].try_into().unwrap()),
            entity_id: u64::from_le_bytes(data[5..13].try_into().unwrap()),
            timestamp: u64::from_le_bytes(data[13..21].try_into().unwrap()),
        })
    }
}

/// Configuration for bitmap persistence
#[derive(Debug, Clone)]
pub struct BitmapPersistenceConfig {
    /// Base directory for index files
    pub base_dir: PathBuf,
    /// Maximum WAL size before forcing checkpoint
    pub max_wal_size: usize,
    /// Sync after each write
    pub sync_on_write: bool,
}

impl Default for BitmapPersistenceConfig {
    fn default() -> Self {
        Self {
            base_dir: PathBuf::from("./index/bitmap"),
            max_wal_size: 64 * 1024 * 1024, // 64MB
            sync_on_write: false,
        }
    }
}

/// Bitmap index persistence manager
pub struct BitmapPersistence {
    config: BitmapPersistenceConfig,
    /// Current WAL file
    wal_file: Option<BufWriter<File>>,
    /// WAL sequence number
    wal_sequence: u64,
    /// Bytes written to current WAL
    wal_bytes: usize,
    /// Last checkpoint timestamp
    last_checkpoint: u64,
}

impl BitmapPersistence {
    /// Create a new persistence manager
    pub fn new(config: BitmapPersistenceConfig) -> Result<Self, IndexError> {
        fs::create_dir_all(&config.base_dir)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        fs::create_dir_all(config.base_dir.join("bitmap_wal"))
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        Ok(Self {
            config,
            wal_file: None,
            wal_sequence: 0,
            wal_bytes: 0,
            last_checkpoint: 0,
        })
    }

    /// Save the entire index to disk
    pub fn save(&mut self, index: &ComponentBitmapIndex) -> Result<(), IndexError> {
        let data_path = self.config.base_dir.join("bitmap_data.idx");
        let meta_path = self.config.base_dir.join("bitmap_meta.idx");

        // Serialize the index
        let data = index.serialize();

        // Write data file
        let mut file = File::create(&data_path)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        // Header
        file.write_all(BITMAP_MAGIC)
            .map_err(|e| IndexError::IoError(e.to_string()))?;
        file.write_all(&BITMAP_VERSION.to_le_bytes())
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        // Data
        file.write_all(&(data.len() as u64).to_le_bytes())
            .map_err(|e| IndexError::IoError(e.to_string()))?;
        file.write_all(&data)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        file.sync_all()
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        // Write metadata
        let stats = index.stats();
        let meta = BitmapMetadata {
            version: BITMAP_VERSION,
            component_count: stats.component_count as u32,
            max_entity_id: stats.max_entity_id,
            timestamp: BitmapWalRecord::current_timestamp(),
        };

        let mut meta_file = File::create(&meta_path)
            .map_err(|e| IndexError::IoError(e.to_string()))?;
        meta_file.write_all(&meta.serialize())
            .map_err(|e| IndexError::IoError(e.to_string()))?;
        meta_file.sync_all()
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        // Clear WAL after successful save
        self.clear_wal()?;
        self.last_checkpoint = meta.timestamp;

        Ok(())
    }

    /// Load the index from disk
    pub fn load(&mut self) -> Result<ComponentBitmapIndex, IndexError> {
        let data_path = self.config.base_dir.join("bitmap_data.idx");

        if !data_path.exists() {
            return Ok(ComponentBitmapIndex::new());
        }

        let mut file = File::open(&data_path)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        // Read and verify header
        let mut magic = [0u8; 8];
        file.read_exact(&mut magic)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        if &magic != BITMAP_MAGIC {
            return Err(IndexError::Corruption("Invalid magic number".into()));
        }

        let mut version_bytes = [0u8; 4];
        file.read_exact(&mut version_bytes)
            .map_err(|e| IndexError::IoError(e.to_string()))?;
        let version = u32::from_le_bytes(version_bytes);

        if version != BITMAP_VERSION {
            return Err(IndexError::Corruption(
                format!("Version mismatch: expected {}, got {}", BITMAP_VERSION, version)
            ));
        }

        // Read data length
        let mut len_bytes = [0u8; 8];
        file.read_exact(&mut len_bytes)
            .map_err(|e| IndexError::IoError(e.to_string()))?;
        let data_len = u64::from_le_bytes(len_bytes) as usize;

        // Read data
        let mut data = vec![0u8; data_len];
        file.read_exact(&mut data)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        // Deserialize
        let mut index = ComponentBitmapIndex::deserialize(&data)?;

        // Replay WAL
        self.replay_wal(&mut index)?;

        Ok(index)
    }

    /// Write a WAL record
    pub fn log(&mut self, record: BitmapWalRecord) -> Result<(), IndexError> {
        self.ensure_wal_open()?;

        let data = record.serialize();
        let wal = self.wal_file.as_mut().unwrap();

        // Write length-prefixed record
        wal.write_all(&(data.len() as u32).to_le_bytes())
            .map_err(|e| IndexError::IoError(e.to_string()))?;
        wal.write_all(&data)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        self.wal_bytes += 4 + data.len();

        if self.config.sync_on_write {
            wal.flush()
                .map_err(|e| IndexError::IoError(e.to_string()))?;
        }

        // Check if we should checkpoint
        if self.wal_bytes > self.config.max_wal_size {
            // Would trigger checkpoint in production
        }

        Ok(())
    }

    /// Ensure WAL file is open
    fn ensure_wal_open(&mut self) -> Result<(), IndexError> {
        if self.wal_file.is_none() {
            self.wal_sequence += 1;
            let wal_path = self.config.base_dir
                .join("bitmap_wal")
                .join(format!("{:08}.wal", self.wal_sequence));

            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&wal_path)
                .map_err(|e| IndexError::IoError(e.to_string()))?;

            self.wal_file = Some(BufWriter::new(file));
            self.wal_bytes = 0;
        }
        Ok(())
    }

    /// Replay WAL entries
    fn replay_wal(&mut self, index: &mut ComponentBitmapIndex) -> Result<usize, IndexError> {
        let wal_dir = self.config.base_dir.join("bitmap_wal");
        let mut replayed = 0;

        // Get sorted list of WAL files
        let mut wal_files: Vec<PathBuf> = fs::read_dir(&wal_dir)
            .map_err(|e| IndexError::IoError(e.to_string()))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().map(|e| e == "wal").unwrap_or(false))
            .collect();

        wal_files.sort();

        for wal_path in wal_files {
            replayed += self.replay_wal_file(&wal_path, index)?;
        }

        Ok(replayed)
    }

    /// Replay a single WAL file
    fn replay_wal_file(
        &self,
        path: &Path,
        index: &mut ComponentBitmapIndex,
    ) -> Result<usize, IndexError> {
        let mut file = File::open(path)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut replayed = 0;

        loop {
            // Read record length
            let mut len_bytes = [0u8; 4];
            match file.read_exact(&mut len_bytes) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(IndexError::IoError(e.to_string())),
            }

            let len = u32::from_le_bytes(len_bytes) as usize;

            // Read record data
            let mut data = vec![0u8; len];
            file.read_exact(&mut data)
                .map_err(|e| IndexError::IoError(e.to_string()))?;

            // Parse and apply record
            let record = BitmapWalRecord::deserialize(&data)?;
            self.apply_record(index, &record);
            replayed += 1;
        }

        Ok(replayed)
    }

    /// Apply a WAL record to the index
    fn apply_record(&self, index: &mut ComponentBitmapIndex, record: &BitmapWalRecord) {
        match record.record_type {
            WalRecordType::Add => {
                index.add_component(record.entity_id, record.component_id);
            }
            WalRecordType::Remove => {
                index.remove_component(record.entity_id, record.component_id);
            }
            WalRecordType::Clear => {
                // Would need to clear specific component
            }
            WalRecordType::Checkpoint => {
                // Marker only, no action needed
            }
        }
    }

    /// Clear all WAL files
    fn clear_wal(&mut self) -> Result<(), IndexError> {
        // Close current WAL
        self.wal_file = None;

        let wal_dir = self.config.base_dir.join("bitmap_wal");

        for entry in fs::read_dir(&wal_dir)
            .map_err(|e| IndexError::IoError(e.to_string()))? {
            let entry = entry.map_err(|e| IndexError::IoError(e.to_string()))?;
            fs::remove_file(entry.path())
                .map_err(|e| IndexError::IoError(e.to_string()))?;
        }

        self.wal_sequence = 0;
        self.wal_bytes = 0;

        Ok(())
    }

    /// Create a checkpoint (save current state)
    pub fn checkpoint(&mut self, index: &ComponentBitmapIndex) -> Result<(), IndexError> {
        // Flush current WAL
        if let Some(ref mut wal) = self.wal_file {
            wal.flush()
                .map_err(|e| IndexError::IoError(e.to_string()))?;
        }

        // Save the index
        self.save(index)?;

        Ok(())
    }

    /// Get disk usage statistics
    pub fn disk_stats(&self) -> Result<DiskStats, IndexError> {
        let data_path = self.config.base_dir.join("bitmap_data.idx");
        let meta_path = self.config.base_dir.join("bitmap_meta.idx");
        let wal_dir = self.config.base_dir.join("bitmap_wal");

        let data_size = fs::metadata(&data_path)
            .map(|m| m.len())
            .unwrap_or(0);

        let meta_size = fs::metadata(&meta_path)
            .map(|m| m.len())
            .unwrap_or(0);

        let mut wal_size = 0u64;
        if let Ok(entries) = fs::read_dir(&wal_dir) {
            for entry in entries.filter_map(|e| e.ok()) {
                if let Ok(meta) = entry.metadata() {
                    wal_size += meta.len();
                }
            }
        }

        Ok(DiskStats {
            data_bytes: data_size,
            meta_bytes: meta_size,
            wal_bytes: wal_size,
            total_bytes: data_size + meta_size + wal_size,
        })
    }
}

/// Bitmap index metadata
#[derive(Debug, Clone)]
pub struct BitmapMetadata {
    pub version: u32,
    pub component_count: u32,
    pub max_entity_id: u64,
    pub timestamp: u64,
}

impl BitmapMetadata {
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(24);
        buf.extend_from_slice(&self.version.to_le_bytes());
        buf.extend_from_slice(&self.component_count.to_le_bytes());
        buf.extend_from_slice(&self.max_entity_id.to_le_bytes());
        buf.extend_from_slice(&self.timestamp.to_le_bytes());
        buf
    }

    pub fn deserialize(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 24 {
            return Err(IndexError::DeserializationError("Metadata too short".into()));
        }

        Ok(Self {
            version: u32::from_le_bytes(data[0..4].try_into().unwrap()),
            component_count: u32::from_le_bytes(data[4..8].try_into().unwrap()),
            max_entity_id: u64::from_le_bytes(data[8..16].try_into().unwrap()),
            timestamp: u64::from_le_bytes(data[16..24].try_into().unwrap()),
        })
    }
}

/// Disk usage statistics
#[derive(Debug, Clone)]
pub struct DiskStats {
    pub data_bytes: u64,
    pub meta_bytes: u64,
    pub wal_bytes: u64,
    pub total_bytes: u64,
}
```

## Acceptance Criteria

1. **Serialization**
   - [ ] Save index to file
   - [ ] Load index from file
   - [ ] Handle version mismatches

2. **WAL**
   - [ ] Log add/remove operations
   - [ ] Replay WAL on recovery
   - [ ] Clear WAL after checkpoint

3. **Checkpointing**
   - [ ] Create consistent snapshots
   - [ ] Track last checkpoint time
   - [ ] Automatic checkpoint on WAL size

4. **Recovery**
   - [ ] Load from snapshot
   - [ ] Replay WAL entries
   - [ ] Handle partial WAL

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_save_load() {
        let dir = tempdir().unwrap();
        let config = BitmapPersistenceConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        };

        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(2, 100);

        let mut persistence = BitmapPersistence::new(config.clone()).unwrap();
        persistence.save(&index).unwrap();

        let mut persistence2 = BitmapPersistence::new(config).unwrap();
        let loaded = persistence2.load().unwrap();

        assert!(loaded.has_component(1, 100));
        assert!(loaded.has_component(2, 100));
    }

    #[test]
    fn test_wal_replay() {
        let dir = tempdir().unwrap();
        let config = BitmapPersistenceConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        };

        // Write WAL records
        let mut persistence = BitmapPersistence::new(config.clone()).unwrap();
        persistence.log(BitmapWalRecord::add(100, 1)).unwrap();
        persistence.log(BitmapWalRecord::add(100, 2)).unwrap();
        drop(persistence);

        // Load should replay WAL
        let mut persistence2 = BitmapPersistence::new(config).unwrap();
        let loaded = persistence2.load().unwrap();

        assert!(loaded.has_component(1, 100));
        assert!(loaded.has_component(2, 100));
    }
}
```

## Notes

- RoaringBitmap has efficient native serialization
- WAL ensures atomicity for individual operations
- Checkpoint clears WAL to bound recovery time
- Sync-on-write can be disabled for performance
