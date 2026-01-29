//! GIN index structure and supporting types.
//!
//! This module implements the core data structures for GIN indexing:
//! - [`PropertyPath`] - A path to a property within a component
//! - [`PropertyValue`] - An indexable value extracted from JSON
//! - [`GinKey`] - A composite key combining path and value
//! - [`PostingList`] - A list of entity IDs for a key
//! - [`GinIndex`] - The main inverted index structure
//! - [`JsonExtractor`] - Utility for extracting indexable values from JSON
//!
//! # Implementation: TICKET-06-010

use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};

use parking_lot::RwLock;
use roaring::RoaringBitmap;
use serde_json::Value as JsonValue;

use crate::traits::{IndexError, IndexKey, IndexValue};

/// Component ID type.
pub type ComponentId = u32;

/// Entity ID type.
pub type EntityId = u64;

/// A property path within a component.
///
/// Represents the location of a value within a component's JSON structure.
/// For example, `position.x` would be represented as segments `["position", "x"]`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PropertyPath {
    /// The component this property belongs to.
    pub component_id: ComponentId,
    /// Path segments (e.g., `["position", "x"]` for `position.x`).
    pub segments: Vec<String>,
}

impl PropertyPath {
    /// Create a new property path.
    pub fn new(component_id: ComponentId, segments: Vec<String>) -> Self {
        Self {
            component_id,
            segments,
        }
    }

    /// Create a property path from a dot-separated string.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let path = PropertyPath::from_str(1, "position.x");
    /// assert_eq!(path.segments, vec!["position", "x"]);
    /// ```
    pub fn from_str(component_id: ComponentId, path: &str) -> Self {
        let segments: Vec<String> = if path.is_empty() {
            Vec::new()
        } else {
            path.split('.').map(String::from).collect()
        };
        Self {
            component_id,
            segments,
        }
    }

    /// Get the full path as a dot-separated string.
    pub fn path_string(&self) -> String {
        self.segments.join(".")
    }

    /// Check if this path is a prefix of another path.
    pub fn is_prefix_of(&self, other: &PropertyPath) -> bool {
        if self.component_id != other.component_id {
            return false;
        }
        if self.segments.len() > other.segments.len() {
            return false;
        }
        self.segments
            .iter()
            .zip(other.segments.iter())
            .all(|(a, b)| a == b)
    }

    /// Get the depth of this path (number of segments).
    pub fn depth(&self) -> usize {
        self.segments.len()
    }

    /// Serialize for storage.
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

    /// Deserialize from bytes.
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

        Ok(Self {
            component_id,
            segments,
        })
    }
}

impl fmt::Display for PropertyPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.component_id, self.path_string())
    }
}

/// Wrapper for f64 that implements Ord.
///
/// Uses `f64::total_cmp` for consistent ordering of floats including NaN.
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

impl Hash for OrderedFloat {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

impl From<f64> for OrderedFloat {
    fn from(f: f64) -> Self {
        Self(f)
    }
}

impl fmt::Display for OrderedFloat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A value extracted from JSON for indexing.
///
/// Represents scalar values that can be indexed. Arrays and objects
/// are not directly indexable but their elements/properties are.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PropertyValue {
    /// JSON null value.
    Null,
    /// Boolean value.
    Bool(bool),
    /// Integer value (i64).
    Integer(i64),
    /// Floating-point value.
    Float(OrderedFloat),
    /// String value.
    String(String),
}

impl PropertyValue {
    /// Create from a JSON value.
    ///
    /// Returns `None` for arrays and objects, which cannot be directly indexed.
    pub fn from_json(value: &JsonValue) -> Option<Self> {
        match value {
            JsonValue::Null => Some(PropertyValue::Null),
            JsonValue::Bool(b) => Some(PropertyValue::Bool(*b)),
            JsonValue::Number(n) => n
                .as_i64()
                .map(PropertyValue::Integer)
                .or_else(|| n.as_f64().map(|f| PropertyValue::Float(OrderedFloat(f)))),
            JsonValue::String(s) => Some(PropertyValue::String(s.clone())),
            JsonValue::Array(_) | JsonValue::Object(_) => None,
        }
    }

