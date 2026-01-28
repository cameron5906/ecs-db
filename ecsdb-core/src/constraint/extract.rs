//! Key extraction for uniqueness constraints.
//!
//! This module provides utilities for extracting comparable keys from JSON
//! component values based on constraint field specifications.
//!
//! # Overview
//!
//! Key extraction converts JSON field values into byte sequences that can be
//! compared for equality. For compound constraints, multiple field values are
//! combined into a single key with field separators.
//!
//! # Example
//!
//! ```
//! use ecsdb_core::constraint::{UniqueConstraint, KeyExtractor};
//! use serde_json::json;
//!
//! let constraint = UniqueConstraint::on_field("User", "email");
//! let extractor = KeyExtractor::new(&constraint);
//!
//! let value = json!({"email": "test@example.com", "name": "Test"});
//! let key = extractor.extract(&value).unwrap();
//!
//! assert!(!key.is_empty());
//! assert!(!key.has_null());
//! ```

use serde_json::Value as JsonValue;
use std::cmp::Ordering;
use uuid::Uuid;

use super::{ConstraintError, FieldPath, UniqueConstraint, UniqueFields};

/// Extracted key value from a component.
///
/// Contains the encoded bytes of field values that can be compared for equality
/// and ordering. Tracks whether any field was null.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExtractedKey {
    /// Raw bytes of the extracted key.
    bytes: Vec<u8>,
    /// Whether any field was null.
    has_null: bool,
}

impl ExtractedKey {
    /// Create a new extracted key.
    pub fn new(bytes: Vec<u8>, has_null: bool) -> Self {
        Self { bytes, has_null }
    }

    /// Create an empty key.
    pub fn empty() -> Self {
        Self {
            bytes: Vec::new(),
            has_null: false,
        }
    }

    /// Get the key bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Consume self and return the bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Check if any field was null.
    pub fn has_null(&self) -> bool {
        self.has_null
    }

    /// Get the length of the key in bytes.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Check if the key is empty.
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

/// Type tag for encoding values.
///
/// These tags ensure different JSON types don't collide in key encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TypeTag {
    /// Null value.
    Null = 0,
    /// Boolean value.
    Bool = 1,
    /// Numeric value (integer or float).
    Number = 2,
    /// String value.
    String = 3,
    /// Array value.
    Array = 4,
    /// Object value.
    Object = 5,
}

impl TypeTag {
    /// Get the tag for a JSON value.
    pub fn for_value(value: &JsonValue) -> Self {
        match value {
            JsonValue::Null => TypeTag::Null,
            JsonValue::Bool(_) => TypeTag::Bool,
            JsonValue::Number(_) => TypeTag::Number,
            JsonValue::String(_) => TypeTag::String,
            JsonValue::Array(_) => TypeTag::Array,
            JsonValue::Object(_) => TypeTag::Object,
        }
    }
}

/// How to handle null values during extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NullHandling {
    /// Treat nulls as equal (two nulls match).
    NullsEqual,
    /// Treat nulls as distinct (two nulls don't match).
    #[default]
    NullsDistinct,
    /// Reject null values entirely.
    RejectNulls,
}

/// Key extractor for component values.
///
/// Extracts comparable keys from JSON component values based on field
/// specifications from a constraint.
pub struct KeyExtractor {
    /// Field paths to extract.
    fields: UniqueFields,
    /// How to handle null values.
    null_handling: NullHandling,
}

impl KeyExtractor {
    /// Create a new extractor for a constraint.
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

    /// Create an extractor for specific fields.
    pub fn for_fields(fields: UniqueFields, null_handling: NullHandling) -> Self {
        Self {
            fields,
            null_handling,
        }
    }

