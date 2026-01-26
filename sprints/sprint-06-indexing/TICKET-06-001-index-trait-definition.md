# TICKET-06-001: Index Trait Definition

## Summary
Define the core Index trait that all index types (B-Tree, Bitmap, GIN) will implement, establishing a unified interface for index operations.

## Priority
**Critical** - Foundation for all index implementations

## Estimated Effort
**3 Story Points** (1-2 days)

## Dependencies
- Sprint 02 (Storage Core Types)

## Description

The Index trait defines the common interface for all index types in ECSdb. This abstraction allows the query executor to work with different index types uniformly while each index implementation can optimize for its specific use case.

### Index Types in ECSdb

| Index Type | Use Case | Data Structure |
|------------|----------|----------------|
| B-Tree | Primary key, property lookups | Balanced tree |
| Bitmap | Component membership | RoaringBitmap |
| GIN | JSON property values | Inverted index |
| Primary | Entity ID -> location | Hash/B-Tree |

### Key Operations

- **Insert**: Add a key-value pair
- **Delete**: Remove a key-value pair
- **Lookup**: Find value(s) for a key
- **Range**: Find values in a key range
- **Scan**: Iterate all entries

## Technical Specification

### File Location
`ecsdb-index/src/traits.rs`

### Data Structures

```rust
use std::fmt::Debug;
use std::ops::RangeBounds;

/// A key that can be used in an index
pub trait IndexKey: Clone + Ord + Debug + Send + Sync + 'static {
    /// Serialize the key to bytes for storage
    fn to_bytes(&self) -> Vec<u8>;

    /// Deserialize a key from bytes
    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError>;

    /// Get the size of the serialized key
    fn serialized_size(&self) -> usize {
        self.to_bytes().len()
    }
}

/// A value stored in an index
pub trait IndexValue: Clone + Debug + Send + Sync + 'static {
    /// Serialize the value to bytes
    fn to_bytes(&self) -> Vec<u8>;

    /// Deserialize a value from bytes
    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError>;
}

/// Common index operations
pub trait Index: Send + Sync {
    /// The key type for this index
    type Key: IndexKey;

    /// The value type for this index
    type Value: IndexValue;

    /// Iterator type for scans
    type Iter<'a>: Iterator<Item = (Self::Key, Self::Value)> + 'a
    where
        Self: 'a;

    /// Get the name of this index
    fn name(&self) -> &str;

    /// Get the type of this index
    fn index_type(&self) -> IndexType;

    /// Insert a key-value pair
    /// Returns the old value if the key already existed
    fn insert(&mut self, key: Self::Key, value: Self::Value) -> Result<Option<Self::Value>, IndexError>;

    /// Delete a key-value pair
    /// Returns the deleted value if it existed
    fn delete(&mut self, key: &Self::Key) -> Result<Option<Self::Value>, IndexError>;

    /// Look up a single key
    fn get(&self, key: &Self::Key) -> Result<Option<Self::Value>, IndexError>;

    /// Check if a key exists
    fn contains(&self, key: &Self::Key) -> Result<bool, IndexError> {
        Ok(self.get(key)?.is_some())
    }

    /// Range scan
    fn range<'a, R>(&'a self, range: R) -> Result<Self::Iter<'a>, IndexError>
    where
        R: RangeBounds<Self::Key>;

    /// Full scan of all entries
    fn scan<'a>(&'a self) -> Result<Self::Iter<'a>, IndexError>;

    /// Get the number of entries in the index
    fn len(&self) -> usize;

    /// Check if the index is empty
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Clear all entries
    fn clear(&mut self) -> Result<(), IndexError>;

    /// Get index statistics
    fn stats(&self) -> IndexStats;
}

/// Extension trait for indexes that support multi-value lookups
pub trait MultiValueIndex: Index {
    /// Iterator type for multi-value results
    type MultiIter<'a>: Iterator<Item = Self::Value> + 'a
    where
        Self: 'a;

    /// Get all values for a key (for non-unique indexes)
    fn get_all<'a>(&'a self, key: &Self::Key) -> Result<Self::MultiIter<'a>, IndexError>;

    /// Insert without replacing (for non-unique indexes)
    fn insert_non_unique(&mut self, key: Self::Key, value: Self::Value) -> Result<(), IndexError>;

    /// Delete a specific key-value pair (for non-unique indexes)
    fn delete_value(&mut self, key: &Self::Key, value: &Self::Value) -> Result<bool, IndexError>;
}

/// Extension trait for indexes that support bulk operations
pub trait BulkIndex: Index {
    /// Bulk insert multiple entries
    fn bulk_insert<I>(&mut self, entries: I) -> Result<usize, IndexError>
    where
        I: IntoIterator<Item = (Self::Key, Self::Value)>;

    /// Bulk delete multiple keys
    fn bulk_delete<I>(&mut self, keys: I) -> Result<usize, IndexError>
    where
        I: IntoIterator<Item = Self::Key>;
}

/// Extension trait for persistent indexes
pub trait PersistentIndex: Index {
    /// Flush changes to disk
    fn flush(&mut self) -> Result<(), IndexError>;

    /// Load index from disk
    fn load(&mut self) -> Result<(), IndexError>;

    /// Get the size on disk in bytes
    fn disk_size(&self) -> Result<u64, IndexError>;

    /// Check if there are pending changes
    fn is_dirty(&self) -> bool;
}

/// Types of indexes
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexType {
    /// B-Tree index for ordered data
    BTree,
    /// Hash index for equality lookups
    Hash,
    /// Bitmap index for set membership
    Bitmap,
    /// GIN (Generalized Inverted Index) for JSON properties
    Gin,
    /// Primary index for entity locations
    Primary,
}

impl IndexType {
    pub fn name(&self) -> &'static str {
        match self {
            IndexType::BTree => "btree",
            IndexType::Hash => "hash",
            IndexType::Bitmap => "bitmap",
            IndexType::Gin => "gin",
            IndexType::Primary => "primary",
        }
    }

    pub fn supports_range(&self) -> bool {
        matches!(self, IndexType::BTree | IndexType::Primary)
    }

    pub fn supports_ordering(&self) -> bool {
        matches!(self, IndexType::BTree)
    }
}

/// Statistics about an index
#[derive(Debug, Clone, Default)]
pub struct IndexStats {
    /// Number of entries
    pub entry_count: usize,
    /// Number of unique keys
    pub key_count: usize,
    /// Depth (for tree indexes)
    pub depth: Option<usize>,
    /// Number of nodes/pages
    pub node_count: usize,
    /// Memory usage in bytes
    pub memory_bytes: usize,
    /// Disk usage in bytes
    pub disk_bytes: Option<u64>,
    /// Load factor (fill ratio)
    pub load_factor: f64,
}

/// Errors from index operations
#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("Key not found")]
    KeyNotFound,

    #[error("Duplicate key: {0:?}")]
    DuplicateKey(String),

    #[error("Key too large: {size} bytes (max {max})")]
    KeyTooLarge { size: usize, max: usize },

    #[error("Value too large: {size} bytes (max {max})")]
    ValueTooLarge { size: usize, max: usize },

    #[error("Index is full")]
    IndexFull,

    #[error("Serialization error: {0}")]
    SerializationError(String),

    #[error("Deserialization error: {0}")]
    DeserializationError(String),

    #[error("I/O error: {0}")]
    IoError(String),

    #[error("Corruption detected: {0}")]
    Corruption(String),

    #[error("Index not found: {0}")]
    IndexNotFound(String),

    #[error("Operation not supported: {0}")]
    NotSupported(String),
}

/// Common implementations for basic key types
impl IndexKey for u64 {
    fn to_bytes(&self) -> Vec<u8> {
        self.to_be_bytes().to_vec()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        if bytes.len() != 8 {
            return Err(IndexError::DeserializationError(
                format!("Expected 8 bytes for u64, got {}", bytes.len())
            ));
        }
        Ok(u64::from_be_bytes(bytes.try_into().unwrap()))
    }

    fn serialized_size(&self) -> usize {
        8
    }
}

impl IndexValue for u64 {
    fn to_bytes(&self) -> Vec<u8> {
        self.to_le_bytes().to_vec()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        if bytes.len() != 8 {
            return Err(IndexError::DeserializationError(
                format!("Expected 8 bytes for u64, got {}", bytes.len())
            ));
        }
        Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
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

impl IndexValue for Vec<u8> {
    fn to_bytes(&self) -> Vec<u8> {
        self.clone()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        Ok(bytes.to_vec())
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

impl IndexValue for String {
    fn to_bytes(&self) -> Vec<u8> {
        self.as_bytes().to_vec()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        String::from_utf8(bytes.to_vec())
            .map_err(|e| IndexError::DeserializationError(e.to_string()))
    }
}

/// Composite key for multi-column indexes
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CompositeKey {
    parts: Vec<Vec<u8>>,
}

impl CompositeKey {
    pub fn new() -> Self {
        Self { parts: Vec::new() }
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self { parts: Vec::with_capacity(capacity) }
    }

    pub fn push<K: IndexKey>(&mut self, key: K) {
        self.parts.push(key.to_bytes());
    }

    pub fn parts(&self) -> &[Vec<u8>] {
        &self.parts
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

        // Length-prefixed encoding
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
                    "Truncated composite key".into()
                ));
            }

            let len = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
            offset += 4;

            if offset + len > bytes.len() {
                return Err(IndexError::DeserializationError(
                    "Truncated composite key part".into()
                ));
            }

            parts.push(bytes[offset..offset + len].to_vec());
            offset += len;
        }

        Ok(Self { parts })
    }
}

/// Type alias for entity ID in indexes
pub type EntityId = u64;

/// Type alias for component ID in indexes
pub type ComponentId = u32;

/// Location of an entity's data
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityLocation {
    pub page_id: u64,
    pub slot_num: u16,
}

impl IndexValue for EntityLocation {
    fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(10);
        buf.extend_from_slice(&self.page_id.to_le_bytes());
        buf.extend_from_slice(&self.slot_num.to_le_bytes());
        buf
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        if bytes.len() != 10 {
            return Err(IndexError::DeserializationError(
                format!("Expected 10 bytes for EntityLocation, got {}", bytes.len())
            ));
        }

        Ok(Self {
            page_id: u64::from_le_bytes(bytes[0..8].try_into().unwrap()),
            slot_num: u16::from_le_bytes(bytes[8..10].try_into().unwrap()),
        })
    }
}
```

