# TICKET-18-015: io_uring Support Linux

## Summary
Implement optional io_uring support for async I/O on Linux systems. This provides significant performance improvements for I/O-bound operations.

## Priority
Medium

## Estimated Effort
8 story points

## Technical Details

### io_uring Overview

io_uring is a Linux-only async I/O interface that provides:
- Zero-copy I/O operations
- Batched submission and completion
- Lower syscall overhead than traditional async I/O
- Support for file, network, and other operations

### Feature Flag Setup

```rust
// Cargo.toml
[features]
default = []
io_uring = ["tokio-uring"]

[target.'cfg(target_os = "linux")'.dependencies]
tokio-uring = { version = "0.4", optional = true }
```

### Async I/O Trait

```rust
use std::io::{self, IoSlice, IoSliceMut};
use std::path::Path;

/// Abstract async file operations
#[async_trait]
pub trait AsyncFile: Send + Sync {
    /// Read at offset
    async fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize>;

    /// Write at offset
    async fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<usize>;

    /// Vectored read
    async fn readv_at(&self, bufs: &mut [IoSliceMut<'_>], offset: u64) -> io::Result<usize>;

    /// Vectored write
    async fn writev_at(&self, bufs: &[IoSlice<'_>], offset: u64) -> io::Result<usize>;

    /// Sync data to disk
    async fn sync_data(&self) -> io::Result<()>;

    /// Sync all metadata
    async fn sync_all(&self) -> io::Result<()>;

    /// Get file size
    async fn len(&self) -> io::Result<u64>;

    /// Set file size
    async fn set_len(&self, len: u64) -> io::Result<()>;

    /// Close the file
    async fn close(self) -> io::Result<()>;
}

/// Factory for creating async files
#[async_trait]
pub trait AsyncFileFactory: Send + Sync {
    type File: AsyncFile;

    /// Open a file for reading
    async fn open_read(&self, path: &Path) -> io::Result<Self::File>;

    /// Open a file for writing (create if needed)
    async fn open_write(&self, path: &Path) -> io::Result<Self::File>;

    /// Open a file for read-write
    async fn open_rw(&self, path: &Path) -> io::Result<Self::File>;

    /// Create a new file
    async fn create(&self, path: &Path) -> io::Result<Self::File>;
}
```

### Tokio Standard Implementation

```rust
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncWriteExt, AsyncSeekExt};

/// Standard tokio-based async file
pub struct TokioFile {
    file: File,
}

#[async_trait]
impl AsyncFile for TokioFile {
    async fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let mut file = self.file.try_clone().await?;
        file.seek(std::io::SeekFrom::Start(offset)).await?;
        file.read(buf).await
    }

    async fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<usize> {
        let mut file = self.file.try_clone().await?;
        file.seek(std::io::SeekFrom::Start(offset)).await?;
        file.write(buf).await
    }

    async fn readv_at(&self, bufs: &mut [IoSliceMut<'_>], offset: u64) -> io::Result<usize> {
        // Fall back to sequential reads
        let mut total = 0;
        let mut current_offset = offset;

        for buf in bufs {
            let n = self.read_at(buf, current_offset).await?;
            total += n;
            current_offset += n as u64;
            if n < buf.len() {
                break;
            }
        }

        Ok(total)
    }

    async fn writev_at(&self, bufs: &[IoSlice<'_>], offset: u64) -> io::Result<usize> {
        let mut total = 0;
        let mut current_offset = offset;

        for buf in bufs {
            let n = self.write_at(buf, current_offset).await?;
            total += n;
            current_offset += n as u64;
        }

        Ok(total)
    }

    async fn sync_data(&self) -> io::Result<()> {
        self.file.sync_data().await
    }

    async fn sync_all(&self) -> io::Result<()> {
        self.file.sync_all().await
    }

    async fn len(&self) -> io::Result<u64> {
        Ok(self.file.metadata().await?.len())
    }

    async fn set_len(&self, len: u64) -> io::Result<()> {
        self.file.set_len(len).await
    }

    async fn close(self) -> io::Result<()> {
        drop(self.file);
        Ok(())
    }
}

pub struct TokioFileFactory;

#[async_trait]
impl AsyncFileFactory for TokioFileFactory {
    type File = TokioFile;

    async fn open_read(&self, path: &Path) -> io::Result<Self::File> {
        let file = File::open(path).await?;
        Ok(TokioFile { file })
    }

    async fn open_write(&self, path: &Path) -> io::Result<Self::File> {
        let file = File::create(path).await?;
        Ok(TokioFile { file })
    }

    async fn open_rw(&self, path: &Path) -> io::Result<Self::File> {
        let file = tokio::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(path)
            .await?;
        Ok(TokioFile { file })
    }

    async fn create(&self, path: &Path) -> io::Result<Self::File> {
        let file = File::create(path).await?;
        Ok(TokioFile { file })
    }
}
```

