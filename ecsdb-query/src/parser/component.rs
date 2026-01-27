//! Component scope parser for Nebula.Queries JSON.
//!
//! This module handles parsing of component-level queries, which include
//! the component name and optional property predicates.
//!
//! Component scope parsing is delegated from the root scope when a key
//! is not a recognized operator (doesn't start with `$`).
//!
//! # Syntax
//!
//! ```json
//! // Existence check
//! { "Position": true }
//!
//! // Negated existence check
//! { "Position": false }
//!
//! // Empty object (same as existence check)
//! { "Position": {} }
//!
//! // Property predicates
//! { "Position": { "x": { "$gt": 0 } } }
//!
//! // Nested property paths
//! { "Transform": { "position.x": { "$gt": 0 } } }
//!
//! // $match operator
//! { "Position": { "$match": { "x": 10 } } }
//!
//! // $filter operator
//! { "Position": { "$filter": { "x": { "$gt": 0 } } } }
//!
//! // $and within component scope
//! { "Position": { "$and": [{ "x": { "$gt": 0 } }, { "y": { "$lt": 100 } }] } }
//!
//! // $or within component scope
//! { "Position": { "$or": [{ "x": 0 }, { "y": 0 }] } }
//! ```

use serde_json::{Map, Value};

use crate::ast::{ComponentPredicate, PropertyPath, QueryAst};
use crate::error::{json_type_name, ParseError, ParseErrorKind};

use super::property::parse_property_predicate;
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
///
/// # Examples
///
/// ```rust
/// use ecsdb_query::parser::{ParseContext, parse_root_scope};
/// use serde_json::json;
///
/// let ctx = ParseContext::new();
///
/// // Existence check
/// let ast = parse_root_scope(&json!({"Position": true}), &ctx).unwrap();
///
/// // Property predicates
/// let ast = parse_root_scope(&json!({"Position": {"x": 10}}), &ctx).unwrap();
/// ```
pub fn parse_component_scope(
    name: &str,
    value: &Value,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    validate_component_name(name, ctx)?;

    match value {
        Value::Bool(true) => Ok(QueryAst::Component {
            name: name.to_string(),
            predicates: Vec::new(),
        }),
        Value::Bool(false) => Ok(QueryAst::Not(Box::new(QueryAst::Component {
            name: name.to_string(),
            predicates: Vec::new(),
        }))),
        Value::Object(map) => parse_component_object(name, map, ctx),
        Value::Null => Err(ctx.error(ParseErrorKind::InvalidValue {
            expected: "boolean or object".to_string(),
            found: "null".to_string(),
            hint: Some(
                "use true for existence check or an object for property filters".to_string(),
            ),
        })),
        _ => Err(ctx.error(ParseErrorKind::ExpectedBoolOrObject {
            found: json_type_name(value).to_string(),
        })),
    }
}

/// Validate component name format.
///
/// Component names must:
/// - Not be empty
/// - Start with an uppercase letter or underscore
/// - Contain only alphanumeric characters and underscores
fn validate_component_name(name: &str, ctx: &ParseContext) -> Result<(), ParseError> {
    if name.is_empty() {
        return Err(ctx.error(ParseErrorKind::EmptyComponentName));
    }

    let first_char = name.chars().next().unwrap();
    if !first_char.is_ascii_uppercase() && first_char != '_' {
        return Err(ctx.error(ParseErrorKind::InvalidComponentName {
            name: name.to_string(),
            hint: Some("component names should start with an uppercase letter".to_string()),
        }));
    }

    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(ctx.error(ParseErrorKind::InvalidComponentName {
            name: name.to_string(),
            hint: Some(
                "component names may only contain letters, numbers, and underscores".to_string(),
            ),
        }));
    }

    Ok(())
}

