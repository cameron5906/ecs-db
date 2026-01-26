//! StorageEngine trait abstracting the storage backend.
//!
//! This module defines the [`StorageEngine`] trait that abstracts fjall as the
//! storage backend with column family support for per-component storage and
//! snapshot support for MVCC reads.
//!
//! # Architecture
//!
//! The trait abstracts low-level key-value operations that fjall provides,
//! with column family support for component-per-CF storage. The design allows
//! for future migration to RocksDB if scale requires.
//!
//! # Column Families
//!
//! Storage is organized into column families:
//! - `_metadata`: Entity metadata (id, owner, timestamps, MVCC fields)
//! - `_edges`: Relationship edges
//! - `_schemas`: Component schema definitions
//! - `_constraints`: Uniqueness constraint definitions
//! - `_bitmap_index`: RoaringBitmap for component membership
//! - `component_<Name>`: One CF per registered component type
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_storage::engine::{StorageEngine, WriteBatch, ScanOptions};
//!
//! async fn example<S: StorageEngine>(storage: &S) {
//!     // Put a value
//!     storage.put("_metadata", b"key", b"value").await?;
//!
//!     // Get a value
//!     let value = storage.get("_metadata", b"key").await?;
//!
//!     // Batch write
//!     let mut batch = WriteBatch::new();
//!     batch.put("_metadata", b"key1".to_vec(), b"value1".to_vec());
//!     batch.put("_metadata", b"key2".to_vec(), b"value2".to_vec());
//!     storage.write_batch(batch).await?;
//! }
//! ```
//!
//! Implementation: TICKET-02-005

use std::fmt;
use std::ops::RangeBounds;
use std::sync::Arc;

use async_trait::async_trait;
use thiserror::Error;

/// Error type for storage operations.
///
/// This enum represents all possible errors that can occur during
/// storage operations, from I/O failures to logical errors.
#[derive(Debug, Error)]
pub enum StorageError {
    /// The requested key was not found.
    #[error("key not found")]
    NotFound,

    /// The requested column family does not exist.
    #[error("column family not found: {0}")]
    ColumnFamilyNotFound(String),

    /// The column family already exists.
    #[error("column family already exists: {0}")]
    ColumnFamilyExists(String),

    /// Serialization or deserialization failed.
    #[error("serialization error: {0}")]
    Serialization(String),

    /// An I/O error occurred.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Storage corruption was detected.
    #[error("storage corruption: {0}")]
    Corruption(String),

    /// A transaction conflict occurred (e.g., write-write conflict).
    #[error("transaction conflict")]
    TransactionConflict,

    /// A capacity limit was exceeded.
    #[error("capacity exceeded: {0}")]
    CapacityExceeded(String),

    /// An invalid operation was attempted.
    #[error("invalid operation: {0}")]
    InvalidOperation(String),

    /// A backend-specific error occurred.
    #[error("backend error: {0}")]
    Backend(String),
}

/// Result type for storage operations.
pub type StorageResult<T> = Result<T, StorageError>;

/// A point-in-time snapshot for consistent reads.
///
/// Snapshots capture the state of the storage at a specific moment,
/// enabling MVCC (Multi-Version Concurrency Control) reads without
/// blocking concurrent writes.
pub trait Snapshot: Send + Sync + fmt::Debug {
    /// Returns the snapshot's transaction ID / sequence number.
    ///
    /// This value represents the logical timestamp at which the
    /// snapshot was taken.
    fn sequence(&self) -> u64;
}

/// Iterator over key-value pairs from a scan operation.
///
/// This trait abstracts the iteration over results from a range scan
/// or prefix scan operation. Implementations should be efficient and
/// support lazy evaluation where possible.
pub trait ScanIterator: Send {
    /// Advances to the next key-value pair.
    ///
    /// Returns `Some(Ok((key, value)))` if there is a next entry,
    /// `Some(Err(e))` if an error occurred, or `None` if the
    /// iteration is complete.
    fn next(&mut self) -> Option<StorageResult<(Vec<u8>, Vec<u8>)>>;

