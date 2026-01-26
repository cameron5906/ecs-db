# TICKET-06-015: Index WAL Integration

## Metadata
- **Sprint:** 06
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-06-014 (Index Manager), TICKET-03-008 (WAL Manager)
- **Blocks:** TICKET-18-004 (Crash Recovery Integration)

## Description

Define how index modifications are logged to the Write-Ahead Log for crash recovery. Index updates must be durable before being visible, and the system must be able to reconstruct indexes from WAL records during recovery.

Key considerations:
1. Index operations must be logged before completion
2. Recovery must rebuild index state correctly
3. Checkpoint must capture consistent index state
4. Different index types may have different WAL record formats

## Acceptance Criteria

- [ ] Index operations logged to WAL
- [ ] Recovery replays index operations correctly
- [ ] Checkpoint captures index state
- [ ] B-Tree, Bitmap, GIN, and Primary indexes all integrated
- [ ] Atomic index updates (all-or-nothing)
- [ ] Performance: Minimal WAL overhead for index updates

## Technical Details

### File Location
`ecsdb-index/src/wal_integration.rs`

### WAL Record Types for Indexes

```rust
use crate::primary::EntityLocation;
use crate::btree::BTreeKeyValue;

/// WAL record types for index operations
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum IndexWalRecordType {
    /// Primary index: register entity
    PrimaryInsert = 50,
    /// Primary index: remove entity
    PrimaryRemove = 51,
    /// Primary index: update location
    PrimaryUpdate = 52,

    /// Component bitmap: add component to entity
    BitmapAddComponent = 60,
    /// Component bitmap: remove component from entity
    BitmapRemoveComponent = 61,
    /// Component bitmap: remove entity from all bitmaps
    BitmapRemoveEntity = 62,

    /// B-Tree: insert key-value
    BTreeInsert = 70,
    /// B-Tree: remove key
    BTreeRemove = 71,
    /// B-Tree: update value
    BTreeUpdate = 72,

    /// GIN: add posting
    GinAddPosting = 80,
    /// GIN: remove posting
    GinRemovePosting = 81,
    /// GIN: add term
    GinAddTerm = 82,

    /// Index checkpoint marker
    IndexCheckpoint = 90,
}

impl IndexWalRecordType {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            50 => Some(Self::PrimaryInsert),
            51 => Some(Self::PrimaryRemove),
            52 => Some(Self::PrimaryUpdate),
            60 => Some(Self::BitmapAddComponent),
            61 => Some(Self::BitmapRemoveComponent),
            62 => Some(Self::BitmapRemoveEntity),
            70 => Some(Self::BTreeInsert),
            71 => Some(Self::BTreeRemove),
            72 => Some(Self::BTreeUpdate),
            80 => Some(Self::GinAddPosting),
            81 => Some(Self::GinRemovePosting),
            82 => Some(Self::GinAddTerm),
            90 => Some(Self::IndexCheckpoint),
            _ => None,
        }
    }
}
```

### WAL Record Structures

