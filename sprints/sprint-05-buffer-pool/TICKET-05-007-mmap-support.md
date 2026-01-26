# TICKET-05-007: Memory-Mapped File Support

## Summary
Implement memory-mapped file I/O using memmap2 as an alternative to traditional read/write operations for improved performance.

## Priority
**High** - Performance optimization for read-heavy workloads

## Estimated Effort
**5 Story Points** (2-3 days)

## Dependencies
- TICKET-05-006 (Disk Manager)

## Description

Memory-mapped I/O allows the OS to handle page caching, potentially providing:
- Zero-copy reads (data accessed directly from kernel page cache)
- Automatic prefetching by the OS
- Reduced system call overhead
- Simplified buffer management for read-only access

This ticket implements mmap support using the `memmap2` crate, which provides safe cross-platform memory mapping.

### When to Use Mmap

**Good for:**
- Read-heavy workloads
- Sequential scans
- Index traversals (B-Tree)
- Read-only databases

**Not ideal for:**
- Write-heavy workloads (flush complexity)
- Random write patterns
- Fine-grained dirty tracking

### Design

The MmapManager works alongside the DiskManager:
- DiskManager handles writes and page allocation
- MmapManager provides read-only mapped access
- Buffer pool can fetch from either based on access pattern

## Technical Specification

### File Location
`ecsdb-storage/src/disk/mmap.rs`

### Data Structures