    /// Peeks at the current key without advancing the iterator.
    ///
    /// Returns `Some(key)` if positioned on a valid entry, `None` otherwise.
    fn peek_key(&self) -> Option<&[u8]>;

    /// Checks if there are more entries to iterate.
    fn valid(&self) -> bool;
}

/// Operation type for batch writes.
#[derive(Debug, Clone)]
pub enum BatchOperation {
    /// Insert or update a key-value pair.
    Put {
        /// Column family name.
        cf: String,
        /// Key bytes.
        key: Vec<u8>,
        /// Value bytes.
        value: Vec<u8>,
    },
    /// Delete a key.
    Delete {
        /// Column family name.
        cf: String,
        /// Key bytes.
        key: Vec<u8>,
    },
}

/// Write batch for atomic multi-key updates.
///
/// A `WriteBatch` collects multiple write operations (puts and deletes)
/// that will be applied atomically to the storage. This ensures that
/// either all operations succeed or none do.
///
/// # Example
///
/// ```
/// use ecsdb_storage::engine::WriteBatch;
///
/// let mut batch = WriteBatch::new();
/// batch.put("_metadata", b"key1".to_vec(), b"value1".to_vec());
/// batch.put("component_Position", b"key2".to_vec(), b"value2".to_vec());
/// batch.delete("_edges", b"old_key".to_vec());
///
/// assert_eq!(batch.len(), 3);
/// ```
#[derive(Debug, Clone, Default)]
pub struct WriteBatch {
    operations: Vec<BatchOperation>,
}

impl WriteBatch {
    /// Creates a new empty write batch.
    pub fn new() -> Self {
        Self {
            operations: Vec::new(),
        }
    }

    /// Creates a new write batch with pre-allocated capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            operations: Vec::with_capacity(capacity),
        }
    }

    /// Adds a put operation to the batch.
    ///
    /// # Arguments
    ///
    /// * `cf` - Column family name
    /// * `key` - Key bytes
    /// * `value` - Value bytes
    pub fn put(&mut self, cf: &str, key: Vec<u8>, value: Vec<u8>) {
        self.operations.push(BatchOperation::Put {
            cf: cf.to_string(),
            key,
            value,
        });
    }

    /// Adds a delete operation to the batch.
    ///
    /// # Arguments
    ///
    /// * `cf` - Column family name
    /// * `key` - Key bytes
    pub fn delete(&mut self, cf: &str, key: Vec<u8>) {
        self.operations.push(BatchOperation::Delete {
            cf: cf.to_string(),
            key,
        });
    }

    /// Returns the number of operations in the batch.
    pub fn len(&self) -> usize {
        self.operations.len()
    }

    /// Returns true if the batch has no operations.
    pub fn is_empty(&self) -> bool {
        self.operations.is_empty()
    }

    /// Clears all operations from the batch.
    pub fn clear(&mut self) {
        self.operations.clear();
    }

    /// Returns an iterator over the batch operations.
    pub fn iter(&self) -> impl Iterator<Item = &BatchOperation> {
        self.operations.iter()
    }

    /// Consumes the batch and returns the underlying operations.
    pub fn into_operations(self) -> Vec<BatchOperation> {
        self.operations
    }
}

/// Configuration for scan operations.
///
/// Provides options to control scan behavior such as limiting results,
/// reversing the scan direction, and using a snapshot for consistent reads.
#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    /// Maximum number of results to return.
    pub limit: Option<usize>,
    /// Scan in reverse order (descending key order).
    pub reverse: bool,
    /// Use a specific snapshot for consistent reads.
    pub snapshot: Option<Arc<dyn Snapshot>>,
}

impl ScanOptions {
    /// Creates new scan options with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the maximum number of results.
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Sets the scan direction to reverse (descending).
    pub fn reversed(mut self) -> Self {
        self.reverse = true;
        self
    }

