//! Core index traits and types.
//!
//! This module defines the fundamental abstractions for all index types in ECSdb:
//! - [`IndexKey`] and [`IndexValue`] for serializable index entries
//! - [`Index`] trait for common operations across all index types
//! - Extension traits for optional capabilities
//!
//! # Index Types
//!
//! | Type | Use Case | Supports Range | Supports Ordering |
//! |------|----------|----------------|-------------------|
//! | B-Tree | Primary key, property lookups | Yes | Yes |
//! | Hash | Equality lookups | No | No |
//! | Bitmap | Component membership | No | No |
//! | GIN | JSON property values | Partial | No |
//! | Primary | Entity ID -> location | Yes | No |

use std::fmt::{self, Debug};
use std::ops::RangeBounds;

use serde::{Deserialize, Serialize};
use thiserror::Error;

// ============================================================================
// Error Types
// ============================================================================

/// Errors from index operations.
#[derive(Debug, Error)]
pub enum IndexError {
    /// Key was not found in the index.
    #[error("Key not found")]
    KeyNotFound,

    /// Attempted to insert a duplicate key in a unique index.
    #[error("Duplicate key: {0}")]
    DuplicateKey(String),

    /// Key exceeds the maximum allowed size.
    #[error("Key too large: {size} bytes (max {max})")]
    KeyTooLarge {
        /// Actual size of the key.
        size: usize,
        /// Maximum allowed size.
        max: usize,
    },

    /// Value exceeds the maximum allowed size.
    #[error("Value too large: {size} bytes (max {max})")]
    ValueTooLarge {
        /// Actual size of the value.
        size: usize,
        /// Maximum allowed size.
        max: usize,
    },

    /// Index has reached its capacity limit.
    #[error("Index is full")]
    IndexFull,

    /// Error during key or value serialization.
    #[error("Serialization error: {0}")]
    SerializationError(String),

    /// Error during key or value deserialization.
    #[error("Deserialization error: {0}")]
    DeserializationError(String),

    /// I/O error during index operations.
    #[error("I/O error: {0}")]
    IoError(String),

    /// Data corruption detected in the index.
    #[error("Corruption detected: {0}")]
    Corruption(String),

    /// Referenced index does not exist.
    #[error("Index not found: {0}")]
    IndexNotFound(String),

    /// Operation is not supported by this index type.
    #[error("Operation not supported: {0}")]
    NotSupported(String),
}

impl From<std::io::Error> for IndexError {
    fn from(err: std::io::Error) -> Self {
        IndexError::IoError(err.to_string())
    }
}

// ============================================================================
// Index Type Enum
// ============================================================================

/// Types of indexes supported by ECSdb.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IndexType {
    /// B-Tree index for ordered data and range queries.
    BTree,
    /// Hash index for fast equality lookups.
    Hash,
    /// Bitmap index for set membership (using RoaringBitmap).
    Bitmap,
    /// GIN (Generalized Inverted Index) for JSON properties.
    Gin,
    /// Primary index mapping entity IDs to storage locations.
    Primary,
}

impl IndexType {
    /// Returns the canonical name of this index type.
    pub fn name(&self) -> &'static str {
        match self {
            IndexType::BTree => "btree",
            IndexType::Hash => "hash",
            IndexType::Bitmap => "bitmap",
            IndexType::Gin => "gin",
            IndexType::Primary => "primary",
        }
    }

    /// Returns true if this index type supports range queries.
    pub fn supports_range(&self) -> bool {
        matches!(self, IndexType::BTree | IndexType::Primary)
    }

    /// Returns true if this index type maintains key ordering.
    pub fn supports_ordering(&self) -> bool {
        matches!(self, IndexType::BTree)
    }

    /// Returns true if this index type supports multi-value lookups.
    pub fn supports_multi_value(&self) -> bool {
        matches!(self, IndexType::Gin | IndexType::Bitmap)
    }
}

impl fmt::Display for IndexType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.name())
    }
}

// ============================================================================
// Index Statistics
// ============================================================================

/// Statistics about an index.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IndexStats {
    /// Total number of entries in the index.
    pub entry_count: usize,
    /// Number of unique keys (may differ from entry_count for multi-value indexes).
    pub key_count: usize,
    /// Depth of the index structure (for tree-based indexes).
    pub depth: Option<usize>,
    /// Number of nodes or pages in the index.
    pub node_count: usize,
    /// Memory usage in bytes.
    pub memory_bytes: usize,
    /// Disk usage in bytes (if persisted).
    pub disk_bytes: Option<u64>,
    /// Load factor (fill ratio) of the index, between 0.0 and 1.0.
    pub load_factor: f64,
}

