//! Property scope parser for Nebula.Queries JSON.
//!
//! This module handles parsing of property-level predicates, converting
//! JSON values into `PropertyPredicate` instances.
//!
//! Full implementation will be provided in TICKET-08-006.

use serde_json::Value;

use crate::ast::PropertyPredicate;
use crate::error::ParseError;

use super::root::ParseContext;

/// Parse a property value into a PropertyPredicate.
///
/// # Arguments
///
/// * `value` - The JSON value containing the predicate
/// * `ctx` - The parse context for error location tracking
///
/// # Returns
///
/// A `PropertyPredicate` on success, or a `ParseError`.
///
/// # Implementation Note
///
/// This is a stub implementation that treats any value as an implicit
/// equality check. Full predicate parsing ($gt, $lt, $in, etc.) will
/// be implemented in TICKET-08-006.
pub fn parse_property_predicate(
    value: &Value,
    _ctx: &ParseContext,
) -> Result<PropertyPredicate, ParseError> {
    // Stub: treat any value as an equality check.
    // Full parsing of operators ($gt, $lt, $eq, etc.) comes in TICKET-08-006.
    Ok(PropertyPredicate::Equal(value.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_parse_property_predicate_stub() {
        let ctx = ParseContext::new();

        // Any value becomes an equality check for now
        let result = parse_property_predicate(&json!(42), &ctx).unwrap();
        assert!(matches!(result, PropertyPredicate::Equal(v) if v == json!(42)));

        let result = parse_property_predicate(&json!("hello"), &ctx).unwrap();
        assert!(matches!(result, PropertyPredicate::Equal(v) if v == json!("hello")));

        let result = parse_property_predicate(&json!({"$gt": 0}), &ctx).unwrap();
        // For now, even operator objects are treated as equality (stub)
        assert!(matches!(result, PropertyPredicate::Equal(_)));
    }
}
