# TICKET-08-004: Root Scope Parser

## Metadata
- **Sprint:** 08
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-08-002, TICKET-08-010
- **Blocks:** TICKET-08-009

## Description
Implement the root scope parser that handles top-level query operators in Nebula.Queries JSON. The root scope includes logical operators (`$and`, `$or`, `$not`), relationship operators (`$child`, `$parent`), identity operators (`$id`, `$ownedBy`, `$createdBy`, `$mine`), and the structural parsing that delegates to component-level parsers for non-operator keys.

## Acceptance Criteria
- [ ] Parse `$and` arrays into `QueryAst::And`
- [ ] Parse `$or` arrays into `QueryAst::Or`
- [ ] Parse `$not` objects into `QueryAst::Not`
- [ ] Parse `$child` objects into `QueryAst::HasChild`
- [ ] Parse `$parent` objects into `QueryAst::HasParent`
- [ ] Parse `$id` (single UUID or array) into `QueryAst::Id`
- [ ] Parse `$ownedBy` UUID into `QueryAst::OwnedBy`
- [ ] Parse `$createdBy` UUID into `QueryAst::CreatedBy`
- [ ] Parse `$mine` boolean into `QueryAst::Mine`
- [ ] Delegate non-operator keys to component parser
- [ ] Proper error messages with JSON path context
- [ ] Handle nested operator combinations

## Technical Details

