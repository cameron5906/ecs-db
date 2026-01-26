# TICKET-06-012: GIN Index Persistence

## Summary
Implement persistence layer for GIN indexes including serialization, incremental updates, and recovery.

## Priority
**High** - Required for durability

## Estimated Effort
**5 Story Points** (2-3 days)

## Dependencies
- TICKET-06-010 (GIN-Style Property Index Structure)
- TICKET-06-011 (GIN Index Operations)

## Description

GIN indexes need persistence similar to bitmap indexes but with additional considerations:
- Keys are variable-size (path + value)
- Posting lists vary in size
- Updates may affect multiple entries per entity

### Storage Strategy

```
gin/
├── gin_meta.idx       # Metadata (paths, stats)
├── gin_keys.idx       # GIN keys in sorted order
├── gin_postings.idx   # Posting lists
└── gin_wal/           # Write-ahead log
```

### File Formats

**Keys File**: B-Tree of GIN keys pointing to posting list offsets
**Postings File**: RoaringBitmap serializations at offsets

## Technical Specification

### File Location
`ecsdb-index/src/gin/persistence.rs`

### Implementation

```rust
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::collections::HashMap;

use crate::gin::structure::{
    GinIndex, GinKey, PropertyPath, PropertyValue, PostingList,
    ComponentId, EntityId,
};
use crate::traits::IndexError;

/// Magic number for GIN index files
const GIN_MAGIC: &[u8; 8] = b"ECSGIN01";

/// File format version
const GIN_VERSION: u32 = 1;

/// Configuration for GIN persistence
#[derive(Debug, Clone)]
pub struct GinPersistenceConfig {
    /// Base directory for index files
    pub base_dir: PathBuf,
    /// Maximum WAL size before checkpoint
    pub max_wal_size: usize,
    /// Sync on each write
    pub sync_on_write: bool,
    /// Compress posting lists
    pub compress_postings: bool,
}

impl Default for GinPersistenceConfig {
    fn default() -> Self {
        Self {
            base_dir: PathBuf::from("./index/gin"),
            max_wal_size: 64 * 1024 * 1024,
            sync_on_write: false,
            compress_postings: false,
        }
    }
}

/// WAL record for GIN operations
#[derive(Debug, Clone)]
pub struct GinWalRecord {
    pub record_type: GinWalRecordType,
    pub entity_id: EntityId,
    pub key: GinKey,
    pub timestamp: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum GinWalRecordType {
    Insert = 1,
    Delete = 2,
}

impl GinWalRecord {
    pub fn insert(entity_id: EntityId, key: GinKey) -> Self {
        Self {
            record_type: GinWalRecordType::Insert,
            entity_id,
            key,
            timestamp: Self::current_timestamp(),
        }
    }

    pub fn delete(entity_id: EntityId, key: GinKey) -> Self {
        Self {
            record_type: GinWalRecordType::Delete,
            entity_id,
            key,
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
        let key_bytes = self.key.to_bytes();
        let mut buf = Vec::with_capacity(17 + key_bytes.len());

        buf.push(self.record_type as u8);
        buf.extend_from_slice(&self.entity_id.to_le_bytes());
        buf.extend_from_slice(&self.timestamp.to_le_bytes());
        buf.extend_from_slice(&(key_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(&key_bytes);

        buf
    }

    pub fn deserialize(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 21 {
            return Err(IndexError::DeserializationError("Record too short".into()));
        }

        let record_type = match data[0] {
            1 => GinWalRecordType::Insert,
            2 => GinWalRecordType::Delete,
            _ => return Err(IndexError::DeserializationError("Invalid record type".into())),
        };

        let entity_id = u64::from_le_bytes(data[1..9].try_into().unwrap());
        let timestamp = u64::from_le_bytes(data[9..17].try_into().unwrap());
        let key_len = u32::from_le_bytes(data[17..21].try_into().unwrap()) as usize;

        if data.len() < 21 + key_len {
            return Err(IndexError::DeserializationError("Truncated key".into()));
        }

        let key = GinKey::from_bytes(&data[21..21 + key_len])?;

        Ok(Self {
            record_type,
            entity_id,
            key,
            timestamp,
        })
    }
}

/// GIN index metadata
#[derive(Debug, Clone)]
pub struct GinMetadata {
    pub version: u32,
    pub key_count: u64,
    pub posting_count: u64,
    pub indexed_paths: Vec<PropertyPath>,
    pub timestamp: u64,
}

impl GinMetadata {
    pub fn new() -> Self {
        Self {
            version: GIN_VERSION,
            key_count: 0,
            posting_count: 0,
            indexed_paths: Vec::new(),
            timestamp: GinWalRecord::current_timestamp(),
        }
    }

    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::new();

        // Header
        buf.extend_from_slice(GIN_MAGIC);
        buf.extend_from_slice(&self.version.to_le_bytes());
        buf.extend_from_slice(&self.key_count.to_le_bytes());
        buf.extend_from_slice(&self.posting_count.to_le_bytes());
        buf.extend_from_slice(&self.timestamp.to_le_bytes());

        // Indexed paths
        buf.extend_from_slice(&(self.indexed_paths.len() as u32).to_le_bytes());
        for path in &self.indexed_paths {
            let path_bytes = path.to_bytes();
            buf.extend_from_slice(&(path_bytes.len() as u32).to_le_bytes());
            buf.extend_from_slice(&path_bytes);
        }

        buf
    }

    pub fn deserialize(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 36 {
            return Err(IndexError::DeserializationError("Metadata too short".into()));
        }

        if &data[0..8] != GIN_MAGIC {
            return Err(IndexError::Corruption("Invalid magic".into()));
        }

        let version = u32::from_le_bytes(data[8..12].try_into().unwrap());
        if version != GIN_VERSION {
            return Err(IndexError::Corruption(
                format!("Version mismatch: expected {}, got {}", GIN_VERSION, version)
            ));
        }

        let key_count = u64::from_le_bytes(data[12..20].try_into().unwrap());
        let posting_count = u64::from_le_bytes(data[20..28].try_into().unwrap());
        let timestamp = u64::from_le_bytes(data[28..36].try_into().unwrap());

        let path_count = u32::from_le_bytes(data[36..40].try_into().unwrap()) as usize;
        let mut offset = 40;
        let mut indexed_paths = Vec::with_capacity(path_count);

        for _ in 0..path_count {
            if offset + 4 > data.len() {
                return Err(IndexError::DeserializationError("Truncated path list".into()));
            }

            let path_len = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
            offset += 4;

            if offset + path_len > data.len() {
                return Err(IndexError::DeserializationError("Truncated path".into()));
            }

            let path = PropertyPath::from_bytes(&data[offset..offset + path_len])?;
            indexed_paths.push(path);
            offset += path_len;
        }

        Ok(Self {
            version,
            key_count,
            posting_count,
            indexed_paths,
            timestamp,
        })
    }
}

impl Default for GinMetadata {
    fn default() -> Self {
        Self::new()
    }
}

/// Entry in the keys file
#[derive(Debug, Clone)]
pub struct KeyEntry {
    pub key: GinKey,
    pub posting_offset: u64,
    pub posting_size: u32,
}

impl KeyEntry {
    pub fn serialize(&self) -> Vec<u8> {
        let key_bytes = self.key.to_bytes();
        let mut buf = Vec::with_capacity(16 + key_bytes.len());

        buf.extend_from_slice(&(key_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(&key_bytes);
        buf.extend_from_slice(&self.posting_offset.to_le_bytes());
        buf.extend_from_slice(&self.posting_size.to_le_bytes());

        buf
    }

    pub fn deserialize(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 16 {
            return Err(IndexError::DeserializationError("Entry too short".into()));
        }

        let key_len = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;

        if data.len() < 4 + key_len + 12 {
            return Err(IndexError::DeserializationError("Truncated entry".into()));
        }

        let key = GinKey::from_bytes(&data[4..4 + key_len])?;
        let posting_offset = u64::from_le_bytes(
            data[4 + key_len..12 + key_len].try_into().unwrap()
        );
        let posting_size = u32::from_le_bytes(
            data[12 + key_len..16 + key_len].try_into().unwrap()
        );

        Ok(Self {
            key,
            posting_offset,
            posting_size,
        })
    }

    pub fn serialized_size(&self) -> usize {
        4 + self.key.to_bytes().len() + 12
    }
}

/// GIN persistence manager
pub struct GinPersistence {
    config: GinPersistenceConfig,
    metadata: GinMetadata,
    wal_file: Option<BufWriter<File>>,
    wal_sequence: u64,
    wal_bytes: usize,
}

impl GinPersistence {
    /// Create a new persistence manager
    pub fn new(config: GinPersistenceConfig) -> Result<Self, IndexError> {
        fs::create_dir_all(&config.base_dir)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        fs::create_dir_all(config.base_dir.join("gin_wal"))
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        Ok(Self {
            config,
            metadata: GinMetadata::new(),
            wal_file: None,
            wal_sequence: 0,
            wal_bytes: 0,
        })
    }

    /// Save the entire index to disk
    pub fn save(&mut self, index: &GinIndex) -> Result<(), IndexError> {
        let meta_path = self.config.base_dir.join("gin_meta.idx");
        let keys_path = self.config.base_dir.join("gin_keys.idx");
        let postings_path = self.config.base_dir.join("gin_postings.idx");

        // Get all entries from the index
        let stats = index.stats();
        let mut entries: Vec<(GinKey, PostingList)> = Vec::new();

        // Would iterate through index entries here
        // For now, simplified version

        // Write postings file
        let mut postings_file = File::create(&postings_path)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut posting_offset = 0u64;
        let mut key_entries: Vec<KeyEntry> = Vec::new();

        for (key, posting) in &entries {
            let posting_bytes = posting.to_bytes();
            postings_file.write_all(&posting_bytes)
                .map_err(|e| IndexError::IoError(e.to_string()))?;

            key_entries.push(KeyEntry {
                key: key.clone(),
                posting_offset,
                posting_size: posting_bytes.len() as u32,
            });

            posting_offset += posting_bytes.len() as u64;
        }

        postings_file.sync_all()
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        // Write keys file
        let mut keys_file = File::create(&keys_path)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        keys_file.write_all(&(key_entries.len() as u64).to_le_bytes())
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        for entry in &key_entries {
            let entry_bytes = entry.serialize();
            keys_file.write_all(&(entry_bytes.len() as u32).to_le_bytes())
                .map_err(|e| IndexError::IoError(e.to_string()))?;
            keys_file.write_all(&entry_bytes)
                .map_err(|e| IndexError::IoError(e.to_string()))?;
        }

        keys_file.sync_all()
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        // Update and write metadata
        self.metadata.key_count = stats.distinct_keys;
        self.metadata.posting_count = stats.total_postings;
        self.metadata.timestamp = GinWalRecord::current_timestamp();

        let mut meta_file = File::create(&meta_path)
            .map_err(|e| IndexError::IoError(e.to_string()))?;
        meta_file.write_all(&self.metadata.serialize())
            .map_err(|e| IndexError::IoError(e.to_string()))?;
        meta_file.sync_all()
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        // Clear WAL
        self.clear_wal()?;

        Ok(())
    }

    /// Load the index from disk
    pub fn load(&mut self) -> Result<GinIndex, IndexError> {
        let meta_path = self.config.base_dir.join("gin_meta.idx");
        let keys_path = self.config.base_dir.join("gin_keys.idx");
        let postings_path = self.config.base_dir.join("gin_postings.idx");

        if !meta_path.exists() {
            return Ok(GinIndex::new("default"));
        }

        // Read metadata
        let meta_data = fs::read(&meta_path)
            .map_err(|e| IndexError::IoError(e.to_string()))?;
        self.metadata = GinMetadata::deserialize(&meta_data)?;

        let index = GinIndex::new("default");

        // Read keys file
        if keys_path.exists() {
            let mut keys_file = File::open(&keys_path)
                .map_err(|e| IndexError::IoError(e.to_string()))?;

            let mut count_bytes = [0u8; 8];
            keys_file.read_exact(&mut count_bytes)
                .map_err(|e| IndexError::IoError(e.to_string()))?;
            let count = u64::from_le_bytes(count_bytes) as usize;

            // Read postings file for lookups
            let postings_data = fs::read(&postings_path)
                .map_err(|e| IndexError::IoError(e.to_string()))?;

            for _ in 0..count {
                let mut len_bytes = [0u8; 4];
                keys_file.read_exact(&mut len_bytes)
                    .map_err(|e| IndexError::IoError(e.to_string()))?;
                let len = u32::from_le_bytes(len_bytes) as usize;

                let mut entry_bytes = vec![0u8; len];
                keys_file.read_exact(&mut entry_bytes)
                    .map_err(|e| IndexError::IoError(e.to_string()))?;

                let entry = KeyEntry::deserialize(&entry_bytes)?;

                // Read posting list
                let start = entry.posting_offset as usize;
                let end = start + entry.posting_size as usize;
                if end <= postings_data.len() {
                    let posting = PostingList::from_bytes(&postings_data[start..end])?;

                    // Insert into index
                    for entity_id in posting.iter() {
                        index.insert(entity_id, entry.key.path.clone(), entry.key.value.clone());
                    }
                }
            }
        }

        // Replay WAL
        self.replay_wal(&index)?;

        Ok(index)
    }

    /// Write a WAL record
    pub fn log(&mut self, record: GinWalRecord) -> Result<(), IndexError> {
        self.ensure_wal_open()?;

        let data = record.serialize();
        let wal = self.wal_file.as_mut().unwrap();

        wal.write_all(&(data.len() as u32).to_le_bytes())
            .map_err(|e| IndexError::IoError(e.to_string()))?;
        wal.write_all(&data)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        self.wal_bytes += 4 + data.len();

        if self.config.sync_on_write {
            wal.flush()
                .map_err(|e| IndexError::IoError(e.to_string()))?;
        }

        Ok(())
    }

    fn ensure_wal_open(&mut self) -> Result<(), IndexError> {
        if self.wal_file.is_none() {
            self.wal_sequence += 1;
            let wal_path = self.config.base_dir
                .join("gin_wal")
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

    fn replay_wal(&mut self, index: &GinIndex) -> Result<usize, IndexError> {
        let wal_dir = self.config.base_dir.join("gin_wal");
        let mut replayed = 0;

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

    fn replay_wal_file(&self, path: &Path, index: &GinIndex) -> Result<usize, IndexError> {
        let mut file = File::open(path)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let mut replayed = 0;

        loop {
            let mut len_bytes = [0u8; 4];
            match file.read_exact(&mut len_bytes) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(IndexError::IoError(e.to_string())),
            }

            let len = u32::from_le_bytes(len_bytes) as usize;
            let mut data = vec![0u8; len];
            file.read_exact(&mut data)
                .map_err(|e| IndexError::IoError(e.to_string()))?;

            let record = GinWalRecord::deserialize(&data)?;

            match record.record_type {
                GinWalRecordType::Insert => {
                    index.insert(
                        record.entity_id,
                        record.key.path.clone(),
                        record.key.value.clone(),
                    );
                }
                GinWalRecordType::Delete => {
                    index.remove(
                        record.entity_id,
                        record.key.path.clone(),
                        record.key.value.clone(),
                    );
                }
            }

            replayed += 1;
        }

        Ok(replayed)
    }

    fn clear_wal(&mut self) -> Result<(), IndexError> {
        self.wal_file = None;

        let wal_dir = self.config.base_dir.join("gin_wal");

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

    /// Create a checkpoint
    pub fn checkpoint(&mut self, index: &GinIndex) -> Result<(), IndexError> {
        if let Some(ref mut wal) = self.wal_file {
            wal.flush()
                .map_err(|e| IndexError::IoError(e.to_string()))?;
        }

        self.save(index)
    }
}
```