impl IndexStats {
    /// Creates new empty statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates statistics for a simple index with the given entry count.
    pub fn with_entries(entry_count: usize) -> Self {
        Self {
            entry_count,
            key_count: entry_count,
            ..Default::default()
        }
    }
}

// ============================================================================
// IndexKey Trait
// ============================================================================

/// A key that can be used in an index.
///
/// Keys must be orderable for range queries and serializable for storage.
/// The serialization format uses big-endian for numeric types to ensure
/// correct lexicographic ordering of the serialized bytes.
///
/// # Example
///
/// ```rust
/// use ecsdb_index::IndexKey;
///
/// let key: u64 = 12345;
/// let bytes = key.to_bytes();
/// let restored = u64::from_bytes(&bytes).unwrap();
/// assert_eq!(key, restored);
/// ```
pub trait IndexKey: Clone + Ord + Debug + Send + Sync + 'static {
    /// Serialize the key to bytes for storage.
    ///
    /// The serialization must preserve ordering: if `a < b`, then
    /// `a.to_bytes() < b.to_bytes()` lexicographically.
    fn to_bytes(&self) -> Vec<u8>;

    /// Deserialize a key from bytes.
    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError>;

    /// Get the size of the serialized key in bytes.
    fn serialized_size(&self) -> usize {
        self.to_bytes().len()
    }
}

// ============================================================================
// IndexValue Trait
// ============================================================================

/// A value stored in an index.
///
/// Values are paired with keys and retrieved during lookups.
///
/// # Example
///
/// ```rust
/// use ecsdb_index::IndexValue;
///
/// let value: u64 = 42;
/// let bytes = value.to_bytes();
/// let restored = u64::from_bytes(&bytes).unwrap();
/// assert_eq!(value, restored);
/// ```
pub trait IndexValue: Clone + Debug + Send + Sync + 'static {
    /// Serialize the value to bytes for storage.
    fn to_bytes(&self) -> Vec<u8>;

    /// Deserialize a value from bytes.
    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError>;
}

// ============================================================================
// Core Index Trait
// ============================================================================

/// Common operations for all index types.
///
/// This trait defines the fundamental interface that all indexes must implement,
/// including CRUD operations, range scans, and statistics.
///
/// # Associated Types
///
/// - `Key`: The key type for this index
/// - `Value`: The value type for this index
/// - `Iter<'a>`: Iterator type for scan results
pub trait Index: Send + Sync {
    /// The key type for this index.
    type Key: IndexKey;

    /// The value type for this index.
    type Value: IndexValue;

    /// Iterator type for scan results.
    type Iter<'a>: Iterator<Item = (Self::Key, Self::Value)> + 'a
    where
        Self: 'a;

    /// Get the name of this index.
    fn name(&self) -> &str;

    /// Get the type of this index.
    fn index_type(&self) -> IndexType;

    /// Insert a key-value pair into the index.
    ///
    /// Returns the previous value if the key already existed (for unique indexes).
    fn insert(
        &mut self,
        key: Self::Key,
        value: Self::Value,
    ) -> Result<Option<Self::Value>, IndexError>;

    /// Delete a key from the index.
    ///
    /// Returns the deleted value if it existed.
    fn delete(&mut self, key: &Self::Key) -> Result<Option<Self::Value>, IndexError>;

    /// Look up a single key.
    ///
    /// Returns `None` if the key does not exist.
    fn get(&self, key: &Self::Key) -> Result<Option<Self::Value>, IndexError>;

    /// Check if a key exists in the index.
    fn contains(&self, key: &Self::Key) -> Result<bool, IndexError> {
        Ok(self.get(key)?.is_some())
    }

    /// Scan entries within a key range.
    ///
    /// The range can be unbounded, half-bounded, or fully bounded.
    fn range<'a, R>(&'a self, range: R) -> Result<Self::Iter<'a>, IndexError>
    where
        R: RangeBounds<Self::Key>;

    /// Scan all entries in the index.
    fn scan<'a>(&'a self) -> Result<Self::Iter<'a>, IndexError>;

    /// Get the number of entries in the index.
    fn len(&self) -> usize;

    /// Check if the index is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Remove all entries from the index.
    fn clear(&mut self) -> Result<(), IndexError>;

    /// Get statistics about the index.
    fn stats(&self) -> IndexStats;
}

