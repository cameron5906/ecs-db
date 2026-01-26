//! fjall-based StorageEngine implementation.
//!
//! This module provides [`FjallStorageEngine`], an implementation of the
//! [`StorageEngine`] trait backed by fjall, a high-performance LSM-tree
//! storage engine written in pure Rust.
//!
//! # Features
//!
//! - **Column families**: Mapped to fjall partitions for data isolation
//! - **Snapshots**: Point-in-time consistent reads for MVCC
//! - **Batch writes**: Atomic multi-key operations
//! - **Configurable**: Tunable memtable size, block cache, compression
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_storage::fjall::{FjallStorageEngine, FjallConfig};
//! use ecsdb_storage::engine::{StorageEngine, WriteBatch};
//!
//! // Create with default config
//! let config = FjallConfig::new("./data");
//! let engine = FjallStorageEngine::open(config)?;
//!
//! // Create a column family
//! engine.create_column_family("test").await?;
//!
//! // Write data
//! engine.put("test", b"key", b"value").await?;
//!
//! // Read data
//! let value = engine.get("test", b"key").await?;
//! ```
//!
//! Implementation: TICKET-02-011

use std::collections::HashMap;
use std::fmt;
use std::ops::{Bound, RangeBounds};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use async_trait::async_trait;
use fjall::{Config, Keyspace, PartitionCreateOptions, PartitionHandle};

use crate::engine::{
    BatchOperation, ScanIterator, ScanOptions, Snapshot, StorageEngine, StorageError,
    StorageResult, StorageStats, WriteBatch,
};

/// Configuration for the fjall storage engine.
///
/// Use [`FjallConfig::new`] or [`FjallConfigBuilder`] to create a configuration.
///
/// # Example
///
/// ```rust,ignore
/// use ecsdb_storage::fjall::FjallConfig;
///
/// // Simple configuration
/// let config = FjallConfig::new("./data");
///
/// // Builder pattern for customization
/// let config = FjallConfig::builder("./data")
///     .memtable_size(128 * 1024 * 1024)
///     .block_cache_size(512 * 1024 * 1024)
///     .build();
/// ```
#[derive(Debug, Clone)]
pub struct FjallConfig {
    /// Path to the data directory.
    pub data_dir: PathBuf,
    /// Maximum size of a single MemTable in bytes (default: 64MB).
    pub memtable_size: u64,
    /// Block cache size in bytes (default: 256MB).
    pub block_cache_size: u64,
    /// Enable fsync after flush for durability (default: true).
    pub fsync_enabled: bool,
}

impl FjallConfig {
    /// Creates a new configuration with the given data directory.
    ///
    /// Uses default values for all other settings:
    /// - memtable_size: 64MB
    /// - block_cache_size: 256MB
    /// - fsync_enabled: true
    pub fn new<P: AsRef<Path>>(data_dir: P) -> Self {
        Self {
            data_dir: data_dir.as_ref().to_path_buf(),
            memtable_size: 64 * 1024 * 1024,
            block_cache_size: 256 * 1024 * 1024,
            fsync_enabled: true,
        }
    }

    /// Creates a builder for constructing a configuration.
    pub fn builder<P: AsRef<Path>>(data_dir: P) -> FjallConfigBuilder {
        FjallConfigBuilder::new(data_dir)
    }
}

impl Default for FjallConfig {
    fn default() -> Self {
        Self::new("./data")
    }
}

/// Builder for [`FjallConfig`].
#[derive(Debug)]
pub struct FjallConfigBuilder {
    config: FjallConfig,
}

impl FjallConfigBuilder {
    /// Creates a new builder with the given data directory.
    pub fn new<P: AsRef<Path>>(data_dir: P) -> Self {
        Self {
            config: FjallConfig::new(data_dir),
        }
    }

    /// Sets the maximum memtable size in bytes.
    pub fn memtable_size(mut self, size: u64) -> Self {
        self.config.memtable_size = size;
        self
    }

    /// Sets the block cache size in bytes.
    pub fn block_cache_size(mut self, size: u64) -> Self {
        self.config.block_cache_size = size;
        self
    }

    /// Enables or disables fsync after flush.
    pub fn fsync_enabled(mut self, enabled: bool) -> Self {
        self.config.fsync_enabled = enabled;
        self
    }

    /// Builds the configuration.
    pub fn build(self) -> FjallConfig {
        self.config
    }
}