```rust
use std::sync::Arc;
use parking_lot::RwLock;

use crate::wal::{WalManager, WalRecord, Lsn};
use crate::primary::{EntityId, EntityLocation};

/// WAL record for primary index insert
#[derive(Debug, Clone)]
pub struct PrimaryInsertRecord {
    pub entity_id: EntityId,
    pub location: EntityLocation,
}

impl PrimaryInsertRecord {
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(26);
        buf.push(IndexWalRecordType::PrimaryInsert as u8);
        buf.extend_from_slice(&self.entity_id.to_le_bytes());
        buf.extend_from_slice(&self.location.to_bytes());
        buf
    }

    pub fn deserialize(data: &[u8]) -> Result<Self, IndexWalError> {
        if data.len() < 27 {
            return Err(IndexWalError::InvalidRecord("Too short".into()));
        }
        Ok(Self {
            entity_id: u64::from_le_bytes(data[1..9].try_into().unwrap()),
            location: EntityLocation::from_bytes(&data[9..27])
                .map_err(|e| IndexWalError::InvalidRecord(e.to_string()))?,
        })
    }
}

/// WAL record for bitmap component add
#[derive(Debug, Clone)]
pub struct BitmapAddComponentRecord {
    pub entity_id: EntityId,
    pub component_id: u32,
}

impl BitmapAddComponentRecord {
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(13);
        buf.push(IndexWalRecordType::BitmapAddComponent as u8);
        buf.extend_from_slice(&self.entity_id.to_le_bytes());
        buf.extend_from_slice(&self.component_id.to_le_bytes());
        buf
    }

    pub fn deserialize(data: &[u8]) -> Result<Self, IndexWalError> {
        if data.len() < 13 {
            return Err(IndexWalError::InvalidRecord("Too short".into()));
        }
        Ok(Self {
            entity_id: u64::from_le_bytes(data[1..9].try_into().unwrap()),
            component_id: u32::from_le_bytes(data[9..13].try_into().unwrap()),
        })
    }
}

/// WAL record for B-Tree insert
#[derive(Debug, Clone)]
pub struct BTreeInsertRecord {
    pub index_name: String,
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

impl BTreeInsertRecord {
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.push(IndexWalRecordType::BTreeInsert as u8);

        // Index name
        let name_bytes = self.index_name.as_bytes();
        buf.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(name_bytes);

        // Key
        buf.extend_from_slice(&(self.key.len() as u32).to_le_bytes());
        buf.extend_from_slice(&self.key);

        // Value
        buf.extend_from_slice(&(self.value.len() as u32).to_le_bytes());
        buf.extend_from_slice(&self.value);

        buf
    }

    pub fn deserialize(data: &[u8]) -> Result<Self, IndexWalError> {
        let mut offset = 1;

        // Index name
        let name_len = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
        offset += 4;
        let index_name = String::from_utf8_lossy(&data[offset..offset + name_len]).into_owned();
        offset += name_len;

        // Key
        let key_len = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
        offset += 4;
        let key = data[offset..offset + key_len].to_vec();
        offset += key_len;

        // Value
        let value_len = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
        offset += 4;
        let value = data[offset..offset + value_len].to_vec();

        Ok(Self {
            index_name,
            key,
            value,
        })
    }
}

/// WAL record for GIN posting add
#[derive(Debug, Clone)]
pub struct GinAddPostingRecord {
    pub index_name: String,
    pub term: Vec<u8>,
    pub entity_id: EntityId,
}

impl GinAddPostingRecord {
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.push(IndexWalRecordType::GinAddPosting as u8);

        // Index name
        let name_bytes = self.index_name.as_bytes();
        buf.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(name_bytes);

        // Term
        buf.extend_from_slice(&(self.term.len() as u32).to_le_bytes());
        buf.extend_from_slice(&self.term);

        // Entity ID
        buf.extend_from_slice(&self.entity_id.to_le_bytes());

        buf
    }

    pub fn deserialize(data: &[u8]) -> Result<Self, IndexWalError> {
        let mut offset = 1;

        // Index name
        let name_len = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
        offset += 4;
        let index_name = String::from_utf8_lossy(&data[offset..offset + name_len]).into_owned();
        offset += name_len;

        // Term
        let term_len = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
        offset += 4;
        let term = data[offset..offset + term_len].to_vec();
        offset += term_len;

        // Entity ID
        let entity_id = u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap());

        Ok(Self {
            index_name,
            term,
            entity_id,
        })
    }
}
```

### Index WAL Logger

