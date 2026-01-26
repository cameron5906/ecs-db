# TICKET-08-007: Temporal Operators Parser

## Metadata
- **Sprint:** 08
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-08-002, TICKET-08-004, TICKET-08-010
- **Blocks:** TICKET-08-009

## Description
Implement the temporal operators parser for Nebula.Queries. Temporal operators allow queries against historical state: `$asOf` for point-in-time queries, `$during` for range queries over time, and `$changed` for detecting changes within a time period. These operators wrap other queries to execute them in a temporal context.

## Acceptance Criteria
- [ ] Parse `$asOf` with ISO 8601 timestamp
- [ ] Parse `$asOf` with Unix timestamp (milliseconds)
- [ ] Parse `$during` with `from` and `to` timestamps
- [ ] Parse `$changed` with time range and optional component filter
- [ ] Validate timestamp formats and ranges
- [ ] Support temporal operators wrapping other queries
- [ ] Proper error messages for invalid temporal syntax

## Technical Details

### Data Structures
```rust
// ecsdb-query/src/parser/temporal.rs

use chrono::{DateTime, Utc, TimeZone};
use serde_json::{Map, Value};
use crate::ast::QueryAst;
use crate::error::{ParseError, ParseErrorKind};
use super::root::{ParseContext, parse_root_scope};

/// Check if a JSON object contains temporal operators
pub fn has_temporal_operator(map: &Map<String, Value>) -> bool {
    map.contains_key("$asOf") || map.contains_key("$during") || map.contains_key("$changed")
}

/// Parse temporal operators from a root object, wrapping the remaining query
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

/// Parse $asOf: timestamp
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

/// Parse $during: { from, to }
fn parse_during(
    during_value: &Value,
    map: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    let during_ctx = ctx.push("$during");

    let during_obj = during_value.as_object().ok_or_else(|| {
        during_ctx.error(ParseErrorKind::ExpectedObject {
            found: value_type_name(during_value).to_string(),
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

/// Parse $changed: { from, to, components? }
fn parse_changed(
    changed_value: &Value,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    let changed_ctx = ctx.push("$changed");

    let changed_obj = changed_value.as_object().ok_or_else(|| {
        changed_ctx.error(ParseErrorKind::ExpectedObject {
            found: value_type_name(changed_value).to_string(),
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
        Some(parse_component_list(comp_value, &changed_ctx.push("components"))?)
    } else {
        None
    };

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

/// Parse a component name list
fn parse_component_list(
    value: &Value,
    ctx: &ParseContext,
) -> Result<Vec<String>, ParseError> {
    let array = value.as_array().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedArray {
            found: value_type_name(value).to_string(),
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
            v.as_str()
                .map(String::from)
                .ok_or_else(|| {
                    item_ctx.error(ParseErrorKind::ExpectedString {
                        found: value_type_name(v).to_string(),
                    })
                })
        })
        .collect()
}

/// Parse a timestamp from various formats
fn parse_timestamp(value: &Value, ctx: &ParseContext) -> Result<DateTime<Utc>, ParseError> {
    match value {
        Value::String(s) => parse_iso_timestamp(s, ctx),
        Value::Number(n) => parse_unix_timestamp(n, ctx),
        _ => Err(ctx.error(ParseErrorKind::ExpectedTimestamp {
            found: value_type_name(value).to_string(),
            hint: Some("use ISO 8601 string or Unix timestamp in milliseconds".to_string()),
        })),
    }
}

/// Parse ISO 8601 timestamp string
fn parse_iso_timestamp(s: &str, ctx: &ParseContext) -> Result<DateTime<Utc>, ParseError> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .or_else(|_| {
            s.parse::<DateTime<Utc>>()
        })
        .or_else(|_| {
            if let Ok(date) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
                Ok(Utc.from_utc_datetime(&date.and_hms_opt(0, 0, 0).unwrap()))
            } else {
                Err(())
            }
        })
        .map_err(|_| {
            ctx.error(ParseErrorKind::InvalidTimestamp {
                value: s.to_string(),
                hint: Some("expected ISO 8601 format like '2024-01-15T12:00:00Z'".to_string()),
            })
        })
}

/// Parse Unix timestamp (milliseconds since epoch)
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

    Utc.timestamp_opt(secs, nsecs)
        .single()
        .ok_or_else(|| {
            ctx.error(ParseErrorKind::InvalidTimestamp {
                value: millis.to_string(),
                hint: Some("timestamp out of valid range".to_string()),
            })
        })
}

fn value_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}
```

### Interfaces/Traits
```rust
/// Time range for temporal queries
#[derive(Debug, Clone, PartialEq)]
pub struct TimeRange {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
}

impl TimeRange {
    pub fn new(from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Self, &'static str> {
        if from >= to {
            return Err("'from' must be before 'to'");
        }
        Ok(Self { from, to })
    }

    pub fn duration(&self) -> chrono::Duration {
        self.to - self.from
    }

    pub fn contains(&self, timestamp: DateTime<Utc>) -> bool {
        timestamp >= self.from && timestamp < self.to
    }
}

/// Supported timestamp formats for parsing
pub enum TimestampFormat {
    Iso8601,
    UnixMillis,
    DateOnly,
}

impl TimestampFormat {
    pub fn detect(value: &Value) -> Option<Self> {
        match value {
            Value::Number(_) => Some(TimestampFormat::UnixMillis),
            Value::String(s) => {
                if s.contains('T') || s.contains('t') {
                    Some(TimestampFormat::Iso8601)
                } else if s.len() == 10 && s.chars().filter(|c| *c == '-').count() == 2 {
                    Some(TimestampFormat::DateOnly)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}
```

### Implementation Notes
- ISO 8601 timestamps must include timezone (Z or offset)
- Unix timestamps are in milliseconds for JavaScript compatibility
- Date-only strings (YYYY-MM-DD) are interpreted as midnight UTC
- `$asOf` and `$during` wrap other query conditions
- `$changed` is standalone and doesn't wrap other queries
- Time ranges are exclusive on the upper bound (`from <= t < to`)
- Negative timestamps are rejected (no queries before Unix epoch)

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/parser/temporal.rs` | Create | Temporal operator parsing logic |
| `ecsdb-query/src/parser/mod.rs` | Modify | Export temporal parser |

## Testing Requirements
- [ ] Unit tests for $asOf with ISO 8601 timestamps
- [ ] Unit tests for $asOf with Unix timestamps
- [ ] Unit tests for $during with time range
- [ ] Unit tests for $changed with components
- [ ] Tests for date-only format
- [ ] Tests for invalid time ranges (from >= to)
- [ ] Tests for invalid timestamp formats
- [ ] Tests for temporal operators wrapping other queries

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types
- [ ] Code reviewed