    /// Extract a key from a JSON component value.
    ///
    /// Traverses each field path and encodes the values into a comparable
    /// byte sequence.
    pub fn extract(&self, value: &JsonValue) -> Result<ExtractedKey, ConstraintError> {
        let mut key_bytes = Vec::new();
        let mut has_null = false;

        for (i, field_path) in self.fields.fields.iter().enumerate() {
            let field_value = self.extract_field(value, field_path)?;

            if field_value.is_null() {
                has_null = true;
                if self.null_handling == NullHandling::RejectNulls {
                    return Err(ConstraintError::NullNotAllowed(field_path.to_string()));
                }
            }

            self.encode_value(field_value, &mut key_bytes);

            // Add field separator between fields (not after last)
            if i < self.fields.fields.len() - 1 {
                key_bytes.push(0xFF);
            }
        }

        Ok(ExtractedKey::new(key_bytes, has_null))
    }

    /// Extract a key from raw JSON bytes.
    pub fn extract_from_bytes(&self, bytes: &[u8]) -> Result<ExtractedKey, ConstraintError> {
        let value: JsonValue = serde_json::from_slice(bytes)
            .map_err(|e| ConstraintError::InvalidFieldPath(e.to_string()))?;
        self.extract(&value)
    }

    /// Extract a single field value following the path.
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

    /// Encode a JSON value to bytes for comparison.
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

    /// Encode a number for comparison-preserving bytes.
    ///
    /// Uses a technique to make the byte representation sort correctly:
    /// - Integers are offset to make negatives sort before positives
    /// - Floats use IEEE 754 bit manipulation for correct ordering
    fn encode_number(&self, n: &serde_json::Number, output: &mut Vec<u8>) {
        if let Some(i) = n.as_i64() {
            // Offset to make negative numbers sort before positive
            let adjusted = (i as u64).wrapping_add(i64::MAX as u64 + 1);
            output.extend_from_slice(&adjusted.to_be_bytes());
        } else if let Some(u) = n.as_u64() {
            // Large u64 values that don't fit in i64
            let adjusted = u.wrapping_add(i64::MAX as u64 + 1);
            output.extend_from_slice(&adjusted.to_be_bytes());
        } else if let Some(f) = n.as_f64() {
            // IEEE 754 bit manipulation for correct float ordering
            let bits = f.to_bits();
            let adjusted = if f >= 0.0 {
                bits ^ 0x8000_0000_0000_0000
            } else {
                !bits
            };
            output.extend_from_slice(&adjusted.to_be_bytes());
        }
    }

    /// Encode a string with length prefix and escape sequences.
    ///
    /// Escapes 0x00 and 0xFF bytes to avoid conflicts with separators.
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

    /// Encode an array.
    fn encode_array(&self, arr: &[JsonValue], output: &mut Vec<u8>) {
        output.extend_from_slice(&(arr.len() as u32).to_be_bytes());
        for item in arr {
            self.encode_value(item, output);
        }
    }

    /// Encode an object with sorted keys for deterministic output.
    fn encode_object(&self, obj: &serde_json::Map<String, JsonValue>, output: &mut Vec<u8>) {
        let mut keys: Vec<&String> = obj.keys().collect();
        keys.sort();

        output.extend_from_slice(&(keys.len() as u32).to_be_bytes());
        for key in keys {
            self.encode_string(key, output);
            self.encode_value(&obj[key], output);
        }
    }

    /// Get the fields this extractor uses.
    pub fn fields(&self) -> &UniqueFields {
        &self.fields
    }

    /// Get the null handling mode.
    pub fn null_handling(&self) -> NullHandling {
        self.null_handling
    }
}

/// Batch key extraction for multiple components.
///
/// Provides efficient extraction for bulk operations.
pub struct BatchKeyExtractor {
    extractor: KeyExtractor,
}

impl BatchKeyExtractor {
    /// Create a new batch extractor.
    pub fn new(extractor: KeyExtractor) -> Self {
        Self { extractor }
    }

    /// Extract keys from multiple JSON values.
    ///
    /// Returns a vector of (entity_id, extraction_result) pairs.
    pub fn extract_batch(
        &self,
        values: &[(&Uuid, &JsonValue)],
    ) -> Vec<(Uuid, Result<ExtractedKey, ConstraintError>)> {
        values
            .iter()
            .map(|(id, value)| (**id, self.extractor.extract(value)))
            .collect()
    }

