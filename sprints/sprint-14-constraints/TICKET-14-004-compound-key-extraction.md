# TICKET-14-004: Compound Key Extraction

## Metadata
- **Sprint:** 14
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-14-001
- **Blocks:** TICKET-14-005, TICKET-14-006, TICKET-14-007

## Description
Implement key extraction logic that generates unique keys from component values based on constraint field specifications. For compound constraints, this involves extracting multiple field values and combining them into a single comparable key. The extraction must handle nested fields, null values, and maintain consistent ordering.

## Acceptance Criteria
- [ ] `KeyExtractor` for extracting values from components
- [ ] Support for nested field paths
- [ ] Consistent key encoding for comparison
- [ ] Null value handling (configurable)
- [ ] Support for various JSON value types
- [ ] Efficient extraction for batch operations
- [ ] Error handling for missing fields

## Technical Details

### Data Structures
```rust
use serde_json::Value as JsonValue;
use std::cmp::Ordering;

use crate::constraint::{ConstraintError, FieldPath, UniqueConstraint, UniqueFields};

/// Extracted key value from a component
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExtractedKey {
    /// Raw bytes of the extracted key
    bytes: Vec<u8>,
    /// Whether any field was null
    has_null: bool,
}

impl ExtractedKey {
    pub fn new(bytes: Vec<u8>, has_null: bool) -> Self {
        Self { bytes, has_null }
    }

    pub fn empty() -> Self {
        Self {
            bytes: Vec::new(),
            has_null: false,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    pub fn has_null(&self) -> bool {
        self.has_null
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

impl PartialOrd for ExtractedKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ExtractedKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.bytes.cmp(&other.bytes)
    }
}

/// Type tag for encoding values
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum TypeTag {
    Null = 0,
    Bool = 1,
    Number = 2,
    String = 3,
    Array = 4,
    Object = 5,
}

/// Key extractor for component values
pub struct KeyExtractor {
    /// Field paths to extract
    fields: UniqueFields,
    /// How to handle null values
    null_handling: NullHandling,
}

/// How to handle null values during extraction
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NullHandling {
    /// Treat nulls as equal (two nulls match)
    NullsEqual,
    /// Treat nulls as distinct (two nulls don't match)
    NullsDistinct,
    /// Reject null values entirely
    RejectNulls,
}

impl Default for NullHandling {
    fn default() -> Self {
        NullHandling::NullsDistinct
    }
}

impl KeyExtractor {
    /// Create a new extractor for a constraint
    pub fn new(constraint: &UniqueConstraint) -> Self {
        Self {
            fields: constraint.fields.clone(),
            null_handling: if constraint.nulls_equal {
                NullHandling::NullsEqual
            } else {
                NullHandling::NullsDistinct
            },
        }
    }

    /// Create an extractor for specific fields
    pub fn for_fields(fields: UniqueFields, null_handling: NullHandling) -> Self {
        Self {
            fields,
            null_handling,
        }
    }

    /// Extract a key from a JSON component value
    pub fn extract(&self, value: &JsonValue) -> Result<ExtractedKey, ConstraintError> {
        let mut key_bytes = Vec::new();
        let mut has_null = false;

        for field_path in &self.fields.fields {
            let field_value = self.extract_field(value, field_path)?;

            if field_value.is_null() {
                has_null = true;
                match self.null_handling {
                    NullHandling::RejectNulls => {
                        return Err(ConstraintError::InvalidFieldPath(format!(
                            "Null value not allowed for field '{}'",
                            field_path
                        )));
                    }
                    _ => {}
                }
            }

            self.encode_value(&field_value, &mut key_bytes);

            key_bytes.push(0xFF);
        }

        if !key_bytes.is_empty() {
            key_bytes.pop();
        }

        Ok(ExtractedKey::new(key_bytes, has_null))
    }

    /// Extract a key from raw bytes (assumes JSON encoding)
    pub fn extract_from_bytes(&self, bytes: &[u8]) -> Result<ExtractedKey, ConstraintError> {
        let value: JsonValue = serde_json::from_slice(bytes)
            .map_err(|e| ConstraintError::InvalidFieldPath(e.to_string()))?;
        self.extract(&value)
    }

    /// Extract a single field value following the path
    fn extract_field<'a>(
        &self,
        value: &'a JsonValue,
        path: &FieldPath,
    ) -> Result<&'a JsonValue, ConstraintError> {
        let mut current = value;

        for segment in &path.segments {
            match current {
                JsonValue::Object(map) => {
                    current = map.get(segment).ok_or_else(|| {
                        ConstraintError::InvalidFieldPath(format!(
                            "Field '{}' not found in path '{}'",
                            segment, path
                        ))
                    })?;
                }
                JsonValue::Array(arr) => {
                    let index: usize = segment.parse().map_err(|_| {
                        ConstraintError::InvalidFieldPath(format!(
                            "Invalid array index '{}' in path '{}'",
                            segment, path
                        ))
                    })?;
                    current = arr.get(index).ok_or_else(|| {
                        ConstraintError::InvalidFieldPath(format!(
                            "Array index {} out of bounds in path '{}'",
                            index, path
                        ))
                    })?;
                }
                _ => {
                    return Err(ConstraintError::InvalidFieldPath(format!(
                        "Cannot traverse into non-object/array value at '{}' in path '{}'",
                        segment, path
                    )));
                }
            }
        }

        Ok(current)
    }

    /// Encode a JSON value to bytes for comparison
    fn encode_value(&self, value: &JsonValue, output: &mut Vec<u8>) {
        match value {
            JsonValue::Null => {
                output.push(TypeTag::Null as u8);
            }
            JsonValue::Bool(b) => {
                output.push(TypeTag::Bool as u8);
                output.push(if *b { 1 } else { 0 });
            }
            JsonValue::Number(n) => {
                output.push(TypeTag::Number as u8);
                self.encode_number(n, output);
            }
            JsonValue::String(s) => {
                output.push(TypeTag::String as u8);
                self.encode_string(s, output);
            }
            JsonValue::Array(arr) => {
                output.push(TypeTag::Array as u8);
                self.encode_array(arr, output);
            }
            JsonValue::Object(obj) => {
                output.push(TypeTag::Object as u8);
                self.encode_object(obj, output);
            }
        }
    }

    /// Encode a number for comparison-preserving bytes
    fn encode_number(&self, n: &serde_json::Number, output: &mut Vec<u8>) {
        if let Some(i) = n.as_i64() {
            let adjusted = (i as u64).wrapping_add(i64::MAX as u64 + 1);
            output.extend_from_slice(&adjusted.to_be_bytes());
        } else if let Some(u) = n.as_u64() {
            let adjusted = u.wrapping_add(i64::MAX as u64 + 1);
            output.extend_from_slice(&adjusted.to_be_bytes());
        } else if let Some(f) = n.as_f64() {
            let bits = f.to_bits();
            let adjusted = if f >= 0.0 {
                bits ^ 0x8000_0000_0000_0000
            } else {
                !bits
            };
            output.extend_from_slice(&adjusted.to_be_bytes());
        }
    }

    /// Encode a string with length prefix
    fn encode_string(&self, s: &str, output: &mut Vec<u8>) {
        let bytes = s.as_bytes();
        output.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        for &b in bytes {
            if b == 0x00 {
                output.push(0x00);
                output.push(0x01);
            } else if b == 0xFF {
                output.push(0x00);
                output.push(0x02);
            } else {
                output.push(b);
            }
        }
    }

    /// Encode an array (for completeness, arrays in keys are unusual)
    fn encode_array(&self, arr: &[JsonValue], output: &mut Vec<u8>) {
        output.extend_from_slice(&(arr.len() as u32).to_be_bytes());
        for item in arr {
            self.encode_value(item, output);
        }
    }

    /// Encode an object (for completeness, objects in keys are unusual)
    fn encode_object(&self, obj: &serde_json::Map<String, JsonValue>, output: &mut Vec<u8>) {
        let mut keys: Vec<&String> = obj.keys().collect();
        keys.sort();

        output.extend_from_slice(&(keys.len() as u32).to_be_bytes());
        for key in keys {
            self.encode_string(key, output);
            self.encode_value(&obj[key], output);
        }
    }

    /// Get the fields this extractor uses
    pub fn fields(&self) -> &UniqueFields {
        &self.fields
    }
}

/// Batch key extraction for multiple components
pub struct BatchKeyExtractor {
    extractor: KeyExtractor,
}

impl BatchKeyExtractor {
    pub fn new(extractor: KeyExtractor) -> Self {
        Self { extractor }
    }

    /// Extract keys from multiple values
    pub fn extract_batch(
        &self,
        values: &[(&uuid::Uuid, &JsonValue)],
    ) -> Vec<(uuid::Uuid, Result<ExtractedKey, ConstraintError>)> {
        values
            .iter()
            .map(|(id, value)| (**id, self.extractor.extract(value)))
            .collect()
    }

    /// Extract keys from raw bytes
    pub fn extract_batch_bytes(
        &self,
        values: &[(&uuid::Uuid, &[u8])],
    ) -> Vec<(uuid::Uuid, Result<ExtractedKey, ConstraintError>)> {
        values
            .iter()
            .map(|(id, bytes)| (**id, self.extractor.extract_from_bytes(bytes)))
            .collect()
    }
}

/// Utility functions for key operations
pub mod key_utils {
    use super::*;

    /// Check if two keys are equal considering null handling
    pub fn keys_equal(a: &ExtractedKey, b: &ExtractedKey, null_handling: NullHandling) -> bool {
        if a.has_null() || b.has_null() {
            match null_handling {
                NullHandling::NullsEqual => a.bytes == b.bytes,
                NullHandling::NullsDistinct => false,
                NullHandling::RejectNulls => false,
            }
        } else {
            a.bytes == b.bytes
        }
    }

    /// Create a key from a simple string value
    pub fn key_from_string(s: &str) -> ExtractedKey {
        let mut bytes = vec![TypeTag::String as u8];
        bytes.extend_from_slice(&(s.len() as u32).to_be_bytes());
        bytes.extend_from_slice(s.as_bytes());
        ExtractedKey::new(bytes, false)
    }

    /// Create a null key
    pub fn null_key() -> ExtractedKey {
        ExtractedKey::new(vec![TypeTag::Null as u8], true)
    }
}
```

### Implementation Notes
- Type tags ensure different types don't collide
- Number encoding preserves sort order for comparisons
- String encoding escapes special bytes (0x00, 0xFF)
- Field separator (0xFF) distinguishes multi-field keys
- Nested field extraction follows JSON path segments
- Batch extraction improves throughput for bulk operations
- Null handling configurable per constraint

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/constraint/extract.rs` | Create | KeyExtractor implementation |
| `ecsdb-core/src/constraint/mod.rs` | Modify | Add extract module |

## Testing Requirements
- [ ] Unit tests for single field extraction
- [ ] Unit tests for compound field extraction
- [ ] Unit tests for nested field extraction
- [ ] Unit tests for null value handling
- [ ] Unit tests for all JSON value types
- [ ] Unit tests for key comparison ordering
- [ ] Unit tests for batch extraction
- [ ] Property tests for encoding/comparison invariants

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
