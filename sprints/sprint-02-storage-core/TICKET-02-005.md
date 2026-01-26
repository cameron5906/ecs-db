# TICKET-02-005: StorageEngine Trait (Revised)

## Metadata
- **Sprint:** 02
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-02-001, TICKET-02-002, TICKET-02-003, TICKET-02-004, TICKET-02-006, TICKET-02-008
- **Blocks:** TICKET-02-011, TICKET-03-001, TICKET-04-001

## Revision Notice
> **ARCHITECTURAL CHANGE**: This ticket has been revised to reflect the new storage architecture.
> - **Previous**: Custom LSM-tree storage engine with entity state as JSONB blob
> - **Revised**: Abstract trait over fjall with per-component column families
>
> The trait now abstracts low-level key-value operations that fjall provides, with column family support for component-per-CF storage.

## Description
Define the `StorageEngine` trait that abstracts the underlying key-value storage (fjall). This trait provides the low-level primitives that higher-level entity/component operations are built upon. The design allows for future migration to RocksDB if scale requires.

## Acceptance Criteria
- [x] StorageEngine trait defines get, put, delete, scan operations
- [x] Column family support for per-component-type storage
- [x] Snapshot support for MVCC reads
- [x] Async trait methods for I/O operations
- [x] Batch write support for atomic multi-key updates
- [x] ScanIterator type for efficient range scans
- [x] Clear abstraction that could work with RocksDB as fallback

## Technical Details

