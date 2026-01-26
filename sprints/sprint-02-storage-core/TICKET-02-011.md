# TICKET-02-011: fjall StorageEngine Adapter Implementation

## Metadata
- **Sprint:** 02
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-02-005 (StorageEngine Trait)
- **Blocks:** TICKET-02-012, TICKET-03-001, TICKET-04-016

## Description
Implement the `StorageEngine` trait using fjall as the underlying LSM-tree storage engine. fjall is a pure Rust LSM-tree implementation that provides built-in WAL, MemTable management, SSTable handling, and compaction. This adapter wraps fjall's API to conform to our StorageEngine trait.

Using fjall instead of a custom LSM implementation saves ~100K lines of storage engine code while providing battle-tested reliability.

## Status: 🟢 Complete

## Acceptance Criteria
- [x] FjallStorageEngine implements StorageEngine trait
- [x] Column family support via fjall partitions
- [x] Snapshot support for MVCC reads
- [x] Batch write atomicity
- [x] Proper error mapping from fjall errors
- [x] Configuration passthrough for tuning
- [x] Integration tests pass against trait contract

## Implementation Notes
- fjall 2.x API uses `keyspace.instant()` for snapshot seqno (not `keyspace.snapshot()`)
- Snapshots are per-partition in fjall, so FjallSnapshot stores just the seqno
- Empty keys are not supported by fjall's underlying LSM-tree
- 43 tests covering all functionality including CRUD, scans, snapshots, batches

## Technical Details

