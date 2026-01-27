//! Error types for query parsing and validation.
//!
//! This module provides comprehensive error types with detailed location
//! information, machine-readable error codes, and actionable hints.
//!
//! # Error Types
//!
//! - [`ParseError`]: Errors during query parsing with location tracking
//! - [`ParseErrorKind`]: Specific error categories for parser failures
//! - [`ValidationError`]: Errors during schema validation
//! - [`Location`]: Error location tracking (JSON path or line/column)
//!
//! # Example
//!
//! ```rust
//! use ecsdb_query::error::{ParseError, ParseErrorKind, Location};
//!
//! // Create a parse error with location
//! let error = ParseError::new(
//!     ParseErrorKind::UnknownOperator { operator: "$foo".to_string() },
//!     Location::json_path("Position.x.$foo"),
//! );
//!
//! // Get machine-readable error code
//! assert_eq!(error.code(), "UNKNOWN_OPERATOR");
//!
//! // Format for display
//! println!("{}", error);
//! ```

mod location;

pub use location::Location;

use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;

/// Error returned by the query parser.
///
/// Contains the error kind, location, and optional cause for nested errors.
#[derive(Debug, Clone, Error)]
pub struct ParseError {
    /// The kind of error that occurred.
    pub kind: ParseErrorKind,
    /// Location in the query where the error occurred.
    pub location: Location,
    /// Optional chain of causes for nested errors.
    pub cause: Option<Box<ParseError>>,
}

impl ParseError {
    /// Create a new parse error.
    pub fn new(kind: ParseErrorKind, location: Location) -> Self {
        Self {
            kind,
            location,
            cause: None,
        }
    }

    /// Create a parse error at an unknown location.
    pub fn at_unknown(kind: ParseErrorKind) -> Self {
        Self::new(kind, Location::Unknown)
    }

    /// Create a parse error at the root location.
    pub fn at_root(kind: ParseErrorKind) -> Self {
        Self::new(kind, Location::root())
    }

    /// Add a cause to this error (for error chaining).
    pub fn with_cause(mut self, cause: ParseError) -> Self {
        self.cause = Some(Box::new(cause));
        self
    }

    /// Create a JSON syntax error from serde_json error.
    pub fn json_syntax(error: &serde_json::Error) -> Self {
        Self::new(
            ParseErrorKind::JsonSyntax {
                message: error.to_string(),
                line: error.line(),
                column: error.column(),
            },
            Location::Position {
                line: error.line(),
                column: error.column(),
            },
        )
    }

    /// Get a machine-readable error code.
    pub fn code(&self) -> &'static str {
        self.kind.code()
    }

    /// Get the JSON path where the error occurred (if available).
    pub fn path(&self) -> Option<&str> {
        self.location.as_path()
    }

    /// Get line and column where the error occurred (if available).
    pub fn position(&self) -> Option<(usize, usize)> {
        self.location.as_position()
    }

    /// Get the hint for this error (if available).
    pub fn hint(&self) -> Option<&str> {
        self.kind.hint()
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.kind, self.location)?;
        if let Some(hint) = self.kind.hint() {
            write!(f, " (hint: {})", hint)?;
        }
        if let Some(cause) = &self.cause {
            write!(f, "\n  caused by: {}", cause)?;
        }
        Ok(())
    }
}

