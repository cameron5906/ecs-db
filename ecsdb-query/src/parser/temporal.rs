//! Temporal operators parser for Nebula.Queries JSON.
//!
//! This module handles parsing of temporal operators:
//! - `$asOf`: Point-in-time queries
//! - `$during`: Time range queries
//! - `$changed`: Change detection within a time period
//!
//! # Syntax
//!
//! ```json
//! // Point-in-time query
//! { "$asOf": "2024-01-15T12:00:00Z", "Position": {} }
//!
//! // Time range query
//! { "$during": { "from": "2024-01-01", "to": "2024-01-31" }, "Position": {} }
//!
//! // Change detection
//! { "$changed": { "from": "2024-01-01", "to": "2024-01-31", "components": ["Position"] } }
//! ```
//!
//! # Timestamp Formats
//!
//! Supported timestamp formats:
//! - ISO 8601 with timezone: `2024-01-15T12:00:00Z` or `2024-01-15T12:00:00+00:00`
//! - Unix timestamp in milliseconds: `1705320000000`
//! - Date only (interpreted as midnight UTC): `2024-01-15`

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use serde_json::{Map, Value};

use crate::ast::QueryAst;
use crate::error::{json_type_name, ParseError, ParseErrorKind};

use super::root::{parse_root_scope, ParseContext};

/// Recognized temporal operators.
pub const TEMPORAL_OPERATORS: &[&str] = &["$asOf", "$during", "$changed"];

/// Check if a JSON object contains temporal operators.
pub fn has_temporal_operator(map: &Map<String, Value>) -> bool {
    map.contains_key("$asOf") || map.contains_key("$during") || map.contains_key("$changed")
}

/// Check if a key is a temporal operator.
pub fn is_temporal_operator(key: &str) -> bool {
    TEMPORAL_OPERATORS.contains(&key)
}

/// Parse temporal operators from a root object, wrapping the remaining query.
///
/// # Arguments
///
/// * `map` - The JSON object containing the temporal operator
/// * `ctx` - The parse context for error location tracking
///
/// # Returns
///
/// A `QueryAst` with the temporal operator wrapping the inner query.
///
/// # Example
///
/// ```rust
/// use ecsdb_query::parser::temporal::parse_temporal_operators;
/// use ecsdb_query::parser::ParseContext;
/// use serde_json::json;
///
/// let ctx = ParseContext::new();
/// let value = json!({"$asOf": "2024-01-15T12:00:00Z", "Position": {}});
/// let map = value.as_object().unwrap();
/// let ast = parse_temporal_operators(map, &ctx).unwrap();
/// ```
pub fn parse_temporal_operators(
    map: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    if let Some(as_of_value) = map.get("$asOf") {
        return parse_as_of(as_of_value, map, ctx);
    }

    if let Some(during_value) = map.get("$during") {
        return parse_during(during_value, map, ctx);
    }

    if let Some(changed_value) = map.get("$changed") {
        return parse_changed(changed_value, ctx);
    }

    Err(ctx.error(ParseErrorKind::NoTemporalOperator))
}

/// Parse `$asOf: timestamp` operator.
fn parse_as_of(
    as_of_value: &Value,
    map: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    let as_of_ctx = ctx.push("$asOf");
    let timestamp = parse_timestamp(as_of_value, &as_of_ctx)?;

    let inner_map: Map<String, Value> = map
        .iter()
        .filter(|(k, _)| *k != "$asOf")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    let inner_query = if inner_map.is_empty() {
        QueryAst::All
    } else {
        parse_root_scope(&Value::Object(inner_map), ctx)?
    };

    Ok(QueryAst::AsOf {
        timestamp,
        query: Box::new(inner_query),
    })
}

