# TICKET-04-011: Flush Process

## Metadata
- **Sprint:** 04
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-04-002, TICKET-04-003, TICKET-04-008, TICKET-03-001 (WAL)
- **Blocks:** None (Sprint 06 Indexing, Sprint 11 Transactions)

## Description

Implement the flush process that converts immutable MemTables to SSTable files on disk. The flush process coordinates with the WAL to ensure durability guarantees are maintained - specifically, WAL segments can only be garbage collected after the corresponding MemTable data has been successfully flushed to SSTable.

The flush process runs as a background task, triggered when MemTables become immutable. It must handle concurrent flushes, maintain ordering, and update metadata atomically.

## Acceptance Criteria

- [ ] Background flush thread/task processes immutable MemTables
- [ ] Flush converts MemTable iterator to SSTable via writer
- [ ] WAL coordination: track which LSNs have been flushed
- [ ] Atomic metadata update after successful flush
- [ ] Concurrent flush limit (default: 1-2 parallel flushes)
- [ ] Flush triggers on: MemTable full, memory pressure, manual request
- [ ] Proper error handling and retry logic
- [ ] Flush progress tracking and metrics

## Technical Details

### File Location
`ecsdb-storage/src/flush/mod.rs`

### Data Structures

```rust
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Condvar};
use std::thread::{self, JoinHandle};
use std::collections::VecDeque;

use crate::memtable::{MemTable, MemTableManager, MemTableEntry};
use crate::sstable::writer::{SSTableWriter, SSTableWriterConfig, SSTableWriteStats};
use crate::wal::Lsn;

/// Configuration for the flush process
#[derive(Debug, Clone)]
pub struct FlushConfig {
    /// Directory for SSTable files
    pub sstable_dir: PathBuf,
    /// Maximum concurrent flush operations
    pub max_concurrent_flushes: usize,
    /// Target SSTable level for flushed files
    pub target_level: u32,
    /// Whether to sync files after flush
    pub sync_on_flush: bool,
}

impl Default for FlushConfig {
    fn default() -> Self {
        Self {
            sstable_dir: PathBuf::from("data/sstables"),
            max_concurrent_flushes: 2,
            target_level: 0,
            sync_on_flush: true,
        }
    }
}

/// A pending flush request
#[derive(Debug)]
pub struct FlushRequest {
    /// Unique ID for this flush
    pub id: u64,
    /// The MemTable to flush
    pub memtable: Arc<dyn MemTable + Send + Sync>,
    /// Minimum LSN in the MemTable
    pub min_lsn: Option<Lsn>,
    /// Maximum LSN in the MemTable
    pub max_lsn: Option<Lsn>,
    /// When the request was created
    pub created_at: std::time::Instant,
}

/// Result of a completed flush
#[derive(Debug, Clone)]
pub struct FlushResult {
    /// Request ID
    pub request_id: u64,
    /// Path to the new SSTable
    pub sstable_path: PathBuf,
    /// Statistics from the flush
    pub stats: SSTableWriteStats,
    /// Maximum LSN that was flushed
    pub flushed_lsn: Option<Lsn>,
    /// Duration of the flush
    pub duration: std::time::Duration,
}

/// Current state of the flush process
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlushState {
    /// Ready to accept flush requests
    Idle,
    /// Currently processing flush requests
    Flushing,
    /// Shutting down
    ShuttingDown,
    /// Stopped
    Stopped,
}

/// Metrics for flush monitoring
#[derive(Debug, Default)]
pub struct FlushMetrics {
    /// Total number of flushes completed
    pub flushes_completed: AtomicU64,
    /// Total bytes flushed
    pub bytes_flushed: AtomicU64,
    /// Total entries flushed
    pub entries_flushed: AtomicU64,
    /// Current pending flush count
    pub pending_flushes: AtomicU64,
    /// Last flush duration (nanos)
    pub last_flush_duration_nanos: AtomicU64,
    /// Last flushed LSN
    pub last_flushed_lsn: AtomicU64,
}
```

### Flush Scheduler

