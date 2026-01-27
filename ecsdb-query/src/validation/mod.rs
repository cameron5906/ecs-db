//! Query validation implementation.
//!
//! This module provides semantic validation of parsed queries against
//! a schema registry. While the parser ensures syntactic correctness,
//! validation ensures the query makes semantic sense:
//!
//! - Component names exist in the schema registry
//! - Property paths are valid for referenced components
//! - Property types match operator requirements
//! - Aggregate function arguments are well-formed
//! - GroupBy expressions match non-aggregated selections
//!
//! # Example
//!
//! ```rust
//! use ecsdb_query::validation::{SchemaValidator, QueryValidator, PropertyType, ValidationResult};
//! use ecsdb_query::parse;
//! use std::collections::HashMap;
//!
//! // Create a validator with known components
//! let mut validator = SchemaValidator::new();
//! validator.register_component("Position", HashMap::from([
//!     ("x".to_string(), PropertyType::Float),
//!     ("y".to_string(), PropertyType::Float),
//! ]));
//!
//! // Parse and validate a query
//! let ast = parse(r#"{"Position": {"x": {"$gt": 0}}}"#).unwrap();
//! let result = validator.validate(&ast);
//!
//! if result.is_valid() {
//!     println!("Query is valid!");
//! } else {
//!     for error in &result.errors {
//!         println!("Error: {}", error);
//!     }
//! }
//! ```

mod schema;

pub use schema::SchemaValidator;

use crate::ast::{
    AggregateOp, AggregateSpec, ComponentPredicate, GroupByExpr, PropertyPath, PropertyPredicate,
    QueryAst, Selection,
};
use crate::error::{Location, ValidationError, ValidationErrorCode};

/// Result of query validation.
///
/// Contains both errors (fatal) and warnings (non-fatal).
#[derive(Debug, Clone, Default)]
pub struct ValidationResult {
    /// Validation errors found.
    pub errors: Vec<ValidationError>,
    /// Validation warnings (non-fatal issues).
    pub warnings: Vec<ValidationWarning>,
}

impl ValidationResult {
    /// Create a new empty validation result.
    pub fn new() -> Self {
        Self {
            errors: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// Check if the validation passed (no errors).
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }

    /// Check if there are any warnings.
    pub fn has_warnings(&self) -> bool {
        !self.warnings.is_empty()
    }

    /// Add an error to the result.
    pub fn add_error(&mut self, error: ValidationError) {
        self.errors.push(error);
    }

    /// Add a warning to the result.
    pub fn add_warning(&mut self, warning: ValidationWarning) {
        self.warnings.push(warning);
    }

    /// Merge another validation result into this one.
    pub fn merge(&mut self, other: ValidationResult) {
        self.errors.extend(other.errors);
        self.warnings.extend(other.warnings);
    }

    /// Get the total number of issues (errors + warnings).
    pub fn issue_count(&self) -> usize {
        self.errors.len() + self.warnings.len()
    }
}

/// Non-fatal validation warning.
#[derive(Debug, Clone)]
pub struct ValidationWarning {
    /// Warning message.
    pub message: String,
    /// Location where the warning occurred.
    pub location: Location,
    /// Warning code for programmatic handling.
    pub code: WarningCode,
}

impl std::fmt::Display for ValidationWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at {}", self.message, self.location)
    }
}

/// Warning codes for programmatic handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarningCode {
    /// Component is marked as deprecated.
    DeprecatedComponent,
    /// Filter condition has no effect.
    IneffectiveFilter,
    /// Redundant condition that could be simplified.
    RedundantCondition,
    /// Hint about potential performance issues.
    PerformanceHint,
}

impl WarningCode {
    /// Get the code as a string.
    pub fn as_str(&self) -> &'static str {
        match self {
            WarningCode::DeprecatedComponent => "DEPRECATED_COMPONENT",
            WarningCode::IneffectiveFilter => "INEFFECTIVE_FILTER",
            WarningCode::RedundantCondition => "REDUNDANT_CONDITION",
            WarningCode::PerformanceHint => "PERFORMANCE_HINT",
        }
    }
}

/// Trait for schema-aware query validation.
pub trait QueryValidator {
    /// Validate a query against the schema.
    fn validate(&self, query: &QueryAst) -> ValidationResult;