/// Parse the object value of a component filter.
fn parse_component_object(
    component_name: &str,
    map: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    // Empty object is equivalent to existence check
    if map.is_empty() {
        return Ok(QueryAst::Component {
            name: component_name.to_string(),
            predicates: Vec::new(),
        });
    }

    // Check for exclusive operators first
    if let Some(match_value) = map.get("$match") {
        if map.len() > 1 {
            return Err(ctx.error(ParseErrorKind::ExclusiveOperator {
                operator: "$match".to_string(),
                hint: Some(
                    "$match cannot be combined with other keys in the same object".to_string(),
                ),
            }));
        }
        return parse_match_operator(component_name, match_value, ctx);
    }

    if let Some(filter_value) = map.get("$filter") {
        if map.len() > 1 {
            return Err(ctx.error(ParseErrorKind::ExclusiveOperator {
                operator: "$filter".to_string(),
                hint: Some(
                    "$filter cannot be combined with other keys in the same object".to_string(),
                ),
            }));
        }
        return parse_filter_operator(component_name, filter_value, ctx);
    }

    // Handle $and within component scope
    if let Some(and_value) = map.get("$and") {
        return parse_component_and(component_name, and_value, map, ctx);
    }

    // Handle $or within component scope
    if let Some(or_value) = map.get("$or") {
        if map.len() > 1 {
            return Err(ctx.error(ParseErrorKind::ExclusiveOperator {
                operator: "$or".to_string(),
                hint: Some(
                    "$or in component scope cannot be combined with other keys".to_string(),
                ),
            }));
        }
        return parse_component_or(component_name, or_value, ctx);
    }

    // Parse regular property predicates
    let predicates = parse_property_map(map, ctx)?;
    Ok(QueryAst::Component {
        name: component_name.to_string(),
        predicates,
    })
}

/// Parse `$match` operator for component.
fn parse_match_operator(
    component_name: &str,
    value: &Value,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    let match_ctx = ctx.push("$match");

    match value {
        Value::Object(map) => {
            let predicates = parse_property_map(map, &match_ctx)?;
            Ok(QueryAst::Component {
                name: component_name.to_string(),
                predicates,
            })
        }
        _ => Err(match_ctx.error(ParseErrorKind::ExpectedObject {
            found: json_type_name(value).to_string(),
        })),
    }
}

/// Parse `$filter` operator for component.
fn parse_filter_operator(
    component_name: &str,
    value: &Value,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    let filter_ctx = ctx.push("$filter");

    match value {
        Value::Object(map) => {
            let predicates = parse_property_map(map, &filter_ctx)?;
            Ok(QueryAst::Component {
                name: component_name.to_string(),
                predicates,
            })
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                return Err(filter_ctx.error(ParseErrorKind::EmptyArray {
                    operator: "$filter".to_string(),
                }));
            }

            let all_predicates: Result<Vec<Vec<ComponentPredicate>>, ParseError> = arr
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let item_ctx = filter_ctx.push_index(i);
                    match v {
                        Value::Object(m) => parse_property_map(m, &item_ctx),
                        _ => Err(item_ctx.error(ParseErrorKind::ExpectedObject {
                            found: json_type_name(v).to_string(),
                        })),
                    }
                })
                .collect();

            let predicates: Vec<ComponentPredicate> =
                all_predicates?.into_iter().flatten().collect();
            Ok(QueryAst::Component {
                name: component_name.to_string(),
                predicates,
            })
        }
        _ => Err(filter_ctx.error(ParseErrorKind::ExpectedObjectOrArray {
            found: json_type_name(value).to_string(),
        })),
    }
}

/// Parse `$and` within component scope.
fn parse_component_and(
    component_name: &str,
    and_value: &Value,
    map: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    let and_ctx = ctx.push("$and");

    // Parse any other predicates at the same level
    let other_predicates: Vec<ComponentPredicate> = if map.len() > 1 {
        let other_map: Map<String, Value> = map
            .iter()
            .filter(|(k, _)| *k != "$and")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        parse_property_map(&other_map, ctx)?
    } else {
        Vec::new()
    };

    let and_array = and_value.as_array().ok_or_else(|| {
        and_ctx.error(ParseErrorKind::ExpectedArray {
            found: json_type_name(and_value).to_string(),
        })
    })?;

    if and_array.is_empty() {
        return Err(and_ctx.error(ParseErrorKind::EmptyArray {
            operator: "$and".to_string(),
        }));
    }

    let and_predicates: Result<Vec<Vec<ComponentPredicate>>, ParseError> = and_array
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let item_ctx = and_ctx.push_index(i);
            match v {
                Value::Object(m) => parse_property_map(m, &item_ctx),
                _ => Err(item_ctx.error(ParseErrorKind::ExpectedObject {
                    found: json_type_name(v).to_string(),
                })),
            }
        })
        .collect();

    let mut all_predicates = other_predicates;
    all_predicates.extend(and_predicates?.into_iter().flatten());

    Ok(QueryAst::Component {
        name: component_name.to_string(),
        predicates: all_predicates,
    })
}