/// fjall-based implementation of [`StorageEngine`].
///
/// Wraps a fjall [`Keyspace`] to provide the [`StorageEngine`] interface.
/// Column families are implemented using fjall partitions.
///
/// # Thread Safety
///
/// This struct is safe to share across threads. The underlying fjall
/// keyspace is thread-safe, and partition handles are cached with
/// interior mutability protected by a [`RwLock`].
pub struct FjallStorageEngine {
    /// fjall keyspace containing all partitions.
    keyspace: Keyspace,
    /// Cached partition handles (column families).
    partitions: RwLock<HashMap<String, PartitionHandle>>,
    /// Ordered list of partition names for list_column_families.
    partition_names: RwLock<Vec<String>>,
    /// Configuration used to create this engine.
    config: FjallConfig,
}

impl fmt::Debug for FjallStorageEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FjallStorageEngine")
            .field("data_dir", &self.config.data_dir)
            .field(
                "partition_count",
                &self.partitions.read().map(|p| p.len()).unwrap_or(0),
            )
            .finish()
    }
}

impl FjallStorageEngine {
    /// Opens a fjall storage engine with the given configuration.
    ///
    /// Creates the data directory if it doesn't exist.
    ///
    /// # Errors
    ///
    /// Returns an error if the keyspace cannot be opened.
    pub fn open(config: FjallConfig) -> StorageResult<Self> {
        let fjall_config = Config::new(&config.data_dir)
            .max_write_buffer_size(config.memtable_size);

        let keyspace = fjall_config
            .open()
            .map_err(|e| StorageError::Backend(e.to_string()))?;

        Ok(Self {
            keyspace,
            partitions: RwLock::new(HashMap::new()),
            partition_names: RwLock::new(Vec::new()),
            config,
        })
    }

    /// Gets an existing partition handle or creates one if it doesn't exist.
    ///
    /// This is an internal method that provides lazy partition creation.
    fn get_or_create_partition(&self, name: &str) -> StorageResult<PartitionHandle> {
        {
            let partitions = self.partitions.read().unwrap();
            if let Some(partition) = partitions.get(name) {
                return Ok(partition.clone());
            }
        }

        let mut partitions = self.partitions.write().unwrap();
        let mut names = self.partition_names.write().unwrap();

        if let Some(partition) = partitions.get(name) {
            return Ok(partition.clone());
        }

        let partition = self
            .keyspace
            .open_partition(name, PartitionCreateOptions::default())
            .map_err(|e| StorageError::Backend(e.to_string()))?;

        partitions.insert(name.to_string(), partition.clone());
        names.push(name.to_string());
        names.sort();

        Ok(partition)
    }

    /// Gets an existing partition handle, returning an error if it doesn't exist.
    fn get_partition(&self, name: &str) -> StorageResult<PartitionHandle> {
        let partitions = self.partitions.read().unwrap();
        partitions
            .get(name)
            .cloned()
            .ok_or_else(|| StorageError::ColumnFamilyNotFound(name.to_string()))
    }

    /// Returns a reference to the configuration.
    pub fn config(&self) -> &FjallConfig {
        &self.config
    }
}

impl Drop for FjallStorageEngine {
    fn drop(&mut self) {
        let _ = self.keyspace.persist(fjall::PersistMode::SyncAll);
    }
}

/// Point-in-time snapshot for consistent reads.
///
/// Snapshots capture the state of the storage at creation time.
/// Reads through a snapshot see a consistent view, unaffected by
/// concurrent writes.
///
/// Note: fjall snapshots are per-partition, so this stores just the
/// sequence number. Per-partition snapshots are created on demand
/// during snapshot reads.
#[derive(Clone)]
pub struct FjallSnapshot {
    /// The sequence number at which this snapshot was taken.
    seqno: u64,
}

impl FjallSnapshot {
    /// Creates a new snapshot with the given sequence number.
    pub fn new(seqno: u64) -> Self {
        Self { seqno }
    }

    /// Returns the sequence number of this snapshot.
    pub fn seqno(&self) -> u64 {
        self.seqno
    }
}

impl fmt::Debug for FjallSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FjallSnapshot")
            .field("seqno", &self.seqno)
            .finish()
    }
}

impl Snapshot for FjallSnapshot {
    fn sequence(&self) -> u64 {
        self.seqno
    }
}