    /// Check if a component exists in the schema.
    fn component_exists(&self, name: &str) -> bool;

    /// Get the property type for a component's property path.
    fn property_type(&self, component: &str, path: &PropertyPath) -> Option<PropertyType>;
}

/// Property types for validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropertyType {
    /// String type.
    String,
    /// Integer type.
    Integer,
    /// Floating point type.
    Float,
    /// Boolean type.
    Boolean,
    /// Array type with element type.
    Array(Box<PropertyType>),
    /// Object type.
    Object,
    /// Any type (accepts any value).
    Any,
}

impl PropertyType {
    /// Check if this type is numeric (Integer or Float).
    pub fn is_numeric(&self) -> bool {
        matches!(self, PropertyType::Integer | PropertyType::Float)
    }

    /// Check if this type supports comparison operators.
    pub fn is_comparable(&self) -> bool {
        matches!(
            self,
            PropertyType::String | PropertyType::Integer | PropertyType::Float
        )
    }

    /// Check if this type is an array.
    pub fn is_array(&self) -> bool {
        matches!(self, PropertyType::Array(_))
    }
}

impl std::fmt::Display for PropertyType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PropertyType::String => write!(f, "string"),
            PropertyType::Integer => write!(f, "integer"),
            PropertyType::Float => write!(f, "float"),
            PropertyType::Boolean => write!(f, "boolean"),
            PropertyType::Array(inner) => write!(f, "array<{}>", inner),
            PropertyType::Object => write!(f, "object"),
            PropertyType::Any => write!(f, "any"),
        }
    }
}

/// Validate a query without schema (structural validation only).
///
/// This performs basic structural checks that don't require schema information,
/// such as detecting empty arrays in $and/$or operators.
pub fn validate_structure(query: &QueryAst) -> ValidationResult {
    let mut result = ValidationResult::new();
    validate_ast_structure(query, &mut result, Location::root());
    result
}

fn validate_ast_structure(query: &QueryAst, result: &mut ValidationResult, location: Location) {
    match query {
        QueryAst::And(children) => {
            if children.is_empty() {
                result.add_warning(ValidationWarning {
                    message: "empty $and condition always matches".to_string(),
                    location: location.clone(),
                    code: WarningCode::IneffectiveFilter,
                });
            }
            for (i, child) in children.iter().enumerate() {
                let child_loc = location.push(format!("$and[{}]", i));
                validate_ast_structure(child, result, child_loc);
            }
        }
        QueryAst::Or(children) => {
            if children.is_empty() {
                result.add_warning(ValidationWarning {
                    message: "empty $or condition never matches".to_string(),
                    location: location.clone(),
                    code: WarningCode::IneffectiveFilter,
                });
            }
            for (i, child) in children.iter().enumerate() {
                let child_loc = location.push(format!("$or[{}]", i));
                validate_ast_structure(child, result, child_loc);
            }
        }
        QueryAst::Not(inner) => {
            validate_ast_structure(inner, result, location.push("$not"));
        }
        QueryAst::Component { name, predicates } => {
            validate_component_predicates(name, predicates, result, &location);
        }
        QueryAst::HasChild { query, .. } => {
            validate_ast_structure(query, result, location.push("$child"));
        }
        QueryAst::HasParent { query, .. } => {
            validate_ast_structure(query, result, location.push("$parent"));
        }
        QueryAst::AsOf { query, .. } => {
            validate_ast_structure(query, result, location.push("$asOf"));
        }
        QueryAst::During { query, .. } => {
            validate_ast_structure(query, result, location.push("$during"));
        }
        QueryAst::Aggregate { source, spec } => {
            validate_ast_structure(source, result, location.clone());
            validate_aggregate_spec(spec, result, &location);
        }
        _ => {}
    }
}

fn validate_component_predicates(
    _component: &str,
    predicates: &[ComponentPredicate],
    result: &mut ValidationResult,
    location: &Location,
) {
    for predicate in predicates {
        validate_predicate_structure(&predicate.predicate, result, location);
    }
}

