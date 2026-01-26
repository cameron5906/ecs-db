# TICKET-08-012: Query Serialization

## Metadata
- **Sprint:** 08
- **Priority:** P2
- **Complexity:** S
- **Depends On:** TICKET-08-002, TICKET-08-003
- **Blocks:** None

## Description
Implement serialization of `QueryAst` back to JSON format, enabling round-trip parsing. This is useful for query normalization, caching, debugging, and transmitting queries between services. The serialized output should be valid input for `parse()`, ensuring consistency.

## Acceptance Criteria
- [ ] `QueryAst::to_json()` produces valid JSON string
- [ ] `QueryAst::to_value()` produces serde_json::Value
- [ ] Round-trip: `parse(ast.to_json())` equals original AST
- [ ] Output is normalized (consistent key ordering, minimal syntax)
- [ ] Pretty-print option for human-readable output
- [ ] Compact output option for minimal size

## Technical Details

### Data Structures
```rust
// ecsdb-query/src/ast/serialize.rs

use serde_json::{json, Map, Value};
use chrono::{DateTime, Utc};
use super::query::{QueryAst, ComponentPredicate, PropertyPath};
use super::predicate::{PropertyPredicate, JsonValue};
use super::aggregate::{AggregateSpec, Selection, SelectionExpr, AggregateOp, PropertyRef, GroupByExpr};

/// Options for query serialization
#[derive(Debug, Clone, Default)]
pub struct SerializeOptions {
    /// Use pretty-printed JSON with indentation
    pub pretty: bool,
    /// Use compact syntax where possible (e.g., implicit $eq)
    pub compact: bool,
    /// Sort object keys for consistent output
    pub sort_keys: bool,
}

impl SerializeOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pretty() -> Self {
        Self {
            pretty: true,
            ..Default::default()
        }
    }

    pub fn compact() -> Self {
        Self {
            compact: true,
            ..Default::default()
        }
    }
}

impl QueryAst {
    /// Serialize to a JSON string
    pub fn to_json(&self) -> String {
        self.to_json_with_options(&SerializeOptions::default())
    }

    /// Serialize to a pretty-printed JSON string
    pub fn to_json_pretty(&self) -> String {
        self.to_json_with_options(&SerializeOptions::pretty())
    }

    /// Serialize with custom options
    pub fn to_json_with_options(&self, options: &SerializeOptions) -> String {
        let value = self.to_value_with_options(options);
        if options.pretty {
            serde_json::to_string_pretty(&value).unwrap()
        } else {
            serde_json::to_string(&value).unwrap()
        }
    }

    /// Serialize to a serde_json::Value
    pub fn to_value(&self) -> Value {
        self.to_value_with_options(&SerializeOptions::default())
    }

    /// Serialize to Value with custom options
    pub fn to_value_with_options(&self, options: &SerializeOptions) -> Value {
        ast_to_value(self, options)
    }
}

fn ast_to_value(ast: &QueryAst, options: &SerializeOptions) -> Value {
    match ast {
        QueryAst::All => json!({}),

        QueryAst::And(children) => {
            let values: Vec<Value> = children
                .iter()
                .map(|c| ast_to_value(c, options))
                .collect();
            json!({ "$and": values })
        }

        QueryAst::Or(children) => {
            let values: Vec<Value> = children
                .iter()
                .map(|c| ast_to_value(c, options))
                .collect();
            json!({ "$or": values })
        }

        QueryAst::Not(inner) => {
            json!({ "$not": ast_to_value(inner, options) })
        }

        QueryAst::Component { name, predicates } => {
            if predicates.is_empty() {
                json!({ name: true })
            } else {
                let pred_obj = predicates_to_value(predicates, options);
                json!({ name: pred_obj })
            }
        }

        QueryAst::HasChild { relationship_type, query } => {
            let mut obj = Map::new();
            if let Some(rel_type) = relationship_type {
                obj.insert("$type".to_string(), json!(rel_type));
            }
            let query_val = ast_to_value(query, options);
            if let Value::Object(query_obj) = query_val {
                for (k, v) in query_obj {
                    obj.insert(k, v);
                }
            }
            json!({ "$child": obj })
        }

        QueryAst::HasParent { relationship_type, query } => {
            let mut obj = Map::new();
            if let Some(rel_type) = relationship_type {
                obj.insert("$type".to_string(), json!(rel_type));
            }
            let query_val = ast_to_value(query, options);
            if let Value::Object(query_obj) = query_val {
                for (k, v) in query_obj {
                    obj.insert(k, v);
                }
            }
            json!({ "$parent": obj })
        }

        QueryAst::OwnedBy(uuid) => {
            json!({ "$ownedBy": uuid.to_string() })
        }

        QueryAst::CreatedBy(uuid) => {
            json!({ "$createdBy": uuid.to_string() })
        }

        QueryAst::Mine => {
            json!({ "$mine": true })
        }

        QueryAst::Id(ids) => {
            if ids.len() == 1 {
                json!({ "$id": ids[0].to_string() })
            } else {
                let id_strs: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
                json!({ "$id": id_strs })
            }
        }

        QueryAst::AsOf { timestamp, query } => {
            let mut obj = Map::new();
            obj.insert("$asOf".to_string(), json!(timestamp.to_rfc3339()));
            let query_val = ast_to_value(query, options);
            if let Value::Object(query_obj) = query_val {
                for (k, v) in query_obj {
                    obj.insert(k, v);
                }
            }
            Value::Object(obj)
        }

        QueryAst::During { from, to, query } => {
            let mut obj = Map::new();
            obj.insert(
                "$during".to_string(),
                json!({
                    "from": from.to_rfc3339(),
                    "to": to.to_rfc3339()
                }),
            );
            let query_val = ast_to_value(query, options);
            if let Value::Object(query_obj) = query_val {
                for (k, v) in query_obj {
                    obj.insert(k, v);
                }
            }
            Value::Object(obj)
        }

        QueryAst::Changed { from, to, components } => {
            let mut changed_obj = Map::new();
            changed_obj.insert("from".to_string(), json!(from.to_rfc3339()));
            changed_obj.insert("to".to_string(), json!(to.to_rfc3339()));
            if let Some(comps) = components {
                changed_obj.insert("components".to_string(), json!(comps));
            }
            json!({ "$changed": changed_obj })
        }

        QueryAst::Aggregate { source, spec } => {
            let mut obj = Map::new();
            obj.insert("$aggregate".to_string(), aggregate_spec_to_value(spec, options));
            let source_val = ast_to_value(source, options);
            if let Value::Object(source_obj) = source_val {
                for (k, v) in source_obj {
                    obj.insert(k, v);
                }
            }
            Value::Object(obj)
        }
    }
}

fn predicates_to_value(predicates: &[ComponentPredicate], options: &SerializeOptions) -> Value {
    let mut obj = Map::new();

    for pred in predicates {
        let key = pred.path.to_dotted();
        let value = predicate_to_value(&pred.predicate, options);
        obj.insert(key, value);
    }

    Value::Object(obj)
}

fn predicate_to_value(predicate: &PropertyPredicate, options: &SerializeOptions) -> Value {
    match predicate {
        PropertyPredicate::Eq(v) => {
            if options.compact {
                json_value_to_value(v)
            } else {
                json!({ "$eq": json_value_to_value(v) })
            }
        }
        PropertyPredicate::Neq(v) => json!({ "$neq": json_value_to_value(v) }),
        PropertyPredicate::Gt(v) => json!({ "$gt": json_value_to_value(v) }),
        PropertyPredicate::Gte(v) => json!({ "$gte": json_value_to_value(v) }),
        PropertyPredicate::Lt(v) => json!({ "$lt": json_value_to_value(v) }),
        PropertyPredicate::Lte(v) => json!({ "$lte": json_value_to_value(v) }),
        PropertyPredicate::In(vs) => {
            let values: Vec<Value> = vs.iter().map(json_value_to_value).collect();
            json!({ "$in": values })
        }
        PropertyPredicate::Nin(vs) => {
            let values: Vec<Value> = vs.iter().map(json_value_to_value).collect();
            json!({ "$nin": values })
        }
        PropertyPredicate::Ilike(pattern) => json!({ "$ilike": pattern }),
        PropertyPredicate::Exists(b) => json!({ "$exists": b }),
        PropertyPredicate::And(preds) => {
            let mut obj = Map::new();
            for p in preds {
                if let Value::Object(pred_obj) = predicate_to_value(p, options) {
                    for (k, v) in pred_obj {
                        obj.insert(k, v);
                    }
                }
            }
            Value::Object(obj)
        }
    }
}

fn json_value_to_value(v: &JsonValue) -> Value {
    match v {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(b) => Value::Bool(*b),
        JsonValue::Integer(i) => json!(i),
        JsonValue::Float(f) => json!(f),
        JsonValue::String(s) => Value::String(s.clone()),
        JsonValue::Array(arr) => {
            Value::Array(arr.iter().map(json_value_to_value).collect())
        }
    }
}

fn aggregate_spec_to_value(spec: &AggregateSpec, _options: &SerializeOptions) -> Value {
    let mut obj = Map::new();

    let selections: Vec<Value> = spec
        .selections
        .iter()
        .map(selection_to_value)
        .collect();
    obj.insert("select".to_string(), Value::Array(selections));

    if !spec.group_by.is_empty() {
        let groups: Vec<Value> = spec
            .group_by
            .iter()
            .map(group_by_to_value)
            .collect();
        obj.insert("groupBy".to_string(), Value::Array(groups));
    }

    Value::Object(obj)
}

fn selection_to_value(selection: &Selection) -> Value {
    let mut obj = match &selection.expr {
        SelectionExpr::Aggregate(op) => aggregate_op_to_value(op),
        SelectionExpr::Property { component, path } => {
            json!({ "$property": format!("{}.{}", component, path.to_dotted()) })
        }
        SelectionExpr::Literal(v) => json!({ "$literal": v }),
    };

    if let Some(alias) = &selection.alias {
        if let Value::Object(ref mut map) = obj {
            map.insert("$as".to_string(), json!(alias));
        }
    }

    obj
}

fn aggregate_op_to_value(op: &AggregateOp) -> Value {
    match op {
        AggregateOp::Count { distinct: None } => json!({ "$count": true }),
        AggregateOp::Count { distinct: Some(prop) } => {
            json!({ "$count": property_ref_to_string(prop) })
        }
        AggregateOp::Sum(prop) => json!({ "$sum": property_ref_to_string(prop) }),
        AggregateOp::Avg(prop) => json!({ "$avg": property_ref_to_string(prop) }),
        AggregateOp::Min(prop) => json!({ "$min": property_ref_to_string(prop) }),
        AggregateOp::Max(prop) => json!({ "$max": property_ref_to_string(prop) }),
        AggregateOp::Collect { property, distinct } => {
            if *distinct {
                json!({
                    "$collect": {
                        "$property": property_ref_to_string(property),
                        "$distinct": true
                    }
                })
            } else {
                json!({ "$collect": property_ref_to_string(property) })
            }
        }
    }
}

fn group_by_to_value(group: &GroupByExpr) -> Value {
    if let Some(alias) = &group.alias {
        json!({
            "$property": property_ref_to_string(&group.property),
            "$as": alias
        })
    } else {
        json!(property_ref_to_string(&group.property))
    }
}

fn property_ref_to_string(prop: &PropertyRef) -> String {
    format!("{}.{}", prop.component, prop.path.to_dotted())
}
```