/// Categories of parse errors.
///
/// Each variant represents a specific failure mode with relevant context.
/// Error codes are stable for programmatic handling.
#[derive(Debug, Clone, Error, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum ParseErrorKind {
    /// JSON syntax error.
    #[error("JSON syntax error: {message}")]
    JsonSyntax {
        /// Error message from JSON parser.
        message: String,
        /// Line number.
        line: usize,
        /// Column number.
        column: usize,
    },

    /// Expected an object, found something else.
    #[error("expected object, found {found}")]
    ExpectedObject {
        /// What was found instead.
        found: String,
    },

    /// Expected an array, found something else.
    #[error("expected array, found {found}")]
    ExpectedArray {
        /// What was found instead.
        found: String,
    },

    /// Expected a string, found something else.
    #[error("expected string, found {found}")]
    ExpectedString {
        /// What was found instead.
        found: String,
    },

    /// Expected a boolean, found something else.
    #[error("expected boolean, found {found}")]
    ExpectedBoolean {
        /// What was found instead.
        found: String,
    },

    /// Expected a number, found something else.
    #[error("expected number, found {found}")]
    ExpectedNumber {
        /// What was found instead.
        found: String,
    },

    /// Expected string or array, found something else.
    #[error("expected string or array, found {found}")]
    ExpectedStringOrArray {
        /// What was found instead.
        found: String,
    },

    /// Expected string or object, found something else.
    #[error("expected string or object, found {found}")]
    ExpectedStringOrObject {
        /// What was found instead.
        found: String,
    },

    /// Expected boolean or object, found something else.
    #[error("expected boolean or object, found {found}")]
    ExpectedBoolOrObject {
        /// What was found instead.
        found: String,
    },

    /// Expected object or array, found something else.
    #[error("expected object or array, found {found}")]
    ExpectedObjectOrArray {
        /// What was found instead.
        found: String,
    },

    /// Expected a timestamp (ISO 8601 or Unix milliseconds).
    #[error("expected timestamp (ISO 8601 or Unix milliseconds), found {found}")]
    ExpectedTimestamp {
        /// What was found instead.
        found: String,
        /// Optional hint.
        hint: Option<String>,
    },

    /// Expected an operator (e.g., $eq, $gt).
    #[error("expected operator (e.g., $eq, $gt), found '{found}'")]
    ExpectedOperator {
        /// What was found instead.
        found: String,
        /// Optional hint.
        hint: Option<String>,
    },

    /// Unknown operator.
    #[error("unknown operator '{operator}'")]
    UnknownOperator {
        /// The unknown operator.
        operator: String,
    },

    /// Operator not allowed in current scope.
    #[error("operator '{operator}' not allowed in {scope} scope")]
    OperatorNotAllowedHere {
        /// The operator.
        operator: String,
        /// The current scope.
        scope: String,
        /// Optional hint.
        hint: Option<String>,
    },

    /// Operator cannot be combined with other keys.
    #[error("operator '{operator}' cannot be combined with other keys")]
    ExclusiveOperator {
        /// The operator.
        operator: String,
        /// Optional hint.
        hint: Option<String>,
    },

    /// Invalid UUID format.
    #[error("invalid UUID: '{value}'")]
    InvalidUuid {
        /// The invalid value.
        value: String,
    },

    /// Invalid timestamp format.
    #[error("invalid timestamp: '{value}'")]
    InvalidTimestamp {
        /// The invalid value.
        value: String,
        /// Optional hint.
        hint: Option<String>,
    },

    /// Invalid time range (from > to).
    #[error("invalid time range: {from} to {to}")]
    InvalidTimeRange {
        /// Start of range.
        from: String,
        /// End of range.
        to: String,
        /// Optional hint.
        hint: Option<String>,
    },

    /// Invalid number format.
    #[error("invalid number: '{value}'")]
    InvalidNumber {
        /// The invalid value.
        value: String,
    },

    /// Invalid component name.
    #[error("invalid component name: '{name}'")]
    InvalidComponentName {
        /// The invalid name.
        name: String,
        /// Optional hint.
        hint: Option<String>,
    },

    /// Component name is empty.
    #[error("component name cannot be empty")]
    EmptyComponentName,

    /// Invalid property reference.
    #[error("invalid property reference: '{value}'")]
    InvalidPropertyRef {
        /// The invalid value.
        value: String,
        /// Optional hint.
        hint: Option<String>,
    },

    /// Invalid value for context.
    #[error("invalid value: expected {expected}, found {found}")]
    InvalidValue {
        /// What was expected.
        expected: String,
        /// What was found.
        found: String,
        /// Optional hint.
        hint: Option<String>,
    },

    /// Invalid value for operator.
    #[error("operator '{operator}' requires {value_type} value")]
    InvalidOperatorValue {
        /// The operator.
        operator: String,
        /// Expected value type.
        value_type: String,
        /// Optional hint.
        hint: Option<String>,
    },

    /// Empty array for operator that requires non-empty array.
    #[error("empty array for '{operator}' operator")]
    EmptyArray {
        /// The operator.
        operator: String,
    },

    /// Empty predicate object.
    #[error("empty predicate object")]
    EmptyPredicateObject,

    /// Empty query.
    #[error("empty query")]
    EmptyQuery,

    /// Null query.
    #[error("null query")]
    NullQuery,

    /// Missing required field.
    #[error("missing required field '{field}'")]
    MissingField {
        /// The missing field.
        field: String,
        /// Optional hint.
        hint: Option<String>,
    },

    /// Unexpected key in object.
    #[error("unexpected key '{key}'")]
    UnexpectedKey {
        /// The unexpected key.
        key: String,
        /// Optional hint.
        hint: Option<String>,
    },

    /// Unexpected object.
    #[error("unexpected object")]
    UnexpectedObject {
        /// Optional hint.
        hint: Option<String>,
    },

    /// Empty pattern for pattern matching operator.
    #[error("empty {operator} pattern")]
    EmptyPattern {
        /// The operator (e.g., $ilike, $regex).
        operator: String,
    },

    /// Invalid pattern syntax.
    #[error("invalid {operator} pattern '{pattern}': {reason}")]
    InvalidPattern {
        /// The operator.
        operator: String,
        /// The invalid pattern.
        pattern: String,
        /// Reason for invalidity.
        reason: String,
    },

    /// No temporal operator found when expected.
    #[error("no temporal operator found")]
    NoTemporalOperator,

    /// No aggregate operator found when expected.
    #[error("no aggregate operator found")]
    NoAggregateOperator,

    /// No aggregate function in selection.
    #[error("no aggregate function in selection")]
    NoAggregateFunction {
        /// Optional hint.
        hint: Option<String>,
    },

    /// Query depth exceeds maximum.
    #[error("query depth exceeds maximum of {max}")]
    MaxDepthExceeded {
        /// Maximum allowed depth.
        max: usize,
        /// Optional hint.
        hint: Option<String>,
    },

    /// Internal parser error.
    #[error("internal parser error: {message}")]
    Internal {
        /// Error message.
        message: String,
    },
}