// ============================================================================
// Extension Traits
// ============================================================================

/// Extension trait for indexes that support multiple values per key.
///
/// This is used for non-unique indexes where a single key can map to
/// multiple values (e.g., secondary indexes, GIN indexes).
pub trait MultiValueIndex: Index {
    /// Iterator type for multi-value results.
    type MultiIter<'a>: Iterator<Item = Self::Value> + 'a
    where
        Self: 'a;

    /// Get all values associated with a key.
    fn get_all<'a>(&'a self, key: &Self::Key) -> Result<Self::MultiIter<'a>, IndexError>;

    /// Insert a key-value pair without replacing existing values.
    fn insert_non_unique(&mut self, key: Self::Key, value: Self::Value) -> Result<(), IndexError>;

    /// Delete a specific key-value pair.
    ///
    /// Returns true if the pair was found and deleted.
    fn delete_value(&mut self, key: &Self::Key, value: &Self::Value) -> Result<bool, IndexError>;

    /// Count the number of values for a key.
    fn count(&self, key: &Self::Key) -> Result<usize, IndexError>;
}

/// Extension trait for indexes that support bulk operations.
///
/// Bulk operations can be significantly more efficient than individual
/// operations when dealing with large batches of data.
pub trait BulkIndex: Index {
    /// Insert multiple key-value pairs in bulk.
    ///
    /// Returns the number of entries successfully inserted.
    fn bulk_insert<I>(&mut self, entries: I) -> Result<usize, IndexError>
    where
        I: IntoIterator<Item = (Self::Key, Self::Value)>;

    /// Delete multiple keys in bulk.
    ///
    /// Returns the number of entries successfully deleted.
    fn bulk_delete<I>(&mut self, keys: I) -> Result<usize, IndexError>
    where
        I: IntoIterator<Item = Self::Key>;
}

/// Extension trait for persistent indexes.
///
/// Persistent indexes can be flushed to disk and reloaded.
pub trait PersistentIndex: Index {
    /// Flush pending changes to disk.
    fn flush(&mut self) -> Result<(), IndexError>;

    /// Load index data from disk.
    fn load(&mut self) -> Result<(), IndexError>;

    /// Get the size of the index on disk in bytes.
    fn disk_size(&self) -> Result<u64, IndexError>;

    /// Check if there are unflushed changes.
    fn is_dirty(&self) -> bool;
}

// ============================================================================
// Standard Type Implementations - IndexKey
// ============================================================================

impl IndexKey for u64 {
    fn to_bytes(&self) -> Vec<u8> {
        self.to_be_bytes().to_vec()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        if bytes.len() != 8 {
            return Err(IndexError::DeserializationError(format!(
                "Expected 8 bytes for u64, got {}",
                bytes.len()
            )));
        }
        Ok(u64::from_be_bytes(bytes.try_into().unwrap()))
    }

    fn serialized_size(&self) -> usize {
        8
    }
}

impl IndexKey for u32 {
    fn to_bytes(&self) -> Vec<u8> {
        self.to_be_bytes().to_vec()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        if bytes.len() != 4 {
            return Err(IndexError::DeserializationError(format!(
                "Expected 4 bytes for u32, got {}",
                bytes.len()
            )));
        }
        Ok(u32::from_be_bytes(bytes.try_into().unwrap()))
    }

    fn serialized_size(&self) -> usize {
        4
    }
}

impl IndexKey for i64 {
    fn to_bytes(&self) -> Vec<u8> {
        // Flip the sign bit for correct ordering of negative numbers
        let flipped = (*self as u64) ^ (1u64 << 63);
        flipped.to_be_bytes().to_vec()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        if bytes.len() != 8 {
            return Err(IndexError::DeserializationError(format!(
                "Expected 8 bytes for i64, got {}",
                bytes.len()
            )));
        }
        let flipped = u64::from_be_bytes(bytes.try_into().unwrap());
        Ok((flipped ^ (1u64 << 63)) as i64)
    }

    fn serialized_size(&self) -> usize {
        8
    }
}

