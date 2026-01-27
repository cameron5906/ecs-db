//! Query parser implementation.
//!
//! This module provides the entry point for parsing JSON queries into an AST.
//!
//! # Architecture
//!
//! The parser is organized into scope-specific modules:
//! - `root`: Root scope operators (`$and`, `$or`, `$not`, `$id`, etc.)
//! - `component`: Component-level queries and property access
//! - `property`: Property-level comparison operators (`$eq`, `$gt`, `$in`, etc.)
//! - `temporal`: Temporal operators (`$asOf`, `$during`, `$changed`)
//! - `aggregate`: Aggregate operators (`$aggregate`)
//!
//! # Example
//!
//! ```rust
//! use ecsdb_query::parse;
//!
//! let query = r#"{"Position": {}, "Velocity": {}}"#;
//! let ast = parse(query).unwrap();
//! ```

pub mod aggregate;
mod component;
pub mod property;
mod root;
pub mod temporal;

pub use aggregate::{
    has_aggregate_operator, is_aggregate_operator, parse_aggregate_operator, AGGREGATE_OPERATORS,
};
pub use property::{is_property_operator, parse_property_predicate, PROPERTY_OPERATORS};
pub use root::{parse_root_scope, ParseContext};
pub use temporal::{
    has_temporal_operator, is_temporal_operator, parse_temporal_operators, parse_timestamp,
    TEMPORAL_OPERATORS,
};

use serde_json::Value;

use crate::ast::QueryAst;
use crate::error::ParseError;

/// Parse a JSON query string into a QueryAst.
///
/// This is the main entry point for the query parser. It handles JSON
/// deserialization and delegates to the root scope parser.
///
/// # Arguments
///
/// * `json` - The JSON query string to parse
///
/// # Returns
///
/// A `QueryAst` on success, or a `ParseError` with location information.
///
/// # Errors
///
/// Returns a `ParseError` if:
/// - The JSON is syntactically invalid
/// - The query structure doesn't conform to the Nebula.Queries format
/// - An unknown operator is used
/// - A value has an incorrect type
///
/// # Example
///
/// ```rust
/// use ecsdb_query::parse;
///
/// // Simple component query
/// let ast = parse(r#"{"Position": {}}"#).unwrap();
///
/// // Logical combination
/// let ast = parse(r#"{"$and": [{"Position": {}}, {"Velocity": {}}]}"#).unwrap();
///
/// // Error case
/// let err = parse(r#"{"$invalid": true}"#).unwrap_err();
/// assert_eq!(err.code(), "UNKNOWN_OPERATOR");
/// ```
pub fn parse(json: &str) -> Result<QueryAst, ParseError> {
    let value: Value =
        serde_json::from_str(json).map_err(|e| ParseError::json_syntax(&e))?;

    let ctx = ParseContext::new();
    parse_root_scope(&value, &ctx)
}