```rust
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::ops::Deref;
use memmap2::{Mmap, MmapMut, MmapOptions};
use parking_lot::RwLock;

use crate::page::{PageId, PAGE_SIZE};

/// Configuration for memory-mapped access
#[derive(Debug, Clone)]
pub struct MmapConfig {
    /// Enable read-ahead hints
    pub read_ahead: bool,
    /// Lock pages in memory (requires privileges)
    pub lock_memory: bool,
    /// Use huge pages if available
    pub huge_pages: bool,
    /// Maximum mmap size (0 = unlimited)
    pub max_size: usize,
}

impl Default for MmapConfig {
    fn default() -> Self {
        Self {
            read_ahead: true,
            lock_memory: false,
            huge_pages: false,
            max_size: 0,
        }
    }
}

/// A memory-mapped region for a database file
pub struct MmapRegion {
    /// The underlying memory mapping
    mmap: Mmap,
    /// File being mapped
    file: File,
    /// Number of pages in this mapping
    page_count: usize,
}

impl MmapRegion {
    /// Create a new read-only mapping
    pub fn new(file: File, config: &MmapConfig) -> Result<Self, MmapError> {
        let metadata = file.metadata()
            .map_err(|e| MmapError::IoError(e.to_string()))?;
        let file_size = metadata.len() as usize;
        let page_count = file_size / PAGE_SIZE;

        if file_size == 0 {
            return Err(MmapError::EmptyFile);
        }

        let mut opts = MmapOptions::new();

        if config.read_ahead {
            // Hint to the OS that we'll read sequentially
            // Note: populate is not available on all platforms
        }

        let mmap = unsafe {
            opts.map(&file)
                .map_err(|e| MmapError::MmapFailed(e.to_string()))?
        };

        // Optionally lock pages in memory
        #[cfg(unix)]
        if config.lock_memory {
            // mlock would go here
        }

        Ok(Self {
            mmap,
            file,
            page_count,
        })
    }

    /// Get a page as a slice
    pub fn get_page(&self, page_id: PageId) -> Result<&[u8], MmapError> {
        let page_num = page_id.0 as usize;

        if page_num >= self.page_count {
            return Err(MmapError::PageOutOfRange {
                page: page_num,
                max: self.page_count,
            });
        }

        let offset = page_num * PAGE_SIZE;
        Ok(&self.mmap[offset..offset + PAGE_SIZE])
    }

    /// Get multiple contiguous pages
    pub fn get_pages(&self, start: PageId, count: usize) -> Result<&[u8], MmapError> {
        let start_page = start.0 as usize;

        if start_page + count > self.page_count {
            return Err(MmapError::PageOutOfRange {
                page: start_page + count - 1,
                max: self.page_count,
            });
        }

        let offset = start_page * PAGE_SIZE;
        let len = count * PAGE_SIZE;
        Ok(&self.mmap[offset..offset + len])
    }

    /// Get number of pages in this mapping
    pub fn page_count(&self) -> usize {
        self.page_count
    }

    /// Get total mapped size
    pub fn size(&self) -> usize {
        self.mmap.len()
    }

    /// Advise the kernel about access patterns
    #[cfg(unix)]
    pub fn advise_sequential(&self, start: PageId, count: usize) {
        use std::os::unix::io::AsRawFd;

        let offset = start.0 as usize * PAGE_SIZE;
        let len = count * PAGE_SIZE;

        unsafe {
            libc::posix_madvise(
                self.mmap.as_ptr().add(offset) as *mut libc::c_void,
                len,
                libc::POSIX_MADV_SEQUENTIAL,
            );
        }
    }

    #[cfg(not(unix))]
    pub fn advise_sequential(&self, _start: PageId, _count: usize) {
        // No-op on non-Unix platforms
    }

    /// Advise the kernel we'll need these pages soon
    #[cfg(unix)]
    pub fn advise_willneed(&self, start: PageId, count: usize) {
        use std::os::unix::io::AsRawFd;

        let offset = start.0 as usize * PAGE_SIZE;
        let len = count * PAGE_SIZE;

        unsafe {
            libc::posix_madvise(
                self.mmap.as_ptr().add(offset) as *mut libc::c_void,
                len,
                libc::POSIX_MADV_WILLNEED,
            );
        }
    }

    #[cfg(not(unix))]
    pub fn advise_willneed(&self, _start: PageId, _count: usize) {
        // No-op on non-Unix platforms
    }
}

/// A read-write memory-mapped region
pub struct MmapRegionMut {
    mmap: MmapMut,
    file: File,
    page_count: usize,
}

impl MmapRegionMut {
    /// Create a new read-write mapping
    pub fn new(file: File, config: &MmapConfig) -> Result<Self, MmapError> {
        let metadata = file.metadata()
            .map_err(|e| MmapError::IoError(e.to_string()))?;
        let file_size = metadata.len() as usize;
        let page_count = file_size / PAGE_SIZE;

        if file_size == 0 {
            return Err(MmapError::EmptyFile);
        }

        let mmap = unsafe {
            MmapOptions::new()
                .map_mut(&file)
                .map_err(|e| MmapError::MmapFailed(e.to_string()))?
        };

        Ok(Self {
            mmap,
            file,
            page_count,
        })
    }

    /// Get a page as a mutable slice
    pub fn get_page_mut(&mut self, page_id: PageId) -> Result<&mut [u8], MmapError> {
        let page_num = page_id.0 as usize;

        if page_num >= self.page_count {
            return Err(MmapError::PageOutOfRange {
                page: page_num,
                max: self.page_count,
            });
        }

        let offset = page_num * PAGE_SIZE;
        Ok(&mut self.mmap[offset..offset + PAGE_SIZE])
    }

    /// Flush changes to disk
    pub fn flush(&self) -> Result<(), MmapError> {
        self.mmap.flush()
            .map_err(|e| MmapError::FlushFailed(e.to_string()))
    }

    /// Flush a specific range
    pub fn flush_range(&self, start: PageId, count: usize) -> Result<(), MmapError> {
        let offset = start.0 as usize * PAGE_SIZE;
        let len = count * PAGE_SIZE;

        self.mmap.flush_range(offset, len)
            .map_err(|e| MmapError::FlushFailed(e.to_string()))
    }

    /// Async flush (returns immediately, flush happens in background)
    pub fn flush_async(&self) -> Result<(), MmapError> {
        self.mmap.flush_async()
            .map_err(|e| MmapError::FlushFailed(e.to_string()))
    }
}

impl Deref for MmapRegionMut {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        &self.mmap
    }
}

/// Manager for memory-mapped database files
pub struct MmapManager {
    config: MmapConfig,
    /// Read-only mapping (refreshed on file growth)
    region: RwLock<Option<MmapRegion>>,
    /// Path to the database file
    file_path: PathBuf,
}

impl MmapManager {
    /// Create a new mmap manager
    pub fn new(file_path: PathBuf, config: MmapConfig) -> Self {
        Self {
            config,
            region: RwLock::new(None),
            file_path,
        }
    }

    /// Open the database file for memory-mapped access
    pub fn open(&self) -> Result<(), MmapError> {
        let file = File::open(&self.file_path)
            .map_err(|e| MmapError::IoError(e.to_string()))?;

        let region = MmapRegion::new(file, &self.config)?;
        *self.region.write() = Some(region);

        Ok(())
    }

    /// Refresh the mapping (after file size changes)
    pub fn refresh(&self) -> Result<(), MmapError> {
        self.open()
    }

    /// Close the mapping
    pub fn close(&self) {
        *self.region.write() = None;
    }

    /// Check if mapping is open
    pub fn is_open(&self) -> bool {
        self.region.read().is_some()
    }

    /// Read a page through the mapping
    pub fn read_page(&self, page_id: PageId, buf: &mut [u8; PAGE_SIZE]) -> Result<(), MmapError> {
        let region = self.region.read();
        let region = region.as_ref().ok_or(MmapError::NotOpen)?;

        let page_data = region.get_page(page_id)?;
        buf.copy_from_slice(page_data);

        Ok(())
    }

    /// Get direct access to a page (zero-copy)
    pub fn get_page(&self, page_id: PageId) -> Result<PageRef<'_>, MmapError> {
        let region = self.region.read();

        // Check if page is valid before creating reference
        {
            let r = region.as_ref().ok_or(MmapError::NotOpen)?;
            if page_id.0 as usize >= r.page_count() {
                return Err(MmapError::PageOutOfRange {
                    page: page_id.0 as usize,
                    max: r.page_count(),
                });
            }
        }

        Ok(PageRef {
            _guard: region,
            page_id,
            offset: page_id.0 as usize * PAGE_SIZE,
        })
    }

    /// Prefetch pages (hint to OS)
    pub fn prefetch(&self, start: PageId, count: usize) -> Result<(), MmapError> {
        let region = self.region.read();
        let region = region.as_ref().ok_or(MmapError::NotOpen)?;

        region.advise_willneed(start, count);
        Ok(())
    }

    /// Get current mapping size
    pub fn size(&self) -> Option<usize> {
        self.region.read().as_ref().map(|r| r.size())
    }

    /// Get page count
    pub fn page_count(&self) -> Option<usize> {
        self.region.read().as_ref().map(|r| r.page_count())
    }
}

/// A reference to a memory-mapped page
pub struct PageRef<'a> {
    _guard: parking_lot::RwLockReadGuard<'a, Option<MmapRegion>>,
    page_id: PageId,
    offset: usize,
}

impl<'a> PageRef<'a> {
    pub fn as_bytes(&self) -> &[u8] {
        // Safe because we hold the lock and validated the page exists
        let region = self._guard.as_ref().unwrap();
        &region.mmap[self.offset..self.offset + PAGE_SIZE]
    }

    pub fn page_id(&self) -> PageId {
        self.page_id
    }
}

impl<'a> Deref for PageRef<'a> {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.as_bytes()
    }
}

/// Errors from mmap operations
#[derive(Debug, thiserror::Error)]
pub enum MmapError {
    #[error("I/O error: {0}")]
    IoError(String),

    #[error("Memory mapping failed: {0}")]
    MmapFailed(String),

    #[error("Flush failed: {0}")]
    FlushFailed(String),

    #[error("File is empty")]
    EmptyFile,

    #[error("Page {page} out of range (max {max})")]
    PageOutOfRange { page: usize, max: usize },

    #[error("Mapping not open")]
    NotOpen,
}

/// Combined disk access that can use either mmap or traditional I/O
pub struct HybridDiskAccess {
    mmap_manager: MmapManager,
    disk_manager: Arc<crate::disk::DiskManager>,
    use_mmap: bool,
}

impl HybridDiskAccess {
    pub fn new(
        disk_manager: Arc<crate::disk::DiskManager>,
        mmap_config: MmapConfig,
    ) -> Self {
        let file_path = disk_manager.file_path().to_path_buf();
        let mmap_manager = MmapManager::new(file_path, mmap_config);

        Self {
            mmap_manager,
            disk_manager,
            use_mmap: false,
        }
    }

    /// Enable mmap for reads
    pub fn enable_mmap(&mut self) -> Result<(), MmapError> {
        self.mmap_manager.open()?;
        self.use_mmap = true;
        Ok(())
    }

    /// Disable mmap (fall back to regular I/O)
    pub fn disable_mmap(&mut self) {
        self.mmap_manager.close();
        self.use_mmap = false;
    }

    /// Read a page (uses mmap if enabled, otherwise disk I/O)
    pub fn read_page(
        &self,
        page_id: PageId,
        buf: &mut [u8; PAGE_SIZE],
    ) -> Result<(), Box<dyn std::error::Error>> {
        if self.use_mmap {
            self.mmap_manager.read_page(page_id, buf)
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)
        } else {
            self.disk_manager.read_page(page_id, buf)
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)
        }
    }

    /// Write a page (always uses disk I/O)
    pub fn write_page(
        &self,
        page_id: PageId,
        buf: &[u8; PAGE_SIZE],
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.disk_manager.write_page(page_id, buf)
            .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

        // Refresh mmap if enabled (file might have grown)
        if self.use_mmap {
            let _ = self.mmap_manager.refresh();
        }

        Ok(())
    }
}
```

