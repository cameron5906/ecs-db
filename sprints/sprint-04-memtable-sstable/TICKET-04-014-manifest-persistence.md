# TICKET-04-014: Manifest File Persistence

## Metadata
- **Sprint:** 04
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-04-013 (LSM Level Metadata)
- **Blocks:** Sprint 18 Compaction, Crash Recovery

## Description

Implement the manifest file that persists the LSM tree level structure to disk. The manifest tracks which SSTable files exist, their levels, and their metadata. This enables crash recovery by reconstructing the LSM tree state from the manifest rather than scanning all SSTable files.

The manifest uses a write-ahead log format where each version edit is appended, allowing atomic version updates and efficient recovery.

## Acceptance Criteria

- [ ] Manifest persists version edits to disk
- [ ] Atomic updates using fsync
- [ ] Recovery reconstructs correct LSM state
- [ ] Manifest compaction to prevent unbounded growth
- [ ] Handles partial writes (crash during write)
- [ ] Tracks next file ID for SSTable allocation
- [ ] Version number continuity across restarts

## Technical Details

### File Location
`ecsdb-storage/src/lsm/manifest.rs`

### Manifest Format

```
Manifest File Format:
+-------------------+
| Magic (4 bytes)   |  "ECSM"
+-------------------+
| Version (4 bytes) |  Format version (1)
+-------------------+
| Header CRC (4)    |  CRC32 of header
+-------------------+
| Record 1          |  VersionEdit record
+-------------------+
| Record 2          |  VersionEdit record
+-------------------+
| ...               |
+-------------------+

Each Record:
+-------------------+
| Length (4 bytes)  |  Payload length
+-------------------+
| Type (1 byte)     |  Record type
+-------------------+
| Payload           |  Serialized VersionEdit
+-------------------+
| CRC (4 bytes)     |  CRC32 of length+type+payload
+-------------------+
```

### Data Structures

