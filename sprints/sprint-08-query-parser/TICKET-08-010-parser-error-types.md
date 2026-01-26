# TICKET-08-010: Parser Error Types

## Metadata
- **Sprint:** 08
- **Priority:** P0
- **Complexity:** S
- **Depends On:** TICKET-08-001
- **Blocks:** TICKET-08-004, TICKET-08-005, TICKET-08-006, TICKET-08-007, TICKET-08-008, TICKET-08-009, TICKET-08-011

## Description
Define comprehensive error types for the query parser that provide detailed, actionable error messages with location information. Good error messages are critical for developer experience. Errors should indicate what went wrong, where in the query it occurred, and ideally suggest how to fix it.

## Acceptance Criteria
- [ ] `ParseError` struct with error kind and location
- [ ] `ParseErrorKind` enum covering all parser failure modes
- [ ] `Location` type for JSON path and position tracking
- [ ] Human-readable `Display` implementations
- [ ] Machine-readable error codes
- [ ] Error chaining support for nested parsing
- [ ] Serialization support for API responses

## Technical Details

### Data Structures
```rust
// ecsdb-query/src/error/mod.rs

mod location;

pub use location::Location;

use std::fmt;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Error returned by the query parser
#[derive(Debug, Clone, Error)]
pub struct ParseError {
    /// The kind of error that occurred
    pub kind: ParseErrorKind,
    /// Location in the query where the error occurred
    pub location: Location,
    /// Optional chain of causes for nested errors
    pub cause: Option<Box<ParseError>>,
}

impl ParseError {
    pub fn new(kind: ParseErrorKind, location: Location) -> Self {
        Self {
            kind,
            location,
            cause: None,
        }
    }

    pub fn with_cause(mut self, cause: ParseError) -> Self {
        self.cause = Some(Box::new(cause));
        self
    }

    /// Create a JSON syntax error
    pub fn json_syntax(error: serde_json::Error) -> Self {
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

    /// Get a machine-readable error code
    pub fn code(&self) -> &'static str {
        self.kind.code()
    }

    /// Get the JSON path where the error occurred (if available)
    pub fn path(&self) -> Option<&str> {
        match &self.location {
            Location::JsonPath(p) => Some(p),
            _ => None,
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.kind, self.location)?;
        if let Some(cause) = &self.cause {
            write!(f, "\n  caused by: {}", cause)?;
        }
        Ok(())
    }
}

/// Categories of parse errors
#[derive(Debug, Clone, Error, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ParseErrorKind {
    #[error("JSON syntax error: {message}")]
    JsonSyntax {
        message: String,
        line: usize,
        column: usize,
    },

    #[error("expected object, found {found}")]
    ExpectedObject { found: String },

    #[error("expected array, found {found}")]
    ExpectedArray { found: String },

    #[error("expected string, found {found}")]
    ExpectedString { found: String },

    #[error("expected boolean, found {found}")]
    ExpectedBoolean { found: String },

    #[error("expected string or array, found {found}")]
    ExpectedStringOrArray { found: String },

    #[error("expected string or object, found {found}")]
    ExpectedStringOrObject { found: String },

    #[error("expected boolean or object, found {found}")]
    ExpectedBoolOrObject { found: String },

    #[error("expected object or array, found {found}")]
    ExpectedObjectOrArray { found: String },

    #[error("expected timestamp (ISO 8601 or Unix milliseconds), found {found}")]
    ExpectedTimestamp { found: String, hint: Option<String> },

    #[error("expected operator (e.g., $eq, $gt), found '{found}'")]
    ExpectedOperator { found: String, hint: Option<String> },

    #[error("unknown operator '{operator}'")]
    UnknownOperator { operator: String },

    #[error("operator '{operator}' not allowed in {scope} scope")]
    OperatorNotAllowedHere {
        operator: String,
        scope: String,
        hint: Option<String>,
    },

    #[error("operator '{operator}' cannot be combined with other keys")]
    ExclusiveOperator { operator: String, hint: Option<String> },

    #[error("invalid UUID: '{value}'")]
    InvalidUuid { value: String },

    #[error("invalid timestamp: '{value}'")]
    InvalidTimestamp { value: String, hint: Option<String> },

    #[error("invalid time range: {from} to {to}")]
    InvalidTimeRange {
        from: String,
        to: String,
        hint: Option<String>,
    },

    #[error("invalid number: '{value}'")]
    InvalidNumber { value: String },

    #[error("invalid component name: '{name}'")]
    InvalidComponentName { name: String, hint: Option<String> },

    #[error("component name cannot be empty")]
    EmptyComponentName,

    #[error("invalid property reference: '{value}'")]
    InvalidPropertyRef { value: String, hint: Option<String> },

    #[error("invalid value: expected {expected}, found {found}")]
    InvalidValue {
        expected: String,
        found: String,
        hint: Option<String>,
    },

    #[error("operator '{operator}' requires {value_type} value")]
    InvalidOperatorValue {
        operator: String,
        value_type: String,
        hint: Option<String>,
    },

    #[error("empty array for '{operator}' operator")]
    EmptyArray { operator: String },

    #[error("empty predicate object")]
    EmptyPredicateObject,

    #[error("empty query")]
    EmptyQuery,

    #[error("null query")]
    NullQuery,

    #[error("missing required field '{field}'")]
    MissingField { field: String, hint: Option<String> },

    #[error("unexpected key '{key}'")]
    UnexpectedKey { key: String, hint: Option<String> },

    #[error("unexpected object")]
    UnexpectedObject { hint: Option<String> },

    #[error("empty ILIKE pattern")]
    EmptyPattern { operator: String },

    #[error("invalid ILIKE pattern '{pattern}': {reason}")]
    InvalidPattern { pattern: String, reason: String },

    #[error("no temporal operator found")]
    NoTemporalOperator,

    #[error("no aggregate operator found")]
    NoAggregateOperator,

    #[error("no aggregate function in selection")]
    NoAggregateFunction { hint: Option<String> },

    #[error("query depth exceeds maximum of {max}")]
    MaxDepthExceeded { max: usize, hint: Option<String> },

    #[error("internal parser error: {message}")]
    Internal { message: String },
}

impl ParseErrorKind {
    /// Get a machine-readable error code
    pub fn code(&self) -> &'static str {
        match self {
            ParseErrorKind::JsonSyntax { .. } => "JSON_SYNTAX",
            ParseErrorKind::ExpectedObject { .. } => "EXPECTED_OBJECT",
            ParseErrorKind::ExpectedArray { .. } => "EXPECTED_ARRAY",
            ParseErrorKind::ExpectedString { .. } => "EXPECTED_STRING",
            ParseErrorKind::ExpectedBoolean { .. } => "EXPECTED_BOOLEAN",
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

    /// Check if this error has a hint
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
```

