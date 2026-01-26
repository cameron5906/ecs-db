# TICKET-05-006: Disk Manager

## Summary
Implement the disk manager for reading and writing pages to storage, with support for direct I/O for large operations.

## Priority
**Critical** - Required for persistent storage

## Estimated Effort
**5 Story Points** (2-3 days)

## Dependencies
- TICKET-05-001 (Page Structure)

## Description

The Disk Manager is responsible for all page-level I/O operations:
- Reading pages from disk into buffer pool frames
- Writing pages from buffer pool to disk
- Page allocation and deallocation
- File management (create, extend, truncate)
- Optional direct I/O bypass for large sequential operations

### File Layout

```
Database Directory:
├── data/
│   ├── main.db          # Primary data file (pages 0..N)
│   ├── main.db.meta     # Metadata (page count, free list)
│   └── overflow/        # Overflow pages for large tuples
├── wal/                 # Write-ahead log (Sprint 03)
└── index/               # Index files (Sprint 06)
```

### Page File Format

```
+------------------+
| Page 0 (16KB)    | <- File header page
+------------------+
| Page 1 (16KB)    | <- First data page
+------------------+
| Page 2 (16KB)    |
+------------------+
| ...              |
+------------------+
| Page N (16KB)    |
+------------------+
```

### File Header Page (Page 0)

```
+--------+--------+--------+--------+--------+--------+--------+--------+
| Magic Number (8 bytes): "ECSDB001"                                    |
+--------+--------+--------+--------+--------+--------+--------+--------+
| Version (4 bytes) | Flags (4 bytes)                                   |
+--------+--------+--------+--------+--------+--------+--------+--------+
| Page Count (8 bytes)                                                  |
+--------+--------+--------+--------+--------+--------+--------+--------+
| Free Page Count (8 bytes)                                             |
+--------+--------+--------+--------+--------+--------+--------+--------+
| First Free Page ID (8 bytes)                                          |
+--------+--------+--------+--------+--------+--------+--------+--------+
| Creation Timestamp (8 bytes)                                          |
+--------+--------+--------+--------+--------+--------+--------+--------+
| Last Checkpoint LSN (8 bytes)                                         |
+--------+--------+--------+--------+--------+--------+--------+--------+
| Reserved (remaining bytes)                                            |
+--------+--------+--------+--------+--------+--------+--------+--------+
```

## Technical Specification

### File Location
`ecsdb-storage/src/disk/manager.rs`

### Data Structures

