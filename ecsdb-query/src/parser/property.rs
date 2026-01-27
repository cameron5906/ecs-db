//! Property scope parser for Nebula.Queries JSON.
//!
//! This module handles parsing of property-level predicates, converting
//! JSON values into `PropertyPredicate` instances.
//!
//! # Syntax
//!
//! ```json
//! // Implicit equality (shorthand)
//! { "x": 10 }
//!
//! // Explicit equality
//! { "x": { "$eq": 10 } }
//!
//! // Comparison operators
//! { "x": { "$gt": 0 } }
//! { "x": { "$gte": 0 } }
//! { "x": { "$lt": 100 } }
//! { "x": { "$lte": 100 } }
//!
//! // Multiple operators (implicit AND)
//! { "x": { "$gt": 0, "$lt": 100 } }
//!
//! // Set operators
//! { "status": { "$in": ["active", "pending"] } }
//! { "status": { "$nin": ["deleted", "archived"] } }
//!
//! // Pattern matching
//! { "name": { "$ilike": "john%" } }
//! { "email": { "$regex": "^[a-z]+@.*$" } }
//!
//! // Existence and type checks
//! { "optional": { "$exists": true } }
//! { "value": { "$type": "number" } }
//!
//! // Range check
//! { "age": { "$between": [18, 65] } }
//!
//! // Array operators
//! { "tags": { "$contains": "important" } }
//! { "tags": { "$containsAll": ["a", "b"] } }
//! { "tags": { "$containsAny": ["x", "y"] } }
//! { "items": { "$size": 5 } }
//!
//! // Logical operators
//! { "x": { "$not": { "$eq": 0 } } }
//! { "x": { "$or": [{ "$lt": 0 }, { "$gt": 100 }] } }
//! ```

use serde_json::{Map, Value};

use crate::ast::{PropertyPredicate, ValueType};
use crate::error::{json_type_name, ParseError, ParseErrorKind};

use super::root::ParseContext;

/// Recognized property operators.
pub const PROPERTY_OPERATORS: &[&str] = &[
    "$eq",
    "$neq",
    "$gt",
    "$gte",
    "$lt",
    "$lte",
    "$in",
    "$nin",
    "$ilike",
    "$regex",
    "$exists",
    "$type",
    "$between",
    "$contains",
    "$containsAll",
    "$containsAny",
    "$size",
    "$and",
    "$or",
    "$not",
];

/// Check if a key is a known property operator.
pub fn is_property_operator(key: &str) -> bool {
    PROPERTY_OPERATORS.contains(&key)
}

/// Parse a property value into a PropertyPredicate.
///
/// # Arguments
///
/// * `value` - The JSON value containing the predicate
/// * `ctx` - The parse context for error location tracking
///
/// # Returns
///
/// A `PropertyPredicate` on success, or a `ParseError`.
///
/// # Examples
///
/// ```rust
/// use ecsdb_query::parser::{ParseContext, property::parse_property_predicate};
/// use ecsdb_query::ast::PropertyPredicate;
/// use serde_json::json;
///
/// let ctx = ParseContext::new();
///
/// // Implicit equality
/// let pred = parse_property_predicate(&json!(42), &ctx).unwrap();
/// assert!(matches!(pred, PropertyPredicate::Equal(v) if v == json!(42)));
///
/// // Explicit operator
/// let pred = parse_property_predicate(&json!({"$gt": 0}), &ctx).unwrap();
/// assert!(matches!(pred, PropertyPredicate::GreaterThan(_)));
/// ```
pub fn parse_property_predicate(
    value: &Value,
    ctx: &ParseContext,
) -> Result<PropertyPredicate, ParseError> {
    match value {
        Value::Object(map) => parse_predicate_object(map, ctx),
        _ => Ok(PropertyPredicate::Equal(value.clone())),
    }
}

