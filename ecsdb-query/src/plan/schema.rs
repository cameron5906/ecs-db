//! Type mapping between JSON Schema and query PropertyType.
//!
//! This module provides conversion functions to bridge the gap between
//! JSON Schema (draft-07) used by the schema registry and the simpler
//! `PropertyType` enum used for query validation.
//!
//! # Overview
//!
//! The schema registry stores component schemas as JSON Schema documents,
//! which support complex type definitions. The query planner needs a
//! simplified type system for validation and optimization. This module
//! provides the translation layer.
//!
//! # Example
//!
//! ```rust
//! use ecsdb_query::plan::schema::{json_schema_to_property_type, property_type_to_json_schema};
//! use ecsdb_query::validation::PropertyType;
//! use serde_json::json;
//!
//! // Convert JSON Schema to PropertyType
//! let schema = json!({"type": "integer"});
//! let prop_type = json_schema_to_property_type(&schema);
//! assert_eq!(prop_type, Some(PropertyType::Integer));
//!
//! // Convert PropertyType back to JSON Schema
//! let schema = property_type_to_json_schema(&PropertyType::String);
//! assert_eq!(schema, json!({"type": "string"}));
//! ```

use serde_json::{json, Value as JsonValue};

use crate::validation::PropertyType;

/// Converts a JSON Schema type definition to a query PropertyType.
///
/// This function extracts type information from JSON Schema and maps it
/// to the simpler `PropertyType` enum used in query validation.
///
/// # JSON Schema Type Mappings
///
/// | JSON Schema Type | PropertyType |
/// |-----------------|--------------|
/// | `"string"` | `PropertyType::String` |
/// | `"integer"` | `PropertyType::Integer` |
/// | `"number"` | `PropertyType::Float` |
/// | `"boolean"` | `PropertyType::Boolean` |
/// | `"array"` | `PropertyType::Array(inner)` |
/// | `"object"` | `PropertyType::Object` |
/// | (none/other) | `PropertyType::Any` |
///
/// # Arguments
///
/// * `json_schema` - A JSON Schema type definition (or sub-schema)
///
/// # Returns
///
/// The corresponding `PropertyType`, or `None` if the schema is invalid.
/// Returns `PropertyType::Any` for unknown or complex types.
pub fn json_schema_to_property_type(json_schema: &JsonValue) -> Option<PropertyType> {
    match json_schema.get("type").and_then(|t| t.as_str()) {
        Some("string") => Some(PropertyType::String),
        Some("number") => Some(PropertyType::Float),
        Some("integer") => Some(PropertyType::Integer),
        Some("boolean") => Some(PropertyType::Boolean),
        Some("array") => {
            // Extract item type if available
            if let Some(items) = json_schema.get("items") {
                json_schema_to_property_type(items)
                    .map(|t| PropertyType::Array(Box::new(t)))
            } else {
                Some(PropertyType::Array(Box::new(PropertyType::Any)))
            }
        }
        Some("object") => Some(PropertyType::Object),
        Some("null") => Some(PropertyType::Any),
        None => {
            // Check for anyOf, oneOf, allOf
            if json_schema.get("anyOf").is_some()
                || json_schema.get("oneOf").is_some()
                || json_schema.get("allOf").is_some()
            {
                Some(PropertyType::Any)
            } else if json_schema.is_object() && json_schema.as_object().map(|o| o.is_empty()).unwrap_or(false) {
                // Empty schema matches anything
                Some(PropertyType::Any)
            } else if json_schema.get("enum").is_some() {
                // Enum without explicit type
                infer_enum_type(json_schema)
            } else if json_schema.get("const").is_some() {
                // Const value - infer type from value
                infer_const_type(json_schema)
            } else {
                Some(PropertyType::Any)
            }
        }
        Some(_) => Some(PropertyType::Any),
    }
}

