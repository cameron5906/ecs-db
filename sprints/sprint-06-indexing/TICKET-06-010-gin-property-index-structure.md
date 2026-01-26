# TICKET-06-010: GIN-Style Property Index Structure

## Summary
Implement a GIN (Generalized Inverted Index) style index structure for indexing JSON property values, enabling fast property-based queries.

## Priority
**Critical** - Enables property value queries

## Estimated Effort
**8 Story Points** (3-4 days)

## Dependencies
- TICKET-06-001 (Index Trait Definition)
- TICKET-06-002 (B-Tree Node Structure)

## Description

GIN indexes are inverted indexes optimized for values that can be decomposed into elements. In ECSdb, they index JSON properties so queries like "find all entities where component.property = value" are fast.

### Inverted Index Concept

```
Traditional Index:  entity_id -> { properties }
Inverted Index:     property_value -> { entity_ids }

Example:
Entity 1: { "status": "active", "level": 5 }
Entity 2: { "status": "idle", "level": 10 }
Entity 3: { "status": "active", "level": 5 }

GIN Index:
  "status:active" -> [1, 3]
  "status:idle" -> [2]
  "level:5" -> [1, 3]
  "level:10" -> [2]
```

### Key Structure

GIN keys encode: `component_id:property_path:value`

Example keys:
- `Position.x:100` -> entities where Position.x = 100
- `Player.name:Alice` -> entities where Player.name = "Alice"
- `Inventory.items[*]:sword` -> entities with "sword" in Inventory.items array

### Storage

The GIN index uses a B-Tree internally where:
- Keys are property path + value combinations
- Values are posting lists (entity ID lists)

## Technical Specification

### File Location
`ecsdb-index/src/gin/structure.rs`

### Implementation