### io_uring Implementation

```rust
#[cfg(all(target_os = "linux", feature = "io_uring"))]
mod uring {
    use tokio_uring::fs::File;
    use std::os::unix::io::AsRawFd;

    /// io_uring-based async file
    pub struct UringFile {
        file: File,
    }

    #[async_trait]
    impl AsyncFile for UringFile {
        async fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
            // io_uring requires owned buffers
            let owned_buf = vec![0u8; buf.len()];
            let (result, owned_buf) = self.file.read_at(owned_buf, offset).await;
            let n = result?;
            buf[..n].copy_from_slice(&owned_buf[..n]);
            Ok(n)
        }

        async fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<usize> {
            let owned_buf = buf.to_vec();
            let (result, _) = self.file.write_at(owned_buf, offset).await;
            result
        }

        async fn readv_at(&self, bufs: &mut [IoSliceMut<'_>], offset: u64) -> io::Result<usize> {
            // io_uring supports vectored I/O natively
            let total_len: usize = bufs.iter().map(|b| b.len()).sum();
            let owned_buf = vec![0u8; total_len];

            let (result, owned_buf) = self.file.read_at(owned_buf, offset).await;
            let n = result?;

            // Copy back to slices
            let mut copied = 0;
            for buf in bufs {
                let to_copy = (n - copied).min(buf.len());
                if to_copy > 0 {
                    buf[..to_copy].copy_from_slice(&owned_buf[copied..copied + to_copy]);
                    copied += to_copy;
                }
            }

            Ok(n)
        }

        async fn writev_at(&self, bufs: &[IoSlice<'_>], offset: u64) -> io::Result<usize> {
            // Combine slices into single buffer
            let total_len: usize = bufs.iter().map(|b| b.len()).sum();
            let mut owned_buf = Vec::with_capacity(total_len);
            for buf in bufs {
                owned_buf.extend_from_slice(buf);
            }

            let (result, _) = self.file.write_at(owned_buf, offset).await;
            result
        }

        async fn sync_data(&self) -> io::Result<()> {
            self.file.sync_data().await
        }

        async fn sync_all(&self) -> io::Result<()> {
            self.file.sync_all().await
        }

        async fn len(&self) -> io::Result<u64> {
            let metadata = self.file.metadata().await?;
            Ok(metadata.len())
        }

        async fn set_len(&self, len: u64) -> io::Result<()> {
            // io_uring doesn't have async ftruncate, use sync
            let fd = self.file.as_raw_fd();
            unsafe {
                if libc::ftruncate(fd, len as libc::off_t) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        }

        async fn close(self) -> io::Result<()> {
            self.file.close().await
        }
    }

    pub struct UringFileFactory;

    #[async_trait]
    impl AsyncFileFactory for UringFileFactory {
        type File = UringFile;

        async fn open_read(&self, path: &Path) -> io::Result<Self::File> {
            let file = File::open(path).await?;
            Ok(UringFile { file })
        }

        async fn open_write(&self, path: &Path) -> io::Result<Self::File> {
            let file = File::create(path).await?;
            Ok(UringFile { file })
        }

        async fn open_rw(&self, path: &Path) -> io::Result<Self::File> {
            let file = tokio_uring::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .open(path)
                .await?;
            Ok(UringFile { file })
        }

        async fn create(&self, path: &Path) -> io::Result<Self::File> {
            let file = File::create(path).await?;
            Ok(UringFile { file })
        }
    }
}
```

### Batched Operations