    /// Extract keys from raw JSON bytes.
    pub fn extract_batch_bytes(
        &self,
        values: &[(&Uuid, &[u8])],
    ) -> Vec<(Uuid, Result<ExtractedKey, ConstraintError>)> {
        values
            .iter()
            .map(|(id, bytes)| (**id, self.extractor.extract_from_bytes(bytes)))
            .collect()
    }

    /// Get a reference to the underlying extractor.
    pub fn extractor(&self) -> &KeyExtractor {
        &self.extractor
    }
}

/// Utility functions for key operations.
pub mod key_utils {
    use super::*;

    /// Check if two keys are equal considering null handling.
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

    /// Create a key from a simple string value.
    pub fn key_from_string(s: &str) -> ExtractedKey {
        let mut bytes = vec![TypeTag::String as u8];
        bytes.extend_from_slice(&(s.len() as u32).to_be_bytes());
        bytes.extend_from_slice(s.as_bytes());
        ExtractedKey::new(bytes, false)
    }

    /// Create a null key.
    pub fn null_key() -> ExtractedKey {
        ExtractedKey::new(vec![TypeTag::Null as u8], true)
    }

    /// Create a key from an integer.
    pub fn key_from_i64(n: i64) -> ExtractedKey {
        let mut bytes = vec![TypeTag::Number as u8];
        let adjusted = (n as u64).wrapping_add(i64::MAX as u64 + 1);
        bytes.extend_from_slice(&adjusted.to_be_bytes());
        ExtractedKey::new(bytes, false)
    }