/// Parse an object containing comparison operators.
fn parse_predicate_object(
    map: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<PropertyPredicate, ParseError> {
    if map.is_empty() {
        return Err(ctx.error(ParseErrorKind::EmptyPredicateObject));
    }

    let has_operators = map.keys().any(|k| k.starts_with('$'));

    if !has_operators {
        return Err(ctx.error(ParseErrorKind::ExpectedOperator {
            found: map.keys().next().cloned().unwrap_or_default(),
            hint: Some("use comparison operators like $eq, $gt, etc.".to_string()),
        }));
    }

    let mut predicates: Vec<PropertyPredicate> = Vec::new();

    for (key, value) in map {
        let op_ctx = ctx.push(key);
        let predicate = parse_operator(key, value, &op_ctx)?;
        predicates.push(predicate);
    }

    if predicates.len() == 1 {
        Ok(predicates.remove(0))
    } else {
        Ok(PropertyPredicate::And(predicates))
    }
}

/// Parse a single operator and its value.
fn parse_operator(
    operator: &str,
    value: &Value,
    ctx: &ParseContext,
) -> Result<PropertyPredicate, ParseError> {
    match operator {
        "$eq" => parse_eq(value, ctx),
        "$neq" => parse_neq(value, ctx),
        "$gt" => parse_gt(value, ctx),
        "$gte" => parse_gte(value, ctx),
        "$lt" => parse_lt(value, ctx),
        "$lte" => parse_lte(value, ctx),
        "$in" => parse_in(value, ctx),
        "$nin" => parse_nin(value, ctx),
        "$ilike" => parse_ilike(value, ctx),
        "$regex" => parse_regex(value, ctx),
        "$exists" => parse_exists(value, ctx),
        "$type" => parse_type(value, ctx),
        "$between" => parse_between(value, ctx),
        "$contains" => parse_contains(value, ctx),
        "$containsAll" => parse_contains_all(value, ctx),
        "$containsAny" => parse_contains_any(value, ctx),
        "$size" => parse_size(value, ctx),
        "$and" => parse_and(value, ctx),
        "$or" => parse_or(value, ctx),
        "$not" => parse_not(value, ctx),
        _ if operator.starts_with('$') => Err(ctx.error(ParseErrorKind::UnknownOperator {
            operator: operator.to_string(),
        })),
        _ => Err(ctx.error(ParseErrorKind::UnexpectedKey {
            key: operator.to_string(),
            hint: Some("property predicates should use operators like $eq, $gt, etc.".to_string()),
        })),
    }
}

/// Parse `$eq` operator.
fn parse_eq(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    validate_not_object(value, ctx, "$eq")?;
    Ok(PropertyPredicate::Equal(value.clone()))
}

/// Parse `$neq` operator.
fn parse_neq(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    validate_not_object(value, ctx, "$neq")?;
    Ok(PropertyPredicate::NotEqual(value.clone()))
}

/// Parse `$gt` operator.
fn parse_gt(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    validate_comparable(value, ctx, "$gt")?;
    Ok(PropertyPredicate::GreaterThan(value.clone()))
}

/// Parse `$gte` operator.
fn parse_gte(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    validate_comparable(value, ctx, "$gte")?;
    Ok(PropertyPredicate::GreaterThanOrEqual(value.clone()))
}

/// Parse `$lt` operator.
fn parse_lt(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    validate_comparable(value, ctx, "$lt")?;
    Ok(PropertyPredicate::LessThan(value.clone()))
}

/// Parse `$lte` operator.
fn parse_lte(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    validate_comparable(value, ctx, "$lte")?;
    Ok(PropertyPredicate::LessThanOrEqual(value.clone()))
}

/// Parse `$in` operator (expects array).
fn parse_in(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let values = parse_value_array(value, ctx, "$in")?;
    Ok(PropertyPredicate::In(values))
}

/// Parse `$nin` operator (expects array).
fn parse_nin(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let values = parse_value_array(value, ctx, "$nin")?;
    Ok(PropertyPredicate::NotIn(values))
}

/// Parse `$ilike` operator (expects string pattern).
fn parse_ilike(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let pattern = value.as_str().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedString {
            found: json_type_name(value).to_string(),
        })
    })?;

    validate_pattern(pattern, ctx, "$ilike")?;
    Ok(PropertyPredicate::ILike(pattern.to_string()))
}

