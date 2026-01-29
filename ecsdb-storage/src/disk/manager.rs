//! Disk manager implementation for page I/O.
//!
//! The disk manager handles all page-level I/O operations:
//! - Reading pages from disk into memory
//! - Writing pages from memory to disk
//! - Page allocation and deallocation
//! - File management (create, extend, truncate)
//!
//! # File Layout
//!
//! ```text
//! +------------------+
//! | Page 0 (16KB)    | <- File header page
//! +------------------+
//! | Page 1 (16KB)    | <- First data page
//! +------------------+
//! | Page 2 (16KB)    |
//! +------------------+
//! | ...              |
//! +------------------+
//! | Page N (16KB)    |
//! +------------------+
//! ```
//!
//! # Implementation: TICKET-05-006

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::{Mutex, RwLock};

use crate::page::{PageId, PAGE_SIZE};

/// Magic number for database files.
pub const MAGIC_NUMBER: &[u8; 8] = b"ECSDB001";

/// Current file format version.
pub const FILE_VERSION: u32 = 1;

/// File header size in bytes.
pub const FILE_HEADER_SIZE: usize = 128;

/// Configuration for the disk manager.
#[derive(Debug, Clone)]
pub struct DiskManagerConfig {
    /// Base directory for database files.
    pub data_dir: PathBuf,
    /// File ID for this database file.
    pub file_id: u32,
    /// Enable direct I/O for large operations.
    pub direct_io: bool,
    /// Threshold for direct I/O (number of pages).
    pub direct_io_threshold: usize,
    /// Pre-allocate pages in batches of this size.
    pub prealloc_batch_size: usize,
    /// Enable file sync after writes.
    pub sync_on_write: bool,
}

impl Default for DiskManagerConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("./data"),
            file_id: 0,
            direct_io: false, // Disabled by default for compatibility
            direct_io_threshold: 64, // 1MB of pages
            prealloc_batch_size: 256, // 4MB at a time
            sync_on_write: false, // Rely on WAL for durability
        }
    }
}

impl DiskManagerConfig {
    /// Create a new config with the specified data directory.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            ..Default::default()
        }
    }

    /// Set the file ID.
    pub fn with_file_id(mut self, file_id: u32) -> Self {
        self.file_id = file_id;
        self
    }

    /// Enable sync on write.
    pub fn with_sync_on_write(mut self, sync: bool) -> Self {
        self.sync_on_write = sync;
        self
    }
}

/// File header stored in page 0.
#[derive(Debug, Clone)]
pub struct FileHeader {
    /// File format version.
    pub version: u32,
    /// File flags.
    pub flags: u32,
    /// Total number of pages in the file.
    pub page_count: u64,
    /// Number of free pages.
    pub free_page_count: u64,
    /// Page number of first free page (0 = none).
    pub first_free_page: u64,
    /// Unix timestamp when file was created.
    pub created_at: u64,
    /// LSN at last checkpoint.
    pub checkpoint_lsn: u64,
}

impl FileHeader {
    /// Create a new file header.
    pub fn new() -> Self {
        Self {
            version: FILE_VERSION,
            flags: 0,
            page_count: 1, // Header page
            free_page_count: 0,
            first_free_page: 0,
            created_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            checkpoint_lsn: 0,
        }
    }

    /// Serialize the header to a page-sized buffer.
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

    /// Deserialize the header from a buffer.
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

/// The main disk manager for page I/O.
pub struct DiskManager {
    /// Configuration.
    config: DiskManagerConfig,
    /// The main data file.
    file: RwLock<File>,
    /// File path.
    file_path: PathBuf,
    /// Current page count (cached from header).
    page_count: AtomicU64,
    /// Free page list head.
    free_list_head: AtomicU64,
    /// Free page count.
    free_page_count: AtomicU64,
    /// Lock for allocation operations.
    alloc_lock: Mutex<()>,
    /// I/O statistics.
    stats: DiskStats,
}

impl DiskManager {
    /// Create or open a database file with default configuration.
    pub fn new(data_dir: &Path) -> Result<Self, DiskError> {
        Self::with_config(DiskManagerConfig::new(data_dir))
    }

