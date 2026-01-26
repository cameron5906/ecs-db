# TICKET-12-003: Checkpoint Storage

## Metadata
- **Sprint:** 12
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-12-001, TICKET-12-002
- **Blocks:** TICKET-12-004, TICKET-12-006, TICKET-12-007

## Description
Implement storage for checkpoints using separate files with a B-Tree index on (entity_id, timestamp). This enables efficient temporal queries by allowing quick lookup of entity state at any point in time.

## Acceptance Criteria
- [ ] Checkpoint files for storing checkpoint data
- [ ] B-Tree index on (entity_id, timestamp) composite key
- [ ] Efficient range queries for entity history
- [ ] Point-in-time lookup finding nearest checkpoint
- [ ] Checkpoint ID allocation
- [ ] File rotation and management

## Technical Details

### Storage Layout
```
Checkpoint Storage Layout:

checkpoints/
├── data/
│   ├── 0000000001.ckpt    # Checkpoint data files
│   ├── 0000000002.ckpt
│   └── ...
├── index/
│   └── temporal.idx       # B-Tree index file
└── manifest.json          # Storage metadata

Index Key: (entity_id: [u8; 16], timestamp_ms: i64)
Index Value: (file_id: u64, offset: u64, length: u32)
```

### Index Key Structure
```rust
// ecsdb-temporal/src/storage/index.rs

use crate::Timestamp;
use uuid::Uuid;
use std::cmp::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TemporalKey {
    pub entity_id: Uuid,
    pub timestamp: Timestamp,
}

impl TemporalKey {
    pub fn new(entity_id: Uuid, timestamp: Timestamp) -> Self {
        Self { entity_id, timestamp }
    }

    pub fn to_bytes(&self) -> [u8; 24] {
        let mut bytes = [0u8; 24];
        bytes[0..16].copy_from_slice(self.entity_id.as_bytes());
        bytes[16..24].copy_from_slice(&self.timestamp.as_millis().to_be_bytes());
        bytes
    }

    pub fn from_bytes(bytes: &[u8; 24]) -> Self {
        let entity_id = Uuid::from_slice(&bytes[0..16]).unwrap();
        let timestamp_ms = i64::from_be_bytes(bytes[16..24].try_into().unwrap());
        Self {
            entity_id,
            timestamp: Timestamp::from_millis(timestamp_ms),
        }
    }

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

#[derive(Debug, Clone, Copy)]
pub struct CheckpointLocation {
    pub file_id: u64,
    pub offset: u64,
    pub length: u32,
}

impl CheckpointLocation {
    pub fn to_bytes(&self) -> [u8; 20] {
        let mut bytes = [0u8; 20];
        bytes[0..8].copy_from_slice(&self.file_id.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.offset.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.length.to_le_bytes());
        bytes
    }

    pub fn from_bytes(bytes: &[u8; 20]) -> Self {
        Self {
            file_id: u64::from_le_bytes(bytes[0..8].try_into().unwrap()),
            offset: u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            length: u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
        }
    }
}
```