## Acceptance Criteria

1. **MmapRegion**
   - [ ] Creates read-only mapping of database file
   - [ ] get_page returns correct page data
   - [ ] get_pages returns contiguous range
   - [ ] Handles page out of range error

2. **MmapRegionMut**
   - [ ] Creates read-write mapping
   - [ ] Modifications visible through mapping
   - [ ] flush() persists changes
   - [ ] flush_range() works for partial flushes

3. **MmapManager**
   - [ ] Opens and closes mappings
   - [ ] Refresh updates after file growth
   - [ ] Prefetch hints work

4. **HybridDiskAccess**
   - [ ] Can switch between mmap and regular I/O
   - [ ] Writes always go through disk manager
   - [ ] Reads use configured method

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;
    use std::io::Write;

    fn create_test_file(num_pages: usize) -> NamedTempFile {
        let mut file = NamedTempFile::new().unwrap();

        for i in 0..num_pages {
            let mut page = [0u8; PAGE_SIZE];
            page[0..8].copy_from_slice(&(i as u64).to_le_bytes());
            file.write_all(&page).unwrap();
        }

        file.flush().unwrap();
        file
    }

    #[test]
    fn test_mmap_region_read() {
        let temp_file = create_test_file(10);
        let file = File::open(temp_file.path()).unwrap();
        let region = MmapRegion::new(file, &MmapConfig::default()).unwrap();

        assert_eq!(region.page_count(), 10);

        for i in 0..10 {
            let page = region.get_page(PageId(i)).unwrap();
            let stored_num = u64::from_le_bytes(page[0..8].try_into().unwrap());
            assert_eq!(stored_num, i as u64);
        }
    }

    #[test]
    fn test_mmap_out_of_range() {
        let temp_file = create_test_file(5);
        let file = File::open(temp_file.path()).unwrap();
        let region = MmapRegion::new(file, &MmapConfig::default()).unwrap();

        let result = region.get_page(PageId(10));
        assert!(matches!(result, Err(MmapError::PageOutOfRange { .. })));
    }

    #[test]
    fn test_mmap_manager() {
        let temp_file = create_test_file(10);
        let manager = MmapManager::new(
            temp_file.path().to_path_buf(),
            MmapConfig::default(),
        );

        assert!(!manager.is_open());

        manager.open().unwrap();
        assert!(manager.is_open());
        assert_eq!(manager.page_count(), Some(10));

        let mut buf = [0u8; PAGE_SIZE];
        manager.read_page(PageId(5), &mut buf).unwrap();
        let stored_num = u64::from_le_bytes(buf[0..8].try_into().unwrap());
        assert_eq!(stored_num, 5);

        manager.close();
        assert!(!manager.is_open());
    }

    #[test]
    fn test_mmap_mut_write() {
        let temp_file = create_test_file(5);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(temp_file.path())
            .unwrap();

        let mut region = MmapRegionMut::new(file, &MmapConfig::default()).unwrap();

        // Modify a page
        {
            let page = region.get_page_mut(PageId(2)).unwrap();
            page[0..8].copy_from_slice(&999u64.to_le_bytes());
        }

        region.flush().unwrap();

        // Verify the change
        let verify_file = File::open(temp_file.path()).unwrap();
        let verify_region = MmapRegion::new(verify_file, &MmapConfig::default()).unwrap();
        let page = verify_region.get_page(PageId(2)).unwrap();
        let stored_num = u64::from_le_bytes(page[0..8].try_into().unwrap());
        assert_eq!(stored_num, 999);
    }

    #[test]
    fn test_page_ref_zero_copy() {
        let temp_file = create_test_file(10);
        let manager = MmapManager::new(
            temp_file.path().to_path_buf(),
            MmapConfig::default(),
        );

        manager.open().unwrap();

        // Get zero-copy reference
        let page_ref = manager.get_page(PageId(3)).unwrap();
        assert_eq!(page_ref.page_id(), PageId(3));

        let stored_num = u64::from_le_bytes(page_ref[0..8].try_into().unwrap());
        assert_eq!(stored_num, 3);
    }

    #[test]
    fn test_empty_file() {
        let temp_file = NamedTempFile::new().unwrap();
        let file = File::open(temp_file.path()).unwrap();

        let result = MmapRegion::new(file, &MmapConfig::default());
        assert!(matches!(result, Err(MmapError::EmptyFile)));
    }
}
```

## Dependencies

```toml
# In ecsdb-storage/Cargo.toml
[dependencies]
memmap2 = "0.9"
parking_lot = "0.12"
thiserror = "1.0"

[target.'cfg(unix)'.dependencies]
libc = "0.2"
```

## Notes

- memmap2 provides safe memory-mapped file access
- Read-only mapping preferred for concurrent access
- Mmap must be refreshed when file grows
- OS handles page cache management
- Prefetch hints improve sequential scan performance
- HybridDiskAccess allows runtime switching between methods
