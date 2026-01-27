//! Root scope parser for Nebula.Queries JSON.
//!
//! This module handles parsing of top-level query operators including:
//! - Logical operators: `$and`, `$or`, `$not`
//! - Relationship operators: `$child`, `$parent`
//! - Identity operators: `$id`, `$ownedBy`, `$createdBy`, `$mine`
//!
//! Non-operator keys are delegated to the component scope parser.

use serde_json::{Map, Value};
use uuid::Uuid;

use crate::ast::QueryAst;
use crate::error::{json_type_name, Location, ParseError, ParseErrorKind};

use super::component::parse_component_scope;

/// Parser context for tracking location in JSON structure.
///
/// The context maintains a path through the JSON document for
/// generating helpful error messages with location information.
///
/// # Examples
///
/// ```rust
/// use ecsdb_query::parser::ParseContext;
///
/// let ctx = ParseContext::new();
/// let nested = ctx.push("Position").push("x").push("$gt");
/// assert_eq!(nested.path_string(), "Position.x.$gt");
/// ```
#[derive(Debug, Clone)]
pub struct ParseContext {
    /// JSON path segments for error reporting.
    path: Vec<String>,
}

impl ParseContext {
    /// Create a new parse context at the root.
    pub fn new() -> Self {
        Self { path: Vec::new() }
    }

    /// Push a named segment onto the path.
    pub fn push(&self, segment: impl Into<String>) -> Self {
        let mut new_path = self.path.clone();
        new_path.push(segment.into());
        Self { path: new_path }
    }

    /// Push an array index onto the path.
    pub fn push_index(&self, index: usize) -> Self {
        self.push(format!("[{}]", index))
    }

    /// Get the current location for error reporting.
    pub fn location(&self) -> Location {
        if self.path.is_empty() {
            Location::root()
        } else {
            Location::json_path(self.path.join("."))
        }
    }

    /// Get the path as a string.
    pub fn path_string(&self) -> String {
        self.path.join(".")
    }

    /// Create an error at this location.
    pub fn error(&self, kind: ParseErrorKind) -> ParseError {
        ParseError::new(kind, self.location())
    }
}

impl Default for ParseContext {
    fn default() -> Self {
        Self::new()
    }
}

/// Parse a JSON value at the root scope level.
///
/// # Arguments
///
/// * `value` - The JSON value to parse
/// * `ctx` - The parse context for error location tracking
///
/// # Returns
///
/// A `QueryAst` on success, or a `ParseError` with location information.
///
/// # Examples
///
/// ```rust
/// use ecsdb_query::parser::{parse_root_scope, ParseContext};
/// use serde_json::json;
///
/// let ctx = ParseContext::new();
/// let ast = parse_root_scope(&json!({"Position": {}}), &ctx).unwrap();
/// ```
pub fn parse_root_scope(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    match value {
        Value::Object(map) => parse_root_object(map, ctx),
        Value::Null => Ok(QueryAst::All),
        Value::Array(_) => Err(ctx.error(ParseErrorKind::ExpectedObject {
            found: "array".to_string(),
        })),
        _ => Err(ctx.error(ParseErrorKind::ExpectedObject {
            found: json_type_name(value).to_string(),
        })),
    }
}

/// Parse a JSON object at the root scope.
fn parse_root_object(map: &Map<String, Value>, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    if map.is_empty() {
        return Ok(QueryAst::All);
    }

    let mut conditions: Vec<QueryAst> = Vec::new();

    for (key, value) in map {
        let key_ctx = ctx.push(key);
        let ast = parse_root_key(key, value, &key_ctx)?;
        conditions.push(ast);
    }

    if conditions.len() == 1 {
        Ok(conditions.remove(0))
    } else {
        Ok(QueryAst::And(conditions))
    }
}

