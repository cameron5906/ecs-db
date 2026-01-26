# TICKET-12-009: Temporal Index

## Metadata
- **Sprint:** 12
- **Priority:** P1
- **Complexity:** L
- **Depends On:** TICKET-12-003
- **Blocks:** TICKET-12-010

## Description
Implement a dedicated temporal index on the composite key (entity_id, timestamp) to optimize temporal queries. The index provides efficient range scans, point-in-time lookups, and entity history traversal.

## Acceptance Criteria
- [ ] B-Tree index on (entity_id, timestamp) composite key
- [ ] Efficient range scan for entity history
- [ ] Point-in-time lookup with O(log n) complexity
- [ ] Index persistence and recovery
- [ ] Index statistics and monitoring
- [ ] Concurrent access support

## Technical Details

### Index Architecture
```
Temporal Index Structure:

B-Tree Organization:
                    ┌─────────────────────────┐
                    │      Root Node          │
                    │  [(E1,T3), (E2,T1)]     │
                    └───────────┬─────────────┘
                                │
           ┌────────────────────┼────────────────────┐
           │                    │                    │
    ┌──────▼──────┐      ┌──────▼──────┐      ┌──────▼──────┐
    │ E1 history  │      │ E1-E2 mixed │      │ E2 history  │
    │ T1,T2,T3    │      │             │      │ T1,T2       │
    └─────────────┘      └─────────────┘      └─────────────┘

Key Format: (entity_id: 16 bytes, timestamp: 8 bytes) = 24 bytes
Value: CheckpointLocation (file_id: 8, offset: 8, length: 4) = 20 bytes
```

### Index Entry
```rust
// ecsdb-temporal/src/index.rs

use crate::error::{TemporalError, TemporalResult};
use crate::storage::CheckpointLocation;
use crate::Timestamp;
use parking_lot::RwLock;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TemporalIndexKey {
    pub entity_id: Uuid,
    pub timestamp: Timestamp,
}

impl TemporalIndexKey {
    pub fn new(entity_id: Uuid, timestamp: Timestamp) -> Self {
        Self { entity_id, timestamp }
    }

    pub fn encode(&self) -> [u8; 24] {
        let mut bytes = [0u8; 24];
        bytes[0..16].copy_from_slice(self.entity_id.as_bytes());
        bytes[16..24].copy_from_slice(&self.timestamp.as_millis().to_be_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8; 24]) -> Self {
        let entity_id = Uuid::from_slice(&bytes[0..16]).unwrap();
        let timestamp = Timestamp::from_millis(
            i64::from_be_bytes(bytes[16..24].try_into().unwrap())
        );
        Self { entity_id, timestamp }
    }

    pub fn entity_min(entity_id: Uuid) -> Self {
        Self {
            entity_id,
            timestamp: Timestamp::from_millis(i64::MIN),
        }
    }

    pub fn entity_max(entity_id: Uuid) -> Self {
        Self {
            entity_id,
            timestamp: Timestamp::from_millis(i64::MAX),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TemporalIndexValue {
    pub location: CheckpointLocation,
    pub checkpoint_id: u64,
}

impl TemporalIndexValue {
    pub fn encode(&self) -> [u8; 28] {
        let mut bytes = [0u8; 28];
        bytes[0..20].copy_from_slice(&self.location.to_bytes());
        bytes[20..28].copy_from_slice(&self.checkpoint_id.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8; 28]) -> Self {
        let location = CheckpointLocation::from_bytes(
            bytes[0..20].try_into().unwrap()
        );
        let checkpoint_id = u64::from_le_bytes(bytes[20..28].try_into().unwrap());
        Self { location, checkpoint_id }
    }
}
```

