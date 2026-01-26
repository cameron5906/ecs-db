# TICKET-02-011: Storage Engine Facade

## Metadata
- **Sprint:** 02
- **Priority:** P1
- **Complexity:** L
- **Depends On:** TICKET-02-005 (Component Storage Trait), TICKET-02-009 (Storage Engine Trait)
- **Blocks:** Sprint 07 (Schema Registry), Sprint 10 (Query Executor)

## Description

Create a unified storage engine facade that composes all storage subsystems (MemTable, SSTable, Buffer Pool, WAL, Indexes) into a single coherent interface. This facade is the primary entry point for all data operations and hides the complexity of the underlying storage architecture.

The facade manages:
1. Startup and shutdown sequence
2. Configuration management
3. Component lifecycle
4. Coordinated operations (e.g., flush, checkpoint)
5. Error handling and recovery

## Acceptance Criteria

- [ ] Single entry point for all storage operations
- [ ] Correct startup/shutdown sequence
- [ ] Configuration via builder pattern
- [ ] Thread-safe operations
- [ ] Graceful error handling
- [ ] Recovery from crashes

## Technical Details

### File Location
`ecsdb-storage/src/engine/mod.rs`

### Engine Facade

```rust
use std::path::{Path, PathBuf};
use std::sync::Arc;
use parking_lot::{RwLock, Mutex};

use crate::wal::{WalManager, WalConfig};
use crate::memtable::{MemTable, MemTableManager};
use crate::lsm::levels::{LevelManager, LevelConfig};
use crate::lsm::manifest::Manifest;
use crate::buffer::{BufferPoolManager, BufferPoolConfig};
use crate::disk::DiskManager;
use crate::index::IndexManager;
use crate::integration::{WalBufferCoordinator, CheckpointScheduler};

/// Storage engine configuration
#[derive(Debug, Clone)]
pub struct StorageEngineConfig {
    /// Data directory
    pub data_dir: PathBuf,
    /// WAL configuration
    pub wal: WalConfig,
    /// Buffer pool configuration
    pub buffer_pool: BufferPoolConfig,
    /// LSM level configuration
    pub levels: LevelConfig,
    /// MemTable size threshold (bytes)
    pub memtable_size: usize,
    /// Maximum number of immutable memtables before stalling
    pub max_immutable_memtables: usize,
    /// Checkpoint interval (WAL bytes)
    pub checkpoint_interval: u64,
    /// Enable fsync on every write (durability vs performance)
    pub sync_writes: bool,
}

impl Default for StorageEngineConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("./data"),
            wal: WalConfig::default(),
            buffer_pool: BufferPoolConfig::default(),
            levels: LevelConfig::default(),
            memtable_size: 64 * 1024 * 1024, // 64 MB
            max_immutable_memtables: 4,
            checkpoint_interval: 64 * 1024 * 1024, // 64 MB
            sync_writes: true,
        }
    }
}

impl StorageEngineConfig {
    pub fn builder() -> StorageEngineConfigBuilder {
        StorageEngineConfigBuilder::default()
    }
}

/// Builder for storage engine configuration
#[derive(Default)]
pub struct StorageEngineConfigBuilder {
    config: StorageEngineConfig,
}

impl StorageEngineConfigBuilder {
    pub fn data_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.data_dir = path.into();
        self
    }

    pub fn buffer_pool_size_mb(mut self, mb: usize) -> Self {
        self.config.buffer_pool = BufferPoolConfig::with_size_mb(mb);
        self
    }

    pub fn memtable_size_mb(mut self, mb: usize) -> Self {
        self.config.memtable_size = mb * 1024 * 1024;
        self
    }

    pub fn sync_writes(mut self, enabled: bool) -> Self {
        self.config.sync_writes = enabled;
        self
    }

    pub fn build(self) -> StorageEngineConfig {
        self.config
    }
}

/// The main storage engine facade
pub struct StorageEngine {
    config: StorageEngineConfig,

    // Core components
    wal: Arc<WalManager>,
    disk_manager: Arc<DiskManager>,
    buffer_pool: Arc<BufferPoolManager>,

    // LSM components
    memtable_manager: Arc<RwLock<MemTableManager>>,
    level_manager: Arc<LevelManager>,
    manifest: Arc<Mutex<Manifest>>,

    // Index components
    index_manager: Arc<RwLock<IndexManager>>,

    // Coordination
    wal_buffer_coordinator: Arc<WalBufferCoordinator>,
    checkpoint_scheduler: Arc<CheckpointScheduler>,

    // Sequence number generator
    sequence: Arc<SequenceGenerator>,

    // State
    is_open: RwLock<bool>,
}

impl StorageEngine {
    /// Create a new storage engine (does not open)
    pub fn new(config: StorageEngineConfig) -> Result<Self, StorageEngineError> {
        // Create data directories
        std::fs::create_dir_all(&config.data_dir)?;
        std::fs::create_dir_all(config.data_dir.join("wal"))?;
        std::fs::create_dir_all(config.data_dir.join("sst"))?;
        std::fs::create_dir_all(config.data_dir.join("index"))?;

        // Initialize components
        let wal = Arc::new(WalManager::new(
            config.data_dir.join("wal"),
            config.wal.clone(),
        )?);

        let disk_manager = Arc::new(DiskManager::new(
            config.data_dir.join("sst"),
        )?);

        let buffer_pool = Arc::new(BufferPoolManager::new(
            config.buffer_pool.clone(),
            Arc::clone(&disk_manager),
        ));

        let memtable_manager = Arc::new(RwLock::new(MemTableManager::new(
            config.memtable_size,
            config.max_immutable_memtables,
        )));

        let manifest = Manifest::create(
            &config.data_dir,
            &config.levels,
        )?;
        let manifest = Arc::new(Mutex::new(manifest));

        let level_manager = Arc::new(LevelManager::new(
            config.levels.clone(),
            config.data_dir.clone(),
        ));

        let index_manager = Arc::new(RwLock::new(IndexManager::new(
            config.data_dir.join("index"),
        )?));

        let wal_buffer_coordinator = Arc::new(WalBufferCoordinator::new(
            Arc::clone(&wal),
            Arc::clone(&buffer_pool),
        ));

        let checkpoint_scheduler = Arc::new(CheckpointScheduler::new(
            Default::default(),
            Arc::clone(&wal_buffer_coordinator),
        ));

        let sequence = Arc::new(SequenceGenerator::new(1));

        Ok(Self {
            config,
            wal,
            disk_manager,
            buffer_pool,
            memtable_manager,
            level_manager,
            manifest,
            index_manager,
            wal_buffer_coordinator,
            checkpoint_scheduler,
            sequence,
            is_open: RwLock::new(false),
        })
    }

    /// Open an existing storage engine or create a new one
    pub fn open(config: StorageEngineConfig) -> Result<Self, StorageEngineError> {
        let manifest_path = config.data_dir.join("MANIFEST");

        if manifest_path.exists() {
            // Open existing
            Self::open_existing(config)
        } else {
            // Create new
            let engine = Self::new(config)?;
            *engine.is_open.write() = true;
            Ok(engine)
        }
    }

    /// Open an existing storage engine with recovery
    fn open_existing(config: StorageEngineConfig) -> Result<Self, StorageEngineError> {
        // Open manifest to get LSM state
        let (manifest, version, next_file_id) = Manifest::open(&config.data_dir)?;
        let manifest = Arc::new(Mutex::new(manifest));

        // Open WAL for recovery
        let wal = Arc::new(WalManager::open(
            config.data_dir.join("wal"),
            config.wal.clone(),
        )?);

        // Get recovery LSN from WAL
        let recovery_lsn = wal.recovery_lsn();

        // Initialize other components
        let disk_manager = Arc::new(DiskManager::new(
            config.data_dir.join("sst"),
        )?);

        let buffer_pool = Arc::new(BufferPoolManager::new(
            config.buffer_pool.clone(),
            Arc::clone(&disk_manager),
        ));

        let level_manager = Arc::new(LevelManager::from_version(
            config.levels.clone(),
            version,
            next_file_id,
        ));

        let memtable_manager = Arc::new(RwLock::new(MemTableManager::new(
            config.memtable_size,
            config.max_immutable_memtables,
        )));

        let index_manager = Arc::new(RwLock::new(IndexManager::new(
            config.data_dir.join("index"),
        )?));
        index_manager.write().open()?;

        let wal_buffer_coordinator = Arc::new(WalBufferCoordinator::new(
            Arc::clone(&wal),
            Arc::clone(&buffer_pool),
        ));

        let checkpoint_scheduler = Arc::new(CheckpointScheduler::new(
            Default::default(),
            Arc::clone(&wal_buffer_coordinator),
        ));

        // Perform recovery
        let sequence = Self::recover(
            &wal,
            &memtable_manager,
            &index_manager,
            recovery_lsn,
        )?;

        let engine = Self {
            config,
            wal,
            disk_manager,
            buffer_pool,
            memtable_manager,
            level_manager,
            manifest,
            index_manager,
            wal_buffer_coordinator,
            checkpoint_scheduler,
            sequence: Arc::new(sequence),
            is_open: RwLock::new(true),
        };

        Ok(engine)
    }

    /// Perform recovery from WAL
    fn recover(
        wal: &WalManager,
        memtable_manager: &Arc<RwLock<MemTableManager>>,
        index_manager: &Arc<RwLock<IndexManager>>,
        recovery_lsn: u64,
    ) -> Result<SequenceGenerator, StorageEngineError> {
        let mut max_sequence = 0u64;

        // Replay WAL records
        for record in wal.iter_from(recovery_lsn) {
            // Parse and apply record
            // This would dispatch to appropriate handler
            if record.sequence > max_sequence {
                max_sequence = record.sequence;
            }
        }

        Ok(SequenceGenerator::new(max_sequence + 1))
    }

    /// Close the storage engine gracefully
    pub fn close(&self) -> Result<(), StorageEngineError> {
        if !*self.is_open.read() {
            return Ok(());
        }

        // Stop checkpoint scheduler
        // (would signal background thread to stop)

        // Flush all data
        self.flush()?;

        // Close WAL
        self.wal.close()?;

        // Close index manager
        self.index_manager.write().close()?;

        // Mark as closed
        *self.is_open.write() = false;

        Ok(())
    }

    /// Flush all in-memory data to disk
    pub fn flush(&self) -> Result<(), StorageEngineError> {
        // Flush memtables to SSTables
        self.flush_memtables()?;

        // Flush buffer pool
        self.buffer_pool.flush_all()?;

        // Flush indexes
        self.index_manager.write().flush()?;

        // Sync WAL
        self.wal.sync()?;

        Ok(())
    }

    fn flush_memtables(&self) -> Result<(), StorageEngineError> {
        let mut manager = self.memtable_manager.write();

        while let Some(immutable) = manager.take_immutable() {
            // Flush to SSTable
            let sst_meta = self.flush_memtable_to_sstable(&immutable)?;

            // Update manifest
            self.manifest.lock().log_edit(&VersionEdit::AddFile(sst_meta))?;
        }

        Ok(())
    }

    fn flush_memtable_to_sstable(&self, memtable: &MemTable) -> Result<SSTableMeta, StorageEngineError> {
        // Implementation would write SSTable file
        unimplemented!()
    }

    // --- Public API ---

    /// Put a key-value pair
    pub fn put(&self, key: &[u8], value: &[u8]) -> Result<(), StorageEngineError> {
        self.check_open()?;

        let sequence = self.sequence.next();

        // Log to WAL first
        self.wal.append_put(key, value, sequence)?;

        // Write to memtable
        {
            let manager = self.memtable_manager.read();
            manager.active().put(key, value, sequence);
        }

        // Check if memtable needs rotation
        self.maybe_rotate_memtable()?;

        // Maybe checkpoint
        self.checkpoint_scheduler.maybe_checkpoint()?;

        Ok(())
    }

    /// Get a value by key
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, StorageEngineError> {
        self.check_open()?;

        let read_sequence = self.sequence.current();

        // Build iterator for point lookup
        let builder = LsmIteratorBuilder::new(
            Arc::clone(&self.level_manager),
            read_sequence,
        );

        let builder = {
            let manager = self.memtable_manager.read();
            builder
                .with_active_memtable(manager.active())
                .with_immutable_memtables(manager.immutables().to_vec())
        };

        Ok(builder.build_point_lookup(key))
    }

    /// Delete a key
    pub fn delete(&self, key: &[u8]) -> Result<(), StorageEngineError> {
        self.check_open()?;

        let sequence = self.sequence.next();

        // Log tombstone to WAL
        self.wal.append_delete(key, sequence)?;

        // Write tombstone to memtable
        {
            let manager = self.memtable_manager.read();
            manager.active().delete(key, sequence);
        }

        // Check if memtable needs rotation
        self.maybe_rotate_memtable()?;

        Ok(())
    }

    /// Scan a range of keys
    pub fn scan(&self, start: &[u8], end: &[u8]) -> Result<Box<dyn Iterator<Item = (Vec<u8>, Vec<u8>)>>, StorageEngineError> {
        self.check_open()?;

        let read_sequence = self.sequence.current();

        let builder = LsmIteratorBuilder::new(
            Arc::clone(&self.level_manager),
            read_sequence,
        );

        let builder = {
            let manager = self.memtable_manager.read();
            builder
                .with_active_memtable(manager.active())
                .with_immutable_memtables(manager.immutables().to_vec())
        };

        let mut iter = builder.build_range_scan();
        iter.seek(start);

        // Wrap with range bound check
        let end = end.to_vec();
        let range_iter = std::iter::from_fn(move || {
            if let Some((k, v)) = iter.next() {
                if k.as_slice() < end.as_slice() {
                    return Some((k, v));
                }
            }
            None
        });

        Ok(Box::new(range_iter.fuse()))
    }

    /// Force a checkpoint
    pub fn checkpoint(&self) -> Result<(), StorageEngineError> {
        self.check_open()?;
        self.wal_buffer_coordinator.checkpoint()?;
        Ok(())
    }

    /// Get engine statistics
    pub fn stats(&self) -> StorageEngineStats {
        StorageEngineStats {
            memtable_size: self.memtable_manager.read().active_size(),
            immutable_count: self.memtable_manager.read().immutable_count(),
            buffer_pool_stats: self.buffer_pool.stats(),
            level_stats: self.level_manager.stats(),
            wal_size: self.wal.current_size(),
        }
    }

    fn check_open(&self) -> Result<(), StorageEngineError> {
        if *self.is_open.read() {
            Ok(())
        } else {
            Err(StorageEngineError::NotOpen)
        }
    }

    fn maybe_rotate_memtable(&self) -> Result<(), StorageEngineError> {
        let should_rotate = {
            let manager = self.memtable_manager.read();
            manager.should_rotate()
        };

        if should_rotate {
            let mut manager = self.memtable_manager.write();
            manager.rotate()?;
        }

        Ok(())
    }
}

impl Drop for StorageEngine {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// Sequence number generator
pub struct SequenceGenerator {
    current: std::sync::atomic::AtomicU64,
}

impl SequenceGenerator {
    pub fn new(start: u64) -> Self {
        Self {
            current: std::sync::atomic::AtomicU64::new(start),
        }
    }

    pub fn next(&self) -> u64 {
        self.current.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    }

    pub fn current(&self) -> u64 {
        self.current.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Storage engine statistics
#[derive(Debug, Clone)]
pub struct StorageEngineStats {
    pub memtable_size: usize,
    pub immutable_count: usize,
    pub buffer_pool_stats: BufferPoolSnapshot,
    pub level_stats: LevelStats,
    pub wal_size: u64,
}

/// Storage engine errors
#[derive(Debug, thiserror::Error)]
pub enum StorageEngineError {
    #[error("Storage engine not open")]
    NotOpen,

    #[error("I/O error: {0}")]
    IoError(#[from] std::io::Error),

    #[error("WAL error: {0}")]
    WalError(String),

    #[error("Manifest error: {0}")]
    ManifestError(String),

    #[error("Buffer pool error: {0}")]
    BufferPoolError(String),

    #[error("Index error: {0}")]
    IndexError(String),

    #[error("Recovery failed: {0}")]
    RecoveryFailed(String),
}
```

## Files to Create/Modify

| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/engine/mod.rs` | Create | Storage engine facade |
| `ecsdb-storage/src/engine/config.rs` | Create | Configuration types |
| `ecsdb-storage/src/engine/stats.rs` | Create | Statistics types |
| `ecsdb-storage/src/lib.rs` | Modify | Export engine module |

## Testing Requirements

- [ ] Unit tests for configuration builder
- [ ] Unit tests for engine creation
- [ ] Unit tests for put/get/delete operations
- [ ] Integration test for crash recovery
- [ ] Integration test for checkpoint
- [ ] Benchmark basic operations

## Definition of Done

- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Clean startup/shutdown sequence
- [ ] Recovery works correctly
- [ ] Documentation complete
- [ ] Code reviewed and approved