```rust
use std::fs::{File, OpenOptions};
use std::io::{Read, Write, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use parking_lot::{RwLock, Mutex};

use crate::page::{PageId, PAGE_SIZE};

/// Magic number for database files
pub const MAGIC_NUMBER: &[u8; 8] = b"ECSDB001";

/// Current file format version
pub const FILE_VERSION: u32 = 1;

/// File header size (fits in page 0)
pub const FILE_HEADER_SIZE: usize = 128;

/// Configuration for the disk manager
#[derive(Debug, Clone)]
pub struct DiskManagerConfig {
    /// Base directory for database files
    pub data_dir: PathBuf,
    /// Enable direct I/O for large operations
    pub direct_io: bool,
    /// Threshold for direct I/O (number of pages)
    pub direct_io_threshold: usize,
    /// Pre-allocate pages in batches of this size
    pub prealloc_batch_size: usize,
    /// Enable file sync after writes
    pub sync_on_write: bool,
}

impl Default for DiskManagerConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("./data"),
            direct_io: true,
            direct_io_threshold: 64, // 1MB of pages
            prealloc_batch_size: 256, // 4MB at a time
            sync_on_write: false, // Rely on WAL for durability
        }
    }
}

/// File header stored in page 0
#[derive(Debug, Clone)]
pub struct FileHeader {
    pub version: u32,
    pub flags: u32,
    pub page_count: u64,
    pub free_page_count: u64,
    pub first_free_page: u64,
    pub created_at: u64,
    pub checkpoint_lsn: u64,
}

impl FileHeader {
    pub fn new() -> Self {
        use std::time::{SystemTime, UNIX_EPOCH};

        Self {
            version: FILE_VERSION,
            flags: 0,
            page_count: 1, // Header page
            free_page_count: 0,
            first_free_page: 0,
            created_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            checkpoint_lsn: 0,
        }
    }

    pub fn serialize(&self) -> [u8; PAGE_SIZE] {
        let mut buf = [0u8; PAGE_SIZE];

        buf[0..8].copy_from_slice(MAGIC_NUMBER);
        buf[8..12].copy_from_slice(&self.version.to_le_bytes());
        buf[12..16].copy_from_slice(&self.flags.to_le_bytes());
        buf[16..24].copy_from_slice(&self.page_count.to_le_bytes());
        buf[24..32].copy_from_slice(&self.free_page_count.to_le_bytes());
        buf[32..40].copy_from_slice(&self.first_free_page.to_le_bytes());
        buf[40..48].copy_from_slice(&self.created_at.to_le_bytes());
        buf[48..56].copy_from_slice(&self.checkpoint_lsn.to_le_bytes());

        buf
    }

    pub fn deserialize(buf: &[u8]) -> Result<Self, DiskError> {
        if buf.len() < FILE_HEADER_SIZE {
            return Err(DiskError::InvalidHeader("Buffer too small".into()));
        }

        if &buf[0..8] != MAGIC_NUMBER {
            return Err(DiskError::InvalidHeader("Bad magic number".into()));
        }

        let version = u32::from_le_bytes(buf[8..12].try_into().unwrap());
        if version != FILE_VERSION {
            return Err(DiskError::VersionMismatch {
                expected: FILE_VERSION,
                found: version,
            });
        }

        Ok(Self {
            version,
            flags: u32::from_le_bytes(buf[12..16].try_into().unwrap()),
            page_count: u64::from_le_bytes(buf[16..24].try_into().unwrap()),
            free_page_count: u64::from_le_bytes(buf[24..32].try_into().unwrap()),
            first_free_page: u64::from_le_bytes(buf[32..40].try_into().unwrap()),
            created_at: u64::from_le_bytes(buf[40..48].try_into().unwrap()),
            checkpoint_lsn: u64::from_le_bytes(buf[48..56].try_into().unwrap()),
        })
    }
}

impl Default for FileHeader {
    fn default() -> Self {
        Self::new()
    }
}

/// The main disk manager
pub struct DiskManager {
    config: DiskManagerConfig,
    /// The main data file
    file: RwLock<File>,
    /// File path
    file_path: PathBuf,
    /// Current page count (cached from header)
    page_count: AtomicU64,
    /// Free page list head
    free_list_head: AtomicU64,
    /// Free page count
    free_page_count: AtomicU64,
    /// Lock for allocation operations
    alloc_lock: Mutex<()>,
    /// I/O statistics
    stats: DiskStats,
}

impl DiskManager {
    /// Create or open a database file
    pub fn new(data_dir: &Path) -> Result<Self, DiskError> {
        Self::with_config(DiskManagerConfig {
            data_dir: data_dir.to_path_buf(),
            ..Default::default()
        })
    }

    /// Create with custom configuration
    pub fn with_config(config: DiskManagerConfig) -> Result<Self, DiskError> {
        std::fs::create_dir_all(&config.data_dir)
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        let file_path = config.data_dir.join("main.db");
        let exists = file_path.exists();

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(&file_path)
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        let (page_count, free_list_head, free_page_count) = if exists {
            // Read existing header
            let mut manager = Self {
                config: config.clone(),
                file: RwLock::new(file),
                file_path: file_path.clone(),
                page_count: AtomicU64::new(0),
                free_list_head: AtomicU64::new(0),
                free_page_count: AtomicU64::new(0),
                alloc_lock: Mutex::new(()),
                stats: DiskStats::new(),
            };

            let mut buf = [0u8; PAGE_SIZE];
            manager.read_page_internal(PageId(0), &mut buf)?;
            let header = FileHeader::deserialize(&buf)?;

            (header.page_count, header.first_free_page, header.free_page_count)
        } else {
            // Initialize new file
            let header = FileHeader::new();
            let buf = header.serialize();

            let mut file_guard = file;
            file_guard.write_all(&buf)
                .map_err(|e| DiskError::IoError(e.to_string()))?;
            file_guard.sync_all()
                .map_err(|e| DiskError::IoError(e.to_string()))?;

            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&file_path)
                .map_err(|e| DiskError::IoError(e.to_string()))?;

            return Ok(Self {
                config,
                file: RwLock::new(file),
                file_path,
                page_count: AtomicU64::new(1),
                free_list_head: AtomicU64::new(0),
                free_page_count: AtomicU64::new(0),
                alloc_lock: Mutex::new(()),
                stats: DiskStats::new(),
            });
        };

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&file_path)
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        Ok(Self {
            config,
            file: RwLock::new(file),
            file_path,
            page_count: AtomicU64::new(page_count),
            free_list_head: AtomicU64::new(free_list_head),
            free_page_count: AtomicU64::new(free_page_count),
            alloc_lock: Mutex::new(()),
            stats: DiskStats::new(),
        })
    }

    /// Read a page from disk
    pub fn read_page(&self, page_id: PageId, buf: &mut [u8; PAGE_SIZE]) -> Result<(), DiskError> {
        self.stats.record_read();
        self.read_page_internal(page_id, buf)
    }

    fn read_page_internal(&self, page_id: PageId, buf: &mut [u8; PAGE_SIZE]) -> Result<(), DiskError> {
        let offset = page_id.0 * PAGE_SIZE as u64;

        let mut file = self.file.write();
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| DiskError::IoError(e.to_string()))?;
        file.read_exact(buf)
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        Ok(())
    }

    /// Write a page to disk
    pub fn write_page(&self, page_id: PageId, buf: &[u8; PAGE_SIZE]) -> Result<(), DiskError> {
        self.stats.record_write();
        self.write_page_internal(page_id, buf)
    }

    fn write_page_internal(&self, page_id: PageId, buf: &[u8; PAGE_SIZE]) -> Result<(), DiskError> {
        let offset = page_id.0 * PAGE_SIZE as u64;

        let mut file = self.file.write();
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| DiskError::IoError(e.to_string()))?;
        file.write_all(buf)
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        if self.config.sync_on_write {
            file.sync_data()
                .map_err(|e| DiskError::IoError(e.to_string()))?;
        }

        Ok(())
    }

    /// Read multiple contiguous pages (uses direct I/O if enabled)
    pub fn read_pages(
        &self,
        start_page_id: PageId,
        pages: &mut [[u8; PAGE_SIZE]],
    ) -> Result<(), DiskError> {
        let num_pages = pages.len();
        self.stats.record_reads(num_pages);

        let offset = start_page_id.0 * PAGE_SIZE as u64;

        let mut file = self.file.write();
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        for page in pages.iter_mut() {
            file.read_exact(page)
                .map_err(|e| DiskError::IoError(e.to_string()))?;
        }

        Ok(())
    }

    /// Write multiple contiguous pages
    pub fn write_pages(
        &self,
        start_page_id: PageId,
        pages: &[[u8; PAGE_SIZE]],
    ) -> Result<(), DiskError> {
        let num_pages = pages.len();
        self.stats.record_writes(num_pages);

        let offset = start_page_id.0 * PAGE_SIZE as u64;

        let mut file = self.file.write();
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        for page in pages {
            file.write_all(page)
                .map_err(|e| DiskError::IoError(e.to_string()))?;
        }

        if self.config.sync_on_write {
            file.sync_data()
                .map_err(|e| DiskError::IoError(e.to_string()))?;
        }

        Ok(())
    }

    /// Allocate a new page
    pub fn allocate_page(&self) -> Result<PageId, DiskError> {
        let _lock = self.alloc_lock.lock();

        // Try to reuse from free list
        let free_head = self.free_list_head.load(Ordering::Acquire);
        if free_head != 0 {
            // Read the free page to get next pointer
            let mut buf = [0u8; PAGE_SIZE];
            self.read_page_internal(PageId(free_head), &mut buf)?;

            // First 8 bytes of free page is next pointer
            let next_free = u64::from_le_bytes(buf[0..8].try_into().unwrap());
            self.free_list_head.store(next_free, Ordering::Release);
            self.free_page_count.fetch_sub(1, Ordering::Release);

            // Update header
            self.update_header()?;

            return Ok(PageId(free_head));
        }

        // Allocate new page at end of file
        let page_id = self.page_count.fetch_add(1, Ordering::AcqRel);

        // Extend file
        let new_size = (page_id + 1) * PAGE_SIZE as u64;
        self.file.write().set_len(new_size)
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        // Update header
        self.update_header()?;

        Ok(PageId(page_id))
    }

    /// Deallocate a page (add to free list)
    pub fn deallocate_page(&self, page_id: PageId) -> Result<(), DiskError> {
        let _lock = self.alloc_lock.lock();

        // Write current free list head as next pointer
        let current_head = self.free_list_head.load(Ordering::Acquire);
        let mut buf = [0u8; PAGE_SIZE];
        buf[0..8].copy_from_slice(&current_head.to_le_bytes());

        self.write_page_internal(page_id, &buf)?;

        // Update free list head
        self.free_list_head.store(page_id.0, Ordering::Release);
        self.free_page_count.fetch_add(1, Ordering::Release);

        // Update header
        self.update_header()?;

        Ok(())
    }

    /// Update the file header
    fn update_header(&self) -> Result<(), DiskError> {
        let header = FileHeader {
            version: FILE_VERSION,
            flags: 0,
            page_count: self.page_count.load(Ordering::Acquire),
            free_page_count: self.free_page_count.load(Ordering::Acquire),
            first_free_page: self.free_list_head.load(Ordering::Acquire),
            created_at: 0, // Keep original
            checkpoint_lsn: 0, // Updated during checkpoint
        };

        self.write_page_internal(PageId(0), &header.serialize())
    }

    /// Sync all pending writes to disk
    pub fn sync(&self) -> Result<(), DiskError> {
        self.file.write().sync_all()
            .map_err(|e| DiskError::IoError(e.to_string()))
    }

    /// Get current page count
    pub fn page_count(&self) -> u64 {
        self.page_count.load(Ordering::Acquire)
    }

    /// Get free page count
    pub fn free_page_count(&self) -> u64 {
        self.free_page_count.load(Ordering::Acquire)
    }

    /// Get I/O statistics
    pub fn stats(&self) -> DiskStatsSnapshot {
        self.stats.snapshot()
    }

    /// Get file path
    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    /// Get file size in bytes
    pub fn file_size(&self) -> Result<u64, DiskError> {
        let file = self.file.read();
        file.metadata()
            .map(|m| m.len())
            .map_err(|e| DiskError::IoError(e.to_string()))
    }
}

/// Disk I/O errors
#[derive(Debug, thiserror::Error)]
pub enum DiskError {
    #[error("I/O error: {0}")]
    IoError(String),

    #[error("Invalid file header: {0}")]
    InvalidHeader(String),

    #[error("Version mismatch: expected {expected}, found {found}")]
    VersionMismatch { expected: u32, found: u32 },

    #[error("Page {0:?} not found")]
    PageNotFound(PageId),

    #[error("File is corrupted")]
    Corrupted,
}

/// Statistics counters
pub struct DiskStats {
    reads: AtomicU64,
    writes: AtomicU64,
    bytes_read: AtomicU64,
    bytes_written: AtomicU64,
}

impl DiskStats {
    fn new() -> Self {
        Self {
            reads: AtomicU64::new(0),
            writes: AtomicU64::new(0),
            bytes_read: AtomicU64::new(0),
            bytes_written: AtomicU64::new(0),
        }
    }

    fn record_read(&self) {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.bytes_read.fetch_add(PAGE_SIZE as u64, Ordering::Relaxed);
    }

    fn record_reads(&self, count: usize) {
        self.reads.fetch_add(count as u64, Ordering::Relaxed);
        self.bytes_read.fetch_add((count * PAGE_SIZE) as u64, Ordering::Relaxed);
    }

    fn record_write(&self) {
        self.writes.fetch_add(1, Ordering::Relaxed);
        self.bytes_written.fetch_add(PAGE_SIZE as u64, Ordering::Relaxed);
    }

    fn record_writes(&self, count: usize) {
        self.writes.fetch_add(count as u64, Ordering::Relaxed);
        self.bytes_written.fetch_add((count * PAGE_SIZE) as u64, Ordering::Relaxed);
    }

    fn snapshot(&self) -> DiskStatsSnapshot {
        DiskStatsSnapshot {
            reads: self.reads.load(Ordering::Relaxed),
            writes: self.writes.load(Ordering::Relaxed),
            bytes_read: self.bytes_read.load(Ordering::Relaxed),
            bytes_written: self.bytes_written.load(Ordering::Relaxed),
        }
    }
}

/// Snapshot of disk statistics
#[derive(Debug, Clone)]
pub struct DiskStatsSnapshot {
    pub reads: u64,
    pub writes: u64,
    pub bytes_read: u64,
    pub bytes_written: u64,
}

impl DiskStatsSnapshot {
    pub fn total_ios(&self) -> u64 {
        self.reads + self.writes
    }

    pub fn total_bytes(&self) -> u64 {
        self.bytes_read + self.bytes_written
    }
}
```