    /// Create or open a database file with custom configuration.
    pub fn with_config(config: DiskManagerConfig) -> Result<Self, DiskError> {
        // Create directory if it doesn't exist
        std::fs::create_dir_all(&config.data_dir)
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        let file_path = config.data_dir.join("main.db");
        let exists = file_path.exists();

        if exists {
            // Open existing file
            Self::open_existing(config, file_path)
        } else {
            // Create new file
            Self::create_new(config, file_path)
        }
    }

    /// Create a new database file.
    fn create_new(config: DiskManagerConfig, file_path: PathBuf) -> Result<Self, DiskError> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&file_path)
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        // Write initial header
        let header = FileHeader::new();
        let buf = header.serialize();

        file.write_all(&buf)
            .map_err(|e| DiskError::IoError(e.to_string()))?;
        file.sync_all()
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        Ok(Self {
            config,
            file: RwLock::new(file),
            file_path,
            page_count: AtomicU64::new(1),
            free_list_head: AtomicU64::new(0),
            free_page_count: AtomicU64::new(0),
            alloc_lock: Mutex::new(()),
            stats: DiskStats::new(),
        })
    }

    /// Open an existing database file.
    fn open_existing(config: DiskManagerConfig, file_path: PathBuf) -> Result<Self, DiskError> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&file_path)
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        // Read and validate header
        let mut buf = [0u8; PAGE_SIZE];
        file.read_exact(&mut buf)
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        let header = FileHeader::deserialize(&buf)?;

        Ok(Self {
            config,
            file: RwLock::new(file),
            file_path,
            page_count: AtomicU64::new(header.page_count),
            free_list_head: AtomicU64::new(header.first_free_page),
            free_page_count: AtomicU64::new(header.free_page_count),
            alloc_lock: Mutex::new(()),
            stats: DiskStats::new(),
        })
    }

    /// Read a page from disk.
    pub fn read_page(&self, page_id: PageId, buf: &mut [u8; PAGE_SIZE]) -> Result<(), DiskError> {
        self.stats.record_read();
        self.read_page_internal(page_id.page_num as u64, buf)
    }

    /// Read a page by page number (internal).
    fn read_page_internal(&self, page_num: u64, buf: &mut [u8; PAGE_SIZE]) -> Result<(), DiskError> {
        let offset = page_num * PAGE_SIZE as u64;

        let mut file = self.file.write();
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| DiskError::IoError(e.to_string()))?;
        file.read_exact(buf)
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        Ok(())
    }

    /// Write a page to disk.
    pub fn write_page(&self, page_id: PageId, buf: &[u8; PAGE_SIZE]) -> Result<(), DiskError> {
        self.stats.record_write();
        self.write_page_internal(page_id.page_num as u64, buf)
    }

    /// Write a page by page number (internal).
    fn write_page_internal(&self, page_num: u64, buf: &[u8; PAGE_SIZE]) -> Result<(), DiskError> {
        let offset = page_num * PAGE_SIZE as u64;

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

    /// Read multiple contiguous pages.
    pub fn read_pages(
        &self,
        start_page_id: PageId,
        pages: &mut [[u8; PAGE_SIZE]],
    ) -> Result<(), DiskError> {
        let num_pages = pages.len();
        self.stats.record_reads(num_pages);

        let offset = start_page_id.page_num as u64 * PAGE_SIZE as u64;

        let mut file = self.file.write();
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        for page in pages.iter_mut() {
            file.read_exact(page)
                .map_err(|e| DiskError::IoError(e.to_string()))?;
        }

        Ok(())
    }

    /// Write multiple contiguous pages.
    pub fn write_pages(
        &self,
        start_page_id: PageId,
        pages: &[[u8; PAGE_SIZE]],
    ) -> Result<(), DiskError> {
        let num_pages = pages.len();
        self.stats.record_writes(num_pages);

        let offset = start_page_id.page_num as u64 * PAGE_SIZE as u64;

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

    /// Allocate a new page.
    ///
    /// Returns a PageId for the newly allocated page. Pages are first
    /// taken from the free list, then by extending the file.
    pub fn allocate_page(&self) -> Result<PageId, DiskError> {
        let _lock = self.alloc_lock.lock();

        // Try to reuse from free list
        let free_head = self.free_list_head.load(Ordering::Acquire);
        if free_head != 0 {
            // Read the free page to get next pointer
            let mut buf = [0u8; PAGE_SIZE];
            self.read_page_internal(free_head, &mut buf)?;

            // First 8 bytes of free page is next pointer
            let next_free = u64::from_le_bytes(buf[0..8].try_into().unwrap());
            self.free_list_head.store(next_free, Ordering::Release);
            self.free_page_count.fetch_sub(1, Ordering::Release);

            // Update header
            self.update_header()?;

            return Ok(PageId::new(self.config.file_id, free_head as u32));
        }

        // Allocate new page at end of file
        let page_num = self.page_count.fetch_add(1, Ordering::AcqRel);

        // Extend file
        let new_size = (page_num + 1) * PAGE_SIZE as u64;
        self.file
            .write()
            .set_len(new_size)
            .map_err(|e| DiskError::IoError(e.to_string()))?;

        // Update header
        self.update_header()?;

        Ok(PageId::new(self.config.file_id, page_num as u32))
    }

    /// Deallocate a page (add to free list).
    ///
    /// The page is added to the head of the free list and will be
    /// reused by the next allocation.
    pub fn deallocate_page(&self, page_id: PageId) -> Result<(), DiskError> {
        let _lock = self.alloc_lock.lock();

        let page_num = page_id.page_num as u64;

        // Write current free list head as next pointer
        let current_head = self.free_list_head.load(Ordering::Acquire);
        let mut buf = [0u8; PAGE_SIZE];
        buf[0..8].copy_from_slice(&current_head.to_le_bytes());

        self.write_page_internal(page_num, &buf)?;

        // Update free list head
        self.free_list_head.store(page_num, Ordering::Release);
        self.free_page_count.fetch_add(1, Ordering::Release);

        // Update header
        self.update_header()?;

        Ok(())
    }

    /// Update the file header.
    fn update_header(&self) -> Result<(), DiskError> {
        // Read existing header to preserve created_at
        let mut buf = [0u8; PAGE_SIZE];
        self.read_page_internal(0, &mut buf)?;

        let created_at = if &buf[0..8] == MAGIC_NUMBER {
            u64::from_le_bytes(buf[40..48].try_into().unwrap())
        } else {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        };

        let header = FileHeader {
            version: FILE_VERSION,
            flags: 0,
            page_count: self.page_count.load(Ordering::Acquire),
            free_page_count: self.free_page_count.load(Ordering::Acquire),
            first_free_page: self.free_list_head.load(Ordering::Acquire),
            created_at,
            checkpoint_lsn: 0, // Updated during checkpoint
        };

        self.write_page_internal(0, &header.serialize())
    }

    /// Sync all pending writes to disk.
    pub fn sync(&self) -> Result<(), DiskError> {
        self.file
            .write()
            .sync_all()
            .map_err(|e| DiskError::IoError(e.to_string()))
    }

    /// Get current page count.
    pub fn page_count(&self) -> u64 {
        self.page_count.load(Ordering::Acquire)
    }

    /// Get free page count.
    pub fn free_page_count(&self) -> u64 {
        self.free_page_count.load(Ordering::Acquire)
    }

    /// Get I/O statistics.
    pub fn stats(&self) -> DiskStatsSnapshot {
        self.stats.snapshot()
    }

    /// Get file path.
    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    /// Get the file ID.
    pub fn file_id(&self) -> u32 {
        self.config.file_id
    }

    /// Get file size in bytes.
    pub fn file_size(&self) -> Result<u64, DiskError> {
        let file = self.file.read();
        file.metadata()
            .map(|m| m.len())
            .map_err(|e| DiskError::IoError(e.to_string()))
    }

    /// Check if a page exists (is allocated).
    pub fn page_exists(&self, page_id: PageId) -> bool {
        (page_id.page_num as u64) < self.page_count.load(Ordering::Acquire)
    }

    /// Read the file header.
    pub fn read_header(&self) -> Result<FileHeader, DiskError> {
        let mut buf = [0u8; PAGE_SIZE];
        self.read_page_internal(0, &mut buf)?;
        FileHeader::deserialize(&buf)
    }
}

impl fmt::Debug for DiskManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiskManager")
            .field("file_path", &self.file_path)
            .field("page_count", &self.page_count())
            .field("free_page_count", &self.free_page_count())
            .finish()
    }
}