impl ParseErrorKind {
    /// Get a machine-readable error code.
    pub fn code(&self) -> &'static str {
        match self {
            ParseErrorKind::JsonSyntax { .. } => "JSON_SYNTAX",
            ParseErrorKind::ExpectedObject { .. } => "EXPECTED_OBJECT",
            ParseErrorKind::ExpectedArray { .. } => "EXPECTED_ARRAY",
            ParseErrorKind::ExpectedString { .. } => "EXPECTED_STRING",
            ParseErrorKind::ExpectedBoolean { .. } => "EXPECTED_BOOLEAN",
            ParseErrorKind::ExpectedNumber { .. } => "EXPECTED_NUMBER",
            ParseErrorKind::ExpectedStringOrArray { .. } => "EXPECTED_STRING_OR_ARRAY",
            ParseErrorKind::ExpectedStringOrObject { .. } => "EXPECTED_STRING_OR_OBJECT",
            ParseErrorKind::ExpectedBoolOrObject { .. } => "EXPECTED_BOOL_OR_OBJECT",
            ParseErrorKind::ExpectedObjectOrArray { .. } => "EXPECTED_OBJECT_OR_ARRAY",
            ParseErrorKind::ExpectedTimestamp { .. } => "EXPECTED_TIMESTAMP",
            ParseErrorKind::ExpectedOperator { .. } => "EXPECTED_OPERATOR",
            ParseErrorKind::UnknownOperator { .. } => "UNKNOWN_OPERATOR",
            ParseErrorKind::OperatorNotAllowedHere { .. } => "OPERATOR_NOT_ALLOWED",
            ParseErrorKind::ExclusiveOperator { .. } => "EXCLUSIVE_OPERATOR",
            ParseErrorKind::InvalidUuid { .. } => "INVALID_UUID",
            ParseErrorKind::InvalidTimestamp { .. } => "INVALID_TIMESTAMP",
            ParseErrorKind::InvalidTimeRange { .. } => "INVALID_TIME_RANGE",
            ParseErrorKind::InvalidNumber { .. } => "INVALID_NUMBER",
            ParseErrorKind::InvalidComponentName { .. } => "INVALID_COMPONENT_NAME",
            ParseErrorKind::EmptyComponentName => "EMPTY_COMPONENT_NAME",
            ParseErrorKind::InvalidPropertyRef { .. } => "INVALID_PROPERTY_REF",
            ParseErrorKind::InvalidValue { .. } => "INVALID_VALUE",
            ParseErrorKind::InvalidOperatorValue { .. } => "INVALID_OPERATOR_VALUE",
            ParseErrorKind::EmptyArray { .. } => "EMPTY_ARRAY",
            ParseErrorKind::EmptyPredicateObject => "EMPTY_PREDICATE",
            ParseErrorKind::EmptyQuery => "EMPTY_QUERY",
            ParseErrorKind::NullQuery => "NULL_QUERY",
            ParseErrorKind::MissingField { .. } => "MISSING_FIELD",
            ParseErrorKind::UnexpectedKey { .. } => "UNEXPECTED_KEY",
            ParseErrorKind::UnexpectedObject { .. } => "UNEXPECTED_OBJECT",
            ParseErrorKind::EmptyPattern { .. } => "EMPTY_PATTERN",
            ParseErrorKind::InvalidPattern { .. } => "INVALID_PATTERN",
            ParseErrorKind::NoTemporalOperator => "NO_TEMPORAL_OPERATOR",
            ParseErrorKind::NoAggregateOperator => "NO_AGGREGATE_OPERATOR",
            ParseErrorKind::NoAggregateFunction { .. } => "NO_AGGREGATE_FUNCTION",
            ParseErrorKind::MaxDepthExceeded { .. } => "MAX_DEPTH_EXCEEDED",
            ParseErrorKind::Internal { .. } => "INTERNAL_ERROR",
        }
    }

    /// Check if this error has a hint.
    pub fn hint(&self) -> Option<&str> {
        match self {
            ParseErrorKind::ExpectedTimestamp { hint, .. }
            | ParseErrorKind::ExpectedOperator { hint, .. }
            | ParseErrorKind::OperatorNotAllowedHere { hint, .. }
            | ParseErrorKind::ExclusiveOperator { hint, .. }
            | ParseErrorKind::InvalidTimestamp { hint, .. }
            | ParseErrorKind::InvalidTimeRange { hint, .. }
            | ParseErrorKind::InvalidComponentName { hint, .. }
            | ParseErrorKind::InvalidPropertyRef { hint, .. }
            | ParseErrorKind::InvalidValue { hint, .. }
            | ParseErrorKind::InvalidOperatorValue { hint, .. }
            | ParseErrorKind::MissingField { hint, .. }
            | ParseErrorKind::UnexpectedKey { hint, .. }
            | ParseErrorKind::UnexpectedObject { hint, .. }
            | ParseErrorKind::NoAggregateFunction { hint, .. }
            | ParseErrorKind::MaxDepthExceeded { hint, .. } => hint.as_deref(),
            _ => None,
        }
    }
}