```rust
/// Manages and schedules flush operations
pub struct FlushScheduler {
    /// Configuration
    config: FlushConfig,
    /// Pending flush requests
    pending: Mutex<VecDeque<FlushRequest>>,
    /// Condition variable for signaling new requests
    pending_cv: Condvar,
    /// Next request ID
    next_id: AtomicU64,
    /// Current state
    state: Mutex<FlushState>,
    /// Metrics
    metrics: Arc<FlushMetrics>,
    /// Shutdown flag
    shutdown: AtomicBool,
    /// Callback for flush completion
    on_complete: Mutex<Option<Box<dyn Fn(FlushResult) + Send + Sync>>>,
}

impl FlushScheduler {
    /// Create a new flush scheduler
    pub fn new(config: FlushConfig) -> Self {
        Self {
            config,
            pending: Mutex::new(VecDeque::new()),
            pending_cv: Condvar::new(),
            next_id: AtomicU64::new(1),
            state: Mutex::new(FlushState::Idle),
            metrics: Arc::new(FlushMetrics::default()),
            shutdown: AtomicBool::new(false),
            on_complete: Mutex::new(None),
        }
    }

    /// Submit a MemTable for flushing
    pub fn submit<M: MemTable + Send + Sync + 'static>(
        &self,
        memtable: Arc<M>,
    ) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);

        let min_lsn = memtable.min_sequence().map(Lsn);
        let max_lsn = memtable.max_sequence().map(Lsn);

        let request = FlushRequest {
            id,
            memtable: memtable as Arc<dyn MemTable + Send + Sync>,
            min_lsn,
            max_lsn,
            created_at: std::time::Instant::now(),
        };

        {
            let mut pending = self.pending.lock().unwrap();
            pending.push_back(request);
            self.metrics.pending_flushes.fetch_add(1, Ordering::Relaxed);
        }

        self.pending_cv.notify_one();
        id
    }

    /// Wait for and get the next flush request
    fn wait_for_request(&self) -> Option<FlushRequest> {
        let mut pending = self.pending.lock().unwrap();

        loop {
            if self.shutdown.load(Ordering::Acquire) {
                return None;
            }

            if let Some(request) = pending.pop_front() {
                return Some(request);
            }

            pending = self.pending_cv
                .wait_timeout(pending, std::time::Duration::from_secs(1))
                .unwrap()
                .0;
        }
    }

    /// Set callback for flush completion
    pub fn on_flush_complete<F>(&self, callback: F)
    where
        F: Fn(FlushResult) + Send + Sync + 'static,
    {
        let mut on_complete = self.on_complete.lock().unwrap();
        *on_complete = Some(Box::new(callback));
    }

    /// Get current metrics
    pub fn metrics(&self) -> Arc<FlushMetrics> {
        Arc::clone(&self.metrics)
    }

    /// Get pending request count
    pub fn pending_count(&self) -> usize {
        self.pending.lock().unwrap().len()
    }

    /// Signal shutdown
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        self.pending_cv.notify_all();
    }

    /// Check if shutdown was requested
    pub fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }
}
```

### Flush Worker

```rust
/// Worker that executes flush operations
pub struct FlushWorker {
    /// Scheduler to get requests from
    scheduler: Arc<FlushScheduler>,
    /// Worker ID
    id: usize,
}

impl FlushWorker {
    /// Create a new flush worker
    pub fn new(scheduler: Arc<FlushScheduler>, id: usize) -> Self {
        Self { scheduler, id }
    }

    /// Run the flush worker (blocking)
    pub fn run(&self) {
        loop {
            let request = match self.scheduler.wait_for_request() {
                Some(r) => r,
                None => {
                    // Shutdown signaled
                    break;
                }
            };

            // Execute the flush
            let result = self.execute_flush(request);

            match result {
                Ok(flush_result) => {
                    // Update metrics
                    self.scheduler.metrics.flushes_completed.fetch_add(1, Ordering::Relaxed);
                    self.scheduler.metrics.bytes_flushed.fetch_add(
                        flush_result.stats.compressed_size,
                        Ordering::Relaxed
                    );
                    self.scheduler.metrics.entries_flushed.fetch_add(
                        flush_result.stats.key_count,
                        Ordering::Relaxed
                    );
                    self.scheduler.metrics.last_flush_duration_nanos.store(
                        flush_result.duration.as_nanos() as u64,
                        Ordering::Relaxed
                    );
                    if let Some(lsn) = flush_result.flushed_lsn {
                        self.scheduler.metrics.last_flushed_lsn.store(
                            lsn.0,
                            Ordering::Relaxed
                        );
                    }

                    // Call completion callback
                    if let Some(ref callback) = *self.scheduler.on_complete.lock().unwrap() {
                        callback(flush_result);
                    }
                }
                Err(e) => {
                    eprintln!("Flush worker {}: flush failed: {}", self.id, e);
                    // In production, implement retry logic
                }
            }

            self.scheduler.metrics.pending_flushes.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// Execute a single flush operation
    fn execute_flush(&self, request: FlushRequest) -> Result<FlushResult, FlushError> {
        let start = std::time::Instant::now();

        // Generate SSTable filename
        let filename = format!(
            "L{:02}_{:016x}_{:016x}.sst",
            self.scheduler.config.target_level,
            request.id,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_micros()
        );
        let sstable_path = self.scheduler.config.sstable_dir.join(&filename);

        // Ensure directory exists
        std::fs::create_dir_all(&self.scheduler.config.sstable_dir)?;

        // Create SSTable writer
        let writer_config = SSTableWriterConfig::for_level(self.scheduler.config.target_level);
        let mut writer = SSTableWriter::new(&sstable_path, writer_config)?;

        // Iterate over MemTable and write to SSTable
        for item in request.memtable.scan(..) {
            match item.entry {
                MemTableEntry::Value(value) => {
                    writer.add(&item.key, &value)?;
                }
                MemTableEntry::Tombstone => {
                    writer.add_tombstone(&item.key)?;
                }
            }
        }

        let stats = writer.stats().clone();
        writer.finish()?;

        // Sync if configured
        if self.scheduler.config.sync_on_flush {
            let file = std::fs::File::open(&sstable_path)?;
            file.sync_all()?;
        }

        let duration = start.elapsed();

        Ok(FlushResult {
            request_id: request.id,
            sstable_path,
            stats,
            flushed_lsn: request.max_lsn,
            duration,
        })
    }
}

/// Errors during flush operations
#[derive(Debug, thiserror::Error)]
pub enum FlushError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("SSTable write error: {0}")]
    SSTableWrite(#[from] crate::sstable::writer::SSTableWriteError),

    #[error("Flush cancelled")]
    Cancelled,
}
```

