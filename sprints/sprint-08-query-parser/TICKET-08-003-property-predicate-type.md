# TICKET-08-003: PropertyPredicate Type

## Metadata
- **Sprint:** 08
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-08-001
- **Blocks:** TICKET-08-006, TICKET-08-009

## Description
Define the `PropertyPredicate` enum that represents comparison operations on component properties. This type captures all the property-level filtering operators from Nebula.Queries including equality (`$eq`, `$neq`), ordering (`$gt`, `$gte`, `$lt`, `$lte`), set membership (`$in`, `$nin`), and pattern matching (`$ilike`). The predicate types must handle various JSON value types including strings, numbers, booleans, arrays, and null.

## Acceptance Criteria
- [ ] `PropertyPredicate` enum defined with all comparison operators
- [ ] `JsonValue` wrapper for type-safe value handling
- [ ] Support for all JSON primitive types (string, number, bool, null)
- [ ] Array support for `$in` and `$nin` operators
- [ ] Pattern matching with SQL ILIKE semantics for `$ilike`
- [ ] Serialization/deserialization support
- [ ] Evaluation method for runtime predicate checking

## Technical Details

### Data Structures
```rust
// ecsdb-query/src/ast/predicate.rs

use serde::{Deserialize, Serialize};
use serde_json::Value as RawJsonValue;
use std::cmp::Ordering;

/// Comparison operators for property predicates in Nebula.Queries.
///
/// These operators can be applied to component properties to filter entities
/// based on their property values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PropertyPredicate {
    /// Equality: property == value
    /// JSON: `{ "property": { "$eq": value } }` or `{ "property": value }`
    Eq(JsonValue),

    /// Inequality: property != value
    /// JSON: `{ "property": { "$neq": value } }`
    Neq(JsonValue),

    /// Greater than: property > value
    /// JSON: `{ "property": { "$gt": value } }`
    Gt(JsonValue),

    /// Greater than or equal: property >= value
    /// JSON: `{ "property": { "$gte": value } }`
    Gte(JsonValue),

    /// Less than: property < value
    /// JSON: `{ "property": { "$lt": value } }`
    Lt(JsonValue),

    /// Less than or equal: property <= value
    /// JSON: `{ "property": { "$lte": value } }`
    Lte(JsonValue),

    /// Set membership: property IN [values]
    /// JSON: `{ "property": { "$in": [v1, v2, ...] } }`
    In(Vec<JsonValue>),

    /// Set non-membership: property NOT IN [values]
    /// JSON: `{ "property": { "$nin": [v1, v2, ...] } }`
    Nin(Vec<JsonValue>),

    /// Case-insensitive LIKE pattern match (SQL ILIKE semantics)
    /// Uses % for any sequence, _ for single character
    /// JSON: `{ "property": { "$ilike": "pattern%" } }`
    Ilike(String),

    /// Property exists (is not null/undefined)
    /// JSON: `{ "property": { "$exists": true } }`
    Exists(bool),

    /// Logical AND of multiple predicates on same property
    /// JSON: `{ "property": { "$gt": 0, "$lt": 100 } }`
    And(Vec<PropertyPredicate>),
}

/// A type-safe JSON value wrapper for predicate operands.
///
/// This ensures proper comparison semantics across different JSON types
/// and provides helpful conversion methods.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Integer(i64),
    Float(f64),
    String(String),
    Array(Vec<JsonValue>),
}

impl JsonValue {
    /// Create from a raw serde_json Value
    pub fn from_raw(value: RawJsonValue) -> Option<Self> {
        match value {
            RawJsonValue::Null => Some(JsonValue::Null),
            RawJsonValue::Bool(b) => Some(JsonValue::Bool(b)),
            RawJsonValue::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Some(JsonValue::Integer(i))
                } else if let Some(f) = n.as_f64() {
                    Some(JsonValue::Float(f))
                } else {
                    None
                }
            }
            RawJsonValue::String(s) => Some(JsonValue::String(s)),
            RawJsonValue::Array(arr) => {
                let converted: Option<Vec<_>> = arr.into_iter().map(JsonValue::from_raw).collect();
                converted.map(JsonValue::Array)
            }
            RawJsonValue::Object(_) => None,
        }
    }

    /// Convert to raw serde_json Value
    pub fn to_raw(&self) -> RawJsonValue {
        match self {
            JsonValue::Null => RawJsonValue::Null,
            JsonValue::Bool(b) => RawJsonValue::Bool(*b),
            JsonValue::Integer(i) => RawJsonValue::Number((*i).into()),
            JsonValue::Float(f) => {
                serde_json::Number::from_f64(*f)
                    .map(RawJsonValue::Number)
                    .unwrap_or(RawJsonValue::Null)
            }
            JsonValue::String(s) => RawJsonValue::String(s.clone()),
            JsonValue::Array(arr) => {
                RawJsonValue::Array(arr.iter().map(|v| v.to_raw()).collect())
            }
        }
    }

    /// Get the type name for error messages
    pub fn type_name(&self) -> &'static str {
        match self {
            JsonValue::Null => "null",
            JsonValue::Bool(_) => "boolean",
            JsonValue::Integer(_) => "integer",
            JsonValue::Float(_) => "float",
            JsonValue::String(_) => "string",
            JsonValue::Array(_) => "array",
        }
    }

    /// Check if this value is numeric (integer or float)
    pub fn is_numeric(&self) -> bool {
        matches!(self, JsonValue::Integer(_) | JsonValue::Float(_))
    }

    /// Try to compare two values, returning None if incomparable
    pub fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (JsonValue::Null, JsonValue::Null) => Some(Ordering::Equal),
            (JsonValue::Bool(a), JsonValue::Bool(b)) => a.partial_cmp(b),
            (JsonValue::Integer(a), JsonValue::Integer(b)) => a.partial_cmp(b),
            (JsonValue::Float(a), JsonValue::Float(b)) => a.partial_cmp(b),
            (JsonValue::Integer(a), JsonValue::Float(b)) => (*a as f64).partial_cmp(b),
            (JsonValue::Float(a), JsonValue::Integer(b)) => a.partial_cmp(&(*b as f64)),
            (JsonValue::String(a), JsonValue::String(b)) => a.partial_cmp(b),
            _ => None,
        }
    }
}

impl PartialEq for JsonValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (JsonValue::Null, JsonValue::Null) => true,
            (JsonValue::Bool(a), JsonValue::Bool(b)) => a == b,
            (JsonValue::Integer(a), JsonValue::Integer(b)) => a == b,
            (JsonValue::Float(a), JsonValue::Float(b)) => {
                (a - b).abs() < f64::EPSILON || (a.is_nan() && b.is_nan())
            }
            (JsonValue::Integer(a), JsonValue::Float(b)) => (*a as f64 - b).abs() < f64::EPSILON,
            (JsonValue::Float(a), JsonValue::Integer(b)) => (a - *b as f64).abs() < f64::EPSILON,
            (JsonValue::String(a), JsonValue::String(b)) => a == b,
            (JsonValue::Array(a), JsonValue::Array(b)) => a == b,
            _ => false,
        }
    }
}

impl From<i64> for JsonValue {
    fn from(v: i64) -> Self {
        JsonValue::Integer(v)
    }
}

impl From<f64> for JsonValue {
    fn from(v: f64) -> Self {
        JsonValue::Float(v)
    }
}

impl From<bool> for JsonValue {
    fn from(v: bool) -> Self {
        JsonValue::Bool(v)
    }
}

impl From<String> for JsonValue {
    fn from(v: String) -> Self {
        JsonValue::String(v)
    }
}

impl From<&str> for JsonValue {
    fn from(v: &str) -> Self {
        JsonValue::String(v.to_string())
    }
}

impl PropertyPredicate {
    /// Create an equality predicate
    pub fn eq(value: impl Into<JsonValue>) -> Self {
        PropertyPredicate::Eq(value.into())
    }

    /// Create an inequality predicate
    pub fn neq(value: impl Into<JsonValue>) -> Self {
        PropertyPredicate::Neq(value.into())
    }

    /// Create a greater-than predicate
    pub fn gt(value: impl Into<JsonValue>) -> Self {
        PropertyPredicate::Gt(value.into())
    }

    /// Create a greater-than-or-equal predicate
    pub fn gte(value: impl Into<JsonValue>) -> Self {
        PropertyPredicate::Gte(value.into())
    }

    /// Create a less-than predicate
    pub fn lt(value: impl Into<JsonValue>) -> Self {
        PropertyPredicate::Lt(value.into())
    }

    /// Create a less-than-or-equal predicate
    pub fn lte(value: impl Into<JsonValue>) -> Self {
        PropertyPredicate::Lte(value.into())
    }

    /// Create an IN predicate
    pub fn in_values(values: Vec<JsonValue>) -> Self {
        PropertyPredicate::In(values)
    }

    /// Create a NOT IN predicate
    pub fn not_in_values(values: Vec<JsonValue>) -> Self {
        PropertyPredicate::Nin(values)
    }

    /// Create an ILIKE pattern predicate
    pub fn ilike(pattern: impl Into<String>) -> Self {
        PropertyPredicate::Ilike(pattern.into())
    }

    /// Evaluate this predicate against a value
    pub fn evaluate(&self, value: &JsonValue) -> bool {
        match self {
            PropertyPredicate::Eq(expected) => value == expected,
            PropertyPredicate::Neq(expected) => value != expected,
            PropertyPredicate::Gt(expected) => {
                value.partial_cmp(expected) == Some(Ordering::Greater)
            }
            PropertyPredicate::Gte(expected) => {
                matches!(value.partial_cmp(expected), Some(Ordering::Greater | Ordering::Equal))
            }
            PropertyPredicate::Lt(expected) => {
                value.partial_cmp(expected) == Some(Ordering::Less)
            }
            PropertyPredicate::Lte(expected) => {
                matches!(value.partial_cmp(expected), Some(Ordering::Less | Ordering::Equal))
            }
            PropertyPredicate::In(values) => values.iter().any(|v| v == value),
            PropertyPredicate::Nin(values) => !values.iter().any(|v| v == value),
            PropertyPredicate::Ilike(pattern) => {
                if let JsonValue::String(s) = value {
                    ilike_match(pattern, s)
                } else {
                    false
                }
            }
            PropertyPredicate::Exists(should_exist) => {
                let exists = !matches!(value, JsonValue::Null);
                exists == *should_exist
            }
            PropertyPredicate::And(predicates) => {
                predicates.iter().all(|p| p.evaluate(value))
            }
        }
    }

    /// Get the operator name for error messages
    pub fn operator_name(&self) -> &'static str {
        match self {
            PropertyPredicate::Eq(_) => "$eq",
            PropertyPredicate::Neq(_) => "$neq",
            PropertyPredicate::Gt(_) => "$gt",
            PropertyPredicate::Gte(_) => "$gte",
            PropertyPredicate::Lt(_) => "$lt",
            PropertyPredicate::Lte(_) => "$lte",
            PropertyPredicate::In(_) => "$in",
            PropertyPredicate::Nin(_) => "$nin",
            PropertyPredicate::Ilike(_) => "$ilike",
            PropertyPredicate::Exists(_) => "$exists",
            PropertyPredicate::And(_) => "$and",
        }
    }
}

/// Match a string against an ILIKE pattern (case-insensitive)
/// % matches any sequence of characters
/// _ matches any single character
fn ilike_match(pattern: &str, value: &str) -> bool {
    let pattern_lower = pattern.to_lowercase();
    let value_lower = value.to_lowercase();

    let pattern_chars: Vec<char> = pattern_lower.chars().collect();
    let value_chars: Vec<char> = value_lower.chars().collect();

    ilike_match_recursive(&pattern_chars, &value_chars, 0, 0)
}

fn ilike_match_recursive(
    pattern: &[char],
    value: &[char],
    pi: usize,
    vi: usize,
) -> bool {
    if pi == pattern.len() {
        return vi == value.len();
    }

    match pattern[pi] {
        '%' => {
            // % matches zero or more characters
            for i in vi..=value.len() {
                if ilike_match_recursive(pattern, value, pi + 1, i) {
                    return true;
                }
            }
            false
        }
        '_' => {
            // _ matches exactly one character
            if vi < value.len() {
                ilike_match_recursive(pattern, value, pi + 1, vi + 1)
            } else {
                false
            }
        }
        c => {
            // Regular character must match
            if vi < value.len() && value[vi] == c {
                ilike_match_recursive(pattern, value, pi + 1, vi + 1)
            } else {
                false
            }
        }
    }
}
```