/// Validation error (separate from parse errors).
///
/// Represents semantic errors discovered during schema validation.
#[derive(Debug, Clone, Error)]
#[error("{message}")]
pub struct ValidationError {
    /// Error message.
    pub message: String,
    /// Location where the error occurred.
    pub location: Location,
    /// Error code for programmatic handling.
    pub code: ValidationErrorCode,
}

impl ValidationError {
    /// Create a new validation error.
    pub fn new(message: impl Into<String>, location: Location, code: ValidationErrorCode) -> Self {
        Self {
            message: message.into(),
            location,
            code,
        }
    }

    /// Create an unknown component error.
    pub fn unknown_component(name: &str, location: Location) -> Self {
        Self {
            message: format!("unknown component: '{}'", name),
            location,
            code: ValidationErrorCode::UnknownComponent,
        }
    }

    /// Create an unknown property error.
    pub fn unknown_property(component: &str, property: &str, location: Location) -> Self {
        Self {
            message: format!("unknown property '{}' on component '{}'", property, component),
            location,
            code: ValidationErrorCode::UnknownProperty,
        }
    }

    /// Create a type mismatch error.
    pub fn type_mismatch(expected: &str, found: &str, location: Location) -> Self {
        Self {
            message: format!("type mismatch: expected {}, found {}", expected, found),
            location,
            code: ValidationErrorCode::TypeMismatch,
        }
    }

    /// Create an invalid aggregate target error.
    pub fn invalid_aggregate_target(reason: &str, location: Location) -> Self {
        Self {
            message: format!("invalid aggregate target: {}", reason),
            location,
            code: ValidationErrorCode::InvalidAggregateTarget,
        }
    }

    /// Create a missing group by error.
    pub fn missing_group_by(property: &str, location: Location) -> Self {
        Self {
            message: format!(
                "property '{}' must appear in GROUP BY or be used with an aggregate function",
                property
            ),
            location,
            code: ValidationErrorCode::MissingGroupBy,
        }
    }