```rust
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::lsm::levels::{LevelConfig, LevelManager, SSTableMeta, Version, VersionEdit};

const MANIFEST_MAGIC: &[u8; 4] = b"ECSM";
const MANIFEST_VERSION: u32 = 1;

/// Record types in the manifest
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq)]
enum RecordType {
    /// Snapshot of full state (used for compaction)
    Snapshot = 1,
    /// Add a file to a level
    AddFile = 2,
    /// Remove a file from a level
    RemoveFile = 3,
    /// Set next file ID
    SetNextFileId = 4,
    /// Set compaction pointer
    SetCompactionPointer = 5,
}

impl RecordType {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(RecordType::Snapshot),
            2 => Some(RecordType::AddFile),
            3 => Some(RecordType::RemoveFile),
            4 => Some(RecordType::SetNextFileId),
            5 => Some(RecordType::SetCompactionPointer),
            _ => None,
        }
    }
}

/// Manifest file for persisting LSM state
pub struct Manifest {
    /// Path to manifest file
    path: PathBuf,
    /// Path to backup manifest
    backup_path: PathBuf,
    /// File handle for writing
    writer: Option<BufWriter<File>>,
    /// Number of records since last compaction
    records_since_compact: usize,
    /// Threshold for manifest compaction
    compact_threshold: usize,
    /// Current next file ID
    next_file_id: u64,
}

impl Manifest {
    /// Create a new manifest
    pub fn create(dir: &Path, config: &LevelConfig) -> Result<Self, ManifestError> {
        let path = dir.join("MANIFEST");
        let backup_path = dir.join("MANIFEST.backup");

        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)?;

        let mut writer = BufWriter::new(file);

        // Write header
        writer.write_all(MANIFEST_MAGIC)?;
        writer.write_all(&MANIFEST_VERSION.to_le_bytes())?;

        let header_crc = crc32fast::hash(&[
            MANIFEST_MAGIC.as_slice(),
            &MANIFEST_VERSION.to_le_bytes(),
        ].concat());
        writer.write_all(&header_crc.to_le_bytes())?;

        // Write initial snapshot (empty)
        let initial_version = Version::new(1, config.max_levels);
        Self::write_snapshot(&mut writer, &initial_version)?;

        // Write next file ID
        Self::write_next_file_id(&mut writer, 1)?;

        writer.flush()?;
        writer.get_ref().sync_all()?;

        Ok(Self {
            path,
            backup_path,
            writer: Some(writer),
            records_since_compact: 0,
            compact_threshold: 1000,
            next_file_id: 1,
        })
    }

    /// Open an existing manifest
    pub fn open(dir: &Path) -> Result<(Self, Version, u64), ManifestError> {
        let path = dir.join("MANIFEST");
        let backup_path = dir.join("MANIFEST.backup");

        // Try main manifest first, fall back to backup
        let (version, next_file_id) = match Self::read_manifest(&path) {
            Ok(result) => result,
            Err(_) if backup_path.exists() => {
                // Try backup
                std::fs::copy(&backup_path, &path)?;
                Self::read_manifest(&path)?
            }
            Err(e) => return Err(e),
        };

        // Open for appending
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;

        let writer = BufWriter::new(file);

        let manifest = Self {
            path,
            backup_path,
            writer: Some(writer),
            records_since_compact: 0,
            compact_threshold: 1000,
            next_file_id,
        };

        Ok((manifest, version, next_file_id))
    }

    /// Read and replay a manifest file
    fn read_manifest(path: &Path) -> Result<(Version, u64), ManifestError> {
        let file = File::open(path)?;
        let mut reader = BufReader::new(file);

        // Verify header
        let mut magic = [0u8; 4];
        reader.read_exact(&mut magic)?;
        if &magic != MANIFEST_MAGIC {
            return Err(ManifestError::InvalidMagic);
        }

        let mut version_bytes = [0u8; 4];
        reader.read_exact(&mut version_bytes)?;
        let format_version = u32::from_le_bytes(version_bytes);
        if format_version != MANIFEST_VERSION {
            return Err(ManifestError::UnsupportedVersion(format_version));
        }

        let mut crc_bytes = [0u8; 4];
        reader.read_exact(&mut crc_bytes)?;
        let expected_crc = u32::from_le_bytes(crc_bytes);
        let actual_crc = crc32fast::hash(&[magic.as_slice(), &version_bytes].concat());
        if expected_crc != actual_crc {
            return Err(ManifestError::HeaderCorrupted);
        }

        // Replay records
        let mut current_version: Option<Version> = None;
        let mut next_file_id = 1u64;

        loop {
            match Self::read_record(&mut reader) {
                Ok((record_type, payload)) => {
                    match record_type {
                        RecordType::Snapshot => {
                            current_version = Some(Self::parse_snapshot(&payload)?);
                        }
                        RecordType::AddFile => {
                            if let Some(ref mut version) = current_version {
                                let meta = Self::parse_add_file(&payload)?;
                                if let Some(level) = version.get_level_mut(meta.level) {
                                    level.add_sstable(meta);
                                }
                            }
                        }
                        RecordType::RemoveFile => {
                            if let Some(ref mut version) = current_version {
                                let (level, file_id) = Self::parse_remove_file(&payload)?;
                                if let Some(level_meta) = version.get_level_mut(level) {
                                    level_meta.remove_sstable(file_id);
                                }
                            }
                        }
                        RecordType::SetNextFileId => {
                            next_file_id = Self::parse_next_file_id(&payload)?;
                        }
                        RecordType::SetCompactionPointer => {
                            // Skip for now
                        }
                    }
                }
                Err(ManifestError::UnexpectedEof) => break,
                Err(e) => return Err(e),
            }
        }

        let version = current_version.ok_or(ManifestError::NoSnapshot)?;
        Ok((version, next_file_id))
    }

    /// Read a single record from the manifest
    fn read_record<R: Read>(reader: &mut R) -> Result<(RecordType, Vec<u8>), ManifestError> {
        let mut len_bytes = [0u8; 4];
        if reader.read_exact(&mut len_bytes).is_err() {
            return Err(ManifestError::UnexpectedEof);
        }
        let length = u32::from_le_bytes(len_bytes) as usize;

        let mut type_byte = [0u8; 1];
        reader.read_exact(&mut type_byte)?;
        let record_type = RecordType::from_u8(type_byte[0])
            .ok_or(ManifestError::InvalidRecordType(type_byte[0]))?;

        let mut payload = vec![0u8; length];
        reader.read_exact(&mut payload)?;

        let mut crc_bytes = [0u8; 4];
        reader.read_exact(&mut crc_bytes)?;
        let expected_crc = u32::from_le_bytes(crc_bytes);

        // Verify CRC
        let mut check_data = Vec::with_capacity(5 + length);
        check_data.extend_from_slice(&len_bytes);
        check_data.extend_from_slice(&type_byte);
        check_data.extend_from_slice(&payload);
        let actual_crc = crc32fast::hash(&check_data);

        if expected_crc != actual_crc {
            return Err(ManifestError::RecordCorrupted);
        }

        Ok((record_type, payload))
    }

    /// Write a record to the manifest
    fn write_record<W: Write>(
        writer: &mut W,
        record_type: RecordType,
        payload: &[u8],
    ) -> Result<(), ManifestError> {
        let length = payload.len() as u32;

        let mut record_data = Vec::with_capacity(5 + payload.len());
        record_data.extend_from_slice(&length.to_le_bytes());
        record_data.push(record_type as u8);
        record_data.extend_from_slice(payload);

        let crc = crc32fast::hash(&record_data);

        writer.write_all(&record_data)?;
        writer.write_all(&crc.to_le_bytes())?;

        Ok(())
    }

    /// Write a snapshot record
    fn write_snapshot<W: Write>(writer: &mut W, version: &Version) -> Result<(), ManifestError> {
        let payload = Self::serialize_snapshot(version);
        Self::write_record(writer, RecordType::Snapshot, &payload)
    }

    /// Write next file ID record
    fn write_next_file_id<W: Write>(writer: &mut W, file_id: u64) -> Result<(), ManifestError> {
        Self::write_record(writer, RecordType::SetNextFileId, &file_id.to_le_bytes())
    }

    /// Log a version edit
    pub fn log_edit(&mut self, edit: &VersionEdit) -> Result<(), ManifestError> {
        let writer = self.writer.as_mut()
            .ok_or(ManifestError::NotOpen)?;

        match edit {
            VersionEdit::AddFile(meta) => {
                let payload = Self::serialize_add_file(meta);
                Self::write_record(writer, RecordType::AddFile, &payload)?;
            }
            VersionEdit::RemoveFile { level, file_id } => {
                let payload = Self::serialize_remove_file(*level, *file_id);
                Self::write_record(writer, RecordType::RemoveFile, &payload)?;
            }
            VersionEdit::MarkCompacting { .. } => {
                // Not persisted
            }
            VersionEdit::SetCompactionPointer { level, key } => {
                let mut payload = Vec::new();
                payload.extend_from_slice(&level.to_le_bytes());
                payload.extend_from_slice(&(key.len() as u32).to_le_bytes());
                payload.extend_from_slice(key);
                Self::write_record(writer, RecordType::SetCompactionPointer, &payload)?;
            }
        }

        writer.flush()?;
        writer.get_ref().sync_all()?;

        self.records_since_compact += 1;

        Ok(())
    }

    /// Log multiple edits atomically
    pub fn log_edits(&mut self, edits: &[VersionEdit]) -> Result<(), ManifestError> {
        for edit in edits {
            self.log_edit(edit)?;
        }
        Ok(())
    }

    /// Update the next file ID
    pub fn update_next_file_id(&mut self, file_id: u64) -> Result<(), ManifestError> {
        let writer = self.writer.as_mut()
            .ok_or(ManifestError::NotOpen)?;

        Self::write_next_file_id(writer, file_id)?;
        writer.flush()?;
        writer.get_ref().sync_all()?;

        self.next_file_id = file_id;

        Ok(())
    }

    /// Compact the manifest (rewrite with current snapshot)
    pub fn compact(&mut self, current_version: &Version) -> Result<(), ManifestError> {
        // Create backup
        std::fs::copy(&self.path, &self.backup_path)?;

        // Write new manifest
        let temp_path = self.path.with_extension("tmp");
        {
            let file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&temp_path)?;

            let mut writer = BufWriter::new(file);

            // Write header
            writer.write_all(MANIFEST_MAGIC)?;
            writer.write_all(&MANIFEST_VERSION.to_le_bytes())?;

            let header_crc = crc32fast::hash(&[
                MANIFEST_MAGIC.as_slice(),
                &MANIFEST_VERSION.to_le_bytes(),
            ].concat());
            writer.write_all(&header_crc.to_le_bytes())?;

            // Write snapshot
            Self::write_snapshot(&mut writer, current_version)?;

            // Write next file ID
            Self::write_next_file_id(&mut writer, self.next_file_id)?;

            writer.flush()?;
            writer.get_ref().sync_all()?;
        }

        // Atomic rename
        std::fs::rename(&temp_path, &self.path)?;

        // Reopen for appending
        let file = OpenOptions::new()
            .append(true)
            .open(&self.path)?;
        self.writer = Some(BufWriter::new(file));
        self.records_since_compact = 0;

        // Remove backup
        let _ = std::fs::remove_file(&self.backup_path);

        Ok(())
    }

    /// Check if manifest needs compaction
    pub fn needs_compaction(&self) -> bool {
        self.records_since_compact >= self.compact_threshold
    }

    // Serialization helpers
    fn serialize_snapshot(version: &Version) -> Vec<u8> {
        let mut buf = Vec::new();

        buf.extend_from_slice(&version.version_number.to_le_bytes());
        buf.extend_from_slice(&(version.levels.len() as u32).to_le_bytes());

        for level in &version.levels {
            buf.extend_from_slice(&level.level.to_le_bytes());
            buf.extend_from_slice(&(level.sstables.len() as u32).to_le_bytes());

            for sst in &level.sstables {
                buf.extend_from_slice(&Self::serialize_sstable_meta(sst));
            }
        }

        buf
    }

    fn serialize_sstable_meta(meta: &SSTableMeta) -> Vec<u8> {
        let mut buf = Vec::new();

        buf.extend_from_slice(&meta.file_id.to_le_bytes());
        buf.extend_from_slice(&meta.level.to_le_bytes());

        // Path as string
        let path_str = meta.path.to_string_lossy();
        let path_bytes = path_str.as_bytes();
        buf.extend_from_slice(&(path_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(path_bytes);

        // Key ranges
        buf.extend_from_slice(&(meta.min_key.len() as u32).to_le_bytes());
        buf.extend_from_slice(&meta.min_key);
        buf.extend_from_slice(&(meta.max_key.len() as u32).to_le_bytes());
        buf.extend_from_slice(&meta.max_key);

        buf.extend_from_slice(&meta.min_sequence.to_le_bytes());
        buf.extend_from_slice(&meta.max_sequence.to_le_bytes());
        buf.extend_from_slice(&meta.file_size.to_le_bytes());
        buf.extend_from_slice(&meta.entry_count.to_le_bytes());
        buf.extend_from_slice(&meta.created_at.to_le_bytes());

        buf
    }

    fn serialize_add_file(meta: &SSTableMeta) -> Vec<u8> {
        Self::serialize_sstable_meta(meta)
    }

    fn serialize_remove_file(level: u32, file_id: u64) -> Vec<u8> {
        let mut buf = Vec::with_capacity(12);
        buf.extend_from_slice(&level.to_le_bytes());
        buf.extend_from_slice(&file_id.to_le_bytes());
        buf
    }

    fn parse_snapshot(data: &[u8]) -> Result<Version, ManifestError> {
        let mut offset = 0;

        let version_number = u64::from_le_bytes(
            data[offset..offset + 8].try_into().unwrap()
        );
        offset += 8;

        let num_levels = u32::from_le_bytes(
            data[offset..offset + 4].try_into().unwrap()
        );
        offset += 4;

        let mut version = Version::new(version_number, num_levels);

        for _ in 0..num_levels {
            let level = u32::from_le_bytes(
                data[offset..offset + 4].try_into().unwrap()
            );
            offset += 4;

            let num_files = u32::from_le_bytes(
                data[offset..offset + 4].try_into().unwrap()
            );
            offset += 4;

            for _ in 0..num_files {
                let (meta, consumed) = Self::parse_sstable_meta(&data[offset..])?;
                offset += consumed;

                if let Some(level_meta) = version.get_level_mut(level) {
                    level_meta.add_sstable(meta);
                }
            }
        }

        Ok(version)
    }

    fn parse_sstable_meta(data: &[u8]) -> Result<(SSTableMeta, usize), ManifestError> {
        let mut offset = 0;

        let file_id = u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap());
        offset += 8;

        let level = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
        offset += 4;

        let path_len = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
        offset += 4;
        let path = PathBuf::from(String::from_utf8_lossy(&data[offset..offset + path_len]).into_owned());
        offset += path_len;

        let min_key_len = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
        offset += 4;
        let min_key = data[offset..offset + min_key_len].to_vec();
        offset += min_key_len;

        let max_key_len = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
        offset += 4;
        let max_key = data[offset..offset + max_key_len].to_vec();
        offset += max_key_len;

        let min_sequence = u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap());
        offset += 8;

        let max_sequence = u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap());
        offset += 8;

        let file_size = u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap());
        offset += 8;

        let entry_count = u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap());
        offset += 8;

        let created_at = u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap());
        offset += 8;

        let meta = SSTableMeta {
            file_id,
            path,
            level,
            min_key,
            max_key,
            min_sequence,
            max_sequence,
            file_size,
            entry_count,
            created_at,
            pending_delete: false,
        };

        Ok((meta, offset))
    }

    fn parse_add_file(data: &[u8]) -> Result<SSTableMeta, ManifestError> {
        let (meta, _) = Self::parse_sstable_meta(data)?;
        Ok(meta)
    }

    fn parse_remove_file(data: &[u8]) -> Result<(u32, u64), ManifestError> {
        let level = u32::from_le_bytes(data[0..4].try_into().unwrap());
        let file_id = u64::from_le_bytes(data[4..12].try_into().unwrap());
        Ok((level, file_id))
    }

    fn parse_next_file_id(data: &[u8]) -> Result<u64, ManifestError> {
        Ok(u64::from_le_bytes(data[0..8].try_into().unwrap()))
    }
}

impl Drop for Manifest {
    fn drop(&mut self) {
        if let Some(ref mut writer) = self.writer {
            let _ = writer.flush();
            let _ = writer.get_ref().sync_all();
        }
    }
}

/// Errors from manifest operations
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("Invalid magic number")]
    InvalidMagic,
    #[error("Unsupported manifest version: {0}")]
    UnsupportedVersion(u32),
    #[error("Header corrupted")]
    HeaderCorrupted,
    #[error("Record corrupted")]
    RecordCorrupted,
    #[error("Invalid record type: {0}")]
    InvalidRecordType(u8),
    #[error("No snapshot found in manifest")]
    NoSnapshot,
    #[error("Unexpected end of file")]
    UnexpectedEof,
    #[error("Manifest not open")]
    NotOpen,
    #[error("I/O error: {0}")]
    IoError(#[from] std::io::Error),
}
```

## Files to Create/Modify

| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/lsm/manifest.rs` | Create | Manifest file implementation |
| `ecsdb-storage/src/lsm/mod.rs` | Modify | Export manifest module |

## Testing Requirements

- [ ] Unit tests for manifest creation
- [ ] Unit tests for record read/write
- [ ] Unit tests for snapshot serialization
- [ ] Unit tests for recovery after clean shutdown
- [ ] Unit tests for recovery after crash (partial write)
- [ ] Unit tests for manifest compaction
- [ ] Integration test with LevelManager

## Definition of Done

- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Manifest survives crash scenarios
- [ ] Recovery reconstructs correct state
- [ ] Documentation complete
- [ ] Code reviewed and approved
