//! Validation types for schema validation results.
//!
//! This module provides types for representing validation results from
//! validating data against component schemas.

use serde::{Deserialize, Serialize};

use crate::SchemaId;

// ============================================================================
// ValidationError
// ============================================================================

/// A single validation error.
///
/// Represents one specific validation failure with context about where
/// the error occurred and what was expected.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::ValidationError;
///
/// let error = ValidationError::new("position.x", "must be a number")
///     .with_expected("number")
///     .with_actual("string");
///
/// assert_eq!(error.path, "position.x");
/// println!("{}", error); // position.x: must be a number (expected: number) (got: string)
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationError {
    /// JSON path to the invalid field (e.g., "position.x", "items[0].name").
    pub path: String,
    /// Description of the validation error.
    pub message: String,
    /// Expected value or type (optional).
    pub expected: Option<String>,
    /// Actual value found (optional).
    pub actual: Option<String>,
}

impl ValidationError {
    /// Creates a new validation error.
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
            expected: None,
            actual: None,
        }
    }

    /// Creates a validation error for a missing required field.
    pub fn missing_required(path: impl Into<String>) -> Self {
        Self::new(path, "required field is missing")
    }

    /// Creates a validation error for a type mismatch.
    pub fn type_mismatch(
        path: impl Into<String>,
        expected: impl Into<String>,
        actual: impl Into<String>,
    ) -> Self {
        Self::new(path, "type mismatch")
            .with_expected(expected)
            .with_actual(actual)
    }

    /// Creates a validation error for an invalid value.
    pub fn invalid_value(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(path, message)
    }

    /// Sets the expected value or type.
    pub fn with_expected(mut self, expected: impl Into<String>) -> Self {
        self.expected = Some(expected.into());
        self
    }

    /// Sets the actual value found.
    pub fn with_actual(mut self, actual: impl Into<String>) -> Self {
        self.actual = Some(actual.into());
        self
    }

    /// Returns the full error message including expected/actual if present.
    pub fn full_message(&self) -> String {
        self.to_string()
    }
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path, self.message)?;
        if let Some(ref expected) = self.expected {
            write!(f, " (expected: {})", expected)?;
        }
        if let Some(ref actual) = self.actual {
            write!(f, " (got: {})", actual)?;
        }
        Ok(())
    }
}

impl std::error::Error for ValidationError {}

// ============================================================================
// ValidationResult
// ============================================================================

/// Result of validating data against a schema.
///
/// Aggregates all validation errors for a single validation operation.
/// Provides methods for checking validity and combining results.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::{ValidationResult, ValidationError, SchemaId, SchemaVersion};
///
/// let schema_id = SchemaId::new("Position", SchemaVersion::initial());
///
/// // Create a valid result
/// let valid = ValidationResult::valid(schema_id.clone());
/// assert!(valid.is_valid);
///
/// // Create an invalid result
/// let errors = vec![
///     ValidationError::missing_required("x"),
///     ValidationError::type_mismatch("y", "number", "string"),
/// ];
/// let invalid = ValidationResult::invalid(schema_id, errors);
/// assert!(!invalid.is_valid);
/// assert_eq!(invalid.errors.len(), 2);
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationResult {
    /// Whether validation passed.
    pub is_valid: bool,
    /// List of validation errors (empty if valid).
    pub errors: Vec<ValidationError>,
    /// Schema that was validated against.
    pub schema_id: SchemaId,
}

impl ValidationResult {
    /// Creates a successful validation result.
    pub fn valid(schema_id: SchemaId) -> Self {
        Self {
            is_valid: true,
            errors: Vec::new(),
            schema_id,
        }
    }

    /// Creates a failed validation result with errors.
    pub fn invalid(schema_id: SchemaId, errors: Vec<ValidationError>) -> Self {
        Self {
            is_valid: errors.is_empty(),
            errors,
            schema_id,
        }
    }

    /// Creates a result from a list of errors.
    ///
    /// If errors is empty, the result is valid.
    pub fn from_errors(schema_id: SchemaId, errors: Vec<ValidationError>) -> Self {
        Self {
            is_valid: errors.is_empty(),
            errors,
            schema_id,
        }
    }

    /// Creates a result with a single error.
    pub fn with_error(schema_id: SchemaId, error: ValidationError) -> Self {
        Self {
            is_valid: false,
            errors: vec![error],
            schema_id,
        }
    }

