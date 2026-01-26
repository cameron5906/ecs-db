# TICKET-08-006: Property Scope Parser

## Metadata
- **Sprint:** 08
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-08-003, TICKET-08-010
- **Blocks:** TICKET-08-009

## Description
Implement the property scope parser that handles property-level comparison operators in Nebula.Queries. When a property key is encountered within a component filter, its value is parsed to extract comparison operators (`$eq`, `$neq`, `$gt`, `$gte`, `$lt`, `$lte`, `$in`, `$nin`, `$ilike`). This parser handles both explicit operator syntax (`{ "$gt": 10 }`) and implicit equality (`10` means `$eq: 10`).

## Acceptance Criteria
- [ ] Parse implicit equality: `{ "x": 10 }` as `$eq`
- [ ] Parse explicit `$eq`: `{ "x": { "$eq": 10 } }`
- [ ] Parse `$neq` for inequality comparisons
- [ ] Parse `$gt`, `$gte`, `$lt`, `$lte` for ordering
- [ ] Parse `$in` with array of values
- [ ] Parse `$nin` with array of values
- [ ] Parse `$ilike` with pattern string
- [ ] Support multiple operators on same property: `{ "$gt": 0, "$lt": 100 }`
- [ ] Convert JSON values to `JsonValue` type
- [ ] Proper error messages for invalid operator usage

## Technical Details

### Data Structures
```rust
// ecsdb-query/src/parser/property.rs

use serde_json::{Map, Value};
use crate::ast::predicate::{PropertyPredicate, JsonValue};
use crate::error::{ParseError, ParseErrorKind};
use super::root::ParseContext;

/// Parse a property value into a PropertyPredicate
pub fn parse_property_predicate(
    value: &Value,
    ctx: &ParseContext,
) -> Result<PropertyPredicate, ParseError> {
    match value {
        Value::Object(map) => parse_predicate_object(map, ctx),
        _ => parse_implicit_eq(value, ctx),
    }
}

/// Parse an implicit equality predicate (shorthand syntax)
fn parse_implicit_eq(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let json_value = convert_json_value(value, ctx)?;
    Ok(PropertyPredicate::Eq(json_value))
}

/// Parse an object containing comparison operators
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

/// Parse a single operator and its value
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
        "$exists" => parse_exists(value, ctx),
        _ if operator.starts_with('$') => {
            Err(ctx.error(ParseErrorKind::UnknownOperator {
                operator: operator.to_string(),
            }))
        }
        _ => Err(ctx.error(ParseErrorKind::UnexpectedKey {
            key: operator.to_string(),
            hint: Some("property predicates should use operators like $eq, $gt, etc.".to_string()),
        })),
    }
}

/// Parse $eq operator
fn parse_eq(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let json_value = convert_json_value(value, ctx)?;
    Ok(PropertyPredicate::Eq(json_value))
}

/// Parse $neq operator
fn parse_neq(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let json_value = convert_json_value(value, ctx)?;
    Ok(PropertyPredicate::Neq(json_value))
}

/// Parse $gt operator
fn parse_gt(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let json_value = convert_comparable_value(value, ctx, "$gt")?;
    Ok(PropertyPredicate::Gt(json_value))
}

/// Parse $gte operator
fn parse_gte(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let json_value = convert_comparable_value(value, ctx, "$gte")?;
    Ok(PropertyPredicate::Gte(json_value))
}

/// Parse $lt operator
fn parse_lt(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let json_value = convert_comparable_value(value, ctx, "$lt")?;
    Ok(PropertyPredicate::Lt(json_value))
}

/// Parse $lte operator
fn parse_lte(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let json_value = convert_comparable_value(value, ctx, "$lte")?;
    Ok(PropertyPredicate::Lte(json_value))
}

/// Parse $in operator (expects array)
fn parse_in(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let values = parse_value_array(value, ctx, "$in")?;
    Ok(PropertyPredicate::In(values))
}

/// Parse $nin operator (expects array)
fn parse_nin(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let values = parse_value_array(value, ctx, "$nin")?;
    Ok(PropertyPredicate::Nin(values))
}

/// Parse $ilike operator (expects string pattern)
fn parse_ilike(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let pattern = value.as_str().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedString {
            found: value_type_name(value).to_string(),
        })
    })?;

    validate_ilike_pattern(pattern, ctx)?;
    Ok(PropertyPredicate::Ilike(pattern.to_string()))
}

/// Parse $exists operator (expects boolean)
fn parse_exists(value: &Value, ctx: &ParseContext) -> Result<PropertyPredicate, ParseError> {
    let exists = value.as_bool().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedBoolean {
            found: value_type_name(value).to_string(),
        })
    })?;
    Ok(PropertyPredicate::Exists(exists))
}

/// Parse an array of values for $in/$nin
fn parse_value_array(
    value: &Value,
    ctx: &ParseContext,
    operator: &str,
) -> Result<Vec<JsonValue>, ParseError> {
    let array = value.as_array().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedArray {
            found: value_type_name(value).to_string(),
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
        .map(|(i, v)| convert_json_value(v, &ctx.push_index(i)))
        .collect()
}

/// Convert a JSON value to our JsonValue type
fn convert_json_value(value: &Value, ctx: &ParseContext) -> Result<JsonValue, ParseError> {
    match value {
        Value::Null => Ok(JsonValue::Null),
        Value::Bool(b) => Ok(JsonValue::Bool(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(JsonValue::Integer(i))
            } else if let Some(f) = n.as_f64() {
                Ok(JsonValue::Float(f))
            } else {
                Err(ctx.error(ParseErrorKind::InvalidNumber {
                    value: n.to_string(),
                }))
            }
        }
        Value::String(s) => Ok(JsonValue::String(s.clone())),
        Value::Array(arr) => {
            let values: Result<Vec<JsonValue>, ParseError> = arr
                .iter()
                .enumerate()
                .map(|(i, v)| convert_json_value(v, &ctx.push_index(i)))
                .collect();
            Ok(JsonValue::Array(values?))
        }
        Value::Object(_) => Err(ctx.error(ParseErrorKind::UnexpectedObject {
            hint: Some("objects cannot be used as comparison values".to_string()),
        })),
    }
}

/// Convert a JSON value that must be comparable (for ordering operators)
fn convert_comparable_value(
    value: &Value,
    ctx: &ParseContext,
    operator: &str,
) -> Result<JsonValue, ParseError> {
    let json_value = convert_json_value(value, ctx)?;

    match &json_value {
        JsonValue::Integer(_) | JsonValue::Float(_) | JsonValue::String(_) => Ok(json_value),
        JsonValue::Null => Err(ctx.error(ParseErrorKind::InvalidOperatorValue {
            operator: operator.to_string(),
            value_type: "null".to_string(),
            hint: Some("null cannot be compared with ordering operators".to_string()),
        })),
        JsonValue::Bool(_) => Err(ctx.error(ParseErrorKind::InvalidOperatorValue {
            operator: operator.to_string(),
            value_type: "boolean".to_string(),
            hint: Some("use $eq or $neq for boolean comparisons".to_string()),
        })),
        JsonValue::Array(_) => Err(ctx.error(ParseErrorKind::InvalidOperatorValue {
            operator: operator.to_string(),
            value_type: "array".to_string(),
            hint: Some("arrays cannot be compared with ordering operators".to_string()),
        })),
    }
}

/// Validate an ILIKE pattern
fn validate_ilike_pattern(pattern: &str, ctx: &ParseContext) -> Result<(), ParseError> {
    if pattern.is_empty() {
        return Err(ctx.error(ParseErrorKind::EmptyPattern {
            operator: "$ilike".to_string(),
        }));
    }

    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if chars.peek().is_none() {
                return Err(ctx.error(ParseErrorKind::InvalidPattern {
                    pattern: pattern.to_string(),
                    reason: "trailing backslash".to_string(),
                }));
            }
            chars.next();
        }
    }

    Ok(())
}

fn value_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}
```

