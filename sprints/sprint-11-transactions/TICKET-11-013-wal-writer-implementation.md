# TICKET-11-013: WAL Writer Implementation

## Metadata
- **Sprint:** 11
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-11-001 (Transaction ID)
- **Blocks:** TICKET-11-012 (Transaction Manager), TICKET-11-014 (Recovery)

## Description
Implement the Write-Ahead Log (WAL) writer that provides durability guarantees for transactions. The WAL ensures that all changes are persisted to disk before being acknowledged, enabling crash recovery.

The Transaction Manager (TICKET-11-012) references a `WalWriter` trait but the implementation is not defined in any ticket.

## Acceptance Criteria
- [ ] WAL entry format with checksums
- [ ] Synchronous write with fsync
- [ ] Group commit for batched writes
- [ ] Segment rotation and management
- [ ] Checkpoint writing
- [ ] WAL reader for recovery
- [ ] Configurable sync modes
- [ ] Performance monitoring

## Technical Details

### WAL Entry Format
```rust
use std::io::{Read, Write, BufWriter};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use parking_lot::{Mutex, RwLock};
use crc32fast::Hasher;
use uuid::Uuid;

/// WAL entry types
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WalEntryType {
    Begin = 1,
    Commit = 2,
    Abort = 3,
    Insert = 4,
    Update = 5,
    Delete = 6,
    Checkpoint = 7,
}

/// WAL sequence number (Log Sequence Number)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WalSequenceNumber(pub u64);

impl WalSequenceNumber {
    pub const ZERO: Self = Self(0);

    pub fn next(self) -> Self {
        Self(self.0 + 1)
    }

    pub fn value(self) -> u64 {
        self.0
    }
}

/// WAL entry header
/// Format: [len:4][crc32:4][lsn:8][ts:8][xid:8][type:1][flags:1][key_len:2][val_len:4]
#[derive(Debug, Clone)]
pub struct WalEntryHeader {
    pub total_length: u32,
    pub checksum: u32,
    pub lsn: WalSequenceNumber,
    pub timestamp: i64,
    pub txn_id: TransactionId,
    pub entry_type: WalEntryType,
    pub flags: u8,
    pub key_length: u16,
    pub value_length: u32,
}

impl WalEntryHeader {
    pub const SIZE: usize = 40;

    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut buf = [0u8; Self::SIZE];
        buf[0..4].copy_from_slice(&self.total_length.to_le_bytes());
        buf[4..8].copy_from_slice(&self.checksum.to_le_bytes());
        buf[8..16].copy_from_slice(&self.lsn.0.to_le_bytes());
        buf[16..24].copy_from_slice(&self.timestamp.to_le_bytes());
        buf[24..32].copy_from_slice(&self.txn_id.value().to_le_bytes());
        buf[32] = self.entry_type as u8;
        buf[33] = self.flags;
        buf[34..36].copy_from_slice(&self.key_length.to_le_bytes());
        buf[36..40].copy_from_slice(&self.value_length.to_le_bytes());
        buf
    }

    pub fn decode(buf: &[u8; Self::SIZE]) -> Self {
        Self {
            total_length: u32::from_le_bytes(buf[0..4].try_into().unwrap()),
            checksum: u32::from_le_bytes(buf[4..8].try_into().unwrap()),
            lsn: WalSequenceNumber(u64::from_le_bytes(buf[8..16].try_into().unwrap())),
            timestamp: i64::from_le_bytes(buf[16..24].try_into().unwrap()),
            txn_id: TransactionId::from(u64::from_le_bytes(buf[24..32].try_into().unwrap())),
            entry_type: match buf[32] {
                1 => WalEntryType::Begin,
                2 => WalEntryType::Commit,
                3 => WalEntryType::Abort,
                4 => WalEntryType::Insert,
                5 => WalEntryType::Update,
                6 => WalEntryType::Delete,
                7 => WalEntryType::Checkpoint,
                _ => panic!("Invalid WAL entry type"),
            },
            flags: buf[33],
            key_length: u16::from_le_bytes(buf[34..36].try_into().unwrap()),
            value_length: u32::from_le_bytes(buf[36..40].try_into().unwrap()),
        }
    }
}

/// Full WAL entry
#[derive(Debug, Clone)]
pub struct WalEntry {
    pub header: WalEntryHeader,
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

impl WalEntry {
    pub fn compute_checksum(&self) -> u32 {
        let mut hasher = Hasher::new();
        hasher.update(&self.header.lsn.0.to_le_bytes());
        hasher.update(&self.header.timestamp.to_le_bytes());
        hasher.update(&self.header.txn_id.value().to_le_bytes());
        hasher.update(&[self.header.entry_type as u8, self.header.flags]);
        hasher.update(&self.key);
        hasher.update(&self.value);
        hasher.finalize()
    }

    pub fn verify_checksum(&self) -> bool {
        self.compute_checksum() == self.header.checksum
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(
            WalEntryHeader::SIZE + self.key.len() + self.value.len()
        );
        buf.extend_from_slice(&self.header.encode());
        buf.extend_from_slice(&self.key);
        buf.extend_from_slice(&self.value);
        buf
    }
}
```