    /// Get the type name of this value.
    pub fn type_name(&self) -> &'static str {
        match self {
            PropertyValue::Null => "null",
            PropertyValue::Bool(_) => "bool",
            PropertyValue::Integer(_) => "integer",
            PropertyValue::Float(_) => "float",
            PropertyValue::String(_) => "string",
        }
    }

    /// Serialize to bytes.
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

    /// Deserialize from bytes.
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
                    data[1..9].try_into().unwrap(),
                )))
            }
            3 => {
                if data.len() < 9 {
                    return Err(IndexError::DeserializationError("Truncated float".into()));
                }
                Ok(PropertyValue::Float(OrderedFloat(f64::from_le_bytes(
                    data[1..9].try_into().unwrap(),
                ))))
            }
            4 => {
                if data.len() < 5 {
                    return Err(IndexError::DeserializationError("Truncated string".into()));
                }
                let len = u32::from_le_bytes(data[1..5].try_into().unwrap()) as usize;
                if data.len() < 5 + len {
                    return Err(IndexError::DeserializationError(
                        "Truncated string data".into(),
                    ));
                }
                let s = String::from_utf8(data[5..5 + len].to_vec())
                    .map_err(|e| IndexError::DeserializationError(e.to_string()))?;
                Ok(PropertyValue::String(s))
            }
            _ => Err(IndexError::DeserializationError(
                "Unknown value type".into(),
            )),
        }
    }
}

impl fmt::Display for PropertyValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PropertyValue::Null => write!(f, "null"),
            PropertyValue::Bool(b) => write!(f, "{}", b),
            PropertyValue::Integer(i) => write!(f, "{}", i),
            PropertyValue::Float(fl) => write!(f, "{}", fl.0),
            PropertyValue::String(s) => write!(f, "\"{}\"", s),
        }
    }
}

/// A complete GIN key: path + value.
///
/// This is the key used in the inverted index. It combines the property
/// path (where the value is located) with the actual value.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GinKey {
    /// The property path.
    pub path: PropertyPath,
    /// The property value.
    pub value: PropertyValue,
}

impl GinKey {
    /// Create a new GIN key.
    pub fn new(path: PropertyPath, value: PropertyValue) -> Self {
        Self { path, value }
    }

    /// Serialize to bytes (inherent method).
    pub fn to_key_bytes(&self) -> Vec<u8> {
        let path_bytes = self.path.to_bytes();
        let value_bytes = self.value.to_bytes();

        let mut buf = Vec::with_capacity(4 + path_bytes.len() + value_bytes.len());
        buf.extend_from_slice(&(path_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(&path_bytes);
        buf.extend_from_slice(&value_bytes);
        buf
    }

    /// Deserialize from bytes (inherent method).
    pub fn from_key_bytes(data: &[u8]) -> Result<Self, IndexError> {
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

impl fmt::Display for GinKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}={}", self.path, self.value)
    }
}

impl IndexKey for GinKey {
    fn to_bytes(&self) -> Vec<u8> {
        self.to_key_bytes()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        Self::from_key_bytes(bytes)
    }
}

/// A posting list: a collection of entity IDs that share a property value.
///
/// Uses RoaringBitmap for efficient storage and set operations.
#[derive(Debug, Clone)]
pub struct PostingList {
    /// Entity IDs with this property value.
    entities: RoaringBitmap,
}

impl PostingList {
    /// Create a new empty posting list.
    pub fn new() -> Self {
        Self {
            entities: RoaringBitmap::new(),
        }
    }

    /// Create a posting list from an existing bitmap.
    pub fn from_bitmap(bitmap: RoaringBitmap) -> Self {
        Self { entities: bitmap }
    }

    /// Add an entity ID to the posting list.
    ///
    /// Returns `true` if the entity was added, `false` if it was already present
    /// or if the entity ID exceeds u32::MAX.
    pub fn add(&mut self, entity_id: EntityId) -> bool {
        if entity_id <= u32::MAX as u64 {
            self.entities.insert(entity_id as u32)
        } else {
            false
        }
    }

    /// Remove an entity ID from the posting list.
    ///
    /// Returns `true` if the entity was removed, `false` if it was not present
    /// or if the entity ID exceeds u32::MAX.
    pub fn remove(&mut self, entity_id: EntityId) -> bool {
        if entity_id <= u32::MAX as u64 {
            self.entities.remove(entity_id as u32)
        } else {
            false
        }
    }

    /// Check if an entity ID is in the posting list.
    pub fn contains(&self, entity_id: EntityId) -> bool {
        if entity_id <= u32::MAX as u64 {
            self.entities.contains(entity_id as u32)
        } else {
            false
        }
    }

    /// Get the number of entities in the posting list.
    pub fn len(&self) -> u64 {
        self.entities.len()
    }

    /// Check if the posting list is empty.
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Iterate over entity IDs.
    pub fn iter(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.entities.iter().map(|id| id as EntityId)
    }