/// Parse `$during: { from, to }` operator.
fn parse_during(
    during_value: &Value,
    map: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    let during_ctx = ctx.push("$during");

    let during_obj = during_value.as_object().ok_or_else(|| {
        during_ctx.error(ParseErrorKind::ExpectedObject {
            found: json_type_name(during_value).to_string(),
        })
    })?;

    let from_value = during_obj.get("from").ok_or_else(|| {
        during_ctx.error(ParseErrorKind::MissingField {
            field: "from".to_string(),
            hint: Some("$during requires both 'from' and 'to' timestamps".to_string()),
        })
    })?;

    let to_value = during_obj.get("to").ok_or_else(|| {
        during_ctx.error(ParseErrorKind::MissingField {
            field: "to".to_string(),
            hint: Some("$during requires both 'from' and 'to' timestamps".to_string()),
        })
    })?;

    let from = parse_timestamp(from_value, &during_ctx.push("from"))?;
    let to = parse_timestamp(to_value, &during_ctx.push("to"))?;

    if from >= to {
        return Err(during_ctx.error(ParseErrorKind::InvalidTimeRange {
            from: from.to_rfc3339(),
            to: to.to_rfc3339(),
            hint: Some("'from' must be before 'to'".to_string()),
        }));
    }

    // Check for unexpected keys in $during object
    for key in during_obj.keys() {
        if key != "from" && key != "to" {
            return Err(during_ctx.push(key).error(ParseErrorKind::UnexpectedKey {
                key: key.clone(),
                hint: Some("$during only accepts 'from' and 'to'".to_string()),
            }));
        }
    }

    let inner_map: Map<String, Value> = map
        .iter()
        .filter(|(k, _)| *k != "$during")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    let inner_query = if inner_map.is_empty() {
        QueryAst::All
    } else {
        parse_root_scope(&Value::Object(inner_map), ctx)?
    };

    Ok(QueryAst::During {
        from,
        to,
        query: Box::new(inner_query),
    })
}

/// Parse `$changed: { from, to, components? }` operator.
fn parse_changed(changed_value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    let changed_ctx = ctx.push("$changed");

    let changed_obj = changed_value.as_object().ok_or_else(|| {
        changed_ctx.error(ParseErrorKind::ExpectedObject {
            found: json_type_name(changed_value).to_string(),
        })
    })?;

    let from_value = changed_obj.get("from").ok_or_else(|| {
        changed_ctx.error(ParseErrorKind::MissingField {
            field: "from".to_string(),
            hint: Some("$changed requires 'from' and 'to' timestamps".to_string()),
        })
    })?;

    let to_value = changed_obj.get("to").ok_or_else(|| {
        changed_ctx.error(ParseErrorKind::MissingField {
            field: "to".to_string(),
            hint: Some("$changed requires 'from' and 'to' timestamps".to_string()),
        })
    })?;

    let from = parse_timestamp(from_value, &changed_ctx.push("from"))?;
    let to = parse_timestamp(to_value, &changed_ctx.push("to"))?;

    if from >= to {
        return Err(changed_ctx.error(ParseErrorKind::InvalidTimeRange {
            from: from.to_rfc3339(),
            to: to.to_rfc3339(),
            hint: Some("'from' must be before 'to'".to_string()),
        }));
    }

    let components = if let Some(comp_value) = changed_obj.get("components") {
        Some(parse_component_list(
            comp_value,
            &changed_ctx.push("components"),
        )?)
    } else {
        None
    };

    // Check for unexpected keys
    for key in changed_obj.keys() {
        if key != "from" && key != "to" && key != "components" {
            return Err(changed_ctx.push(key).error(ParseErrorKind::UnexpectedKey {
                key: key.clone(),
                hint: Some("$changed only accepts 'from', 'to', and 'components'".to_string()),
            }));
        }
    }

    Ok(QueryAst::Changed {
        from,
        to,
        components,
    })
}

/// Parse a list of component names.
fn parse_component_list(value: &Value, ctx: &ParseContext) -> Result<Vec<String>, ParseError> {
    let array = value.as_array().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedArray {
            found: json_type_name(value).to_string(),
        })
    })?;

    if array.is_empty() {
        return Err(ctx.error(ParseErrorKind::EmptyArray {
            operator: "components".to_string(),
        }));
    }

    array
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let item_ctx = ctx.push_index(i);
            v.as_str().map(String::from).ok_or_else(|| {
                item_ctx.error(ParseErrorKind::ExpectedString {
                    found: json_type_name(v).to_string(),
                })
            })
        })
        .collect()
}

/// Parse a timestamp from various formats.
///
/// Supported formats:
/// - ISO 8601 string with timezone
/// - Unix timestamp in milliseconds (number)
/// - Date-only string (YYYY-MM-DD)
pub fn parse_timestamp(value: &Value, ctx: &ParseContext) -> Result<DateTime<Utc>, ParseError> {
    match value {
        Value::String(s) => parse_string_timestamp(s, ctx),
        Value::Number(n) => parse_unix_timestamp(n, ctx),
        _ => Err(ctx.error(ParseErrorKind::ExpectedTimestamp {
            found: json_type_name(value).to_string(),
            hint: Some("use ISO 8601 string or Unix timestamp in milliseconds".to_string()),
        })),
    }
}