impl IndexKey for i32 {
    fn to_bytes(&self) -> Vec<u8> {
        // Flip the sign bit for correct ordering of negative numbers
        let flipped = (*self as u32) ^ (1u32 << 31);
        flipped.to_be_bytes().to_vec()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        if bytes.len() != 4 {
            return Err(IndexError::DeserializationError(format!(
                "Expected 4 bytes for i32, got {}",
                bytes.len()
            )));
        }
        let flipped = u32::from_be_bytes(bytes.try_into().unwrap());
        Ok((flipped ^ (1u32 << 31)) as i32)
    }

    fn serialized_size(&self) -> usize {
        4
    }
}

impl IndexKey for String {
    fn to_bytes(&self) -> Vec<u8> {
        self.as_bytes().to_vec()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        String::from_utf8(bytes.to_vec())
            .map_err(|e| IndexError::DeserializationError(e.to_string()))
    }
}

impl IndexKey for Vec<u8> {
    fn to_bytes(&self) -> Vec<u8> {
        self.clone()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        Ok(bytes.to_vec())
    }
}

// ============================================================================
// Standard Type Implementations - IndexValue
// ============================================================================

impl IndexValue for u64 {
    fn to_bytes(&self) -> Vec<u8> {
        self.to_le_bytes().to_vec()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        if bytes.len() != 8 {
            return Err(IndexError::DeserializationError(format!(
                "Expected 8 bytes for u64, got {}",
                bytes.len()
            )));
        }
        Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
    }
}

impl IndexValue for u32 {
    fn to_bytes(&self) -> Vec<u8> {
        self.to_le_bytes().to_vec()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        if bytes.len() != 4 {
            return Err(IndexError::DeserializationError(format!(
                "Expected 4 bytes for u32, got {}",
                bytes.len()
            )));
        }
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    }
}

impl IndexValue for i64 {
    fn to_bytes(&self) -> Vec<u8> {
        self.to_le_bytes().to_vec()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        if bytes.len() != 8 {
            return Err(IndexError::DeserializationError(format!(
                "Expected 8 bytes for i64, got {}",
                bytes.len()
            )));
        }
        Ok(i64::from_le_bytes(bytes.try_into().unwrap()))
    }
}

impl IndexValue for i32 {
    fn to_bytes(&self) -> Vec<u8> {
        self.to_le_bytes().to_vec()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        if bytes.len() != 4 {
            return Err(IndexError::DeserializationError(format!(
                "Expected 4 bytes for i32, got {}",
                bytes.len()
            )));
        }
        Ok(i32::from_le_bytes(bytes.try_into().unwrap()))
    }
}

impl IndexValue for String {
    fn to_bytes(&self) -> Vec<u8> {
        self.as_bytes().to_vec()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        String::from_utf8(bytes.to_vec())
            .map_err(|e| IndexError::DeserializationError(e.to_string()))
    }
}

impl IndexValue for Vec<u8> {
    fn to_bytes(&self) -> Vec<u8> {
        self.clone()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        Ok(bytes.to_vec())
    }
}

// ============================================================================
// Composite Key
// ============================================================================

/// A composite key made up of multiple parts.
///
/// Used for multi-column indexes where the key is a combination of values.
/// Parts are encoded with length prefixes for unambiguous parsing.
///
/// # Example
///
/// ```rust
/// use ecsdb_index::{CompositeKey, IndexKey};
///
/// let mut key = CompositeKey::new();
/// key.push(42u64);
/// key.push(String::from("test"));
///
/// let bytes = key.to_bytes();
/// let restored = CompositeKey::from_bytes(&bytes).unwrap();
/// assert_eq!(key.parts().len(), restored.parts().len());
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CompositeKey {
    parts: Vec<Vec<u8>>,
}

impl CompositeKey {
    /// Creates an empty composite key.
    pub fn new() -> Self {
        Self { parts: Vec::new() }
    }

    /// Creates a composite key with pre-allocated capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            parts: Vec::with_capacity(capacity),
        }
    }

    /// Adds a key part to this composite key.
    pub fn push<K: IndexKey>(&mut self, key: K) {
        self.parts.push(key.to_bytes());
    }

    /// Returns the parts of this composite key.
    pub fn parts(&self) -> &[Vec<u8>] {
        &self.parts
    }

    /// Returns the number of parts in this composite key.
    pub fn len(&self) -> usize {
        self.parts.len()
    }

    /// Returns true if this composite key has no parts.
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// Gets a specific part as bytes.
    pub fn get_part(&self, index: usize) -> Option<&[u8]> {
        self.parts.get(index).map(|v| v.as_slice())
    }
}