    /// Get a reference to the underlying bitmap.
    pub fn bitmap(&self) -> &RoaringBitmap {
        &self.entities
    }

    /// Consume and return the underlying bitmap.
    pub fn into_bitmap(self) -> RoaringBitmap {
        self.entities
    }

    /// Compute intersection with another posting list.
    pub fn intersection(&self, other: &PostingList) -> PostingList {
        PostingList {
            entities: &self.entities & &other.entities,
        }
    }

    /// Compute union with another posting list.
    pub fn union(&self, other: &PostingList) -> PostingList {
        PostingList {
            entities: &self.entities | &other.entities,
        }
    }

    /// Serialize to bytes (inherent method).
    pub fn to_posting_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        self.entities.serialize_into(&mut buf).unwrap();
        buf
    }

    /// Deserialize from bytes (inherent method).
    pub fn from_posting_bytes(data: &[u8]) -> Result<Self, IndexError> {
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
        self.to_posting_bytes()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        Self::from_posting_bytes(bytes)
    }
}

impl PartialEq for PostingList {
    fn eq(&self, other: &Self) -> bool {
        self.entities == other.entities
    }
}

impl Eq for PostingList {}

/// GIN index statistics.
#[derive(Debug, Clone, Default)]
pub struct GinStats {
    /// Number of distinct keys (path + value combinations).
    pub distinct_keys: u64,
    /// Total number of postings across all lists.
    pub total_postings: u64,
    /// Number of indexed paths.
    pub indexed_paths: usize,
    /// Number of indexed components.
    pub indexed_components: usize,
}

impl GinStats {
    /// Get the average posting list size.
    pub fn avg_posting_list_size(&self) -> f64 {
        if self.distinct_keys == 0 {
            0.0
        } else {
            self.total_postings as f64 / self.distinct_keys as f64
        }
    }
}

/// The GIN index structure.
///
/// An inverted index that maps property values to entity IDs, enabling
/// fast lookups of entities by their property values.
pub struct GinIndex {
    /// Name of this index.
    name: String,
    /// Component IDs this index covers.
    components: Vec<ComponentId>,
    /// Property paths to index (empty means all paths).
    indexed_paths: Vec<PropertyPath>,
    /// The inverted index: GIN key -> posting list.
    entries: RwLock<HashMap<GinKey, PostingList>>,
    /// Statistics.
    stats: RwLock<GinStats>,
}

impl GinIndex {
    /// Create a new GIN index.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            components: Vec::new(),
            indexed_paths: Vec::new(),
            entries: RwLock::new(HashMap::new()),
            stats: RwLock::new(GinStats::default()),
        }
    }

    /// Get the name of this index.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Add a component to be indexed.
    pub fn add_component(&mut self, component_id: ComponentId) {
        if !self.components.contains(&component_id) {
            self.components.push(component_id);
            self.stats.write().indexed_components = self.components.len();
        }
    }

    /// Get the indexed components.
    pub fn components(&self) -> &[ComponentId] {
        &self.components
    }

    /// Add a specific property path to index.
    ///
    /// If no paths are added, all paths are indexed.
    pub fn add_path(&mut self, path: PropertyPath) {
        if !self.indexed_paths.contains(&path) {
            self.indexed_paths.push(path);
            self.stats.write().indexed_paths = self.indexed_paths.len();
        }
    }

    /// Get the indexed paths.
    pub fn indexed_paths(&self) -> &[PropertyPath] {
        &self.indexed_paths
    }

    /// Check if a path should be indexed.
    ///
    /// Returns `true` if no specific paths are configured (all paths indexed)
    /// or if the path is in the indexed paths list.
    pub fn should_index(&self, path: &PropertyPath) -> bool {
        self.indexed_paths.is_empty() || self.indexed_paths.contains(path)
    }

    /// Insert an entity's property into the index.
    ///
    /// Returns `true` if the entity was added to the posting list.
    pub fn insert(&self, entity_id: EntityId, path: PropertyPath, value: PropertyValue) -> bool {
        let key = GinKey::new(path, value);

        let mut entries = self.entries.write();
        let posting = entries.entry(key).or_default();
        let added = posting.add(entity_id);

        if added {
            self.stats.write().total_postings += 1;
        }

        added
    }

    /// Remove an entity's property from the index.
    ///
    /// Returns `true` if the entity was removed from the posting list.
    pub fn remove(&self, entity_id: EntityId, path: PropertyPath, value: PropertyValue) -> bool {
        let key = GinKey::new(path, value);

        let mut entries = self.entries.write();
        if let Some(posting) = entries.get_mut(&key) {
            let removed = posting.remove(entity_id);

            // Remove empty posting lists
            if posting.is_empty() {
                entries.remove(&key);
            }

            // Release entries lock before acquiring stats lock
            drop(entries);

            if removed {
                let mut stats = self.stats.write();
                stats.total_postings = stats.total_postings.saturating_sub(1);
            }

            removed
        } else {
            false
        }
    }

    /// Look up entities with a specific property value.
    ///
    /// Returns a clone of the posting list, or `None` if no entities match.
    pub fn lookup(&self, path: &PropertyPath, value: &PropertyValue) -> Option<PostingList> {
        let key = GinKey::new(path.clone(), value.clone());
        let entries = self.entries.read();
        entries.get(&key).cloned()
    }

    /// Get all entities that have any value for a property path.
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

    /// Get all distinct values for a property path.
    pub fn distinct_values(&self, path: &PropertyPath) -> Vec<PropertyValue> {
        let entries = self.entries.read();
        entries
            .keys()
            .filter(|k| &k.path == path)
            .map(|k| k.value.clone())
            .collect()
    }

    /// Get all keys in the index.
    pub fn keys(&self) -> Vec<GinKey> {
        let entries = self.entries.read();
        entries.keys().cloned().collect()
    }

    /// Get the number of distinct keys.
    pub fn key_count(&self) -> usize {
        self.entries.read().len()
    }

    /// Check if the index is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.read().is_empty()
    }

    /// Clear all entries from the index.
    pub fn clear(&self) {
        self.entries.write().clear();
        let mut stats = self.stats.write();
        stats.distinct_keys = 0;
        stats.total_postings = 0;
    }

    /// Get statistics about the index.
    pub fn stats(&self) -> GinStats {
        let entries = self.entries.read();
        let mut stats = self.stats.read().clone();
        stats.distinct_keys = entries.len() as u64;
        stats
    }
}