/// Parse `$regex` operator (expects string pattern).
fn parse_regex(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let pattern = value.as_str().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedString {
            found: json_type_name(value).to_string(),
        })
    })?;

    if pattern.is_empty() {
        return Err(ctx.error(ParseErrorKind::EmptyPattern {
            operator: "$regex".to_string(),
        }));
    }

    Ok(PropertyPredicate::Regex(pattern.to_string()))
}

/// Parse `$exists` operator (expects boolean).
fn parse_exists(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let exists = value.as_bool().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedBoolean {
            found: json_type_name(value).to_string(),
        })
    })?;
    Ok(PropertyPredicate::Exists(exists))
}

/// Parse `$type` operator (expects type string).
fn parse_type(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let type_str = value.as_str().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedString {
            found: json_type_name(value).to_string(),
        })
    })?;

    let value_type = match type_str {
        "string" => ValueType::String,
        "number" => ValueType::Number,
        "integer" => ValueType::Integer,
        "float" => ValueType::Float,
        "boolean" => ValueType::Boolean,
        "array" => ValueType::Array,
        "object" => ValueType::Object,
        "null" => ValueType::Null,
        _ => {
            return Err(ctx.error(ParseErrorKind::InvalidValue {
                expected: "string, number, integer, float, boolean, array, object, or null"
                    .to_string(),
                found: type_str.to_string(),
                hint: None,
            }))
        }
    };

    Ok(PropertyPredicate::Type(value_type))
}

/// Parse `$between` operator (expects [min, max] array).
fn parse_between(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let array = value.as_array().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedArray {
            found: json_type_name(value).to_string(),
        })
    })?;

    if array.len() != 2 {
        return Err(ctx.error(ParseErrorKind::InvalidValue {
            expected: "array with exactly 2 elements [min, max]".to_string(),
            found: format!("array with {} elements", array.len()),
            hint: Some("$between requires [min, max] bounds".to_string()),
        }));
    }

    let min = &array[0];
    let max = &array[1];

    validate_comparable(min, &ctx.push_index(0), "$between")?;
    validate_comparable(max, &ctx.push_index(1), "$between")?;

    Ok(PropertyPredicate::Between {
        min: min.clone(),
        max: max.clone(),
    })
}

/// Parse `$contains` operator.
fn parse_contains(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    validate_not_object(value, ctx, "$contains")?;
    Ok(PropertyPredicate::Contains(value.clone()))
}

/// Parse `$containsAll` operator (expects array).
fn parse_contains_all(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let values = parse_value_array(value, ctx, "$containsAll")?;
    Ok(PropertyPredicate::ContainsAll(values))
}

/// Parse `$containsAny` operator (expects array).
fn parse_contains_any(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let values = parse_value_array(value, ctx, "$containsAny")?;
    Ok(PropertyPredicate::ContainsAny(values))
}

/// Parse `$size` operator (expects non-negative integer).
fn parse_size(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let n = value.as_u64().ok_or_else(|| {
        ctx.error(ParseErrorKind::InvalidOperatorValue {
            operator: "$size".to_string(),
            value_type: "non-negative integer".to_string(),
            hint: Some(format!("found {}", json_type_name(value))),
        })
    })?;
    Ok(PropertyPredicate::Size(n as usize))
}

/// Parse `$and` operator (expects array of predicates).
fn parse_and(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let predicates = parse_predicate_array(value, ctx, "$and")?;
    Ok(PropertyPredicate::And(predicates))
}