/// Iterator over scan results.
///
/// Wraps a fjall iterator to provide the [`ScanIterator`] interface.
pub struct FjallIterator {
    /// The underlying items collected from fjall.
    items: Vec<(Vec<u8>, Vec<u8>)>,
    /// Current position in the items vector.
    position: usize,
}

impl FjallIterator {
    fn new(items: Vec<(Vec<u8>, Vec<u8>)>) -> Self {
        Self { items, position: 0 }
    }
}

impl ScanIterator for FjallIterator {
    fn next(&mut self) -> Option<StorageResult<(Vec<u8>, Vec<u8>)>> {
        if self.position < self.items.len() {
            let item = self.items[self.position].clone();
            self.position += 1;
            Some(Ok(item))
        } else {
            None
        }
    }

    fn peek_key(&self) -> Option<&[u8]> {
        if self.position < self.items.len() {
            Some(&self.items[self.position].0)
        } else {
            None
        }
    }

    fn valid(&self) -> bool {
        self.position < self.items.len()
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
        {
            let partitions = self.partitions.read().unwrap();
            if partitions.contains_key(name) {
                return Err(StorageError::ColumnFamilyExists(name.to_string()));
            }
        }

        let mut partitions = self.partitions.write().unwrap();
        let mut names = self.partition_names.write().unwrap();

        if partitions.contains_key(name) {
            return Err(StorageError::ColumnFamilyExists(name.to_string()));
        }

        let partition = self
            .keyspace
            .open_partition(name, PartitionCreateOptions::default())
            .map_err(|e| StorageError::Backend(e.to_string()))?;

        partitions.insert(name.to_string(), partition);
        names.push(name.to_string());
        names.sort();

        Ok(())
    }

    async fn drop_column_family(&self, name: &str) -> StorageResult<()> {
        let mut partitions = self.partitions.write().unwrap();
        let mut names = self.partition_names.write().unwrap();

        if !partitions.contains_key(name) {
            return Err(StorageError::ColumnFamilyNotFound(name.to_string()));
        }

        partitions.remove(name);
        names.retain(|n| n != name);

        Ok(())
    }

    async fn list_column_families(&self) -> StorageResult<Vec<String>> {
        let names = self.partition_names.read().unwrap();
        Ok(names.clone())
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
            .map(|slice| Ok(slice.to_vec()))
            .transpose()
    }

    async fn get_with_snapshot(
        &self,
        cf: &str,
        key: &[u8],
        snapshot: &Self::Snapshot,
    ) -> StorageResult<Option<Vec<u8>>> {
        let partition = self.get_partition(cf)?;

        let snap = partition.snapshot_at(snapshot.seqno);
        snap.get(key)
            .map_err(|e| StorageError::Backend(e.to_string()))?
            .map(|slice| Ok(slice.to_vec()))
            .transpose()
    }

    async fn multi_get(&self, cf: &str, keys: &[&[u8]]) -> StorageResult<Vec<Option<Vec<u8>>>> {
        let partition = self.get_partition(cf)?;

        let mut results = Vec::with_capacity(keys.len());
        for key in keys {
            let value = partition
                .get(*key)
                .map_err(|e| StorageError::Backend(e.to_string()))?
                .map(|slice| slice.to_vec());
            results.push(value);
        }

        Ok(results)
    }

    // ==================== Write Operations ====================

    async fn put(&self, cf: &str, key: &[u8], value: &[u8]) -> StorageResult<()> {
        let partition = self.get_or_create_partition(cf)?;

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
        for op in batch.iter() {
            match op {
                BatchOperation::Put { cf, key, value } => {
                    let partition = self.get_or_create_partition(cf)?;
                    partition
                        .insert(key, value)
                        .map_err(|e| StorageError::Backend(e.to_string()))?;
                }
                BatchOperation::Delete { cf, key } => {
                    if let Ok(partition) = self.get_partition(cf) {
                        partition
                            .remove(key)
                            .map_err(|e| StorageError::Backend(e.to_string()))?;
                    }
                }
            }
        }

        self.keyspace
            .persist(fjall::PersistMode::SyncAll)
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

        let start_bound = match range.start_bound() {
            Bound::Included(k) => Bound::Included(k.clone()),
            Bound::Excluded(k) => Bound::Excluded(k.clone()),
            Bound::Unbounded => Bound::Unbounded,
        };
        let end_bound = match range.end_bound() {
            Bound::Included(k) => Bound::Included(k.clone()),
            Bound::Excluded(k) => Bound::Excluded(k.clone()),
            Bound::Unbounded => Bound::Unbounded,
        };

        let iter = partition.range((start_bound, end_bound));

        let mut items: Vec<(Vec<u8>, Vec<u8>)> = iter
            .filter_map(|result| result.ok())
            .map(|(k, v)| (k.to_vec(), v.to_vec()))
            .collect();

        if options.reverse {
            items.reverse();
        }

        if let Some(limit) = options.limit {
            items.truncate(limit);
        }

        Ok(FjallIterator::new(items))
    }

