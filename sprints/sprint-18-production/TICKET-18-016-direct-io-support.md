# TICKET-18-016: Direct I/O Support

## Summary
Implement O_DIRECT support for large I/O operations to bypass the OS page cache. This reduces memory pressure and provides more predictable latency for bulk operations.

## Priority
Medium

## Estimated Effort
5 story points

## Technical Details

### Direct I/O Concepts

Direct I/O bypasses the kernel's page cache:
- Writes go directly to disk
- Reads come directly from disk
- Requires aligned buffers and offsets
- Reduces memory pressure from large operations
- Provides predictable latency (no cache effects)

### Configuration

```rust
/// Direct I/O configuration
#[derive(Debug, Clone)]
pub struct DirectIoConfig {
    /// Enable direct I/O
    pub enabled: bool,

    /// Minimum operation size for direct I/O (smaller uses buffered)
    pub min_size: usize,

    /// Buffer alignment (typically 4096 or 512)
    pub alignment: usize,

    /// Use direct I/O for WAL
    pub direct_wal: bool,

    /// Use direct I/O for SSTable reads
    pub direct_sstable_read: bool,

    /// Use direct I/O for SSTable writes
    pub direct_sstable_write: bool,

    /// Use direct I/O for compaction
    pub direct_compaction: bool,
}

impl Default for DirectIoConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_size: 64 * 1024, // 64 KB
            alignment: 4096,    // 4 KB (typical filesystem block size)
            direct_wal: false,  // WAL benefits from page cache
            direct_sstable_read: true,
            direct_sstable_write: true,
            direct_compaction: true,
        }
    }
}
```

### Aligned Buffer

```rust
use std::alloc::{alloc, dealloc, Layout};
use std::ptr::NonNull;

/// Buffer aligned for direct I/O
pub struct AlignedBuffer {
    ptr: NonNull<u8>,
    layout: Layout,
    len: usize,
}

impl AlignedBuffer {
    /// Create a new aligned buffer
    pub fn new(size: usize, alignment: usize) -> io::Result<Self> {
        let layout = Layout::from_size_align(size, alignment)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;

        let ptr = unsafe { alloc(layout) };
        let ptr = NonNull::new(ptr)
            .ok_or_else(|| io::Error::new(io::ErrorKind::OutOfMemory, "allocation failed"))?;

        Ok(Self { ptr, layout, len: size })
    }

    /// Create from existing data (copies and aligns)
    pub fn from_slice(data: &[u8], alignment: usize) -> io::Result<Self> {
        let mut buffer = Self::new(data.len(), alignment)?;
        buffer.as_mut_slice().copy_from_slice(data);
        Ok(buffer)
    }

    pub fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn as_ptr(&self) -> *const u8 {
        self.ptr.as_ptr()
    }

    pub fn as_mut_ptr(&mut self) -> *mut u8 {
        self.ptr.as_ptr()
    }
}

impl Drop for AlignedBuffer {
    fn drop(&mut self) {
        unsafe {
            dealloc(self.ptr.as_ptr(), self.layout);
        }
    }
}

// Safety: AlignedBuffer owns its memory
unsafe impl Send for AlignedBuffer {}
unsafe impl Sync for AlignedBuffer {}
```

### Aligned Buffer Pool

```rust
use crossbeam::queue::ArrayQueue;

/// Pool of pre-allocated aligned buffers
pub struct AlignedBufferPool {
    pool: ArrayQueue<AlignedBuffer>,
    buffer_size: usize,
    alignment: usize,
}

impl AlignedBufferPool {
    pub fn new(capacity: usize, buffer_size: usize, alignment: usize) -> Self {
        let pool = ArrayQueue::new(capacity);

        // Pre-allocate buffers
        for _ in 0..capacity {
            if let Ok(buf) = AlignedBuffer::new(buffer_size, alignment) {
                pool.push(buf).ok();
            }
        }

        Self {
            pool,
            buffer_size,
            alignment,
        }
    }

    /// Get a buffer from the pool or allocate new
    pub fn get(&self) -> io::Result<AlignedBuffer> {
        match self.pool.pop() {
            Some(buf) => Ok(buf),
            None => AlignedBuffer::new(self.buffer_size, self.alignment),
        }
    }

    /// Return a buffer to the pool
    pub fn put(&self, buffer: AlignedBuffer) {
        // Only return if same size
        if buffer.len() == self.buffer_size {
            self.pool.push(buffer).ok();
        }
    }
}
```

