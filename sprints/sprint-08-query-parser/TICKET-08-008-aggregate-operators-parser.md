# TICKET-08-008: Aggregate Operators Parser

## Metadata
- **Sprint:** 08
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-08-002, TICKET-08-004, TICKET-08-010
- **Blocks:** TICKET-08-009

## Description
Implement the aggregate operators parser for Nebula.Queries. The `$aggregate` operator enables aggregation queries with selections (aggregate functions and scalar expressions) and optional grouping. This parser handles the complex syntax for defining aggregations including functions like `$count`, `$sum`, `$avg`, `$min`, `$max`, and group-by expressions.

## Acceptance Criteria
- [ ] Parse `$aggregate` with `select` array
- [ ] Parse `$aggregate` with optional `groupBy` array
- [ ] Parse aggregate functions: `$count`, `$sum`, `$avg`, `$min`, `$max`
- [ ] Parse scalar selections (component property references)
- [ ] Parse aliased selections with `$as`
- [ ] Validate aggregate function arguments
- [ ] Support aggregation over filtered entity sets

## Technical Details

### Data Structures
```rust
// ecsdb-query/src/ast/aggregate.rs

use serde::{Deserialize, Serialize};
use super::query::PropertyPath;

/// Specification for an aggregate query
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AggregateSpec {
    /// Selection expressions (aggregates and scalars)
    pub selections: Vec<Selection>,
    /// Group by expressions
    pub group_by: Vec<GroupByExpr>,
}

impl AggregateSpec {
    pub fn new(selections: Vec<Selection>) -> Self {
        Self {
            selections,
            group_by: Vec::new(),
        }
    }

    pub fn with_group_by(mut self, group_by: Vec<GroupByExpr>) -> Self {
        self.group_by = group_by;
        self
    }
}

/// A selection in an aggregate query
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Selection {
    /// The expression to select
    pub expr: SelectionExpr,
    /// Optional alias for the result
    pub alias: Option<String>,
}

impl Selection {
    pub fn new(expr: SelectionExpr) -> Self {
        Self { expr, alias: None }
    }

    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.alias = Some(alias.into());
        self
    }
}

/// Expression types that can appear in selections
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SelectionExpr {
    /// Aggregate function application
    Aggregate(AggregateOp),
    /// Scalar property reference
    Property {
        /// Component name
        component: String,
        /// Property path within the component
        path: PropertyPath,
    },
    /// Literal value
    Literal(serde_json::Value),
}

/// Aggregate operations
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AggregateOp {
    /// Count entities (optionally distinct)
    Count {
        /// If Some, count distinct values of this property
        distinct: Option<PropertyRef>,
    },
    /// Sum of numeric property values
    Sum(PropertyRef),
    /// Average of numeric property values
    Avg(PropertyRef),
    /// Minimum value
    Min(PropertyRef),
    /// Maximum value
    Max(PropertyRef),
    /// Collect values into array
    Collect {
        property: PropertyRef,
        distinct: bool,
    },
}

/// Reference to a property for aggregate functions
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PropertyRef {
    /// Component name
    pub component: String,
    /// Property path
    pub path: PropertyPath,
}

impl PropertyRef {
    pub fn new(component: impl Into<String>, path: PropertyPath) -> Self {
        Self {
            component: component.into(),
            path,
        }
    }

    pub fn from_dotted(spec: &str) -> Option<Self> {
        let parts: Vec<&str> = spec.splitn(2, '.').collect();
        if parts.len() == 2 {
            Some(Self {
                component: parts[0].to_string(),
                path: PropertyPath::from_dotted(parts[1]),
            })
        } else {
            None
        }
    }
}

/// Group by expression
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupByExpr {
    /// Property to group by
    pub property: PropertyRef,
    /// Optional alias for the group key
    pub alias: Option<String>,
}

impl GroupByExpr {
    pub fn new(property: PropertyRef) -> Self {
        Self {
            property,
            alias: None,
        }
    }

    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.alias = Some(alias.into());
        self
    }
}
```