impl fmt::Debug for GinIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GinIndex")
            .field("name", &self.name)
            .field("components", &self.components)
            .field("indexed_paths", &self.indexed_paths)
            .field("key_count", &self.key_count())
            .finish()
    }
}

/// Extract indexable values from a JSON document.
///
/// Traverses a JSON structure and extracts all scalar values with their paths.
#[derive(Debug, Clone)]
pub struct JsonExtractor {
    /// Maximum depth to traverse.
    max_depth: usize,
    /// Whether to index array elements.
    index_arrays: bool,
}

impl JsonExtractor {
    /// Create a new JSON extractor with default settings.
    pub fn new() -> Self {
        Self {
            max_depth: 10,
            index_arrays: true,
        }
    }

    /// Set the maximum traversal depth.
    pub fn with_max_depth(mut self, depth: usize) -> Self {
        self.max_depth = depth;
        self
    }

    /// Set whether to index array elements.
    pub fn with_index_arrays(mut self, index: bool) -> Self {
        self.index_arrays = index;
        self
    }

    /// Get the maximum depth setting.
    pub fn max_depth(&self) -> usize {
        self.max_depth
    }

    /// Get whether array indexing is enabled.
    pub fn index_arrays(&self) -> bool {
        self.index_arrays
    }

    /// Extract all indexable path-value pairs from a JSON value.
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

    /// Extract all indexable values and insert them into a GIN index.
    pub fn index_json(&self, index: &GinIndex, entity_id: EntityId, component_id: ComponentId, json: &JsonValue) {
        for (path, value) in self.extract(component_id, json) {
            if index.should_index(&path) {
                index.insert(entity_id, path, value);
            }
        }
    }
}

