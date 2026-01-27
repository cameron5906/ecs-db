//! Component scope parser for Nebula.Queries JSON.
//!
//! This module handles parsing of component-level queries, which include
//! the component name and optional property predicates.
//!
//! Component scope parsing is delegated from the root scope when a key
//! is not a recognized operator (doesn't start with `$`).

use serde_json::Value;

use crate::ast::{ComponentPredicate, QueryAst};
use crate::error::ParseError;

use super::root::ParseContext;

/// Parse a component scope query.
///
/// # Arguments
///
/// * `name` - The component name (e.g., "Position", "Velocity")
/// * `value` - The JSON value containing property predicates
/// * `ctx` - The parse context for error location tracking
///
/// # Returns
///
/// A `QueryAst::Component` on success, or a `ParseError`.
pub fn parse_component_scope(
    name: &str,
    value: &Value,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    // For now, create a component without predicates.
    // Property predicate parsing will be implemented in TICKET-08-005.
    let predicates = parse_component_predicates(value, ctx)?;

    Ok(QueryAst::Component {
        name: name.to_string(),
        predicates,
    })
}

/// Parse property predicates for a component.
fn parse_component_predicates(
    _value: &Value,
    _ctx: &ParseContext,
) -> Result<Vec<ComponentPredicate>, ParseError> {
    // Property predicate parsing will be implemented in TICKET-08-005.
    // For now, return empty predicates.
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_parse_component_empty_predicates() {
        let ctx = ParseContext::new();
        let result = parse_component_scope("Position", &json!({}), &ctx).unwrap();

        match result {
            QueryAst::Component { name, predicates } => {
                assert_eq!(name, "Position");
                assert!(predicates.is_empty());
            }
            _ => panic!("Expected Component variant"),
        }
    }

    #[test]
    fn test_parse_component_with_value() {
        let ctx = ParseContext::new();
        // Property parsing not yet implemented, but should not error
        let result = parse_component_scope("Health", &json!({"value": {"$gt": 0}}), &ctx).unwrap();

        match result {
            QueryAst::Component { name, .. } => {
                assert_eq!(name, "Health");
            }
            _ => panic!("Expected Component variant"),
        }
    }
}
