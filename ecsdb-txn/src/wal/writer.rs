//! WAL writer implementation.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use parking_lot::Mutex;
use uuid::Uuid;

use crate::id::TransactionId;
use super::config::{WalConfig, WalSyncMode};
use super::entry::{WalEntry, WalEntryType, WalSequenceNumber};
use super::error::WalResult;

/// Statistics for WAL operations.
#[derive(Debug, Default)]
pub struct WalStats {
    /// Total entries written.
    pub entries_written: AtomicU64,
    /// Total bytes written.
    pub bytes_written: AtomicU64,
    /// Number of segment rotations.
    pub segment_rotations: AtomicU64,
    /// Number of syncs performed.
    pub syncs_performed: AtomicU64,
    /// Number of group commit flushes.
    pub group_flushes: AtomicU64,
}

impl WalStats {
    /// Create new stats.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an entry write.
    fn record_write(&self, bytes: usize) {
        self.entries_written.fetch_add(1, Ordering::Relaxed);
        self.bytes_written.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    /// Record a segment rotation.
    fn record_rotation(&self) {
        self.segment_rotations.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a sync.
    fn record_sync(&self) {
        self.syncs_performed.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a group flush.
    fn record_group_flush(&self) {
        self.group_flushes.fetch_add(1, Ordering::Relaxed);
    }

    /// Get a snapshot of the stats.
    pub fn snapshot(&self) -> WalStatsSnapshot {
        WalStatsSnapshot {
            entries_written: self.entries_written.load(Ordering::Relaxed),
            bytes_written: self.bytes_written.load(Ordering::Relaxed),
            segment_rotations: self.segment_rotations.load(Ordering::Relaxed),
            syncs_performed: self.syncs_performed.load(Ordering::Relaxed),
            group_flushes: self.group_flushes.load(Ordering::Relaxed),
        }
    }
}

/// Point-in-time snapshot of WAL stats.
#[derive(Debug, Clone, Default)]
pub struct WalStatsSnapshot {
    /// Total entries written.
    pub entries_written: u64,
    /// Total bytes written.
    pub bytes_written: u64,
    /// Number of segment rotations.
    pub segment_rotations: u64,
    /// Number of syncs performed.
    pub syncs_performed: u64,
    /// Number of group commit flushes.
    pub group_flushes: u64,
}

/// WAL segment file.
struct WalSegment {
    /// Path to the segment file.
    #[allow(dead_code)]
    path: PathBuf,
    /// Buffered file handle.
    file: BufWriter<File>,
    /// Current size in bytes.
    size: u64,
    /// Segment sequence number.
    sequence: u64,
}

impl WalSegment {
    /// Open or create a segment file.
    fn open(dir: &Path, sequence: u64) -> WalResult<Self> {
        let path = dir.join(format!("{:06}.wal", sequence));
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;

        let size = file.metadata()?.len();

        Ok(Self {
            path,
            file: BufWriter::new(file),
            size,
            sequence,
        })
    }

    /// Write bytes to the segment.
    fn write(&mut self, data: &[u8]) -> WalResult<()> {
        self.file.write_all(data)?;
        self.size += data.len() as u64;
        Ok(())
    }

    /// Flush the buffer (but don't sync to disk).
    #[allow(dead_code)]
    fn flush(&mut self) -> WalResult<()> {
        self.file.flush()?;
        Ok(())
    }

    /// Sync to disk.
    fn sync(&mut self) -> WalResult<()> {
        self.file.flush()?;
        self.file.get_mut().sync_all()?;
        Ok(())
    }
}

/// Group commit buffer.
struct GroupCommitBuffer {
    /// Buffered entries.
    entries: Vec<WalEntry>,
    /// Total bytes in buffer.
    total_bytes: usize,
    /// Time of first entry in buffer.
    first_entry_time: Option<Instant>,
}

impl GroupCommitBuffer {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            total_bytes: 0,
            first_entry_time: None,
        }
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn add(&mut self, entry: WalEntry) {
        let size = entry.size();
        if self.first_entry_time.is_none() {
            self.first_entry_time = Some(Instant::now());
        }
        self.entries.push(entry);
        self.total_bytes += size;
    }

    fn take(&mut self) -> Vec<WalEntry> {
        self.first_entry_time = None;
        self.total_bytes = 0;
        std::mem::take(&mut self.entries)
    }
}

/// WAL writer implementation.
pub struct WalWriter {
    /// Configuration.
    config: WalConfig,
    /// Current segment.
    current_segment: Mutex<WalSegment>,
    /// LSN counter.
    lsn_counter: AtomicU64,
    /// Group commit buffer.
    group_buffer: Mutex<GroupCommitBuffer>,
    /// Statistics.
    stats: WalStats,
}

impl WalWriter {
    /// Create a new WAL writer.
    pub fn new(config: WalConfig) -> WalResult<Self> {
        std::fs::create_dir_all(&config.dir)?;

        let segment_sequence = Self::find_latest_segment(&config.dir)?;
        let segment = WalSegment::open(&config.dir, segment_sequence)?;
        let lsn = Self::scan_last_lsn(&config.dir, segment_sequence)?;

        Ok(Self {
            config,
            current_segment: Mutex::new(segment),
            lsn_counter: AtomicU64::new(lsn.0 + 1),
            group_buffer: Mutex::new(GroupCommitBuffer::new()),
            stats: WalStats::new(),
        })
    }

    /// Allocate a new LSN.
    fn allocate_lsn(&self) -> WalSequenceNumber {
        WalSequenceNumber(self.lsn_counter.fetch_add(1, Ordering::SeqCst))
    }

    /// Get the current LSN.
    pub fn current_lsn(&self) -> WalSequenceNumber {
        WalSequenceNumber(self.lsn_counter.load(Ordering::SeqCst))
    }

    /// Get the WAL statistics.
    pub fn stats(&self) -> &WalStats {
        &self.stats
    }

    /// Write a begin entry.
    pub fn write_begin(&self, txn_id: TransactionId) -> WalResult<WalSequenceNumber> {
        let lsn = self.allocate_lsn();
        let entry = WalEntry::transaction_control(
            lsn,
            chrono::Utc::now().timestamp_millis(),
            txn_id,
            WalEntryType::Begin,
        );
        self.write_entry(entry)?;
        Ok(lsn)
    }

    /// Write a commit entry.
    pub fn write_commit(&self, txn_id: TransactionId) -> WalResult<WalSequenceNumber> {
        let lsn = self.allocate_lsn();
        let entry = WalEntry::transaction_control(
            lsn,
            chrono::Utc::now().timestamp_millis(),
            txn_id,
            WalEntryType::Commit,
        );
        self.write_entry(entry)?;
        Ok(lsn)
    }

    /// Write an abort entry.
    pub fn write_abort(&self, txn_id: TransactionId) -> WalResult<WalSequenceNumber> {
        let lsn = self.allocate_lsn();
        let entry = WalEntry::transaction_control(
            lsn,
            chrono::Utc::now().timestamp_millis(),
            txn_id,
            WalEntryType::Abort,
        );
        self.write_entry(entry)?;
        Ok(lsn)
    }

    /// Write an insert entry.
    pub fn write_insert(
        &self,
        txn_id: TransactionId,
        entity_id: Uuid,
        component: &str,
        data: &[u8],
    ) -> WalResult<WalSequenceNumber> {
        let lsn = self.allocate_lsn();
        let key = Self::make_key(entity_id, component);
        let entry = WalEntry::new(
            lsn,
            chrono::Utc::now().timestamp_millis(),
            txn_id,
            WalEntryType::Insert,
            0,
            key,
            data.to_vec(),
        );
        self.write_entry(entry)?;
        Ok(lsn)
    }

    /// Write an update entry.
    pub fn write_update(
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

        let entry = WalEntry::new(
            lsn,
            chrono::Utc::now().timestamp_millis(),
            txn_id,
            WalEntryType::Update,
            0,
            key,
            value,
        );
        self.write_entry(entry)?;
        Ok(lsn)
    }

    /// Write a delete entry.
    pub fn write_delete(
        &self,
        txn_id: TransactionId,
        entity_id: Uuid,
        component: &str,
        old_data: &[u8],
    ) -> WalResult<WalSequenceNumber> {
        let lsn = self.allocate_lsn();
        let key = Self::make_key(entity_id, component);
        let entry = WalEntry::new(
            lsn,
            chrono::Utc::now().timestamp_millis(),
            txn_id,
            WalEntryType::Delete,
            0,
            key,
            old_data.to_vec(),
        );
        self.write_entry(entry)?;
        Ok(lsn)
    }

    /// Write a checkpoint entry.
    pub fn checkpoint(&self) -> WalResult<WalSequenceNumber> {
        self.flush()?;

        let lsn = self.allocate_lsn();
        let entry = WalEntry::checkpoint(lsn, chrono::Utc::now().timestamp_millis());

        let encoded = entry.encode();
        let mut segment = self.current_segment.lock();

        if segment.size + encoded.len() as u64 > self.config.segment_size {
            self.rotate_segment(&mut segment)?;
        }

        segment.write(&encoded)?;
        segment.sync()?;
        self.stats.record_write(encoded.len());
        self.stats.record_sync();

        Ok(lsn)
    }

    /// Flush all buffered entries to disk.
    pub fn flush(&self) -> WalResult<()> {
        self.flush_group_buffer()?;
        Ok(())
    }

    /// Write an entry according to the sync mode.
    fn write_entry(&self, entry: WalEntry) -> WalResult<()> {
        match self.config.sync_mode {
            WalSyncMode::Sync => self.write_and_sync(entry),
            WalSyncMode::GroupCommit => self.buffer_for_group_commit(entry),
            WalSyncMode::NoSync => self.write_unbuffered(entry),
        }
    }

    /// Write and immediately sync.
    fn write_and_sync(&self, entry: WalEntry) -> WalResult<()> {
        let encoded = entry.encode();
        let mut segment = self.current_segment.lock();

        if segment.size + encoded.len() as u64 > self.config.segment_size {
            self.rotate_segment(&mut segment)?;
        }

        segment.write(&encoded)?;
        segment.sync()?;
        self.stats.record_write(encoded.len());
        self.stats.record_sync();

        Ok(())
    }

    /// Write without sync.
    fn write_unbuffered(&self, entry: WalEntry) -> WalResult<()> {
        let encoded = entry.encode();
        let mut segment = self.current_segment.lock();

        if segment.size + encoded.len() as u64 > self.config.segment_size {
            self.rotate_segment(&mut segment)?;
        }

        segment.write(&encoded)?;
        self.stats.record_write(encoded.len());

        Ok(())
    }

    /// Buffer entry for group commit.
    fn buffer_for_group_commit(&self, entry: WalEntry) -> WalResult<()> {
        let should_flush = {
            let mut buffer = self.group_buffer.lock();
            buffer.add(entry);

            buffer.total_bytes >= self.config.group_commit.max_bytes
                || buffer.entries.len() >= self.config.group_commit.max_entries
        };

        if should_flush {
            self.flush_group_buffer()?;
        }

        Ok(())
    }

    /// Flush the group commit buffer.
    fn flush_group_buffer(&self) -> WalResult<()> {
        let entries = {
            let mut buffer = self.group_buffer.lock();
            if buffer.is_empty() {
                return Ok(());
            }
            buffer.take()
        };

        let mut segment = self.current_segment.lock();
        let mut total_bytes = 0;

        for entry in entries {
            let encoded = entry.encode();
            if segment.size + encoded.len() as u64 > self.config.segment_size {
                self.rotate_segment(&mut segment)?;
            }
            segment.write(&encoded)?;
            total_bytes += encoded.len();
        }

        segment.sync()?;
        self.stats.bytes_written.fetch_add(total_bytes as u64, Ordering::Relaxed);
        self.stats.record_sync();
        self.stats.record_group_flush();

        Ok(())
    }

    /// Rotate to a new segment.
    fn rotate_segment(&self, segment: &mut WalSegment) -> WalResult<()> {
        segment.sync()?;

        let new_sequence = segment.sequence + 1;
        *segment = WalSegment::open(&self.config.dir, new_sequence)?;
        self.stats.record_rotation();

        self.cleanup_old_segments()?;

        Ok(())
    }

    /// Clean up old segment files.
    fn cleanup_old_segments(&self) -> WalResult<()> {
        let mut segments: Vec<_> = std::fs::read_dir(&self.config.dir)?
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "wal"))
            .collect();

        segments.sort_by_key(|e| e.path());

        if segments.len() > self.config.max_segments {
            for entry in segments.iter().take(segments.len() - self.config.max_segments) {
                std::fs::remove_file(entry.path())?;
            }
        }

        Ok(())
    }