    /// Create a key from a boolean.
    pub fn key_from_bool(b: bool) -> ExtractedKey {
        ExtractedKey::new(vec![TypeTag::Bool as u8, if b { 1 } else { 0 }], false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn create_extractor(fields: &[&str]) -> KeyExtractor {
        let unique_fields = if fields.len() == 1 {
            UniqueFields::single(fields[0])
        } else {
            UniqueFields::compound(fields.iter().map(|s| s.to_string()).collect())
        };
        KeyExtractor::for_fields(unique_fields, NullHandling::NullsDistinct)
    }

    #[test]
    fn test_extracted_key_empty() {
        let key = ExtractedKey::empty();
        assert!(key.is_empty());
        assert_eq!(key.len(), 0);
        assert!(!key.has_null());
    }

    #[test]
    fn test_extracted_key_ordering() {
        let k1 = ExtractedKey::new(vec![1, 2, 3], false);
        let k2 = ExtractedKey::new(vec![1, 2, 4], false);
        let k3 = ExtractedKey::new(vec![1, 2, 3], false);

        assert!(k1 < k2);
        assert!(k2 > k1);
        assert_eq!(k1, k3);
    }

    #[test]
    fn test_extract_simple_string() {
        let extractor = create_extractor(&["email"]);
        let value = json!({"email": "test@example.com"});

        let key = extractor.extract(&value).unwrap();

        assert!(!key.is_empty());
        assert!(!key.has_null());
    }

    #[test]
    fn test_extract_simple_number() {
        let extractor = create_extractor(&["age"]);
        let value = json!({"age": 25});

        let key = extractor.extract(&value).unwrap();

        assert!(!key.is_empty());
        assert!(!key.has_null());
    }

    #[test]
    fn test_extract_simple_boolean() {
        let extractor = create_extractor(&["active"]);
        let value = json!({"active": true});

        let key = extractor.extract(&value).unwrap();

        assert!(!key.is_empty());
        assert!(!key.has_null());
    }

    #[test]
    fn test_extract_null_value() {
        let extractor = create_extractor(&["email"]);
        let value = json!({"email": null});

        let key = extractor.extract(&value).unwrap();

        assert!(key.has_null());
    }

    #[test]
    fn test_extract_nested_field() {
        let extractor = create_extractor(&["address.city"]);
        let value = json!({
            "address": {
                "city": "New York",
                "zip": "10001"
            }
        });

        let key = extractor.extract(&value).unwrap();

        assert!(!key.is_empty());
    }

    #[test]
    fn test_extract_deeply_nested_field() {
        let extractor = create_extractor(&["user.profile.settings.theme"]);
        let value = json!({
            "user": {
                "profile": {
                    "settings": {
                        "theme": "dark"
                    }
                }
            }
        });

        let key = extractor.extract(&value).unwrap();

        assert!(!key.is_empty());
    }

    #[test]
    fn test_extract_array_index() {
        let extractor = create_extractor(&["items.0.name"]);
        let value = json!({
            "items": [
                {"name": "first"},
                {"name": "second"}
            ]
        });

        let key = extractor.extract(&value).unwrap();

        assert!(!key.is_empty());
    }

    #[test]
    fn test_extract_compound_key() {
        let extractor = create_extractor(&["first_name", "last_name"]);
        let value = json!({
            "first_name": "John",
            "last_name": "Doe"
        });

        let key = extractor.extract(&value).unwrap();

        assert!(!key.is_empty());
        // Should contain separator between fields
        assert!(key.as_bytes().contains(&0xFF));
    }

    #[test]
    fn test_extract_missing_field_error() {
        let extractor = create_extractor(&["nonexistent"]);
        let value = json!({"email": "test@example.com"});

        let result = extractor.extract(&value);

        assert!(result.is_err());
        assert!(matches!(result, Err(ConstraintError::InvalidFieldPath(_))));
    }

    #[test]
    fn test_extract_invalid_array_index_error() {
        let extractor = create_extractor(&["items.abc"]);
        let value = json!({"items": [1, 2, 3]});

        let result = extractor.extract(&value);

        assert!(result.is_err());
    }

    #[test]
    fn test_extract_array_out_of_bounds_error() {
        let extractor = create_extractor(&["items.10"]);
        let value = json!({"items": [1, 2, 3]});

        let result = extractor.extract(&value);

        assert!(result.is_err());
    }

    #[test]
    fn test_extract_traverse_into_primitive_error() {
        let extractor = create_extractor(&["email.invalid"]);
        let value = json!({"email": "test@example.com"});

        let result = extractor.extract(&value);

        assert!(result.is_err());
    }

    #[test]
    fn test_null_handling_reject() {
        let fields = UniqueFields::single("email");
        let extractor = KeyExtractor::for_fields(fields, NullHandling::RejectNulls);
        let value = json!({"email": null});

        let result = extractor.extract(&value);

        assert!(result.is_err());
        assert!(matches!(result, Err(ConstraintError::NullNotAllowed(_))));
    }

    #[test]
    fn test_same_values_produce_same_keys() {
        let extractor = create_extractor(&["email"]);

        let v1 = json!({"email": "test@example.com"});
        let v2 = json!({"email": "test@example.com", "extra": "ignored"});

        let k1 = extractor.extract(&v1).unwrap();
        let k2 = extractor.extract(&v2).unwrap();

        assert_eq!(k1, k2);
    }

    #[test]
    fn test_different_values_produce_different_keys() {
        let extractor = create_extractor(&["email"]);

        let v1 = json!({"email": "alice@example.com"});
        let v2 = json!({"email": "bob@example.com"});

        let k1 = extractor.extract(&v1).unwrap();
        let k2 = extractor.extract(&v2).unwrap();

        assert_ne!(k1, k2);
    }

    #[test]
    fn test_number_ordering() {
        let extractor = create_extractor(&["n"]);

        let v1 = json!({"n": -100});
        let v2 = json!({"n": 0});
        let v3 = json!({"n": 100});

        let k1 = extractor.extract(&v1).unwrap();
        let k2 = extractor.extract(&v2).unwrap();
        let k3 = extractor.extract(&v3).unwrap();

        assert!(k1 < k2);
        assert!(k2 < k3);
    }

    #[test]
    fn test_string_ordering() {
        let extractor = create_extractor(&["s"]);

        let v1 = json!({"s": "apple"});
        let v2 = json!({"s": "banana"});
        let v3 = json!({"s": "cherry"});

        let k1 = extractor.extract(&v1).unwrap();
        let k2 = extractor.extract(&v2).unwrap();
        let k3 = extractor.extract(&v3).unwrap();

        assert!(k1 < k2);
        assert!(k2 < k3);
    }

    #[test]
    fn test_type_tag_ordering() {
        // Different types should have different tags
        let extractor = create_extractor(&["v"]);

        let null_val = json!({"v": null});
        let bool_val = json!({"v": true});
        let num_val = json!({"v": 42});
        let str_val = json!({"v": "test"});

        let k_null = extractor.extract(&null_val).unwrap();
        let k_bool = extractor.extract(&bool_val).unwrap();
        let k_num = extractor.extract(&num_val).unwrap();
        let k_str = extractor.extract(&str_val).unwrap();

        // Keys should be different
        assert_ne!(k_null, k_bool);
        assert_ne!(k_bool, k_num);
        assert_ne!(k_num, k_str);

        // Type tags should order: Null < Bool < Number < String
        assert!(k_null < k_bool);
        assert!(k_bool < k_num);
        assert!(k_num < k_str);
    }

    #[test]
    fn test_extract_from_bytes() {
        let extractor = create_extractor(&["email"]);
        let json_bytes = br#"{"email": "test@example.com"}"#;

        let key = extractor.extract_from_bytes(json_bytes).unwrap();

        assert!(!key.is_empty());
    }

    #[test]
    fn test_extract_from_bytes_invalid_json() {
        let extractor = create_extractor(&["email"]);
        let invalid_bytes = b"not valid json";

        let result = extractor.extract_from_bytes(invalid_bytes);

        assert!(result.is_err());
    }

    #[test]
    fn test_batch_extractor() {
        let extractor = create_extractor(&["email"]);
        let batch = BatchKeyExtractor::new(extractor);

        let id1 = Uuid::new_v4();
        let id2 = Uuid::new_v4();
        let v1 = json!({"email": "a@example.com"});
        let v2 = json!({"email": "b@example.com"});

        let values = vec![(&id1, &v1), (&id2, &v2)];
        let results = batch.extract_batch(&values);

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].0, id1);
        assert_eq!(results[1].0, id2);
        assert!(results[0].1.is_ok());
        assert!(results[1].1.is_ok());
    }