    /// Sets the snapshot for consistent reads.
    pub fn with_snapshot(mut self, snapshot: Arc<dyn Snapshot>) -> Self {
        self.snapshot = Some(snapshot);
        self
    }
}

/// Storage statistics for monitoring and diagnostics.
///
/// Provides metrics about the storage engine's state and performance.
#[derive(Debug, Clone, Default)]
pub struct StorageStats {
    /// Total number of keys across all column families.
    pub total_keys: u64,
    /// Total storage size in bytes (on disk).
    pub disk_bytes: u64,
    /// Total size in memory (memtables, caches).
    pub memory_bytes: u64,
    /// Number of column families.
    pub column_family_count: usize,
    /// Number of pending compactions.
    pub pending_compactions: u64,
    /// Cache hit ratio (0.0 - 1.0).
    pub cache_hit_ratio: f64,
}

impl StorageStats {
    /// Creates new empty statistics.
    pub fn new() -> Self {
        Self::default()
    }
}

/// Core storage engine trait.
///
/// This trait abstracts the low-level key-value storage operations.
/// The primary implementation uses fjall, with RocksDB as a potential fallback.
///
/// Storage is organized into column families:
/// - `_metadata`: Entity metadata (id, owner, timestamps, MVCC fields)
/// - `_edges`: Relationship edges
/// - `_schemas`: Component schema definitions
/// - `_constraints`: Uniqueness constraint definitions
/// - `_bitmap_index`: RoaringBitmap for component membership
/// - `component_<Name>`: One CF per registered component type
///
/// # Implementation Notes
///
/// - Column families map directly to fjall partitions
/// - Snapshots enable MVCC reads without blocking writes
/// - WriteBatch provides atomic multi-key updates
/// - Reserved CF names start with underscore to avoid conflicts with component names
/// - Async methods allow for non-blocking I/O
#[async_trait]
pub trait StorageEngine: Send + Sync {
    /// The snapshot type for this engine.
    type Snapshot: Snapshot;

    /// The iterator type for scan operations.
    type Iterator: ScanIterator;

    /// Returns the name of this storage engine implementation.
    fn name(&self) -> &str;

    // ==================== Column Family Operations ====================

    /// Creates a new column family.
    ///
    /// # Errors
    ///
    /// Returns `StorageError::ColumnFamilyExists` if the column family already exists.
    async fn create_column_family(&self, name: &str) -> StorageResult<()>;

    /// Drops a column family and all its data.
    ///
    /// # Errors
    ///
    /// Returns `StorageError::ColumnFamilyNotFound` if the column family does not exist.
    async fn drop_column_family(&self, name: &str) -> StorageResult<()>;

    /// Lists all column families.
    async fn list_column_families(&self) -> StorageResult<Vec<String>>;

    /// Checks if a column family exists.
    async fn column_family_exists(&self, name: &str) -> StorageResult<bool>;

    // ==================== Read Operations ====================

    /// Gets a value by key from a column family.
    ///
    /// # Arguments
    ///
    /// * `cf` - Column family name
    /// * `key` - Key bytes
    ///
    /// # Returns
    ///
    /// Returns `Ok(Some(value))` if the key exists, `Ok(None)` if not found.
    ///
    /// # Errors
    ///
    /// Returns `StorageError::ColumnFamilyNotFound` if the column family does not exist.
    async fn get(&self, cf: &str, key: &[u8]) -> StorageResult<Option<Vec<u8>>>;

    /// Gets a value using a snapshot for consistent reads.
    ///
    /// This method ensures the read sees a consistent view of the data
    /// at the snapshot's point in time.
    async fn get_with_snapshot(
        &self,
        cf: &str,
        key: &[u8],
        snapshot: &Self::Snapshot,
    ) -> StorageResult<Option<Vec<u8>>>;