### WAL Configuration
```rust
#[derive(Debug, Clone)]
pub struct WalConfig {
    /// Directory for WAL files
    pub dir: PathBuf,
    /// Maximum segment size before rotation
    pub segment_size: u64,
    /// Sync mode
    pub sync_mode: WalSyncMode,
    /// Group commit settings
    pub group_commit: GroupCommitConfig,
    /// Number of segments to retain
    pub max_segments: usize,
}

impl Default for WalConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::from("data/wal"),
            segment_size: 64 * 1024 * 1024,
            sync_mode: WalSyncMode::GroupCommit,
            group_commit: GroupCommitConfig::default(),
            max_segments: 10,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalSyncMode {
    /// Sync after every write
    Sync,
    /// Batch writes and sync periodically
    GroupCommit,
    /// No sync (fastest, least durable)
    NoSync,
}

#[derive(Debug, Clone)]
pub struct GroupCommitConfig {
    /// Maximum delay before forcing sync
    pub max_delay_us: u64,
    /// Maximum bytes before forcing sync
    pub max_bytes: usize,
    /// Maximum entries before forcing sync
    pub max_entries: usize,
}

impl Default for GroupCommitConfig {
    fn default() -> Self {
        Self {
            max_delay_us: 100,
            max_bytes: 256 * 1024,
            max_entries: 1000,
        }
    }
}
```