    /// Create an ambiguous property error.
    pub fn ambiguous_property(property: &str, location: Location) -> Self {
        Self {
            message: format!("ambiguous property reference: '{}'", property),
            location,
            code: ValidationErrorCode::AmbiguousProperty,
        }
    }
}

/// Validation error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ValidationErrorCode {
    /// Unknown component type.
    UnknownComponent,
    /// Unknown property on component.
    UnknownProperty,
    /// Type mismatch between operator and value.
    TypeMismatch,
    /// Invalid target for aggregation.
    InvalidAggregateTarget,
    /// Property not in GROUP BY clause.
    MissingGroupBy,
    /// Property reference could match multiple components.
    AmbiguousProperty,
}

impl ValidationErrorCode {
    /// Get the code as a string.
    pub fn as_str(&self) -> &'static str {
        match self {
            ValidationErrorCode::UnknownComponent => "UNKNOWN_COMPONENT",
            ValidationErrorCode::UnknownProperty => "UNKNOWN_PROPERTY",
            ValidationErrorCode::TypeMismatch => "TYPE_MISMATCH",
            ValidationErrorCode::InvalidAggregateTarget => "INVALID_AGGREGATE_TARGET",
            ValidationErrorCode::MissingGroupBy => "MISSING_GROUP_BY",
            ValidationErrorCode::AmbiguousProperty => "AMBIGUOUS_PROPERTY",
        }
    }
}

/// API error response format.
///
/// Used for converting errors to a consistent API response format.
#[derive(Debug, Clone, Serialize)]
pub struct ApiError {
    /// Machine-readable error code.
    pub code: String,
    /// Human-readable error message.
    pub message: String,
    /// Location where error occurred (if available).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// Hint for fixing the error (if available).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// Trait for converting errors to API response format.
pub trait ToApiError {
    /// Convert this error to an API error response.
    fn to_api_error(&self) -> ApiError;
}

impl ToApiError for ParseError {
    fn to_api_error(&self) -> ApiError {
        ApiError {
            code: self.code().to_string(),
            message: self.kind.to_string(),
            location: self.path().map(String::from).or_else(|| {
                self.position()
                    .map(|(l, c)| format!("line {}, column {}", l, c))
            }),
            hint: self.kind.hint().map(String::from),
        }
    }
}

impl ToApiError for ValidationError {
    fn to_api_error(&self) -> ApiError {
        ApiError {
            code: self.code.as_str().to_string(),
            message: self.message.clone(),
            location: self.location.as_path().map(String::from),
            hint: None,
        }
    }
}

/// Get the JSON type name for a serde_json::Value.
pub fn json_type_name(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_error_new() {
        let error = ParseError::new(
            ParseErrorKind::UnknownOperator {
                operator: "$foo".to_string(),
            },
            Location::json_path("Position.x.$foo"),
        );
        assert_eq!(error.code(), "UNKNOWN_OPERATOR");
        assert_eq!(error.path(), Some("Position.x.$foo"));
    }

    #[test]
    fn test_parse_error_at_unknown() {
        let error = ParseError::at_unknown(ParseErrorKind::EmptyQuery);
        assert_eq!(error.location, Location::Unknown);
    }

    #[test]
    fn test_parse_error_at_root() {
        let error = ParseError::at_root(ParseErrorKind::EmptyQuery);
        assert_eq!(error.location, Location::root());
    }

    #[test]
    fn test_parse_error_with_cause() {
        let inner = ParseError::new(
            ParseErrorKind::InvalidUuid {
                value: "not-a-uuid".to_string(),
            },
            Location::json_path("$id"),
        );
        let outer = ParseError::new(
            ParseErrorKind::InvalidValue {
                expected: "UUID".to_string(),
                found: "string".to_string(),
                hint: None,
            },
            Location::json_path("$id"),
        )
        .with_cause(inner);

        assert!(outer.cause.is_some());
        let display = format!("{}", outer);
        assert!(display.contains("caused by"));
    }

    #[test]
    fn test_parse_error_display() {
        let error = ParseError::new(
            ParseErrorKind::UnknownOperator {
                operator: "$foo".to_string(),
            },
            Location::json_path("Position.x"),
        );
        let display = format!("{}", error);
        assert!(display.contains("unknown operator"));
        assert!(display.contains("Position.x"));
    }

    #[test]
    fn test_parse_error_display_with_hint() {
        let error = ParseError::new(
            ParseErrorKind::ExpectedTimestamp {
                found: "string".to_string(),
                hint: Some("Use ISO 8601 format".to_string()),
            },
            Location::json_path("$asOf"),
        );
        let display = format!("{}", error);
        assert!(display.contains("hint: Use ISO 8601 format"));
    }

    #[test]
    fn test_error_codes_are_unique() {
        use std::collections::HashSet;

        let codes: Vec<&'static str> = vec![
            ParseErrorKind::JsonSyntax {
                message: String::new(),
                line: 0,
                column: 0,
            }
            .code(),
            ParseErrorKind::ExpectedObject {
                found: String::new(),
            }
            .code(),
            ParseErrorKind::ExpectedArray {
                found: String::new(),
            }
            .code(),
            ParseErrorKind::ExpectedString {
                found: String::new(),
            }
            .code(),
            ParseErrorKind::ExpectedBoolean {
                found: String::new(),
            }
            .code(),
            ParseErrorKind::ExpectedNumber {
                found: String::new(),
            }
            .code(),
            ParseErrorKind::UnknownOperator {
                operator: String::new(),
            }
            .code(),
            ParseErrorKind::InvalidUuid {
                value: String::new(),
            }
            .code(),
            ParseErrorKind::EmptyQuery.code(),
            ParseErrorKind::NullQuery.code(),
            ParseErrorKind::EmptyPredicateObject.code(),
            ParseErrorKind::EmptyComponentName.code(),
        ];

        let unique: HashSet<_> = codes.iter().collect();
        assert_eq!(codes.len(), unique.len(), "Error codes must be unique");
    }