impl Default for JsonExtractor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // =========================================================================
    // PropertyPath Tests
    // =========================================================================

    #[test]
    fn test_property_path_new() {
        let path = PropertyPath::new(1, vec!["position".into(), "x".into()]);
        assert_eq!(path.component_id, 1);
        assert_eq!(path.segments, vec!["position", "x"]);
    }

    #[test]
    fn test_property_path_from_str() {
        let path = PropertyPath::from_str(1, "position.x");
        assert_eq!(path.component_id, 1);
        assert_eq!(path.segments, vec!["position", "x"]);
    }

    #[test]
    fn test_property_path_from_str_empty() {
        let path = PropertyPath::from_str(1, "");
        assert_eq!(path.component_id, 1);
        assert!(path.segments.is_empty());
    }

    #[test]
    fn test_property_path_from_str_single() {
        let path = PropertyPath::from_str(1, "name");
        assert_eq!(path.segments, vec!["name"]);
    }

    #[test]
    fn test_property_path_string() {
        let path = PropertyPath::from_str(1, "position.x");
        assert_eq!(path.path_string(), "position.x");
    }

    #[test]
    fn test_property_path_depth() {
        let path = PropertyPath::from_str(1, "a.b.c.d");
        assert_eq!(path.depth(), 4);
    }

    #[test]
    fn test_property_path_is_prefix() {
        let prefix = PropertyPath::from_str(1, "position");
        let full = PropertyPath::from_str(1, "position.x");
        let other = PropertyPath::from_str(2, "position.x");

        assert!(prefix.is_prefix_of(&full));
        assert!(!full.is_prefix_of(&prefix));
        assert!(!prefix.is_prefix_of(&other)); // Different component
    }

    #[test]
    fn test_property_path_serialization() {
        let path = PropertyPath::from_str(42, "nested.path.value");
        let bytes = path.to_bytes();
        let restored = PropertyPath::from_bytes(&bytes).unwrap();
        assert_eq!(path, restored);
    }

    #[test]
    fn test_property_path_display() {
        let path = PropertyPath::from_str(1, "position.x");
        assert_eq!(format!("{}", path), "1:position.x");
    }

    // =========================================================================
    // OrderedFloat Tests
    // =========================================================================

    #[test]
    fn test_ordered_float_eq() {
        let a = OrderedFloat(1.0);
        let b = OrderedFloat(1.0);
        assert_eq!(a, b);
    }

    #[test]
    fn test_ordered_float_ord() {
        let a = OrderedFloat(1.0);
        let b = OrderedFloat(2.0);
        assert!(a < b);
    }

    #[test]
    fn test_ordered_float_nan() {
        let nan = OrderedFloat(f64::NAN);
        let one = OrderedFloat(1.0);
        // NaN should be ordered consistently
        assert!(nan > one || nan < one || nan == nan);
    }

    // =========================================================================
    // PropertyValue Tests
    // =========================================================================

    #[test]
    fn test_property_value_from_json_null() {
        let json = json!(null);
        let value = PropertyValue::from_json(&json).unwrap();
        assert_eq!(value, PropertyValue::Null);
    }

    #[test]
    fn test_property_value_from_json_bool() {
        let json = json!(true);
        let value = PropertyValue::from_json(&json).unwrap();
        assert_eq!(value, PropertyValue::Bool(true));
    }

    #[test]
    fn test_property_value_from_json_integer() {
        let json = json!(42);
        let value = PropertyValue::from_json(&json).unwrap();
        assert_eq!(value, PropertyValue::Integer(42));
    }

    #[test]
    fn test_property_value_from_json_float() {
        let json = json!(3.14);
        let value = PropertyValue::from_json(&json).unwrap();
        assert_eq!(value, PropertyValue::Float(OrderedFloat(3.14)));
    }

    #[test]
    fn test_property_value_from_json_string() {
        let json = json!("hello");
        let value = PropertyValue::from_json(&json).unwrap();
        assert_eq!(value, PropertyValue::String("hello".into()));
    }

    #[test]
    fn test_property_value_from_json_array() {
        let json = json!([1, 2, 3]);
        assert!(PropertyValue::from_json(&json).is_none());
    }

    #[test]
    fn test_property_value_from_json_object() {
        let json = json!({"key": "value"});
        assert!(PropertyValue::from_json(&json).is_none());
    }

    #[test]
    fn test_property_value_type_name() {
        assert_eq!(PropertyValue::Null.type_name(), "null");
        assert_eq!(PropertyValue::Bool(true).type_name(), "bool");
        assert_eq!(PropertyValue::Integer(1).type_name(), "integer");
        assert_eq!(PropertyValue::Float(OrderedFloat(1.0)).type_name(), "float");
        assert_eq!(PropertyValue::String("".into()).type_name(), "string");
    }

    #[test]
    fn test_property_value_serialization_all_types() {
        let values = vec![
            PropertyValue::Null,
            PropertyValue::Bool(true),
            PropertyValue::Bool(false),
            PropertyValue::Integer(42),
            PropertyValue::Integer(-100),
            PropertyValue::Float(OrderedFloat(3.14159)),
            PropertyValue::String("hello world".into()),
            PropertyValue::String("".into()),
        ];

        for v in values {
            let bytes = v.to_bytes();
            let restored = PropertyValue::from_bytes(&bytes).unwrap();
            assert_eq!(v, restored);
        }
    }

    #[test]
    fn test_property_value_display() {
        assert_eq!(format!("{}", PropertyValue::Null), "null");
        assert_eq!(format!("{}", PropertyValue::Bool(true)), "true");
        assert_eq!(format!("{}", PropertyValue::Integer(42)), "42");
        assert_eq!(format!("{}", PropertyValue::String("hi".into())), "\"hi\"");
    }

    // =========================================================================
    // GinKey Tests
    // =========================================================================

    #[test]
    fn test_gin_key_new() {
        let path = PropertyPath::from_str(1, "status");
        let value = PropertyValue::String("active".into());
        let key = GinKey::new(path.clone(), value.clone());

        assert_eq!(key.path, path);
        assert_eq!(key.value, value);
    }

    #[test]
    fn test_gin_key_serialization() {
        let path = PropertyPath::from_str(1, "nested.path");
        let value = PropertyValue::Integer(42);
        let key = GinKey::new(path, value);

        let bytes = key.to_key_bytes();
        let restored = GinKey::from_key_bytes(&bytes).unwrap();
        assert_eq!(key, restored);
    }

    #[test]
    fn test_gin_key_index_key_trait() {
        let path = PropertyPath::from_str(1, "test");
        let value = PropertyValue::Bool(true);
        let key = GinKey::new(path, value);

        let bytes = IndexKey::to_bytes(&key);
        let restored = GinKey::from_bytes(&bytes).unwrap();
        assert_eq!(key, restored);
    }

    #[test]
    fn test_gin_key_display() {
        let path = PropertyPath::from_str(1, "status");
        let value = PropertyValue::String("active".into());
        let key = GinKey::new(path, value);
        assert_eq!(format!("{}", key), "1:status=\"active\"");
    }

    // =========================================================================
    // PostingList Tests
    // =========================================================================

    #[test]
    fn test_posting_list_new() {
        let list = PostingList::new();
        assert!(list.is_empty());
        assert_eq!(list.len(), 0);
    }

    #[test]
    fn test_posting_list_add() {
        let mut list = PostingList::new();
        assert!(list.add(1));
        assert!(list.add(2));
        assert!(!list.add(1)); // Already present

        assert_eq!(list.len(), 2);
        assert!(list.contains(1));
        assert!(list.contains(2));
    }

    #[test]
    fn test_posting_list_remove() {
        let mut list = PostingList::new();
        list.add(1);
        list.add(2);

        assert!(list.remove(1));
        assert!(!list.remove(1)); // Already removed
        assert!(!list.contains(1));
        assert!(list.contains(2));
    }

    #[test]
    fn test_posting_list_iter() {
        let mut list = PostingList::new();
        list.add(1);
        list.add(3);
        list.add(5);

        let ids: Vec<_> = list.iter().collect();
        assert_eq!(ids, vec![1, 3, 5]);
    }

    #[test]
    fn test_posting_list_intersection() {
        let mut list1 = PostingList::new();
        list1.add(1);
        list1.add(2);
        list1.add(3);

        let mut list2 = PostingList::new();
        list2.add(2);
        list2.add(3);
        list2.add(4);

        let intersection = list1.intersection(&list2);
        let ids: Vec<_> = intersection.iter().collect();
        assert_eq!(ids, vec![2, 3]);
    }

    #[test]
    fn test_posting_list_union() {
        let mut list1 = PostingList::new();
        list1.add(1);
        list1.add(2);

        let mut list2 = PostingList::new();
        list2.add(2);
        list2.add(3);

        let union = list1.union(&list2);
        let ids: Vec<_> = union.iter().collect();
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn test_posting_list_serialization() {
        let mut list = PostingList::new();
        list.add(1);
        list.add(100);
        list.add(1000);

        let bytes = list.to_posting_bytes();
        let restored = PostingList::from_posting_bytes(&bytes).unwrap();
        assert_eq!(list, restored);
    }

    #[test]
    fn test_posting_list_large_ids() {
        let mut list = PostingList::new();
        // IDs up to u32::MAX should work
        assert!(list.add(u32::MAX as u64));
        assert!(list.contains(u32::MAX as u64));

        // IDs above u32::MAX should fail gracefully
        assert!(!list.add(u64::MAX));
        assert!(!list.contains(u64::MAX));
    }

    // =========================================================================
    // GinIndex Tests
    // =========================================================================

    #[test]
    fn test_gin_index_new() {
        let index = GinIndex::new("test_index");
        assert_eq!(index.name(), "test_index");
        assert!(index.is_empty());
    }

    #[test]
    fn test_gin_index_add_component() {
        let mut index = GinIndex::new("test");
        index.add_component(1);
        index.add_component(2);
        index.add_component(1); // Duplicate

        assert_eq!(index.components(), &[1, 2]);
    }

    #[test]
    fn test_gin_index_insert_lookup() {
        let index = GinIndex::new("test");
        let path = PropertyPath::from_str(1, "status");
        let value = PropertyValue::String("active".into());

        index.insert(1, path.clone(), value.clone());
        index.insert(2, path.clone(), value.clone());
        index.insert(3, path.clone(), PropertyValue::String("inactive".into()));

        let posting = index.lookup(&path, &value).unwrap();
        assert_eq!(posting.len(), 2);
        assert!(posting.contains(1));
        assert!(posting.contains(2));
        assert!(!posting.contains(3));
    }

    #[test]
    fn test_gin_index_remove() {
        let index = GinIndex::new("test");
        let path = PropertyPath::from_str(1, "status");
        let value = PropertyValue::String("active".into());

        index.insert(1, path.clone(), value.clone());
        index.insert(2, path.clone(), value.clone());

        assert!(index.remove(1, path.clone(), value.clone()));
        assert!(!index.remove(1, path.clone(), value.clone())); // Already removed

        let posting = index.lookup(&path, &value).unwrap();
        assert_eq!(posting.len(), 1);
        assert!(!posting.contains(1));
        assert!(posting.contains(2));
    }

    #[test]
    fn test_gin_index_remove_clears_empty() {
        let index = GinIndex::new("test");
        let path = PropertyPath::from_str(1, "status");
        let value = PropertyValue::String("active".into());

        index.insert(1, path.clone(), value.clone());
        index.remove(1, path.clone(), value.clone());

        assert!(index.lookup(&path, &value).is_none());
        assert!(index.is_empty());
    }

    #[test]
    fn test_gin_index_entities_with_path() {
        let index = GinIndex::new("test");
        let path = PropertyPath::from_str(1, "level");

        index.insert(1, path.clone(), PropertyValue::Integer(5));
        index.insert(2, path.clone(), PropertyValue::Integer(10));
        index.insert(3, path.clone(), PropertyValue::Integer(5));

        let entities = index.entities_with_path(&path);
        assert_eq!(entities.len(), 3);
        assert!(entities.contains(1));
        assert!(entities.contains(2));
        assert!(entities.contains(3));
    }

    #[test]
    fn test_gin_index_distinct_values() {
        let index = GinIndex::new("test");
        let path = PropertyPath::from_str(1, "level");

        index.insert(1, path.clone(), PropertyValue::Integer(5));
        index.insert(2, path.clone(), PropertyValue::Integer(10));
        index.insert(3, path.clone(), PropertyValue::Integer(5));

        let mut values = index.distinct_values(&path);
        values.sort();
        assert_eq!(values, vec![PropertyValue::Integer(5), PropertyValue::Integer(10)]);
    }

    #[test]
    fn test_gin_index_should_index() {
        let mut index = GinIndex::new("test");
        let path1 = PropertyPath::from_str(1, "indexed");
        let path2 = PropertyPath::from_str(1, "not_indexed");

        // No paths configured - all should be indexed
        assert!(index.should_index(&path1));
        assert!(index.should_index(&path2));

        // Add specific path
        index.add_path(path1.clone());

        // Now only indexed path should pass
        assert!(index.should_index(&path1));
        assert!(!index.should_index(&path2));
    }

    #[test]
    fn test_gin_index_clear() {
        let index = GinIndex::new("test");
        let path = PropertyPath::from_str(1, "test");

        index.insert(1, path.clone(), PropertyValue::Integer(1));
        index.insert(2, path.clone(), PropertyValue::Integer(2));

        assert_eq!(index.key_count(), 2);

        index.clear();

        assert!(index.is_empty());
        assert_eq!(index.key_count(), 0);
    }

    #[test]
    fn test_gin_index_stats() {
        let index = GinIndex::new("test");
        let path = PropertyPath::from_str(1, "level");

        index.insert(1, path.clone(), PropertyValue::Integer(5));
        index.insert(2, path.clone(), PropertyValue::Integer(10));
        index.insert(3, path.clone(), PropertyValue::Integer(5));

        let stats = index.stats();
        assert_eq!(stats.distinct_keys, 2);
        assert_eq!(stats.total_postings, 3);
    }

    // =========================================================================
    // JsonExtractor Tests
    // =========================================================================

    #[test]
    fn test_json_extractor_new() {
        let extractor = JsonExtractor::new();
        assert_eq!(extractor.max_depth(), 10);
        assert!(extractor.index_arrays());
    }

    #[test]
    fn test_json_extractor_simple_object() {
        let json = json!({
            "name": "Alice",
            "age": 30,
            "active": true
        });

        let extractor = JsonExtractor::new();
        let results = extractor.extract(1, &json);

        assert_eq!(results.len(), 3);

        // Check we got all the expected paths
        let paths: Vec<_> = results.iter().map(|(p, _)| p.path_string()).collect();
        assert!(paths.contains(&"name".to_string()));
        assert!(paths.contains(&"age".to_string()));
        assert!(paths.contains(&"active".to_string()));
    }

    #[test]
    fn test_json_extractor_nested_object() {
        let json = json!({
            "position": {
                "x": 100,
                "y": 200
            }
        });

        let extractor = JsonExtractor::new();
        let results = extractor.extract(1, &json);

        assert_eq!(results.len(), 2);

        let paths: Vec<_> = results.iter().map(|(p, _)| p.path_string()).collect();
        assert!(paths.contains(&"position.x".to_string()));
        assert!(paths.contains(&"position.y".to_string()));
    }

    #[test]
    fn test_json_extractor_array() {
        let json = json!({
            "items": ["sword", "shield", "potion"]
        });

        let extractor = JsonExtractor::new();
        let results = extractor.extract(1, &json);

        assert_eq!(results.len(), 3);

        let paths: Vec<_> = results.iter().map(|(p, _)| p.path_string()).collect();
        assert!(paths.contains(&"items.[0]".to_string()));
        assert!(paths.contains(&"items.[1]".to_string()));
        assert!(paths.contains(&"items.[2]".to_string()));
    }

    #[test]
    fn test_json_extractor_no_arrays() {
        let json = json!({
            "items": ["sword", "shield"],
            "name": "Player"
        });

        let extractor = JsonExtractor::new().with_index_arrays(false);
        let results = extractor.extract(1, &json);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0.path_string(), "name");
    }

    #[test]
    fn test_json_extractor_max_depth() {
        let json = json!({
            "a": {
                "b": {
                    "c": {
                        "d": 42
                    }
                }
            }
        });

        let extractor = JsonExtractor::new().with_max_depth(2);
        let results = extractor.extract(1, &json);

        // Should only reach depth 2, so no values extracted
        assert!(results.is_empty());
    }

    #[test]
    fn test_json_extractor_index_json() {
        let json = json!({
            "status": "active",
            "level": 10
        });

        let index = GinIndex::new("test");
        let extractor = JsonExtractor::new();

        extractor.index_json(&index, 1, 1, &json);

        let path = PropertyPath::from_str(1, "status");
        let value = PropertyValue::String("active".into());
        let posting = index.lookup(&path, &value).unwrap();
        assert!(posting.contains(1));
    }

    #[test]
    fn test_json_extractor_respects_index_paths() {
        let json = json!({
            "indexed": "yes",
            "not_indexed": "no"
        });

        let mut index = GinIndex::new("test");
        index.add_path(PropertyPath::from_str(1, "indexed"));

        let extractor = JsonExtractor::new();
        extractor.index_json(&index, 1, 1, &json);

        // Only indexed path should be in index
        let indexed_path = PropertyPath::from_str(1, "indexed");
        let not_indexed_path = PropertyPath::from_str(1, "not_indexed");

        assert!(index.lookup(&indexed_path, &PropertyValue::String("yes".into())).is_some());
        assert!(index.lookup(&not_indexed_path, &PropertyValue::String("no".into())).is_none());
    }

    // =========================================================================
    // Edge Cases and Error Handling
    // =========================================================================

    #[test]
    fn test_property_path_from_bytes_too_short() {
        let bytes = vec![0u8; 3];
        assert!(PropertyPath::from_bytes(&bytes).is_err());
    }

    #[test]
    fn test_property_value_from_bytes_empty() {
        assert!(PropertyValue::from_bytes(&[]).is_err());
    }

    #[test]
    fn test_property_value_from_bytes_unknown_type() {
        assert!(PropertyValue::from_bytes(&[255]).is_err());
    }

    #[test]
    fn test_gin_key_from_bytes_too_short() {
        assert!(GinKey::from_key_bytes(&[0, 0, 0]).is_err());
    }
}
