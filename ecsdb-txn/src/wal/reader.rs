//! WAL reader for recovery.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::entry::{WalEntry, WalEntryHeader, WalSequenceNumber};
use super::error::{WalError, WalResult};

/// WAL reader for reading entries from segment files.
pub struct WalReader {
    /// Directory containing WAL files.
    dir: PathBuf,
    /// Current segment being read.
    current_segment: Option<SegmentReader>,
    /// Segments to read (in order).
    segments: Vec<u64>,
    /// Index of current segment in segments vec.
    segment_index: usize,
    /// Whether to verify checksums.
    verify_checksums: bool,
    /// Last LSN read.
    last_lsn: WalSequenceNumber,
}

struct SegmentReader {
    file: BufReader<File>,
    #[allow(dead_code)]
    sequence: u64,
    offset: u64,
    size: u64,
}

impl SegmentReader {
    fn open(path: &Path, sequence: u64) -> WalResult<Self> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        Ok(Self {
            file: BufReader::new(file),
            sequence,
            offset: 0,
            size,
        })
    }

    fn has_more(&self) -> bool {
        self.offset < self.size
    }

    fn read_entry(&mut self) -> WalResult<Option<WalEntry>> {
        if !self.has_more() {
            return Ok(None);
        }

        let remaining = self.size - self.offset;
        if remaining < WalEntryHeader::SIZE as u64 {
            return Err(WalError::TruncatedHeader(self.offset));
        }

        let mut header_buf = [0u8; WalEntryHeader::SIZE];
        if self.file.read_exact(&mut header_buf).is_err() {
            return Err(WalError::TruncatedHeader(self.offset));
        }

        let header = WalEntryHeader::decode(&header_buf)?;
        let body_len = header.body_length();

        if remaining < (WalEntryHeader::SIZE + body_len) as u64 {
            return Err(WalError::TruncatedBody(header.lsn));
        }

        let mut key = vec![0u8; header.key_length as usize];
        let mut value = vec![0u8; header.value_length as usize];

        if header.key_length > 0 {
            self.file.read_exact(&mut key)?;
        }
        if header.value_length > 0 {
            self.file.read_exact(&mut value)?;
        }

        self.offset += (WalEntryHeader::SIZE + body_len) as u64;

        Ok(Some(WalEntry::decode(header, key, value)))
    }
}

impl WalReader {
    /// Create a new WAL reader.
    pub fn new(dir: impl Into<PathBuf>) -> WalResult<Self> {
        let dir = dir.into();
        let segments = Self::find_segments(&dir)?;

        Ok(Self {
            dir,
            current_segment: None,
            segments,
            segment_index: 0,
            verify_checksums: true,
            last_lsn: WalSequenceNumber::ZERO,
        })
    }

    /// Create a WAL reader starting from a specific LSN.
    pub fn from_lsn(dir: impl Into<PathBuf>, start_lsn: WalSequenceNumber) -> WalResult<Self> {
        let mut reader = Self::new(dir)?;
        reader.seek_to_lsn(start_lsn)?;
        Ok(reader)
    }

    /// Disable checksum verification (for faster recovery).
    pub fn skip_checksum_verification(mut self) -> Self {
        self.verify_checksums = false;
        self
    }

    /// Get the last LSN read.
    pub fn last_lsn(&self) -> WalSequenceNumber {
        self.last_lsn
    }

    /// Read the next entry.
    pub fn read_next(&mut self) -> WalResult<Option<WalEntry>> {
        loop {
            if self.current_segment.is_none() {
                if self.segment_index >= self.segments.len() {
                    return Ok(None);
                }

                let seq = self.segments[self.segment_index];
                let path = self.segment_path(seq);
                self.current_segment = Some(SegmentReader::open(&path, seq)?);
            }

            let segment = self.current_segment.as_mut().unwrap();

            match segment.read_entry()? {
                Some(entry) => {
                    if self.verify_checksums && !entry.verify_checksum() {
                        return Err(WalError::ChecksumMismatch {
                            lsn: entry.header.lsn,
                            expected: entry.header.checksum,
                            actual: entry.compute_checksum(),
                        });
                    }
                    self.last_lsn = entry.header.lsn;
                    return Ok(Some(entry));
                }
                None => {
                    self.current_segment = None;
                    self.segment_index += 1;
                }
            }
        }
    }

    /// Read all remaining entries.
    pub fn read_all(&mut self) -> WalResult<Vec<WalEntry>> {
        let mut entries = Vec::new();
        while let Some(entry) = self.read_next()? {
            entries.push(entry);
        }
        Ok(entries)
    }

    /// Seek to a specific LSN.
    fn seek_to_lsn(&mut self, target_lsn: WalSequenceNumber) -> WalResult<()> {
        while let Some(entry) = self.read_next()? {
            if entry.header.lsn >= target_lsn {
                self.rewind_one_entry(&entry)?;
                return Ok(());
            }
        }
        Ok(())
    }

    /// Rewind by one entry (for seek).
    fn rewind_one_entry(&mut self, entry: &WalEntry) -> WalResult<()> {
        if let Some(segment) = self.current_segment.as_mut() {
            let entry_size = entry.size() as u64;
            segment.offset -= entry_size;
            segment.file.seek(SeekFrom::Current(-(entry_size as i64)))?;
        }
        Ok(())
    }