/// Disk I/O errors.
#[derive(Debug, thiserror::Error)]
pub enum DiskError {
    /// I/O error.
    #[error("I/O error: {0}")]
    IoError(String),

    /// Invalid file header.
    #[error("Invalid file header: {0}")]
    InvalidHeader(String),

    /// Version mismatch.
    #[error("Version mismatch: expected {expected}, found {found}")]
    VersionMismatch {
        /// Expected version.
        expected: u32,
        /// Found version.
        found: u32,
    },

    /// Page not found.
    #[error("Page {0:?} not found")]
    PageNotFound(PageId),

    /// File is corrupted.
    #[error("File is corrupted")]
    Corrupted,
}

/// Statistics counters for disk I/O.
pub struct DiskStats {
    reads: AtomicU64,
    writes: AtomicU64,
    bytes_read: AtomicU64,
    bytes_written: AtomicU64,
}

impl DiskStats {
    /// Create new statistics counters.
    fn new() -> Self {
        Self {
            reads: AtomicU64::new(0),
            writes: AtomicU64::new(0),
            bytes_read: AtomicU64::new(0),
            bytes_written: AtomicU64::new(0),
        }
    }

    /// Record a single page read.
    fn record_read(&self) {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.bytes_read
            .fetch_add(PAGE_SIZE as u64, Ordering::Relaxed);
    }