### Direct I/O File Operations

```rust
#[cfg(unix)]
mod unix {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::{AsRawFd, RawFd};

    /// Open a file with O_DIRECT flag
    pub fn open_direct(path: &Path, read: bool, write: bool) -> io::Result<std::fs::File> {
        let mut options = std::fs::OpenOptions::new();
        options.read(read).write(write);

        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_DIRECT);
        }

        #[cfg(target_os = "macos")]
        {
            // macOS uses F_NOCACHE after opening
        }

        let file = options.open(path)?;

        #[cfg(target_os = "macos")]
        {
            use std::os::unix::io::AsRawFd;
            unsafe {
                libc::fcntl(file.as_raw_fd(), libc::F_NOCACHE, 1);
            }
        }

        Ok(file)
    }

    /// Read using direct I/O
    pub fn read_direct(fd: RawFd, buf: &mut AlignedBuffer, offset: u64) -> io::Result<usize> {
        let result = unsafe {
            libc::pread(
                fd,
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
                offset as libc::off_t,
            )
        };

        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(result as usize)
        }
    }

    /// Write using direct I/O
    pub fn write_direct(fd: RawFd, buf: &AlignedBuffer, offset: u64) -> io::Result<usize> {
        let result = unsafe {
            libc::pwrite(
                fd,
                buf.as_ptr() as *const libc::c_void,
                buf.len(),
                offset as libc::off_t,
            )
        };

        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(result as usize)
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::os::windows::fs::OpenOptionsExt;

    /// Open a file with FILE_FLAG_NO_BUFFERING (Windows equivalent)
    pub fn open_direct(path: &Path, read: bool, write: bool) -> io::Result<std::fs::File> {
        use winapi::um::winbase::{FILE_FLAG_NO_BUFFERING, FILE_FLAG_WRITE_THROUGH};

        std::fs::OpenOptions::new()
            .read(read)
            .write(write)
            .custom_flags(FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH)
            .open(path)
    }
}
```

### Direct I/O Manager

```rust
/// Manages direct I/O operations
pub struct DirectIoManager {
    config: DirectIoConfig,
    buffer_pool: AlignedBufferPool,
}

impl DirectIoManager {
    pub fn new(config: DirectIoConfig) -> Self {
        let buffer_pool = AlignedBufferPool::new(
            64, // Pool capacity
            config.min_size,
            config.alignment,
        );

        Self { config, buffer_pool }
    }

    /// Check if operation should use direct I/O
    pub fn should_use_direct(&self, size: usize, op_type: IoOperationType) -> bool {
        if !self.config.enabled {
            return false;
        }

        if size < self.config.min_size {
            return false;
        }

        match op_type {
            IoOperationType::WalWrite => self.config.direct_wal,
            IoOperationType::SSTableRead => self.config.direct_sstable_read,
            IoOperationType::SSTableWrite => self.config.direct_sstable_write,
            IoOperationType::Compaction => self.config.direct_compaction,
        }
    }

    /// Round size up to alignment
    pub fn align_size(&self, size: usize) -> usize {
        let alignment = self.config.alignment;
        (size + alignment - 1) / alignment * alignment
    }

    /// Round offset down to alignment
    pub fn align_offset(&self, offset: u64) -> u64 {
        let alignment = self.config.alignment as u64;
        offset / alignment * alignment
    }

    /// Get an aligned buffer
    pub fn get_buffer(&self, size: usize) -> io::Result<AlignedBuffer> {
        let aligned_size = self.align_size(size);

        if aligned_size == self.config.min_size {
            self.buffer_pool.get()
        } else {
            AlignedBuffer::new(aligned_size, self.config.alignment)
        }
    }

    /// Return buffer to pool
    pub fn return_buffer(&self, buffer: AlignedBuffer) {
        self.buffer_pool.put(buffer);
    }

    /// Read with direct I/O
    pub async fn read_direct(
        &self,
        file: &DirectIoFile,
        offset: u64,
        size: usize,
    ) -> io::Result<Vec<u8>> {
        let aligned_offset = self.align_offset(offset);
        let prefix_size = (offset - aligned_offset) as usize;
        let aligned_size = self.align_size(prefix_size + size);

        let mut buffer = self.get_buffer(aligned_size)?;

        let n = file.read_at(&mut buffer, aligned_offset).await?;

        if n < prefix_size + size {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "short read"
            ));
        }

        // Extract the actual data (skip prefix from alignment)
        let data = buffer.as_slice()[prefix_size..prefix_size + size].to_vec();

        self.return_buffer(buffer);

        Ok(data)
    }

    /// Write with direct I/O
    pub async fn write_direct(
        &self,
        file: &DirectIoFile,
        offset: u64,
        data: &[u8],
    ) -> io::Result<()> {
        // For direct I/O, offset must be aligned
        // If not aligned, we need to read-modify-write
        let aligned_offset = self.align_offset(offset);

        if aligned_offset != offset {
            return self.write_unaligned(file, offset, data).await;
        }

        let buffer = AlignedBuffer::from_slice(data, self.config.alignment)?;
        let n = file.write_at(&buffer, offset).await?;

        if n != buffer.len() {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "short write"
            ));
        }

        Ok(())
    }

    /// Handle unaligned write via read-modify-write
    async fn write_unaligned(
        &self,
        file: &DirectIoFile,
        offset: u64,
        data: &[u8],
    ) -> io::Result<()> {
        let aligned_offset = self.align_offset(offset);
        let prefix_size = (offset - aligned_offset) as usize;
        let aligned_size = self.align_size(prefix_size + data.len());

        // Read existing aligned block
        let mut buffer = self.get_buffer(aligned_size)?;
        file.read_at(&mut buffer, aligned_offset).await?;

        // Modify with new data
        buffer.as_mut_slice()[prefix_size..prefix_size + data.len()].copy_from_slice(data);

        // Write back
        file.write_at(&buffer, aligned_offset).await?;

        self.return_buffer(buffer);

        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
pub enum IoOperationType {
    WalWrite,
    SSTableRead,
    SSTableWrite,
    Compaction,
}
```

