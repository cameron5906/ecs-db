//! Property predicates for filtering by property values.
//!
//! This module defines the various comparison operators that can be
//! applied to component properties in queries.

use serde::{Deserialize, Serialize};

/// Property predicates ($eq, $gt, $in, etc.).
///
/// These operators are used to filter entities based on component property values.
///
/// # Examples
///
/// ```rust
/// use ecsdb_query::ast::PropertyPredicate;
/// use serde_json::json;
///
/// // Equality
/// let eq = PropertyPredicate::Equal(json!(100));
///
/// // Greater than
/// let gt = PropertyPredicate::GreaterThan(json!(0));
///
/// // In a set
/// let in_set = PropertyPredicate::In(vec![json!("red"), json!("green"), json!("blue")]);
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum PropertyPredicate {
    /// Equality operator ($eq).
    /// JSON: `{ "$eq": value }`
    Equal(serde_json::Value),

    /// Not equal operator ($neq).
    /// JSON: `{ "$neq": value }`
    NotEqual(serde_json::Value),

    /// Greater than operator ($gt).
    /// JSON: `{ "$gt": value }`
    GreaterThan(serde_json::Value),

    /// Greater than or equal operator ($gte).
    /// JSON: `{ "$gte": value }`
    GreaterThanOrEqual(serde_json::Value),

    /// Less than operator ($lt).
    /// JSON: `{ "$lt": value }`
    LessThan(serde_json::Value),

    /// Less than or equal operator ($lte).
    /// JSON: `{ "$lte": value }`
    LessThanOrEqual(serde_json::Value),

    /// In operator - value must be in the set ($in).
    /// JSON: `{ "$in": [value1, value2, ...] }`
    In(Vec<serde_json::Value>),

    /// Not in operator - value must not be in the set ($nin).
    /// JSON: `{ "$nin": [value1, value2, ...] }`
    NotIn(Vec<serde_json::Value>),

    /// Case-insensitive like operator ($ilike).
    /// JSON: `{ "$ilike": "pattern%" }`
    /// Supports % as wildcard.
    ILike(String),

    /// Regular expression match ($regex).
    /// JSON: `{ "$regex": "pattern" }`
    Regex(String),

    /// Exists check - property exists (or not).
    /// JSON: `{ "$exists": true }` or `{ "$exists": false }`
    Exists(bool),

    /// Type check - property is of a certain type.
    /// JSON: `{ "$type": "string" }` (string, number, boolean, array, object, null)
    Type(ValueType),

    /// Range check - value between two bounds.
    /// JSON: `{ "$between": [min, max] }`
    Between {
        /// Minimum value (inclusive).
        min: serde_json::Value,
        /// Maximum value (inclusive).
        max: serde_json::Value,
    },

    /// Array contains - array property contains value.
    /// JSON: `{ "$contains": value }`
    Contains(serde_json::Value),

    /// Array contains all - array property contains all values.
    /// JSON: `{ "$containsAll": [value1, value2] }`
    ContainsAll(Vec<serde_json::Value>),

    /// Array contains any - array property contains at least one value.
    /// JSON: `{ "$containsAny": [value1, value2] }`
    ContainsAny(Vec<serde_json::Value>),

    /// Size check - array or string has specific size.
    /// JSON: `{ "$size": 5 }`
    Size(usize),

    /// Logical AND of predicates.
    /// JSON: `{ "$and": [{...}, {...}] }`
    And(Vec<PropertyPredicate>),

    /// Logical OR of predicates.
    /// JSON: `{ "$or": [{...}, {...}] }`
    Or(Vec<PropertyPredicate>),

    /// Logical NOT of a predicate.
    /// JSON: `{ "$not": {...} }`
    Not(Box<PropertyPredicate>),
}

impl PropertyPredicate {
    /// Create an equality predicate.
    pub fn eq(value: impl Into<serde_json::Value>) -> Self {
        PropertyPredicate::Equal(value.into())
    }

    /// Create a not-equal predicate.
    pub fn neq(value: impl Into<serde_json::Value>) -> Self {
        PropertyPredicate::NotEqual(value.into())
    }