### Temporal Index
```rust
// ecsdb-temporal/src/index.rs (continued)

pub struct TemporalIndex {
    tree: RwLock<BTreeMap<TemporalIndexKey, TemporalIndexValue>>,
    path: Option<PathBuf>,
    stats: RwLock<IndexStats>,
    dirty: RwLock<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct IndexStats {
    pub total_entries: usize,
    pub unique_entities: usize,
    pub reads: u64,
    pub writes: u64,
    pub range_scans: u64,
}

impl TemporalIndex {
    pub fn new() -> Self {
        Self {
            tree: RwLock::new(BTreeMap::new()),
            path: None,
            stats: RwLock::new(IndexStats::default()),
            dirty: RwLock::new(false),
        }
    }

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

    pub fn insert(&self, key: TemporalIndexKey, value: TemporalIndexValue) {
        let mut tree = self.tree.write();
        tree.insert(key, value);

        let mut stats = self.stats.write();
        stats.total_entries = tree.len();
        stats.writes += 1;

        *self.dirty.write() = true;
    }

    pub fn get(&self, key: &TemporalIndexKey) -> Option<TemporalIndexValue> {
        self.stats.write().reads += 1;
        self.tree.read().get(key).copied()
    }

    pub fn get_at_or_before(
        &self,
        entity_id: Uuid,
        timestamp: Timestamp,
    ) -> Option<(TemporalIndexKey, TemporalIndexValue)> {
        self.stats.write().reads += 1;

        let tree = self.tree.read();
        let key = TemporalIndexKey::new(entity_id, timestamp);

        tree.range(..=key)
            .rev()
            .find(|(k, _)| k.entity_id == entity_id)
            .map(|(k, v)| (*k, *v))
    }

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

    pub fn get_latest(&self, entity_id: Uuid) -> Option<(TemporalIndexKey, TemporalIndexValue)> {
        self.get_at_or_before(entity_id, Timestamp::from_millis(i64::MAX))
    }

    pub fn entity_count(&self, entity_id: Uuid) -> usize {
        let tree = self.tree.read();
        let start = TemporalIndexKey::entity_min(entity_id);
        let end = TemporalIndexKey::entity_max(entity_id);

        tree.range(start..=end)
            .filter(|(k, _)| k.entity_id == entity_id)
            .count()
    }

    pub fn remove(&self, key: &TemporalIndexKey) -> Option<TemporalIndexValue> {
        let mut tree = self.tree.write();
        let result = tree.remove(key);

        if result.is_some() {
            self.stats.write().total_entries = tree.len();
            *self.dirty.write() = true;
        }

        result
    }

    pub fn stats(&self) -> IndexStats {
        self.stats.read().clone()
    }

    pub fn len(&self) -> usize {
        self.tree.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.tree.read().is_empty()
    }
}

impl Default for TemporalIndex {
    fn default() -> Self {
        Self::new()
    }
}
```

### Index Persistence
```rust
// ecsdb-temporal/src/index.rs (continued)

const INDEX_MAGIC: [u8; 4] = *b"TIDX";
const INDEX_VERSION: u32 = 1;

impl TemporalIndex {
    fn load_from_file(path: &Path) -> TemporalResult<BTreeMap<TemporalIndexKey, TemporalIndexValue>> {
        let file = File::open(path)
            .map_err(|e| TemporalError::IndexError(e.to_string()))?;

        let mut reader = BufReader::new(file);
        let mut tree = BTreeMap::new();

        let mut magic = [0u8; 4];
        reader.read_exact(&mut magic)
            .map_err(|e| TemporalError::IndexError(e.to_string()))?;

        if magic != INDEX_MAGIC {
            return Err(TemporalError::IndexError("Invalid index file magic".into()));
        }

        let mut version_bytes = [0u8; 4];
        reader.read_exact(&mut version_bytes)
            .map_err(|e| TemporalError::IndexError(e.to_string()))?;

        let _version = u32::from_le_bytes(version_bytes);

        let mut count_bytes = [0u8; 8];
        reader.read_exact(&mut count_bytes)
            .map_err(|e| TemporalError::IndexError(e.to_string()))?;

        let count = u64::from_le_bytes(count_bytes) as usize;

        for _ in 0..count {
            let mut key_bytes = [0u8; 24];
            let mut value_bytes = [0u8; 28];

            reader.read_exact(&mut key_bytes)
                .map_err(|e| TemporalError::IndexError(e.to_string()))?;
            reader.read_exact(&mut value_bytes)
                .map_err(|e| TemporalError::IndexError(e.to_string()))?;

            let key = TemporalIndexKey::decode(&key_bytes);
            let value = TemporalIndexValue::decode(&value_bytes);

            tree.insert(key, value);
        }

        Ok(tree)
    }

    pub fn save(&self) -> TemporalResult<()> {
        let path = self.path.as_ref()
            .ok_or_else(|| TemporalError::IndexError("No path configured".into()))?;

        let tree = self.tree.read();

        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)
            .map_err(|e| TemporalError::IndexError(e.to_string()))?;

        let mut writer = BufWriter::new(file);

        writer.write_all(&INDEX_MAGIC)
            .map_err(|e| TemporalError::IndexError(e.to_string()))?;

        writer.write_all(&INDEX_VERSION.to_le_bytes())
            .map_err(|e| TemporalError::IndexError(e.to_string()))?;

        writer.write_all(&(tree.len() as u64).to_le_bytes())
            .map_err(|e| TemporalError::IndexError(e.to_string()))?;

        for (key, value) in tree.iter() {
            writer.write_all(&key.encode())
                .map_err(|e| TemporalError::IndexError(e.to_string()))?;
            writer.write_all(&value.encode())
                .map_err(|e| TemporalError::IndexError(e.to_string()))?;
        }

        writer.flush()
            .map_err(|e| TemporalError::IndexError(e.to_string()))?;

        *self.dirty.write() = false;

        Ok(())
    }

    pub fn is_dirty(&self) -> bool {
        *self.dirty.read()
    }

    pub fn sync_if_dirty(&self) -> TemporalResult<bool> {
        if self.is_dirty() {
            self.save()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

impl Drop for TemporalIndex {
    fn drop(&mut self) {
        if self.is_dirty() && self.path.is_some() {
            let _ = self.save();
        }
    }
}
```