    /// Adds an error to this result.
    pub fn add_error(&mut self, error: ValidationError) {
        self.errors.push(error);
        self.is_valid = false;
    }

    /// Merges another validation result into this one.
    ///
    /// The result is valid only if both were valid.
    /// Errors are combined from both results.
    pub fn merge(mut self, other: ValidationResult) -> Self {
        self.is_valid = self.is_valid && other.is_valid;
        self.errors.extend(other.errors);
        self
    }

    /// Returns the number of errors.
    pub fn error_count(&self) -> usize {
        self.errors.len()
    }

    /// Returns true if there are no errors.
    pub fn has_no_errors(&self) -> bool {
        self.errors.is_empty()
    }

    /// Returns the first error, if any.
    pub fn first_error(&self) -> Option<&ValidationError> {
        self.errors.first()
    }

    /// Formats all errors as a single string.
    pub fn error_summary(&self) -> String {
        self.errors
            .iter()
            .map(|e| e.to_string())
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Converts to a Result type for convenient error handling.
    pub fn into_result(self) -> Result<(), Vec<ValidationError>> {
        if self.is_valid {
            Ok(())
        } else {
            Err(self.errors)
        }
    }
}

impl Default for ValidationResult {
    fn default() -> Self {
        Self {
            is_valid: true,
            errors: Vec::new(),
            schema_id: SchemaId::initial("unknown"),
        }
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SchemaVersion;

    fn test_schema_id() -> SchemaId {
        SchemaId::new("TestComponent", SchemaVersion::initial())
    }

    // ========================================================================
    // ValidationError tests
    // ========================================================================

    #[test]
    fn test_validation_error_new() {
        let err = ValidationError::new("field.path", "error message");
        assert_eq!(err.path, "field.path");
        assert_eq!(err.message, "error message");
        assert!(err.expected.is_none());
        assert!(err.actual.is_none());
    }

    #[test]
    fn test_validation_error_missing_required() {
        let err = ValidationError::missing_required("name");
        assert_eq!(err.path, "name");
        assert!(err.message.contains("required"));
    }

    #[test]
    fn test_validation_error_type_mismatch() {
        let err = ValidationError::type_mismatch("value", "number", "string");
        assert_eq!(err.path, "value");
        assert_eq!(err.expected, Some("number".to_string()));
        assert_eq!(err.actual, Some("string".to_string()));
    }

    #[test]
    fn test_validation_error_with_expected_actual() {
        let err = ValidationError::new("field", "error")
            .with_expected("integer")
            .with_actual("null");

        assert_eq!(err.expected, Some("integer".to_string()));
        assert_eq!(err.actual, Some("null".to_string()));
    }

    #[test]
    fn test_validation_error_display() {
        let err = ValidationError::new("x", "invalid");
        assert_eq!(err.to_string(), "x: invalid");

        let err = ValidationError::new("y", "wrong type")
            .with_expected("number");
        assert_eq!(err.to_string(), "y: wrong type (expected: number)");

        let err = ValidationError::new("z", "bad value")
            .with_expected("positive")
            .with_actual("-5");
        assert_eq!(err.to_string(), "z: bad value (expected: positive) (got: -5)");
    }

    #[test]
    fn test_validation_error_full_message() {
        let err = ValidationError::type_mismatch("field", "int", "str");
        assert_eq!(err.full_message(), err.to_string());
    }

    #[test]
    fn test_validation_error_equality() {
        let err1 = ValidationError::new("path", "msg");
        let err2 = ValidationError::new("path", "msg");
        let err3 = ValidationError::new("other", "msg");

        assert_eq!(err1, err2);
        assert_ne!(err1, err3);
    }

    #[test]
    fn test_validation_error_serialization() {
        let err = ValidationError::type_mismatch("field", "int", "str");
        let json = serde_json::to_string(&err).unwrap();
        let restored: ValidationError = serde_json::from_str(&json).unwrap();
        assert_eq!(err, restored);
    }

    // ========================================================================
    // ValidationResult tests
    // ========================================================================

    #[test]
    fn test_validation_result_valid() {
        let result = ValidationResult::valid(test_schema_id());
        assert!(result.is_valid);
        assert!(result.errors.is_empty());
        assert!(result.has_no_errors());
        assert_eq!(result.error_count(), 0);
    }

    #[test]
    fn test_validation_result_invalid() {
        let errors = vec![
            ValidationError::new("a", "error 1"),
            ValidationError::new("b", "error 2"),
        ];
        let result = ValidationResult::invalid(test_schema_id(), errors);

        assert!(!result.is_valid);
        assert_eq!(result.error_count(), 2);
        assert!(!result.has_no_errors());
    }

    #[test]
    fn test_validation_result_invalid_empty_errors() {
        let result = ValidationResult::invalid(test_schema_id(), vec![]);
        assert!(result.is_valid); // Empty errors means valid
    }

    #[test]
    fn test_validation_result_from_errors() {
        let errors = vec![ValidationError::new("x", "bad")];
        let result = ValidationResult::from_errors(test_schema_id(), errors);
        assert!(!result.is_valid);

        let result = ValidationResult::from_errors(test_schema_id(), vec![]);
        assert!(result.is_valid);
    }

    #[test]
    fn test_validation_result_with_error() {
        let error = ValidationError::new("field", "problem");
        let result = ValidationResult::with_error(test_schema_id(), error);
        assert!(!result.is_valid);
        assert_eq!(result.error_count(), 1);
    }

    #[test]
    fn test_validation_result_add_error() {
        let mut result = ValidationResult::valid(test_schema_id());
        assert!(result.is_valid);

        result.add_error(ValidationError::new("x", "bad"));
        assert!(!result.is_valid);
        assert_eq!(result.error_count(), 1);
    }

    #[test]
    fn test_validation_result_merge() {
        let r1 = ValidationResult::with_error(
            test_schema_id(),
            ValidationError::new("a", "error a"),
        );
        let r2 = ValidationResult::with_error(
            test_schema_id(),
            ValidationError::new("b", "error b"),
        );

        let merged = r1.merge(r2);
        assert!(!merged.is_valid);
        assert_eq!(merged.error_count(), 2);
    }

    #[test]
    fn test_validation_result_merge_valid_invalid() {
        let valid = ValidationResult::valid(test_schema_id());
        let invalid = ValidationResult::with_error(
            test_schema_id(),
            ValidationError::new("x", "bad"),
        );

        let merged = valid.merge(invalid);
        assert!(!merged.is_valid);
        assert_eq!(merged.error_count(), 1);
    }

    #[test]
    fn test_validation_result_merge_both_valid() {
        let r1 = ValidationResult::valid(test_schema_id());
        let r2 = ValidationResult::valid(test_schema_id());

        let merged = r1.merge(r2);
        assert!(merged.is_valid);
        assert!(merged.has_no_errors());
    }

    #[test]
    fn test_validation_result_first_error() {
        let result = ValidationResult::valid(test_schema_id());
        assert!(result.first_error().is_none());

        let errors = vec![
            ValidationError::new("first", "one"),
            ValidationError::new("second", "two"),
        ];
        let result = ValidationResult::invalid(test_schema_id(), errors);
        assert_eq!(result.first_error().unwrap().path, "first");
    }

    #[test]
    fn test_validation_result_error_summary() {
        let errors = vec![
            ValidationError::new("a", "err1"),
            ValidationError::new("b", "err2"),
        ];
        let result = ValidationResult::invalid(test_schema_id(), errors);
        let summary = result.error_summary();
        assert!(summary.contains("a: err1"));
        assert!(summary.contains("b: err2"));
        assert!(summary.contains("; "));
    }

    #[test]
    fn test_validation_result_into_result() {
        let valid = ValidationResult::valid(test_schema_id());
        assert!(valid.into_result().is_ok());

        let invalid = ValidationResult::with_error(
            test_schema_id(),
            ValidationError::new("x", "bad"),
        );
        let result = invalid.into_result();
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().len(), 1);
    }

    #[test]
    fn test_validation_result_default() {
        let result = ValidationResult::default();
        assert!(result.is_valid);
        assert!(result.errors.is_empty());
    }

    #[test]
    fn test_validation_result_serialization() {
        let errors = vec![ValidationError::new("field", "error")];
        let result = ValidationResult::invalid(test_schema_id(), errors);

        let json = serde_json::to_string(&result).unwrap();
        let restored: ValidationResult = serde_json::from_str(&json).unwrap();

        assert_eq!(result.is_valid, restored.is_valid);
        assert_eq!(result.error_count(), restored.error_count());
        assert_eq!(result.schema_id, restored.schema_id);
    }
}