/// Parse a single key at the root scope.
fn parse_root_key(key: &str, value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    match key {
        "$and" => parse_and(value, ctx),
        "$or" => parse_or(value, ctx),
        "$not" => parse_not(value, ctx),
        "$child" => parse_child(value, ctx),
        "$parent" => parse_parent(value, ctx),
        "$id" => parse_id(value, ctx),
        "$ownedBy" => parse_owned_by(value, ctx),
        "$createdBy" => parse_created_by(value, ctx),
        "$mine" => parse_mine(value, ctx),
        "$asOf" | "$during" | "$changed" | "$aggregate" => {
            Err(ctx.error(ParseErrorKind::OperatorNotAllowedHere {
                operator: key.to_string(),
                scope: "root".to_string(),
                hint: Some(
                    "temporal and aggregate operators are parsed separately".to_string(),
                ),
            }))
        }
        _ if key.starts_with('$') => Err(ctx.error(ParseErrorKind::UnknownOperator {
            operator: key.to_string(),
        })),
        _ => parse_component_scope(key, value, ctx),
    }
}

/// Parse `$and: [...]`.
fn parse_and(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    let array = value.as_array().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedArray {
            found: json_type_name(value).to_string(),
        })
    })?;

    if array.is_empty() {
        return Err(ctx.error(ParseErrorKind::EmptyArray {
            operator: "$and".to_string(),
        }));
    }

    let conditions: Result<Vec<QueryAst>, ParseError> = array
        .iter()
        .enumerate()
        .map(|(i, v)| parse_root_scope(v, &ctx.push_index(i)))
        .collect();

    Ok(QueryAst::And(conditions?))
}

/// Parse `$or: [...]`.
fn parse_or(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    let array = value.as_array().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedArray {
            found: json_type_name(value).to_string(),
        })
    })?;

    if array.is_empty() {
        return Err(ctx.error(ParseErrorKind::EmptyArray {
            operator: "$or".to_string(),
        }));
    }

    let conditions: Result<Vec<QueryAst>, ParseError> = array
        .iter()
        .enumerate()
        .map(|(i, v)| parse_root_scope(v, &ctx.push_index(i)))
        .collect();

    Ok(QueryAst::Or(conditions?))
}

/// Parse `$not: {...}`.
fn parse_not(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    let inner = parse_root_scope(value, ctx)?;
    Ok(QueryAst::Not(Box::new(inner)))
}

/// Parse `$child: {...}` or `$child: true`.
fn parse_child(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    match value {
        Value::Object(map) => {
            let (relationship_type, query_map) = extract_type_filter(map);
            let query_value = Value::Object(query_map);
            let inner = parse_root_scope(&query_value, ctx)?;
            Ok(QueryAst::HasChild {
                relationship_type,
                query: Box::new(inner),
            })
        }
        Value::Bool(true) => Ok(QueryAst::HasChild {
            relationship_type: None,
            query: Box::new(QueryAst::All),
        }),
        Value::Bool(false) => Err(ctx.error(ParseErrorKind::InvalidValue {
            expected: "true or object".to_string(),
            found: "false".to_string(),
            hint: Some("use $child: true or $child: {...query}".to_string()),
        })),
        _ => Err(ctx.error(ParseErrorKind::ExpectedBoolOrObject {
            found: json_type_name(value).to_string(),
        })),
    }
}

/// Parse `$parent: {...}` or `$parent: true`.
fn parse_parent(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    match value {
        Value::Object(map) => {
            let (relationship_type, query_map) = extract_type_filter(map);
            let query_value = Value::Object(query_map);
            let inner = parse_root_scope(&query_value, ctx)?;
            Ok(QueryAst::HasParent {
                relationship_type,
                query: Box::new(inner),
            })
        }
        Value::Bool(true) => Ok(QueryAst::HasParent {
            relationship_type: None,
            query: Box::new(QueryAst::All),
        }),
        Value::Bool(false) => Err(ctx.error(ParseErrorKind::InvalidValue {
            expected: "true or object".to_string(),
            found: "false".to_string(),
            hint: Some("use $parent: true or $parent: {...query}".to_string()),
        })),
        _ => Err(ctx.error(ParseErrorKind::ExpectedBoolOrObject {
            found: json_type_name(value).to_string(),
        })),
    }
}