    /// Gets multiple values by key (batch get).
    ///
    /// Returns a vector of optional values, one for each input key.
    /// The order of results matches the order of input keys.
    async fn multi_get(&self, cf: &str, keys: &[&[u8]]) -> StorageResult<Vec<Option<Vec<u8>>>>;

    /// Checks if a key exists in a column family.
    ///
    /// This may be more efficient than `get` if you don't need the value.
    async fn exists(&self, cf: &str, key: &[u8]) -> StorageResult<bool> {
        Ok(self.get(cf, key).await?.is_some())
    }

    // ==================== Write Operations ====================

    /// Puts a key-value pair into a column family.
    ///
    /// If the key already exists, its value is overwritten.
    ///
    /// # Errors
    ///
    /// Returns `StorageError::ColumnFamilyNotFound` if the column family does not exist.
    async fn put(&self, cf: &str, key: &[u8], value: &[u8]) -> StorageResult<()>;

    /// Deletes a key from a column family.
    ///
    /// This is a no-op if the key does not exist.
    ///
    /// # Errors
    ///
    /// Returns `StorageError::ColumnFamilyNotFound` if the column family does not exist.
    async fn delete(&self, cf: &str, key: &[u8]) -> StorageResult<()>;

    /// Writes a batch of operations atomically.
    ///
    /// All operations in the batch are applied together. If any operation
    /// fails, no operations are applied.
    async fn write_batch(&self, batch: WriteBatch) -> StorageResult<()>;

    // ==================== Scan Operations ====================

    /// Scans a range of keys in a column family.
    ///
    /// # Arguments
    ///
    /// * `cf` - Column family name
    /// * `range` - Key range to scan
    /// * `options` - Scan configuration (limit, direction, snapshot)
    ///
    /// # Type Parameters
    ///
    /// * `R` - Range type implementing `RangeBounds<Vec<u8>>`
    async fn scan<R>(
        &self,
        cf: &str,
        range: R,
        options: ScanOptions,
    ) -> StorageResult<Self::Iterator>
    where
        R: RangeBounds<Vec<u8>> + Send + Sync;

    /// Scans all keys with a given prefix.
    ///
    /// This is optimized for prefix-based access patterns common in
    /// ECS queries (e.g., all components for an entity).
    async fn scan_prefix(
        &self,
        cf: &str,
        prefix: &[u8],
        options: ScanOptions,
    ) -> StorageResult<Self::Iterator>;

    // ==================== Snapshot Operations ====================

    /// Creates a point-in-time snapshot.
    ///
    /// The snapshot provides a consistent view of the data at the
    /// moment it was created. Writes that occur after the snapshot
    /// is created are not visible through the snapshot.
    fn snapshot(&self) -> StorageResult<Self::Snapshot>;

    // ==================== Maintenance Operations ====================

    /// Flushes all pending writes to durable storage.
    ///
    /// This ensures that all writes that have been acknowledged are
    /// persisted to disk.
    async fn flush(&self) -> StorageResult<()>;

    /// Forces compaction of the storage.
    ///
    /// The exact behavior is implementation-specific. For LSM-tree
    /// backends like fjall, this triggers compaction of all levels.
    async fn compact(&self) -> StorageResult<()>;

    /// Returns storage statistics.
    async fn stats(&self) -> StorageResult<StorageStats>;
}

/// Reserved column family names.
///
/// These constants define the system column families used internally
/// by ECSdb. User-defined component types use names starting with
/// `component_` to avoid conflicts.
pub mod column_families {
    /// Column family for entity metadata (id, owner, timestamps, MVCC fields).
    pub const METADATA: &str = "_metadata";

    /// Column family for relationship edges.
    pub const EDGES: &str = "_edges";

    /// Column family for component schema definitions.
    pub const SCHEMAS: &str = "_schemas";

    /// Column family for uniqueness constraint definitions.
    pub const CONSTRAINTS: &str = "_constraints";

    /// Column family for RoaringBitmap component membership index.
    pub const BITMAP_INDEX: &str = "_bitmap_index";