### Data Structures
```rust
// ecsdb-query/src/parser/root.rs

use serde_json::{Map, Value};
use uuid::Uuid;
use crate::ast::{QueryAst, ComponentPredicate};
use crate::error::{ParseError, ParseErrorKind, Location};
use super::component::parse_component_scope;

/// Parser context for tracking location in JSON structure
#[derive(Debug, Clone)]
pub struct ParseContext {
    /// JSON path segments for error reporting
    path: Vec<String>,
}

impl ParseContext {
    pub fn new() -> Self {
        Self { path: Vec::new() }
    }

    pub fn push(&self, segment: impl Into<String>) -> Self {
        let mut new_path = self.path.clone();
        new_path.push(segment.into());
        Self { path: new_path }
    }

    pub fn push_index(&self, index: usize) -> Self {
        self.push(format!("[{}]", index))
    }

    pub fn location(&self) -> Location {
        Location::JsonPath(self.path.join("."))
    }

    pub fn error(&self, kind: ParseErrorKind) -> ParseError {
        ParseError::new(kind, self.location())
    }
}

impl Default for ParseContext {
    fn default() -> Self {
        Self::new()
    }
}

/// Parse a JSON object at the root scope level
pub fn parse_root_scope(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    match value {
        Value::Object(map) => parse_root_object(map, ctx),
        Value::Array(_) => Err(ctx.error(ParseErrorKind::ExpectedObject {
            found: "array".to_string(),
        })),
        Value::Null => Ok(QueryAst::All),
        _ => Err(ctx.error(ParseErrorKind::ExpectedObject {
            found: value_type_name(value).to_string(),
        })),
    }
}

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
                hint: Some("temporal and aggregate operators are parsed separately".to_string()),
            }))
        }
        _ if key.starts_with('$') => {
            Err(ctx.error(ParseErrorKind::UnknownOperator {
                operator: key.to_string(),
            }))
        }
        _ => parse_component_scope(key, value, ctx),
    }
}

/// Parse $and: [...]
fn parse_and(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    let array = value.as_array().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedArray {
            found: value_type_name(value).to_string(),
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

/// Parse $or: [...]
fn parse_or(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    let array = value.as_array().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedArray {
            found: value_type_name(value).to_string(),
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

/// Parse $not: {...}
fn parse_not(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    let inner = parse_root_scope(value, ctx)?;
    Ok(QueryAst::Not(Box::new(inner)))
}

/// Parse $child: {...} or $child: { "$type": "...", ...query }
fn parse_child(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    match value {
        Value::Object(map) => {
            let (relationship_type, query_map) = extract_type_filter(map)?;
            let query_value = if query_map.is_empty() {
                Value::Object(Map::new())
            } else {
                Value::Object(query_map)
            };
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
        _ => Err(ctx.error(ParseErrorKind::ExpectedObject {
            found: value_type_name(value).to_string(),
        })),
    }
}

/// Parse $parent: {...}
fn parse_parent(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    match value {
        Value::Object(map) => {
            let (relationship_type, query_map) = extract_type_filter(map)?;
            let query_value = if query_map.is_empty() {
                Value::Object(Map::new())
            } else {
                Value::Object(query_map)
            };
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
        _ => Err(ctx.error(ParseErrorKind::ExpectedObject {
            found: value_type_name(value).to_string(),
        })),
    }
}

/// Extract $type filter from relationship query
fn extract_type_filter(map: &Map<String, Value>) -> Result<(Option<String>, Map<String, Value>), ParseError> {
    let relationship_type = map
        .get("$type")
        .and_then(|v| v.as_str())
        .map(String::from);

    let query_map: Map<String, Value> = map
        .iter()
        .filter(|(k, _)| *k != "$type")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    Ok((relationship_type, query_map))
}

/// Parse $id: "uuid" or $id: ["uuid1", "uuid2"]
fn parse_id(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    match value {
        Value::String(s) => {
            let uuid = parse_uuid(s, ctx)?;
            Ok(QueryAst::Id(vec![uuid]))
        }
        Value::Array(arr) => {
            let uuids: Result<Vec<Uuid>, ParseError> = arr
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let s = v.as_str().ok_or_else(|| {
                        ctx.push_index(i).error(ParseErrorKind::ExpectedString {
                            found: value_type_name(v).to_string(),
                        })
                    })?;
                    parse_uuid(s, &ctx.push_index(i))
                })
                .collect();
            Ok(QueryAst::Id(uuids?))
        }
        _ => Err(ctx.error(ParseErrorKind::ExpectedStringOrArray {
            found: value_type_name(value).to_string(),
        })),
    }
}

/// Parse $ownedBy: "uuid"
fn parse_owned_by(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    let s = value.as_str().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedString {
            found: value_type_name(value).to_string(),
        })
    })?;
    let uuid = parse_uuid(s, ctx)?;
    Ok(QueryAst::OwnedBy(uuid))
}

/// Parse $createdBy: "uuid"
fn parse_created_by(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    let s = value.as_str().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedString {
            found: value_type_name(value).to_string(),
        })
    })?;
    let uuid = parse_uuid(s, ctx)?;
    Ok(QueryAst::CreatedBy(uuid))
}

/// Parse $mine: true
fn parse_mine(value: &Value, ctx: &ParseContext) -> Result<QueryAst, ParseError> {
    match value {
        Value::Bool(true) => Ok(QueryAst::Mine),
        Value::Bool(false) => Err(ctx.error(ParseErrorKind::InvalidValue {
            expected: "true".to_string(),
            found: "false".to_string(),
            hint: Some("$mine only accepts true; omit it to not filter by owner".to_string()),
        })),
        _ => Err(ctx.error(ParseErrorKind::ExpectedBoolean {
            found: value_type_name(value).to_string(),
        })),
    }
}

/// Parse a UUID string
fn parse_uuid(s: &str, ctx: &ParseContext) -> Result<Uuid, ParseError> {
    Uuid::parse_str(s).map_err(|_| {
        ctx.error(ParseErrorKind::InvalidUuid {
            value: s.to_string(),
        })
    })
}

/// Get the type name of a JSON value for error messages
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
// ecsdb-query/src/parser/mod.rs

mod root;
mod component;
mod property;
mod temporal;
mod aggregate;

pub use root::{parse_root_scope, ParseContext};

use serde_json::Value;
use crate::ast::QueryAst;
use crate::error::ParseError;

/// Parse a JSON string into a QueryAst
pub fn parse(json: &str) -> Result<QueryAst, ParseError> {
    let value: Value = serde_json::from_str(json)
        .map_err(|e| ParseError::json_syntax(e))?;

    let ctx = ParseContext::new();
    parse_root_scope(&value, &ctx)
}

/// Parse a serde_json::Value into a QueryAst
pub fn parse_value(value: &Value) -> Result<QueryAst, ParseError> {
    let ctx = ParseContext::new();
    parse_root_scope(value, &ctx)
}
```

### Implementation Notes
- Multiple keys at the root level are implicitly ANDed together
- Empty object `{}` matches all entities (returns `QueryAst::All`)
- Keys starting with `$` but not recognized should error
- Non-operator keys are treated as component names
- `$child` and `$parent` support optional `$type` for relationship type filtering
- UUIDs must be valid RFC4122 format

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/parser/mod.rs` | Create | Parser module entry point |
| `ecsdb-query/src/parser/root.rs` | Create | Root scope parsing logic |

## Testing Requirements
- [ ] Unit tests for each root operator
- [ ] Tests for implicit AND with multiple keys
- [ ] Tests for nested $and/$or/$not combinations
- [ ] Tests for $id with single and multiple UUIDs
- [ ] Tests for $child/$parent with $type filter
- [ ] Error case tests (invalid types, unknown operators)
- [ ] JSON path error location tests

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types
- [ ] Code reviewed