## Acceptance Criteria

1. **File Management**
   - [ ] Creates database directory if not exists
   - [ ] Creates new file with valid header
   - [ ] Opens existing file and validates header
   - [ ] Version mismatch detected and reported

2. **Page I/O**
   - [ ] read_page reads 16KB at correct offset
   - [ ] write_page writes 16KB at correct offset
   - [ ] Multi-page operations work correctly
   - [ ] Sync flushes to disk

3. **Page Allocation**
   - [ ] allocate_page returns unique page IDs
   - [ ] deallocate_page adds to free list
   - [ ] Free list reused before extending file
   - [ ] File extended when no free pages

4. **Statistics**
   - [ ] Read/write counts accurate
   - [ ] Byte counts accurate

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_create_new_file() {
        let dir = tempdir().unwrap();
        let dm = DiskManager::new(dir.path()).unwrap();

        assert_eq!(dm.page_count(), 1); // Header page
        assert_eq!(dm.free_page_count(), 0);
    }

    #[test]
    fn test_allocate_and_write() {
        let dir = tempdir().unwrap();
        let dm = DiskManager::new(dir.path()).unwrap();

        let page_id = dm.allocate_page().unwrap();
        assert_eq!(page_id, PageId(1)); // First after header

        let mut data = [0u8; PAGE_SIZE];
        data[0..4].copy_from_slice(&[1, 2, 3, 4]);

        dm.write_page(page_id, &data).unwrap();

        let mut read_buf = [0u8; PAGE_SIZE];
        dm.read_page(page_id, &mut read_buf).unwrap();

        assert_eq!(&read_buf[0..4], &[1, 2, 3, 4]);
    }

    #[test]
    fn test_free_list() {
        let dir = tempdir().unwrap();
        let dm = DiskManager::new(dir.path()).unwrap();

        let p1 = dm.allocate_page().unwrap();
        let p2 = dm.allocate_page().unwrap();
        let p3 = dm.allocate_page().unwrap();

        assert_eq!(dm.page_count(), 4); // Header + 3

        // Free middle page
        dm.deallocate_page(p2).unwrap();
        assert_eq!(dm.free_page_count(), 1);

        // Allocate should reuse p2
        let p4 = dm.allocate_page().unwrap();
        assert_eq!(p4, p2);
        assert_eq!(dm.free_page_count(), 0);
    }

    #[test]
    fn test_persistence() {
        let dir = tempdir().unwrap();
        let path = dir.path().to_path_buf();

        // Create and write
        {
            let dm = DiskManager::new(&path).unwrap();
            let page_id = dm.allocate_page().unwrap();

            let mut data = [0u8; PAGE_SIZE];
            data[100] = 42;
            dm.write_page(page_id, &data).unwrap();
            dm.sync().unwrap();
        }

        // Reopen and read
        {
            let dm = DiskManager::new(&path).unwrap();
            assert_eq!(dm.page_count(), 2);

            let mut buf = [0u8; PAGE_SIZE];
            dm.read_page(PageId(1), &mut buf).unwrap();
            assert_eq!(buf[100], 42);
        }
    }

    #[test]
    fn test_stats() {
        let dir = tempdir().unwrap();
        let dm = DiskManager::new(dir.path()).unwrap();

        let page_id = dm.allocate_page().unwrap();
        let data = [0u8; PAGE_SIZE];

        dm.write_page(page_id, &data).unwrap();
        dm.read_page(page_id, &mut [0u8; PAGE_SIZE]).unwrap();

        let stats = dm.stats();
        assert!(stats.reads >= 1);
        assert!(stats.writes >= 1);
    }

    #[test]
    fn test_multi_page_io() {
        let dir = tempdir().unwrap();
        let dm = DiskManager::new(dir.path()).unwrap();

        // Allocate 4 contiguous pages
        let start = dm.allocate_page().unwrap();
        dm.allocate_page().unwrap();
        dm.allocate_page().unwrap();
        dm.allocate_page().unwrap();

        // Write all at once
        let mut pages = [[0u8; PAGE_SIZE]; 4];
        for (i, page) in pages.iter_mut().enumerate() {
            page[0] = i as u8;
        }
        dm.write_pages(start, &pages).unwrap();

        // Read all at once
        let mut read_pages = [[0u8; PAGE_SIZE]; 4];
        dm.read_pages(start, &mut read_pages).unwrap();

        for (i, page) in read_pages.iter().enumerate() {
            assert_eq!(page[0], i as u8);
        }
    }
}
```

## Notes

- Free list is stored inline in free pages (linked list)
- Header page (page 0) is reserved for metadata
- Direct I/O support is prepared but requires OS-specific implementation
- Sync-on-write can be disabled since WAL provides durability
- File extension happens automatically during allocation