```rust
// ecsdb-query/src/parser/aggregate.rs

use serde_json::{Map, Value};
use crate::ast::{QueryAst, PropertyPath};
use crate::ast::aggregate::{
    AggregateSpec, Selection, SelectionExpr, AggregateOp, PropertyRef, GroupByExpr,
};
use crate::error::{ParseError, ParseErrorKind};
use super::root::{ParseContext, parse_root_scope};

/// Check if a JSON object contains an aggregate operator
pub fn has_aggregate_operator(map: &Map<String, Value>) -> bool {
    map.contains_key("$aggregate")
}

/// Parse aggregate operator from a root object
pub fn parse_aggregate_operator(
    map: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<QueryAst, ParseError> {
    let agg_value = map.get("$aggregate").ok_or_else(|| {
        ctx.error(ParseErrorKind::NoAggregateOperator)
    })?;

    let agg_ctx = ctx.push("$aggregate");
    let spec = parse_aggregate_spec(agg_value, &agg_ctx)?;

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

/// Parse the aggregate specification object
fn parse_aggregate_spec(value: &Value, ctx: &ParseContext) -> Result<AggregateSpec, ParseError> {
    let obj = value.as_object().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedObject {
            found: value_type_name(value).to_string(),
        })
    })?;

    let select_value = obj.get("select").ok_or_else(|| {
        ctx.error(ParseErrorKind::MissingField {
            field: "select".to_string(),
            hint: Some("$aggregate requires a 'select' array".to_string()),
        })
    })?;

    let selections = parse_selections(select_value, &ctx.push("select"))?;

    let group_by = if let Some(group_value) = obj.get("groupBy") {
        parse_group_by(group_value, &ctx.push("groupBy"))?
    } else {
        Vec::new()
    };

    for key in obj.keys() {
        if key != "select" && key != "groupBy" {
            return Err(ctx.push(key).error(ParseErrorKind::UnexpectedKey {
                key: key.clone(),
                hint: Some("$aggregate only accepts 'select' and 'groupBy'".to_string()),
            }));
        }
    }

    Ok(AggregateSpec { selections, group_by })
}

/// Parse the selections array
fn parse_selections(value: &Value, ctx: &ParseContext) -> Result<Vec<Selection>, ParseError> {
    let array = value.as_array().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedArray {
            found: value_type_name(value).to_string(),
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

/// Parse a single selection
fn parse_selection(value: &Value, ctx: &ParseContext) -> Result<Selection, ParseError> {
    match value {
        Value::String(s) => {
            let property = parse_property_ref_string(s, ctx)?;
            Ok(Selection::new(SelectionExpr::Property {
                component: property.component,
                path: property.path,
            }))
        }
        Value::Object(obj) => parse_selection_object(obj, ctx),
        _ => Err(ctx.error(ParseErrorKind::ExpectedStringOrObject {
            found: value_type_name(value).to_string(),
        })),
    }
}

/// Parse a selection object
fn parse_selection_object(
    obj: &Map<String, Value>,
    ctx: &ParseContext,
) -> Result<Selection, ParseError> {
    let alias = obj.get("$as").and_then(|v| v.as_str()).map(String::from);

    if let Some(count_value) = obj.get("$count") {
        let op = parse_count(count_value, &ctx.push("$count"))?;
        return Ok(Selection {
            expr: SelectionExpr::Aggregate(op),
            alias,
        });
    }

    if let Some(sum_value) = obj.get("$sum") {
        let property = parse_property_ref(sum_value, &ctx.push("$sum"))?;
        return Ok(Selection {
            expr: SelectionExpr::Aggregate(AggregateOp::Sum(property)),
            alias,
        });
    }

    if let Some(avg_value) = obj.get("$avg") {
        let property = parse_property_ref(avg_value, &ctx.push("$avg"))?;
        return Ok(Selection {
            expr: SelectionExpr::Aggregate(AggregateOp::Avg(property)),
            alias,
        });
    }

    if let Some(min_value) = obj.get("$min") {
        let property = parse_property_ref(min_value, &ctx.push("$min"))?;
        return Ok(Selection {
            expr: SelectionExpr::Aggregate(AggregateOp::Min(property)),
            alias,
        });
    }

    if let Some(max_value) = obj.get("$max") {
        let property = parse_property_ref(max_value, &ctx.push("$max"))?;
        return Ok(Selection {
            expr: SelectionExpr::Aggregate(AggregateOp::Max(property)),
            alias,
        });
    }

    if let Some(collect_value) = obj.get("$collect") {
        let op = parse_collect(collect_value, &ctx.push("$collect"))?;
        return Ok(Selection {
            expr: SelectionExpr::Aggregate(op),
            alias,
        });
    }

    if let Some(prop_value) = obj.get("$property") {
        let property = parse_property_ref(prop_value, &ctx.push("$property"))?;
        return Ok(Selection {
            expr: SelectionExpr::Property {
                component: property.component,
                path: property.path,
            },
            alias,
        });
    }

    Err(ctx.error(ParseErrorKind::NoAggregateFunction {
        hint: Some("use $count, $sum, $avg, $min, $max, or $collect".to_string()),
    }))
}

/// Parse $count aggregate
fn parse_count(value: &Value, ctx: &ParseContext) -> Result<AggregateOp, ParseError> {
    match value {
        Value::Bool(true) => Ok(AggregateOp::Count { distinct: None }),
        Value::String(s) => {
            let property = parse_property_ref_string(s, ctx)?;
            Ok(AggregateOp::Count { distinct: Some(property) })
        }
        Value::Object(obj) => {
            let distinct = obj.get("$distinct")
                .map(|v| parse_property_ref(v, &ctx.push("$distinct")))
                .transpose()?;
            Ok(AggregateOp::Count { distinct })
        }
        _ => Err(ctx.error(ParseErrorKind::InvalidValue {
            expected: "true, string, or object".to_string(),
            found: value_type_name(value).to_string(),
            hint: Some("use true for count(*) or provide a property for count(distinct)".to_string()),
        })),
    }
}

/// Parse $collect aggregate
fn parse_collect(value: &Value, ctx: &ParseContext) -> Result<AggregateOp, ParseError> {
    match value {
        Value::String(s) => {
            let property = parse_property_ref_string(s, ctx)?;
            Ok(AggregateOp::Collect { property, distinct: false })
        }
        Value::Object(obj) => {
            let prop_value = obj.get("$property").ok_or_else(|| {
                ctx.error(ParseErrorKind::MissingField {
                    field: "$property".to_string(),
                    hint: Some("$collect requires a $property reference".to_string()),
                })
            })?;
            let property = parse_property_ref(prop_value, &ctx.push("$property"))?;
            let distinct = obj.get("$distinct")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(AggregateOp::Collect { property, distinct })
        }
        _ => Err(ctx.error(ParseErrorKind::ExpectedStringOrObject {
            found: value_type_name(value).to_string(),
        })),
    }
}

/// Parse property reference
fn parse_property_ref(value: &Value, ctx: &ParseContext) -> Result<PropertyRef, ParseError> {
    let s = value.as_str().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedString {
            found: value_type_name(value).to_string(),
        })
    })?;
    parse_property_ref_string(s, ctx)
}

/// Parse property reference from string "Component.property.path"
fn parse_property_ref_string(s: &str, ctx: &ParseContext) -> Result<PropertyRef, ParseError> {
    PropertyRef::from_dotted(s).ok_or_else(|| {
        ctx.error(ParseErrorKind::InvalidPropertyRef {
            value: s.to_string(),
            hint: Some("format: 'ComponentName.propertyPath'".to_string()),
        })
    })
}

/// Parse the groupBy array
fn parse_group_by(value: &Value, ctx: &ParseContext) -> Result<Vec<GroupByExpr>, ParseError> {
    let array = value.as_array().ok_or_else(|| {
        ctx.error(ParseErrorKind::ExpectedArray {
            found: value_type_name(value).to_string(),
        })
    })?;

    array
        .iter()
        .enumerate()
        .map(|(i, v)| parse_group_by_expr(v, &ctx.push_index(i)))
        .collect()
}

/// Parse a single group by expression
fn parse_group_by_expr(value: &Value, ctx: &ParseContext) -> Result<GroupByExpr, ParseError> {
    match value {
        Value::String(s) => {
            let property = parse_property_ref_string(s, ctx)?;
            Ok(GroupByExpr::new(property))
        }
        Value::Object(obj) => {
            let prop_value = obj.get("$property").ok_or_else(|| {
                ctx.error(ParseErrorKind::MissingField {
                    field: "$property".to_string(),
                    hint: Some("groupBy object requires $property".to_string()),
                })
            })?;
            let property = parse_property_ref(prop_value, &ctx.push("$property"))?;
            let alias = obj.get("$as").and_then(|v| v.as_str()).map(String::from);
            Ok(GroupByExpr { property, alias })
        }
        _ => Err(ctx.error(ParseErrorKind::ExpectedStringOrObject {
            found: value_type_name(value).to_string(),
        })),
    }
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

### Implementation Notes
- Property references use "Component.property" dotted notation
- `$count: true` counts all entities; `$count: "Component.prop"` counts distinct
- `$sum`, `$avg` require numeric properties
- `$min`, `$max` work on any comparable type
- `$collect` gathers values into an array
- `$as` provides aliasing for result column names
- `groupBy` without aggregates returns distinct combinations
- Aggregates without `groupBy` produce single-row results

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/ast/aggregate.rs` | Create | Aggregate AST types |
| `ecsdb-query/src/parser/aggregate.rs` | Create | Aggregate operator parsing |
| `ecsdb-query/src/ast/mod.rs` | Modify | Export aggregate types |
| `ecsdb-query/src/parser/mod.rs` | Modify | Export aggregate parser |

## Testing Requirements
- [ ] Unit tests for each aggregate function
- [ ] Tests for groupBy expressions
- [ ] Tests for aliased selections
- [ ] Tests for property reference parsing
- [ ] Tests for aggregate over filtered sets
- [ ] Error case tests for invalid syntax

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types
- [ ] Code reviewed