/// Parse `$or` within component scope.
fn parse_component_or(
    component_name: &str,
    or_value: &Value,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    let or_ctx = ctx.push("$or");

    let or_array = or_value.as_array().ok_or_else(|| {
        or_ctx.error(ParseErrorKind::ExpectedArray {
            found: json_type_name(or_value).to_string(),
        })
    })?;

    if or_array.is_empty() {
        return Err(or_ctx.error(ParseErrorKind::EmptyArray {
            operator: "$or".to_string(),
        }));
    }

    let branches: Result<Vec<QueryAst>, ParseError> = or_array
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let item_ctx = or_ctx.push_index(i);
            match v {
                Value::Object(m) => {
                    let predicates = parse_property_map(m, &item_ctx)?;
                    Ok(QueryAst::Component {
                        name: component_name.to_string(),
                        predicates,
                    })
                }
                _ => Err(item_ctx.error(ParseErrorKind::ExpectedObject {
                    found: json_type_name(v).to_string(),
                })),
            }
        })
        .collect();

    Ok(QueryAst::Or(branches?))
}

/// Parse a map of property keys to predicates.
fn parse_property_map(
    map: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<Vec<ComponentPredicate>, ParseError> {
    let mut predicates = Vec::new();

    for (key, value) in map {
        // Check for unknown operators
        if key.starts_with('$') {
            return Err(ctx.push(key).error(ParseErrorKind::UnknownOperator {
                operator: key.to_string(),
            }));
        }

        let path = PropertyPath::from_dotted(key);
        let prop_ctx = ctx.push(key);
        let predicate = parse_property_predicate(value, &prop_ctx)?;

        predicates.push(ComponentPredicate { path, predicate });
    }

    Ok(predicates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    // =========================================================================
    // Existence check tests
    // =========================================================================

    #[test]
    fn test_parse_component_true() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope("Position", &json!(true), &ctx).unwrap();

        match result {
            QueryAst::Component { name, predicates } => {
                assert_eq!(name, "Position");
                assert!(predicates.is_empty());
            }
            _ => panic!("Expected Component variant"),
        }
    }

    #[test]
    fn test_parse_component_false() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope("Position", &json!(false), &ctx).unwrap();

        match result {
            QueryAst::Not(inner) => match *inner {
                QueryAst::Component { name, predicates } => {
                    assert_eq!(name, "Position");
                    assert!(predicates.is_empty());
                }
                _ => panic!("Expected Component inside Not"),
            },
            _ => panic!("Expected Not variant"),
        }
    }

    #[test]
    fn test_parse_component_empty_object() {
        let ctx = ParseContext::new().push("Position");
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
    fn test_parse_component_null_errors() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope("Position", &json!(null), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "INVALID_VALUE");
    }

    #[test]
    fn test_parse_component_wrong_type_errors() {
        let ctx = ParseContext::new().push("Position");

        let result = parse_component_scope("Position", &json!(42), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXPECTED_BOOL_OR_OBJECT");

        let result = parse_component_scope("Position", &json!("string"), &ctx);
        assert!(result.is_err());

        let result = parse_component_scope("Position", &json!([1, 2, 3]), &ctx);
        assert!(result.is_err());
    }

    // =========================================================================
    // Component name validation tests
    // =========================================================================

    #[test]
    fn test_valid_component_names() {
        let ctx = ParseContext::new();

        assert!(parse_component_scope("Position", &json!(true), &ctx).is_ok());
        assert!(parse_component_scope("Health", &json!(true), &ctx).is_ok());
        assert!(parse_component_scope("Player_Stats", &json!(true), &ctx).is_ok());
        assert!(parse_component_scope("Component123", &json!(true), &ctx).is_ok());
        assert!(parse_component_scope("_Internal", &json!(true), &ctx).is_ok());
    }

    #[test]
    fn test_invalid_component_name_lowercase() {
        let ctx = ParseContext::new();
        let result = parse_component_scope("position", &json!(true), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_COMPONENT_NAME");
        assert!(err.hint().unwrap().contains("uppercase"));
    }

    #[test]
    fn test_invalid_component_name_special_chars() {
        let ctx = ParseContext::new();
        let result = parse_component_scope("Position-Data", &json!(true), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_COMPONENT_NAME");
    }

    #[test]
    fn test_empty_component_name() {
        let ctx = ParseContext::new();
        let result = parse_component_scope("", &json!(true), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EMPTY_COMPONENT_NAME");
    }

    // =========================================================================
    // Property predicate tests
    // =========================================================================

    #[test]
    fn test_parse_component_with_property() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope("Position", &json!({"x": 10}), &ctx).unwrap();

        match result {
            QueryAst::Component { name, predicates } => {
                assert_eq!(name, "Position");
                assert_eq!(predicates.len(), 1);
                assert_eq!(predicates[0].path.to_dotted(), "x");
            }
            _ => panic!("Expected Component variant"),
        }
    }

    #[test]
    fn test_parse_component_with_multiple_properties() {
        let ctx = ParseContext::new().push("Position");
        let result =
            parse_component_scope("Position", &json!({"x": 10, "y": 20}), &ctx).unwrap();

        match result {
            QueryAst::Component { name, predicates } => {
                assert_eq!(name, "Position");
                assert_eq!(predicates.len(), 2);
            }
            _ => panic!("Expected Component variant"),
        }
    }

    #[test]
    fn test_parse_component_with_nested_property_path() {
        let ctx = ParseContext::new().push("Transform");
        let result =
            parse_component_scope("Transform", &json!({"position.x": 10}), &ctx).unwrap();

        match result {
            QueryAst::Component { name, predicates } => {
                assert_eq!(name, "Transform");
                assert_eq!(predicates.len(), 1);
                assert_eq!(predicates[0].path.to_dotted(), "position.x");
                assert_eq!(predicates[0].path.segments, vec!["position", "x"]);
            }
            _ => panic!("Expected Component variant"),
        }
    }

    // =========================================================================
    // $match operator tests
    // =========================================================================

    #[test]
    fn test_parse_match_operator() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope(
            "Position",
            &json!({"$match": {"x": 10, "y": 20}}),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::Component { name, predicates } => {
                assert_eq!(name, "Position");
                assert_eq!(predicates.len(), 2);
            }
            _ => panic!("Expected Component variant"),
        }
    }

    #[test]
    fn test_parse_match_exclusive() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope(
            "Position",
            &json!({"$match": {"x": 10}, "y": 20}),
            &ctx,
        );
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EXCLUSIVE_OPERATOR");
    }

    #[test]
    fn test_parse_match_not_object_errors() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope("Position", &json!({"$match": [1, 2, 3]}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXPECTED_OBJECT");
    }

    // =========================================================================
    // $filter operator tests
    // =========================================================================

    #[test]
    fn test_parse_filter_operator_object() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope(
            "Position",
            &json!({"$filter": {"x": {"$gt": 0}}}),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::Component { name, predicates } => {
                assert_eq!(name, "Position");
                assert_eq!(predicates.len(), 1);
            }
            _ => panic!("Expected Component variant"),
        }
    }

    #[test]
    fn test_parse_filter_operator_array() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope(
            "Position",
            &json!({"$filter": [{"x": 10}, {"y": 20}]}),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::Component { name, predicates } => {
                assert_eq!(name, "Position");
                assert_eq!(predicates.len(), 2);
            }
            _ => panic!("Expected Component variant"),
        }
    }

    #[test]
    fn test_parse_filter_exclusive() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope(
            "Position",
            &json!({"$filter": {"x": 10}, "y": 20}),
            &ctx,
        );
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXCLUSIVE_OPERATOR");
    }

    #[test]
    fn test_parse_filter_empty_array_errors() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope("Position", &json!({"$filter": []}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EMPTY_ARRAY");
    }

    #[test]
    fn test_parse_filter_wrong_type_errors() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope("Position", &json!({"$filter": "invalid"}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXPECTED_OBJECT_OR_ARRAY");
    }

    // =========================================================================
    // $and within component scope tests
    // =========================================================================

    #[test]
    fn test_parse_component_and() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope(
            "Position",
            &json!({"$and": [{"x": {"$gt": 0}}, {"y": {"$lt": 100}}]}),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::Component { name, predicates } => {
                assert_eq!(name, "Position");
                assert_eq!(predicates.len(), 2);
            }
            _ => panic!("Expected Component variant"),
        }
    }

    #[test]
    fn test_parse_component_and_with_other_predicates() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope(
            "Position",
            &json!({"z": 0, "$and": [{"x": {"$gt": 0}}]}),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::Component { name, predicates } => {
                assert_eq!(name, "Position");
                // z + x from $and
                assert_eq!(predicates.len(), 2);
            }
            _ => panic!("Expected Component variant"),
        }
    }

    #[test]
    fn test_parse_component_and_empty_array_errors() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope("Position", &json!({"$and": []}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EMPTY_ARRAY");
    }

    #[test]
    fn test_parse_component_and_not_array_errors() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope("Position", &json!({"$and": {"x": 10}}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXPECTED_ARRAY");
    }

    // =========================================================================
    // $or within component scope tests
    // =========================================================================

    #[test]
    fn test_parse_component_or() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope(
            "Position",
            &json!({"$or": [{"x": 0}, {"y": 0}]}),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::Or(branches) => {
                assert_eq!(branches.len(), 2);
                for branch in branches {
                    match branch {
                        QueryAst::Component { name, .. } => assert_eq!(name, "Position"),
                        _ => panic!("Expected Component in branch"),
                    }
                }
            }
            _ => panic!("Expected Or variant"),
        }
    }

    #[test]
    fn test_parse_component_or_exclusive() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope(
            "Position",
            &json!({"$or": [{"x": 0}], "z": 10}),
            &ctx,
        );
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXCLUSIVE_OPERATOR");
    }

    #[test]
    fn test_parse_component_or_empty_array_errors() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope("Position", &json!({"$or": []}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EMPTY_ARRAY");
    }

    #[test]
    fn test_parse_component_or_not_array_errors() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope("Position", &json!({"$or": {"x": 10}}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXPECTED_ARRAY");
    }

    // =========================================================================
    // Unknown operator tests
    // =========================================================================

    #[test]
    fn test_unknown_operator_in_component_scope() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope("Position", &json!({"$unknown": true}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "UNKNOWN_OPERATOR");
        assert!(err.to_string().contains("$unknown"));
    }

    // =========================================================================
    // Error location tests
    // =========================================================================

    #[test]
    fn test_error_location_in_match() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope(
            "Position",
            &json!({"$match": "not an object"}),
            &ctx,
        );
        let err = result.unwrap_err();
        let path = err.path().unwrap();
        assert!(path.contains("$match"));
    }

    #[test]
    fn test_error_location_in_filter_array() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope(
            "Position",
            &json!({"$filter": [{"x": 10}, "not an object"]}),
            &ctx,
        );
        let err = result.unwrap_err();
        let path = err.path().unwrap();
        assert!(path.contains("$filter"));
        assert!(path.contains("[1]"));
    }

    #[test]
    fn test_error_location_in_and_array() {
        let ctx = ParseContext::new().push("Position");
        let result = parse_component_scope(
            "Position",
            &json!({"$and": [{"x": 10}, "not an object"]}),
            &ctx,
        );
        let err = result.unwrap_err();
        let path = err.path().unwrap();
        assert!(path.contains("$and"));
        assert!(path.contains("[1]"));
    }
}