    /// Record multiple page reads.
    fn record_reads(&self, count: usize) {
        self.reads.fetch_add(count as u64, Ordering::Relaxed);
        self.bytes_read
            .fetch_add((count * PAGE_SIZE) as u64, Ordering::Relaxed);
    }

    /// Record a single page write.
    fn record_write(&self) {
        self.writes.fetch_add(1, Ordering::Relaxed);
        self.bytes_written
            .fetch_add(PAGE_SIZE as u64, Ordering::Relaxed);
    }

    /// Record multiple page writes.
    fn record_writes(&self, count: usize) {
        self.writes.fetch_add(count as u64, Ordering::Relaxed);
        self.bytes_written
            .fetch_add((count * PAGE_SIZE) as u64, Ordering::Relaxed);
    }

    /// Get a snapshot of current statistics.
    fn snapshot(&self) -> DiskStatsSnapshot {
        DiskStatsSnapshot {
            reads: self.reads.load(Ordering::Relaxed),
            writes: self.writes.load(Ordering::Relaxed),
            bytes_read: self.bytes_read.load(Ordering::Relaxed),
            bytes_written: self.bytes_written.load(Ordering::Relaxed),
        }
    }
}

impl fmt::Debug for DiskStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let snapshot = self.snapshot();
        f.debug_struct("DiskStats")
            .field("reads", &snapshot.reads)
            .field("writes", &snapshot.writes)
            .field("bytes_read", &snapshot.bytes_read)
            .field("bytes_written", &snapshot.bytes_written)
            .finish()
    }
}

/// Snapshot of disk statistics.
#[derive(Debug, Clone)]
pub struct DiskStatsSnapshot {
    /// Number of read operations.
    pub reads: u64,
    /// Number of write operations.
    pub writes: u64,
    /// Total bytes read.
    pub bytes_read: u64,
    /// Total bytes written.
    pub bytes_written: u64,
}

impl DiskStatsSnapshot {
    /// Get total I/O operations.
    pub fn total_ios(&self) -> u64 {
        self.reads + self.writes
    }