impl Default for CompositeKey {
    fn default() -> Self {
        Self::new()
    }
}

impl IndexKey for CompositeKey {
    fn to_bytes(&self) -> Vec<u8> {
        let mut result = Vec::new();

        // Length-prefixed encoding for each part
        for part in &self.parts {
            let len = part.len() as u32;
            result.extend_from_slice(&len.to_le_bytes());
            result.extend_from_slice(part);
        }

        result
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        let mut parts = Vec::new();
        let mut offset = 0;

        while offset < bytes.len() {
            if offset + 4 > bytes.len() {
                return Err(IndexError::DeserializationError(
                    "Truncated composite key: missing length prefix".into(),
                ));
            }

            let len =
                u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
            offset += 4;

            if offset + len > bytes.len() {
                return Err(IndexError::DeserializationError(
                    "Truncated composite key: missing part data".into(),
                ));
            }

            parts.push(bytes[offset..offset + len].to_vec());
            offset += len;
        }

        Ok(Self { parts })
    }
}

// ============================================================================
// Entity Location
// ============================================================================

/// Location of an entity's data in storage.
///
/// This is the primary value type used by the entity index to map
/// entity IDs to their physical storage location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EntityLocation {
    /// Page ID where the entity data is stored.
    pub page_id: u64,
    /// Slot number within the page.
    pub slot_num: u16,
}

impl EntityLocation {
    /// Creates a new entity location.
    pub fn new(page_id: u64, slot_num: u16) -> Self {
        Self { page_id, slot_num }
    }

    /// Size of the serialized entity location in bytes.
    pub const SERIALIZED_SIZE: usize = 10;
}

impl IndexValue for EntityLocation {
    fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(Self::SERIALIZED_SIZE);
        buf.extend_from_slice(&self.page_id.to_le_bytes());
        buf.extend_from_slice(&self.slot_num.to_le_bytes());
        buf
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        if bytes.len() != Self::SERIALIZED_SIZE {
            return Err(IndexError::DeserializationError(format!(
                "Expected {} bytes for EntityLocation, got {}",
                Self::SERIALIZED_SIZE,
                bytes.len()
            )));
        }

        Ok(Self {
            page_id: u64::from_le_bytes(bytes[0..8].try_into().unwrap()),
            slot_num: u16::from_le_bytes(bytes[8..10].try_into().unwrap()),
        })
    }
}