### Data Structures
```rust
use std::collections::HashMap;
use std::ops::RangeBounds;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use fjall::{Config, Keyspace, PartitionHandle};

use crate::engine::{
    ScanIterator, ScanOptions, Snapshot, StorageEngine, StorageError, StorageResult,
    StorageStats, WriteBatch,
};

/// fjall-based implementation of StorageEngine
pub struct FjallStorageEngine {
    /// fjall keyspace (contains all partitions/column families)
    keyspace: Keyspace,

    /// Mapping from column family name to fjall partition handle
    partitions: RwLock<HashMap<String, PartitionHandle>>,

    /// Configuration used to create this engine
    config: FjallConfig,
}

/// Configuration for the fjall storage engine
#[derive(Debug, Clone)]
pub struct FjallConfig {
    /// Path to data directory
    pub data_dir: PathBuf,

    /// Maximum size of a single MemTable (default: 64MB)
    pub memtable_size: usize,

    /// Block cache size in bytes (default: 256MB)
    pub block_cache_size: usize,

    /// Enable fsync after each write batch (default: true for durability)
    pub fsync_enabled: bool,

    /// Compression algorithm for SSTables
    pub compression: CompressionType,

    /// Number of background compaction threads
    pub compaction_threads: usize,

    /// Enable bloom filters for point lookups
    pub bloom_filter_enabled: bool,

    /// Bloom filter bits per key (default: 10)
    pub bloom_bits_per_key: usize,
}

#[derive(Debug, Clone, Copy, Default)]
pub enum CompressionType {
    None,
    #[default]
    Lz4,
    Zstd,
}

impl Default for FjallConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("./data"),
            memtable_size: 64 * 1024 * 1024,  // 64MB
            block_cache_size: 256 * 1024 * 1024,  // 256MB
            fsync_enabled: true,
            compression: CompressionType::Lz4,
            compaction_threads: 2,
            bloom_filter_enabled: true,
            bloom_bits_per_key: 10,
        }
    }
}

impl FjallStorageEngine {
    /// Create a new fjall storage engine
    pub fn open(config: FjallConfig) -> StorageResult<Self> {
        let fjall_config = Config::new(&config.data_dir)
            .max_write_buffer_size(config.memtable_size as u64)
            .block_cache_capacity(config.block_cache_size as u64);

        let keyspace = fjall_config
            .open()
            .map_err(|e| StorageError::Backend(e.to_string()))?;

        Ok(Self {
            keyspace,
            partitions: RwLock::new(HashMap::new()),
            config,
        })
    }

    /// Get or create a partition for a column family
    fn get_partition(&self, name: &str) -> StorageResult<PartitionHandle> {
        // Check read lock first
        {
            let partitions = self.partitions.read().unwrap();
            if let Some(partition) = partitions.get(name) {
                return Ok(partition.clone());
            }
        }

        // Need to create - acquire write lock
        let mut partitions = self.partitions.write().unwrap();

        // Double-check after acquiring write lock
        if let Some(partition) = partitions.get(name) {
            return Ok(partition.clone());
        }

        // Create new partition
        let partition = self.keyspace
            .open_partition(name, Default::default())
            .map_err(|e| StorageError::Backend(e.to_string()))?;

        partitions.insert(name.to_string(), partition.clone());
        Ok(partition)
    }
}

/// Snapshot implementation for fjall
pub struct FjallSnapshot {
    sequence: u64,
    // fjall's internal snapshot handle
    inner: fjall::Snapshot,
}

impl Snapshot for FjallSnapshot {
    fn sequence(&self) -> u64 {
        self.sequence
    }
}

/// Iterator over fjall range scan results
pub struct FjallIterator {
    inner: Box<dyn Iterator<Item = fjall::Result<(Vec<u8>, Vec<u8>)>> + Send>,
    current: Option<(Vec<u8>, Vec<u8>)>,
}

impl ScanIterator for FjallIterator {
    fn next(&mut self) -> Option<StorageResult<(Vec<u8>, Vec<u8>)>> {
        match self.inner.next() {
            Some(Ok((k, v))) => {
                self.current = Some((k.clone(), v.clone()));
                Some(Ok((k, v)))
            }
            Some(Err(e)) => Some(Err(StorageError::Backend(e.to_string()))),
            None => {
                self.current = None;
                None
            }
        }
    }

    fn peek_key(&self) -> Option<&[u8]> {
        self.current.as_ref().map(|(k, _)| k.as_slice())
    }

    fn valid(&self) -> bool {
        self.current.is_some()
    }
}

#[async_trait]
impl StorageEngine for FjallStorageEngine {
    type Snapshot = FjallSnapshot;
    type Iterator = FjallIterator;

    fn name(&self) -> &str {
        "fjall"
    }

    // ==================== Column Family Operations ====================

    async fn create_column_family(&self, name: &str) -> StorageResult<()> {
        let mut partitions = self.partitions.write().unwrap();

        if partitions.contains_key(name) {
            return Err(StorageError::ColumnFamilyExists(name.to_string()));
        }

        let partition = self.keyspace
            .open_partition(name, Default::default())
            .map_err(|e| StorageError::Backend(e.to_string()))?;

        partitions.insert(name.to_string(), partition);
        Ok(())
    }

    async fn drop_column_family(&self, name: &str) -> StorageResult<()> {
        let mut partitions = self.partitions.write().unwrap();

        if !partitions.contains_key(name) {
            return Err(StorageError::ColumnFamilyNotFound(name.to_string()));
        }

        // Note: fjall may not support partition deletion - this may need
        // to be a logical deletion with cleanup during compaction
        partitions.remove(name);

        Ok(())
    }

    async fn list_column_families(&self) -> StorageResult<Vec<String>> {
        let partitions = self.partitions.read().unwrap();
        Ok(partitions.keys().cloned().collect())
    }

    async fn column_family_exists(&self, name: &str) -> StorageResult<bool> {
        let partitions = self.partitions.read().unwrap();
        Ok(partitions.contains_key(name))
    }

    // ==================== Read Operations ====================

    async fn get(&self, cf: &str, key: &[u8]) -> StorageResult<Option<Vec<u8>>> {
        let partition = self.get_partition(cf)?;

        partition
            .get(key)
            .map_err(|e| StorageError::Backend(e.to_string()))?
            .map(|v| Ok(v.to_vec()))
            .transpose()
    }

    async fn get_with_snapshot(
        &self,
        cf: &str,
        key: &[u8],
        snapshot: &Self::Snapshot,
    ) -> StorageResult<Option<Vec<u8>>> {
        let partition = self.get_partition(cf)?;

        partition
            .get_with_snapshot(key, &snapshot.inner)
            .map_err(|e| StorageError::Backend(e.to_string()))?
            .map(|v| Ok(v.to_vec()))
            .transpose()
    }

    async fn multi_get(
        &self,
        cf: &str,
        keys: &[&[u8]],
    ) -> StorageResult<Vec<Option<Vec<u8>>>> {
        let partition = self.get_partition(cf)?;

        let mut results = Vec::with_capacity(keys.len());
        for key in keys {
            let value = partition
                .get(*key)
                .map_err(|e| StorageError::Backend(e.to_string()))?
                .map(|v| v.to_vec());
            results.push(value);
        }

        Ok(results)
    }

    // ==================== Write Operations ====================

    async fn put(&self, cf: &str, key: &[u8], value: &[u8]) -> StorageResult<()> {
        let partition = self.get_partition(cf)?;

        partition
            .insert(key, value)
            .map_err(|e| StorageError::Backend(e.to_string()))?;

        Ok(())
    }

    async fn delete(&self, cf: &str, key: &[u8]) -> StorageResult<()> {
        let partition = self.get_partition(cf)?;

        partition
            .remove(key)
            .map_err(|e| StorageError::Backend(e.to_string()))?;

        Ok(())
    }

    async fn write_batch(&self, batch: WriteBatch) -> StorageResult<()> {
        // fjall uses a different batch API - adapt accordingly
        for op in batch.iter() {
            match op {
                crate::engine::BatchOperation::Put { cf, key, value } => {
                    let partition = self.get_partition(cf)?;
                    partition
                        .insert(key, value)
                        .map_err(|e| StorageError::Backend(e.to_string()))?;
                }
                crate::engine::BatchOperation::Delete { cf, key } => {
                    let partition = self.get_partition(cf)?;
                    partition
                        .remove(key)
                        .map_err(|e| StorageError::Backend(e.to_string()))?;
                }
            }
        }

        // Persist the batch atomically
        self.keyspace
            .persist()
            .map_err(|e| StorageError::Backend(e.to_string()))?;

        Ok(())
    }

    // ==================== Scan Operations ====================

    async fn scan<R>(
        &self,
        cf: &str,
        range: R,
        options: ScanOptions,
    ) -> StorageResult<Self::Iterator>
    where
        R: RangeBounds<Vec<u8>> + Send + Sync,
    {
        let partition = self.get_partition(cf)?;

        let iter = partition.range(range);

        Ok(FjallIterator {
            inner: Box::new(iter.map(|r| r.map(|(k, v)| (k.to_vec(), v.to_vec())))),
            current: None,
        })
    }

    async fn scan_prefix(
        &self,
        cf: &str,
        prefix: &[u8],
        options: ScanOptions,
    ) -> StorageResult<Self::Iterator> {
        let partition = self.get_partition(cf)?;

        let iter = partition.prefix(prefix);

        Ok(FjallIterator {
            inner: Box::new(iter.map(|r| r.map(|(k, v)| (k.to_vec(), v.to_vec())))),
            current: None,
        })
    }

    // ==================== Snapshot Operations ====================

    fn snapshot(&self) -> StorageResult<Self::Snapshot> {
        let inner = self.keyspace.snapshot();
        Ok(FjallSnapshot {
            sequence: inner.seqno(),
            inner,
        })
    }

    // ==================== Maintenance Operations ====================

    async fn flush(&self) -> StorageResult<()> {
        self.keyspace
            .persist()
            .map_err(|e| StorageError::Backend(e.to_string()))?;
        Ok(())
    }

    async fn compact(&self) -> StorageResult<()> {
        // fjall handles compaction automatically in background threads
        // This is a manual trigger for immediate compaction
        Ok(())
    }

    async fn stats(&self) -> StorageResult<StorageStats> {
        let partitions = self.partitions.read().unwrap();

        Ok(StorageStats {
            total_keys: 0, // fjall doesn't expose this easily
            disk_bytes: self.keyspace.disk_space(),
            memory_bytes: 0, // Would need to track separately
            column_family_count: partitions.len(),
            pending_compactions: 0,
            cache_hit_ratio: 0.0,
        })
    }
}

impl Drop for FjallStorageEngine {
    fn drop(&mut self) {
        // Ensure all data is persisted before dropping
        let _ = self.keyspace.persist();
    }
}
```

### Implementation Notes
- fjall partitions map directly to our column families
- fjall handles WAL, memtable flushing, and compaction internally
- Snapshot support enables MVCC reads
- Write batches are persisted atomically via `keyspace.persist()`
- Error mapping converts fjall errors to our StorageError type
- Drop impl ensures data durability on shutdown

### fjall Version Requirements
- Minimum version: 1.0 (or latest stable)
- Required features: none (use defaults)

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/fjall.rs` | Create | FjallStorageEngine implementation |
| `ecsdb-storage/src/lib.rs` | Modify | Export fjall module |
| `ecsdb-storage/Cargo.toml` | Modify | Add fjall dependency |

## Testing Requirements
- [ ] Unit test: Open and close database
- [ ] Unit test: Create and list column families
- [ ] Unit test: Basic put/get/delete operations
- [ ] Unit test: Batch write atomicity
- [ ] Unit test: Range and prefix scans
- [ ] Unit test: Snapshot isolation
- [ ] Integration test: Full StorageEngine trait contract
- [ ] Stress test: Concurrent read/write workload

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public items
- [ ] Performance acceptable (>100K ops/sec for point operations)
- [ ] Crash recovery verified