    /// All reserved column family names.
    pub const RESERVED: &[&str] = &[METADATA, EDGES, SCHEMAS, CONSTRAINTS, BITMAP_INDEX];

    /// Prefix for component column families.
    pub const COMPONENT_PREFIX: &str = "component_";

    /// Generates the column family name for a component type.
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_storage::engine::column_families::component_cf;
    ///
    /// assert_eq!(component_cf("Position"), "component_Position");
    /// assert_eq!(component_cf("Velocity"), "component_Velocity");
    /// ```
    pub fn component_cf(component_name: &str) -> String {
        format!("{}{}", COMPONENT_PREFIX, component_name)
    }

    /// Checks if a column family name is reserved (system use only).
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_storage::engine::column_families::is_reserved;
    ///
    /// assert!(is_reserved("_metadata"));
    /// assert!(is_reserved("_edges"));
    /// assert!(!is_reserved("component_Position"));
    /// assert!(!is_reserved("user_table"));
    /// ```
    pub fn is_reserved(name: &str) -> bool {
        RESERVED.contains(&name)
    }

    /// Checks if a column family name is a component column family.
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_storage::engine::column_families::is_component_cf;
    ///
    /// assert!(is_component_cf("component_Position"));
    /// assert!(!is_component_cf("_metadata"));
    /// ```
    pub fn is_component_cf(name: &str) -> bool {
        name.starts_with(COMPONENT_PREFIX)
    }

