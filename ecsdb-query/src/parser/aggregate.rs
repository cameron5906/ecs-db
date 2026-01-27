//! Aggregate operators parser for Nebula.Queries JSON.
//!
//! This module handles parsing of aggregate queries:
//! - `$aggregate`: Aggregation operations with selections and grouping
//!
//! # Syntax
//!
//! ```json
//! {
//!     "$aggregate": {
//!         "select": [
//!             { "$count": true },
//!             { "$sum": "Health.current", "$as": "total_health" }
//!         ],
//!         "groupBy": ["Player.team"]
//!     },
//!     "Player": true
//! }
//! ```
//!
//! # Aggregate Functions
//!
//! - `$count: true` - Count all entities
//! - `$count: "Component.property"` - Count non-null values
//! - `$sum: "Component.property"` - Sum of values
//! - `$avg: "Component.property"` - Average of values
//! - `$min: "Component.property"` - Minimum value
//! - `$max: "Component.property"` - Maximum value
//!
//! # Property References
//!
//! Properties are referenced using dotted notation: `"ComponentName.property.path"`

use serde_json::{Map, Value};

use crate::ast::{AggregateOp, AggregateSpec, GroupByExpr, PropertyPath, QueryAst, Selection};
use crate::error::{json_type_name, ParseError, ParseErrorKind};

use super::root::{parse_root_scope, ParseContext};

/// Recognized aggregate operators.
pub const AGGREGATE_OPERATORS: &[&str] = &["$aggregate"];

/// Check if a JSON object contains an aggregate operator.
pub fn has_aggregate_operator(map: &Map<String, Value>) -> bool {
    map.contains_key("$aggregate")
}

/// Check if a key is an aggregate operator.
pub fn is_aggregate_operator(key: &str) -> bool {
    AGGREGATE_OPERATORS.contains(&key)
}

/// Parse aggregate operator from a root object.
///
/// # Arguments
///
/// * `map` - The JSON object containing the aggregate operator
/// * `ctx` - The parse context for error location tracking
///
/// # Returns
///
/// A `QueryAst::Aggregate` with the parsed spec and source query.
///
/// # Example
///
/// ```rust
/// use ecsdb_query::parser::aggregate::parse_aggregate_operator;
/// use ecsdb_query::parser::ParseContext;
/// use serde_json::json;
///
/// let ctx = ParseContext::new();
/// let value = json!({
///     "$aggregate": {
///         "select": [{ "$count": true }]
///     }
/// });
/// let map = value.as_object().unwrap();
/// let ast = parse_aggregate_operator(map, &ctx).unwrap();
/// ```
pub fn parse_aggregate_operator(
    map: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    let agg_value = map
        .get("$aggregate")
        .ok_or_else(|| ctx.error(ParseErrorKind::NoAggregateOperator))?;

    let agg_ctx = ctx.push("$aggregate");
    let spec = parse_aggregate_spec(agg_value, &agg_ctx)?;

    // Parse the source query (everything except $aggregate)
    let source_map: Map<String, Value> = map
        .iter()
        .filter(|(k, _)| *k != "$aggregate")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    let source = if source_map.is_empty() {
        QueryAst::All
    } else {
        parse_root_scope(&Value::Object(source_map), ctx)?
    };

    Ok(QueryAst::Aggregate {
        source: Box::new(source),
        spec,
    })
}

/// Parse the aggregate specification object.
fn parse_aggregate_spec(value: &Value, ctx: &ParseContext) -> Result<AggregateSpec, ParseError> {
    let obj = value.as_object().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedObject {
            found: json_type_name(value).to_string(),
        })
    })?;

    // Parse required 'select' array
    let select_value = obj.get("select").ok_or_else(|| {
        ctx.error(ParseErrorKind::MissingField {
            field: "select".to_string(),
            hint: Some("$aggregate requires a 'select' array".to_string()),
        })
    })?;

    let select = parse_selections(select_value, &ctx.push("select"))?;

    // Parse optional 'groupBy' array
    let group_by = if let Some(group_value) = obj.get("groupBy") {
        parse_group_by(group_value, &ctx.push("groupBy"))?
    } else {
        Vec::new()
    };

    // Check for unexpected keys
    for key in obj.keys() {
        if key != "select" && key != "groupBy" && key != "orderBy" && key != "limit" {
            return Err(ctx.push(key).error(ParseErrorKind::UnexpectedKey {
                key: key.clone(),
                hint: Some(
                    "$aggregate accepts 'select', 'groupBy', 'orderBy', and 'limit'".to_string(),
                ),
            }));
        }
    }

    Ok(AggregateSpec {
        select,
        group_by,
        having: None,
        order_by: Vec::new(),
        limit: None,
    })
}