## Status: 🟢 Complete

## Acceptance Criteria

1. **IndexKey Trait**
   - [x] Serialization to bytes
   - [x] Deserialization from bytes
   - [x] Implementations for u64, String, Vec<u8>
   - [x] CompositeKey for multi-column

2. **IndexValue Trait**
   - [x] Serialization to bytes
   - [x] Deserialization from bytes
   - [x] EntityLocation implementation

3. **Index Trait**
   - [x] CRUD operations defined
   - [x] Range scan interface
   - [x] Statistics interface
   - [x] Associated types for key, value, iterator

4. **Extension Traits**
   - [x] MultiValueIndex for non-unique indexes
   - [x] BulkIndex for batch operations
   - [x] PersistentIndex for disk-backed indexes

5. **IndexType Enum**
   - [x] All index types represented
   - [x] Capability queries (range, ordering)

## Implementation Notes
- 46 unit tests covering all traits and types
- Added implementations for i64, i32, u32 in addition to specified types
- Sign-bit flipping for signed integers ensures correct lexicographic ordering
- IndexType includes supports_multi_value() capability query

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_u64_key_serialization() {
        let key: u64 = 12345;
        let bytes = key.to_bytes();
        let restored = u64::from_bytes(&bytes).unwrap();
        assert_eq!(key, restored);
    }

    #[test]
    fn test_string_key_serialization() {
        let key = String::from("hello world");
        let bytes = key.to_bytes();
        let restored = String::from_bytes(&bytes).unwrap();
        assert_eq!(key, restored);
    }

    #[test]
    fn test_composite_key() {
        let mut key = CompositeKey::new();
        key.push(42u64);
        key.push(String::from("test"));
        key.push(vec![1u8, 2, 3]);

        let bytes = key.to_bytes();
        let restored = CompositeKey::from_bytes(&bytes).unwrap();

        assert_eq!(key.parts().len(), restored.parts().len());
        assert_eq!(key.parts()[0], restored.parts()[0]);
    }

    #[test]
    fn test_entity_location() {
        let loc = EntityLocation {
            page_id: 123456,
            slot_num: 42,
        };

        let bytes = loc.to_bytes();
        let restored = EntityLocation::from_bytes(&bytes).unwrap();

        assert_eq!(loc.page_id, restored.page_id);
        assert_eq!(loc.slot_num, restored.slot_num);
    }

    #[test]
    fn test_index_type_capabilities() {
        assert!(IndexType::BTree.supports_range());
        assert!(IndexType::BTree.supports_ordering());
        assert!(!IndexType::Hash.supports_range());
        assert!(!IndexType::Bitmap.supports_ordering());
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
}
```

## Dependencies

```toml
# In ecsdb-index/Cargo.toml
[dependencies]
thiserror = "1.0"
```

## Notes

- Big-endian encoding for keys ensures correct lexicographic ordering
- CompositeKey uses length-prefix encoding for variable-size parts
- Extension traits allow optional capabilities
- IndexStats provides common metrics across all index types
- EntityLocation is the primary value type linking indexes to storage