```rust
/// Logger for index operations to WAL
pub struct IndexWalLogger {
    wal: Arc<WalManager>,
}

impl IndexWalLogger {
    pub fn new(wal: Arc<WalManager>) -> Self {
        Self { wal }
    }

    /// Log a primary index insert
    pub fn log_primary_insert(
        &self,
        entity_id: EntityId,
        location: EntityLocation,
    ) -> Result<Lsn, IndexWalError> {
        let record = PrimaryInsertRecord { entity_id, location };
        let lsn = self.wal.append(&record.serialize())
            .map_err(|e| IndexWalError::WalError(e.to_string()))?;
        Ok(lsn)
    }

    /// Log a primary index remove
    pub fn log_primary_remove(&self, entity_id: EntityId) -> Result<Lsn, IndexWalError> {
        let mut buf = Vec::with_capacity(9);
        buf.push(IndexWalRecordType::PrimaryRemove as u8);
        buf.extend_from_slice(&entity_id.to_le_bytes());

        let lsn = self.wal.append(&buf)
            .map_err(|e| IndexWalError::WalError(e.to_string()))?;
        Ok(lsn)
    }

    /// Log a bitmap component add
    pub fn log_bitmap_add_component(
        &self,
        entity_id: EntityId,
        component_id: u32,
    ) -> Result<Lsn, IndexWalError> {
        let record = BitmapAddComponentRecord { entity_id, component_id };
        let lsn = self.wal.append(&record.serialize())
            .map_err(|e| IndexWalError::WalError(e.to_string()))?;
        Ok(lsn)
    }

    /// Log a bitmap component remove
    pub fn log_bitmap_remove_component(
        &self,
        entity_id: EntityId,
        component_id: u32,
    ) -> Result<Lsn, IndexWalError> {
        let mut buf = Vec::with_capacity(13);
        buf.push(IndexWalRecordType::BitmapRemoveComponent as u8);
        buf.extend_from_slice(&entity_id.to_le_bytes());
        buf.extend_from_slice(&component_id.to_le_bytes());

        let lsn = self.wal.append(&buf)
            .map_err(|e| IndexWalError::WalError(e.to_string()))?;
        Ok(lsn)
    }

    /// Log a B-Tree insert
    pub fn log_btree_insert(
        &self,
        index_name: &str,
        key: &[u8],
        value: &[u8],
    ) -> Result<Lsn, IndexWalError> {
        let record = BTreeInsertRecord {
            index_name: index_name.to_string(),
            key: key.to_vec(),
            value: value.to_vec(),
        };
        let lsn = self.wal.append(&record.serialize())
            .map_err(|e| IndexWalError::WalError(e.to_string()))?;
        Ok(lsn)
    }

    /// Log a GIN posting add
    pub fn log_gin_add_posting(
        &self,
        index_name: &str,
        term: &[u8],
        entity_id: EntityId,
    ) -> Result<Lsn, IndexWalError> {
        let record = GinAddPostingRecord {
            index_name: index_name.to_string(),
            term: term.to_vec(),
            entity_id,
        };
        let lsn = self.wal.append(&record.serialize())
            .map_err(|e| IndexWalError::WalError(e.to_string()))?;
        Ok(lsn)
    }

    /// Log an index checkpoint marker
    pub fn log_checkpoint(&self) -> Result<Lsn, IndexWalError> {
        let buf = vec![IndexWalRecordType::IndexCheckpoint as u8];
        let lsn = self.wal.append(&buf)
            .map_err(|e| IndexWalError::WalError(e.to_string()))?;
        Ok(lsn)
    }
}
```

### Index Recovery