/// Parse the selections array.
fn parse_selections(value: &Value, ctx: &ParseContext) -> Result<Vec<Selection>, ParseError> {
    let array = value.as_array().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedArray {
            found: json_type_name(value).to_string(),
        })
    })?;

    if array.is_empty() {
        return Err(ctx.error(ParseErrorKind::EmptyArray {
            operator: "select".to_string(),
        }));
    }

    array
        .iter()
        .enumerate()
        .map(|(i, v)| parse_selection(v, &ctx.push_index(i)))
        .collect()
}

/// Parse a single selection.
fn parse_selection(value: &Value, ctx: &ParseContext) -> Result<Selection, ParseError> {
    match value {
        // String shorthand: "Component.property" treated as scalar property (no aggregate)
        // For now we'll use Count as a placeholder since the AST requires an op
        Value::String(s) => {
            let (component, path) = parse_property_ref_string(s, ctx)?;
            // For scalar property selection, we could use First or just expose the value
            // The current AST always requires an aggregate op, so we'll use First
            Ok(Selection {
                op: AggregateOp::First,
                component,
                property: path,
                alias: None,
            })
        }
        Value::Object(obj) => parse_selection_object(obj, ctx),
        _ => Err(ctx.error(ParseErrorKind::ExpectedStringOrObject {
            found: json_type_name(value).to_string(),
        })),
    }
}

/// Parse a selection object.
fn parse_selection_object(
    obj: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<Selection, ParseError> {
    // Extract optional alias
    let alias = obj.get("$as").and_then(|v| v.as_str()).map(String::from);

    // Try each aggregate function
    if let Some(count_value) = obj.get("$count") {
        let (component, property) = parse_count(count_value, &ctx.push("$count"))?;
        return Ok(Selection {
            op: AggregateOp::Count,
            component,
            property,
            alias,
        });
    }

    if let Some(sum_value) = obj.get("$sum") {
        let (component, property) = parse_property_ref(sum_value, &ctx.push("$sum"))?;
        return Ok(Selection {
            op: AggregateOp::Sum,
            component,
            property,
            alias,
        });
    }

    if let Some(avg_value) = obj.get("$avg") {
        let (component, property) = parse_property_ref(avg_value, &ctx.push("$avg"))?;
        return Ok(Selection {
            op: AggregateOp::Avg,
            component,
            property,
            alias,
        });
    }

    if let Some(min_value) = obj.get("$min") {
        let (component, property) = parse_property_ref(min_value, &ctx.push("$min"))?;
        return Ok(Selection {
            op: AggregateOp::Min,
            component,
            property,
            alias,
        });
    }

    if let Some(max_value) = obj.get("$max") {
        let (component, property) = parse_property_ref(max_value, &ctx.push("$max"))?;
        return Ok(Selection {
            op: AggregateOp::Max,
            component,
            property,
            alias,
        });
    }

    if let Some(first_value) = obj.get("$first") {
        let (component, property) = parse_property_ref(first_value, &ctx.push("$first"))?;
        return Ok(Selection {
            op: AggregateOp::First,
            component,
            property,
            alias,
        });
    }

    if let Some(last_value) = obj.get("$last") {
        let (component, property) = parse_property_ref(last_value, &ctx.push("$last"))?;
        return Ok(Selection {
            op: AggregateOp::Last,
            component,
            property,
            alias,
        });
    }

    // Check for $property (scalar selection)
    if let Some(prop_value) = obj.get("$property") {
        let (component, property) = parse_property_ref(prop_value, &ctx.push("$property"))?;
        return Ok(Selection {
            op: AggregateOp::First,
            component,
            property,
            alias,
        });
    }

    Err(ctx.error(ParseErrorKind::NoAggregateFunction {
        hint: Some("use $count, $sum, $avg, $min, $max, $first, $last, or $property".to_string()),
    }))
}

/// Parse $count aggregate.
///
/// Accepts:
/// - `true` - Count all entities
/// - `"Component.property"` - Count non-null values of a property
fn parse_count(value: &Value, ctx: &ParseContext) -> Result<(String, PropertyPath), ParseError> {
    match value {
        Value::Bool(true) => {
            // Count all - use empty component and property
            Ok(("*".to_string(), PropertyPath::new(vec![])))
        }
        Value::Bool(false) => Err(ctx.error(ParseErrorKind::InvalidValue {
            expected: "true or property reference".to_string(),
            found: "false".to_string(),
            hint: Some("use $count: true for count(*)".to_string()),
        })),
        Value::String(s) => parse_property_ref_string(s, ctx),
        _ => Err(ctx.error(ParseErrorKind::InvalidValue {
            expected: "true or string".to_string(),
            found: json_type_name(value).to_string(),
            hint: Some("use true for count(*) or 'Component.property' for count of values".to_string()),
        })),
    }
}

/// Parse property reference from a JSON value.
fn parse_property_ref(value: &Value, ctx: &ParseContext) -> Result<(String, PropertyPath), ParseError> {
    let s = value.as_str().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedString {
            found: json_type_name(value).to_string(),
        })
    })?;
    parse_property_ref_string(s, ctx)
}