    /// Find all segment files in a directory.
    fn find_segments(dir: &Path) -> WalResult<Vec<u64>> {
        if !dir.exists() {
            return Ok(vec![]);
        }

        let mut segments = Vec::new();

        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "wal") {
                if let Some(stem) = path.file_stem() {
                    if let Ok(seq) = stem.to_string_lossy().parse::<u64>() {
                        segments.push(seq);
                    }
                }
            }
        }

        segments.sort();
        Ok(segments)
    }

    /// Get the path for a segment.
    fn segment_path(&self, sequence: u64) -> PathBuf {
        self.dir.join(format!("{:06}.wal", sequence))
    }
}

impl Iterator for WalReader {
    type Item = WalResult<WalEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.read_next() {
            Ok(Some(entry)) => Some(Ok(entry)),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::TransactionId;
    use crate::wal::{WalConfig, WalSyncMode, WalWriter};
    use tempfile::TempDir;
    use uuid::Uuid;

    fn create_test_wal(dir: &Path) -> WalWriter {
        let config = WalConfig::for_testing(dir).sync_mode(WalSyncMode::Sync);
        WalWriter::new(config).unwrap()
    }

    #[test]
    fn test_wal_reader_empty_dir() {
        let dir = TempDir::new().unwrap();
        let reader = WalReader::new(dir.path()).unwrap();
        assert_eq!(reader.segments.len(), 0);
    }

    #[test]
    fn test_wal_reader_read_single_entry() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn_id = TransactionId::new(1);
        writer.write_begin(txn_id).unwrap();

        drop(writer);

        let mut reader = WalReader::new(dir.path()).unwrap();
        let entry = reader.read_next().unwrap().unwrap();

        assert_eq!(entry.header.lsn, WalSequenceNumber::new(1));
        assert_eq!(entry.header.txn_id, txn_id);
    }

    #[test]
    fn test_wal_reader_read_multiple_entries() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn_id = TransactionId::new(1);
        writer.write_begin(txn_id).unwrap();
        writer.write_insert(txn_id, Uuid::new_v4(), "Test", b"data").unwrap();
        writer.write_commit(txn_id).unwrap();

        drop(writer);

        let mut reader = WalReader::new(dir.path()).unwrap();
        let entries = reader.read_all().unwrap();

        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].header.lsn, WalSequenceNumber::new(1));
        assert_eq!(entries[1].header.lsn, WalSequenceNumber::new(2));
        assert_eq!(entries[2].header.lsn, WalSequenceNumber::new(3));
    }

    #[test]
    fn test_wal_reader_checksum_verification() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn_id = TransactionId::new(1);
        writer.write_begin(txn_id).unwrap();

        drop(writer);

        let mut reader = WalReader::new(dir.path()).unwrap();
        let entry = reader.read_next().unwrap().unwrap();
        assert!(entry.verify_checksum());
    }

    #[test]
    fn test_wal_reader_skip_checksum() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn_id = TransactionId::new(1);
        writer.write_begin(txn_id).unwrap();

        drop(writer);

        let mut reader = WalReader::new(dir.path())
            .unwrap()
            .skip_checksum_verification();

        let entry = reader.read_next().unwrap().unwrap();
        assert_eq!(entry.header.lsn, WalSequenceNumber::new(1));
    }

    #[test]
    fn test_wal_reader_iterator() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn_id = TransactionId::new(1);
        writer.write_begin(txn_id).unwrap();
        writer.write_commit(txn_id).unwrap();

        drop(writer);

        let reader = WalReader::new(dir.path()).unwrap();
        let entries: Vec<_> = reader.map(|r| r.unwrap()).collect();

        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn test_wal_reader_last_lsn() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn_id = TransactionId::new(1);
        writer.write_begin(txn_id).unwrap();
        writer.write_commit(txn_id).unwrap();

        drop(writer);

        let mut reader = WalReader::new(dir.path()).unwrap();
        assert_eq!(reader.last_lsn(), WalSequenceNumber::ZERO);

        reader.read_next().unwrap();
        assert_eq!(reader.last_lsn(), WalSequenceNumber::new(1));

        reader.read_next().unwrap();
        assert_eq!(reader.last_lsn(), WalSequenceNumber::new(2));
    }

    #[test]
    fn test_wal_reader_multiple_segments() {
        let dir = TempDir::new().unwrap();
        let config = WalConfig::for_testing(dir.path())
            .segment_size(512)
            .sync_mode(WalSyncMode::Sync);
        let writer = WalWriter::new(config).unwrap();

        let txn_id = TransactionId::new(1);
        for _ in 0..20 {
            writer.write_insert(txn_id, Uuid::new_v4(), "Test", &[0u8; 50]).unwrap();
        }

        drop(writer);

        let segments = WalReader::find_segments(dir.path()).unwrap();
        assert!(segments.len() > 1, "Expected multiple segments");

        let mut reader = WalReader::new(dir.path()).unwrap();
        let entries = reader.read_all().unwrap();

        assert_eq!(entries.len(), 20);
    }

    #[test]
    fn test_wal_reader_from_lsn() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn_id = TransactionId::new(1);
        for _ in 0..5 {
            writer.write_begin(txn_id).unwrap();
        }

        drop(writer);

        let mut reader = WalReader::from_lsn(dir.path(), WalSequenceNumber::new(3)).unwrap();
        let entry = reader.read_next().unwrap().unwrap();

        assert_eq!(entry.header.lsn, WalSequenceNumber::new(3));
    }
}