/// Parse a string timestamp (ISO 8601 or date-only).
fn parse_string_timestamp(s: &str, ctx: &ParseContext) -> Result<DateTime<Utc>, ParseError> {
    // Try RFC 3339 first (ISO 8601 with timezone)
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok(dt.with_timezone(&Utc));
    }

    // Try parsing as DateTime<Utc> directly
    if let Ok(dt) = s.parse::<DateTime<Utc>>() {
        return Ok(dt);
    }

    // Try date-only format (YYYY-MM-DD)
    if let Ok(date) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        if let Some(datetime) = date.and_hms_opt(0, 0, 0) {
            return Ok(Utc.from_utc_datetime(&datetime));
        }
    }

    Err(ctx.error(ParseErrorKind::InvalidTimestamp {
        value: s.to_string(),
        hint: Some("expected ISO 8601 format like '2024-01-15T12:00:00Z' or date '2024-01-15'".to_string()),
    }))
}

/// Parse a Unix timestamp in milliseconds.
fn parse_unix_timestamp(
    n: &serde_json::Number,
    ctx: &ParseContext,
) -> Result<DateTime<Utc>, ParseError> {
    let millis = n.as_i64().ok_or_else(|| {
        ctx.error(ParseErrorKind::InvalidTimestamp {
            value: n.to_string(),
            hint: Some("Unix timestamp must be an integer (milliseconds)".to_string()),
        })
    })?;

    if millis < 0 {
        return Err(ctx.error(ParseErrorKind::InvalidTimestamp {
            value: millis.to_string(),
            hint: Some("timestamp cannot be negative".to_string()),
        }));
    }

    let secs = millis / 1000;
    let nsecs = ((millis % 1000) * 1_000_000) as u32;

    Utc.timestamp_opt(secs, nsecs).single().ok_or_else(|| {
        ctx.error(ParseErrorKind::InvalidTimestamp {
            value: millis.to_string(),
            hint: Some("timestamp out of valid range".to_string()),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    // =========================================================================
    // has_temporal_operator tests
    // =========================================================================

    #[test]
    fn test_has_temporal_operator_as_of() {
        let value = json!({"$asOf": "2024-01-15T12:00:00Z"});
        let map = value.as_object().unwrap();
        assert!(has_temporal_operator(map));
    }

    #[test]
    fn test_has_temporal_operator_during() {
        let value = json!({"$during": {"from": "2024-01-01", "to": "2024-01-31"}});
        let map = value.as_object().unwrap();
        assert!(has_temporal_operator(map));
    }

    #[test]
    fn test_has_temporal_operator_changed() {
        let value = json!({"$changed": {"from": "2024-01-01", "to": "2024-01-31"}});
        let map = value.as_object().unwrap();
        assert!(has_temporal_operator(map));
    }

    #[test]
    fn test_has_temporal_operator_none() {
        let value = json!({"Position": {}});
        let map = value.as_object().unwrap();
        assert!(!has_temporal_operator(map));
    }

    // =========================================================================
    // $asOf tests
    // =========================================================================

    #[test]
    fn test_parse_as_of_iso8601() {
        let ctx = ParseContext::new();
        let value = json!({"$asOf": "2024-01-15T12:00:00Z"});
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx).unwrap();

        match result {
            QueryAst::AsOf { timestamp, query } => {
                assert_eq!(timestamp, Utc.with_ymd_and_hms(2024, 1, 15, 12, 0, 0).unwrap());
                assert_eq!(*query, QueryAst::All);
            }
            _ => panic!("Expected AsOf variant"),
        }
    }

    #[test]
    fn test_parse_as_of_iso8601_with_offset() {
        let ctx = ParseContext::new();
        let value = json!({"$asOf": "2024-01-15T12:00:00+00:00"});
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx).unwrap();

        match result {
            QueryAst::AsOf { timestamp, .. } => {
                assert_eq!(timestamp, Utc.with_ymd_and_hms(2024, 1, 15, 12, 0, 0).unwrap());
            }
            _ => panic!("Expected AsOf variant"),
        }
    }

    #[test]
    fn test_parse_as_of_unix_millis() {
        let ctx = ParseContext::new();
        // 2024-01-15T12:00:00Z in milliseconds
        let millis = 1705320000000i64;
        let value = json!({"$asOf": millis});
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx).unwrap();

        match result {
            QueryAst::AsOf { timestamp, .. } => {
                assert_eq!(timestamp, Utc.with_ymd_and_hms(2024, 1, 15, 12, 0, 0).unwrap());
            }
            _ => panic!("Expected AsOf variant"),
        }
    }

    #[test]
    fn test_parse_as_of_date_only() {
        let ctx = ParseContext::new();
        let value = json!({"$asOf": "2024-01-15"});
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx).unwrap();

        match result {
            QueryAst::AsOf { timestamp, .. } => {
                assert_eq!(timestamp, Utc.with_ymd_and_hms(2024, 1, 15, 0, 0, 0).unwrap());
            }
            _ => panic!("Expected AsOf variant"),
        }
    }

    #[test]
    fn test_parse_as_of_with_inner_query() {
        let ctx = ParseContext::new();
        let value = json!({
            "$asOf": "2024-01-15T12:00:00Z",
            "Position": {}
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx).unwrap();

        match result {
            QueryAst::AsOf { query, .. } => {
                assert!(matches!(*query, QueryAst::Component { .. }));
            }
            _ => panic!("Expected AsOf variant"),
        }
    }

    #[test]
    fn test_parse_as_of_invalid_timestamp() {
        let ctx = ParseContext::new();
        let value = json!({"$asOf": "not-a-timestamp"});
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_TIMESTAMP");
    }

    #[test]
    fn test_parse_as_of_negative_unix() {
        let ctx = ParseContext::new();
        let value = json!({"$asOf": -1000});
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_TIMESTAMP");
        assert!(err.hint().unwrap().contains("negative"));
    }

    #[test]
    fn test_parse_as_of_wrong_type() {
        let ctx = ParseContext::new();
        let value = json!({"$asOf": true});
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EXPECTED_TIMESTAMP");
    }

    // =========================================================================
    // $during tests
    // =========================================================================

    #[test]
    fn test_parse_during_iso8601() {
        let ctx = ParseContext::new();
        let value = json!({
            "$during": {
                "from": "2024-01-01T00:00:00Z",
                "to": "2024-01-31T23:59:59Z"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx).unwrap();

        match result {
            QueryAst::During { from, to, query } => {
                assert_eq!(from, Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap());
                assert_eq!(to, Utc.with_ymd_and_hms(2024, 1, 31, 23, 59, 59).unwrap());
                assert_eq!(*query, QueryAst::All);
            }
            _ => panic!("Expected During variant"),
        }
    }

    #[test]
    fn test_parse_during_date_only() {
        let ctx = ParseContext::new();
        let value = json!({
            "$during": {
                "from": "2024-01-01",
                "to": "2024-01-31"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx).unwrap();

        match result {
            QueryAst::During { from, to, .. } => {
                assert_eq!(from, Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap());
                assert_eq!(to, Utc.with_ymd_and_hms(2024, 1, 31, 0, 0, 0).unwrap());
            }
            _ => panic!("Expected During variant"),
        }
    }

    #[test]
    fn test_parse_during_unix_millis() {
        let ctx = ParseContext::new();
        let from_millis = 1704067200000i64; // 2024-01-01T00:00:00Z
        let to_millis = 1706745599000i64;   // 2024-01-31T23:59:59Z
        let value = json!({
            "$during": {
                "from": from_millis,
                "to": to_millis
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx).unwrap();

        match result {
            QueryAst::During { from, to, .. } => {
                assert_eq!(from, Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap());
                assert_eq!(to, Utc.with_ymd_and_hms(2024, 1, 31, 23, 59, 59).unwrap());
            }
            _ => panic!("Expected During variant"),
        }
    }

    #[test]
    fn test_parse_during_with_inner_query() {
        let ctx = ParseContext::new();
        let value = json!({
            "$during": {
                "from": "2024-01-01T00:00:00Z",
                "to": "2024-01-31T23:59:59Z"
            },
            "Position": {},
            "Velocity": {}
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx).unwrap();

        match result {
            QueryAst::During { query, .. } => {
                // Multiple keys result in implicit AND
                assert!(matches!(*query, QueryAst::And(_)));
            }
            _ => panic!("Expected During variant"),
        }
    }

    #[test]
    fn test_parse_during_missing_from() {
        let ctx = ParseContext::new();
        let value = json!({
            "$during": {
                "to": "2024-01-31T00:00:00Z"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "MISSING_FIELD");
        assert!(err.to_string().contains("from"));
    }

    #[test]
    fn test_parse_during_missing_to() {
        let ctx = ParseContext::new();
        let value = json!({
            "$during": {
                "from": "2024-01-01T00:00:00Z"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "MISSING_FIELD");
        assert!(err.to_string().contains("to"));
    }

    #[test]
    fn test_parse_during_invalid_range() {
        let ctx = ParseContext::new();
        let value = json!({
            "$during": {
                "from": "2024-01-31T00:00:00Z",
                "to": "2024-01-01T00:00:00Z"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_TIME_RANGE");
    }

    #[test]
    fn test_parse_during_equal_range() {
        let ctx = ParseContext::new();
        let value = json!({
            "$during": {
                "from": "2024-01-15T00:00:00Z",
                "to": "2024-01-15T00:00:00Z"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_TIME_RANGE");
    }

    #[test]
    fn test_parse_during_not_object() {
        let ctx = ParseContext::new();
        let value = json!({"$during": "not an object"});
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EXPECTED_OBJECT");
    }

    #[test]
    fn test_parse_during_unexpected_key() {
        let ctx = ParseContext::new();
        let value = json!({
            "$during": {
                "from": "2024-01-01T00:00:00Z",
                "to": "2024-01-31T00:00:00Z",
                "extra": "not allowed"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "UNEXPECTED_KEY");
    }

    // =========================================================================
    // $changed tests
    // =========================================================================

    #[test]
    fn test_parse_changed_basic() {
        let ctx = ParseContext::new();
        let value = json!({
            "$changed": {
                "from": "2024-01-01T00:00:00Z",
                "to": "2024-01-31T23:59:59Z"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx).unwrap();

        match result {
            QueryAst::Changed { from, to, components } => {
                assert_eq!(from, Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap());
                assert_eq!(to, Utc.with_ymd_and_hms(2024, 1, 31, 23, 59, 59).unwrap());
                assert!(components.is_none());
            }
            _ => panic!("Expected Changed variant"),
        }
    }

    #[test]
    fn test_parse_changed_with_components() {
        let ctx = ParseContext::new();
        let value = json!({
            "$changed": {
                "from": "2024-01-01T00:00:00Z",
                "to": "2024-01-31T23:59:59Z",
                "components": ["Position", "Velocity", "Health"]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx).unwrap();

        match result {
            QueryAst::Changed { components, .. } => {
                let comps = components.unwrap();
                assert_eq!(comps.len(), 3);
                assert_eq!(comps[0], "Position");
                assert_eq!(comps[1], "Velocity");
                assert_eq!(comps[2], "Health");
            }
            _ => panic!("Expected Changed variant"),
        }
    }

    #[test]
    fn test_parse_changed_missing_from() {
        let ctx = ParseContext::new();
        let value = json!({
            "$changed": {
                "to": "2024-01-31T00:00:00Z"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "MISSING_FIELD");
    }

    #[test]
    fn test_parse_changed_invalid_range() {
        let ctx = ParseContext::new();
        let value = json!({
            "$changed": {
                "from": "2024-12-31T00:00:00Z",
                "to": "2024-01-01T00:00:00Z"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_TIME_RANGE");
    }

    #[test]
    fn test_parse_changed_empty_components() {
        let ctx = ParseContext::new();
        let value = json!({
            "$changed": {
                "from": "2024-01-01T00:00:00Z",
                "to": "2024-01-31T00:00:00Z",
                "components": []
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EMPTY_ARRAY");
    }

    #[test]
    fn test_parse_changed_components_not_array() {
        let ctx = ParseContext::new();
        let value = json!({
            "$changed": {
                "from": "2024-01-01T00:00:00Z",
                "to": "2024-01-31T00:00:00Z",
                "components": "Position"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EXPECTED_ARRAY");
    }

    #[test]
    fn test_parse_changed_components_non_string_item() {
        let ctx = ParseContext::new();
        let value = json!({
            "$changed": {
                "from": "2024-01-01T00:00:00Z",
                "to": "2024-01-31T00:00:00Z",
                "components": ["Position", 42]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EXPECTED_STRING");
    }

    #[test]
    fn test_parse_changed_unexpected_key() {
        let ctx = ParseContext::new();
        let value = json!({
            "$changed": {
                "from": "2024-01-01T00:00:00Z",
                "to": "2024-01-31T00:00:00Z",
                "unexpected": "value"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "UNEXPECTED_KEY");
    }

    #[test]
    fn test_parse_changed_not_object() {
        let ctx = ParseContext::new();
        let value = json!({"$changed": true});
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "EXPECTED_OBJECT");
    }

    // =========================================================================
    // Timestamp parsing tests
    // =========================================================================

    #[test]
    fn test_parse_timestamp_iso8601_z() {
        let ctx = ParseContext::new();
        let value = json!("2024-06-15T14:30:00Z");
        let result = parse_timestamp(&value, &ctx).unwrap();
        assert_eq!(result, Utc.with_ymd_and_hms(2024, 6, 15, 14, 30, 0).unwrap());
    }

    #[test]
    fn test_parse_timestamp_iso8601_offset() {
        let ctx = ParseContext::new();
        let value = json!("2024-06-15T14:30:00+02:00");
        let result = parse_timestamp(&value, &ctx).unwrap();
        // +02:00 means UTC time is 2 hours earlier
        assert_eq!(result, Utc.with_ymd_and_hms(2024, 6, 15, 12, 30, 0).unwrap());
    }

    #[test]
    fn test_parse_timestamp_date_only() {
        let ctx = ParseContext::new();
        let value = json!("2024-06-15");
        let result = parse_timestamp(&value, &ctx).unwrap();
        assert_eq!(result, Utc.with_ymd_and_hms(2024, 6, 15, 0, 0, 0).unwrap());
    }

    #[test]
    fn test_parse_timestamp_unix_millis() {
        let ctx = ParseContext::new();
        // 2024-01-01T00:00:00Z
        let value = json!(1704067200000i64);
        let result = parse_timestamp(&value, &ctx).unwrap();
        assert_eq!(result, Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap());
    }

    #[test]
    fn test_parse_timestamp_unix_zero() {
        let ctx = ParseContext::new();
        let value = json!(0);
        let result = parse_timestamp(&value, &ctx).unwrap();
        assert_eq!(result, Utc.with_ymd_and_hms(1970, 1, 1, 0, 0, 0).unwrap());
    }

    #[test]
    fn test_parse_timestamp_invalid_string() {
        let ctx = ParseContext::new();
        let value = json!("not-a-date");
        let result = parse_timestamp(&value, &ctx);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "INVALID_TIMESTAMP");
    }

    #[test]
    fn test_parse_timestamp_negative_unix() {
        let ctx = ParseContext::new();
        let value = json!(-1000);
        let result = parse_timestamp(&value, &ctx);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_TIMESTAMP");
        assert!(err.hint().unwrap().contains("negative"));
    }

    // =========================================================================
    // is_temporal_operator tests
    // =========================================================================

    #[test]
    fn test_is_temporal_operator() {
        assert!(is_temporal_operator("$asOf"));
        assert!(is_temporal_operator("$during"));
        assert!(is_temporal_operator("$changed"));

        assert!(!is_temporal_operator("$and"));
        assert!(!is_temporal_operator("$or"));
        assert!(!is_temporal_operator("Position"));
    }

    // =========================================================================
    // No temporal operator tests
    // =========================================================================

    #[test]
    fn test_no_temporal_operator_error() {
        let ctx = ParseContext::new();
        let value = json!({"Position": {}});
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "NO_TEMPORAL_OPERATOR");
    }

    // =========================================================================
    // Error location tests
    // =========================================================================

    #[test]
    fn test_error_location_in_during_from() {
        let ctx = ParseContext::new();
        let value = json!({
            "$during": {
                "from": "invalid",
                "to": "2024-01-31T00:00:00Z"
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        let err = result.unwrap_err();
        let path = err.path().unwrap();
        assert!(path.contains("$during"));
        assert!(path.contains("from"));
    }

    #[test]
    fn test_error_location_in_changed_components() {
        let ctx = ParseContext::new();
        let value = json!({
            "$changed": {
                "from": "2024-01-01T00:00:00Z",
                "to": "2024-01-31T00:00:00Z",
                "components": ["Position", 123]
            }
        });
        let map = value.as_object().unwrap();
        let result = parse_temporal_operators(map, &ctx);

        let err = result.unwrap_err();
        let path = err.path().unwrap();
        assert!(path.contains("components"));
        assert!(path.contains("[1]"));
    }
}