### Interfaces/Traits
```rust
use std::fmt;

impl fmt::Display for QueryAst {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_json())
    }
}

/// Trait for types that can be serialized to query JSON
pub trait ToQueryJson {
    fn to_query_json(&self) -> String;
    fn to_query_value(&self) -> Value;
}

impl ToQueryJson for QueryAst {
    fn to_query_json(&self) -> String {
        self.to_json()
    }

    fn to_query_value(&self) -> Value {
        self.to_value()
    }
}

/// Normalize a query by parsing and re-serializing
pub fn normalize(json: &str) -> Result<String, crate::error::ParseError> {
    let ast = crate::parse(json)?;
    Ok(ast.to_json())
}

/// Normalize with pretty printing
pub fn normalize_pretty(json: &str) -> Result<String, crate::error::ParseError> {
    let ast = crate::parse(json)?;
    Ok(ast.to_json_pretty())
}
```

### Implementation Notes
- Serialization always produces valid query JSON that can be re-parsed
- Compact mode uses implicit equality syntax (`"x": 5` instead of `"x": { "$eq": 5 }`)
- Timestamps are serialized as ISO 8601 strings
- UUIDs are serialized as hyphenated strings
- Single-element ID arrays are serialized as single values
- Empty predicates serialize component as boolean true
- The output is deterministic (same AST always produces same JSON)

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/ast/serialize.rs` | Create | Serialization implementation |
| `ecsdb-query/src/ast/mod.rs` | Modify | Export serialization types |
| `ecsdb-query/src/lib.rs` | Modify | Export public API |

## Testing Requirements
- [ ] Round-trip tests for all AST variants
- [ ] Tests for compact vs explicit syntax
- [ ] Tests for pretty printing
- [ ] Tests for normalize functions
- [ ] Tests for consistent output
- [ ] Property-based tests (parse -> serialize -> parse = identity)

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types
- [ ] Code reviewed