## Acceptance Criteria

1. **Serialization**
   - [ ] Keys file with sorted entries
   - [ ] Postings file with bitmaps
   - [ ] Metadata with stats

2. **WAL**
   - [ ] Log insert/delete operations
   - [ ] Replay on load
   - [ ] Clear after checkpoint

3. **Recovery**
   - [ ] Load from files
   - [ ] Apply WAL changes
   - [ ] Consistent state

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_save_load() {
        let dir = tempdir().unwrap();
        let config = GinPersistenceConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        };

        let index = GinIndex::new("test");
        let path = PropertyPath::from_str(1, "name");
        index.insert(1, path.clone(), PropertyValue::String("Alice".into()));

        let mut persistence = GinPersistence::new(config.clone()).unwrap();
        persistence.save(&index).unwrap();

        let mut persistence2 = GinPersistence::new(config).unwrap();
        let loaded = persistence2.load().unwrap();

        // Verify data was loaded
        let posting = loaded.lookup(&path, &PropertyValue::String("Alice".into()));
        assert!(posting.is_some());
    }

    #[test]
    fn test_wal_replay() {
        let dir = tempdir().unwrap();
        let config = GinPersistenceConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        };

        let mut persistence = GinPersistence::new(config.clone()).unwrap();

        let key = GinKey::new(
            PropertyPath::from_str(1, "status"),
            PropertyValue::String("active".into()),
        );
        persistence.log(GinWalRecord::insert(1, key)).unwrap();
        drop(persistence);

        let mut persistence2 = GinPersistence::new(config).unwrap();
        let loaded = persistence2.load().unwrap();

        // WAL should have been replayed
    }
}
```

## Notes

- Separate files for keys and postings allows efficient updates
- WAL enables crash recovery
- Metadata tracks schema for evolution
- Could use B-Tree file for sorted key access