/// Converts a PropertyType to a JSON Schema type definition.
///
/// This is the inverse of `json_schema_to_property_type`. Useful for
/// generating schema fragments from query metadata.
///
/// # Arguments
///
/// * `prop_type` - The PropertyType to convert
///
/// # Returns
///
/// A JSON Schema type definition as a `serde_json::Value`.
pub fn property_type_to_json_schema(prop_type: &PropertyType) -> JsonValue {
    match prop_type {
        PropertyType::String => json!({"type": "string"}),
        PropertyType::Integer => json!({"type": "integer"}),
        PropertyType::Float => json!({"type": "number"}),
        PropertyType::Boolean => json!({"type": "boolean"}),
        PropertyType::Array(inner) => {
            json!({
                "type": "array",
                "items": property_type_to_json_schema(inner)
            })
        }
        PropertyType::Object => json!({"type": "object"}),
        PropertyType::Any => json!({}),
    }
}

/// Extracts the PropertyType for a property within a JSON Schema object.
///
/// Given an object schema with `properties`, this function looks up a
/// specific property path and returns its type.
///
/// # Arguments
///
/// * `schema` - The JSON Schema object definition
/// * `path` - Property path segments (e.g., `["nested", "field"]`)
///
/// # Returns
///
/// The `PropertyType` of the property, or `None` if not found.
pub fn get_property_type_from_schema(
    schema: &JsonValue,
    path: &[String],
) -> Option<PropertyType> {
    if path.is_empty() {
        return json_schema_to_property_type(schema);
    }

    let properties = schema.get("properties")?;
    let first = path.first()?;
    let prop_schema = properties.get(first)?;

    if path.len() == 1 {
        json_schema_to_property_type(prop_schema)
    } else {
        get_property_type_from_schema(prop_schema, &path[1..])
    }
}

/// Checks if a property path is valid within a JSON Schema.
///
/// This validates that each segment of the path exists in the schema's
/// property definitions.
///
/// # Arguments
///
/// * `schema` - The JSON Schema object definition
/// * `path` - Property path segments
///
/// # Returns
///
/// `true` if the path is valid, `false` otherwise.
pub fn is_valid_property_path(schema: &JsonValue, path: &[String]) -> bool {
    if path.is_empty() {
        return true;
    }

    // Check for additionalProperties: true or missing (which allows any property)
    let allows_additional = schema
        .get("additionalProperties")
        .map(|v| v.as_bool().unwrap_or(true))
        .unwrap_or(true);

    if let Some(properties) = schema.get("properties") {
        let first = &path[0];
        if let Some(prop_schema) = properties.get(first) {
            if path.len() == 1 {
                true
            } else {
                is_valid_property_path(prop_schema, &path[1..])
            }
        } else {
            allows_additional
        }
    } else {
        allows_additional
    }
}

/// Checks if a property is required in a JSON Schema.
///
/// # Arguments
///
/// * `schema` - The JSON Schema object definition
/// * `property` - The property name to check
///
/// # Returns
///
/// `true` if the property is in the `required` array.
pub fn is_required_property(schema: &JsonValue, property: &str) -> bool {
    schema
        .get("required")
        .and_then(|r| r.as_array())
        .map(|arr| arr.iter().any(|v| v.as_str() == Some(property)))
        .unwrap_or(false)
}

/// Checks if a property is nullable in a JSON Schema.
///
/// A property is nullable if its type includes "null" or if it has
/// `nullable: true` (OpenAPI extension).
///
/// # Arguments
///
/// * `schema` - The property's JSON Schema definition
///
/// # Returns
///
/// `true` if the property accepts null values.
pub fn is_nullable(schema: &JsonValue) -> bool {
    // Check for OpenAPI-style nullable
    if schema.get("nullable").and_then(|n| n.as_bool()).unwrap_or(false) {
        return true;
    }

    // Check for type array including "null"
    if let Some(type_val) = schema.get("type") {
        if let Some(arr) = type_val.as_array() {
            return arr.iter().any(|t| t.as_str() == Some("null"));
        }
    }

    // Check for anyOf/oneOf with null type
    for key in ["anyOf", "oneOf"] {
        if let Some(variants) = schema.get(key).and_then(|v| v.as_array()) {
            if variants.iter().any(|v| v.get("type").and_then(|t| t.as_str()) == Some("null")) {
                return true;
            }
        }
    }

    false
}