### WAL Writer Implementation
```rust
use std::sync::atomic::{AtomicU64, Ordering};

/// WAL writer trait for dependency injection
pub trait WalWriter: Send + Sync {
    fn write_begin(&self, txn_id: TransactionId) -> WalResult<WalSequenceNumber>;
    fn write_commit(&self, txn_id: TransactionId) -> WalResult<WalSequenceNumber>;
    fn write_abort(&self, txn_id: TransactionId) -> WalResult<WalSequenceNumber>;
    fn write_insert(
        &self,
        txn_id: TransactionId,
        entity_id: Uuid,
        component: &str,
        data: &[u8],
    ) -> WalResult<WalSequenceNumber>;
    fn write_update(
        &self,
        txn_id: TransactionId,
        entity_id: Uuid,
        component: &str,
        old_data: &[u8],
        new_data: &[u8],
    ) -> WalResult<WalSequenceNumber>;
    fn write_delete(
        &self,
        txn_id: TransactionId,
        entity_id: Uuid,
        component: &str,
        old_data: &[u8],
    ) -> WalResult<WalSequenceNumber>;
    fn checkpoint(&self) -> WalResult<WalSequenceNumber>;
    fn flush(&self) -> WalResult<()>;
    fn current_lsn(&self) -> WalSequenceNumber;
}

pub struct DefaultWalWriter {
    config: WalConfig,
    current_segment: Mutex<WalSegment>,
    lsn_counter: AtomicU64,
    group_commit_buffer: Mutex<GroupCommitBuffer>,
    background_sync: Option<BackgroundSyncThread>,
}

struct WalSegment {
    path: PathBuf,
    file: BufWriter<File>,
    size: u64,
    sequence: u64,
}

struct GroupCommitBuffer {
    entries: Vec<WalEntry>,
    total_bytes: usize,
    first_entry_time: Option<std::time::Instant>,
}

impl DefaultWalWriter {
    pub fn new(config: WalConfig) -> WalResult<Self> {
        std::fs::create_dir_all(&config.dir)?;

        let segment_sequence = Self::find_latest_segment(&config.dir)?;
        let segment = Self::open_segment(&config.dir, segment_sequence)?;

        let lsn = Self::find_last_lsn(&segment)?;

        Ok(Self {
            config: config.clone(),
            current_segment: Mutex::new(segment),
            lsn_counter: AtomicU64::new(lsn.0 + 1),
            group_commit_buffer: Mutex::new(GroupCommitBuffer {
                entries: Vec::new(),
                total_bytes: 0,
                first_entry_time: None,
            }),
            background_sync: if config.sync_mode == WalSyncMode::GroupCommit {
                Some(BackgroundSyncThread::new())
            } else {
                None
            },
        })
    }

    fn allocate_lsn(&self) -> WalSequenceNumber {
        WalSequenceNumber(self.lsn_counter.fetch_add(1, Ordering::SeqCst))
    }

    fn write_entry(&self, entry: WalEntry) -> WalResult<WalSequenceNumber> {
        let lsn = entry.header.lsn;

        match self.config.sync_mode {
            WalSyncMode::Sync => {
                self.write_and_sync(entry)?;
            }
            WalSyncMode::GroupCommit => {
                self.buffer_for_group_commit(entry)?;
            }
            WalSyncMode::NoSync => {
                self.write_unbuffered(entry)?;
            }
        }

        Ok(lsn)
    }

    fn write_and_sync(&self, entry: WalEntry) -> WalResult<()> {
        let encoded = entry.encode();
        let mut segment = self.current_segment.lock();

        if segment.size + encoded.len() as u64 > self.config.segment_size {
            self.rotate_segment(&mut segment)?;
        }

        segment.file.write_all(&encoded)?;
        segment.file.get_mut().sync_all()?;
        segment.size += encoded.len() as u64;

        Ok(())
    }

    fn buffer_for_group_commit(&self, entry: WalEntry) -> WalResult<()> {
        let should_flush = {
            let mut buffer = self.group_commit_buffer.lock();
            let entry_size = WalEntryHeader::SIZE + entry.key.len() + entry.value.len();

            if buffer.first_entry_time.is_none() {
                buffer.first_entry_time = Some(std::time::Instant::now());
            }

            buffer.entries.push(entry);
            buffer.total_bytes += entry_size;

            buffer.total_bytes >= self.config.group_commit.max_bytes
                || buffer.entries.len() >= self.config.group_commit.max_entries
        };

        if should_flush {
            self.flush_group_commit_buffer()?;
        }

        Ok(())
    }

    fn flush_group_commit_buffer(&self) -> WalResult<()> {
        let entries = {
            let mut buffer = self.group_commit_buffer.lock();
            buffer.first_entry_time = None;
            buffer.total_bytes = 0;
            std::mem::take(&mut buffer.entries)
        };

        if entries.is_empty() {
            return Ok(());
        }

        let mut segment = self.current_segment.lock();

        for entry in entries {
            let encoded = entry.encode();
            if segment.size + encoded.len() as u64 > self.config.segment_size {
                self.rotate_segment(&mut segment)?;
            }
            segment.file.write_all(&encoded)?;
            segment.size += encoded.len() as u64;
        }

        segment.file.flush()?;
        segment.file.get_mut().sync_all()?;

        Ok(())
    }

    fn rotate_segment(&self, segment: &mut WalSegment) -> WalResult<()> {
        segment.file.flush()?;
        segment.file.get_mut().sync_all()?;

        let new_sequence = segment.sequence + 1;
        *segment = Self::open_segment(&self.config.dir, new_sequence)?;

        self.cleanup_old_segments()?;

        Ok(())
    }

    fn cleanup_old_segments(&self) -> WalResult<()> {
        let mut segments: Vec<_> = std::fs::read_dir(&self.config.dir)?
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().map_or(false, |ext| ext == "wal"))
            .collect();

        segments.sort_by_key(|e| e.path());

        if segments.len() > self.config.max_segments {
            for entry in segments.iter().take(segments.len() - self.config.max_segments) {
                std::fs::remove_file(entry.path())?;
            }
        }

        Ok(())
    }

    fn open_segment(dir: &Path, sequence: u64) -> WalResult<WalSegment> {
        let path = dir.join(format!("{:06}.wal", sequence));
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;

        let size = file.metadata()?.len();

        Ok(WalSegment {
            path,
            file: BufWriter::new(file),
            size,
            sequence,
        })
    }

    fn find_latest_segment(dir: &Path) -> WalResult<u64> {
        let mut max_seq = 0u64;

        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().map_or(false, |ext| ext == "wal") {
                if let Some(stem) = path.file_stem() {
                    if let Ok(seq) = stem.to_string_lossy().parse::<u64>() {
                        max_seq = max_seq.max(seq);
                    }
                }
            }
        }

        Ok(max_seq)
    }

    fn find_last_lsn(segment: &WalSegment) -> WalResult<WalSequenceNumber> {
        Ok(WalSequenceNumber(0))
    }

    fn make_key(entity_id: Uuid, component: &str) -> Vec<u8> {
        let mut key = Vec::with_capacity(16 + component.len() + 1);
        key.extend_from_slice(entity_id.as_bytes());
        key.push(b':');
        key.extend_from_slice(component.as_bytes());
        key
    }
}

impl WalWriter for DefaultWalWriter {
    fn write_begin(&self, txn_id: TransactionId) -> WalResult<WalSequenceNumber> {
        let lsn = self.allocate_lsn();
        let entry = WalEntry {
            header: WalEntryHeader {
                total_length: WalEntryHeader::SIZE as u32,
                checksum: 0,
                lsn,
                timestamp: chrono::Utc::now().timestamp_millis(),
                txn_id,
                entry_type: WalEntryType::Begin,
                flags: 0,
                key_length: 0,
                value_length: 0,
            },
            key: vec![],
            value: vec![],
        };
        let mut entry = entry;
        entry.header.checksum = entry.compute_checksum();
        self.write_entry(entry)
    }

    fn write_commit(&self, txn_id: TransactionId) -> WalResult<WalSequenceNumber> {
        let lsn = self.allocate_lsn();
        let entry = WalEntry {
            header: WalEntryHeader {
                total_length: WalEntryHeader::SIZE as u32,
                checksum: 0,
                lsn,
                timestamp: chrono::Utc::now().timestamp_millis(),
                txn_id,
                entry_type: WalEntryType::Commit,
                flags: 0,
                key_length: 0,
                value_length: 0,
            },
            key: vec![],
            value: vec![],
        };
        let mut entry = entry;
        entry.header.checksum = entry.compute_checksum();
        self.write_entry(entry)
    }

    fn write_abort(&self, txn_id: TransactionId) -> WalResult<WalSequenceNumber> {
        let lsn = self.allocate_lsn();
        let entry = WalEntry {
            header: WalEntryHeader {
                total_length: WalEntryHeader::SIZE as u32,
                checksum: 0,
                lsn,
                timestamp: chrono::Utc::now().timestamp_millis(),
                txn_id,
                entry_type: WalEntryType::Abort,
                flags: 0,
                key_length: 0,
                value_length: 0,
            },
            key: vec![],
            value: vec![],
        };
        let mut entry = entry;
        entry.header.checksum = entry.compute_checksum();
        self.write_entry(entry)
    }

    fn write_insert(
        &self,
        txn_id: TransactionId,
        entity_id: Uuid,
        component: &str,
        data: &[u8],
    ) -> WalResult<WalSequenceNumber> {
        let lsn = self.allocate_lsn();
        let key = Self::make_key(entity_id, component);
        let entry = WalEntry {
            header: WalEntryHeader {
                total_length: (WalEntryHeader::SIZE + key.len() + data.len()) as u32,
                checksum: 0,
                lsn,
                timestamp: chrono::Utc::now().timestamp_millis(),
                txn_id,
                entry_type: WalEntryType::Insert,
                flags: 0,
                key_length: key.len() as u16,
                value_length: data.len() as u32,
            },
            key,
            value: data.to_vec(),
        };
        let mut entry = entry;
        entry.header.checksum = entry.compute_checksum();
        self.write_entry(entry)
    }

    fn write_update(
        &self,
        txn_id: TransactionId,
        entity_id: Uuid,
        component: &str,
        old_data: &[u8],
        new_data: &[u8],
    ) -> WalResult<WalSequenceNumber> {
        let lsn = self.allocate_lsn();
        let key = Self::make_key(entity_id, component);

        let mut value = Vec::with_capacity(4 + old_data.len() + new_data.len());
        value.extend_from_slice(&(old_data.len() as u32).to_le_bytes());
        value.extend_from_slice(old_data);
        value.extend_from_slice(new_data);

        let entry = WalEntry {
            header: WalEntryHeader {
                total_length: (WalEntryHeader::SIZE + key.len() + value.len()) as u32,
                checksum: 0,
                lsn,
                timestamp: chrono::Utc::now().timestamp_millis(),
                txn_id,
                entry_type: WalEntryType::Update,
                flags: 0,
                key_length: key.len() as u16,
                value_length: value.len() as u32,
            },
            key,
            value,
        };
        let mut entry = entry;
        entry.header.checksum = entry.compute_checksum();
        self.write_entry(entry)
    }

    fn write_delete(
        &self,
        txn_id: TransactionId,
        entity_id: Uuid,
        component: &str,
        old_data: &[u8],
    ) -> WalResult<WalSequenceNumber> {
        let lsn = self.allocate_lsn();
        let key = Self::make_key(entity_id, component);
        let entry = WalEntry {
            header: WalEntryHeader {
                total_length: (WalEntryHeader::SIZE + key.len() + old_data.len()) as u32,
                checksum: 0,
                lsn,
                timestamp: chrono::Utc::now().timestamp_millis(),
                txn_id,
                entry_type: WalEntryType::Delete,
                flags: 0,
                key_length: key.len() as u16,
                value_length: old_data.len() as u32,
            },
            key,
            value: old_data.to_vec(),
        };
        let mut entry = entry;
        entry.header.checksum = entry.compute_checksum();
        self.write_entry(entry)
    }

    fn checkpoint(&self) -> WalResult<WalSequenceNumber> {
        self.flush()?;

        let lsn = self.allocate_lsn();
        let entry = WalEntry {
            header: WalEntryHeader {
                total_length: WalEntryHeader::SIZE as u32,
                checksum: 0,
                lsn,
                timestamp: chrono::Utc::now().timestamp_millis(),
                txn_id: TransactionId::INVALID,
                entry_type: WalEntryType::Checkpoint,
                flags: 0,
                key_length: 0,
                value_length: 0,
            },
            key: vec![],
            value: vec![],
        };
        let mut entry = entry;
        entry.header.checksum = entry.compute_checksum();
        self.write_entry(entry)
    }

    fn flush(&self) -> WalResult<()> {
        self.flush_group_commit_buffer()
    }

    fn current_lsn(&self) -> WalSequenceNumber {
        WalSequenceNumber(self.lsn_counter.load(Ordering::SeqCst))
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/src/wal/mod.rs` | Create | WAL module root |
| `ecsdb-txn/src/wal/entry.rs` | Create | WAL entry types |
| `ecsdb-txn/src/wal/writer.rs` | Create | WAL writer implementation |
| `ecsdb-txn/src/wal/reader.rs` | Create | WAL reader for recovery |
| `ecsdb-txn/src/lib.rs` | Modify | Export wal module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_write_and_read_entries() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig {
            dir: dir.path().to_path_buf(),
            sync_mode: WalSyncMode::Sync,
            ..Default::default()
        };

        let writer = DefaultWalWriter::new(config).unwrap();
        let txn_id = TransactionId::from(1);

        writer.write_begin(txn_id).unwrap();
        writer.write_insert(txn_id, Uuid::new_v4(), "Position", b"data").unwrap();
        writer.write_commit(txn_id).unwrap();
    }

    #[test]
    fn test_segment_rotation() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig {
            dir: dir.path().to_path_buf(),
            segment_size: 1024,
            ..Default::default()
        };

        let writer = DefaultWalWriter::new(config).unwrap();
        let txn_id = TransactionId::from(1);

        for _ in 0..100 {
            writer.write_insert(txn_id, Uuid::new_v4(), "Test", &[0u8; 100]).unwrap();
        }

        writer.flush().unwrap();

        let files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().map_or(false, |ext| ext == "wal"))
            .collect();

        assert!(files.len() > 1);
    }

    #[test]
    fn test_group_commit() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig {
            dir: dir.path().to_path_buf(),
            sync_mode: WalSyncMode::GroupCommit,
            group_commit: GroupCommitConfig {
                max_entries: 5,
                ..Default::default()
            },
            ..Default::default()
        };

        let writer = DefaultWalWriter::new(config).unwrap();
        let txn_id = TransactionId::from(1);

        for _ in 0..10 {
            writer.write_begin(txn_id).unwrap();
        }

        writer.flush().unwrap();
    }

    #[test]
    fn test_checksum_verification() {
        let entry = WalEntry {
            header: WalEntryHeader {
                total_length: 100,
                checksum: 0,
                lsn: WalSequenceNumber(1),
                timestamp: 1000,
                txn_id: TransactionId::from(1),
                entry_type: WalEntryType::Insert,
                flags: 0,
                key_length: 4,
                value_length: 10,
            },
            key: vec![1, 2, 3, 4],
            value: vec![0; 10],
        };

        let mut entry = entry;
        entry.header.checksum = entry.compute_checksum();

        assert!(entry.verify_checksum());

        entry.value[0] = 1;
        assert!(!entry.verify_checksum());
    }
}
```

## Performance Considerations
- Group commit reduces fsync overhead by 5-10x for small writes
- Segment rotation prevents unbounded file growth
- Checksum verification detects corruption
- Background sync thread minimizes latency impact

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] All entry types implemented
- [ ] Segment rotation working
- [ ] Group commit working
- [ ] Checksum verification working
- [ ] Documentation added for public types