    /// Find the latest segment sequence number in a directory.
    fn find_latest_segment(dir: &Path) -> WalResult<u64> {
        let mut max_seq = 0u64;

        if !dir.exists() {
            return Ok(0);
        }

        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "wal") {
                if let Some(stem) = path.file_stem() {
                    if let Ok(seq) = stem.to_string_lossy().parse::<u64>() {
                        max_seq = max_seq.max(seq);
                    }
                }
            }
        }

        Ok(max_seq)
    }

    /// Scan the last LSN from segment files.
    fn scan_last_lsn(_dir: &Path, _segment_sequence: u64) -> WalResult<WalSequenceNumber> {
        Ok(WalSequenceNumber::ZERO)
    }

    /// Create a key from entity ID and component name.
    fn make_key(entity_id: Uuid, component: &str) -> Vec<u8> {
        let mut key = Vec::with_capacity(16 + 1 + component.len());
        key.extend_from_slice(entity_id.as_bytes());
        key.push(b':');
        key.extend_from_slice(component.as_bytes());
        key
    }
}

impl std::fmt::Debug for WalWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WalWriter")
            .field("dir", &self.config.dir)
            .field("sync_mode", &self.config.sync_mode)
            .field("current_lsn", &self.current_lsn())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_wal_writer_new() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path());
        let writer = WalWriter::new(config).unwrap();

        assert_eq!(writer.current_lsn(), WalSequenceNumber::new(1));
    }

    #[test]
    fn test_wal_writer_write_begin() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path()).sync_mode(WalSyncMode::Sync);
        let writer = WalWriter::new(config).unwrap();

        let txn_id = TransactionId::new(1);
        let lsn = writer.write_begin(txn_id).unwrap();

        assert_eq!(lsn, WalSequenceNumber::new(1));
        assert_eq!(writer.current_lsn(), WalSequenceNumber::new(2));
    }

    #[test]
    fn test_wal_writer_write_commit() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path()).sync_mode(WalSyncMode::Sync);
        let writer = WalWriter::new(config).unwrap();

        let txn_id = TransactionId::new(1);
        writer.write_begin(txn_id).unwrap();
        let lsn = writer.write_commit(txn_id).unwrap();

        assert_eq!(lsn, WalSequenceNumber::new(2));
    }

    #[test]
    fn test_wal_writer_write_abort() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path()).sync_mode(WalSyncMode::Sync);
        let writer = WalWriter::new(config).unwrap();

        let txn_id = TransactionId::new(1);
        writer.write_begin(txn_id).unwrap();
        let lsn = writer.write_abort(txn_id).unwrap();

        assert_eq!(lsn, WalSequenceNumber::new(2));
    }

    #[test]
    fn test_wal_writer_write_insert() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path()).sync_mode(WalSyncMode::Sync);
        let writer = WalWriter::new(config).unwrap();

        let txn_id = TransactionId::new(1);
        let entity_id = Uuid::new_v4();
        let data = b"test data";

        writer.write_begin(txn_id).unwrap();
        let lsn = writer.write_insert(txn_id, entity_id, "Position", data).unwrap();

        assert_eq!(lsn, WalSequenceNumber::new(2));
    }

    #[test]
    fn test_wal_writer_write_update() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path()).sync_mode(WalSyncMode::Sync);
        let writer = WalWriter::new(config).unwrap();

        let txn_id = TransactionId::new(1);
        let entity_id = Uuid::new_v4();

        writer.write_begin(txn_id).unwrap();
        let lsn = writer
            .write_update(txn_id, entity_id, "Position", b"old", b"new")
            .unwrap();

        assert_eq!(lsn, WalSequenceNumber::new(2));
    }

    #[test]
    fn test_wal_writer_write_delete() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path()).sync_mode(WalSyncMode::Sync);
        let writer = WalWriter::new(config).unwrap();

        let txn_id = TransactionId::new(1);
        let entity_id = Uuid::new_v4();

        writer.write_begin(txn_id).unwrap();
        let lsn = writer.write_delete(txn_id, entity_id, "Position", b"data").unwrap();

        assert_eq!(lsn, WalSequenceNumber::new(2));
    }

    #[test]
    fn test_wal_writer_checkpoint() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path()).sync_mode(WalSyncMode::Sync);
        let writer = WalWriter::new(config).unwrap();

        let lsn = writer.checkpoint().unwrap();
        assert_eq!(lsn, WalSequenceNumber::new(1));
    }

    #[test]
    fn test_wal_writer_segment_rotation() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path())
            .segment_size(1024)
            .sync_mode(WalSyncMode::Sync);
        let writer = WalWriter::new(config).unwrap();

        let txn_id = TransactionId::new(1);

        for _ in 0..50 {
            writer.write_insert(txn_id, Uuid::new_v4(), "Test", &[0u8; 100]).unwrap();
        }

        let files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "wal"))
            .collect();

        assert!(files.len() > 1, "Expected multiple segments, got {}", files.len());
    }

    #[test]
    fn test_wal_writer_group_commit() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path())
            .sync_mode(WalSyncMode::GroupCommit)
            .group_commit(
                super::super::config::GroupCommitConfig::new()
                    .max_entries(5)
            );
        let writer = WalWriter::new(config).unwrap();

        let txn_id = TransactionId::new(1);

        for _ in 0..10 {
            writer.write_begin(txn_id).unwrap();
        }

        writer.flush().unwrap();

        let stats = writer.stats().snapshot();
        assert!(stats.group_flushes >= 1);
    }

    #[test]
    fn test_wal_writer_no_sync_mode() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path()).sync_mode(WalSyncMode::NoSync);
        let writer = WalWriter::new(config).unwrap();

        let txn_id = TransactionId::new(1);
        writer.write_begin(txn_id).unwrap();
        writer.write_commit(txn_id).unwrap();

        let stats = writer.stats().snapshot();
        assert_eq!(stats.syncs_performed, 0);
    }

    #[test]
    fn test_wal_writer_stats() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path()).sync_mode(WalSyncMode::Sync);
        let writer = WalWriter::new(config).unwrap();

        let txn_id = TransactionId::new(1);
        writer.write_begin(txn_id).unwrap();
        writer.write_insert(txn_id, Uuid::new_v4(), "Test", b"data").unwrap();
        writer.write_commit(txn_id).unwrap();

        let stats = writer.stats().snapshot();
        assert_eq!(stats.entries_written, 3);
        assert!(stats.bytes_written > 0);
        assert_eq!(stats.syncs_performed, 3);
    }

    #[test]
    fn test_wal_writer_cleanup_old_segments() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path())
            .segment_size(512)
            .max_segments(3)
            .sync_mode(WalSyncMode::Sync);
        let writer = WalWriter::new(config).unwrap();

        let txn_id = TransactionId::new(1);

        for _ in 0..100 {
            writer.write_insert(txn_id, Uuid::new_v4(), "Test", &[0u8; 100]).unwrap();
        }

        let files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "wal"))
            .collect();

        assert!(files.len() <= 3, "Expected at most 3 segments, got {}", files.len());
    }

    #[test]
    fn test_wal_writer_make_key() {
        let entity_id = Uuid::parse_str("12345678-1234-1234-1234-123456789abc").unwrap();
        let key = WalWriter::make_key(entity_id, "Position");

        assert_eq!(key.len(), 16 + 1 + "Position".len());
        assert_eq!(&key[16..17], b":");
        assert_eq!(&key[17..], b"Position");
    }

    #[test]
    fn test_wal_writer_debug() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path());
        let writer = WalWriter::new(config).unwrap();

        let debug_str = format!("{:?}", writer);
        assert!(debug_str.contains("WalWriter"));
        assert!(debug_str.contains("sync_mode"));
    }
}