### Checkpoint Storage
```rust
// ecsdb-temporal/src/storage/mod.rs

use crate::checkpoint::{Checkpoint, CheckpointId};
use crate::error::{TemporalError, TemporalResult};
use crate::{Timestamp, TimeRange};
use parking_lot::RwLock;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

mod index;
pub use index::{TemporalKey, CheckpointLocation};

pub struct CheckpointStorage {
    base_path: PathBuf,
    index: RwLock<BTreeMap<TemporalKey, CheckpointLocation>>,
    current_file_id: AtomicU64,
    current_file: RwLock<Option<CheckpointFile>>,
    next_checkpoint_id: AtomicU64,
    config: StorageConfig,
}

pub struct StorageConfig {
    pub max_file_size: u64,
    pub sync_writes: bool,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            max_file_size: 64 * 1024 * 1024,
            sync_writes: true,
        }
    }
}

struct CheckpointFile {
    file: File,
    id: u64,
    offset: u64,
}

impl CheckpointStorage {
    pub fn new(base_path: impl AsRef<Path>, config: StorageConfig) -> TemporalResult<Self> {
        let base_path = base_path.as_ref().to_path_buf();

        fs::create_dir_all(base_path.join("data"))
            .map_err(|e| TemporalError::StorageError(e.to_string()))?;
        fs::create_dir_all(base_path.join("index"))
            .map_err(|e| TemporalError::StorageError(e.to_string()))?;

        let storage = Self {
            base_path,
            index: RwLock::new(BTreeMap::new()),
            current_file_id: AtomicU64::new(1),
            current_file: RwLock::new(None),
            next_checkpoint_id: AtomicU64::new(1),
            config,
        };

        storage.recover()?;

        Ok(storage)
    }

    pub fn store(&self, checkpoint: &Checkpoint) -> TemporalResult<CheckpointLocation> {
        let data = checkpoint.to_bytes()?;
        let length = data.len() as u32;

        let (file_id, offset) = self.write_data(&data)?;

        let location = CheckpointLocation {
            file_id,
            offset,
            length,
        };

        let key = TemporalKey::new(checkpoint.entity_id, checkpoint.timestamp);
        self.index.write().insert(key, location);

        Ok(location)
    }

    pub fn load(&self, location: &CheckpointLocation) -> TemporalResult<Checkpoint> {
        let data = self.read_data(location)?;
        Checkpoint::from_bytes(&data)
    }

    pub fn get_at(&self, entity_id: Uuid, timestamp: Timestamp) -> TemporalResult<Option<Checkpoint>> {
        let key = TemporalKey::new(entity_id, timestamp);

        let index = self.index.read();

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

    pub fn get_latest(&self, entity_id: Uuid) -> TemporalResult<Option<Checkpoint>> {
        let index = self.index.read();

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

    pub fn get_history(&self, entity_id: Uuid) -> TemporalResult<Vec<Checkpoint>> {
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

    pub fn allocate_id(&self) -> CheckpointId {
        CheckpointId::new(self.next_checkpoint_id.fetch_add(1, Ordering::SeqCst))
    }

    fn write_data(&self, data: &[u8]) -> TemporalResult<(u64, u64)> {
        let mut current_file = self.current_file.write();

        if current_file.is_none() || self.should_rotate(&current_file) {
            *current_file = Some(self.create_new_file()?);
        }

        let file = current_file.as_mut().unwrap();
        let offset = file.offset;

        file.file
            .write_all(data)
            .map_err(|e| TemporalError::StorageError(e.to_string()))?;

        if self.config.sync_writes {
            file.file
                .sync_data()
                .map_err(|e| TemporalError::StorageError(e.to_string()))?;
        }

        file.offset += data.len() as u64;

        Ok((file.id, offset))
    }

    fn read_data(&self, location: &CheckpointLocation) -> TemporalResult<Vec<u8>> {
        let path = self.data_file_path(location.file_id);

        let mut file = File::open(&path)
            .map_err(|e| TemporalError::StorageError(e.to_string()))?;

        file.seek(SeekFrom::Start(location.offset))
            .map_err(|e| TemporalError::StorageError(e.to_string()))?;

        let mut data = vec![0u8; location.length as usize];
        file.read_exact(&mut data)
            .map_err(|e| TemporalError::StorageError(e.to_string()))?;

        Ok(data)
    }

    fn should_rotate(&self, current: &Option<CheckpointFile>) -> bool {
        match current {
            Some(file) => file.offset >= self.config.max_file_size,
            None => true,
        }
    }

    fn create_new_file(&self) -> TemporalResult<CheckpointFile> {
        let file_id = self.current_file_id.fetch_add(1, Ordering::SeqCst);
        let path = self.data_file_path(file_id);

        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .append(true)
            .open(&path)
            .map_err(|e| TemporalError::StorageError(e.to_string()))?;

        Ok(CheckpointFile {
            file,
            id: file_id,
            offset: 0,
        })
    }

    fn data_file_path(&self, file_id: u64) -> PathBuf {
        self.base_path
            .join("data")
            .join(format!("{:010}.ckpt", file_id))
    }

    fn recover(&self) -> TemporalResult<()> {
        Ok(())
    }

    pub fn checkpoint_count(&self) -> usize {
        self.index.read().len()
    }

    pub fn entity_checkpoint_count(&self, entity_id: Uuid) -> usize {
        self.index
            .read()
            .iter()
            .filter(|(k, _)| k.entity_id == entity_id)
            .count()
    }
}
```

### Storage Statistics
```rust
// ecsdb-temporal/src/storage/mod.rs (continued)

#[derive(Debug, Clone, Default)]
pub struct StorageStats {
    pub total_checkpoints: u64,
    pub total_bytes: u64,
    pub file_count: u64,
    pub entity_count: u64,
}

impl CheckpointStorage {
    pub fn stats(&self) -> StorageStats {
        let index = self.index.read();

        let entity_count = index
            .keys()
            .map(|k| k.entity_id)
            .collect::<std::collections::HashSet<_>>()
            .len();

        StorageStats {
            total_checkpoints: index.len() as u64,
            total_bytes: 0,
            file_count: self.current_file_id.load(Ordering::Relaxed),
            entity_count: entity_count as u64,
        }
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-temporal/src/storage/mod.rs` | Create | Checkpoint storage implementation |
| `ecsdb-temporal/src/storage/index.rs` | Create | Index key types |
| `ecsdb-temporal/src/lib.rs` | Modify | Add storage module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::CheckpointBuilder;
    use tempfile::TempDir;

    #[test]
    fn test_store_and_load() {
        let temp_dir = TempDir::new().unwrap();
        let storage = CheckpointStorage::new(temp_dir.path(), StorageConfig::default()).unwrap();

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
    fn test_get_at_timestamp() {
        let temp_dir = TempDir::new().unwrap();
        let storage = CheckpointStorage::new(temp_dir.path(), StorageConfig::default()).unwrap();

        let entity_id = Uuid::new_v4();

        for i in 0..5 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .component("Value", serde_json::json!({"v": i}))
                .build(storage.allocate_id());
            storage.store(&cp).unwrap();
        }

        let cp = storage.get_at(entity_id, Timestamp::from_millis(2500)).unwrap().unwrap();
        assert_eq!(cp.get_component("Value").unwrap()["v"], 2);
    }

    #[test]
    fn test_get_range() {
        let temp_dir = TempDir::new().unwrap();
        let storage = CheckpointStorage::new(temp_dir.path(), StorageConfig::default()).unwrap();

        let entity_id = Uuid::new_v4();

        for i in 0..10 {
            let cp = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(i * 1000))
                .build(storage.allocate_id());
            storage.store(&cp).unwrap();
        }

        let range = TimeRange::new(
            Timestamp::from_millis(2000),
            Timestamp::from_millis(7000),
        ).unwrap();

        let checkpoints = storage.get_range(entity_id, range).unwrap();
        assert_eq!(checkpoints.len(), 5);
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
```

## Performance Considerations
- BTreeMap index enables O(log n) lookups
- Range queries efficiently traverse sorted index
- File rotation prevents unbounded file growth
- Sync writes ensure durability (configurable)
- Entity prefix allows efficient filtering

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Point-in-time queries verified
- [ ] Range queries verified
- [ ] Documentation added for public types