### Interfaces/Traits
```rust
/// Recognized property operators
pub const PROPERTY_OPERATORS: &[&str] = &[
    "$eq", "$neq", "$gt", "$gte", "$lt", "$lte", "$in", "$nin", "$ilike", "$exists"
];

/// Check if a key is a known property operator
pub fn is_property_operator(key: &str) -> bool {
    PROPERTY_OPERATORS.contains(&key)
}

/// Get help text for an operator
pub fn operator_help(operator: &str) -> Option<&'static str> {
    match operator {
        "$eq" => Some("Equality comparison: { \"$eq\": value }"),
        "$neq" => Some("Inequality comparison: { \"$neq\": value }"),
        "$gt" => Some("Greater than: { \"$gt\": number_or_string }"),
        "$gte" => Some("Greater than or equal: { \"$gte\": number_or_string }"),
        "$lt" => Some("Less than: { \"$lt\": number_or_string }"),
        "$lte" => Some("Less than or equal: { \"$lte\": number_or_string }"),
        "$in" => Some("Set membership: { \"$in\": [value1, value2, ...] }"),
        "$nin" => Some("Not in set: { \"$nin\": [value1, value2, ...] }"),
        "$ilike" => Some("Case-insensitive pattern match: { \"$ilike\": \"pattern%\" }"),
        "$exists" => Some("Property existence check: { \"$exists\": true/false }"),
        _ => None,
    }
}
```

### Implementation Notes
- Implicit equality: `"x": 5` is shorthand for `"x": { "$eq": 5 }`
- Multiple operators combine with AND: `{ "$gt": 0, "$lt": 100 }`
- Ordering operators (`$gt`, `$gte`, `$lt`, `$lte`) only work on numbers and strings
- `$in`/`$nin` require non-empty arrays
- `$ilike` uses SQL ILIKE semantics: `%` = any chars, `_` = single char
- Backslash escapes pattern characters in `$ilike`
- Nested objects are not allowed as comparison values

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/parser/property.rs` | Create | Property scope parsing logic |
| `ecsdb-query/src/parser/mod.rs` | Modify | Export property parser |

## Testing Requirements
- [ ] Unit tests for implicit equality
- [ ] Unit tests for each explicit operator
- [ ] Tests for multiple operators on same property
- [ ] Tests for $in/$nin with various value types
- [ ] Tests for $ilike pattern validation
- [ ] Tests for type restrictions on ordering operators
- [ ] Error case tests for invalid operator values

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types
- [ ] Code reviewed