```rust
#[cfg(all(target_os = "linux", feature = "io_uring"))]
mod batched {
    use tokio_uring::buf::IoBuf;

    /// Batched I/O operations for io_uring
    pub struct BatchedIo {
        ring: tokio_uring::IoUring,
    }

    /// A batch of I/O operations
    pub struct IoBatch {
        operations: Vec<IoOperation>,
    }

    enum IoOperation {
        Read {
            file_fd: i32,
            offset: u64,
            len: usize,
        },
        Write {
            file_fd: i32,
            offset: u64,
            data: Vec<u8>,
        },
        Sync {
            file_fd: i32,
        },
    }

    impl IoBatch {
        pub fn new() -> Self {
            Self { operations: Vec::new() }
        }

        pub fn add_read(&mut self, file_fd: i32, offset: u64, len: usize) {
            self.operations.push(IoOperation::Read { file_fd, offset, len });
        }

        pub fn add_write(&mut self, file_fd: i32, offset: u64, data: Vec<u8>) {
            self.operations.push(IoOperation::Write { file_fd, offset, data });
        }

        pub fn add_sync(&mut self, file_fd: i32) {
            self.operations.push(IoOperation::Sync { file_fd });
        }
    }

    impl BatchedIo {
        pub async fn submit_batch(&self, batch: IoBatch) -> Vec<io::Result<usize>> {
            // Submit all operations at once
            // Wait for completions
            // Return results in order
            todo!("Implement batched submission")
        }
    }
}
```

### Factory Selection

```rust
/// Create the appropriate file factory based on platform and features
pub fn create_file_factory() -> Box<dyn AsyncFileFactory<File = Box<dyn AsyncFile>>> {
    #[cfg(all(target_os = "linux", feature = "io_uring"))]
    {
        if is_io_uring_available() {
            tracing::info!("Using io_uring for async I/O");
            return Box::new(uring::UringFileFactory);
        }
    }

    tracing::info!("Using standard tokio for async I/O");
    Box::new(TokioFileFactory)
}

#[cfg(all(target_os = "linux", feature = "io_uring"))]
fn is_io_uring_available() -> bool {
    use std::os::unix::io::RawFd;

    // Check kernel version >= 5.1
    let uname = nix::sys::utsname::uname();
    if let Ok(release) = uname {
        let version = release.release().to_string_lossy();
        if let Some((major, minor)) = parse_kernel_version(&version) {
            if major > 5 || (major == 5 && minor >= 1) {
                return true;
            }
        }
    }

    false
}

#[cfg(all(target_os = "linux", feature = "io_uring"))]
fn parse_kernel_version(version: &str) -> Option<(u32, u32)> {
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() >= 2 {
        let major = parts[0].parse().ok()?;
        let minor = parts[1].split('-').next()?.parse().ok()?;
        return Some((major, minor));
    }
    None
}
```

### Integration with Storage

```rust
/// Storage engine using async file abstraction
pub struct AsyncStorage {
    file_factory: Box<dyn AsyncFileFactory<File = Box<dyn AsyncFile>>>,
    files: HashMap<PathBuf, Arc<dyn AsyncFile>>,
}

impl AsyncStorage {
    pub fn new() -> Self {
        Self {
            file_factory: create_file_factory(),
            files: HashMap::new(),
        }
    }

    pub async fn read_page(&self, file_path: &Path, page_num: u64) -> io::Result<Page> {
        let file = self.get_or_open(file_path).await?;
        let offset = page_num * PAGE_SIZE as u64;

        let mut buf = vec![0u8; PAGE_SIZE];
        file.read_at(&mut buf, offset).await?;

        Ok(Page::from_bytes(&buf))
    }

    pub async fn write_page(&self, file_path: &Path, page_num: u64, page: &Page) -> io::Result<()> {
        let file = self.get_or_open(file_path).await?;
        let offset = page_num * PAGE_SIZE as u64;

        file.write_at(page.as_bytes(), offset).await?;
        Ok(())
    }
}
```

## Acceptance Criteria
- [ ] `AsyncFile` trait abstracting file operations
- [ ] Standard tokio implementation works on all platforms
- [ ] io_uring implementation for Linux with feature flag
- [ ] Runtime detection of io_uring availability
- [ ] Vectored I/O support
- [ ] Batched operations for io_uring
- [ ] Factory pattern for selecting implementation
- [ ] Integration with storage engine
- [ ] Fallback when io_uring unavailable
- [ ] Benchmarks comparing implementations

## Dependencies
- tokio-uring crate (optional)

## Blocked By
- None

## Notes
- io_uring requires Linux kernel 5.1+
- Feature flag keeps dependency optional
- Owned buffers required for io_uring
- 2-3x performance improvement typical for I/O-bound workloads