### Flush Manager

```rust
/// High-level manager that coordinates flush scheduling and WAL
pub struct FlushManager {
    /// Flush scheduler
    scheduler: Arc<FlushScheduler>,
    /// Worker threads
    workers: Vec<JoinHandle<()>>,
    /// Last flushed LSN (for WAL coordination)
    last_flushed_lsn: AtomicU64,
}

impl FlushManager {
    /// Create and start the flush manager
    pub fn start(config: FlushConfig) -> Self {
        let worker_count = config.max_concurrent_flushes;
        let scheduler = Arc::new(FlushScheduler::new(config));

        let mut workers = Vec::with_capacity(worker_count);
        for i in 0..worker_count {
            let worker_scheduler = Arc::clone(&scheduler);
            let handle = thread::Builder::new()
                .name(format!("flush-worker-{}", i))
                .spawn(move || {
                    let worker = FlushWorker::new(worker_scheduler, i);
                    worker.run();
                })
                .expect("Failed to spawn flush worker");
            workers.push(handle);
        }

        Self {
            scheduler,
            workers,
            last_flushed_lsn: AtomicU64::new(0),
        }
    }

    /// Submit a MemTable for flushing
    pub fn flush<M: MemTable + Send + Sync + 'static>(&self, memtable: Arc<M>) -> u64 {
        self.scheduler.submit(memtable)
    }

    /// Get the last flushed LSN (safe point for WAL truncation)
    pub fn last_flushed_lsn(&self) -> Lsn {
        Lsn(self.last_flushed_lsn.load(Ordering::Acquire))
    }

    /// Update the last flushed LSN
    pub fn update_flushed_lsn(&self, lsn: Lsn) {
        loop {
            let current = self.last_flushed_lsn.load(Ordering::Acquire);
            if lsn.0 <= current {
                break;
            }
            if self.last_flushed_lsn.compare_exchange(
                current,
                lsn.0,
                Ordering::AcqRel,
                Ordering::Acquire,
            ).is_ok() {
                break;
            }
        }
    }

    /// Set callback for flush completion (for WAL coordination)
    pub fn on_flush_complete<F>(&self, callback: F)
    where
        F: Fn(FlushResult) + Send + Sync + 'static,
    {
        self.scheduler.on_flush_complete(callback);
    }

    /// Get metrics
    pub fn metrics(&self) -> Arc<FlushMetrics> {
        self.scheduler.metrics()
    }

    /// Get pending flush count
    pub fn pending_count(&self) -> usize {
        self.scheduler.pending_count()
    }

    /// Shutdown the flush manager
    pub fn shutdown(self) {
        self.scheduler.shutdown();

        for worker in self.workers {
            let _ = worker.join();
        }
    }

    /// Wait for all pending flushes to complete
    pub fn wait_for_pending(&self) {
        while self.pending_count() > 0 {
            thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

impl Drop for FlushManager {
    fn drop(&mut self) {
        self.scheduler.shutdown();
    }
}
```

### Implementation Notes

- Worker threads process flush requests from a shared queue
- LSN tracking enables WAL garbage collection safety
- Atomic rename ensures SSTable files are never partially written
- Sync-on-flush provides durability at the cost of latency
- Concurrent flushes improve throughput but increase disk contention

## Files to Create/Modify

| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/flush/mod.rs` | Create | Flush module with scheduler and workers |
| `ecsdb-storage/src/flush/scheduler.rs` | Create | Flush request scheduling |
| `ecsdb-storage/src/flush/worker.rs` | Create | Flush worker implementation |
| `ecsdb-storage/src/lib.rs` | Modify | Add flush module |

## Testing Requirements

- [ ] Unit tests for flush scheduler
- [ ] Unit tests for single flush operation
- [ ] Integration test: MemTable to SSTable roundtrip
- [ ] Concurrent flush tests
- [ ] Shutdown handling tests
- [ ] Error recovery tests

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::memtable::skiplist::SkipListMemTable;
    use tempfile::tempdir;

    #[test]
    fn test_flush_basic() {
        let dir = tempdir().unwrap();
        let config = FlushConfig {
            sstable_dir: dir.path().to_path_buf(),
            max_concurrent_flushes: 1,
            ..Default::default()
        };

        let manager = FlushManager::start(config);

        // Create and populate a MemTable
        let memtable = Arc::new(SkipListMemTable::new());
        for i in 0..100 {
            memtable.insert(
                format!("key{:04}", i).into_bytes(),
                format!("value{}", i).into_bytes(),
                i as u64,
            );
        }

        // Submit for flush
        let id = manager.flush(memtable);
        assert!(id > 0);

        // Wait for completion
        manager.wait_for_pending();

        // Check metrics
        let metrics = manager.metrics();
        assert_eq!(metrics.flushes_completed.load(Ordering::Relaxed), 1);
        assert_eq!(metrics.entries_flushed.load(Ordering::Relaxed), 100);

        // Check SSTable was created
        let files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(files.len(), 1);

        manager.shutdown();
    }

    #[test]
    fn test_flush_with_callback() {
        use std::sync::atomic::AtomicBool;

        let dir = tempdir().unwrap();
        let config = FlushConfig {
            sstable_dir: dir.path().to_path_buf(),
            max_concurrent_flushes: 1,
            ..Default::default()
        };

        let manager = FlushManager::start(config);

        let callback_called = Arc::new(AtomicBool::new(false));
        let callback_flag = Arc::clone(&callback_called);

        manager.on_flush_complete(move |result| {
            assert!(result.sstable_path.exists());
            callback_flag.store(true, Ordering::SeqCst);
        });

        let memtable = Arc::new(SkipListMemTable::new());
        memtable.insert(b"key".to_vec(), b"value".to_vec(), 1);

        manager.flush(memtable);
        manager.wait_for_pending();

        assert!(callback_called.load(Ordering::SeqCst));

        manager.shutdown();
    }

    #[test]
    fn test_concurrent_flushes() {
        let dir = tempdir().unwrap();
        let config = FlushConfig {
            sstable_dir: dir.path().to_path_buf(),
            max_concurrent_flushes: 4,
            ..Default::default()
        };

        let manager = FlushManager::start(config);

        // Submit multiple flushes
        for i in 0..10 {
            let memtable = Arc::new(SkipListMemTable::new());
            for j in 0..100 {
                memtable.insert(
                    format!("mt{}key{:04}", i, j).into_bytes(),
                    b"value".to_vec(),
                    (i * 100 + j) as u64,
                );
            }
            manager.flush(memtable);
        }

        manager.wait_for_pending();

        let metrics = manager.metrics();
        assert_eq!(metrics.flushes_completed.load(Ordering::Relaxed), 10);

        manager.shutdown();
    }

    #[test]
    fn test_lsn_tracking() {
        let dir = tempdir().unwrap();
        let config = FlushConfig {
            sstable_dir: dir.path().to_path_buf(),
            ..Default::default()
        };

        let manager = FlushManager::start(config);

        let flushed_lsn = Arc::new(AtomicU64::new(0));
        let lsn_tracker = Arc::clone(&flushed_lsn);

        manager.on_flush_complete(move |result| {
            if let Some(lsn) = result.flushed_lsn {
                lsn_tracker.store(lsn.0, Ordering::SeqCst);
            }
        });

        let memtable = Arc::new(SkipListMemTable::new());
        memtable.insert(b"key".to_vec(), b"value".to_vec(), 42);

        manager.flush(memtable);
        manager.wait_for_pending();

        // The max sequence in the MemTable should be tracked
        assert_eq!(flushed_lsn.load(Ordering::SeqCst), 42);

        manager.shutdown();
    }

    #[test]
    fn test_graceful_shutdown() {
        let dir = tempdir().unwrap();
        let config = FlushConfig {
            sstable_dir: dir.path().to_path_buf(),
            max_concurrent_flushes: 2,
            ..Default::default()
        };

        let manager = FlushManager::start(config);

        // Submit a flush and immediately shutdown
        let memtable = Arc::new(SkipListMemTable::new());
        memtable.insert(b"key".to_vec(), b"value".to_vec(), 1);
        manager.flush(memtable);

        // Shutdown should wait for in-progress flushes
        manager.shutdown();

        // No panic, clean shutdown
    }
}
```

## Definition of Done

- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Background flush working correctly
- [ ] WAL coordination verified
- [ ] Metrics accurate
- [ ] Documentation complete
- [ ] Code reviewed and approved