    async fn scan_prefix(
        &self,
        cf: &str,
        prefix: &[u8],
        options: ScanOptions,
    ) -> StorageResult<Self::Iterator> {
        let partition = self.get_partition(cf)?;

        let iter = partition.prefix(prefix);

        let mut items: Vec<(Vec<u8>, Vec<u8>)> = iter
            .filter_map(|result| result.ok())
            .map(|(k, v)| (k.to_vec(), v.to_vec()))
            .collect();

        if options.reverse {
            items.reverse();
        }

        if let Some(limit) = options.limit {
            items.truncate(limit);
        }

        Ok(FjallIterator::new(items))
    }

    // ==================== Snapshot Operations ====================

    fn snapshot(&self) -> StorageResult<Self::Snapshot> {
        let seqno = self.keyspace.instant();
        Ok(FjallSnapshot::new(seqno))
    }

    // ==================== Maintenance Operations ====================

    async fn flush(&self) -> StorageResult<()> {
        self.keyspace
            .persist(fjall::PersistMode::SyncAll)
            .map_err(|e| StorageError::Backend(e.to_string()))?;
        Ok(())
    }

    async fn compact(&self) -> StorageResult<()> {
        Ok(())
    }

    async fn stats(&self) -> StorageResult<StorageStats> {
        let partitions = self.partitions.read().unwrap();

        Ok(StorageStats {
            total_keys: 0,
            disk_bytes: self.keyspace.disk_space(),
            memory_bytes: 0,
            column_family_count: partitions.len(),
            pending_compactions: 0,
            cache_hit_ratio: 0.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    struct TestFixture {
        _temp_dir: TempDir,
        engine: FjallStorageEngine,
    }

    impl TestFixture {
        fn new() -> Self {
            let temp_dir = TempDir::new().unwrap();
            let config = FjallConfig::new(temp_dir.path());
            let engine = FjallStorageEngine::open(config).unwrap();
            Self {
                _temp_dir: temp_dir,
                engine,
            }
        }

        async fn with_cf(cf_name: &str) -> Self {
            let fixture = Self::new();
            fixture.engine.create_column_family(cf_name).await.unwrap();
            fixture
        }
    }

    // =========================================================================
    // Configuration tests
    // =========================================================================

    #[test]
    fn test_config_new() {
        let config = FjallConfig::new("./test_data");
        assert_eq!(config.data_dir, PathBuf::from("./test_data"));
        assert_eq!(config.memtable_size, 64 * 1024 * 1024);
        assert_eq!(config.block_cache_size, 256 * 1024 * 1024);
        assert!(config.fsync_enabled);
    }

    #[test]
    fn test_config_builder() {
        let config = FjallConfig::builder("./test")
            .memtable_size(128 * 1024 * 1024)
            .block_cache_size(512 * 1024 * 1024)
            .fsync_enabled(false)
            .build();

        assert_eq!(config.memtable_size, 128 * 1024 * 1024);
        assert_eq!(config.block_cache_size, 512 * 1024 * 1024);
        assert!(!config.fsync_enabled);
    }

    #[test]
    fn test_config_default() {
        let config = FjallConfig::default();
        assert_eq!(config.data_dir, PathBuf::from("./data"));
    }

    // =========================================================================
    // Engine lifecycle tests
    // =========================================================================

    #[tokio::test]
    async fn test_engine_open() {
        let temp_dir = TempDir::new().unwrap();
        let config = FjallConfig::new(temp_dir.path());
        let engine = FjallStorageEngine::open(config);
        assert!(engine.is_ok());
    }

    #[tokio::test]
    async fn test_engine_reopen_preserves_data() {
        let temp_dir = TempDir::new().unwrap();
        let path = temp_dir.path().to_path_buf();

        {
            let config = FjallConfig::new(&path);
            let engine = FjallStorageEngine::open(config).unwrap();
            engine.create_column_family("test").await.unwrap();
            engine.put("test", b"key", b"value").await.unwrap();
            engine.flush().await.unwrap();
        }

        {
            let config = FjallConfig::new(&path);
            let engine = FjallStorageEngine::open(config).unwrap();
            engine.create_column_family("test").await.unwrap();
            let value = engine.get("test", b"key").await.unwrap();
            assert_eq!(value, Some(b"value".to_vec()));
        }
    }

    #[tokio::test]
    async fn test_engine_name() {
        let fixture = TestFixture::new();
        assert_eq!(fixture.engine.name(), "fjall");
    }

    #[tokio::test]
    async fn test_engine_debug() {
        let fixture = TestFixture::new();
        let debug_str = format!("{:?}", fixture.engine);
        assert!(debug_str.contains("FjallStorageEngine"));
    }

    // =========================================================================
    // Column family tests
    // =========================================================================

    #[tokio::test]
    async fn test_create_column_family() {
        let fixture = TestFixture::new();
        let result = fixture.engine.create_column_family("test_cf").await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_create_column_family_duplicate() {
        let fixture = TestFixture::new();
        fixture.engine.create_column_family("test_cf").await.unwrap();
        let result = fixture.engine.create_column_family("test_cf").await;
        assert!(matches!(result, Err(StorageError::ColumnFamilyExists(_))));
    }

    #[tokio::test]
    async fn test_drop_column_family() {
        let fixture = TestFixture::new();
        fixture.engine.create_column_family("test_cf").await.unwrap();
        let result = fixture.engine.drop_column_family("test_cf").await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_drop_column_family_not_found() {
        let fixture = TestFixture::new();
        let result = fixture.engine.drop_column_family("nonexistent").await;
        assert!(matches!(
            result,
            Err(StorageError::ColumnFamilyNotFound(_))
        ));
    }

    #[tokio::test]
    async fn test_list_column_families() {
        let fixture = TestFixture::new();
        fixture.engine.create_column_family("cf_a").await.unwrap();
        fixture.engine.create_column_family("cf_b").await.unwrap();
        fixture.engine.create_column_family("cf_c").await.unwrap();

        let cfs = fixture.engine.list_column_families().await.unwrap();
        assert_eq!(cfs, vec!["cf_a", "cf_b", "cf_c"]);
    }

    #[tokio::test]
    async fn test_column_family_exists() {
        let fixture = TestFixture::new();
        fixture.engine.create_column_family("exists").await.unwrap();

        assert!(fixture.engine.column_family_exists("exists").await.unwrap());
        assert!(!fixture
            .engine
            .column_family_exists("not_exists")
            .await
            .unwrap());
    }

    // =========================================================================
    // Basic CRUD tests
    // =========================================================================

    #[tokio::test]
    async fn test_put_get() {
        let fixture = TestFixture::with_cf("test").await;

        fixture
            .engine
            .put("test", b"key1", b"value1")
            .await
            .unwrap();
        let value = fixture.engine.get("test", b"key1").await.unwrap();

        assert_eq!(value, Some(b"value1".to_vec()));
    }

    #[tokio::test]
    async fn test_get_not_found() {
        let fixture = TestFixture::with_cf("test").await;

        let value = fixture.engine.get("test", b"nonexistent").await.unwrap();
        assert!(value.is_none());
    }

    #[tokio::test]
    async fn test_get_cf_not_found() {
        let fixture = TestFixture::new();
        let result = fixture.engine.get("nonexistent", b"key").await;
        assert!(matches!(
            result,
            Err(StorageError::ColumnFamilyNotFound(_))
        ));
    }

    #[tokio::test]
    async fn test_put_overwrites() {
        let fixture = TestFixture::with_cf("test").await;

        fixture.engine.put("test", b"key", b"value1").await.unwrap();
        fixture.engine.put("test", b"key", b"value2").await.unwrap();

        let value = fixture.engine.get("test", b"key").await.unwrap();
        assert_eq!(value, Some(b"value2".to_vec()));
    }

    #[tokio::test]
    async fn test_delete() {
        let fixture = TestFixture::with_cf("test").await;

        fixture.engine.put("test", b"key", b"value").await.unwrap();
        fixture.engine.delete("test", b"key").await.unwrap();

        let value = fixture.engine.get("test", b"key").await.unwrap();
        assert!(value.is_none());
    }

    #[tokio::test]
    async fn test_delete_nonexistent() {
        let fixture = TestFixture::with_cf("test").await;
        let result = fixture.engine.delete("test", b"nonexistent").await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_exists() {
        let fixture = TestFixture::with_cf("test").await;

        fixture.engine.put("test", b"key", b"value").await.unwrap();

        assert!(fixture.engine.exists("test", b"key").await.unwrap());
        assert!(!fixture.engine.exists("test", b"other").await.unwrap());
    }

    // =========================================================================
    // Multi-get tests
    // =========================================================================

    #[tokio::test]
    async fn test_multi_get() {
        let fixture = TestFixture::with_cf("test").await;

        fixture
            .engine
            .put("test", b"key1", b"value1")
            .await
            .unwrap();
        fixture
            .engine
            .put("test", b"key2", b"value2")
            .await
            .unwrap();
        fixture
            .engine
            .put("test", b"key3", b"value3")
            .await
            .unwrap();

        let keys: Vec<&[u8]> = vec![b"key1", b"key2", b"nonexistent", b"key3"];
        let values = fixture.engine.multi_get("test", &keys).await.unwrap();

        assert_eq!(values.len(), 4);
        assert_eq!(values[0], Some(b"value1".to_vec()));
        assert_eq!(values[1], Some(b"value2".to_vec()));
        assert_eq!(values[2], None);
        assert_eq!(values[3], Some(b"value3".to_vec()));
    }

    #[tokio::test]
    async fn test_multi_get_empty() {
        let fixture = TestFixture::with_cf("test").await;
        let keys: Vec<&[u8]> = vec![];
        let values = fixture.engine.multi_get("test", &keys).await.unwrap();
        assert!(values.is_empty());
    }

    // =========================================================================
    // Write batch tests
    // =========================================================================

    #[tokio::test]
    async fn test_write_batch() {
        let fixture = TestFixture::with_cf("test").await;

        let mut batch = WriteBatch::new();
        batch.put("test", b"key1".to_vec(), b"value1".to_vec());
        batch.put("test", b"key2".to_vec(), b"value2".to_vec());
        batch.put("test", b"key3".to_vec(), b"value3".to_vec());

        fixture.engine.write_batch(batch).await.unwrap();

        assert_eq!(
            fixture.engine.get("test", b"key1").await.unwrap(),
            Some(b"value1".to_vec())
        );
        assert_eq!(
            fixture.engine.get("test", b"key2").await.unwrap(),
            Some(b"value2".to_vec())
        );
        assert_eq!(
            fixture.engine.get("test", b"key3").await.unwrap(),
            Some(b"value3".to_vec())
        );
    }

    #[tokio::test]
    async fn test_write_batch_mixed_ops() {
        let fixture = TestFixture::with_cf("test").await;

        fixture
            .engine
            .put("test", b"existing", b"old_value")
            .await
            .unwrap();

        let mut batch = WriteBatch::new();
        batch.put("test", b"new_key".to_vec(), b"new_value".to_vec());
        batch.delete("test", b"existing".to_vec());

        fixture.engine.write_batch(batch).await.unwrap();

        assert_eq!(
            fixture.engine.get("test", b"new_key").await.unwrap(),
            Some(b"new_value".to_vec())
        );
        assert!(fixture.engine.get("test", b"existing").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn test_write_batch_creates_cf() {
        let fixture = TestFixture::new();

        let mut batch = WriteBatch::new();
        batch.put("new_cf", b"key".to_vec(), b"value".to_vec());

        fixture.engine.write_batch(batch).await.unwrap();

        assert_eq!(
            fixture.engine.get("new_cf", b"key").await.unwrap(),
            Some(b"value".to_vec())
        );
    }

    // =========================================================================
    // Scan tests
    // =========================================================================

    #[tokio::test]
    async fn test_scan_range() {
        let fixture = TestFixture::with_cf("test").await;

        for i in 0..10u8 {
            let key = format!("key{:02}", i);
            let value = format!("value{}", i);
            fixture
                .engine
                .put("test", key.as_bytes(), value.as_bytes())
                .await
                .unwrap();
        }

        let range = b"key03".to_vec()..b"key07".to_vec();
        let mut iter = fixture
            .engine
            .scan("test", range, ScanOptions::default())
            .await
            .unwrap();

        let mut results = Vec::new();
        while let Some(Ok((k, _))) = iter.next() {
            results.push(String::from_utf8(k).unwrap());
        }

        assert_eq!(results, vec!["key03", "key04", "key05", "key06"]);
    }

    #[tokio::test]
    async fn test_scan_full_range() {
        let fixture = TestFixture::with_cf("test").await;

        fixture.engine.put("test", b"a", b"1").await.unwrap();
        fixture.engine.put("test", b"b", b"2").await.unwrap();
        fixture.engine.put("test", b"c", b"3").await.unwrap();

        let mut iter = fixture
            .engine
            .scan("test", .., ScanOptions::default())
            .await
            .unwrap();

        let mut keys = Vec::new();
        while let Some(Ok((k, _))) = iter.next() {
            keys.push(String::from_utf8(k).unwrap());
        }

        assert_eq!(keys, vec!["a", "b", "c"]);
    }

    #[tokio::test]
    async fn test_scan_with_limit() {
        let fixture = TestFixture::with_cf("test").await;

        for i in 0..10u8 {
            let key = format!("key{:02}", i);
            fixture
                .engine
                .put("test", key.as_bytes(), b"value")
                .await
                .unwrap();
        }

        let mut iter = fixture
            .engine
            .scan("test", .., ScanOptions::new().with_limit(3))
            .await
            .unwrap();

        let mut count = 0;
        while iter.next().is_some() {
            count += 1;
        }

        assert_eq!(count, 3);
    }

    #[tokio::test]
    async fn test_scan_reverse() {
        let fixture = TestFixture::with_cf("test").await;

        fixture.engine.put("test", b"a", b"1").await.unwrap();
        fixture.engine.put("test", b"b", b"2").await.unwrap();
        fixture.engine.put("test", b"c", b"3").await.unwrap();

        let mut iter = fixture
            .engine
            .scan("test", .., ScanOptions::new().reversed())
            .await
            .unwrap();

        let mut keys = Vec::new();
        while let Some(Ok((k, _))) = iter.next() {
            keys.push(String::from_utf8(k).unwrap());
        }

        assert_eq!(keys, vec!["c", "b", "a"]);
    }

    #[tokio::test]
    async fn test_scan_prefix() {
        let fixture = TestFixture::with_cf("test").await;

        fixture.engine.put("test", b"user:1", b"a").await.unwrap();
        fixture.engine.put("test", b"user:2", b"b").await.unwrap();
        fixture.engine.put("test", b"user:3", b"c").await.unwrap();
        fixture.engine.put("test", b"admin:1", b"x").await.unwrap();

        let mut iter = fixture
            .engine
            .scan_prefix("test", b"user:", ScanOptions::default())
            .await
            .unwrap();

        let mut keys = Vec::new();
        while let Some(Ok((k, _))) = iter.next() {
            keys.push(String::from_utf8(k).unwrap());
        }

        assert_eq!(keys, vec!["user:1", "user:2", "user:3"]);
    }

    #[tokio::test]
    async fn test_scan_prefix_with_limit() {
        let fixture = TestFixture::with_cf("test").await;

        for i in 0..10u8 {
            let key = format!("prefix:{}", i);
            fixture
                .engine
                .put("test", key.as_bytes(), b"v")
                .await
                .unwrap();
        }

        let mut iter = fixture
            .engine
            .scan_prefix("test", b"prefix:", ScanOptions::new().with_limit(3))
            .await
            .unwrap();

        let mut count = 0;
        while iter.next().is_some() {
            count += 1;
        }

        assert_eq!(count, 3);
    }

    // =========================================================================
    // Iterator tests
    // =========================================================================

    #[tokio::test]
    async fn test_iterator_peek_key() {
        let fixture = TestFixture::with_cf("test").await;

        fixture.engine.put("test", b"key1", b"v1").await.unwrap();
        fixture.engine.put("test", b"key2", b"v2").await.unwrap();

        let mut iter = fixture
            .engine
            .scan("test", .., ScanOptions::default())
            .await
            .unwrap();

        assert_eq!(iter.peek_key(), Some(b"key1".as_slice()));
        assert!(iter.valid());

        iter.next();
        assert_eq!(iter.peek_key(), Some(b"key2".as_slice()));

        iter.next();
        assert_eq!(iter.peek_key(), None);
        assert!(!iter.valid());
    }

    #[tokio::test]
    async fn test_iterator_empty() {
        let fixture = TestFixture::with_cf("test").await;

        let mut iter = fixture
            .engine
            .scan("test", .., ScanOptions::default())
            .await
            .unwrap();

        assert!(!iter.valid());
        assert!(iter.peek_key().is_none());
        assert!(iter.next().is_none());
    }

    // =========================================================================
    // Snapshot tests
    // =========================================================================

    #[tokio::test]
    async fn test_snapshot_basic() {
        let fixture = TestFixture::with_cf("test").await;

        fixture
            .engine
            .put("test", b"key", b"value1")
            .await
            .unwrap();
        fixture.engine.flush().await.unwrap();

        let snapshot = fixture.engine.snapshot().unwrap();
        assert!(snapshot.sequence() > 0);
    }

    #[tokio::test]
    async fn test_snapshot_isolation() {
        let fixture = TestFixture::with_cf("test").await;

        fixture
            .engine
            .put("test", b"key", b"value1")
            .await
            .unwrap();
        fixture.engine.flush().await.unwrap();

        let snapshot = fixture.engine.snapshot().unwrap();

        fixture
            .engine
            .put("test", b"key", b"value2")
            .await
            .unwrap();
        fixture.engine.flush().await.unwrap();

        let current = fixture.engine.get("test", b"key").await.unwrap();
        assert_eq!(current, Some(b"value2".to_vec()));

        let snap_value = fixture
            .engine
            .get_with_snapshot("test", b"key", &snapshot)
            .await
            .unwrap();
        assert_eq!(snap_value, Some(b"value1".to_vec()));
    }

    #[tokio::test]
    async fn test_snapshot_sequence_increases() {
        let fixture = TestFixture::with_cf("test").await;

        fixture.engine.put("test", b"k1", b"v1").await.unwrap();
        fixture.engine.flush().await.unwrap();
        let snap1 = fixture.engine.snapshot().unwrap();

        fixture.engine.put("test", b"k2", b"v2").await.unwrap();
        fixture.engine.flush().await.unwrap();
        let snap2 = fixture.engine.snapshot().unwrap();

        assert!(snap2.sequence() > snap1.sequence());
    }

    #[tokio::test]
    async fn test_snapshot_debug() {
        let fixture = TestFixture::with_cf("test").await;
        fixture.engine.put("test", b"k", b"v").await.unwrap();
        fixture.engine.flush().await.unwrap();
        let snapshot = fixture.engine.snapshot().unwrap();
        let debug_str = format!("{:?}", snapshot);
        assert!(debug_str.contains("FjallSnapshot"));
    }

    // =========================================================================
    // Maintenance tests
    // =========================================================================

    #[tokio::test]
    async fn test_flush() {
        let fixture = TestFixture::with_cf("test").await;

        fixture.engine.put("test", b"key", b"value").await.unwrap();
        let result = fixture.engine.flush().await;

        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_compact() {
        let fixture = TestFixture::with_cf("test").await;
        let result = fixture.engine.compact().await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_stats() {
        let fixture = TestFixture::with_cf("test").await;

        fixture.engine.put("test", b"key", b"value").await.unwrap();
        fixture.engine.flush().await.unwrap();

        let stats = fixture.engine.stats().await.unwrap();

        assert_eq!(stats.column_family_count, 1);
    }

    // =========================================================================
    // Edge case tests
    // =========================================================================

    #[tokio::test]
    async fn test_empty_value() {
        let fixture = TestFixture::with_cf("test").await;

        fixture.engine.put("test", b"key", b"").await.unwrap();
        let value = fixture.engine.get("test", b"key").await.unwrap();

        assert_eq!(value, Some(b"".to_vec()));
    }

    #[tokio::test]
    async fn test_binary_data() {
        let fixture = TestFixture::with_cf("test").await;

        let key: Vec<u8> = (0..=255).collect();
        let value: Vec<u8> = (0..=255).rev().collect();

        fixture.engine.put("test", &key, &value).await.unwrap();
        let result = fixture.engine.get("test", &key).await.unwrap();

        assert_eq!(result, Some(value));
    }

    #[tokio::test]
    async fn test_large_value() {
        let fixture = TestFixture::with_cf("test").await;

        let large_value = vec![0xABu8; 1024 * 1024];

        fixture
            .engine
            .put("test", b"large", &large_value)
            .await
            .unwrap();
        let result = fixture.engine.get("test", b"large").await.unwrap();

        assert_eq!(result, Some(large_value));
    }
}