    /// Get total bytes transferred.
    pub fn total_bytes(&self) -> u64 {
        self.bytes_read + self.bytes_written
    }

    /// Get read ratio (0.0 - 1.0).
    pub fn read_ratio(&self) -> f64 {
        let total = self.total_ios();
        if total == 0 {
            0.0
        } else {
            self.reads as f64 / total as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    // =========================================================================
    // FileHeader tests
    // =========================================================================

    #[test]
    fn test_file_header_new() {
        let header = FileHeader::new();

        assert_eq!(header.version, FILE_VERSION);
        assert_eq!(header.flags, 0);
        assert_eq!(header.page_count, 1);
        assert_eq!(header.free_page_count, 0);
        assert_eq!(header.first_free_page, 0);
        assert!(header.created_at > 0);
        assert_eq!(header.checkpoint_lsn, 0);
    }

    #[test]
    fn test_file_header_serialize_deserialize() {
        let header = FileHeader {
            version: FILE_VERSION,
            flags: 42,
            page_count: 100,
            free_page_count: 10,
            first_free_page: 50,
            created_at: 1234567890,
            checkpoint_lsn: 999,
        };

        let buf = header.serialize();
        let restored = FileHeader::deserialize(&buf).unwrap();

        assert_eq!(restored.version, header.version);
        assert_eq!(restored.flags, header.flags);
        assert_eq!(restored.page_count, header.page_count);
        assert_eq!(restored.free_page_count, header.free_page_count);
        assert_eq!(restored.first_free_page, header.first_free_page);
        assert_eq!(restored.created_at, header.created_at);
        assert_eq!(restored.checkpoint_lsn, header.checkpoint_lsn);
    }

    #[test]
    fn test_file_header_bad_magic() {
        let mut buf = [0u8; PAGE_SIZE];
        buf[0..8].copy_from_slice(b"BADMAGIC");

        let result = FileHeader::deserialize(&buf);
        assert!(matches!(result, Err(DiskError::InvalidHeader(_))));
    }

    #[test]
    fn test_file_header_version_mismatch() {
        let mut buf = [0u8; PAGE_SIZE];
        buf[0..8].copy_from_slice(MAGIC_NUMBER);
        buf[8..12].copy_from_slice(&99u32.to_le_bytes()); // Bad version

        let result = FileHeader::deserialize(&buf);
        assert!(matches!(
            result,
            Err(DiskError::VersionMismatch {
                expected: FILE_VERSION,
                found: 99
            })
        ));
    }

    #[test]
    fn test_file_header_buffer_too_small() {
        let buf = [0u8; 64]; // Too small
        let result = FileHeader::deserialize(&buf);
        assert!(matches!(result, Err(DiskError::InvalidHeader(_))));
    }

    // =========================================================================
    // DiskManagerConfig tests
    // =========================================================================

    #[test]
    fn test_disk_manager_config_default() {
        let config = DiskManagerConfig::default();

        assert_eq!(config.data_dir, PathBuf::from("./data"));
        assert_eq!(config.file_id, 0);
        assert!(!config.direct_io);
        assert_eq!(config.direct_io_threshold, 64);
        assert_eq!(config.prealloc_batch_size, 256);
        assert!(!config.sync_on_write);
    }

    #[test]
    fn test_disk_manager_config_builder() {
        let config = DiskManagerConfig::new("/tmp/test")
            .with_file_id(5)
            .with_sync_on_write(true);

        assert_eq!(config.data_dir, PathBuf::from("/tmp/test"));
        assert_eq!(config.file_id, 5);
        assert!(config.sync_on_write);
    }

    // =========================================================================
    // DiskManager creation tests
    // =========================================================================

    #[test]
    fn test_create_new_file() {
        let dir = tempdir().unwrap();
        let dm = DiskManager::new(dir.path()).unwrap();

        assert_eq!(dm.page_count(), 1); // Header page
        assert_eq!(dm.free_page_count(), 0);
        assert!(dm.file_path().exists());
    }

    #[test]
    fn test_reopen_existing_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().to_path_buf();

        // Create file
        {
            let dm = DiskManager::new(&path).unwrap();
            assert_eq!(dm.page_count(), 1);

            // Allocate some pages
            dm.allocate_page().unwrap();
            dm.allocate_page().unwrap();
            dm.sync().unwrap();
        }

        // Reopen file
        {
            let dm = DiskManager::new(&path).unwrap();
            assert_eq!(dm.page_count(), 3);
        }
    }

    // =========================================================================
    // Page I/O tests
    // =========================================================================

    #[test]
    fn test_allocate_and_write() {
        let dir = tempdir().unwrap();
        let dm = DiskManager::new(dir.path()).unwrap();

        let page_id = dm.allocate_page().unwrap();
        assert_eq!(page_id, PageId::new(0, 1)); // First after header

        let mut data = [0u8; PAGE_SIZE];
        data[0..4].copy_from_slice(&[1, 2, 3, 4]);

        dm.write_page(page_id, &data).unwrap();

        let mut read_buf = [0u8; PAGE_SIZE];
        dm.read_page(page_id, &mut read_buf).unwrap();

        assert_eq!(&read_buf[0..4], &[1, 2, 3, 4]);
    }

    #[test]
    fn test_write_read_multiple_pages() {
        let dir = tempdir().unwrap();
        let dm = DiskManager::new(dir.path()).unwrap();

        // Allocate and write 5 pages
        for i in 0..5 {
            let page_id = dm.allocate_page().unwrap();
            let mut data = [0u8; PAGE_SIZE];
            data[0] = i as u8;
            dm.write_page(page_id, &data).unwrap();
        }

        // Read them back
        for i in 0..5 {
            let page_id = PageId::new(0, i + 1);
            let mut buf = [0u8; PAGE_SIZE];
            dm.read_page(page_id, &mut buf).unwrap();
            assert_eq!(buf[0], i as u8);
        }
    }

    // =========================================================================
    // Free list tests
    // =========================================================================

    #[test]
    fn test_free_list() {
        let dir = tempdir().unwrap();
        let dm = DiskManager::new(dir.path()).unwrap();

        let p1 = dm.allocate_page().unwrap();
        let p2 = dm.allocate_page().unwrap();
        let p3 = dm.allocate_page().unwrap();

        assert_eq!(dm.page_count(), 4); // Header + 3
        assert_eq!(dm.free_page_count(), 0);

        // Free middle page
        dm.deallocate_page(p2).unwrap();
        assert_eq!(dm.free_page_count(), 1);

        // Allocate should reuse p2
        let p4 = dm.allocate_page().unwrap();
        assert_eq!(p4, p2);
        assert_eq!(dm.free_page_count(), 0);

        // Verify p1 and p3 still exist
        assert_eq!(p1, PageId::new(0, 1));
        assert_eq!(p3, PageId::new(0, 3));
    }

    #[test]
    fn test_free_list_multiple() {
        let dir = tempdir().unwrap();
        let dm = DiskManager::new(dir.path()).unwrap();

        // Allocate 5 pages
        let pages: Vec<_> = (0..5).map(|_| dm.allocate_page().unwrap()).collect();

        // Free pages 1, 2, 3 (keeping 0 and 4)
        dm.deallocate_page(pages[1]).unwrap();
        dm.deallocate_page(pages[2]).unwrap();
        dm.deallocate_page(pages[3]).unwrap();

        assert_eq!(dm.free_page_count(), 3);

        // Allocate 3 pages - should reuse freed ones
        let new_pages: Vec<_> = (0..3).map(|_| dm.allocate_page().unwrap()).collect();

        assert_eq!(dm.free_page_count(), 0);
        assert_eq!(dm.page_count(), 6); // No new pages allocated

        // New pages should be the freed ones (in reverse order - LIFO)
        assert_eq!(new_pages[0], pages[3]);
        assert_eq!(new_pages[1], pages[2]);
        assert_eq!(new_pages[2], pages[1]);
    }

    // =========================================================================
    // Persistence tests
    // =========================================================================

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
            dm.read_page(PageId::new(0, 1), &mut buf).unwrap();
            assert_eq!(buf[100], 42);
        }
    }

    #[test]
    fn test_free_list_persistence() {
        let dir = tempdir().unwrap();
        let path = dir.path().to_path_buf();

        // Create file and free some pages
        {
            let dm = DiskManager::new(&path).unwrap();

            let p1 = dm.allocate_page().unwrap();
            let _p2 = dm.allocate_page().unwrap();
            let _p3 = dm.allocate_page().unwrap();

            dm.deallocate_page(p1).unwrap();
            dm.sync().unwrap();

            assert_eq!(dm.free_page_count(), 1);
        }

        // Reopen and check free list persisted
        {
            let dm = DiskManager::new(&path).unwrap();
            assert_eq!(dm.free_page_count(), 1);

            // Allocate should reuse freed page
            let p = dm.allocate_page().unwrap();
            assert_eq!(p, PageId::new(0, 1));
            assert_eq!(dm.free_page_count(), 0);
        }
    }

    // =========================================================================
    // Statistics tests
    // =========================================================================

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
        assert!(stats.bytes_read >= PAGE_SIZE as u64);
        assert!(stats.bytes_written >= PAGE_SIZE as u64);
    }

    #[test]
    fn test_stats_snapshot_methods() {
        let snapshot = DiskStatsSnapshot {
            reads: 10,
            writes: 5,
            bytes_read: 160 * 1024,
            bytes_written: 80 * 1024,
        };

        assert_eq!(snapshot.total_ios(), 15);
        assert_eq!(snapshot.total_bytes(), 240 * 1024);
        assert!((snapshot.read_ratio() - 0.666).abs() < 0.01);
    }

    // =========================================================================
    // Multi-page I/O tests
    // =========================================================================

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

    // =========================================================================
    // Utility method tests
    // =========================================================================

    #[test]
    fn test_page_exists() {
        let dir = tempdir().unwrap();
        let dm = DiskManager::new(dir.path()).unwrap();

        assert!(dm.page_exists(PageId::new(0, 0))); // Header always exists
        assert!(!dm.page_exists(PageId::new(0, 1))); // Not allocated yet

        dm.allocate_page().unwrap();
        assert!(dm.page_exists(PageId::new(0, 1))); // Now exists
        assert!(!dm.page_exists(PageId::new(0, 2))); // Still not allocated
    }

    #[test]
    fn test_file_size() {
        let dir = tempdir().unwrap();
        let dm = DiskManager::new(dir.path()).unwrap();

        let initial_size = dm.file_size().unwrap();
        assert_eq!(initial_size, PAGE_SIZE as u64); // Just header

        dm.allocate_page().unwrap();
        dm.allocate_page().unwrap();

        let new_size = dm.file_size().unwrap();
        assert_eq!(new_size, 3 * PAGE_SIZE as u64); // Header + 2 pages
    }

    #[test]
    fn test_read_header() {
        let dir = tempdir().unwrap();
        let dm = DiskManager::new(dir.path()).unwrap();

        // Allocate some pages
        dm.allocate_page().unwrap();
        dm.allocate_page().unwrap();

        let header = dm.read_header().unwrap();
        assert_eq!(header.version, FILE_VERSION);
        assert_eq!(header.page_count, 3);
        assert_eq!(header.free_page_count, 0);
    }

    #[test]
    fn test_disk_manager_debug() {
        let dir = tempdir().unwrap();
        let dm = DiskManager::new(dir.path()).unwrap();

        let debug = format!("{:?}", dm);
        assert!(debug.contains("DiskManager"));
        assert!(debug.contains("page_count"));
    }

    #[test]
    fn test_file_id() {
        let dir = tempdir().unwrap();
        let config = DiskManagerConfig::new(dir.path()).with_file_id(42);
        let dm = DiskManager::with_config(config).unwrap();

        assert_eq!(dm.file_id(), 42);

        let page_id = dm.allocate_page().unwrap();
        assert_eq!(page_id.file_id, 42);
    }
}