### Interfaces/Traits
```rust
impl std::fmt::Display for PropertyPredicate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PropertyPredicate::Eq(v) => write!(f, "== {:?}", v),
            PropertyPredicate::Neq(v) => write!(f, "!= {:?}", v),
            PropertyPredicate::Gt(v) => write!(f, "> {:?}", v),
            PropertyPredicate::Gte(v) => write!(f, ">= {:?}", v),
            PropertyPredicate::Lt(v) => write!(f, "< {:?}", v),
            PropertyPredicate::Lte(v) => write!(f, "<= {:?}", v),
            PropertyPredicate::In(vs) => write!(f, "IN {:?}", vs),
            PropertyPredicate::Nin(vs) => write!(f, "NOT IN {:?}", vs),
            PropertyPredicate::Ilike(p) => write!(f, "ILIKE '{}'", p),
            PropertyPredicate::Exists(b) => write!(f, "EXISTS {}", b),
            PropertyPredicate::And(ps) => {
                write!(f, "AND(")?;
                for (i, p) in ps.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", p)?;
                }
                write!(f, ")")
            }
        }
    }
}
```

### Implementation Notes
- Float comparison uses epsilon for approximate equality
- ILIKE implementation uses recursive backtracking (consider optimization for production)
- `JsonValue::Array` is only used for `$in`/`$nin` operands, not as comparable values
- Mixed integer/float comparison promotes integer to float
- Null handling: null only equals null, all comparisons with null return false

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/ast/predicate.rs` | Create | PropertyPredicate enum definition |
| `ecsdb-query/src/ast/mod.rs` | Modify | Export predicate types |

## Testing Requirements
- [ ] Unit tests for each predicate operator
- [ ] Tests for JsonValue type conversions
- [ ] Tests for JsonValue comparison semantics
- [ ] Tests for ILIKE pattern matching
- [ ] Tests for evaluate() method
- [ ] Edge cases: null handling, type mismatches, empty arrays

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types
- [ ] Code reviewed