/// Parse property reference from string "Component.property.path".
fn parse_property_ref_string(s: &str, ctx: &ParseContext) -> Result<(String, PropertyPath), ParseError> {
    let parts: Vec<&str> = s.splitn(2, '.').collect();
    if parts.len() == 2 {
        let component = parts[0].to_string();
        let path = PropertyPath::from_dotted(parts[1]);
        Ok((component, path))
    } else if parts.len() == 1 && !parts[0].is_empty() {
        // Just a component name, no property - valid for count
        Ok((parts[0].to_string(), PropertyPath::new(vec![])))
    } else {
        Err(ctx.error(ParseErrorKind::InvalidPropertyRef {
            value: s.to_string(),
            hint: Some("format: 'ComponentName.propertyPath'".to_string()),
        }))
    }
}

/// Parse the groupBy array.
fn parse_group_by(value: &Value, ctx: &ParseContext) -> Result<Vec<GroupByExpr>, ParseError> {
    let array = value.as_array().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedArray {
            found: json_type_name(value).to_string(),
        })
    })?;

    if array.is_empty() {
        return Err(ctx.error(ParseErrorKind::EmptyArray {
            operator: "groupBy".to_string(),
        }));
    }

    array
        .iter()
        .enumerate()
        .map(|(i, v)| parse_group_by_expr(v, &ctx.push_index(i)))
        .collect()
}