fn validate_predicate_structure(
    predicate: &PropertyPredicate,
    result: &mut ValidationResult,
    location: &Location,
) {
    match predicate {
        PropertyPredicate::And(predicates) => {
            if predicates.is_empty() {
                result.add_warning(ValidationWarning {
                    message: "empty $and in predicate always matches".to_string(),
                    location: location.clone(),
                    code: WarningCode::IneffectiveFilter,
                });
            }
            for p in predicates {
                validate_predicate_structure(p, result, location);
            }
        }
        PropertyPredicate::Or(predicates) => {
            if predicates.is_empty() {
                result.add_warning(ValidationWarning {
                    message: "empty $or in predicate never matches".to_string(),
                    location: location.clone(),
                    code: WarningCode::IneffectiveFilter,
                });
            }
            for p in predicates {
                validate_predicate_structure(p, result, location);
            }
        }
        PropertyPredicate::Not(inner) => {
            validate_predicate_structure(inner, result, location);
        }
        PropertyPredicate::In(values) | PropertyPredicate::NotIn(values) => {
            if values.is_empty() {
                let op = if matches!(predicate, PropertyPredicate::In(_)) {
                    "$in"
                } else {
                    "$nin"
                };
                result.add_warning(ValidationWarning {
                    message: format!("empty array in {} has no effect", op),
                    location: location.clone(),
                    code: WarningCode::IneffectiveFilter,
                });
            }
        }
        _ => {}
    }
}

fn validate_aggregate_spec(spec: &AggregateSpec, result: &mut ValidationResult, location: &Location) {
    if spec.select.is_empty() {
        result.add_error(ValidationError::new(
            "aggregate query must have at least one selection",
            location.clone(),
            ValidationErrorCode::InvalidAggregateTarget,
        ));
        return;
    }

    // Check if we have both aggregates and non-aggregates without group by
    let has_aggregates = spec.select.iter().any(|s| {
        !matches!(s.op, AggregateOp::Count) || !s.property.is_empty()
    });

    let non_aggregate_count = count_non_aggregated_selections(&spec.select, &spec.group_by);

    if has_aggregates && non_aggregate_count > 0 && spec.group_by.is_empty() {
        result.add_error(ValidationError::new(
            "non-aggregated selections require groupBy clause",
            location.clone(),
            ValidationErrorCode::MissingGroupBy,
        ));
    }
}

/// Count selections that are not covered by group_by.
fn count_non_aggregated_selections(
    selections: &[Selection],
    group_by: &[GroupByExpr],
) -> usize {
    selections
        .iter()
        .filter(|s| {
            // Count is always aggregated
            if matches!(s.op, AggregateOp::Count) && s.property.is_empty() {
                return false;
            }

            // Check if this selection is in group_by
            !group_by.iter().any(|g| {
                g.component == s.component && g.property == s.property
            })
        })
        .count()
}