    /// Create a greater-than predicate.
    pub fn gt(value: impl Into<serde_json::Value>) -> Self {
        PropertyPredicate::GreaterThan(value.into())
    }

    /// Create a greater-than-or-equal predicate.
    pub fn gte(value: impl Into<serde_json::Value>) -> Self {
        PropertyPredicate::GreaterThanOrEqual(value.into())
    }

    /// Create a less-than predicate.
    pub fn lt(value: impl Into<serde_json::Value>) -> Self {
        PropertyPredicate::LessThan(value.into())
    }

    /// Create a less-than-or-equal predicate.
    pub fn lte(value: impl Into<serde_json::Value>) -> Self {
        PropertyPredicate::LessThanOrEqual(value.into())
    }

    /// Create an "in" predicate.
    pub fn in_values(values: Vec<serde_json::Value>) -> Self {
        PropertyPredicate::In(values)
    }

    /// Create a "not in" predicate.
    pub fn not_in_values(values: Vec<serde_json::Value>) -> Self {
        PropertyPredicate::NotIn(values)
    }

    /// Create an ilike predicate for pattern matching.
    pub fn ilike(pattern: impl Into<String>) -> Self {
        PropertyPredicate::ILike(pattern.into())
    }

    /// Create a regex predicate.
    pub fn regex(pattern: impl Into<String>) -> Self {
        PropertyPredicate::Regex(pattern.into())
    }

    /// Create an exists predicate.
    pub fn exists(exists: bool) -> Self {
        PropertyPredicate::Exists(exists)
    }

    /// Create a type predicate.
    pub fn type_is(value_type: ValueType) -> Self {
        PropertyPredicate::Type(value_type)
    }

    /// Create a between predicate.
    pub fn between(
        min: impl Into<serde_json::Value>,
        max: impl Into<serde_json::Value>,
    ) -> Self {
        PropertyPredicate::Between {
            min: min.into(),
            max: max.into(),
        }
    }

    /// Create a contains predicate.
    pub fn contains(value: impl Into<serde_json::Value>) -> Self {
        PropertyPredicate::Contains(value.into())
    }

    /// Create a contains-all predicate.
    pub fn contains_all(values: Vec<serde_json::Value>) -> Self {
        PropertyPredicate::ContainsAll(values)
    }

    /// Create a contains-any predicate.
    pub fn contains_any(values: Vec<serde_json::Value>) -> Self {
        PropertyPredicate::ContainsAny(values)
    }

    /// Create a size predicate.
    pub fn size(size: usize) -> Self {
        PropertyPredicate::Size(size)
    }

    /// Create a logical AND of predicates.
    pub fn and(predicates: Vec<PropertyPredicate>) -> Self {
        PropertyPredicate::And(predicates)
    }

    /// Create a logical OR of predicates.
    pub fn or(predicates: Vec<PropertyPredicate>) -> Self {
        PropertyPredicate::Or(predicates)
    }

    /// Create a logical NOT of a predicate.
    pub fn negate(predicate: PropertyPredicate) -> Self {
        PropertyPredicate::Not(Box::new(predicate))
    }

    /// Check if this is a simple predicate (not compound).
    pub fn is_simple(&self) -> bool {
        !matches!(
            self,
            PropertyPredicate::And(_) | PropertyPredicate::Or(_) | PropertyPredicate::Not(_)
        )
    }

    /// Check if this predicate uses a comparison operator.
    pub fn is_comparison(&self) -> bool {
        matches!(
            self,
            PropertyPredicate::Equal(_)
                | PropertyPredicate::NotEqual(_)
                | PropertyPredicate::GreaterThan(_)
                | PropertyPredicate::GreaterThanOrEqual(_)
                | PropertyPredicate::LessThan(_)
                | PropertyPredicate::LessThanOrEqual(_)
                | PropertyPredicate::Between { .. }
        )
    }
}

/// Value types for $type predicate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ValueType {
    /// String type.
    String,
    /// Number type (integer or float).
    Number,
    /// Integer type.
    Integer,
    /// Float type.
    Float,
    /// Boolean type.
    Boolean,
    /// Array type.
    Array,
    /// Object type.
    Object,
    /// Null type.
    Null,
}