/// Infers PropertyType from an enum schema.
fn infer_enum_type(schema: &JsonValue) -> Option<PropertyType> {
    if let Some(values) = schema.get("enum").and_then(|e| e.as_array()) {
        if values.is_empty() {
            return Some(PropertyType::Any);
        }

        // Check first non-null value to determine type
        for value in values {
            if value.is_null() {
                continue;
            }
            if value.is_string() {
                return Some(PropertyType::String);
            }
            if value.is_i64() {
                return Some(PropertyType::Integer);
            }
            if value.is_f64() {
                return Some(PropertyType::Float);
            }
            if value.is_boolean() {
                return Some(PropertyType::Boolean);
            }
            if value.is_array() {
                return Some(PropertyType::Array(Box::new(PropertyType::Any)));
            }
            if value.is_object() {
                return Some(PropertyType::Object);
            }
        }
    }
    Some(PropertyType::Any)
}

/// Infers PropertyType from a const schema.
fn infer_const_type(schema: &JsonValue) -> Option<PropertyType> {
    if let Some(value) = schema.get("const") {
        if value.is_string() {
            return Some(PropertyType::String);
        }
        if value.is_i64() {
            return Some(PropertyType::Integer);
        }
        if value.is_f64() {
            return Some(PropertyType::Float);
        }
        if value.is_boolean() {
            return Some(PropertyType::Boolean);
        }
        if value.is_array() {
            return Some(PropertyType::Array(Box::new(PropertyType::Any)));
        }
        if value.is_object() {
            return Some(PropertyType::Object);
        }
    }
    Some(PropertyType::Any)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_json_schema_to_property_type_string() {
        let schema = json!({"type": "string"});
        assert_eq!(
            json_schema_to_property_type(&schema),
            Some(PropertyType::String)
        );
    }

    #[test]
    fn test_json_schema_to_property_type_integer() {
        let schema = json!({"type": "integer"});
        assert_eq!(
            json_schema_to_property_type(&schema),
            Some(PropertyType::Integer)
        );
    }

    #[test]
    fn test_json_schema_to_property_type_number() {
        let schema = json!({"type": "number"});
        assert_eq!(
            json_schema_to_property_type(&schema),
            Some(PropertyType::Float)
        );
    }

    #[test]
    fn test_json_schema_to_property_type_boolean() {
        let schema = json!({"type": "boolean"});
        assert_eq!(
            json_schema_to_property_type(&schema),
            Some(PropertyType::Boolean)
        );
    }

    #[test]
    fn test_json_schema_to_property_type_object() {
        let schema = json!({"type": "object"});
        assert_eq!(
            json_schema_to_property_type(&schema),
            Some(PropertyType::Object)
        );
    }

    #[test]
    fn test_json_schema_to_property_type_array_with_items() {
        let schema = json!({
            "type": "array",
            "items": {"type": "string"}
        });
        assert_eq!(
            json_schema_to_property_type(&schema),
            Some(PropertyType::Array(Box::new(PropertyType::String)))
        );
    }

    #[test]
    fn test_json_schema_to_property_type_array_without_items() {
        let schema = json!({"type": "array"});
        assert_eq!(
            json_schema_to_property_type(&schema),
            Some(PropertyType::Array(Box::new(PropertyType::Any)))
        );
    }

    #[test]
    fn test_json_schema_to_property_type_nested_array() {
        let schema = json!({
            "type": "array",
            "items": {
                "type": "array",
                "items": {"type": "integer"}
            }
        });
        assert_eq!(
            json_schema_to_property_type(&schema),
            Some(PropertyType::Array(Box::new(PropertyType::Array(Box::new(
                PropertyType::Integer
            )))))
        );
    }

    #[test]
    fn test_json_schema_to_property_type_empty_schema() {
        let schema = json!({});
        assert_eq!(
            json_schema_to_property_type(&schema),
            Some(PropertyType::Any)
        );
    }

    #[test]
    fn test_json_schema_to_property_type_any_of() {
        let schema = json!({
            "anyOf": [
                {"type": "string"},
                {"type": "integer"}
            ]
        });
        assert_eq!(
            json_schema_to_property_type(&schema),
            Some(PropertyType::Any)
        );
    }

    #[test]
    fn test_json_schema_to_property_type_enum_strings() {
        let schema = json!({
            "enum": ["active", "inactive", "pending"]
        });
        assert_eq!(
            json_schema_to_property_type(&schema),
            Some(PropertyType::String)
        );
    }

    #[test]
    fn test_json_schema_to_property_type_enum_integers() {
        let schema = json!({
            "enum": [1, 2, 3]
        });
        assert_eq!(
            json_schema_to_property_type(&schema),
            Some(PropertyType::Integer)
        );
    }

    #[test]
    fn test_json_schema_to_property_type_const_string() {
        let schema = json!({
            "const": "fixed_value"
        });
        assert_eq!(
            json_schema_to_property_type(&schema),
            Some(PropertyType::String)
        );
    }

    #[test]
    fn test_property_type_to_json_schema_string() {
        let result = property_type_to_json_schema(&PropertyType::String);
        assert_eq!(result, json!({"type": "string"}));
    }

    #[test]
    fn test_property_type_to_json_schema_integer() {
        let result = property_type_to_json_schema(&PropertyType::Integer);
        assert_eq!(result, json!({"type": "integer"}));
    }

    #[test]
    fn test_property_type_to_json_schema_float() {
        let result = property_type_to_json_schema(&PropertyType::Float);
        assert_eq!(result, json!({"type": "number"}));
    }

    #[test]
    fn test_property_type_to_json_schema_boolean() {
        let result = property_type_to_json_schema(&PropertyType::Boolean);
        assert_eq!(result, json!({"type": "boolean"}));
    }

    #[test]
    fn test_property_type_to_json_schema_object() {
        let result = property_type_to_json_schema(&PropertyType::Object);
        assert_eq!(result, json!({"type": "object"}));
    }

    #[test]
    fn test_property_type_to_json_schema_any() {
        let result = property_type_to_json_schema(&PropertyType::Any);
        assert_eq!(result, json!({}));
    }

    #[test]
    fn test_property_type_to_json_schema_array() {
        let result = property_type_to_json_schema(&PropertyType::Array(Box::new(
            PropertyType::Integer,
        )));
        assert_eq!(
            result,
            json!({
                "type": "array",
                "items": {"type": "integer"}
            })
        );
    }

    #[test]
    fn test_get_property_type_from_schema_simple() {
        let schema = json!({
            "type": "object",
            "properties": {
                "x": {"type": "number"},
                "y": {"type": "number"}
            }
        });

        assert_eq!(
            get_property_type_from_schema(&schema, &["x".to_string()]),
            Some(PropertyType::Float)
        );
    }

    #[test]
    fn test_get_property_type_from_schema_nested() {
        let schema = json!({
            "type": "object",
            "properties": {
                "position": {
                    "type": "object",
                    "properties": {
                        "x": {"type": "number"},
                        "y": {"type": "number"}
                    }
                }
            }
        });

        assert_eq!(
            get_property_type_from_schema(&schema, &["position".to_string(), "x".to_string()]),
            Some(PropertyType::Float)
        );
    }

    #[test]
    fn test_get_property_type_from_schema_not_found() {
        let schema = json!({
            "type": "object",
            "properties": {
                "x": {"type": "number"}
            }
        });

        assert_eq!(
            get_property_type_from_schema(&schema, &["z".to_string()]),
            None
        );
    }

    #[test]
    fn test_get_property_type_from_schema_empty_path() {
        let schema = json!({"type": "object"});
        assert_eq!(
            get_property_type_from_schema(&schema, &[]),
            Some(PropertyType::Object)
        );
    }

    #[test]
    fn test_is_valid_property_path_exists() {
        let schema = json!({
            "type": "object",
            "properties": {
                "x": {"type": "number"}
            }
        });

        assert!(is_valid_property_path(&schema, &["x".to_string()]));
    }

    #[test]
    fn test_is_valid_property_path_not_exists_with_additional() {
        let schema = json!({
            "type": "object",
            "properties": {
                "x": {"type": "number"}
            }
        });

        // additionalProperties defaults to true
        assert!(is_valid_property_path(&schema, &["z".to_string()]));
    }

    #[test]
    fn test_is_valid_property_path_not_exists_no_additional() {
        let schema = json!({
            "type": "object",
            "properties": {
                "x": {"type": "number"}
            },
            "additionalProperties": false
        });

        assert!(!is_valid_property_path(&schema, &["z".to_string()]));
    }

    #[test]
    fn test_is_valid_property_path_nested() {
        let schema = json!({
            "type": "object",
            "properties": {
                "nested": {
                    "type": "object",
                    "properties": {
                        "field": {"type": "string"}
                    }
                }
            }
        });

        assert!(is_valid_property_path(
            &schema,
            &["nested".to_string(), "field".to_string()]
        ));
    }

    #[test]
    fn test_is_required_property_true() {
        let schema = json!({
            "type": "object",
            "properties": {
                "x": {"type": "number"},
                "y": {"type": "number"}
            },
            "required": ["x", "y"]
        });

        assert!(is_required_property(&schema, "x"));
        assert!(is_required_property(&schema, "y"));
    }

    #[test]
    fn test_is_required_property_false() {
        let schema = json!({
            "type": "object",
            "properties": {
                "x": {"type": "number"},
                "y": {"type": "number"}
            },
            "required": ["x"]
        });

        assert!(is_required_property(&schema, "x"));
        assert!(!is_required_property(&schema, "y"));
    }

    #[test]
    fn test_is_required_property_no_required_array() {
        let schema = json!({
            "type": "object",
            "properties": {
                "x": {"type": "number"}
            }
        });

        assert!(!is_required_property(&schema, "x"));
    }

    #[test]
    fn test_is_nullable_openapi_style() {
        let schema = json!({
            "type": "string",
            "nullable": true
        });

        assert!(is_nullable(&schema));
    }

    #[test]
    fn test_is_nullable_type_array() {
        let schema = json!({
            "type": ["string", "null"]
        });

        assert!(is_nullable(&schema));
    }

    #[test]
    fn test_is_nullable_any_of() {
        let schema = json!({
            "anyOf": [
                {"type": "string"},
                {"type": "null"}
            ]
        });

        assert!(is_nullable(&schema));
    }

    #[test]
    fn test_is_nullable_one_of() {
        let schema = json!({
            "oneOf": [
                {"type": "integer"},
                {"type": "null"}
            ]
        });

        assert!(is_nullable(&schema));
    }

    #[test]
    fn test_is_nullable_false() {
        let schema = json!({
            "type": "string"
        });

        assert!(!is_nullable(&schema));
    }

    #[test]
    fn test_roundtrip_string() {
        let original = PropertyType::String;
        let json = property_type_to_json_schema(&original);
        let converted = json_schema_to_property_type(&json);
        assert_eq!(converted, Some(original));
    }

    #[test]
    fn test_roundtrip_array() {
        let original = PropertyType::Array(Box::new(PropertyType::Integer));
        let json = property_type_to_json_schema(&original);
        let converted = json_schema_to_property_type(&json);
        assert_eq!(converted, Some(original));
    }

    #[test]
    fn test_roundtrip_nested_array() {
        let original = PropertyType::Array(Box::new(PropertyType::Array(Box::new(
            PropertyType::String,
        ))));
        let json = property_type_to_json_schema(&original);
        let converted = json_schema_to_property_type(&json);
        assert_eq!(converted, Some(original));
    }
}