/// Parse a serde_json::Value into a QueryAst.
///
/// Use this when you already have a parsed JSON value.
///
/// # Arguments
///
/// * `value` - The JSON value to parse
///
/// # Returns
///
/// A `QueryAst` on success, or a `ParseError`.
///
/// # Example
///
/// ```rust
/// use ecsdb_query::parser::parse_value;
/// use serde_json::json;
///
/// let value = json!({"Position": {}});
/// let ast = parse_value(&value).unwrap();
/// ```
pub fn parse_value(value: &Value) -> Result<QueryAst, ParseError> {
    let ctx = ParseContext::new();
    parse_root_scope(value, &ctx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn test_parse_simple_component() {
        let ast = parse(r#"{"Position": {}}"#).unwrap();
        match ast {
            QueryAst::Component { name, .. } => assert_eq!(name, "Position"),
            _ => panic!("Expected Component variant"),
        }
    }

    #[test]
    fn test_parse_multiple_components() {
        let ast = parse(r#"{"Position": {}, "Velocity": {}}"#).unwrap();
        match ast {
            QueryAst::And(conditions) => assert_eq!(conditions.len(), 2),
            _ => panic!("Expected And variant"),
        }
    }

    #[test]
    fn test_parse_empty_object() {
        let ast = parse("{}").unwrap();
        assert_eq!(ast, QueryAst::All);
    }

    #[test]
    fn test_parse_null() {
        let ast = parse("null").unwrap();
        assert_eq!(ast, QueryAst::All);
    }

    #[test]
    fn test_parse_and_operator() {
        let ast = parse(r#"{"$and": [{"A": {}}, {"B": {}}]}"#).unwrap();
        match ast {
            QueryAst::And(conditions) => assert_eq!(conditions.len(), 2),
            _ => panic!("Expected And variant"),
        }
    }

    #[test]
    fn test_parse_or_operator() {
        let ast = parse(r#"{"$or": [{"A": {}}, {"B": {}}]}"#).unwrap();
        match ast {
            QueryAst::Or(conditions) => assert_eq!(conditions.len(), 2),
            _ => panic!("Expected Or variant"),
        }
    }

    #[test]
    fn test_parse_not_operator() {
        let ast = parse(r#"{"$not": {"Dead": {}}}"#).unwrap();
        match ast {
            QueryAst::Not(inner) => {
                assert!(matches!(*inner, QueryAst::Component { .. }));
            }
            _ => panic!("Expected Not variant"),
        }
    }

    #[test]
    fn test_parse_id_single() {
        let ast = parse(r#"{"$id": "550e8400-e29b-41d4-a716-446655440000"}"#).unwrap();
        match ast {
            QueryAst::Id(ids) => {
                assert_eq!(ids.len(), 1);
            }
            _ => panic!("Expected Id variant"),
        }
    }

    #[test]
    fn test_parse_id_array() {
        let ast = parse(
            r#"{"$id": ["550e8400-e29b-41d4-a716-446655440000", "550e8400-e29b-41d4-a716-446655440001"]}"#,
        )
        .unwrap();
        match ast {
            QueryAst::Id(ids) => {
                assert_eq!(ids.len(), 2);
            }
            _ => panic!("Expected Id variant"),
        }
    }

    #[test]
    fn test_parse_owned_by() {
        let ast = parse(r#"{"$ownedBy": "550e8400-e29b-41d4-a716-446655440000"}"#).unwrap();
        assert!(matches!(ast, QueryAst::OwnedBy(_)));
    }

    #[test]
    fn test_parse_created_by() {
        let ast = parse(r#"{"$createdBy": "550e8400-e29b-41d4-a716-446655440000"}"#).unwrap();
        assert!(matches!(ast, QueryAst::CreatedBy(_)));
    }

    #[test]
    fn test_parse_mine() {
        let ast = parse(r#"{"$mine": true}"#).unwrap();
        assert_eq!(ast, QueryAst::Mine);
    }

    #[test]
    fn test_parse_child_true() {
        let ast = parse(r#"{"$child": true}"#).unwrap();
        match ast {
            QueryAst::HasChild { relationship_type, query } => {
                assert!(relationship_type.is_none());
                assert_eq!(*query, QueryAst::All);
            }
            _ => panic!("Expected HasChild variant"),
        }
    }

    #[test]
    fn test_parse_parent_true() {
        let ast = parse(r#"{"$parent": true}"#).unwrap();
        match ast {
            QueryAst::HasParent { relationship_type, query } => {
                assert!(relationship_type.is_none());
                assert_eq!(*query, QueryAst::All);
            }
            _ => panic!("Expected HasParent variant"),
        }
    }

    #[test]
    fn test_parse_json_syntax_error() {
        let err = parse(r#"{"not valid json"#).unwrap_err();
        assert_eq!(err.code(), "JSON_SYNTAX");
    }

    #[test]
    fn test_parse_unknown_operator_error() {
        let err = parse(r#"{"$unknown": true}"#).unwrap_err();
        assert_eq!(err.code(), "UNKNOWN_OPERATOR");
    }

    #[test]
    fn test_parse_value() {
        let value = serde_json::json!({"Position": {}});
        let ast = parse_value(&value).unwrap();
        match ast {
            QueryAst::Component { name, .. } => assert_eq!(name, "Position"),
            _ => panic!("Expected Component variant"),
        }
    }

    #[test]
    fn test_parse_complex_query() {
        let ast = parse(
            r#"{
                "$and": [
                    {"$or": [{"Player": {}}, {"NPC": {}}]},
                    {"$not": {"Dead": {}}},
                    {"Position": {}}
                ]
            }"#,
        )
        .unwrap();

        match ast {
            QueryAst::And(conditions) => {
                assert_eq!(conditions.len(), 3);
            }
            _ => panic!("Expected And variant"),
        }
    }
}
