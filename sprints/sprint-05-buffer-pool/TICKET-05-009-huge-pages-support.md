# TICKET-05-009: Huge Pages Support

## Summary
Implement optional huge pages (2MB/1GB) support for buffer pool allocation to reduce TLB misses and improve performance on large memory configurations.

## Priority
**Low** - Optional performance optimization

## Estimated Effort
**5 Story Points** (2-3 days)

## Dependencies
- TICKET-05-004 (Buffer Pool Manager)

## Description

Huge pages (also known as large pages or superpages) can significantly improve performance for large buffer pools by reducing Translation Lookaside Buffer (TLB) misses. Standard pages are 4KB; huge pages are 2MB or 1GB.

### Benefits

| Page Size | TLB Entries | Coverage (with 1024 TLB entries) |
|-----------|-------------|----------------------------------|
| 4KB | 1024 | 4MB |
| 2MB | 1024 | 2GB |
| 1GB | 1024 | 1TB |

For a 4GB buffer pool:
- 4KB pages: 1M entries needed, TLB thrashing likely
- 2MB pages: 2K entries needed, fits in TLB
- 1GB pages: 4 entries needed, trivially fits

### Requirements

- Linux: Transparent Huge Pages (THP) or explicit hugetlbfs
- Windows: SeLockMemoryPrivilege for large pages
- macOS: Limited support via MAP_HUGETLB

### Design

The implementation provides:
1. Detection of huge page availability
2. Allocation of buffer pool using huge pages if available
3. Fallback to regular allocation if huge pages unavailable
4. Configuration options for page size preference

## Technical Specification

### File Location
`ecsdb-storage/src/buffer/huge_pages.rs`

### Data Structures