```rust
use std::collections::HashMap;
use std::sync::Arc;
use roaring::RoaringBitmap;
use parking_lot::RwLock;
use serde_json::Value as JsonValue;

use crate::traits::{IndexError, IndexKey, IndexValue};

/// Component ID type
pub type ComponentId = u32;

/// Entity ID type
pub type EntityId = u64;

/// A property path within a component
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PropertyPath {
    /// The component this property belongs to
    pub component_id: ComponentId,
    /// Path segments (e.g., ["position", "x"] for position.x)
    pub segments: Vec<String>,
}

impl PropertyPath {
    pub fn new(component_id: ComponentId, segments: Vec<String>) -> Self {
        Self { component_id, segments }
    }

    pub fn from_str(component_id: ComponentId, path: &str) -> Self {
        let segments: Vec<String> = path.split('.').map(String::from).collect();
        Self { component_id, segments }
    }

    /// Get the full path as a string
    pub fn to_string(&self) -> String {
        self.segments.join(".")
    }

    /// Serialize for storage
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::new();

        // Component ID
        buf.extend_from_slice(&self.component_id.to_le_bytes());

        // Number of segments
        buf.extend_from_slice(&(self.segments.len() as u16).to_le_bytes());

        // Each segment with length prefix
        for segment in &self.segments {
            let bytes = segment.as_bytes();
            buf.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
            buf.extend_from_slice(bytes);
        }

        buf
    }

    /// Deserialize from bytes
    pub fn from_bytes(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 6 {
            return Err(IndexError::DeserializationError("Path too short".into()));
        }

        let component_id = u32::from_le_bytes(data[0..4].try_into().unwrap());
        let num_segments = u16::from_le_bytes(data[4..6].try_into().unwrap()) as usize;

        let mut offset = 6;
        let mut segments = Vec::with_capacity(num_segments);

        for _ in 0..num_segments {
            if offset + 2 > data.len() {
                return Err(IndexError::DeserializationError("Truncated path".into()));
            }

            let len = u16::from_le_bytes(data[offset..offset + 2].try_into().unwrap()) as usize;
            offset += 2;

            if offset + len > data.len() {
                return Err(IndexError::DeserializationError("Truncated segment".into()));
            }

            let segment = String::from_utf8(data[offset..offset + len].to_vec())
                .map_err(|e| IndexError::DeserializationError(e.to_string()))?;
            segments.push(segment);
            offset += len;
        }

        Ok(Self { component_id, segments })
    }
}

/// A value extracted from JSON for indexing
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PropertyValue {
    Null,
    Bool(bool),
    Integer(i64),
    Float(OrderedFloat),
    String(String),
}

/// Wrapper for f64 that implements Ord
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrderedFloat(pub f64);

impl Eq for OrderedFloat {}

impl PartialOrd for OrderedFloat {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrderedFloat {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl std::hash::Hash for OrderedFloat {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

impl PropertyValue {
    /// Create from JSON value
    pub fn from_json(value: &JsonValue) -> Option<Self> {
        match value {
            JsonValue::Null => Some(PropertyValue::Null),
            JsonValue::Bool(b) => Some(PropertyValue::Bool(*b)),
            JsonValue::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Some(PropertyValue::Integer(i))
                } else if let Some(f) = n.as_f64() {
                    Some(PropertyValue::Float(OrderedFloat(f)))
                } else {
                    None
                }
            }
            JsonValue::String(s) => Some(PropertyValue::String(s.clone())),
            _ => None, // Arrays and objects not directly indexable
        }
    }

    /// Serialize to bytes
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::new();

        match self {
            PropertyValue::Null => {
                buf.push(0);
            }
            PropertyValue::Bool(b) => {
                buf.push(1);
                buf.push(*b as u8);
            }
            PropertyValue::Integer(i) => {
                buf.push(2);
                buf.extend_from_slice(&i.to_le_bytes());
            }
            PropertyValue::Float(f) => {
                buf.push(3);
                buf.extend_from_slice(&f.0.to_le_bytes());
            }
            PropertyValue::String(s) => {
                buf.push(4);
                let bytes = s.as_bytes();
                buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                buf.extend_from_slice(bytes);
            }
        }

        buf
    }

    /// Deserialize from bytes
    pub fn from_bytes(data: &[u8]) -> Result<Self, IndexError> {
        if data.is_empty() {
            return Err(IndexError::DeserializationError("Empty value".into()));
        }

        match data[0] {
            0 => Ok(PropertyValue::Null),
            1 => {
                if data.len() < 2 {
                    return Err(IndexError::DeserializationError("Truncated bool".into()));
                }
                Ok(PropertyValue::Bool(data[1] != 0))
            }
            2 => {
                if data.len() < 9 {
                    return Err(IndexError::DeserializationError("Truncated integer".into()));
                }
                Ok(PropertyValue::Integer(i64::from_le_bytes(
                    data[1..9].try_into().unwrap()
                )))
            }
            3 => {
                if data.len() < 9 {
                    return Err(IndexError::DeserializationError("Truncated float".into()));
                }
                Ok(PropertyValue::Float(OrderedFloat(f64::from_le_bytes(
                    data[1..9].try_into().unwrap()
                ))))
            }
            4 => {
                if data.len() < 5 {
                    return Err(IndexError::DeserializationError("Truncated string".into()));
                }
                let len = u32::from_le_bytes(data[1..5].try_into().unwrap()) as usize;
                if data.len() < 5 + len {
                    return Err(IndexError::DeserializationError("Truncated string data".into()));
                }
                let s = String::from_utf8(data[5..5 + len].to_vec())
                    .map_err(|e| IndexError::DeserializationError(e.to_string()))?;
                Ok(PropertyValue::String(s))
            }
            _ => Err(IndexError::DeserializationError("Unknown value type".into())),
        }
    }
}

/// A complete GIN key: path + value
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GinKey {
    pub path: PropertyPath,
    pub value: PropertyValue,
}

impl GinKey {
    pub fn new(path: PropertyPath, value: PropertyValue) -> Self {
        Self { path, value }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let path_bytes = self.path.to_bytes();
        let value_bytes = self.value.to_bytes();

        let mut buf = Vec::with_capacity(4 + path_bytes.len() + value_bytes.len());
        buf.extend_from_slice(&(path_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(&path_bytes);
        buf.extend_from_slice(&value_bytes);
        buf
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, IndexError> {
        if data.len() < 4 {
            return Err(IndexError::DeserializationError("Key too short".into()));
        }

        let path_len = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
        if data.len() < 4 + path_len {
            return Err(IndexError::DeserializationError("Truncated key".into()));
        }

        let path = PropertyPath::from_bytes(&data[4..4 + path_len])?;
        let value = PropertyValue::from_bytes(&data[4 + path_len..])?;

        Ok(Self { path, value })
    }
}

impl IndexKey for GinKey {
    fn to_bytes(&self) -> Vec<u8> {
        GinKey::to_bytes(self)
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        GinKey::from_bytes(bytes)
    }
}

/// A posting list entry
#[derive(Debug, Clone)]
pub struct PostingList {
    /// Entity IDs with this property value
    entities: RoaringBitmap,
}

impl PostingList {
    pub fn new() -> Self {
        Self {
            entities: RoaringBitmap::new(),
        }
    }

    pub fn from_bitmap(bitmap: RoaringBitmap) -> Self {
        Self { entities: bitmap }
    }

    pub fn add(&mut self, entity_id: EntityId) -> bool {
        if entity_id <= u32::MAX as u64 {
            self.entities.insert(entity_id as u32)
        } else {
            false
        }
    }

    pub fn remove(&mut self, entity_id: EntityId) -> bool {
        if entity_id <= u32::MAX as u64 {
            self.entities.remove(entity_id as u32)
        } else {
            false
        }
    }

    pub fn contains(&self, entity_id: EntityId) -> bool {
        if entity_id <= u32::MAX as u64 {
            self.entities.contains(entity_id as u32)
        } else {
            false
        }
    }

    pub fn len(&self) -> u64 {
        self.entities.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.entities.iter().map(|id| id as EntityId)
    }

    pub fn bitmap(&self) -> &RoaringBitmap {
        &self.entities
    }

    pub fn into_bitmap(self) -> RoaringBitmap {
        self.entities
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        self.entities.serialize_into(&mut buf).unwrap();
        buf
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, IndexError> {
        let entities = RoaringBitmap::deserialize_from(data)
            .map_err(|e| IndexError::DeserializationError(e.to_string()))?;
        Ok(Self { entities })
    }
}

impl Default for PostingList {
    fn default() -> Self {
        Self::new()
    }
}

impl IndexValue for PostingList {
    fn to_bytes(&self) -> Vec<u8> {
        PostingList::to_bytes(self)
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        PostingList::from_bytes(bytes)
    }
}

/// The GIN index structure
pub struct GinIndex {
    /// Name of this index
    name: String,
    /// Component IDs this index covers
    components: Vec<ComponentId>,
    /// Property paths to index
    indexed_paths: Vec<PropertyPath>,
    /// The inverted index: GIN key -> posting list
    /// Using a simple HashMap for now; would use B-Tree for persistence
    entries: RwLock<HashMap<GinKey, PostingList>>,
    /// Statistics
    stats: RwLock<GinStats>,
}

impl GinIndex {
    /// Create a new GIN index
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            components: Vec::new(),
            indexed_paths: Vec::new(),
            entries: RwLock::new(HashMap::new()),
            stats: RwLock::new(GinStats::default()),
        }
    }

    /// Add a component to be indexed
    pub fn add_component(&mut self, component_id: ComponentId) {
        if !self.components.contains(&component_id) {
            self.components.push(component_id);
        }
    }

    /// Add a specific property path to index
    pub fn add_path(&mut self, path: PropertyPath) {
        if !self.indexed_paths.contains(&path) {
            self.indexed_paths.push(path);
        }
    }

    /// Check if a path should be indexed
    pub fn should_index(&self, path: &PropertyPath) -> bool {
        self.indexed_paths.is_empty() || self.indexed_paths.contains(path)
    }

    /// Insert an entity's property into the index
    pub fn insert(
        &self,
        entity_id: EntityId,
        path: PropertyPath,
        value: PropertyValue,
    ) -> bool {
        let key = GinKey::new(path, value);

        let mut entries = self.entries.write();
        let posting = entries.entry(key).or_insert_with(PostingList::new);
        let added = posting.add(entity_id);

        if added {
            let mut stats = self.stats.write();
            stats.total_postings += 1;
        }

        added
    }

    /// Remove an entity's property from the index
    pub fn remove(
        &self,
        entity_id: EntityId,
        path: PropertyPath,
        value: PropertyValue,
    ) -> bool {
        let key = GinKey::new(path, value);

        let mut entries = self.entries.write();
        if let Some(posting) = entries.get_mut(&key) {
            let removed = posting.remove(entity_id);

            if removed {
                let mut stats = self.stats.write();
                stats.total_postings = stats.total_postings.saturating_sub(1);
            }

            // Optionally remove empty posting lists
            if posting.is_empty() {
                entries.remove(&key);
            }

            removed
        } else {
            false
        }
    }

    /// Look up entities with a specific property value
    pub fn lookup(&self, path: &PropertyPath, value: &PropertyValue) -> Option<PostingList> {
        let key = GinKey::new(path.clone(), value.clone());
        let entries = self.entries.read();
        entries.get(&key).cloned()
    }

    /// Get all entities with any value for a property path
    pub fn entities_with_path(&self, path: &PropertyPath) -> RoaringBitmap {
        let entries = self.entries.read();
        let mut result = RoaringBitmap::new();

        for (key, posting) in entries.iter() {
            if &key.path == path {
                result |= posting.bitmap();
            }
        }

        result
    }

    /// Get all distinct values for a property path
    pub fn distinct_values(&self, path: &PropertyPath) -> Vec<PropertyValue> {
        let entries = self.entries.read();
        entries.keys()
            .filter(|k| &k.path == path)
            .map(|k| k.value.clone())
            .collect()
    }

    /// Get statistics
    pub fn stats(&self) -> GinStats {
        let entries = self.entries.read();
        let mut stats = self.stats.read().clone();
        stats.distinct_keys = entries.len() as u64;
        stats
    }
}

/// GIN index statistics
#[derive(Debug, Clone, Default)]
pub struct GinStats {
    /// Number of distinct keys
    pub distinct_keys: u64,
    /// Total number of postings across all lists
    pub total_postings: u64,
    /// Number of indexed paths
    pub indexed_paths: usize,
}

/// Extract indexable values from a JSON document
pub struct JsonExtractor {
    /// Maximum depth to traverse
    max_depth: usize,
    /// Whether to index array elements
    index_arrays: bool,
}

impl JsonExtractor {
    pub fn new() -> Self {
        Self {
            max_depth: 10,
            index_arrays: true,
        }
    }

    /// Extract all indexable path-value pairs from a JSON value
    pub fn extract(
        &self,
        component_id: ComponentId,
        json: &JsonValue,
    ) -> Vec<(PropertyPath, PropertyValue)> {
        let mut results = Vec::new();
        self.extract_recursive(component_id, json, Vec::new(), 0, &mut results);
        results
    }

    fn extract_recursive(
        &self,
        component_id: ComponentId,
        value: &JsonValue,
        path: Vec<String>,
        depth: usize,
        results: &mut Vec<(PropertyPath, PropertyValue)>,
    ) {
        if depth > self.max_depth {
            return;
        }

        match value {
            JsonValue::Object(map) => {
                for (key, val) in map {
                    let mut new_path = path.clone();
                    new_path.push(key.clone());
                    self.extract_recursive(component_id, val, new_path, depth + 1, results);
                }
            }
            JsonValue::Array(arr) if self.index_arrays => {
                for (i, val) in arr.iter().enumerate() {
                    let mut new_path = path.clone();
                    new_path.push(format!("[{}]", i));
                    self.extract_recursive(component_id, val, new_path, depth + 1, results);
                }
            }
            _ => {
                if let Some(pv) = PropertyValue::from_json(value) {
                    let pp = PropertyPath::new(component_id, path);
                    results.push((pp, pv));
                }
            }
        }
    }
}

impl Default for JsonExtractor {
    fn default() -> Self {
        Self::new()
    }
}
```