### Index Iterator
```rust
// ecsdb-temporal/src/index.rs (continued)

pub struct EntityHistoryIterator<'a> {
    tree: parking_lot::RwLockReadGuard<'a, BTreeMap<TemporalIndexKey, TemporalIndexValue>>,
    entity_id: Uuid,
    current: Option<TemporalIndexKey>,
    reverse: bool,
}

impl TemporalIndex {
    pub fn iter_entity_history(&self, entity_id: Uuid) -> EntityHistoryIterator<'_> {
        let tree = self.tree.read();
        let start = TemporalIndexKey::entity_min(entity_id);

        EntityHistoryIterator {
            tree,
            entity_id,
            current: Some(start),
            reverse: false,
        }
    }

    pub fn iter_entity_history_reverse(&self, entity_id: Uuid) -> EntityHistoryIterator<'_> {
        let tree = self.tree.read();
        let end = TemporalIndexKey::entity_max(entity_id);

        EntityHistoryIterator {
            tree,
            entity_id,
            current: Some(end),
            reverse: true,
        }
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-temporal/src/index.rs` | Create | Temporal index implementation |
| `ecsdb-temporal/src/lib.rs` | Modify | Add index module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_index_insert_get() {
        let index = TemporalIndex::new();

        let entity_id = Uuid::new_v4();
        let key = TemporalIndexKey::new(entity_id, Timestamp::from_millis(1000));
        let value = TemporalIndexValue {
            location: CheckpointLocation { file_id: 1, offset: 0, length: 100 },
            checkpoint_id: 1,
        };

        index.insert(key, value);

        let result = index.get(&key).unwrap();
        assert_eq!(result.checkpoint_id, 1);
    }

    #[test]
    fn test_get_at_or_before() {
        let index = TemporalIndex::new();
        let entity_id = Uuid::new_v4();

        for i in [1000, 2000, 3000] {
            let key = TemporalIndexKey::new(entity_id, Timestamp::from_millis(i));
            let value = TemporalIndexValue {
                location: CheckpointLocation { file_id: 1, offset: i as u64, length: 100 },
                checkpoint_id: i as u64,
            };
            index.insert(key, value);
        }

        let (key, value) = index
            .get_at_or_before(entity_id, Timestamp::from_millis(2500))
            .unwrap();

        assert_eq!(key.timestamp.as_millis(), 2000);
        assert_eq!(value.checkpoint_id, 2000);
    }

    #[test]
    fn test_range_query() {
        let index = TemporalIndex::new();
        let entity_id = Uuid::new_v4();

        for i in 0..10 {
            let key = TemporalIndexKey::new(entity_id, Timestamp::from_millis(i * 1000));
            let value = TemporalIndexValue {
                location: CheckpointLocation { file_id: 1, offset: i as u64, length: 100 },
                checkpoint_id: i as u64,
            };
            index.insert(key, value);
        }

        let results = index.get_range(
            entity_id,
            Timestamp::from_millis(2000),
            Timestamp::from_millis(7000),
        );

        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_persistence() {
        let temp_dir = TempDir::new().unwrap();
        let path = temp_dir.path().join("test.idx");

        let entity_id = Uuid::new_v4();

        {
            let index = TemporalIndex::open(&path).unwrap();

            for i in 0..5 {
                let key = TemporalIndexKey::new(entity_id, Timestamp::from_millis(i * 1000));
                let value = TemporalIndexValue {
                    location: CheckpointLocation { file_id: 1, offset: i as u64, length: 100 },
                    checkpoint_id: i as u64,
                };
                index.insert(key, value);
            }

            index.save().unwrap();
        }

        {
            let index = TemporalIndex::open(&path).unwrap();
            assert_eq!(index.len(), 5);

            let history = index.get_entity_history(entity_id);
            assert_eq!(history.len(), 5);
        }
    }

    #[test]
    fn test_key_ordering() {
        let e1 = Uuid::from_u128(1);
        let e2 = Uuid::from_u128(2);

        let k1 = TemporalIndexKey::new(e1, Timestamp::from_millis(100));
        let k2 = TemporalIndexKey::new(e1, Timestamp::from_millis(200));
        let k3 = TemporalIndexKey::new(e2, Timestamp::from_millis(50));

        assert!(k1 < k2);
        assert!(k2 < k3);
    }
}
```

## Performance Considerations
- B-Tree provides O(log n) lookup and insertion
- Range scans are O(log n + k) where k is result count
- Entity-prefixed keys cluster entity history together
- Persistence uses buffered I/O for efficiency
- Dirty flag avoids unnecessary writes

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Persistence round-trip verified
- [ ] Concurrent access tested
- [ ] Documentation added for public types