/// Extract `$type` filter from a relationship query object.
fn extract_type_filter(map: &Map<String, Value>) -> (Option<String>, Map<String, Value>) {
    let relationship_type = map
        .get("$type")
        .and_then(|v| v.as_str())
        .map(String::from);

    let query_map: Map<String, Value> = map
        .iter()
        .filter(|(k, _)| *k != "$type")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    (relationship_type, query_map)
}

/// Parse `$id: "uuid"` or `$id: ["uuid1", "uuid2"]`.
fn parse_id(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    match value {
        Value::String(s) => {
            let uuid = parse_uuid(s, ctx)?;
            Ok(QueryAst::Id(vec![uuid]))
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                return Err(ctx.error(ParseErrorKind::EmptyArray {
                    operator: "$id".to_string(),
                }));
            }

            let uuids: Result<Vec<Uuid>, ParseError> = arr
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let s = v.as_str().ok_or_else(|| {
                        ctx.push_index(i).error(ParseErrorKind::ExpectedString {
                            found: json_type_name(v).to_string(),
                        })
                    })?;
                    parse_uuid(s, &ctx.push_index(i))
                })
                .collect();
            Ok(QueryAst::Id(uuids?))
        }
        _ => Err(ctx.error(ParseErrorKind::ExpectedStringOrArray {
            found: json_type_name(value).to_string(),
        })),
    }
}

/// Parse `$ownedBy: "uuid"`.
fn parse_owned_by(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    let s = value.as_str().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedString {
            found: json_type_name(value).to_string(),
        })
    })?;
    let uuid = parse_uuid(s, ctx)?;
    Ok(QueryAst::OwnedBy(uuid))
}

/// Parse `$createdBy: "uuid"`.
fn parse_created_by(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    let s = value.as_str().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedString {
            found: json_type_name(value).to_string(),
        })
    })?;
    let uuid = parse_uuid(s, ctx)?;
    Ok(QueryAst::CreatedBy(uuid))
}

/// Parse `$mine: true`.
fn parse_mine(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    match value {
        Value::Bool(true) => Ok(QueryAst::Mine),
        Value::Bool(false) => Err(ctx.error(ParseErrorKind::InvalidValue {
            expected: "true".to_string(),
            found: "false".to_string(),
            hint: Some("$mine only accepts true; omit it to not filter by owner".to_string()),
        })),
        _ => Err(ctx.error(ParseErrorKind::ExpectedBoolean {
            found: json_type_name(value).to_string(),
        })),
    }
}

