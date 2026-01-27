//! Serialization of QueryAst back to JSON format.
//!
//! This module enables round-trip parsing: `parse(ast.to_json())` produces
//! an equivalent AST. This is useful for query normalization, caching,
//! debugging, and transmitting queries between services.
//!
//! # Examples
//!
//! ```rust
//! use ecsdb_query::{QueryAst, parse};
//! use ecsdb_query::ast::serialize::SerializeOptions;
//!
//! // Parse and serialize
//! let ast = QueryAst::component("Position");
//! let json = ast.to_json();
//! assert!(json.contains("Position"));
//!
//! // Pretty-print for readability
//! let pretty = ast.to_json_pretty();
//! assert!(pretty.contains('\n'));
//!
//! // Compact output uses implicit equality
//! let options = SerializeOptions::compact();
//! let compact = ast.to_json_with_options(&options);
//! ```

use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};

use super::aggregate::{
    AggregateOp, AggregateSpec, CompareOp, GroupByExpr, HavingClause, HavingCondition, OrderByExpr,
    Selection, SortDirection,
};
use super::predicate::{PropertyPredicate, ValueType};
use super::query::{ComponentPredicate, QueryAst};

/// Options for query serialization.
#[derive(Debug, Clone, Default)]
pub struct SerializeOptions {
    /// Use pretty-printed JSON with indentation.
    pub pretty: bool,
    /// Use compact syntax where possible (e.g., implicit $eq).
    pub compact: bool,
    /// Sort object keys for consistent output.
    pub sort_keys: bool,
}

impl SerializeOptions {
    /// Create default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create options for pretty-printed output.
    pub fn pretty() -> Self {
        Self {
            pretty: true,
            ..Default::default()
        }
    }

    /// Create options for compact output.
    pub fn compact() -> Self {
        Self {
            compact: true,
            ..Default::default()
        }
    }

    /// Create options for normalized (deterministic) output.
    pub fn normalized() -> Self {
        Self {
            pretty: false,
            compact: false,
            sort_keys: true,
        }
    }
}

impl QueryAst {
    /// Serialize to a JSON string.
    pub fn to_json(&self) -> String {
        self.to_json_with_options(&SerializeOptions::default())
    }

    /// Serialize to a pretty-printed JSON string.
    pub fn to_json_pretty(&self) -> String {
        self.to_json_with_options(&SerializeOptions::pretty())
    }

    /// Serialize with custom options.
    pub fn to_json_with_options(&self, options: &SerializeOptions) -> String {
        let value = self.to_value_with_options(options);
        if options.pretty {
            serde_json::to_string_pretty(&value).unwrap()
        } else {
            serde_json::to_string(&value).unwrap()
        }
    }

    /// Serialize to a serde_json::Value.
    pub fn to_value(&self) -> Value {
        self.to_value_with_options(&SerializeOptions::default())
    }

    /// Serialize to Value with custom options.
    pub fn to_value_with_options(&self, options: &SerializeOptions) -> Value {
        ast_to_value(self, options)
    }
}

impl std::fmt::Display for QueryAst {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_json())
    }
}