```rust
// ecsdb-query/src/error/location.rs

use std::fmt;
use serde::{Deserialize, Serialize};

/// Location in the query where an error occurred
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Location {
    /// JSON path notation (e.g., "Position.x.$gt")
    JsonPath(String),

    /// Line and column position
    Position { line: usize, column: usize },

    /// Unknown location
    Unknown,
}

impl Location {
    pub fn json_path(path: impl Into<String>) -> Self {
        Location::JsonPath(path.into())
    }

    pub fn position(line: usize, column: usize) -> Self {
        Location::Position { line, column }
    }

    pub fn is_known(&self) -> bool {
        !matches!(self, Location::Unknown)
    }
}

impl Default for Location {
    fn default() -> Self {
        Location::Unknown
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Location::JsonPath(path) => {
                if path.is_empty() {
                    write!(f, "<root>")
                } else {
                    write!(f, "{}", path)
                }
            }
            Location::Position { line, column } => {
                write!(f, "line {}, column {}", line, column)
            }
            Location::Unknown => write!(f, "<unknown location>"),
        }
    }
}
```

### Interfaces/Traits
```rust
/// Validation error (separate from parse errors)
#[derive(Debug, Clone, Error)]
#[error("{message}")]
pub struct ValidationError {
    pub message: String,
    pub location: Location,
    pub code: ValidationErrorCode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ValidationErrorCode {
    UnknownComponent,
    UnknownProperty,
    TypeMismatch,
    InvalidAggregateTarget,
    MissingGroupBy,
    AmbiguousProperty,
}

impl ValidationError {
    pub fn unknown_component(name: &str, location: Location) -> Self {
        Self {
            message: format!("unknown component: '{}'", name),
            location,
            code: ValidationErrorCode::UnknownComponent,
        }
    }

    pub fn unknown_property(component: &str, property: &str, location: Location) -> Self {
        Self {
            message: format!("unknown property '{}' on component '{}'", property, component),
            location,
            code: ValidationErrorCode::UnknownProperty,
        }
    }

    pub fn type_mismatch(expected: &str, found: &str, location: Location) -> Self {
        Self {
            message: format!("type mismatch: expected {}, found {}", expected, found),
            location,
            code: ValidationErrorCode::TypeMismatch,
        }
    }
}

/// Trait for converting errors to API response format
pub trait ToApiError {
    fn to_api_error(&self) -> ApiError;
}

#[derive(Debug, Clone, Serialize)]
pub struct ApiError {
    pub code: String,
    pub message: String,
    pub location: Option<String>,
    pub hint: Option<String>,
}

impl ToApiError for ParseError {
    fn to_api_error(&self) -> ApiError {
        ApiError {
            code: self.code().to_string(),
            message: self.kind.to_string(),
            location: self.path().map(String::from),
            hint: self.kind.hint().map(String::from),
        }
    }
}
```

### Implementation Notes
- All errors implement `std::error::Error` via `thiserror`
- Error codes are stable and can be used for programmatic handling
- Hints provide actionable suggestions for common mistakes
- Location tracking uses JSON path notation for clarity
- Serialization support enables API error responses
- Error chaining captures context in nested parsing

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/error/mod.rs` | Create | ParseError and ParseErrorKind |
| `ecsdb-query/src/error/location.rs` | Create | Location type |
| `ecsdb-query/src/lib.rs` | Modify | Export error types |

## Testing Requirements
- [ ] Unit tests for all error kinds
- [ ] Tests for Display formatting
- [ ] Tests for error code uniqueness
- [ ] Tests for Location formatting
- [ ] Tests for API error conversion
- [ ] Tests for error chaining

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types
- [ ] Code reviewed
