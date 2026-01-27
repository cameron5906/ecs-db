//! Error types for query parsing and validation.

use thiserror::Error;

/// A parse error with location information.
#[derive(Debug, Clone, Error)]
#[error("Parse error at line {line}, column {column}: {kind}")]
pub struct ParseError {
    /// Error kind
    pub kind: ParseErrorKind,
    /// Line number where error occurred
    pub line: usize,
    /// Column number where error occurred
    pub column: usize,
}

impl ParseError {
    /// Create a new parse error.
    pub fn new(kind: ParseErrorKind, line: usize, column: usize) -> Self {
        Self { kind, line, column }
    }
}

/// Parse error kinds.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseErrorKind {
    /// Invalid JSON syntax
    #[error("Invalid JSON syntax")]
    InvalidJson,
    /// Unknown operator
    #[error("Unknown operator: {0}")]
    UnknownOperator(String),
    /// Invalid operator argument
    #[error("Invalid argument for operator {operator}: {reason}")]
    InvalidArgument {
        /// Operator name
        operator: String,
        /// Reason for the error
        reason: String,
    },
    /// Unexpected token
    #[error("Unexpected token: {0}")]
    UnexpectedToken(String),
    /// Missing required field
    #[error("Missing required field: {0}")]
    MissingField(String),
}

/// Validation error.
#[derive(Debug, Clone, Error)]
#[error("Validation error: {0}")]
pub struct ValidationError(pub String);

impl ValidationError {
    /// Create a new validation error.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}