    /// Extracts the component name from a component column family name.
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_storage::engine::column_families::extract_component_name;
    ///
    /// assert_eq!(extract_component_name("component_Position"), Some("Position"));
    /// assert_eq!(extract_component_name("_metadata"), None);
    /// ```
    pub fn extract_component_name(cf_name: &str) -> Option<&str> {
        cf_name.strip_prefix(COMPONENT_PREFIX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // =========================================================================
    // WriteBatch tests
    // =========================================================================

    #[test]
    fn test_write_batch_new() {
        let batch = WriteBatch::new();
        assert!(batch.is_empty());
        assert_eq!(batch.len(), 0);
    }

    #[test]
    fn test_write_batch_with_capacity() {
        let batch = WriteBatch::with_capacity(100);
        assert!(batch.is_empty());
    }

    #[test]
    fn test_write_batch_put() {
        let mut batch = WriteBatch::new();
        batch.put("_metadata", b"key1".to_vec(), b"value1".to_vec());
        batch.put("_metadata", b"key2".to_vec(), b"value2".to_vec());

        assert_eq!(batch.len(), 2);
        assert!(!batch.is_empty());
    }

    #[test]
    fn test_write_batch_delete() {
        let mut batch = WriteBatch::new();
        batch.delete("_metadata", b"key1".to_vec());

        assert_eq!(batch.len(), 1);
    }

    #[test]
    fn test_write_batch_mixed_operations() {
        let mut batch = WriteBatch::new();
        batch.put("_metadata", b"key1".to_vec(), b"value1".to_vec());
        batch.delete("_edges", b"key2".to_vec());
        batch.put("component_Position", b"key3".to_vec(), b"value3".to_vec());

        assert_eq!(batch.len(), 3);
    }

    #[test]
    fn test_write_batch_clear() {
        let mut batch = WriteBatch::new();
        batch.put("_metadata", b"key1".to_vec(), b"value1".to_vec());
        batch.put("_metadata", b"key2".to_vec(), b"value2".to_vec());

        batch.clear();
        assert!(batch.is_empty());
        assert_eq!(batch.len(), 0);
    }

    #[test]
    fn test_write_batch_iter() {
        let mut batch = WriteBatch::new();
        batch.put("cf1", b"k1".to_vec(), b"v1".to_vec());
        batch.delete("cf2", b"k2".to_vec());

        let ops: Vec<_> = batch.iter().collect();
        assert_eq!(ops.len(), 2);

        match &ops[0] {
            BatchOperation::Put { cf, key, value } => {
                assert_eq!(cf, "cf1");
                assert_eq!(key, b"k1");
                assert_eq!(value, b"v1");
            }
            _ => panic!("Expected Put operation"),
        }

        match &ops[1] {
            BatchOperation::Delete { cf, key } => {
                assert_eq!(cf, "cf2");
                assert_eq!(key, b"k2");
            }
            _ => panic!("Expected Delete operation"),
        }
    }

    #[test]
    fn test_write_batch_into_operations() {
        let mut batch = WriteBatch::new();
        batch.put("cf1", b"k1".to_vec(), b"v1".to_vec());
        batch.delete("cf2", b"k2".to_vec());

        let ops = batch.into_operations();
        assert_eq!(ops.len(), 2);
    }

    #[test]
    fn test_write_batch_default() {
        let batch = WriteBatch::default();
        assert!(batch.is_empty());
    }

    // =========================================================================
    // ScanOptions tests
    // =========================================================================

    #[test]
    fn test_scan_options_default() {
        let opts = ScanOptions::default();
        assert!(opts.limit.is_none());
        assert!(!opts.reverse);
        assert!(opts.snapshot.is_none());
    }

    #[test]
    fn test_scan_options_new() {
        let opts = ScanOptions::new();
        assert!(opts.limit.is_none());
        assert!(!opts.reverse);
    }

    #[test]
    fn test_scan_options_with_limit() {
        let opts = ScanOptions::new().with_limit(100);
        assert_eq!(opts.limit, Some(100));
    }

    #[test]
    fn test_scan_options_reversed() {
        let opts = ScanOptions::new().reversed();
        assert!(opts.reverse);
    }

    #[test]
    fn test_scan_options_chained() {
        let opts = ScanOptions::new().with_limit(50).reversed();
        assert_eq!(opts.limit, Some(50));
        assert!(opts.reverse);
    }

    // =========================================================================
    // StorageStats tests
    // =========================================================================

    #[test]
    fn test_storage_stats_default() {
        let stats = StorageStats::default();
        assert_eq!(stats.total_keys, 0);
        assert_eq!(stats.disk_bytes, 0);
        assert_eq!(stats.memory_bytes, 0);
        assert_eq!(stats.column_family_count, 0);
        assert_eq!(stats.pending_compactions, 0);
        assert_eq!(stats.cache_hit_ratio, 0.0);
    }

    #[test]
    fn test_storage_stats_new() {
        let stats = StorageStats::new();
        assert_eq!(stats.total_keys, 0);
    }

    // =========================================================================
    // column_families module tests
    // =========================================================================

    #[test]
    fn test_column_families_constants() {
        assert_eq!(column_families::METADATA, "_metadata");
        assert_eq!(column_families::EDGES, "_edges");
        assert_eq!(column_families::SCHEMAS, "_schemas");
        assert_eq!(column_families::CONSTRAINTS, "_constraints");
        assert_eq!(column_families::BITMAP_INDEX, "_bitmap_index");
    }

    #[test]
    fn test_column_families_reserved() {
        assert_eq!(column_families::RESERVED.len(), 5);
        assert!(column_families::RESERVED.contains(&"_metadata"));
        assert!(column_families::RESERVED.contains(&"_edges"));
        assert!(column_families::RESERVED.contains(&"_schemas"));
        assert!(column_families::RESERVED.contains(&"_constraints"));
        assert!(column_families::RESERVED.contains(&"_bitmap_index"));
    }

    #[test]
    fn test_component_cf() {
        assert_eq!(column_families::component_cf("Position"), "component_Position");
        assert_eq!(column_families::component_cf("Velocity"), "component_Velocity");
        assert_eq!(column_families::component_cf("Health"), "component_Health");
    }

    #[test]
    fn test_is_reserved() {
        assert!(column_families::is_reserved("_metadata"));
        assert!(column_families::is_reserved("_edges"));
        assert!(column_families::is_reserved("_schemas"));
        assert!(column_families::is_reserved("_constraints"));
        assert!(column_families::is_reserved("_bitmap_index"));

        assert!(!column_families::is_reserved("component_Position"));
        assert!(!column_families::is_reserved("user_data"));
        assert!(!column_families::is_reserved(""));
    }

    #[test]
    fn test_is_component_cf() {
        assert!(column_families::is_component_cf("component_Position"));
        assert!(column_families::is_component_cf("component_Velocity"));
        assert!(column_families::is_component_cf("component_"));

        assert!(!column_families::is_component_cf("_metadata"));
        assert!(!column_families::is_component_cf("Position"));
        assert!(!column_families::is_component_cf(""));
    }

    #[test]
    fn test_extract_component_name() {
        assert_eq!(
            column_families::extract_component_name("component_Position"),
            Some("Position")
        );
        assert_eq!(
            column_families::extract_component_name("component_Velocity"),
            Some("Velocity")
        );
        assert_eq!(
            column_families::extract_component_name("component_"),
            Some("")
        );

        assert_eq!(column_families::extract_component_name("_metadata"), None);
        assert_eq!(column_families::extract_component_name("Position"), None);
    }

    // =========================================================================
    // StorageError tests
    // =========================================================================

    #[test]
    fn test_storage_error_display() {
        assert_eq!(format!("{}", StorageError::NotFound), "key not found");
        assert_eq!(
            format!("{}", StorageError::ColumnFamilyNotFound("test".to_string())),
            "column family not found: test"
        );
        assert_eq!(
            format!("{}", StorageError::ColumnFamilyExists("test".to_string())),
            "column family already exists: test"
        );
        assert_eq!(
            format!("{}", StorageError::Serialization("invalid".to_string())),
            "serialization error: invalid"
        );
        assert_eq!(
            format!("{}", StorageError::Corruption("bad data".to_string())),
            "storage corruption: bad data"
        );
        assert_eq!(
            format!("{}", StorageError::TransactionConflict),
            "transaction conflict"
        );
        assert_eq!(
            format!("{}", StorageError::CapacityExceeded("disk full".to_string())),
            "capacity exceeded: disk full"
        );
        assert_eq!(
            format!("{}", StorageError::InvalidOperation("bad op".to_string())),
            "invalid operation: bad op"
        );
        assert_eq!(
            format!("{}", StorageError::Backend("fjall error".to_string())),
            "backend error: fjall error"
        );
    }

    #[test]
    fn test_storage_error_from_io() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file not found");
        let storage_err: StorageError = io_err.into();
        assert!(matches!(storage_err, StorageError::Io(_)));
    }

    // =========================================================================
    // BatchOperation tests
    // =========================================================================

    #[test]
    fn test_batch_operation_debug() {
        let put = BatchOperation::Put {
            cf: "test".to_string(),
            key: vec![1, 2, 3],
            value: vec![4, 5, 6],
        };
        let delete = BatchOperation::Delete {
            cf: "test".to_string(),
            key: vec![1, 2, 3],
        };

        let put_debug = format!("{:?}", put);
        let delete_debug = format!("{:?}", delete);

        assert!(put_debug.contains("Put"));
        assert!(delete_debug.contains("Delete"));
    }

    #[test]
    fn test_batch_operation_clone() {
        let put = BatchOperation::Put {
            cf: "test".to_string(),
            key: vec![1, 2, 3],
            value: vec![4, 5, 6],
        };
        let cloned = put.clone();

        if let (
            BatchOperation::Put {
                cf: cf1,
                key: key1,
                value: value1,
            },
            BatchOperation::Put {
                cf: cf2,
                key: key2,
                value: value2,
            },
        ) = (put, cloned)
        {
            assert_eq!(cf1, cf2);
            assert_eq!(key1, key2);
            assert_eq!(value1, value2);
        } else {
            panic!("Expected Put operations");
        }
    }
}