/// Parse a UUID string.
fn parse_uuid(s: &str, ctx: &ParseContext) -> Result<Uuid, ParseError> {
    Uuid::parse_str(s).map_err(|_| {
        ctx.error(ParseErrorKind::InvalidUuid {
            value: s.to_string(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    // =========================================================================
    // Basic parsing tests
    // =========================================================================

    #[test]
    fn test_parse_empty_object() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({}), &ctx).unwrap();
        assert_eq!(result, QueryAst::All);
    }

    #[test]
    fn test_parse_null() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!(null), &ctx).unwrap();
        assert_eq!(result, QueryAst::All);
    }

    #[test]
    fn test_parse_array_at_root_errors() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!([]), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EXPECTED_OBJECT");
    }

    #[test]
    fn test_parse_primitive_at_root_errors() {
        let ctx = ParseContext::new();

        let result = parse_root_scope(&json!(42), &ctx);
        assert!(result.is_err());

        let result = parse_root_scope(&json!("string"), &ctx);
        assert!(result.is_err());

        let result = parse_root_scope(&json!(true), &ctx);
        assert!(result.is_err());
    }

    // =========================================================================
    // $and operator tests
    // =========================================================================

    #[test]
    fn test_parse_and() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(
            &json!({
                "$and": [
                    {"Position": {}},
                    {"Velocity": {}}
                ]
            }),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::And(conditions) => {
                assert_eq!(conditions.len(), 2);
            }
            _ => panic!("Expected And variant"),
        }
    }

    #[test]
    fn test_parse_and_empty_array_errors() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$and": []}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EMPTY_ARRAY");
    }

    #[test]
    fn test_parse_and_not_array_errors() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$and": "not an array"}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EXPECTED_ARRAY");
    }

    // =========================================================================
    // $or operator tests
    // =========================================================================

    #[test]
    fn test_parse_or() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(
            &json!({
                "$or": [
                    {"Player": {}},
                    {"NPC": {}}
                ]
            }),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::Or(conditions) => {
                assert_eq!(conditions.len(), 2);
            }
            _ => panic!("Expected Or variant"),
        }
    }

    #[test]
    fn test_parse_or_empty_array_errors() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$or": []}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EMPTY_ARRAY");
    }

    // =========================================================================
    // $not operator tests
    // =========================================================================

    #[test]
    fn test_parse_not() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(
            &json!({
                "$not": {"Dead": {}}
            }),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::Not(inner) => {
                assert!(matches!(*inner, QueryAst::Component { .. }));
            }
            _ => panic!("Expected Not variant"),
        }
    }

    #[test]
    fn test_parse_not_with_all() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$not": {}}), &ctx).unwrap();

        match result {
            QueryAst::Not(inner) => {
                assert_eq!(*inner, QueryAst::All);
            }
            _ => panic!("Expected Not variant"),
        }
    }

    // =========================================================================
    // $child operator tests
    // =========================================================================

    #[test]
    fn test_parse_child_true() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$child": true}), &ctx).unwrap();

        match result {
            QueryAst::HasChild {
                relationship_type,
                query,
            } => {
                assert!(relationship_type.is_none());
                assert_eq!(*query, QueryAst::All);
            }
            _ => panic!("Expected HasChild variant"),
        }
    }

    #[test]
    fn test_parse_child_with_query() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(
            &json!({
                "$child": {"Weapon": {}}
            }),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::HasChild {
                relationship_type,
                query,
            } => {
                assert!(relationship_type.is_none());
                assert!(matches!(*query, QueryAst::Component { .. }));
            }
            _ => panic!("Expected HasChild variant"),
        }
    }

    #[test]
    fn test_parse_child_with_type_filter() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(
            &json!({
                "$child": {
                    "$type": "equips",
                    "Weapon": {}
                }
            }),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::HasChild {
                relationship_type,
                query,
            } => {
                assert_eq!(relationship_type, Some("equips".to_string()));
                assert!(matches!(*query, QueryAst::Component { .. }));
            }
            _ => panic!("Expected HasChild variant"),
        }
    }

    #[test]
    fn test_parse_child_false_errors() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$child": false}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_VALUE");
    }

    // =========================================================================
    // $parent operator tests
    // =========================================================================

    #[test]
    fn test_parse_parent_true() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$parent": true}), &ctx).unwrap();

        match result {
            QueryAst::HasParent {
                relationship_type,
                query,
            } => {
                assert!(relationship_type.is_none());
                assert_eq!(*query, QueryAst::All);
            }
            _ => panic!("Expected HasParent variant"),
        }
    }

    #[test]
    fn test_parse_parent_with_query() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(
            &json!({
                "$parent": {"Player": {}}
            }),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::HasParent {
                relationship_type,
                query,
            } => {
                assert!(relationship_type.is_none());
                assert!(matches!(*query, QueryAst::Component { .. }));
            }
            _ => panic!("Expected HasParent variant"),
        }
    }

    #[test]
    fn test_parse_parent_with_type_filter() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(
            &json!({
                "$parent": {
                    "$type": "contains",
                    "Inventory": {}
                }
            }),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::HasParent {
                relationship_type,
                query,
            } => {
                assert_eq!(relationship_type, Some("contains".to_string()));
                assert!(matches!(*query, QueryAst::Component { .. }));
            }
            _ => panic!("Expected HasParent variant"),
        }
    }

    // =========================================================================
    // $id operator tests
    // =========================================================================

    #[test]
    fn test_parse_id_single() {
        let ctx = ParseContext::new();
        let uuid = "550e8400-e29b-41d4-a716-446655440000";
        let result = parse_root_scope(&json!({"$id": uuid}), &ctx).unwrap();

        match result {
            QueryAst::Id(ids) => {
                assert_eq!(ids.len(), 1);
                assert_eq!(ids[0].to_string(), uuid);
            }
            _ => panic!("Expected Id variant"),
        }
    }

    #[test]
    fn test_parse_id_array() {
        let ctx = ParseContext::new();
        let uuid1 = "550e8400-e29b-41d4-a716-446655440000";
        let uuid2 = "550e8400-e29b-41d4-a716-446655440001";
        let result = parse_root_scope(&json!({"$id": [uuid1, uuid2]}), &ctx).unwrap();

        match result {
            QueryAst::Id(ids) => {
                assert_eq!(ids.len(), 2);
            }
            _ => panic!("Expected Id variant"),
        }
    }

    #[test]
    fn test_parse_id_invalid_uuid_errors() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$id": "not-a-uuid"}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_UUID");
    }

    #[test]
    fn test_parse_id_empty_array_errors() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$id": []}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EMPTY_ARRAY");
    }

    #[test]
    fn test_parse_id_wrong_type_errors() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$id": 42}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EXPECTED_STRING_OR_ARRAY");
    }

    // =========================================================================
    // $ownedBy operator tests
    // =========================================================================

    #[test]
    fn test_parse_owned_by() {
        let ctx = ParseContext::new();
        let uuid = "550e8400-e29b-41d4-a716-446655440000";
        let result = parse_root_scope(&json!({"$ownedBy": uuid}), &ctx).unwrap();

        match result {
            QueryAst::OwnedBy(id) => {
                assert_eq!(id.to_string(), uuid);
            }
            _ => panic!("Expected OwnedBy variant"),
        }
    }

    #[test]
    fn test_parse_owned_by_invalid_uuid_errors() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$ownedBy": "not-a-uuid"}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_UUID");
    }

    #[test]
    fn test_parse_owned_by_wrong_type_errors() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$ownedBy": 42}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EXPECTED_STRING");
    }

    // =========================================================================
    // $createdBy operator tests
    // =========================================================================

    #[test]
    fn test_parse_created_by() {
        let ctx = ParseContext::new();
        let uuid = "550e8400-e29b-41d4-a716-446655440000";
        let result = parse_root_scope(&json!({"$createdBy": uuid}), &ctx).unwrap();

        match result {
            QueryAst::CreatedBy(id) => {
                assert_eq!(id.to_string(), uuid);
            }
            _ => panic!("Expected CreatedBy variant"),
        }
    }

    // =========================================================================
    // $mine operator tests
    // =========================================================================

    #[test]
    fn test_parse_mine_true() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$mine": true}), &ctx).unwrap();
        assert_eq!(result, QueryAst::Mine);
    }

    #[test]
    fn test_parse_mine_false_errors() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$mine": false}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_VALUE");
        assert!(err.hint().unwrap().contains("omit it"));
    }

    #[test]
    fn test_parse_mine_wrong_type_errors() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$mine": "yes"}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EXPECTED_BOOLEAN");
    }

    // =========================================================================
    // Unknown operator tests
    // =========================================================================

    #[test]
    fn test_unknown_operator_errors() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"$foo": true}), &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "UNKNOWN_OPERATOR");
        assert!(err.to_string().contains("$foo"));
    }

    #[test]
    fn test_temporal_operators_not_allowed_at_root() {
        let ctx = ParseContext::new();

        let result = parse_root_scope(&json!({"$asOf": "2024-01-01T00:00:00Z"}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "OPERATOR_NOT_ALLOWED");

        let result = parse_root_scope(&json!({"$during": {}}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "OPERATOR_NOT_ALLOWED");

        let result = parse_root_scope(&json!({"$changed": {}}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "OPERATOR_NOT_ALLOWED");

        let result = parse_root_scope(&json!({"$aggregate": {}}), &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "OPERATOR_NOT_ALLOWED");
    }

    // =========================================================================
    // Implicit AND tests
    // =========================================================================

    #[test]
    fn test_multiple_keys_implicit_and() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(
            &json!({
                "Position": {},
                "Velocity": {}
            }),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::And(conditions) => {
                assert_eq!(conditions.len(), 2);
            }
            _ => panic!("Expected And variant for multiple keys"),
        }
    }

    #[test]
    fn test_single_key_no_implicit_and() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(&json!({"Position": {}}), &ctx).unwrap();

        match result {
            QueryAst::Component { name, .. } => {
                assert_eq!(name, "Position");
            }
            _ => panic!("Expected Component variant"),
        }
    }

    // =========================================================================
    // Nested operator tests
    // =========================================================================

    #[test]
    fn test_nested_and_or() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(
            &json!({
                "$and": [
                    {"$or": [{"A": {}}, {"B": {}}]},
                    {"C": {}}
                ]
            }),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::And(conditions) => {
                assert_eq!(conditions.len(), 2);
                match &conditions[0] {
                    QueryAst::Or(inner) => assert_eq!(inner.len(), 2),
                    _ => panic!("Expected Or variant"),
                }
            }
            _ => panic!("Expected And variant"),
        }
    }

    #[test]
    fn test_nested_not_and() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(
            &json!({
                "$not": {
                    "$and": [
                        {"Dead": {}},
                        {"Invisible": {}}
                    ]
                }
            }),
            &ctx,
        )
        .unwrap();

        match result {
            QueryAst::Not(inner) => match *inner {
                QueryAst::And(conditions) => assert_eq!(conditions.len(), 2),
                _ => panic!("Expected And variant inside Not"),
            },
            _ => panic!("Expected Not variant"),
        }
    }

    // =========================================================================
    // Error location tests
    // =========================================================================

    #[test]
    fn test_error_location_nested() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(
            &json!({
                "$and": [
                    {"Position": {}},
                    {"$id": "invalid-uuid"}
                ]
            }),
            &ctx,
        );

        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_UUID");
        let path = err.path().unwrap();
        assert!(path.contains("$and"));
        assert!(path.contains("[1]"));
        assert!(path.contains("$id"));
    }

    #[test]
    fn test_error_location_in_array() {
        let ctx = ParseContext::new();
        let result = parse_root_scope(
            &json!({
                "$id": [
                    "550e8400-e29b-41d4-a716-446655440000",
                    "invalid-uuid"
                ]
            }),
            &ctx,
        );

        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_UUID");
        let path = err.path().unwrap();
        assert!(path.contains("[1]"));
    }

    // =========================================================================
    // ParseContext tests
    // =========================================================================

    #[test]
    fn test_parse_context_push() {
        let ctx = ParseContext::new();
        let nested = ctx.push("Position").push("x").push("$gt");
        assert_eq!(nested.path_string(), "Position.x.$gt");
    }

    #[test]
    fn test_parse_context_push_index() {
        let ctx = ParseContext::new();
        let nested = ctx.push("$and").push_index(0).push("Position");
        assert_eq!(nested.path_string(), "$and.[0].Position");
    }

    #[test]
    fn test_parse_context_location() {
        let ctx = ParseContext::new();
        assert_eq!(ctx.location(), Location::root());

        let nested = ctx.push("Position");
        match nested.location() {
            Location::JsonPath { path } => assert_eq!(path, "Position"),
            _ => panic!("Expected JsonPath"),
        }
    }

    #[test]
    fn test_parse_context_default() {
        let ctx = ParseContext::default();
        assert_eq!(ctx.location(), Location::root());
    }
}