/// Validate a QueryAst for semantic correctness.
///
/// This is a convenience function that performs structural validation only.
/// For schema-aware validation, use [`SchemaValidator`].
///
/// # Arguments
///
/// * `ast` - The query AST to validate
///
/// # Returns
///
/// Returns `Ok(())` if the query is structurally valid, or a `ValidationError`
/// if there are semantic issues.
///
/// # Example
///
/// ```rust
/// use ecsdb_query::{parse, validate};
///
/// let ast = parse(r#"{"Position": {}}"#).unwrap();
/// let result = validate(&ast);
/// assert!(result.is_ok());
/// ```
pub fn validate(ast: &QueryAst) -> Result<(), ValidationError> {
    let result = validate_structure(ast);
    if result.is_valid() {
        Ok(())
    } else {
        Err(result.errors.into_iter().next().unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::QueryAst;
    use crate::parse;

    #[test]
    fn test_validation_result_new() {
        let result = ValidationResult::new();
        assert!(result.is_valid());
        assert!(!result.has_warnings());
        assert_eq!(result.issue_count(), 0);
    }

    #[test]
    fn test_validation_result_add_error() {
        let mut result = ValidationResult::new();
        result.add_error(ValidationError::unknown_component("Unknown", Location::root()));
        assert!(!result.is_valid());
        assert_eq!(result.errors.len(), 1);
    }

    #[test]
    fn test_validation_result_add_warning() {
        let mut result = ValidationResult::new();
        result.add_warning(ValidationWarning {
            message: "test warning".to_string(),
            location: Location::root(),
            code: WarningCode::PerformanceHint,
        });
        assert!(result.is_valid());
        assert!(result.has_warnings());
        assert_eq!(result.warnings.len(), 1);
    }

    #[test]
    fn test_validation_result_merge() {
        let mut result1 = ValidationResult::new();
        result1.add_error(ValidationError::unknown_component("A", Location::root()));

        let mut result2 = ValidationResult::new();
        result2.add_error(ValidationError::unknown_component("B", Location::root()));
        result2.add_warning(ValidationWarning {
            message: "warning".to_string(),
            location: Location::root(),
            code: WarningCode::PerformanceHint,
        });

        result1.merge(result2);
        assert_eq!(result1.errors.len(), 2);
        assert_eq!(result1.warnings.len(), 1);
        assert_eq!(result1.issue_count(), 3);
    }

    #[test]
    fn test_property_type_is_numeric() {
        assert!(PropertyType::Integer.is_numeric());
        assert!(PropertyType::Float.is_numeric());
        assert!(!PropertyType::String.is_numeric());
        assert!(!PropertyType::Boolean.is_numeric());
        assert!(!PropertyType::Array(Box::new(PropertyType::Integer)).is_numeric());
    }

    #[test]
    fn test_property_type_is_comparable() {
        assert!(PropertyType::Integer.is_comparable());
        assert!(PropertyType::Float.is_comparable());
        assert!(PropertyType::String.is_comparable());
        assert!(!PropertyType::Boolean.is_comparable());
        assert!(!PropertyType::Object.is_comparable());
    }

    #[test]
    fn test_property_type_is_array() {
        assert!(PropertyType::Array(Box::new(PropertyType::String)).is_array());
        assert!(!PropertyType::String.is_array());
    }

    #[test]
    fn test_property_type_display() {
        assert_eq!(format!("{}", PropertyType::String), "string");
        assert_eq!(format!("{}", PropertyType::Integer), "integer");
        assert_eq!(format!("{}", PropertyType::Float), "float");
        assert_eq!(format!("{}", PropertyType::Boolean), "boolean");
        assert_eq!(format!("{}", PropertyType::Object), "object");
        assert_eq!(format!("{}", PropertyType::Any), "any");
        assert_eq!(
            format!("{}", PropertyType::Array(Box::new(PropertyType::String))),
            "array<string>"
        );
    }

    #[test]
    fn test_warning_code_as_str() {
        assert_eq!(WarningCode::DeprecatedComponent.as_str(), "DEPRECATED_COMPONENT");
        assert_eq!(WarningCode::IneffectiveFilter.as_str(), "INEFFECTIVE_FILTER");
        assert_eq!(WarningCode::RedundantCondition.as_str(), "REDUNDANT_CONDITION");
        assert_eq!(WarningCode::PerformanceHint.as_str(), "PERFORMANCE_HINT");
    }

    #[test]
    fn test_validate_structure_simple() {
        let ast = parse(r#"{"Position": {}}"#).unwrap();
        let result = validate_structure(&ast);
        assert!(result.is_valid());
    }

    #[test]
    fn test_validate_structure_empty_and_warns() {
        // Parser rejects empty $and arrays, so we test with AST directly
        let ast = QueryAst::And(vec![]);
        let result = validate_structure(&ast);
        assert!(result.is_valid()); // Warnings don't fail validation
        assert!(result.has_warnings());
        assert_eq!(result.warnings[0].code, WarningCode::IneffectiveFilter);
    }

    #[test]
    fn test_validate_structure_empty_or_warns() {
        // Parser rejects empty $or arrays, so we test with AST directly
        let ast = QueryAst::Or(vec![]);
        let result = validate_structure(&ast);
        assert!(result.is_valid());
        assert!(result.has_warnings());
    }

    #[test]
    fn test_validate_structure_nested() {
        let ast = parse(r#"{"$and": [{"Position": {}}, {"$not": {"Dead": {}}}]}"#).unwrap();
        let result = validate_structure(&ast);
        assert!(result.is_valid());
        assert!(!result.has_warnings());
    }

    #[test]
    fn test_validate_function() {
        let ast = parse(r#"{"Position": {}}"#).unwrap();
        assert!(validate(&ast).is_ok());
    }
}