impl fmt::Display for EntityLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.page_id, self.slot_num)
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // IndexError tests
    // ========================================================================

    #[test]
    fn test_index_error_display() {
        let err = IndexError::KeyNotFound;
        assert_eq!(err.to_string(), "Key not found");

        let err = IndexError::DuplicateKey("test_key".into());
        assert_eq!(err.to_string(), "Duplicate key: test_key");

        let err = IndexError::KeyTooLarge { size: 100, max: 50 };
        assert_eq!(err.to_string(), "Key too large: 100 bytes (max 50)");
    }

    #[test]
    fn test_index_error_from_io() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file not found");
        let err: IndexError = io_err.into();
        assert!(matches!(err, IndexError::IoError(_)));
    }

    // ========================================================================
    // IndexType tests
    // ========================================================================

    #[test]
    fn test_index_type_name() {
        assert_eq!(IndexType::BTree.name(), "btree");
        assert_eq!(IndexType::Hash.name(), "hash");
        assert_eq!(IndexType::Bitmap.name(), "bitmap");
        assert_eq!(IndexType::Gin.name(), "gin");
        assert_eq!(IndexType::Primary.name(), "primary");
    }

    #[test]
    fn test_index_type_display() {
        assert_eq!(IndexType::BTree.to_string(), "btree");
        assert_eq!(IndexType::Gin.to_string(), "gin");
    }

    #[test]
    fn test_index_type_supports_range() {
        assert!(IndexType::BTree.supports_range());
        assert!(IndexType::Primary.supports_range());
        assert!(!IndexType::Hash.supports_range());
        assert!(!IndexType::Bitmap.supports_range());
        assert!(!IndexType::Gin.supports_range());
    }

    #[test]
    fn test_index_type_supports_ordering() {
        assert!(IndexType::BTree.supports_ordering());
        assert!(!IndexType::Hash.supports_ordering());
        assert!(!IndexType::Primary.supports_ordering());
        assert!(!IndexType::Bitmap.supports_ordering());
        assert!(!IndexType::Gin.supports_ordering());
    }

    #[test]
    fn test_index_type_supports_multi_value() {
        assert!(IndexType::Gin.supports_multi_value());
        assert!(IndexType::Bitmap.supports_multi_value());
        assert!(!IndexType::BTree.supports_multi_value());
        assert!(!IndexType::Hash.supports_multi_value());
        assert!(!IndexType::Primary.supports_multi_value());
    }

    #[test]
    fn test_index_type_serialization() {
        let idx_type = IndexType::BTree;
        let json = serde_json::to_string(&idx_type).unwrap();
        let restored: IndexType = serde_json::from_str(&json).unwrap();
        assert_eq!(idx_type, restored);
    }

    // ========================================================================
    // IndexStats tests
    // ========================================================================

    #[test]
    fn test_index_stats_new() {
        let stats = IndexStats::new();
        assert_eq!(stats.entry_count, 0);
        assert_eq!(stats.key_count, 0);
        assert_eq!(stats.node_count, 0);
    }

    #[test]
    fn test_index_stats_with_entries() {
        let stats = IndexStats::with_entries(100);
        assert_eq!(stats.entry_count, 100);
        assert_eq!(stats.key_count, 100);
    }

    #[test]
    fn test_index_stats_serialization() {
        let stats = IndexStats {
            entry_count: 1000,
            key_count: 800,
            depth: Some(5),
            node_count: 50,
            memory_bytes: 65536,
            disk_bytes: Some(131072),
            load_factor: 0.75,
        };

        let json = serde_json::to_string(&stats).unwrap();
        let restored: IndexStats = serde_json::from_str(&json).unwrap();
        assert_eq!(stats.entry_count, restored.entry_count);
        assert_eq!(stats.depth, restored.depth);
    }

    // ========================================================================
    // u64 key tests
    // ========================================================================

    #[test]
    fn test_u64_key_roundtrip() {
        let key: u64 = 12345678901234567890;
        let bytes = IndexKey::to_bytes(&key);
        let restored = <u64 as IndexKey>::from_bytes(&bytes).unwrap();
        assert_eq!(key, restored);
    }

    #[test]
    fn test_u64_key_ordering() {
        let a: u64 = 100;
        let b: u64 = 200;
        let c: u64 = 300;

        assert!(IndexKey::to_bytes(&a) < IndexKey::to_bytes(&b));
        assert!(IndexKey::to_bytes(&b) < IndexKey::to_bytes(&c));
    }

    #[test]
    fn test_u64_key_serialized_size() {
        let key: u64 = 42;
        assert_eq!(IndexKey::serialized_size(&key), 8);
    }

    #[test]
    fn test_u64_key_invalid_length() {
        let bytes = vec![1, 2, 3]; // Only 3 bytes
        let result = <u64 as IndexKey>::from_bytes(&bytes);
        assert!(matches!(result, Err(IndexError::DeserializationError(_))));
    }

    // ========================================================================
    // u32 key tests
    // ========================================================================

    #[test]
    fn test_u32_key_roundtrip() {
        let key: u32 = 1234567890;
        let bytes = IndexKey::to_bytes(&key);
        let restored = <u32 as IndexKey>::from_bytes(&bytes).unwrap();
        assert_eq!(key, restored);
    }

    #[test]
    fn test_u32_key_ordering() {
        let a: u32 = 100;
        let b: u32 = 200;
        assert!(IndexKey::to_bytes(&a) < IndexKey::to_bytes(&b));
    }

    // ========================================================================
    // i64 key tests
    // ========================================================================

    #[test]
    fn test_i64_key_roundtrip() {
        for val in [-100i64, -1, 0, 1, 100, i64::MIN, i64::MAX] {
            let bytes = IndexKey::to_bytes(&val);
            let restored = <i64 as IndexKey>::from_bytes(&bytes).unwrap();
            assert_eq!(val, restored, "Failed for value {}", val);
        }
    }

    #[test]
    fn test_i64_key_ordering() {
        let neg = -100i64;
        let zero = 0i64;
        let pos = 100i64;

        assert!(IndexKey::to_bytes(&neg) < IndexKey::to_bytes(&zero));
        assert!(IndexKey::to_bytes(&zero) < IndexKey::to_bytes(&pos));
    }

    #[test]
    fn test_i64_key_ordering_edge_cases() {
        let min = i64::MIN;
        let max = i64::MAX;
        let neg_one = -1i64;
        let zero = 0i64;

        assert!(IndexKey::to_bytes(&min) < IndexKey::to_bytes(&neg_one));
        assert!(IndexKey::to_bytes(&neg_one) < IndexKey::to_bytes(&zero));
        assert!(IndexKey::to_bytes(&zero) < IndexKey::to_bytes(&max));
    }

    // ========================================================================
    // i32 key tests
    // ========================================================================

    #[test]
    fn test_i32_key_roundtrip() {
        for val in [-100i32, -1, 0, 1, 100, i32::MIN, i32::MAX] {
            let bytes = IndexKey::to_bytes(&val);
            let restored = <i32 as IndexKey>::from_bytes(&bytes).unwrap();
            assert_eq!(val, restored);
        }
    }

    #[test]
    fn test_i32_key_ordering() {
        let neg = -100i32;
        let zero = 0i32;
        let pos = 100i32;

        assert!(IndexKey::to_bytes(&neg) < IndexKey::to_bytes(&zero));
        assert!(IndexKey::to_bytes(&zero) < IndexKey::to_bytes(&pos));
    }

    // ========================================================================
    // String key tests
    // ========================================================================

    #[test]
    fn test_string_key_roundtrip() {
        let key = String::from("hello world");
        let bytes = IndexKey::to_bytes(&key);
        let restored = <String as IndexKey>::from_bytes(&bytes).unwrap();
        assert_eq!(key, restored);
    }

    #[test]
    fn test_string_key_ordering() {
        let a = String::from("aaa");
        let b = String::from("bbb");
        let c = String::from("ccc");

        assert!(IndexKey::to_bytes(&a) < IndexKey::to_bytes(&b));
        assert!(IndexKey::to_bytes(&b) < IndexKey::to_bytes(&c));
    }

    #[test]
    fn test_string_key_empty() {
        let key = String::new();
        let bytes = IndexKey::to_bytes(&key);
        let restored = <String as IndexKey>::from_bytes(&bytes).unwrap();
        assert_eq!(key, restored);
    }

    #[test]
    fn test_string_key_unicode() {
        let key = String::from("Hello, 世界! 🌍");
        let bytes = IndexKey::to_bytes(&key);
        let restored = <String as IndexKey>::from_bytes(&bytes).unwrap();
        assert_eq!(key, restored);
    }

    #[test]
    fn test_string_key_invalid_utf8() {
        let bytes = vec![0xFF, 0xFE]; // Invalid UTF-8
        let result = <String as IndexKey>::from_bytes(&bytes);
        assert!(matches!(result, Err(IndexError::DeserializationError(_))));
    }

    // ========================================================================
    // Vec<u8> key tests
    // ========================================================================

    #[test]
    fn test_vec_u8_key_roundtrip() {
        let key = vec![1u8, 2, 3, 4, 5];
        let bytes = IndexKey::to_bytes(&key);
        let restored = <Vec<u8> as IndexKey>::from_bytes(&bytes).unwrap();
        assert_eq!(key, restored);
    }

    #[test]
    fn test_vec_u8_key_empty() {
        let key: Vec<u8> = vec![];
        let bytes = IndexKey::to_bytes(&key);
        let restored = <Vec<u8> as IndexKey>::from_bytes(&bytes).unwrap();
        assert_eq!(key, restored);
    }

    // ========================================================================
    // u64 value tests
    // ========================================================================

    #[test]
    fn test_u64_value_roundtrip() {
        let value: u64 = 9876543210;
        let bytes = IndexValue::to_bytes(&value);
        let restored = <u64 as IndexValue>::from_bytes(&bytes).unwrap();
        assert_eq!(value, restored);
    }

    // ========================================================================
    // CompositeKey tests
    // ========================================================================

    #[test]
    fn test_composite_key_new() {
        let key = CompositeKey::new();
        assert!(key.is_empty());
        assert_eq!(key.len(), 0);
    }

    #[test]
    fn test_composite_key_with_capacity() {
        let key = CompositeKey::with_capacity(5);
        assert!(key.is_empty());
    }

    #[test]
    fn test_composite_key_push() {
        let mut key = CompositeKey::new();
        key.push(42u64);
        key.push(String::from("test"));
        key.push(vec![1u8, 2, 3]);

        assert_eq!(key.len(), 3);
        assert!(!key.is_empty());
    }

    #[test]
    fn test_composite_key_roundtrip() {
        let mut key = CompositeKey::new();
        key.push(42u64);
        key.push(String::from("test"));
        key.push(vec![1u8, 2, 3]);

        let bytes = key.to_bytes();
        let restored = CompositeKey::from_bytes(&bytes).unwrap();

        assert_eq!(key.len(), restored.len());
        assert_eq!(key.parts(), restored.parts());
    }

    #[test]
    fn test_composite_key_get_part() {
        let mut key = CompositeKey::new();
        key.push(42u64);
        key.push(String::from("test"));

        assert!(key.get_part(0).is_some());
        assert!(key.get_part(1).is_some());
        assert!(key.get_part(2).is_none());
    }

    #[test]
    fn test_composite_key_ordering() {
        let mut k1 = CompositeKey::new();
        k1.push(1u64);
        k1.push(String::from("a"));

        let mut k2 = CompositeKey::new();
        k2.push(1u64);
        k2.push(String::from("b"));

        let mut k3 = CompositeKey::new();
        k3.push(2u64);
        k3.push(String::from("a"));

        assert!(k1 < k2);
        assert!(k2 < k3);
        assert!(k1 < k3);
    }

    #[test]
    fn test_composite_key_empty_roundtrip() {
        let key = CompositeKey::new();
        let bytes = key.to_bytes();
        let restored = CompositeKey::from_bytes(&bytes).unwrap();
        assert!(restored.is_empty());
    }

    #[test]
    fn test_composite_key_truncated_length() {
        let bytes = vec![0, 0, 0]; // Truncated length prefix
        let result = CompositeKey::from_bytes(&bytes);
        assert!(matches!(result, Err(IndexError::DeserializationError(_))));
    }

    #[test]
    fn test_composite_key_truncated_data() {
        let bytes = vec![10, 0, 0, 0, 1, 2, 3]; // Says 10 bytes but only 3 provided
        let result = CompositeKey::from_bytes(&bytes);
        assert!(matches!(result, Err(IndexError::DeserializationError(_))));
    }

    // ========================================================================
    // EntityLocation tests
    // ========================================================================

    #[test]
    fn test_entity_location_new() {
        let loc = EntityLocation::new(123, 45);
        assert_eq!(loc.page_id, 123);
        assert_eq!(loc.slot_num, 45);
    }

    #[test]
    fn test_entity_location_roundtrip() {
        let loc = EntityLocation::new(123456789, 12345);
        let bytes = loc.to_bytes();
        let restored = EntityLocation::from_bytes(&bytes).unwrap();

        assert_eq!(loc.page_id, restored.page_id);
        assert_eq!(loc.slot_num, restored.slot_num);
    }

    #[test]
    fn test_entity_location_serialized_size() {
        let loc = EntityLocation::new(1, 1);
        assert_eq!(loc.to_bytes().len(), EntityLocation::SERIALIZED_SIZE);
    }

    #[test]
    fn test_entity_location_display() {
        let loc = EntityLocation::new(100, 42);
        assert_eq!(loc.to_string(), "100:42");
    }

    #[test]
    fn test_entity_location_invalid_length() {
        let bytes = vec![1, 2, 3, 4, 5]; // Only 5 bytes, need 10
        let result = EntityLocation::from_bytes(&bytes);
        assert!(matches!(result, Err(IndexError::DeserializationError(_))));
    }

    #[test]
    fn test_entity_location_serialization() {
        let loc = EntityLocation::new(100, 42);
        let json = serde_json::to_string(&loc).unwrap();
        let restored: EntityLocation = serde_json::from_str(&json).unwrap();
        assert_eq!(loc, restored);
    }

    #[test]
    fn test_entity_location_hash() {
        use std::collections::HashSet;

        let mut set = HashSet::new();
        set.insert(EntityLocation::new(1, 1));
        set.insert(EntityLocation::new(1, 2));
        set.insert(EntityLocation::new(2, 1));

        assert_eq!(set.len(), 3);
        assert!(set.contains(&EntityLocation::new(1, 1)));
    }
}