## Acceptance Criteria

1. **Key Structure**
   - [ ] PropertyPath encodes component + path
   - [ ] PropertyValue handles all JSON types
   - [ ] GinKey combines path and value
   - [ ] Serialization/deserialization works

2. **PostingList**
   - [ ] Efficient entity ID storage
   - [ ] Add/remove operations
   - [ ] Bitmap-based for fast operations

3. **GinIndex**
   - [ ] Insert/remove entries
   - [ ] Lookup by path+value
   - [ ] Get all entities with path
   - [ ] Get distinct values

4. **JsonExtractor**
   - [ ] Extracts all paths from JSON
   - [ ] Handles nested objects
   - [ ] Handles arrays

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_property_path() {
        let path = PropertyPath::from_str(1, "position.x");
        assert_eq!(path.component_id, 1);
        assert_eq!(path.segments, vec!["position", "x"]);

        let bytes = path.to_bytes();
        let restored = PropertyPath::from_bytes(&bytes).unwrap();
        assert_eq!(path, restored);
    }

    #[test]
    fn test_property_value_types() {
        let values = vec![
            PropertyValue::Null,
            PropertyValue::Bool(true),
            PropertyValue::Integer(42),
            PropertyValue::Float(OrderedFloat(3.14)),
            PropertyValue::String("hello".into()),
        ];

        for v in values {
            let bytes = v.to_bytes();
            let restored = PropertyValue::from_bytes(&bytes).unwrap();
            assert_eq!(v, restored);
        }
    }

    #[test]
    fn test_gin_insert_lookup() {
        let index = GinIndex::new("test");
        let path = PropertyPath::from_str(1, "status");
        let value = PropertyValue::String("active".into());

        index.insert(1, path.clone(), value.clone());
        index.insert(2, path.clone(), value.clone());

        let posting = index.lookup(&path, &value).unwrap();
        assert_eq!(posting.len(), 2);
        assert!(posting.contains(1));
        assert!(posting.contains(2));
    }

    #[test]
    fn test_json_extraction() {
        let json: JsonValue = serde_json::json!({
            "name": "Alice",
            "age": 30,
            "active": true
        });

        let extractor = JsonExtractor::new();
        let results = extractor.extract(1, &json);

        assert_eq!(results.len(), 3);
    }
}
```

## Dependencies

```toml
[dependencies]
roaring = "0.10"
serde_json = "1.0"
parking_lot = "0.12"
```

## Notes

- GIN keys are composite (path + value)
- RoaringBitmap used for efficient posting lists
- JsonExtractor handles recursive structure
- Array indexing optional for performance