    #[test]
    fn test_validation_error_unknown_component() {
        let error = ValidationError::unknown_component("Foo", Location::json_path("Foo"));
        assert_eq!(error.code, ValidationErrorCode::UnknownComponent);
        assert!(error.message.contains("Foo"));
    }

    #[test]
    fn test_validation_error_unknown_property() {
        let error =
            ValidationError::unknown_property("Position", "z", Location::json_path("Position.z"));
        assert_eq!(error.code, ValidationErrorCode::UnknownProperty);
        assert!(error.message.contains("Position"));
        assert!(error.message.contains("z"));
    }

    #[test]
    fn test_validation_error_type_mismatch() {
        let error =
            ValidationError::type_mismatch("number", "string", Location::json_path("Position.x"));
        assert_eq!(error.code, ValidationErrorCode::TypeMismatch);
    }

    #[test]
    fn test_to_api_error_parse() {
        let error = ParseError::new(
            ParseErrorKind::UnknownOperator {
                operator: "$foo".to_string(),
            },
            Location::json_path("Position.x.$foo"),
        );
        let api = error.to_api_error();
        assert_eq!(api.code, "UNKNOWN_OPERATOR");
        assert_eq!(api.location, Some("Position.x.$foo".to_string()));
    }

    #[test]
    fn test_to_api_error_validation() {
        let error = ValidationError::unknown_component("Foo", Location::json_path("Foo"));
        let api = error.to_api_error();
        assert_eq!(api.code, "UNKNOWN_COMPONENT");
    }

    #[test]
    fn test_json_type_name() {
        assert_eq!(json_type_name(&serde_json::json!(null)), "null");
        assert_eq!(json_type_name(&serde_json::json!(true)), "boolean");
        assert_eq!(json_type_name(&serde_json::json!(42)), "number");
        assert_eq!(json_type_name(&serde_json::json!("hello")), "string");
        assert_eq!(json_type_name(&serde_json::json!([1, 2, 3])), "array");
        assert_eq!(json_type_name(&serde_json::json!({"a": 1})), "object");
    }

    #[test]
    fn test_parse_error_kind_serialization() {
        let kind = ParseErrorKind::UnknownOperator {
            operator: "$foo".to_string(),
        };
        let json = serde_json::to_string(&kind).unwrap();
        assert!(json.contains("UNKNOWN_OPERATOR"));

        let restored: ParseErrorKind = serde_json::from_str(&json).unwrap();
        match restored {
            ParseErrorKind::UnknownOperator { operator } => {
                assert_eq!(operator, "$foo");
            }
            _ => panic!("Wrong variant"),
        }
    }
}