impl std::fmt::Display for ValueType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ValueType::String => write!(f, "string"),
            ValueType::Number => write!(f, "number"),
            ValueType::Integer => write!(f, "integer"),
            ValueType::Float => write!(f, "float"),
            ValueType::Boolean => write!(f, "boolean"),
            ValueType::Array => write!(f, "array"),
            ValueType::Object => write!(f, "object"),
            ValueType::Null => write!(f, "null"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_predicate_eq() {
        let pred = PropertyPredicate::eq(json!(100));
        match pred {
            PropertyPredicate::Equal(v) => assert_eq!(v, json!(100)),
            _ => panic!("Expected Equal"),
        }
    }

    #[test]
    fn test_predicate_neq() {
        let pred = PropertyPredicate::neq(json!("deleted"));
        match pred {
            PropertyPredicate::NotEqual(v) => assert_eq!(v, json!("deleted")),
            _ => panic!("Expected NotEqual"),
        }
    }

    #[test]
    fn test_predicate_gt() {
        let pred = PropertyPredicate::gt(json!(0));
        match pred {
            PropertyPredicate::GreaterThan(v) => assert_eq!(v, json!(0)),
            _ => panic!("Expected GreaterThan"),
        }
    }

    #[test]
    fn test_predicate_gte() {
        let pred = PropertyPredicate::gte(json!(18));
        match pred {
            PropertyPredicate::GreaterThanOrEqual(v) => assert_eq!(v, json!(18)),
            _ => panic!("Expected GreaterThanOrEqual"),
        }
    }

    #[test]
    fn test_predicate_lt() {
        let pred = PropertyPredicate::lt(json!(100));
        match pred {
            PropertyPredicate::LessThan(v) => assert_eq!(v, json!(100)),
            _ => panic!("Expected LessThan"),
        }
    }

    #[test]
    fn test_predicate_lte() {
        let pred = PropertyPredicate::lte(json!(99));
        match pred {
            PropertyPredicate::LessThanOrEqual(v) => assert_eq!(v, json!(99)),
            _ => panic!("Expected LessThanOrEqual"),
        }
    }

    #[test]
    fn test_predicate_in() {
        let pred = PropertyPredicate::in_values(vec![json!("red"), json!("green"), json!("blue")]);
        match pred {
            PropertyPredicate::In(values) => {
                assert_eq!(values.len(), 3);
            }
            _ => panic!("Expected In"),
        }
    }

    #[test]
    fn test_predicate_not_in() {
        let pred = PropertyPredicate::not_in_values(vec![json!("deleted"), json!("archived")]);
        match pred {
            PropertyPredicate::NotIn(values) => {
                assert_eq!(values.len(), 2);
            }
            _ => panic!("Expected NotIn"),
        }
    }

    #[test]
    fn test_predicate_ilike() {
        let pred = PropertyPredicate::ilike("john%");
        match pred {
            PropertyPredicate::ILike(pattern) => assert_eq!(pattern, "john%"),
            _ => panic!("Expected ILike"),
        }
    }

    #[test]
    fn test_predicate_regex() {
        let pred = PropertyPredicate::regex(r"^[a-z]+$");
        match pred {
            PropertyPredicate::Regex(pattern) => assert_eq!(pattern, r"^[a-z]+$"),
            _ => panic!("Expected Regex"),
        }
    }

    #[test]
    fn test_predicate_exists() {
        let pred_true = PropertyPredicate::exists(true);
        let pred_false = PropertyPredicate::exists(false);
        assert!(matches!(pred_true, PropertyPredicate::Exists(true)));
        assert!(matches!(pred_false, PropertyPredicate::Exists(false)));
    }

    #[test]
    fn test_predicate_type() {
        let pred = PropertyPredicate::type_is(ValueType::String);
        match pred {
            PropertyPredicate::Type(t) => assert_eq!(t, ValueType::String),
            _ => panic!("Expected Type"),
        }
    }

    #[test]
    fn test_predicate_between() {
        let pred = PropertyPredicate::between(json!(0), json!(100));
        match pred {
            PropertyPredicate::Between { min, max } => {
                assert_eq!(min, json!(0));
                assert_eq!(max, json!(100));
            }
            _ => panic!("Expected Between"),
        }
    }

    #[test]
    fn test_predicate_contains() {
        let pred = PropertyPredicate::contains(json!("item"));
        match pred {
            PropertyPredicate::Contains(v) => assert_eq!(v, json!("item")),
            _ => panic!("Expected Contains"),
        }
    }

    #[test]
    fn test_predicate_size() {
        let pred = PropertyPredicate::size(5);
        match pred {
            PropertyPredicate::Size(s) => assert_eq!(s, 5),
            _ => panic!("Expected Size"),
        }
    }

    #[test]
    fn test_predicate_and() {
        let pred = PropertyPredicate::and(vec![
            PropertyPredicate::gt(json!(0)),
            PropertyPredicate::lt(json!(100)),
        ]);
        match pred {
            PropertyPredicate::And(preds) => assert_eq!(preds.len(), 2),
            _ => panic!("Expected And"),
        }
    }

    #[test]
    fn test_predicate_or() {
        let pred = PropertyPredicate::or(vec![
            PropertyPredicate::eq(json!("active")),
            PropertyPredicate::eq(json!("pending")),
        ]);
        match pred {
            PropertyPredicate::Or(preds) => assert_eq!(preds.len(), 2),
            _ => panic!("Expected Or"),
        }
    }

    #[test]
    fn test_predicate_not() {
        let pred = PropertyPredicate::negate(PropertyPredicate::eq(json!(null)));
        match pred {
            PropertyPredicate::Not(inner) => {
                assert!(matches!(*inner, PropertyPredicate::Equal(_)));
            }
            _ => panic!("Expected Not"),
        }
    }

    #[test]
    fn test_is_simple() {
        assert!(PropertyPredicate::eq(json!(1)).is_simple());
        assert!(PropertyPredicate::gt(json!(0)).is_simple());
        assert!(PropertyPredicate::ilike("test").is_simple());

        assert!(!PropertyPredicate::and(vec![]).is_simple());
        assert!(!PropertyPredicate::or(vec![]).is_simple());
        assert!(!PropertyPredicate::negate(PropertyPredicate::eq(json!(1))).is_simple());
    }

    #[test]
    fn test_is_comparison() {
        assert!(PropertyPredicate::eq(json!(1)).is_comparison());
        assert!(PropertyPredicate::neq(json!(1)).is_comparison());
        assert!(PropertyPredicate::gt(json!(1)).is_comparison());
        assert!(PropertyPredicate::gte(json!(1)).is_comparison());
        assert!(PropertyPredicate::lt(json!(1)).is_comparison());
        assert!(PropertyPredicate::lte(json!(1)).is_comparison());
        assert!(PropertyPredicate::between(json!(0), json!(10)).is_comparison());

        assert!(!PropertyPredicate::in_values(vec![]).is_comparison());
        assert!(!PropertyPredicate::ilike("test").is_comparison());
        assert!(!PropertyPredicate::exists(true).is_comparison());
    }

    #[test]
    fn test_value_type_display() {
        assert_eq!(format!("{}", ValueType::String), "string");
        assert_eq!(format!("{}", ValueType::Number), "number");
        assert_eq!(format!("{}", ValueType::Boolean), "boolean");
        assert_eq!(format!("{}", ValueType::Array), "array");
        assert_eq!(format!("{}", ValueType::Object), "object");
        assert_eq!(format!("{}", ValueType::Null), "null");
    }

    #[test]
    fn test_serialization_round_trip() {
        let pred = PropertyPredicate::and(vec![
            PropertyPredicate::gt(json!(0)),
            PropertyPredicate::lt(json!(100)),
            PropertyPredicate::negate(PropertyPredicate::eq(json!(50))),
        ]);

        let json_str = serde_json::to_string(&pred).unwrap();
        let restored: PropertyPredicate = serde_json::from_str(&json_str).unwrap();
        assert_eq!(pred, restored);
    }
}
