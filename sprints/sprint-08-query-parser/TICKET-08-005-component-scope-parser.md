# TICKET-08-005: Component Scope Parser

## Metadata
- **Sprint:** 08
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-08-002, TICKET-08-003, TICKET-08-010
- **Blocks:** TICKET-08-009

## Description
Implement the component scope parser that handles component-level queries in Nebula.Queries. When a non-operator key is encountered at the root level, it is interpreted as a component name. The value can be a boolean (component existence check), an object with property predicates, or special operators like `$match` and `$filter`. This parser bridges root-level parsing to property-level parsing.

## Acceptance Criteria
- [ ] Parse `"ComponentName": true` as component existence check
- [ ] Parse `"ComponentName": { "prop": value }` with property predicates
- [ ] Parse `"ComponentName": { "$match": {...} }` for complex matching
- [ ] Parse `"ComponentName": { "$filter": {...} }` for filtering
- [ ] Support nested property paths (`"nested.field": value`)
- [ ] Handle `$and` and `$or` within component scope
- [ ] Proper error messages for invalid component syntax
- [ ] Delegate property values to property scope parser

## Technical Details

### Data Structures
```rust
// ecsdb-query/src/parser/component.rs

use serde_json::{Map, Value};
use crate::ast::{QueryAst, ComponentPredicate, PropertyPath, PropertyPredicate};
use crate::error::{ParseError, ParseErrorKind};
use super::root::ParseContext;
use super::property::parse_property_predicate;

/// Parse a component scope entry (component name and its filter)
pub fn parse_component_scope(
    name: &str,
    value: &Value,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    validate_component_name(name, ctx)?;

    match value {
        Value::Bool(true) => {
            Ok(QueryAst::Component {
                name: name.to_string(),
                predicates: Vec::new(),
            })
        }
        Value::Bool(false) => {
            Ok(QueryAst::Not(Box::new(QueryAst::Component {
                name: name.to_string(),
                predicates: Vec::new(),
            })))
        }
        Value::Object(map) => parse_component_object(name, map, ctx),
        Value::Null => {
            Err(ctx.error(ParseErrorKind::InvalidValue {
                expected: "boolean or object".to_string(),
                found: "null".to_string(),
                hint: Some("use true for existence check or an object for property filters".to_string()),
            }))
        }
        _ => Err(ctx.error(ParseErrorKind::ExpectedBoolOrObject {
            found: value_type_name(value).to_string(),
        })),
    }
}

/// Validate component name format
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

    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(ctx.error(ParseErrorKind::InvalidComponentName {
            name: name.to_string(),
            hint: Some("component names may only contain letters, numbers, and underscores".to_string()),
        }));
    }

    Ok(())
}

/// Parse the object value of a component filter
fn parse_component_object(
    component_name: &str,
    map: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    if map.is_empty() {
        return Ok(QueryAst::Component {
            name: component_name.to_string(),
            predicates: Vec::new(),
        });
    }

    if let Some(match_value) = map.get("$match") {
        if map.len() > 1 {
            return Err(ctx.error(ParseErrorKind::ExclusiveOperator {
                operator: "$match".to_string(),
                hint: Some("$match cannot be combined with other keys in the same object".to_string()),
            }));
        }
        return parse_match_operator(component_name, match_value, ctx);
    }

    if let Some(filter_value) = map.get("$filter") {
        if map.len() > 1 {
            return Err(ctx.error(ParseErrorKind::ExclusiveOperator {
                operator: "$filter".to_string(),
                hint: Some("$filter cannot be combined with other keys in the same object".to_string()),
            }));
        }
        return parse_filter_operator(component_name, filter_value, ctx);
    }

    if let Some(and_value) = map.get("$and") {
        return parse_component_and(component_name, and_value, map, ctx);
    }

    if let Some(or_value) = map.get("$or") {
        return parse_component_or(component_name, or_value, map, ctx);
    }

    let predicates = parse_property_map(map, ctx)?;
    Ok(QueryAst::Component {
        name: component_name.to_string(),
        predicates,
    })
}

/// Parse $match operator for component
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
            found: value_type_name(value).to_string(),
        })),
    }
}

/// Parse $filter operator for component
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
            let all_predicates: Result<Vec<Vec<ComponentPredicate>>, ParseError> = arr
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let item_ctx = filter_ctx.push_index(i);
                    match v {
                        Value::Object(m) => parse_property_map(m, &item_ctx),
                        _ => Err(item_ctx.error(ParseErrorKind::ExpectedObject {
                            found: value_type_name(v).to_string(),
                        })),
                    }
                })
                .collect();

            let predicates: Vec<ComponentPredicate> = all_predicates?.into_iter().flatten().collect();
            Ok(QueryAst::Component {
                name: component_name.to_string(),
                predicates,
            })
        }
        _ => Err(filter_ctx.error(ParseErrorKind::ExpectedObjectOrArray {
            found: value_type_name(value).to_string(),
        })),
    }
}

/// Parse $and within component scope
fn parse_component_and(
    component_name: &str,
    and_value: &Value,
    map: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    let and_ctx = ctx.push("$and");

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
            found: value_type_name(and_value).to_string(),
        })
    })?;

    let and_predicates: Result<Vec<Vec<ComponentPredicate>>, ParseError> = and_array
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let item_ctx = and_ctx.push_index(i);
            match v {
                Value::Object(m) => parse_property_map(m, &item_ctx),
                _ => Err(item_ctx.error(ParseErrorKind::ExpectedObject {
                    found: value_type_name(v).to_string(),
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

/// Parse $or within component scope
fn parse_component_or(
    component_name: &str,
    or_value: &Value,
    _map: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    let or_ctx = ctx.push("$or");

    let or_array = or_value.as_array().ok_or_else(|| {
        or_ctx.error(ParseErrorKind::ExpectedArray {
            found: value_type_name(or_value).to_string(),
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
                    found: value_type_name(v).to_string(),
                })),
            }
        })
        .collect();

    Ok(QueryAst::Or(branches?))
}

/// Parse a map of property keys to predicates
fn parse_property_map(
    map: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<Vec<ComponentPredicate>, ParseError> {
    let mut predicates = Vec::new();

    for (key, value) in map {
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
/// Result of component scope parsing
#[derive(Debug, Clone)]
pub struct ComponentFilter {
    pub name: String,
    pub predicates: Vec<ComponentPredicate>,
}

impl ComponentFilter {
    pub fn existence_only(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            predicates: Vec::new(),
        }
    }

    pub fn with_predicates(name: impl Into<String>, predicates: Vec<ComponentPredicate>) -> Self {
        Self {
            name: name.into(),
            predicates,
        }
    }

    pub fn is_existence_only(&self) -> bool {
        self.predicates.is_empty()
    }
}
```

### Implementation Notes
- Component names must follow naming conventions (PascalCase, alphanumeric + underscore)
- `ComponentName: true` checks only for component existence
- `ComponentName: false` negates the existence check
- Empty object `{}` is equivalent to `true` (existence check)
- `$match` and `$filter` are functionally similar but semantically distinct
- Property paths support dot notation for nested access
- `$and` within component scope ANDs property predicates
- `$or` within component scope creates branching component queries

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/parser/component.rs` | Create | Component scope parsing logic |
| `ecsdb-query/src/parser/mod.rs` | Modify | Export component parser |

## Testing Requirements
- [ ] Unit tests for component existence checks
- [ ] Tests for property predicate parsing
- [ ] Tests for nested property paths
- [ ] Tests for $match and $filter operators
- [ ] Tests for $and/$or within component scope
- [ ] Tests for component name validation
- [ ] Error case tests for invalid syntax

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types
- [ ] Code reviewed