```rust
use std::alloc::{Layout, alloc, dealloc};
use std::ptr::NonNull;

/// Huge page sizes
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HugePageSize {
    /// Standard 4KB pages (fallback)
    Standard,
    /// 2MB huge pages
    Huge2MB,
    /// 1GB huge pages
    Huge1GB,
}

impl HugePageSize {
    pub fn size_bytes(&self) -> usize {
        match self {
            HugePageSize::Standard => 4 * 1024,
            HugePageSize::Huge2MB => 2 * 1024 * 1024,
            HugePageSize::Huge1GB => 1024 * 1024 * 1024,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            HugePageSize::Standard => "4KB",
            HugePageSize::Huge2MB => "2MB",
            HugePageSize::Huge1GB => "1GB",
        }
    }
}

/// Configuration for huge page allocation
#[derive(Debug, Clone)]
pub struct HugePageConfig {
    /// Preferred huge page size
    pub preferred_size: HugePageSize,
    /// Fall back to smaller pages if preferred unavailable
    pub allow_fallback: bool,
    /// Try transparent huge pages first (Linux)
    pub try_thp: bool,
    /// Lock pages in memory (prevent swapping)
    pub mlock: bool,
}

impl Default for HugePageConfig {
    fn default() -> Self {
        Self {
            preferred_size: HugePageSize::Huge2MB,
            allow_fallback: true,
            try_thp: true,
            mlock: false,
        }
    }
}

/// Information about system huge page support
#[derive(Debug, Clone)]
pub struct HugePageInfo {
    /// Whether 2MB pages are available
    pub has_2mb: bool,
    /// Whether 1GB pages are available
    pub has_1gb: bool,
    /// Number of 2MB pages available
    pub available_2mb: usize,
    /// Number of 1GB pages available
    pub available_1gb: usize,
    /// Whether THP is enabled
    pub thp_enabled: bool,
}

impl HugePageInfo {
    /// Query system for huge page information
    pub fn query() -> Self {
        #[cfg(target_os = "linux")]
        {
            Self::query_linux()
        }

        #[cfg(target_os = "windows")]
        {
            Self::query_windows()
        }

        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            Self {
                has_2mb: false,
                has_1gb: false,
                available_2mb: 0,
                available_1gb: 0,
                thp_enabled: false,
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn query_linux() -> Self {
        use std::fs;

        let thp_enabled = fs::read_to_string("/sys/kernel/mm/transparent_hugepage/enabled")
            .map(|s| s.contains("[always]") || s.contains("[madvise]"))
            .unwrap_or(false);

        let available_2mb = fs::read_to_string("/sys/kernel/mm/hugepages/hugepages-2048kB/free_hugepages")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);

        let available_1gb = fs::read_to_string("/sys/kernel/mm/hugepages/hugepages-1048576kB/free_hugepages")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);

        Self {
            has_2mb: available_2mb > 0 || thp_enabled,
            has_1gb: available_1gb > 0,
            available_2mb,
            available_1gb,
            thp_enabled,
        }
    }

    #[cfg(target_os = "windows")]
    fn query_windows() -> Self {
        use std::mem::size_of;

        // Check if we have large page privilege
        let has_large_pages = unsafe {
            // GetLargePageMinimum returns 0 if large pages not available
            windows::Win32::System::Memory::GetLargePageMinimum() > 0
        };

        Self {
            has_2mb: has_large_pages,
            has_1gb: false, // Windows typically only supports 2MB
            available_2mb: 0, // Can't easily query on Windows
            available_1gb: 0,
            thp_enabled: false,
        }
    }
}

/// Result of a huge page allocation
pub struct HugePageAllocation {
    ptr: NonNull<u8>,
    size: usize,
    page_size: HugePageSize,
    #[cfg(target_os = "linux")]
    mmap_fd: Option<std::os::unix::io::RawFd>,
}

impl HugePageAllocation {
    /// Get pointer to the allocated memory
    pub fn as_ptr(&self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    /// Get size in bytes
    pub fn size(&self) -> usize {
        self.size
    }

    /// Get the page size used
    pub fn page_size(&self) -> HugePageSize {
        self.page_size
    }

    /// Get as a mutable slice
    pub unsafe fn as_mut_slice(&mut self) -> &mut [u8] {
        std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.size)
    }

    /// Get as a slice
    pub fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.size) }
    }
}

impl Drop for HugePageAllocation {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        {
            unsafe {
                libc::munmap(self.ptr.as_ptr() as *mut libc::c_void, self.size);
            }
        }

        #[cfg(target_os = "windows")]
        {
            unsafe {
                windows::Win32::System::Memory::VirtualFree(
                    self.ptr.as_ptr() as *mut std::ffi::c_void,
                    0,
                    windows::Win32::System::Memory::MEM_RELEASE,
                );
            }
        }

        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            unsafe {
                let layout = Layout::from_size_align_unchecked(
                    self.size,
                    self.page_size.size_bytes(),
                );
                dealloc(self.ptr.as_ptr(), layout);
            }
        }
    }
}

/// Allocator for huge page memory
pub struct HugePageAllocator {
    config: HugePageConfig,
    info: HugePageInfo,
}

impl HugePageAllocator {
    pub fn new(config: HugePageConfig) -> Self {
        let info = HugePageInfo::query();
        Self { config, info }
    }

    pub fn info(&self) -> &HugePageInfo {
        &self.info
    }

    /// Allocate memory using huge pages if possible
    pub fn allocate(&self, size: usize) -> Result<HugePageAllocation, HugePageError> {
        // Try preferred size first
        if let Ok(alloc) = self.try_allocate(size, self.config.preferred_size) {
            return Ok(alloc);
        }

        if !self.config.allow_fallback {
            return Err(HugePageError::AllocationFailed {
                size,
                reason: "Preferred page size unavailable and fallback disabled".into(),
            });
        }

        // Try fallback sizes
        let fallback_order = match self.config.preferred_size {
            HugePageSize::Huge1GB => vec![HugePageSize::Huge2MB, HugePageSize::Standard],
            HugePageSize::Huge2MB => vec![HugePageSize::Standard],
            HugePageSize::Standard => vec![],
        };

        for page_size in fallback_order {
            if let Ok(alloc) = self.try_allocate(size, page_size) {
                return Ok(alloc);
            }
        }

        // Final fallback to standard allocation
        self.try_allocate(size, HugePageSize::Standard)
    }

    fn try_allocate(
        &self,
        size: usize,
        page_size: HugePageSize,
    ) -> Result<HugePageAllocation, HugePageError> {
        // Round up size to page boundary
        let page_bytes = page_size.size_bytes();
        let aligned_size = (size + page_bytes - 1) / page_bytes * page_bytes;

        #[cfg(target_os = "linux")]
        {
            self.allocate_linux(aligned_size, page_size)
        }

        #[cfg(target_os = "windows")]
        {
            self.allocate_windows(aligned_size, page_size)
        }

        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            self.allocate_fallback(aligned_size, page_size)
        }
    }

    #[cfg(target_os = "linux")]
    fn allocate_linux(
        &self,
        size: usize,
        page_size: HugePageSize,
    ) -> Result<HugePageAllocation, HugePageError> {
        let mut flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;

        match page_size {
            HugePageSize::Huge2MB => {
                flags |= libc::MAP_HUGETLB;
                // MAP_HUGE_2MB = 21 << 26
                flags |= 21 << 26;
            }
            HugePageSize::Huge1GB => {
                flags |= libc::MAP_HUGETLB;
                // MAP_HUGE_1GB = 30 << 26
                flags |= 30 << 26;
            }
            HugePageSize::Standard => {}
        }

        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                flags,
                -1,
                0,
            )
        };

        if ptr == libc::MAP_FAILED {
            return Err(HugePageError::AllocationFailed {
                size,
                reason: format!("mmap failed: {}", std::io::Error::last_os_error()),
            });
        }

        // Optionally lock pages in memory
        if self.config.mlock {
            unsafe {
                if libc::mlock(ptr, size) != 0 {
                    // mlock failed, but allocation succeeded - continue
                }
            }
        }

        // Advise kernel to use huge pages via THP if configured
        if self.config.try_thp && page_size == HugePageSize::Standard {
            unsafe {
                libc::madvise(ptr, size, libc::MADV_HUGEPAGE);
            }
        }

        Ok(HugePageAllocation {
            ptr: NonNull::new(ptr as *mut u8).unwrap(),
            size,
            page_size,
            mmap_fd: None,
        })
    }

    #[cfg(target_os = "windows")]
    fn allocate_windows(
        &self,
        size: usize,
        page_size: HugePageSize,
    ) -> Result<HugePageAllocation, HugePageError> {
        use windows::Win32::System::Memory::*;

        let flags = if page_size != HugePageSize::Standard {
            MEM_RESERVE | MEM_COMMIT | MEM_LARGE_PAGES
        } else {
            MEM_RESERVE | MEM_COMMIT
        };

        let ptr = unsafe {
            VirtualAlloc(
                None,
                size,
                flags,
                PAGE_READWRITE,
            )
        };

        match ptr {
            Some(p) => Ok(HugePageAllocation {
                ptr: NonNull::new(p as *mut u8).unwrap(),
                size,
                page_size,
            }),
            None => Err(HugePageError::AllocationFailed {
                size,
                reason: format!("VirtualAlloc failed: {}", std::io::Error::last_os_error()),
            }),
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    fn allocate_fallback(
        &self,
        size: usize,
        _page_size: HugePageSize,
    ) -> Result<HugePageAllocation, HugePageError> {
        // Standard allocation as fallback
        let layout = Layout::from_size_align(size, 4096)
            .map_err(|e| HugePageError::AllocationFailed {
                size,
                reason: e.to_string(),
            })?;

        let ptr = unsafe { alloc(layout) };

        if ptr.is_null() {
            return Err(HugePageError::AllocationFailed {
                size,
                reason: "alloc returned null".into(),
            });
        }

        Ok(HugePageAllocation {
            ptr: NonNull::new(ptr).unwrap(),
            size,
            page_size: HugePageSize::Standard,
        })
    }
}

/// Errors from huge page operations
#[derive(Debug, thiserror::Error)]
pub enum HugePageError {
    #[error("Allocation failed for {size} bytes: {reason}")]
    AllocationFailed { size: usize, reason: String },

    #[error("Huge pages not available on this system")]
    NotAvailable,

    #[error("Insufficient huge pages: need {needed}, have {available}")]
    InsufficientPages { needed: usize, available: usize },
}

/// Buffer pool memory region using huge pages
pub struct HugePageBufferPool {
    allocation: HugePageAllocation,
    frame_count: usize,
    frame_size: usize,
}

impl HugePageBufferPool {
    pub fn new(
        config: HugePageConfig,
        frame_count: usize,
        frame_size: usize,
    ) -> Result<Self, HugePageError> {
        let total_size = frame_count * frame_size;
        let allocator = HugePageAllocator::new(config);

        let allocation = allocator.allocate(total_size)?;

        Ok(Self {
            allocation,
            frame_count,
            frame_size,
        })
    }

    /// Get pointer to a specific frame
    pub fn frame_ptr(&self, index: usize) -> Option<*mut u8> {
        if index >= self.frame_count {
            return None;
        }

        unsafe {
            Some(self.allocation.as_ptr().add(index * self.frame_size))
        }
    }

    /// Get frame as mutable slice
    pub fn frame_mut(&mut self, index: usize) -> Option<&mut [u8]> {
        if index >= self.frame_count {
            return None;
        }

        unsafe {
            let ptr = self.allocation.as_ptr().add(index * self.frame_size);
            Some(std::slice::from_raw_parts_mut(ptr, self.frame_size))
        }
    }

    /// Get frame as slice
    pub fn frame(&self, index: usize) -> Option<&[u8]> {
        if index >= self.frame_count {
            return None;
        }

        unsafe {
            let ptr = self.allocation.as_ptr().add(index * self.frame_size);
            Some(std::slice::from_raw_parts(ptr, self.frame_size))
        }
    }

    pub fn frame_count(&self) -> usize {
        self.frame_count
    }

    pub fn total_size(&self) -> usize {
        self.allocation.size()
    }

    pub fn page_size(&self) -> HugePageSize {
        self.allocation.page_size()
    }
}
```