/// Trait for types that can be serialized to query JSON.
pub trait ToQueryJson {
    /// Convert to a JSON string.
    fn to_query_json(&self) -> String;
    /// Convert to a serde_json::Value.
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

/// Normalize a query by parsing and re-serializing.
///
/// This produces a canonical form that can be used for comparison or caching.
pub fn normalize(json: &str) -> Result<String, crate::error::ParseError> {
    let ast = crate::parse(json)?;
    Ok(ast.to_json_with_options(&SerializeOptions::normalized()))
}

/// Normalize with pretty printing.
pub fn normalize_pretty(json: &str) -> Result<String, crate::error::ParseError> {
    let ast = crate::parse(json)?;
    Ok(ast.to_json_pretty())
}

fn ast_to_value(ast: &QueryAst, options: &SerializeOptions) -> Value {
    match ast {
        QueryAst::All => json!({}),

        QueryAst::And(children) => {
            let values: Vec<Value> = children.iter().map(|c| ast_to_value(c, options)).collect();
            json!({ "$and": values })
        }

        QueryAst::Or(children) => {
            let values: Vec<Value> = children.iter().map(|c| ast_to_value(c, options)).collect();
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

        QueryAst::HasChild {
            relationship_type,
            query,
        } => {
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

        QueryAst::HasParent {
            relationship_type,
            query,
        } => {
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
            obj.insert("$asOf".to_string(), timestamp_to_value(timestamp));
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
                    "from": timestamp_to_value(from),
                    "to": timestamp_to_value(to)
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

        QueryAst::Changed {
            from,
            to,
            components,
        } => {
            let mut changed_obj = Map::new();
            changed_obj.insert("from".to_string(), timestamp_to_value(from));
            changed_obj.insert("to".to_string(), timestamp_to_value(to));
            if let Some(comps) = components {
                changed_obj.insert("components".to_string(), json!(comps));
            }
            json!({ "$changed": changed_obj })
        }

        QueryAst::Aggregate { source, spec } => {
            let mut obj = Map::new();
            obj.insert("$aggregate".to_string(), aggregate_spec_to_value(spec));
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

fn timestamp_to_value(ts: &DateTime<Utc>) -> Value {
    json!(ts.to_rfc3339())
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
        PropertyPredicate::Equal(v) => {
            if options.compact {
                v.clone()
            } else {
                json!({ "$eq": v })
            }
        }
        PropertyPredicate::NotEqual(v) => json!({ "$neq": v }),
        PropertyPredicate::GreaterThan(v) => json!({ "$gt": v }),
        PropertyPredicate::GreaterThanOrEqual(v) => json!({ "$gte": v }),
        PropertyPredicate::LessThan(v) => json!({ "$lt": v }),
        PropertyPredicate::LessThanOrEqual(v) => json!({ "$lte": v }),
        PropertyPredicate::In(vs) => json!({ "$in": vs }),
        PropertyPredicate::NotIn(vs) => json!({ "$nin": vs }),
        PropertyPredicate::ILike(pattern) => json!({ "$ilike": pattern }),
        PropertyPredicate::Regex(pattern) => json!({ "$regex": pattern }),
        PropertyPredicate::Exists(b) => json!({ "$exists": b }),
        PropertyPredicate::Type(vt) => json!({ "$type": value_type_to_string(vt) }),
        PropertyPredicate::Between { min, max } => json!({ "$between": [min, max] }),
        PropertyPredicate::Contains(v) => json!({ "$contains": v }),
        PropertyPredicate::ContainsAll(vs) => json!({ "$containsAll": vs }),
        PropertyPredicate::ContainsAny(vs) => json!({ "$containsAny": vs }),
        PropertyPredicate::Size(s) => json!({ "$size": s }),
        PropertyPredicate::And(preds) => {
            let values: Vec<Value> = preds.iter().map(|p| predicate_to_value(p, options)).collect();
            json!({ "$and": values })
        }
        PropertyPredicate::Or(preds) => {
            let values: Vec<Value> = preds.iter().map(|p| predicate_to_value(p, options)).collect();
            json!({ "$or": values })
        }
        PropertyPredicate::Not(inner) => {
            json!({ "$not": predicate_to_value(inner, options) })
        }
    }
}

fn value_type_to_string(vt: &ValueType) -> &'static str {
    match vt {
        ValueType::String => "string",
        ValueType::Number => "number",
        ValueType::Integer => "integer",
        ValueType::Float => "float",
        ValueType::Boolean => "boolean",
        ValueType::Array => "array",
        ValueType::Object => "object",
        ValueType::Null => "null",
    }
}

fn aggregate_spec_to_value(spec: &AggregateSpec) -> Value {
    let mut obj = Map::new();

    let selections: Vec<Value> = spec.select.iter().map(selection_to_value).collect();
    obj.insert("select".to_string(), Value::Array(selections));

    if !spec.group_by.is_empty() {
        let groups: Vec<Value> = spec.group_by.iter().map(group_by_to_value).collect();
        obj.insert("groupBy".to_string(), Value::Array(groups));
    }

    if let Some(having) = &spec.having {
        obj.insert("having".to_string(), having_clause_to_value(having));
    }

    if !spec.order_by.is_empty() {
        let orders: Vec<Value> = spec.order_by.iter().map(order_by_to_value).collect();
        obj.insert("orderBy".to_string(), Value::Array(orders));
    }

    if let Some(limit) = spec.limit {
        obj.insert("limit".to_string(), json!(limit));
    }

    Value::Object(obj)
}

fn selection_to_value(selection: &Selection) -> Value {
    let mut obj = Map::new();

    let op_key = match selection.op {
        AggregateOp::Sum => "$sum",
        AggregateOp::Avg => "$avg",
        AggregateOp::Count => "$count",
        AggregateOp::Min => "$min",
        AggregateOp::Max => "$max",
        AggregateOp::First => "$first",
        AggregateOp::Last => "$last",
    };

    let prop_ref = if selection.property.is_empty() {
        selection.component.clone()
    } else {
        format!("{}.{}", selection.component, selection.property.to_dotted())
    };

    obj.insert(op_key.to_string(), json!(prop_ref));

    if let Some(alias) = &selection.alias {
        obj.insert("$as".to_string(), json!(alias));
    }

    Value::Object(obj)
}

fn group_by_to_value(group: &GroupByExpr) -> Value {
    let prop_ref = format!("{}.{}", group.component, group.property.to_dotted());
    json!(prop_ref)
}

fn having_clause_to_value(having: &HavingClause) -> Value {
    having_condition_to_value(&having.condition)
}

fn having_condition_to_value(condition: &HavingCondition) -> Value {
    match condition {
        HavingCondition::Compare { alias, op, value } => {
            let op_key = match op {
                CompareOp::Eq => "$eq",
                CompareOp::Ne => "$ne",
                CompareOp::Gt => "$gt",
                CompareOp::Gte => "$gte",
                CompareOp::Lt => "$lt",
                CompareOp::Lte => "$lte",
            };
            json!({
                alias: { op_key: value }
            })
        }
        HavingCondition::And(conds) => {
            let values: Vec<Value> = conds.iter().map(having_condition_to_value).collect();
            json!({ "$and": values })
        }
        HavingCondition::Or(conds) => {
            let values: Vec<Value> = conds.iter().map(having_condition_to_value).collect();
            json!({ "$or": values })
        }
    }
}

fn order_by_to_value(order: &OrderByExpr) -> Value {
    let dir = match order.direction {
        SortDirection::Asc => "asc",
        SortDirection::Desc => "desc",
    };
    json!({ &order.alias: dir })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse;
    use crate::PropertyPath;
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn test_serialize_all() {
        let ast = QueryAst::all();
        let json = ast.to_json();
        assert_eq!(json, "{}");
    }

    #[test]
    fn test_serialize_component_empty() {
        let ast = QueryAst::component("Position");
        let json = ast.to_json();
        assert_eq!(json, r#"{"Position":true}"#);
    }

    #[test]
    fn test_serialize_component_with_predicate() {
        let ast = QueryAst::component_with_predicates(
            "Position",
            vec![ComponentPredicate::simple("x", PropertyPredicate::gt(json!(0)))],
        );
        let json = ast.to_json();
        assert!(json.contains("Position"));
        assert!(json.contains("$gt"));
    }

    #[test]
    fn test_serialize_and() {
        let ast = QueryAst::and(vec![
            QueryAst::component("Position"),
            QueryAst::component("Velocity"),
        ]);
        let json = ast.to_json();
        assert!(json.contains("$and"));
        assert!(json.contains("Position"));
        assert!(json.contains("Velocity"));
    }

    #[test]
    fn test_serialize_or() {
        let ast = QueryAst::or(vec![
            QueryAst::component("Player"),
            QueryAst::component("NPC"),
        ]);
        let json = ast.to_json();
        assert!(json.contains("$or"));
    }

    #[test]
    fn test_serialize_not() {
        let ast = QueryAst::negate(QueryAst::component("Dead"));
        let json = ast.to_json();
        assert!(json.contains("$not"));
        assert!(json.contains("Dead"));
    }

    #[test]
    fn test_serialize_has_child() {
        let ast = QueryAst::has_child(QueryAst::component("Weapon"));
        let json = ast.to_json();
        assert!(json.contains("$child"));
        assert!(json.contains("Weapon"));
    }

    #[test]
    fn test_serialize_has_child_with_type() {
        let ast = QueryAst::has_child_of_type("equips", QueryAst::component("Weapon"));
        let json = ast.to_json();
        assert!(json.contains("$child"));
        assert!(json.contains("$type"));
        assert!(json.contains("equips"));
    }

    #[test]
    fn test_serialize_has_parent() {
        let ast = QueryAst::has_parent(QueryAst::component("Player"));
        let json = ast.to_json();
        assert!(json.contains("$parent"));
        assert!(json.contains("Player"));
    }

    #[test]
    fn test_serialize_owned_by() {
        let uuid = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").unwrap();
        let ast = QueryAst::owned_by(uuid);
        let json = ast.to_json();
        assert!(json.contains("$ownedBy"));
        assert!(json.contains("550e8400-e29b-41d4-a716-446655440000"));
    }

    #[test]
    fn test_serialize_created_by() {
        let uuid = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").unwrap();
        let ast = QueryAst::created_by(uuid);
        let json = ast.to_json();
        assert!(json.contains("$createdBy"));
    }

    #[test]
    fn test_serialize_mine() {
        let ast = QueryAst::mine();
        let json = ast.to_json();
        assert_eq!(json, r#"{"$mine":true}"#);
    }

    #[test]
    fn test_serialize_single_id() {
        let uuid = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").unwrap();
        let ast = QueryAst::single_id(uuid);
        let json = ast.to_json();
        assert!(json.contains("$id"));
        assert!(json.contains("550e8400-e29b-41d4-a716-446655440000"));
        assert!(!json.contains("["));
    }

    #[test]
    fn test_serialize_multiple_ids() {
        let uuid1 = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").unwrap();
        let uuid2 = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440001").unwrap();
        let ast = QueryAst::id(vec![uuid1, uuid2]);
        let json = ast.to_json();
        assert!(json.contains("$id"));
        assert!(json.contains("["));
    }

    #[test]
    fn test_serialize_as_of() {
        let ts = chrono::Utc::now();
        let ast = QueryAst::as_of(ts, QueryAst::component("Position"));
        let json = ast.to_json();
        assert!(json.contains("$asOf"));
        assert!(json.contains("Position"));
    }

    #[test]
    fn test_serialize_during() {
        let from = chrono::Utc::now() - chrono::Duration::hours(1);
        let to = chrono::Utc::now();
        let ast = QueryAst::during(from, to, QueryAst::component("Position"));
        let json = ast.to_json();
        assert!(json.contains("$during"));
        assert!(json.contains("from"));
        assert!(json.contains("to"));
    }

    #[test]
    fn test_serialize_changed() {
        let from = chrono::Utc::now() - chrono::Duration::hours(1);
        let to = chrono::Utc::now();
        let ast = QueryAst::changed(from, to, Some(vec!["Position".to_string()]));
        let json = ast.to_json();
        assert!(json.contains("$changed"));
        assert!(json.contains("components"));
        assert!(json.contains("Position"));
    }

    #[test]
    fn test_serialize_predicate_eq_explicit() {
        let ast = QueryAst::component_with_predicates(
            "Health",
            vec![ComponentPredicate::simple("current", PropertyPredicate::eq(json!(100)))],
        );
        let json = ast.to_json();
        assert!(json.contains("$eq"));
    }

    #[test]
    fn test_serialize_predicate_eq_compact() {
        let ast = QueryAst::component_with_predicates(
            "Health",
            vec![ComponentPredicate::simple("current", PropertyPredicate::eq(json!(100)))],
        );
        let options = SerializeOptions::compact();
        let json = ast.to_json_with_options(&options);
        assert!(!json.contains("$eq"));
        assert!(json.contains("100"));
    }

    #[test]
    fn test_serialize_predicate_neq() {
        let ast = QueryAst::component_with_predicates(
            "Status",
            vec![ComponentPredicate::simple("state", PropertyPredicate::neq(json!("deleted")))],
        );
        let json = ast.to_json();
        assert!(json.contains("$neq"));
    }

    #[test]
    fn test_serialize_predicate_gt() {
        let ast = QueryAst::component_with_predicates(
            "Score",
            vec![ComponentPredicate::simple("points", PropertyPredicate::gt(json!(0)))],
        );
        let json = ast.to_json();
        assert!(json.contains("$gt"));
    }

    #[test]
    fn test_serialize_predicate_gte() {
        let ast = QueryAst::component_with_predicates(
            "Age",
            vec![ComponentPredicate::simple("years", PropertyPredicate::gte(json!(18)))],
        );
        let json = ast.to_json();
        assert!(json.contains("$gte"));
    }

    #[test]
    fn test_serialize_predicate_lt() {
        let ast = QueryAst::component_with_predicates(
            "Health",
            vec![ComponentPredicate::simple("current", PropertyPredicate::lt(json!(50)))],
        );
        let json = ast.to_json();
        assert!(json.contains("$lt"));
    }

    #[test]
    fn test_serialize_predicate_lte() {
        let ast = QueryAst::component_with_predicates(
            "Health",
            vec![ComponentPredicate::simple("current", PropertyPredicate::lte(json!(100)))],
        );
        let json = ast.to_json();
        assert!(json.contains("$lte"));
    }

    #[test]
    fn test_serialize_predicate_in() {
        let ast = QueryAst::component_with_predicates(
            "Color",
            vec![ComponentPredicate::simple(
                "value",
                PropertyPredicate::in_values(vec![json!("red"), json!("green"), json!("blue")]),
            )],
        );
        let json = ast.to_json();
        assert!(json.contains("$in"));
    }

    #[test]
    fn test_serialize_predicate_nin() {
        let ast = QueryAst::component_with_predicates(
            "Status",
            vec![ComponentPredicate::simple(
                "state",
                PropertyPredicate::not_in_values(vec![json!("deleted"), json!("archived")]),
            )],
        );
        let json = ast.to_json();
        assert!(json.contains("$nin"));
    }

    #[test]
    fn test_serialize_predicate_ilike() {
        let ast = QueryAst::component_with_predicates(
            "Name",
            vec![ComponentPredicate::simple("first", PropertyPredicate::ilike("john%"))],
        );
        let json = ast.to_json();
        assert!(json.contains("$ilike"));
        assert!(json.contains("john%"));
    }

    #[test]
    fn test_serialize_predicate_regex() {
        let ast = QueryAst::component_with_predicates(
            "Email",
            vec![ComponentPredicate::simple("address", PropertyPredicate::regex(r"^[a-z]+@"))],
        );
        let json = ast.to_json();
        assert!(json.contains("$regex"));
    }

    #[test]
    fn test_serialize_predicate_exists() {
        let ast = QueryAst::component_with_predicates(
            "Optional",
            vec![ComponentPredicate::simple("field", PropertyPredicate::exists(true))],
        );
        let json = ast.to_json();
        assert!(json.contains("$exists"));
    }

    #[test]
    fn test_serialize_predicate_type() {
        let ast = QueryAst::component_with_predicates(
            "Data",
            vec![ComponentPredicate::simple("value", PropertyPredicate::type_is(ValueType::String))],
        );
        let json = ast.to_json();
        assert!(json.contains("$type"));
        assert!(json.contains("string"));
    }

    #[test]
    fn test_serialize_predicate_between() {
        let ast = QueryAst::component_with_predicates(
            "Score",
            vec![ComponentPredicate::simple(
                "points",
                PropertyPredicate::between(json!(0), json!(100)),
            )],
        );
        let json = ast.to_json();
        assert!(json.contains("$between"));
    }

    #[test]
    fn test_serialize_predicate_contains() {
        let ast = QueryAst::component_with_predicates(
            "Inventory",
            vec![ComponentPredicate::simple("items", PropertyPredicate::contains(json!("sword")))],
        );
        let json = ast.to_json();
        assert!(json.contains("$contains"));
    }

    #[test]
    fn test_serialize_predicate_size() {
        let ast = QueryAst::component_with_predicates(
            "Inventory",
            vec![ComponentPredicate::simple("items", PropertyPredicate::size(5))],
        );
        let json = ast.to_json();
        assert!(json.contains("$size"));
        assert!(json.contains("5"));
    }

    #[test]
    fn test_serialize_predicate_and() {
        let ast = QueryAst::component_with_predicates(
            "Score",
            vec![ComponentPredicate::simple(
                "points",
                PropertyPredicate::and(vec![
                    PropertyPredicate::gt(json!(0)),
                    PropertyPredicate::lt(json!(100)),
                ]),
            )],
        );
        let json = ast.to_json();
        assert!(json.contains("$and"));
    }

    #[test]
    fn test_serialize_predicate_or() {
        let ast = QueryAst::component_with_predicates(
            "Status",
            vec![ComponentPredicate::simple(
                "state",
                PropertyPredicate::or(vec![
                    PropertyPredicate::eq(json!("active")),
                    PropertyPredicate::eq(json!("pending")),
                ]),
            )],
        );
        let json = ast.to_json();
        assert!(json.contains("$or"));
    }

    #[test]
    fn test_serialize_predicate_not() {
        let ast = QueryAst::component_with_predicates(
            "Status",
            vec![ComponentPredicate::simple(
                "state",
                PropertyPredicate::negate(PropertyPredicate::eq(json!("deleted"))),
            )],
        );
        let json = ast.to_json();
        assert!(json.contains("$not"));
    }

    #[test]
    fn test_pretty_print() {
        let ast = QueryAst::and(vec![
            QueryAst::component("Position"),
            QueryAst::component("Velocity"),
        ]);
        let pretty = ast.to_json_pretty();
        assert!(pretty.contains('\n'));
        assert!(pretty.contains("  "));
    }

    #[test]
    fn test_to_value() {
        let ast = QueryAst::component("Position");
        let value = ast.to_value();
        assert!(value.is_object());
        assert!(value.get("Position").is_some());
    }

    #[test]
    fn test_display_impl() {
        let ast = QueryAst::component("Position");
        let display = format!("{}", ast);
        assert!(display.contains("Position"));
    }

    #[test]
    fn test_to_query_json_trait() {
        let ast = QueryAst::component("Position");
        let json = ast.to_query_json();
        assert!(json.contains("Position"));

        let value = ast.to_query_value();
        assert!(value.get("Position").is_some());
    }

    #[test]
    fn test_round_trip_simple() {
        let original = r#"{"Position":true}"#;
        let ast = parse(original).unwrap();
        let serialized = ast.to_json();
        let reparsed = parse(&serialized).unwrap();
        assert_eq!(ast, reparsed);
    }

    #[test]
    fn test_round_trip_and() {
        let original = r#"{"$and":[{"Position":true},{"Velocity":true}]}"#;
        let ast = parse(original).unwrap();
        let serialized = ast.to_json();
        let reparsed = parse(&serialized).unwrap();
        assert_eq!(ast, reparsed);
    }

    #[test]
    fn test_round_trip_with_predicates() {
        let original = r#"{"Health":{"current":{"$gt":0}}}"#;
        let ast = parse(original).unwrap();
        let serialized = ast.to_json();
        let reparsed = parse(&serialized).unwrap();
        assert_eq!(ast, reparsed);
    }

    #[test]
    fn test_round_trip_not() {
        let original = r#"{"$not":{"Dead":true}}"#;
        let ast = parse(original).unwrap();
        let serialized = ast.to_json();
        let reparsed = parse(&serialized).unwrap();
        assert_eq!(ast, reparsed);
    }

    #[test]
    fn test_round_trip_child() {
        let original = r#"{"$child":{"Weapon":true}}"#;
        let ast = parse(original).unwrap();
        let serialized = ast.to_json();
        let reparsed = parse(&serialized).unwrap();
        assert_eq!(ast, reparsed);
    }

    #[test]
    fn test_round_trip_complex() {
        let original = r#"{"$and":[{"$not":{"Dead":true}},{"$or":[{"Player":true},{"NPC":true}]}]}"#;
        let ast = parse(original).unwrap();
        let serialized = ast.to_json();
        let reparsed = parse(&serialized).unwrap();
        assert_eq!(ast, reparsed);
    }

    #[test]
    fn test_normalize() {
        let original = r#"{"Position":true}"#;
        let normalized = normalize(original).unwrap();
        assert!(normalized.contains("Position"));
    }

    #[test]
    fn test_normalize_pretty() {
        let original = r#"{"Position":true}"#;
        let pretty = normalize_pretty(original).unwrap();
        assert!(pretty.contains('\n'));
    }

    #[test]
    fn test_serialize_aggregate() {
        let spec = AggregateSpec::new(vec![Selection::count("Player")]);
        let ast = QueryAst::Aggregate {
            source: Box::new(QueryAst::component("Player")),
            spec,
        };
        let json = ast.to_json();
        assert!(json.contains("$aggregate"));
        assert!(json.contains("$count"));
        assert!(json.contains("select"));
    }

    #[test]
    fn test_serialize_aggregate_with_group_by() {
        let spec = AggregateSpec::with_group_by(
            vec![Selection::count("Player")],
            vec![GroupByExpr::new("Player", "team")],
        );
        let ast = QueryAst::Aggregate {
            source: Box::new(QueryAst::component("Player")),
            spec,
        };
        let json = ast.to_json();
        assert!(json.contains("groupBy"));
        assert!(json.contains("Player.team"));
    }

    #[test]
    fn test_serialize_aggregate_with_alias() {
        let spec = AggregateSpec::new(vec![Selection::with_alias(
            AggregateOp::Sum,
            "Score",
            "points",
            "total_points",
        )]);
        let ast = QueryAst::Aggregate {
            source: Box::new(QueryAst::component("Player")),
            spec,
        };
        let json = ast.to_json();
        assert!(json.contains("$as"));
        assert!(json.contains("total_points"));
    }

    #[test]
    fn test_serialize_aggregate_all_ops() {
        let spec = AggregateSpec::new(vec![
            Selection::new(AggregateOp::Sum, "C", "v"),
            Selection::new(AggregateOp::Avg, "C", "v"),
            Selection::new(AggregateOp::Min, "C", "v"),
            Selection::new(AggregateOp::Max, "C", "v"),
            Selection::count("C"),
            Selection::new(AggregateOp::First, "C", "v"),
            Selection::new(AggregateOp::Last, "C", "v"),
        ]);
        let ast = QueryAst::Aggregate {
            source: Box::new(QueryAst::all()),
            spec,
        };
        let json = ast.to_json();
        assert!(json.contains("$sum"));
        assert!(json.contains("$avg"));
        assert!(json.contains("$min"));
        assert!(json.contains("$max"));
        assert!(json.contains("$count"));
        assert!(json.contains("$first"));
        assert!(json.contains("$last"));
    }

    #[test]
    fn test_serialize_aggregate_with_having() {
        let spec = AggregateSpec::new(vec![Selection::with_alias(
            AggregateOp::Count,
            "Player",
            PropertyPath::new(vec![]),
            "cnt",
        )])
        .having(HavingClause {
            condition: HavingCondition::Compare {
                alias: "cnt".to_string(),
                op: CompareOp::Gt,
                value: json!(10),
            },
        });
        let ast = QueryAst::Aggregate {
            source: Box::new(QueryAst::all()),
            spec,
        };
        let json = ast.to_json();
        assert!(json.contains("having"));
        assert!(json.contains("$gt"));
    }

    #[test]
    fn test_serialize_aggregate_with_order_by() {
        let spec = AggregateSpec::new(vec![Selection::with_alias(
            AggregateOp::Count,
            "Player",
            PropertyPath::new(vec![]),
            "cnt",
        )])
        .order_by(vec![OrderByExpr::desc("cnt")]);
        let ast = QueryAst::Aggregate {
            source: Box::new(QueryAst::all()),
            spec,
        };
        let json = ast.to_json();
        assert!(json.contains("orderBy"));
        assert!(json.contains("desc"));
    }

    #[test]
    fn test_serialize_aggregate_with_limit() {
        let spec = AggregateSpec::new(vec![Selection::count("Player")]).limit(10);
        let ast = QueryAst::Aggregate {
            source: Box::new(QueryAst::all()),
            spec,
        };
        let json = ast.to_json();
        assert!(json.contains("limit"));
        assert!(json.contains("10"));
    }
}