    #[test]
    fn test_batch_extractor_with_errors() {
        let extractor = create_extractor(&["email"]);
        let batch = BatchKeyExtractor::new(extractor);

        let id1 = Uuid::new_v4();
        let id2 = Uuid::new_v4();
        let v1 = json!({"email": "a@example.com"});
        let v2 = json!({"other": "no email"});

        let values = vec![(&id1, &v1), (&id2, &v2)];
        let results = batch.extract_batch(&values);

        assert!(results[0].1.is_ok());
        assert!(results[1].1.is_err());
    }

    #[test]
    fn test_key_utils_keys_equal_no_nulls() {
        let k1 = ExtractedKey::new(vec![1, 2, 3], false);
        let k2 = ExtractedKey::new(vec![1, 2, 3], false);
        let k3 = ExtractedKey::new(vec![1, 2, 4], false);

        assert!(key_utils::keys_equal(&k1, &k2, NullHandling::NullsDistinct));
        assert!(!key_utils::keys_equal(&k1, &k3, NullHandling::NullsDistinct));
    }

    #[test]
    fn test_key_utils_keys_equal_with_nulls_distinct() {
        let k1 = ExtractedKey::new(vec![0], true);
        let k2 = ExtractedKey::new(vec![0], true);

        assert!(!key_utils::keys_equal(&k1, &k2, NullHandling::NullsDistinct));
    }

    #[test]
    fn test_key_utils_keys_equal_with_nulls_equal() {
        let k1 = ExtractedKey::new(vec![0], true);
        let k2 = ExtractedKey::new(vec![0], true);

        assert!(key_utils::keys_equal(&k1, &k2, NullHandling::NullsEqual));
    }

    #[test]
    fn test_key_utils_key_from_string() {
        let key = key_utils::key_from_string("test");

        assert!(!key.is_empty());
        assert!(!key.has_null());
        assert_eq!(key.as_bytes()[0], TypeTag::String as u8);
    }