/// Parse `$or` operator (expects array of predicates).
fn parse_or(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let predicates = parse_predicate_array(value, ctx, "$or")?;
    Ok(PropertyPredicate::Or(predicates))
}

/// Parse `$not` operator (expects single predicate object).
fn parse_not(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let inner = parse_property_predicate(value, ctx)?;
    Ok(PropertyPredicate::Not(Box::new(inner)))
}

/// Parse an array of values for `$in`/`$nin`/`$containsAll`/`$containsAny`.
fn parse_value_array(
    value: &Value,
    ctx: &ParseContext,
    operator: &str,
) -> Result<Vec<Value>, ParseError> {
    let array = value.as_array().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedArray {
            found: json_type_name(value).to_string(),
        })
    })?;

    if array.is_empty() {
        return Err(ctx.error(ParseErrorKind::EmptyArray {
            operator: operator.to_string(),
        }));
    }

    // Validate no nested objects in array
    for (i, v) in array.iter().enumerate() {
        if v.is_object() {
            return Err(ctx.push_index(i).error(ParseErrorKind::UnexpectedObject {
                hint: Some("objects cannot be used as comparison values".to_string()),
            }));
        }
    }

    Ok(array.clone())
}

/// Parse an array of predicate objects for `$and`/`$or`.
fn parse_predicate_array(
    value: &Value,
    ctx: &ParseContext,
    operator: &str,
) -> Result<Vec<PropertyPredicate>, ParseError> {
    let array = value.as_array().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedArray {
            found: json_type_name(value).to_string(),
        })
    })?;

    if array.is_empty() {
        return Err(ctx.error(ParseErrorKind::EmptyArray {
            operator: operator.to_string(),
        }));
    }

    array
        .iter()
        .enumerate()
        .map(|(i, v)| parse_property_predicate(v, &ctx.push_index(i)))
        .collect()
}

/// Validate that value is comparable (for ordering operators).
fn validate_comparable(value: &Value, ctx: &ParseContext, operator: &str) -> Result<(), ParseError> {
    match value {
        Value::Number(_) | Value::String(_) => Ok(()),
        Value::Null => Err(ctx.error(ParseErrorKind::InvalidOperatorValue {
            operator: operator.to_string(),
            value_type: "null".to_string(),
            hint: Some("null cannot be compared with ordering operators".to_string()),
        })),
        Value::Bool(_) => Err(ctx.error(ParseErrorKind::InvalidOperatorValue {
            operator: operator.to_string(),
            value_type: "boolean".to_string(),
            hint: Some("use $eq or $neq for boolean comparisons".to_string()),
        })),
        Value::Array(_) => Err(ctx.error(ParseErrorKind::InvalidOperatorValue {
            operator: operator.to_string(),
            value_type: "array".to_string(),
            hint: Some("arrays cannot be compared with ordering operators".to_string()),
        })),
        Value::Object(_) => Err(ctx.error(ParseErrorKind::UnexpectedObject {
            hint: Some("objects cannot be used as comparison values".to_string()),
        })),
    }
}

/// Validate that value is not an object (for equality/contains operators).
fn validate_not_object(value: &Value, ctx: &ParseContext, operator: &str) -> Result<(), ParseError> {
    if value.is_object() {
        return Err(ctx.error(ParseErrorKind::InvalidOperatorValue {
            operator: operator.to_string(),
            value_type: "object".to_string(),
            hint: Some("objects cannot be used as comparison values".to_string()),
        }));
    }
    Ok(())
}

