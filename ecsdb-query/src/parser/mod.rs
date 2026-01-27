//! Query parser implementation.
//!
//! This module provides the entry point for parsing JSON queries into an AST.

use crate::ast::QueryAst;
use crate::error::ParseError;

/// Parse a JSON query string into a QueryAst.
///
/// # Arguments
///
/// * `json` - The JSON query string to parse
///
/// # Errors
///
/// Returns a `ParseError` if the JSON is invalid or doesn't conform to the query format.
///
/// # Example
///
/// ```rust,ignore
/// use ecsdb_query::parse;
///
/// let query = r#"{"Position": {"x": {"$gt": 0}}}"#;
/// let ast = parse(query)?;
/// # Ok::<(), ecsdb_query::ParseError>(())
/// ```
pub fn parse(_json: &str) -> Result<QueryAst, ParseError> {
    // Parser implementation will be added in TICKET-08-002 and subsequent tickets
    todo!("Parser implementation")
}