### Data Structures
```rust
use std::future::Future;
use std::ops::RangeBounds;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use thiserror::Error;

/// Error type for storage operations
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("key not found")]
    NotFound,

    #[error("column family not found: {0}")]
    ColumnFamilyNotFound(String),

    #[error("column family already exists: {0}")]
    ColumnFamilyExists(String),

    #[error("serialization error: {0}")]
    Serialization(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("storage corruption: {0}")]
    Corruption(String),

    #[error("transaction conflict")]
    TransactionConflict,

    #[error("capacity exceeded: {0}")]
    CapacityExceeded(String),

    #[error("invalid operation: {0}")]
    InvalidOperation(String),

    #[error("backend error: {0}")]
    Backend(String),
}

pub type StorageResult<T> = Result<T, StorageError>;

/// A point-in-time snapshot for consistent reads
pub trait Snapshot: Send + Sync {
    /// Get the snapshot's transaction ID / sequence number
    fn sequence(&self) -> u64;
}

/// Iterator over key-value pairs from a scan
pub trait ScanIterator: Send {
    /// Advance to the next key-value pair
    fn next(&mut self) -> Option<StorageResult<(Vec<u8>, Vec<u8>)>>;

    /// Peek at the current key without advancing
    fn peek_key(&self) -> Option<&[u8]>;

    /// Check if there are more entries
    fn valid(&self) -> bool;
}

/// Write batch for atomic multi-key updates
pub struct WriteBatch {
    operations: Vec<BatchOperation>,
}

enum BatchOperation {
    Put {
        cf: String,
        key: Vec<u8>,
        value: Vec<u8>,
    },
    Delete {
        cf: String,
        key: Vec<u8>,
    },
}

impl WriteBatch {
    pub fn new() -> Self {
        Self { operations: Vec::new() }
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self { operations: Vec::with_capacity(capacity) }
    }

    pub fn put(&mut self, cf: &str, key: Vec<u8>, value: Vec<u8>) {
        self.operations.push(BatchOperation::Put {
            cf: cf.to_string(),
            key,
            value,
        });
    }

    pub fn delete(&mut self, cf: &str, key: Vec<u8>) {
        self.operations.push(BatchOperation::Delete {
            cf: cf.to_string(),
            key,
        });
    }

    pub fn len(&self) -> usize {
        self.operations.len()
    }

    pub fn is_empty(&self) -> bool {
        self.operations.is_empty()
    }

    pub fn clear(&mut self) {
        self.operations.clear();
    }

    /// Iterate over operations (for storage engine implementation)
    pub fn iter(&self) -> impl Iterator<Item = &BatchOperation> {
        self.operations.iter()
    }
}

impl Default for WriteBatch {
    fn default() -> Self {
        Self::new()
    }
}

/// Configuration for scan operations
#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    /// Maximum number of results
    pub limit: Option<usize>,
    /// Scan in reverse order
    pub reverse: bool,
    /// Use a specific snapshot for consistent reads
    pub snapshot: Option<Arc<dyn Snapshot>>,
}

/// Core storage engine trait
///
/// This trait abstracts the low-level key-value storage operations.
/// The primary implementation uses fjall, with RocksDB as a potential fallback.
///
/// Storage is organized into column families:
/// - `_metadata`: Entity metadata (id, owner, timestamps, MVCC fields)
/// - `_edges`: Relationship edges
/// - `_schemas`: Component schema definitions
/// - `component_<Name>`: One CF per registered component type
#[async_trait]
pub trait StorageEngine: Send + Sync {
    /// The snapshot type for this engine
    type Snapshot: Snapshot;

    /// The iterator type for scan operations
    type Iterator: ScanIterator;

    /// Returns the name of this storage engine implementation
    fn name(&self) -> &str;

    // ==================== Column Family Operations ====================

    /// Create a new column family
    async fn create_column_family(&self, name: &str) -> StorageResult<()>;

    /// Drop a column family
    async fn drop_column_family(&self, name: &str) -> StorageResult<()>;

    /// List all column families
    async fn list_column_families(&self) -> StorageResult<Vec<String>>;

    /// Check if a column family exists
    async fn column_family_exists(&self, name: &str) -> StorageResult<bool>;

    // ==================== Read Operations ====================

    /// Get a value by key from a column family
    async fn get(&self, cf: &str, key: &[u8]) -> StorageResult<Option<Vec<u8>>>;

    /// Get a value using a snapshot for consistent reads
    async fn get_with_snapshot(
        &self,
        cf: &str,
        key: &[u8],
        snapshot: &Self::Snapshot,
    ) -> StorageResult<Option<Vec<u8>>>;

    /// Get multiple values by key (batch get)
    async fn multi_get(
        &self,
        cf: &str,
        keys: &[&[u8]],
    ) -> StorageResult<Vec<Option<Vec<u8>>>>;

    /// Check if a key exists
    async fn exists(&self, cf: &str, key: &[u8]) -> StorageResult<bool> {
        Ok(self.get(cf, key).await?.is_some())
    }

    // ==================== Write Operations ====================

    /// Put a key-value pair into a column family
    async fn put(&self, cf: &str, key: &[u8], value: &[u8]) -> StorageResult<()>;

    /// Delete a key from a column family
    async fn delete(&self, cf: &str, key: &[u8]) -> StorageResult<()>;

    /// Write a batch of operations atomically
    async fn write_batch(&self, batch: WriteBatch) -> StorageResult<()>;

    // ==================== Scan Operations ====================

    /// Scan a range of keys in a column family
    async fn scan<R>(
        &self,
        cf: &str,
        range: R,
        options: ScanOptions,
    ) -> StorageResult<Self::Iterator>
    where
        R: RangeBounds<Vec<u8>> + Send + Sync;

    /// Scan all keys with a given prefix
    async fn scan_prefix(
        &self,
        cf: &str,
        prefix: &[u8],
        options: ScanOptions,
    ) -> StorageResult<Self::Iterator>;

    // ==================== Snapshot Operations ====================

    /// Create a point-in-time snapshot
    fn snapshot(&self) -> StorageResult<Self::Snapshot>;

    // ==================== Maintenance Operations ====================

    /// Flush all pending writes to durable storage
    async fn flush(&self) -> StorageResult<()>;

    /// Force compaction (implementation-specific)
    async fn compact(&self) -> StorageResult<()>;

    /// Get storage statistics
    async fn stats(&self) -> StorageResult<StorageStats>;
}

/// Storage statistics
#[derive(Debug, Clone, Default)]
pub struct StorageStats {
    /// Total number of keys across all column families
    pub total_keys: u64,
    /// Total storage size in bytes (on disk)
    pub disk_bytes: u64,
    /// Total size in memory (memtables, caches)
    pub memory_bytes: u64,
    /// Number of column families
    pub column_family_count: usize,
    /// Number of pending compactions
    pub pending_compactions: u64,
    /// Cache hit ratio (0.0 - 1.0)
    pub cache_hit_ratio: f64,
}

/// Reserved column family names
pub mod column_families {
    pub const METADATA: &str = "_metadata";
    pub const EDGES: &str = "_edges";
    pub const SCHEMAS: &str = "_schemas";
    pub const CONSTRAINTS: &str = "_constraints";
    pub const BITMAP_INDEX: &str = "_bitmap_index";

    /// Generate column family name for a component type
    pub fn component_cf(component_name: &str) -> String {
        format!("component_{}", component_name)
    }
}
```

### Implementation Notes
- The trait is designed to abstract fjall but could be implemented for RocksDB
- Column families map directly to fjall partitions
- Snapshots enable MVCC reads without blocking writes
- WriteBatch provides atomic multi-key updates
- Reserved CF names start with underscore to avoid conflicts with component names
- Async methods allow for non-blocking I/O

### Storage Layout
```
Column Families:
├── _metadata          # Entity records (id, owner, timestamps, xmin/xmax)
├── _edges             # Relationship edges
├── _schemas           # Component schema definitions
├── _constraints       # Uniqueness constraint definitions
├── _bitmap_index      # RoaringBitmap for component membership
├── component_Position # Position component data
├── component_Velocity # Velocity component data
└── component_...      # One CF per component type
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/engine.rs` | Create | StorageEngine trait and related types |
| `ecsdb-storage/src/lib.rs` | Modify | Export engine module |
| `ecsdb-storage/Cargo.toml` | Modify | Add async-trait dependency |

## Testing Requirements
- [x] Unit test: WriteBatch operations
- [x] Unit test: ScanOptions configuration
- [x] Unit test: Column family name generation
- [x] Integration test: Mock implementation compiles
- [x] Trait object safety verified

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass (26 tests)
- [x] Documentation added for all public items
- [x] Trait is compatible with fjall's API
- [x] All method signatures reviewed for ergonomics