### Direct I/O File Wrapper

```rust
/// File wrapper that supports both direct and buffered I/O
pub struct DirectIoFile {
    direct_file: Option<std::fs::File>,
    buffered_file: std::fs::File,
    manager: Arc<DirectIoManager>,
}

impl DirectIoFile {
    pub async fn open(
        path: &Path,
        manager: Arc<DirectIoManager>,
        read: bool,
        write: bool,
    ) -> io::Result<Self> {
        let buffered_file = std::fs::OpenOptions::new()
            .read(read)
            .write(write)
            .create(write)
            .open(path)?;

        let direct_file = if manager.config.enabled {
            #[cfg(unix)]
            {
                Some(unix::open_direct(path, read, write)?)
            }
            #[cfg(windows)]
            {
                Some(windows::open_direct(path, read, write)?)
            }
            #[cfg(not(any(unix, windows)))]
            {
                None
            }
        } else {
            None
        };

        Ok(Self {
            direct_file,
            buffered_file,
            manager,
        })
    }

    /// Read at offset, choosing direct or buffered based on size
    pub async fn read_at(
        &self,
        buf: &mut [u8],
        offset: u64,
        op_type: IoOperationType,
    ) -> io::Result<usize> {
        if self.manager.should_use_direct(buf.len(), op_type) {
            if let Some(ref file) = self.direct_file {
                // Use direct I/O
                let data = self.manager.read_direct(self, offset, buf.len()).await?;
                buf.copy_from_slice(&data);
                return Ok(data.len());
            }
        }

        // Fall back to buffered I/O
        use std::os::unix::io::AsRawFd;
        let result = unsafe {
            libc::pread(
                self.buffered_file.as_raw_fd(),
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
                offset as libc::off_t,
            )
        };

        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(result as usize)
        }
    }
}
```

## Acceptance Criteria
- [ ] `AlignedBuffer` for properly aligned memory
- [ ] `AlignedBufferPool` for buffer reuse
- [ ] O_DIRECT support on Linux
- [ ] FILE_FLAG_NO_BUFFERING support on Windows
- [ ] F_NOCACHE support on macOS
- [ ] Configuration for which operations use direct I/O
- [ ] Automatic fallback for small operations
- [ ] Handle unaligned offsets via read-modify-write
- [ ] Integration with storage engine
- [ ] Benchmarks comparing direct vs buffered I/O

## Dependencies
- None (uses platform APIs)

## Blocked By
- None

## Notes
- Direct I/O best for large sequential operations
- Small random I/O benefits from page cache
- Buffer alignment is critical for correctness
- Pool reduces allocation overhead