/// Validate an ILIKE pattern.
fn validate_pattern(pattern: &str, ctx: &ParseContext, operator: &str) -> Result<(), ParseError> {
    if pattern.is_empty() {
        return Err(ctx.error(ParseErrorKind::EmptyPattern {
            operator: operator.to_string(),
        }));
    }

    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek().is_none() {
            return Err(ctx.error(ParseErrorKind::InvalidPattern {
                operator: operator.to_string(),
                pattern: pattern.to_string(),
                reason: "trailing backslash".to_string(),
            }));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    // =========================================================================
    // Implicit equality tests
    // =========================================================================

    #[test]
    fn test_implicit_equality_number() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!(42), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Equal(json!(42)));
    }

    #[test]
    fn test_implicit_equality_string() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!("hello"), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Equal(json!("hello")));
    }

    #[test]
    fn test_implicit_equality_boolean() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!(true), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Equal(json!(true)));
    }

    #[test]
    fn test_implicit_equality_null() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!(null), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Equal(json!(null)));
    }

    #[test]
    fn test_implicit_equality_array() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!([1, 2, 3]), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Equal(json!([1, 2, 3])));
    }

    // =========================================================================
    // Explicit $eq tests
    // =========================================================================

    #[test]
    fn test_explicit_eq() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$eq": 42}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Equal(json!(42)));
    }

    #[test]
    fn test_explicit_eq_with_null() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$eq": null}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Equal(json!(null)));
    }

    #[test]
    fn test_explicit_eq_object_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$eq": {"nested": "object"}}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "INVALID_OPERATOR_VALUE");
    }

    // =========================================================================
    // $neq tests
    // =========================================================================

    #[test]
    fn test_neq() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$neq": "deleted"}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::NotEqual(json!("deleted")));
    }

    // =========================================================================
    // Comparison operator tests
    // =========================================================================

    #[test]
    fn test_gt() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$gt": 0}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::GreaterThan(json!(0)));
    }

    #[test]
    fn test_gte() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$gte": 18}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::GreaterThanOrEqual(json!(18)));
    }

    #[test]
    fn test_lt() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$lt": 100}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::LessThan(json!(100)));
    }

    #[test]
    fn test_lte() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$lte": 99}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::LessThanOrEqual(json!(99)));
    }

    #[test]
    fn test_comparison_with_string() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$gt": "aaa"}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::GreaterThan(json!("aaa")));
    }

    #[test]
    fn test_comparison_with_null_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$gt": null}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_OPERATOR_VALUE");
        assert!(err.hint().unwrap().contains("null"));
    }

    #[test]
    fn test_comparison_with_boolean_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$gt": true}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_OPERATOR_VALUE");
        assert!(err.hint().unwrap().contains("boolean"));
    }

    #[test]
    fn test_comparison_with_array_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$lt": [1, 2]}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "INVALID_OPERATOR_VALUE");
    }

    // =========================================================================
    // Multiple operators (implicit AND)
    // =========================================================================

    #[test]
    fn test_multiple_operators() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$gt": 0, "$lt": 100}), &ctx).unwrap();

        match result {
            PropertyPredicate::And(preds) => {
                assert_eq!(preds.len(), 2);
            }
            _ => panic!("Expected And variant"),
        }
    }

    #[test]
    fn test_multiple_operators_three() {
        let ctx = ParseContext::new();
        let result =
            parse_property_predicate(&json!({"$gt": 0, "$lt": 100, "$neq": 50}), &ctx).unwrap();

        match result {
            PropertyPredicate::And(preds) => {
                assert_eq!(preds.len(), 3);
            }
            _ => panic!("Expected And variant"),
        }
    }

    // =========================================================================
    // $in/$nin tests
    // =========================================================================

    #[test]
    fn test_in() {
        let ctx = ParseContext::new();
        let result =
            parse_property_predicate(&json!({"$in": ["red", "green", "blue"]}), &ctx).unwrap();

        match result {
            PropertyPredicate::In(values) => {
                assert_eq!(values.len(), 3);
            }
            _ => panic!("Expected In variant"),
        }
    }

    #[test]
    fn test_nin() {
        let ctx = ParseContext::new();
        let result =
            parse_property_predicate(&json!({"$nin": ["deleted", "archived"]}), &ctx).unwrap();

        match result {
            PropertyPredicate::NotIn(values) => {
                assert_eq!(values.len(), 2);
            }
            _ => panic!("Expected NotIn variant"),
        }
    }

    #[test]
    fn test_in_empty_array_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$in": []}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EMPTY_ARRAY");
    }

    #[test]
    fn test_in_not_array_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$in": "not array"}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXPECTED_ARRAY");
    }

    #[test]
    fn test_in_with_nested_object_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$in": [1, {"nested": true}]}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "UNEXPECTED_OBJECT");
    }

    // =========================================================================
    // $ilike tests
    // =========================================================================

    #[test]
    fn test_ilike() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$ilike": "john%"}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::ILike("john%".to_string()));
    }

    #[test]
    fn test_ilike_with_underscore() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$ilike": "a_c"}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::ILike("a_c".to_string()));
    }

    #[test]
    fn test_ilike_with_escape() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$ilike": "100\\%"}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::ILike("100\\%".to_string()));
    }

    #[test]
    fn test_ilike_empty_pattern_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$ilike": ""}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EMPTY_PATTERN");
    }

    #[test]
    fn test_ilike_trailing_backslash_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$ilike": "test\\"}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "INVALID_PATTERN");
    }

    #[test]
    fn test_ilike_not_string_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$ilike": 42}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXPECTED_STRING");
    }

    // =========================================================================
    // $regex tests
    // =========================================================================

    #[test]
    fn test_regex() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$regex": "^[a-z]+$"}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Regex("^[a-z]+$".to_string()));
    }

    #[test]
    fn test_regex_empty_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$regex": ""}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EMPTY_PATTERN");
    }

    // =========================================================================
    // $exists tests
    // =========================================================================

    #[test]
    fn test_exists_true() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$exists": true}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Exists(true));
    }

    #[test]
    fn test_exists_false() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$exists": false}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Exists(false));
    }

    #[test]
    fn test_exists_not_boolean_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$exists": 1}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXPECTED_BOOLEAN");
    }

    // =========================================================================
    // $type tests
    // =========================================================================

    #[test]
    fn test_type_string() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$type": "string"}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Type(ValueType::String));
    }

    #[test]
    fn test_type_number() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$type": "number"}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Type(ValueType::Number));
    }

    #[test]
    fn test_type_integer() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$type": "integer"}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Type(ValueType::Integer));
    }

    #[test]
    fn test_type_boolean() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$type": "boolean"}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Type(ValueType::Boolean));
    }

    #[test]
    fn test_type_array() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$type": "array"}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Type(ValueType::Array));
    }

    #[test]
    fn test_type_object() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$type": "object"}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Type(ValueType::Object));
    }

    #[test]
    fn test_type_null() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$type": "null"}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Type(ValueType::Null));
    }

    #[test]
    fn test_type_invalid_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$type": "unknown"}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "INVALID_VALUE");
    }

    // =========================================================================
    // $between tests
    // =========================================================================

    #[test]
    fn test_between() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$between": [0, 100]}), &ctx).unwrap();
        assert_eq!(
            result,
            PropertyPredicate::Between {
                min: json!(0),
                max: json!(100)
            }
        );
    }

    #[test]
    fn test_between_strings() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$between": ["a", "z"]}), &ctx).unwrap();
        assert_eq!(
            result,
            PropertyPredicate::Between {
                min: json!("a"),
                max: json!("z")
            }
        );
    }

    #[test]
    fn test_between_wrong_length_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$between": [1]}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "INVALID_VALUE");
    }

    #[test]
    fn test_between_not_array_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$between": 10}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXPECTED_ARRAY");
    }

    // =========================================================================
    // $contains tests
    // =========================================================================

    #[test]
    fn test_contains() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$contains": "item"}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Contains(json!("item")));
    }

    #[test]
    fn test_contains_all() {
        let ctx = ParseContext::new();
        let result =
            parse_property_predicate(&json!({"$containsAll": ["a", "b", "c"]}), &ctx).unwrap();

        match result {
            PropertyPredicate::ContainsAll(values) => {
                assert_eq!(values.len(), 3);
            }
            _ => panic!("Expected ContainsAll variant"),
        }
    }

    #[test]
    fn test_contains_any() {
        let ctx = ParseContext::new();
        let result =
            parse_property_predicate(&json!({"$containsAny": ["x", "y"]}), &ctx).unwrap();

        match result {
            PropertyPredicate::ContainsAny(values) => {
                assert_eq!(values.len(), 2);
            }
            _ => panic!("Expected ContainsAny variant"),
        }
    }

    // =========================================================================
    // $size tests
    // =========================================================================

    #[test]
    fn test_size() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$size": 5}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Size(5));
    }

    #[test]
    fn test_size_zero() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$size": 0}), &ctx).unwrap();
        assert_eq!(result, PropertyPredicate::Size(0));
    }

    #[test]
    fn test_size_negative_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$size": -1}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "INVALID_OPERATOR_VALUE");
    }

    #[test]
    fn test_size_not_number_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$size": "five"}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "INVALID_OPERATOR_VALUE");
    }

    // =========================================================================
    // Logical operator tests ($and, $or, $not)
    // =========================================================================

    #[test]
    fn test_and_operator() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(
            &json!({"$and": [{"$gt": 0}, {"$lt": 100}]}),
            &ctx,
        )
        .unwrap();

        match result {
            PropertyPredicate::And(preds) => {
                assert_eq!(preds.len(), 2);
            }
            _ => panic!("Expected And variant"),
        }
    }

    #[test]
    fn test_or_operator() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(
            &json!({"$or": [{"$eq": "active"}, {"$eq": "pending"}]}),
            &ctx,
        )
        .unwrap();

        match result {
            PropertyPredicate::Or(preds) => {
                assert_eq!(preds.len(), 2);
            }
            _ => panic!("Expected Or variant"),
        }
    }

    #[test]
    fn test_not_operator() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$not": {"$eq": 0}}), &ctx).unwrap();

        match result {
            PropertyPredicate::Not(inner) => {
                assert!(matches!(*inner, PropertyPredicate::Equal(_)));
            }
            _ => panic!("Expected Not variant"),
        }
    }

    #[test]
    fn test_not_with_implicit_eq() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$not": 0}), &ctx).unwrap();

        match result {
            PropertyPredicate::Not(inner) => {
                assert_eq!(*inner, PropertyPredicate::Equal(json!(0)));
            }
            _ => panic!("Expected Not variant"),
        }
    }

    // =========================================================================
    // Error case tests
    // =========================================================================

    #[test]
    fn test_empty_object_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EMPTY_PREDICATE");
    }

    #[test]
    fn test_no_operators_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"nested": "object"}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EXPECTED_OPERATOR");
    }

    #[test]
    fn test_unknown_operator_error() {
        let ctx = ParseContext::new();
        let result = parse_property_predicate(&json!({"$unknown": 42}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "UNKNOWN_OPERATOR");
        assert!(err.to_string().contains("$unknown"));
    }

    #[test]
    fn test_unexpected_key_error() {
        let ctx = ParseContext::new();
        // This object has $ operator AND a non-$ key, which is an error
        let result = parse_property_predicate(&json!({"$gt": 0, "invalid": 10}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "UNEXPECTED_KEY");
    }

    // =========================================================================
    // is_property_operator tests
    // =========================================================================

    #[test]
    fn test_is_property_operator() {
        assert!(is_property_operator("$eq"));
        assert!(is_property_operator("$gt"));
        assert!(is_property_operator("$in"));
        assert!(is_property_operator("$ilike"));
        assert!(is_property_operator("$exists"));
        assert!(is_property_operator("$type"));
        assert!(is_property_operator("$between"));
        assert!(is_property_operator("$not"));

        assert!(!is_property_operator("$unknown"));
        assert!(!is_property_operator("notOperator"));
    }
}