```rust
use crate::manager::IndexManager;

/// Recovery handler for index WAL records
pub struct IndexRecovery {
    index_manager: Arc<RwLock<IndexManager>>,
}

impl IndexRecovery {
    pub fn new(index_manager: Arc<RwLock<IndexManager>>) -> Self {
        Self { index_manager }
    }

    /// Replay a single WAL record
    pub fn replay_record(&self, data: &[u8]) -> Result<(), IndexWalError> {
        if data.is_empty() {
            return Err(IndexWalError::InvalidRecord("Empty record".into()));
        }

        let record_type = IndexWalRecordType::from_u8(data[0])
            .ok_or_else(|| IndexWalError::InvalidRecord(format!("Unknown type: {}", data[0])))?;

        match record_type {
            IndexWalRecordType::PrimaryInsert => {
                let record = PrimaryInsertRecord::deserialize(data)?;
                self.index_manager.write()
                    .register_entity(record.entity_id, record.location)
                    .map_err(|e| IndexWalError::ReplayError(e.to_string()))?;
            }
            IndexWalRecordType::PrimaryRemove => {
                let entity_id = u64::from_le_bytes(data[1..9].try_into().unwrap());
                self.index_manager.write()
                    .remove_entity(entity_id)
                    .map_err(|e| IndexWalError::ReplayError(e.to_string()))?;
            }
            IndexWalRecordType::PrimaryUpdate => {
                // Parse and update
                let entity_id = u64::from_le_bytes(data[1..9].try_into().unwrap());
                let location = EntityLocation::from_bytes(&data[9..27])
                    .map_err(|e| IndexWalError::InvalidRecord(e.to_string()))?;
                self.index_manager.write()
                    .update_entity_location(entity_id, location)
                    .map_err(|e| IndexWalError::ReplayError(e.to_string()))?;
            }
            IndexWalRecordType::BitmapAddComponent => {
                let record = BitmapAddComponentRecord::deserialize(data)?;
                self.index_manager.write()
                    .add_component(record.entity_id, record.component_id)
                    .map_err(|e| IndexWalError::ReplayError(e.to_string()))?;
            }
            IndexWalRecordType::BitmapRemoveComponent => {
                let entity_id = u64::from_le_bytes(data[1..9].try_into().unwrap());
                let component_id = u32::from_le_bytes(data[9..13].try_into().unwrap());
                self.index_manager.write()
                    .remove_component(entity_id, component_id)
                    .map_err(|e| IndexWalError::ReplayError(e.to_string()))?;
            }
            IndexWalRecordType::BitmapRemoveEntity => {
                let entity_id = u64::from_le_bytes(data[1..9].try_into().unwrap());
                self.index_manager.write()
                    .remove_entity(entity_id)
                    .map_err(|e| IndexWalError::ReplayError(e.to_string()))?;
            }
            IndexWalRecordType::BTreeInsert => {
                let record = BTreeInsertRecord::deserialize(data)?;
                if let Some(index) = self.index_manager.read().get_btree_index(&record.index_name) {
                    index.write().insert(&record.key, &record.value)
                        .map_err(|e| IndexWalError::ReplayError(e.to_string()))?;
                }
            }
            IndexWalRecordType::BTreeRemove => {
                let record = BTreeInsertRecord::deserialize(data)?; // Same format minus value
                if let Some(index) = self.index_manager.read().get_btree_index(&record.index_name) {
                    index.write().remove(&record.key)
                        .map_err(|e| IndexWalError::ReplayError(e.to_string()))?;
                }
            }
            IndexWalRecordType::BTreeUpdate => {
                let record = BTreeInsertRecord::deserialize(data)?;
                if let Some(index) = self.index_manager.read().get_btree_index(&record.index_name) {
                    index.write().insert(&record.key, &record.value)
                        .map_err(|e| IndexWalError::ReplayError(e.to_string()))?;
                }
            }
            IndexWalRecordType::GinAddPosting => {
                let record = GinAddPostingRecord::deserialize(data)?;
                if let Some(index) = self.index_manager.read().get_gin_index(&record.index_name) {
                    index.write().add_posting(&record.term, record.entity_id)
                        .map_err(|e| IndexWalError::ReplayError(e.to_string()))?;
                }
            }
            IndexWalRecordType::GinRemovePosting => {
                let record = GinAddPostingRecord::deserialize(data)?;
                if let Some(index) = self.index_manager.read().get_gin_index(&record.index_name) {
                    index.write().remove_posting(&record.term, record.entity_id)
                        .map_err(|e| IndexWalError::ReplayError(e.to_string()))?;
                }
            }
            IndexWalRecordType::GinAddTerm => {
                // Term creation is implicit in posting add
            }
            IndexWalRecordType::IndexCheckpoint => {
                // Checkpoint marker, no action needed during replay
            }
        }

        Ok(())
    }

    /// Replay all records from a WAL iterator
    pub fn replay_all<I>(&self, records: I) -> Result<usize, IndexWalError>
    where
        I: Iterator<Item = Vec<u8>>,
    {
        let mut count = 0;
        for record in records {
            // Check if this is an index record
            if !record.is_empty() && record[0] >= 50 && record[0] <= 90 {
                self.replay_record(&record)?;
                count += 1;
            }
        }
        Ok(count)
    }
}

/// Errors from index WAL operations
#[derive(Debug, thiserror::Error)]
pub enum IndexWalError {
    #[error("Invalid WAL record: {0}")]
    InvalidRecord(String),
    #[error("WAL error: {0}")]
    WalError(String),
    #[error("Replay error: {0}")]
    ReplayError(String),
}
```

## Files to Create/Modify

| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-index/src/wal_integration.rs` | Create | Index WAL integration |
| `ecsdb-index/src/recovery.rs` | Create | Index recovery from WAL |
| `ecsdb-index/src/lib.rs` | Modify | Export new modules |

## Testing Requirements

- [ ] Unit tests for record serialization/deserialization
- [ ] Unit tests for WAL logging
- [ ] Unit tests for replay of each record type
- [ ] Integration test: log operations, crash, recover
- [ ] Integration test: checkpoint and recovery

## Definition of Done

- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] All index types integrated with WAL
- [ ] Recovery correctly rebuilds index state
- [ ] Documentation complete
- [ ] Code reviewed and approved