    #[test]
    fn test_key_utils_null_key() {
        let key = key_utils::null_key();

        assert!(key.has_null());
        assert_eq!(key.as_bytes()[0], TypeTag::Null as u8);
    }

    #[test]
    fn test_key_utils_key_from_i64() {
        let key = key_utils::key_from_i64(42);

        assert!(!key.is_empty());
        assert!(!key.has_null());
        assert_eq!(key.as_bytes()[0], TypeTag::Number as u8);
    }

    #[test]
    fn test_key_utils_key_from_bool() {
        let key_true = key_utils::key_from_bool(true);
        let key_false = key_utils::key_from_bool(false);

        assert_ne!(key_true, key_false);
        assert!(key_false < key_true);
    }

    #[test]
    fn test_constraint_extractor() {
        let constraint = UniqueConstraint::on_fields("User", vec!["email", "tenant_id"]);
        let extractor = KeyExtractor::new(&constraint);

        let value = json!({
            "email": "test@example.com",
            "tenant_id": "tenant-1"
        });

        let key = extractor.extract(&value).unwrap();

        assert!(!key.is_empty());
        assert!(!key.has_null());
    }

    #[test]
    fn test_constraint_extractor_nulls_equal() {
        let constraint = UniqueConstraint::on_field("User", "email").with_nulls_equal(true);
        let extractor = KeyExtractor::new(&constraint);

        assert_eq!(extractor.null_handling(), NullHandling::NullsEqual);
    }

    #[test]
    fn test_float_ordering() {
        let extractor = create_extractor(&["f"]);

        let v1 = json!({"f": -1.5});
        let v2 = json!({"f": 0.0});
        let v3 = json!({"f": 1.5});

        let k1 = extractor.extract(&v1).unwrap();
        let k2 = extractor.extract(&v2).unwrap();
        let k3 = extractor.extract(&v3).unwrap();

        assert!(k1 < k2);
        assert!(k2 < k3);
    }

    #[test]
    fn test_array_value_extraction() {
        let extractor = create_extractor(&["tags"]);
        let value = json!({"tags": ["a", "b", "c"]});

        let key = extractor.extract(&value).unwrap();

        assert!(!key.is_empty());
        assert_eq!(key.as_bytes()[0], TypeTag::Array as u8);
    }

    #[test]
    fn test_object_value_extraction() {
        let extractor = create_extractor(&["meta"]);
        let value = json!({"meta": {"key": "value"}});

        let key = extractor.extract(&value).unwrap();

        assert!(!key.is_empty());
        assert_eq!(key.as_bytes()[0], TypeTag::Object as u8);
    }

    #[test]
    fn test_object_deterministic_ordering() {
        let extractor = create_extractor(&["meta"]);

        // Same keys in different order should produce same key
        let v1 = json!({"meta": {"b": 1, "a": 2}});
        let v2 = json!({"meta": {"a": 2, "b": 1}});

        let k1 = extractor.extract(&v1).unwrap();
        let k2 = extractor.extract(&v2).unwrap();

        assert_eq!(k1, k2);
    }

    #[test]
    fn test_string_with_special_bytes() {
        let extractor = create_extractor(&["s"]);

        // String with bytes that need escaping
        let value = json!({"s": "hello\x00world"});
        let key = extractor.extract(&value).unwrap();

        assert!(!key.is_empty());

        // Different string should produce different key
        let value2 = json!({"s": "helloworld"});
        let key2 = extractor.extract(&value2).unwrap();

        assert_ne!(key, key2);
    }

    #[test]
    fn test_type_tag_for_value() {
        assert_eq!(TypeTag::for_value(&json!(null)), TypeTag::Null);
        assert_eq!(TypeTag::for_value(&json!(true)), TypeTag::Bool);
        assert_eq!(TypeTag::for_value(&json!(42)), TypeTag::Number);
        assert_eq!(TypeTag::for_value(&json!("test")), TypeTag::String);
        assert_eq!(TypeTag::for_value(&json!([1, 2, 3])), TypeTag::Array);
        assert_eq!(TypeTag::for_value(&json!({"a": 1})), TypeTag::Object);
    }
}