/// Parse a single group by expression.
fn parse_group_by_expr(value: &Value, ctx: &ParseContext) -> Result<GroupByExpr, ParseError> {
    match value {
        Value::String(s) => {
            let (component, property) = parse_property_ref_string(s, ctx)?;
            Ok(GroupByExpr { component, property })
        }
        Value::Object(obj) => {
            let prop_value = obj.get("$property").ok_or_else(|| {
                ctx.error(ParseErrorKind::MissingField {
                    field: "$property".to_string(),
                    hint: Some("groupBy object requires $property".to_string()),
                })
            })?;
            let (component, property) = parse_property_ref(prop_value, &ctx.push("$property"))?;
            Ok(GroupByExpr { component, property })
        }
        _ => Err(ctx.error(ParseErrorKind::ExpectedStringOrObject {
            found: json_type_name(value).to_string(),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    // =========================================================================
    // has_aggregate_operator tests
    // =========================================================================

    #[test]
    fn test_has_aggregate_operator_true() {
        let value = json!({"$aggregate": {"select": []}});
        let map = value.as_object().unwrap();
        assert!(has_aggregate_operator(map));
    }

    #[test]
    fn test_has_aggregate_operator_false() {
        let value = json!({"Position": {}});
        let map = value.as_object().unwrap();
        assert!(!has_aggregate_operator(map));
    }

    #[test]
    fn test_is_aggregate_operator() {
        assert!(is_aggregate_operator("$aggregate"));
        assert!(!is_aggregate_operator("$count"));
        assert!(!is_aggregate_operator("Position"));
    }

    // =========================================================================
    // $aggregate parsing tests
    // =========================================================================

    #[test]
    fn test_parse_aggregate_count_all() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$count": true }]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx).unwrap();

        match result {
            QueryAst::Aggregate { spec, source } => {
                assert_eq!(spec.select.len(), 1);
                assert_eq!(spec.select[0].op, AggregateOp::Count);
                assert_eq!(spec.select[0].component, "*");
                assert_eq!(*source, QueryAst::All);
            }
            _ => panic!("Expected Aggregate variant"),
        }
    }

    #[test]
    fn test_parse_aggregate_count_property() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$count": "Health.current" }]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx).unwrap();

        match result {
            QueryAst::Aggregate { spec, .. } => {
                assert_eq!(spec.select[0].op, AggregateOp::Count);
                assert_eq!(spec.select[0].component, "Health");
                assert_eq!(spec.select[0].property.to_dotted(), "current");
            }
            _ => panic!("Expected Aggregate variant"),
        }
    }

    #[test]
    fn test_parse_aggregate_sum() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$sum": "Health.current" }]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx).unwrap();

        match result {
            QueryAst::Aggregate { spec, .. } => {
                assert_eq!(spec.select[0].op, AggregateOp::Sum);
                assert_eq!(spec.select[0].component, "Health");
            }
            _ => panic!("Expected Aggregate variant"),
        }
    }

    #[test]
    fn test_parse_aggregate_avg() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$avg": "Score.points" }]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx).unwrap();

        match result {
            QueryAst::Aggregate { spec, .. } => {
                assert_eq!(spec.select[0].op, AggregateOp::Avg);
            }
            _ => panic!("Expected Aggregate variant"),
        }
    }

    #[test]
    fn test_parse_aggregate_min_max() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [
                    { "$min": "Position.x" },
                    { "$max": "Position.x" }
                ]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx).unwrap();

        match result {
            QueryAst::Aggregate { spec, .. } => {
                assert_eq!(spec.select.len(), 2);
                assert_eq!(spec.select[0].op, AggregateOp::Min);
                assert_eq!(spec.select[1].op, AggregateOp::Max);
            }
            _ => panic!("Expected Aggregate variant"),
        }
    }

    #[test]
    fn test_parse_aggregate_first_last() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [
                    { "$first": "Player.name" },
                    { "$last": "Player.score" }
                ]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx).unwrap();

        match result {
            QueryAst::Aggregate { spec, .. } => {
                assert_eq!(spec.select.len(), 2);
                assert_eq!(spec.select[0].op, AggregateOp::First);
                assert_eq!(spec.select[1].op, AggregateOp::Last);
            }
            _ => panic!("Expected Aggregate variant"),
        }
    }

    #[test]
    fn test_parse_aggregate_with_alias() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [
                    { "$count": true, "$as": "total" },
                    { "$sum": "Health.current", "$as": "total_health" }
                ]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx).unwrap();

        match result {
            QueryAst::Aggregate { spec, .. } => {
                assert_eq!(spec.select[0].alias, Some("total".to_string()));
                assert_eq!(spec.select[1].alias, Some("total_health".to_string()));
            }
            _ => panic!("Expected Aggregate variant"),
        }
    }

    #[test]
    fn test_parse_aggregate_with_group_by() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$count": true }],
                "groupBy": ["Player.team"]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx).unwrap();

        match result {
            QueryAst::Aggregate { spec, .. } => {
                assert_eq!(spec.group_by.len(), 1);
                assert_eq!(spec.group_by[0].component, "Player");
                assert_eq!(spec.group_by[0].property.to_dotted(), "team");
            }
            _ => panic!("Expected Aggregate variant"),
        }
    }

    #[test]
    fn test_parse_aggregate_with_multiple_group_by() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$count": true }],
                "groupBy": ["Player.team", "Player.rank"]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx).unwrap();

        match result {
            QueryAst::Aggregate { spec, .. } => {
                assert_eq!(spec.group_by.len(), 2);
            }
            _ => panic!("Expected Aggregate variant"),
        }
    }

    #[test]
    fn test_parse_aggregate_group_by_object() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$count": true }],
                "groupBy": [
                    { "$property": "Player.team" }
                ]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx).unwrap();

        match result {
            QueryAst::Aggregate { spec, .. } => {
                assert_eq!(spec.group_by.len(), 1);
                assert_eq!(spec.group_by[0].component, "Player");
            }
            _ => panic!("Expected Aggregate variant"),
        }
    }

    #[test]
    fn test_parse_aggregate_with_source_query() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$count": true }]
            },
            "Player": true
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx).unwrap();

        match result {
            QueryAst::Aggregate { source, .. } => {
                assert!(matches!(*source, QueryAst::Component { .. }));
            }
            _ => panic!("Expected Aggregate variant"),
        }
    }

    #[test]
    fn test_parse_aggregate_property_selection() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [
                    { "$property": "Player.name" }
                ]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx).unwrap();

        match result {
            QueryAst::Aggregate { spec, .. } => {
                assert_eq!(spec.select[0].op, AggregateOp::First);
                assert_eq!(spec.select[0].component, "Player");
                assert_eq!(spec.select[0].property.to_dotted(), "name");
            }
            _ => panic!("Expected Aggregate variant"),
        }
    }

    #[test]
    fn test_parse_aggregate_nested_property() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$sum": "Position.coords.x" }]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx).unwrap();

        match result {
            QueryAst::Aggregate { spec, .. } => {
                assert_eq!(spec.select[0].component, "Position");
                assert_eq!(spec.select[0].property.to_dotted(), "coords.x");
            }
            _ => panic!("Expected Aggregate variant"),
        }
    }

    // =========================================================================
    // Error tests
    // =========================================================================

    #[test]
    fn test_parse_aggregate_missing_select() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {}
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "MISSING_FIELD");
        assert!(err.to_string().contains("select"));
    }

    #[test]
    fn test_parse_aggregate_empty_select() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": []
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx);

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EMPTY_ARRAY");
    }

    #[test]
    fn test_parse_aggregate_not_object() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": "not an object"
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx);

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXPECTED_OBJECT");
    }

    #[test]
    fn test_parse_aggregate_select_not_array() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": "not an array"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx);

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXPECTED_ARRAY");
    }

    #[test]
    fn test_parse_aggregate_no_function() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$as": "alias_only" }]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx);

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "NO_AGGREGATE_FUNCTION");
    }

    #[test]
    fn test_parse_aggregate_invalid_property_ref() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$sum": "" }]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx);

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "INVALID_PROPERTY_REF");
    }

    #[test]
    fn test_parse_aggregate_count_false() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$count": false }]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx);

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "INVALID_VALUE");
    }

    #[test]
    fn test_parse_aggregate_sum_not_string() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$sum": 42 }]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx);

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXPECTED_STRING");
    }

    #[test]
    fn test_parse_aggregate_group_by_not_array() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$count": true }],
                "groupBy": "not an array"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx);

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EXPECTED_ARRAY");
    }

    #[test]
    fn test_parse_aggregate_group_by_empty() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$count": true }],
                "groupBy": []
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx);

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "EMPTY_ARRAY");
    }

    #[test]
    fn test_parse_aggregate_group_by_object_missing_property() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$count": true }],
                "groupBy": [{ "$as": "team" }]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx);

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "MISSING_FIELD");
    }

    #[test]
    fn test_parse_aggregate_unexpected_key() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$count": true }],
                "unknown": "value"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx);

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "UNEXPECTED_KEY");
    }

    // =========================================================================
    // Error location tests
    // =========================================================================

    #[test]
    fn test_error_location_in_select() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [
                    { "$count": true },
                    { "$sum": "" }
                ]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx);

        let err = result.unwrap_err();
        let path = err.path().unwrap();
        assert!(path.contains("select"));
        assert!(path.contains("[1]"));
    }

    #[test]
    fn test_error_location_in_group_by() {
        let ctx = ParseContext::new();
        let value = json!({
            "$aggregate": {
                "select": [{ "$count": true }],
                "groupBy": ["Player.team", ""]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_aggregate_operator(map, &ctx);

        let err = result.unwrap_err();
        let path = err.path().unwrap();
        assert!(path.contains("groupBy"));
        assert!(path.contains("[1]"));
    }

    // =========================================================================
    // Property reference parsing tests
    // =========================================================================

    #[test]
    fn test_parse_property_ref_simple() {
        let ctx = ParseContext::new();
        let (component, path) = parse_property_ref_string("Health.current", &ctx).unwrap();
        assert_eq!(component, "Health");
        assert_eq!(path.to_dotted(), "current");
    }

    #[test]
    fn test_parse_property_ref_nested() {
        let ctx = ParseContext::new();
        let (component, path) = parse_property_ref_string("Position.coords.x", &ctx).unwrap();
        assert_eq!(component, "Position");
        assert_eq!(path.to_dotted(), "coords.x");
    }

    #[test]
    fn test_parse_property_ref_component_only() {
        let ctx = ParseContext::new();
        let (component, path) = parse_property_ref_string("Player", &ctx).unwrap();
        assert_eq!(component, "Player");
        assert!(path.is_empty());
    }

    #[test]
    fn test_parse_property_ref_empty_error() {
        let ctx = ParseContext::new();
        let result = parse_property_ref_string("", &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "INVALID_PROPERTY_REF");
    }
}