## Acceptance Criteria

1. **System Detection**
   - [ ] Correctly detects huge page availability on Linux
   - [ ] Correctly detects huge page availability on Windows
   - [ ] Reports available page counts
   - [ ] Detects THP status

2. **Allocation**
   - [ ] Allocates 2MB pages when available
   - [ ] Allocates 1GB pages when available
   - [ ] Falls back gracefully when unavailable
   - [ ] Properly aligns allocations

3. **Buffer Pool Integration**
   - [ ] Frame access works correctly
   - [ ] Memory properly released on drop
   - [ ] Thread-safe access

4. **Configuration**
   - [ ] Preferred size respected
   - [ ] Fallback behavior configurable
   - [ ] mlock option works

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_page_size_values() {
        assert_eq!(HugePageSize::Standard.size_bytes(), 4096);
        assert_eq!(HugePageSize::Huge2MB.size_bytes(), 2 * 1024 * 1024);
        assert_eq!(HugePageSize::Huge1GB.size_bytes(), 1024 * 1024 * 1024);
    }

    #[test]
    fn test_query_info() {
        let info = HugePageInfo::query();
        // Just verify it doesn't crash
        println!("Huge page info: {:?}", info);
    }

    #[test]
    fn test_fallback_allocation() {
        let config = HugePageConfig {
            preferred_size: HugePageSize::Huge2MB,
            allow_fallback: true,
            try_thp: false,
            mlock: false,
        };

        let allocator = HugePageAllocator::new(config);

        // This should succeed even if huge pages aren't available
        let alloc = allocator.allocate(16 * 1024).unwrap();
        assert!(alloc.size() >= 16 * 1024);
    }

    #[test]
    fn test_buffer_pool() {
        let config = HugePageConfig {
            allow_fallback: true,
            ..Default::default()
        };

        let pool = HugePageBufferPool::new(config, 100, 16 * 1024).unwrap();

        assert_eq!(pool.frame_count(), 100);
        assert!(pool.frame(0).is_some());
        assert!(pool.frame(99).is_some());
        assert!(pool.frame(100).is_none());
    }

    #[test]
    fn test_frame_write_read() {
        let config = HugePageConfig {
            allow_fallback: true,
            ..Default::default()
        };

        let mut pool = HugePageBufferPool::new(config, 10, 4096).unwrap();

        // Write to frame
        {
            let frame = pool.frame_mut(0).unwrap();
            frame[0..4].copy_from_slice(&[1, 2, 3, 4]);
        }

        // Read back
        {
            let frame = pool.frame(0).unwrap();
            assert_eq!(&frame[0..4], &[1, 2, 3, 4]);
        }
    }

    #[test]
    #[ignore] // Only run manually on systems with huge pages configured
    fn test_actual_huge_pages() {
        let info = HugePageInfo::query();
        if !info.has_2mb {
            println!("Skipping: 2MB huge pages not available");
            return;
        }

        let config = HugePageConfig {
            preferred_size: HugePageSize::Huge2MB,
            allow_fallback: false,
            try_thp: false,
            mlock: false,
        };

        let allocator = HugePageAllocator::new(config);
        let alloc = allocator.allocate(4 * 1024 * 1024).unwrap();

        assert_eq!(alloc.page_size(), HugePageSize::Huge2MB);
        assert!(alloc.size() >= 4 * 1024 * 1024);
    }
}
```

## Dependencies

```toml
# In ecsdb-storage/Cargo.toml
[dependencies]
thiserror = "1.0"

[target.'cfg(unix)'.dependencies]
libc = "0.2"

[target.'cfg(windows)'.dependencies]
windows = { version = "0.48", features = ["Win32_System_Memory"] }
```

## Setup Instructions

### Linux

```bash
# Check current huge page status
cat /proc/meminfo | grep Huge

# Configure 2MB huge pages (requires root)
echo 512 > /sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages

# Enable THP (if not enabled)
echo always > /sys/kernel/mm/transparent_hugepage/enabled
```

### Windows

```powershell
# Enable large pages privilege (requires admin)
# Group Policy: Computer Configuration > Windows Settings > Security Settings >
#              Local Policies > User Rights Assignment > Lock pages in memory
```

## Notes

- Huge pages are optional; system works without them
- Fallback ensures functionality on all systems
- THP provides some benefits without explicit configuration
- Large buffer pools (4GB+) benefit most from huge pages
- mlock prevents swapping but requires privileges
