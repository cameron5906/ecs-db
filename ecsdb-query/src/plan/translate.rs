//! AST to logical plan translation.
//!
//! This module translates parsed `QueryAst` nodes into `PlanSet` logical plans.
//! The translation maintains semantic equivalence while converting surface syntax
//! into a normalized form suitable for optimization.
//!
//! # Overview
//!
//! The `PlanTranslator` handles all query constructs:
//! - Logical operators ($and, $or, $not)
//! - Component filters with property predicates
//! - Relationship traversals ($child, $parent)
//! - Ownership filters ($ownedBy, $createdBy, $mine)
//! - Temporal operators ($asOf, $during, $changed)
//! - Aggregations ($aggregate)
//!
//! # Examples
//!
//! ```rust
//! use ecsdb_query::ast::QueryAst;
//! use ecsdb_query::plan::translate::PlanTranslator;
//!
//! // Translate a component query
//! let ast = QueryAst::component("Position");
//! let mut translator = PlanTranslator::new();
//! let plan = translator.translate(&ast).unwrap();
//! ```

use std::collections::HashMap;

use thiserror::Error;
use uuid::Uuid;

use crate::ast::{
    AggregateOp as AstAggregateOp, AggregateSpec, ComponentPredicate, GroupByExpr as AstGroupByExpr,
    PropertyPredicate, QueryAst, Selection as AstSelection,
};
use super::{
    AggregateOp, ComponentRef, GroupByExpr, PlanSet, Predicate, PredicateOp, PredicateValue,
    PropertyPath, RelationshipDirection, Selection,
};

/// Errors that can occur during AST to plan translation.
#[derive(Debug, Error)]
pub enum TranslateError {
    /// The `$mine` operator requires a current user context.
    #[error("$mine operator requires current user context")]
    MineRequiresContext,

    /// A temporal range is invalid (from >= to).
    #[error("invalid temporal range: from ({from}) must be before to ({to})")]
    InvalidTemporalRange {
        /// Start of the range.
        from: i64,
        /// End of the range.
        to: i64,
    },

    /// An unsupported construct was encountered.
    #[error("unsupported construct: {0}")]
    UnsupportedConstruct(String),

    /// A value could not be converted to a predicate value.
    #[error("invalid predicate value: {0}")]
    InvalidPredicateValue(String),
}

/// Context for translation, providing current user and other context.
#[derive(Debug, Clone, Default)]
pub struct TranslateContext {
    /// Current user ID (for $mine operator).
    pub current_user: Option<Uuid>,
}

impl TranslateContext {
    /// Create a new empty context.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a context with a current user.
    pub fn with_current_user(user_id: Uuid) -> Self {
        Self {
            current_user: Some(user_id),
        }
    }
}

/// Translates QueryAst to PlanSet.
///
/// The translator maintains state for component aliases and context
/// information needed during translation.
#[derive(Debug)]
pub struct PlanTranslator {
    /// Translation context (current user, etc.).
    context: TranslateContext,
    /// Component aliases for resolution.
    _aliases: HashMap<String, String>,
}

impl Default for PlanTranslator {
    fn default() -> Self {
        Self::new()
    }
}

impl PlanTranslator {
    /// Create a new translator with default context.
    pub fn new() -> Self {
        Self {
            context: TranslateContext::new(),
            _aliases: HashMap::new(),
        }
    }

    /// Create a translator with the given context.
    pub fn with_context(context: TranslateContext) -> Self {
        Self {
            context,
            _aliases: HashMap::new(),
        }
    }

    /// Translate a QueryAst to a PlanSet.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use ecsdb_query::ast::QueryAst;
    /// use ecsdb_query::plan::translate::PlanTranslator;
    ///
    /// let ast = QueryAst::and(vec![
    ///     QueryAst::component("Position"),
    ///     QueryAst::component("Velocity"),
    /// ]);
    ///
    /// let mut translator = PlanTranslator::new();
    /// let plan = translator.translate(&ast).unwrap();
    /// ```
    pub fn translate(&mut self, ast: &QueryAst) -> Result<PlanSet, TranslateError> {
        match ast {
            QueryAst::All => Ok(PlanSet::Base),

            QueryAst::Id(ids) => Ok(PlanSet::id_scan(ids.clone())),

            QueryAst::Component { name, predicates } => {
                self.translate_component(name, predicates)
            }

            QueryAst::And(children) => self.translate_and(children),

            QueryAst::Or(children) => self.translate_or(children),

            QueryAst::Not(inner) => self.translate_not(inner),

            QueryAst::HasChild {
                relationship_type,
                query,
            } => self.translate_has_child(relationship_type.as_deref(), query),

            QueryAst::HasParent {
                relationship_type,
                query,
            } => self.translate_has_parent(relationship_type.as_deref(), query),

            QueryAst::OwnedBy(user_id) => Ok(PlanSet::owned_by(*user_id, PlanSet::Base)),

            QueryAst::CreatedBy(user_id) => Ok(PlanSet::created_by(*user_id, PlanSet::Base)),

            QueryAst::Mine => self.translate_mine(),

            QueryAst::AsOf { timestamp, query } => {
                let inner = self.translate(query)?;
                Ok(PlanSet::as_of(timestamp.timestamp_millis(), inner))
            }

            QueryAst::During { from, to, query } => {
                self.translate_during(from.timestamp_millis(), to.timestamp_millis(), query)
            }

            QueryAst::Changed {
                from,
                to,
                components,
            } => {
                let from_millis = from.timestamp_millis();
                let to_millis = to.timestamp_millis();
                if from_millis >= to_millis {
                    return Err(TranslateError::InvalidTemporalRange {
                        from: from_millis,
                        to: to_millis,
                    });
                }
                Ok(PlanSet::changed(from_millis, to_millis, components.clone()))
            }

            QueryAst::Aggregate { source, spec } => self.translate_aggregate(source, spec),
        }
    }

    /// Translate a component filter.
    fn translate_component(
        &self,
        name: &str,
        predicates: &[ComponentPredicate],
    ) -> Result<PlanSet, TranslateError> {
        let component_ref = ComponentRef::new(name);
        let translated_predicates: Result<Vec<_>, _> = predicates
            .iter()
            .map(|p| self.translate_predicate(p))
            .collect();
        Ok(PlanSet::component_filter(component_ref, translated_predicates?))
    }

    /// Translate an AND node.
    fn translate_and(&mut self, children: &[QueryAst]) -> Result<PlanSet, TranslateError> {
        if children.is_empty() {
            return Ok(PlanSet::Base);
        }
        if children.len() == 1 {
            return self.translate(&children[0]);
        }

        let translated: Result<Vec<_>, _> = children.iter().map(|c| self.translate(c)).collect();
        Ok(PlanSet::intersect(translated?))
    }

    /// Translate an OR node.
    fn translate_or(&mut self, children: &[QueryAst]) -> Result<PlanSet, TranslateError> {
        if children.is_empty() {
            return Ok(PlanSet::Base);
        }
        if children.len() == 1 {
            return self.translate(&children[0]);
        }

        let translated: Result<Vec<_>, _> = children.iter().map(|c| self.translate(c)).collect();
        Ok(PlanSet::union(translated?))
    }

    /// Translate a NOT node.
    ///
    /// NOT is translated as (Base - inner), meaning all entities except those
    /// matching the inner query.
    fn translate_not(&mut self, inner: &QueryAst) -> Result<PlanSet, TranslateError> {
        let inner_plan = self.translate(inner)?;
        Ok(PlanSet::except(PlanSet::Base, inner_plan))
    }

    /// Translate a HasChild relationship query.
    fn translate_has_child(
        &mut self,
        relationship_type: Option<&str>,
        query: &QueryAst,
    ) -> Result<PlanSet, TranslateError> {
        let child_plan = self.translate(query)?;
        Ok(PlanSet::has_relationship(
            RelationshipDirection::Parent,
            relationship_type.map(String::from),
            child_plan,
        ))
    }

    /// Translate a HasParent relationship query.
    fn translate_has_parent(
        &mut self,
        relationship_type: Option<&str>,
        query: &QueryAst,
    ) -> Result<PlanSet, TranslateError> {
        let parent_plan = self.translate(query)?;
        Ok(PlanSet::has_relationship(
            RelationshipDirection::Child,
            relationship_type.map(String::from),
            parent_plan,
        ))
    }

    /// Translate the $mine operator.
    fn translate_mine(&self) -> Result<PlanSet, TranslateError> {
        match self.context.current_user {
            Some(user_id) => Ok(PlanSet::owned_by(user_id, PlanSet::Base)),
            None => Err(TranslateError::MineRequiresContext),
        }
    }

    /// Translate a DURING temporal query.
    fn translate_during(
        &mut self,
        from: i64,
        to: i64,
        query: &QueryAst,
    ) -> Result<PlanSet, TranslateError> {
        if from >= to {
            return Err(TranslateError::InvalidTemporalRange { from, to });
        }
        let inner = self.translate(query)?;
        Ok(PlanSet::during(from, to, inner))
    }

    /// Translate an aggregate query.
    fn translate_aggregate(
        &mut self,
        source: &QueryAst,
        spec: &AggregateSpec,
    ) -> Result<PlanSet, TranslateError> {
        let source_plan = self.translate(source)?;

        let selections: Vec<Selection> = spec
            .select
            .iter()
            .map(|s| self.translate_selection(s))
            .collect();

        let group_by: Vec<GroupByExpr> = spec
            .group_by
            .iter()
            .map(|g| self.translate_group_by(g))
            .collect();

        Ok(PlanSet::aggregate(source_plan, selections, group_by))
    }

    /// Translate an AST selection to a plan selection.
    fn translate_selection(&self, sel: &AstSelection) -> Selection {
        Selection {
            op: self.translate_aggregate_op(sel.op),
            component: sel.component.clone(),
            property: PropertyPath::new(sel.property.segments.clone()),
            alias: sel.alias.clone(),
        }
    }

    /// Translate an AST group by expression to a plan group by expression.
    fn translate_group_by(&self, group: &AstGroupByExpr) -> GroupByExpr {
        GroupByExpr {
            component: group.component.clone(),
            property: PropertyPath::new(group.property.segments.clone()),
        }
    }

    /// Translate an AST aggregate operation to a plan aggregate operation.
    fn translate_aggregate_op(&self, op: AstAggregateOp) -> AggregateOp {
        match op {
            AstAggregateOp::Count => AggregateOp::Count,
            AstAggregateOp::Sum => AggregateOp::Sum,
            AstAggregateOp::Avg => AggregateOp::Avg,
            AstAggregateOp::Min => AggregateOp::Min,
            AstAggregateOp::Max => AggregateOp::Max,
            AstAggregateOp::First => AggregateOp::First,
            AstAggregateOp::Last => AggregateOp::Last,
        }
    }

    /// Translate a component predicate to a plan predicate.
    fn translate_predicate(&self, pred: &ComponentPredicate) -> Result<Predicate, TranslateError> {
        let path = PropertyPath::new(pred.path.segments.clone());
        self.translate_property_predicate(&path, &pred.predicate)
    }

    /// Translate a property predicate to a plan predicate.
    fn translate_property_predicate(
        &self,
        path: &PropertyPath,
        pred: &PropertyPredicate,
    ) -> Result<Predicate, TranslateError> {
        match pred {
            PropertyPredicate::Equal(v) => {
                Ok(Predicate::new(path.clone(), PredicateOp::Eq, json_to_predicate_value(v)?))
            }
            PropertyPredicate::NotEqual(v) => {
                Ok(Predicate::new(path.clone(), PredicateOp::Neq, json_to_predicate_value(v)?))
            }
            PropertyPredicate::GreaterThan(v) => {
                Ok(Predicate::new(path.clone(), PredicateOp::Gt, json_to_predicate_value(v)?))
            }
            PropertyPredicate::GreaterThanOrEqual(v) => {
                Ok(Predicate::new(path.clone(), PredicateOp::Gte, json_to_predicate_value(v)?))
            }
            PropertyPredicate::LessThan(v) => {
                Ok(Predicate::new(path.clone(), PredicateOp::Lt, json_to_predicate_value(v)?))
            }
            PropertyPredicate::LessThanOrEqual(v) => {
                Ok(Predicate::new(path.clone(), PredicateOp::Lte, json_to_predicate_value(v)?))
            }
            PropertyPredicate::In(values) => {
                let pv: Result<Vec<_>, _> = values.iter().map(json_to_predicate_value).collect();
                Ok(Predicate::new(path.clone(), PredicateOp::In, PredicateValue::Array(pv?)))
            }
            PropertyPredicate::NotIn(values) => {
                let pv: Result<Vec<_>, _> = values.iter().map(json_to_predicate_value).collect();
                Ok(Predicate::new(path.clone(), PredicateOp::NotIn, PredicateValue::Array(pv?)))
            }
            PropertyPredicate::ILike(pattern) => {
                Ok(Predicate::new(path.clone(), PredicateOp::ILike, PredicateValue::String(pattern.clone())))
            }
            PropertyPredicate::Regex(pattern) => {
                Ok(Predicate::new(path.clone(), PredicateOp::Regex, PredicateValue::String(pattern.clone())))
            }
            PropertyPredicate::Exists(exists) => {
                Ok(Predicate::new(path.clone(), PredicateOp::Exists, PredicateValue::Bool(*exists)))
            }
            PropertyPredicate::Type(_value_type) => {
                Err(TranslateError::UnsupportedConstruct("$type predicate".to_string()))
            }
            PropertyPredicate::Between { min, max } => {
                let min_val = json_to_predicate_value(min)?;
                let max_val = json_to_predicate_value(max)?;
                Ok(Predicate::new(
                    path.clone(),
                    PredicateOp::Between,
                    PredicateValue::Array(vec![min_val, max_val]),
                ))
            }
            PropertyPredicate::Contains(v) => {
                Ok(Predicate::new(path.clone(), PredicateOp::Contains, json_to_predicate_value(v)?))
            }
            PropertyPredicate::ContainsAll(values) => {
                let pv: Result<Vec<_>, _> = values.iter().map(json_to_predicate_value).collect();
                Ok(Predicate::new(path.clone(), PredicateOp::ContainsAll, PredicateValue::Array(pv?)))
            }
            PropertyPredicate::ContainsAny(values) => {
                let pv: Result<Vec<_>, _> = values.iter().map(json_to_predicate_value).collect();
                Ok(Predicate::new(path.clone(), PredicateOp::ContainsAny, PredicateValue::Array(pv?)))
            }
            PropertyPredicate::Size(size) => {
                Ok(Predicate::new(path.clone(), PredicateOp::Eq, PredicateValue::Integer(*size as i64)))
            }
            PropertyPredicate::And(_) | PropertyPredicate::Or(_) | PropertyPredicate::Not(_) => {
                Err(TranslateError::UnsupportedConstruct(
                    "compound property predicates ($and/$or/$not within property scope)".to_string(),
                ))
            }
        }
    }
}

/// Convert a JSON value to a PredicateValue.
fn json_to_predicate_value(v: &serde_json::Value) -> Result<PredicateValue, TranslateError> {
    match v {
        serde_json::Value::Null => Ok(PredicateValue::Null),
        serde_json::Value::Bool(b) => Ok(PredicateValue::Bool(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(PredicateValue::Integer(i))
            } else if let Some(f) = n.as_f64() {
                Ok(PredicateValue::Float(f))
            } else {
                Err(TranslateError::InvalidPredicateValue(format!(
                    "number out of range: {}",
                    n
                )))
            }
        }
        serde_json::Value::String(s) => Ok(PredicateValue::String(s.clone())),
        serde_json::Value::Array(arr) => {
            let values: Result<Vec<_>, _> = arr.iter().map(json_to_predicate_value).collect();
            Ok(PredicateValue::Array(values?))
        }
        serde_json::Value::Object(_) => Err(TranslateError::InvalidPredicateValue(
            "objects cannot be used as predicate values".to_string(),
        )),
    }
}

/// Convenience function to translate an AST to a plan.
///
/// # Examples
///
/// ```rust
/// use ecsdb_query::ast::QueryAst;
/// use ecsdb_query::plan::translate::translate;
///
/// let ast = QueryAst::component("Position");
/// let plan = translate(&ast).unwrap();
/// ```
pub fn translate(ast: &QueryAst) -> Result<PlanSet, TranslateError> {
    PlanTranslator::new().translate(ast)
}

/// Convenience function to translate an AST to a plan with context.
///
/// # Examples
///
/// ```rust
/// use ecsdb_query::ast::QueryAst;
/// use ecsdb_query::plan::translate::{translate_with_context, TranslateContext};
/// use uuid::Uuid;
///
/// let user_id = Uuid::new_v4();
/// let ast = QueryAst::mine();
/// let ctx = TranslateContext::with_current_user(user_id);
/// let plan = translate_with_context(&ast, ctx).unwrap();
/// ```
pub fn translate_with_context(
    ast: &QueryAst,
    context: TranslateContext,
) -> Result<PlanSet, TranslateError> {
    PlanTranslator::with_context(context).translate(ast)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};
    use serde_json::json;

    #[test]
    fn test_translate_all() {
        let ast = QueryAst::all();
        let plan = translate(&ast).unwrap();
        assert!(matches!(plan, PlanSet::Base));
    }

    #[test]
    fn test_translate_id() {
        let id1 = Uuid::new_v4();
        let id2 = Uuid::new_v4();
        let ast = QueryAst::id(vec![id1, id2]);
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::IdScan(ids) => {
                assert_eq!(ids.len(), 2);
                assert_eq!(ids[0], id1);
                assert_eq!(ids[1], id2);
            }
            _ => panic!("Expected IdScan"),
        }
    }

    #[test]
    fn test_translate_component() {
        let ast = QueryAst::component("Position");
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::ComponentFilter { component, predicates } => {
                assert_eq!(component.name, "Position");
                assert!(predicates.is_empty());
            }
            _ => panic!("Expected ComponentFilter"),
        }
    }

    #[test]
    fn test_translate_component_with_predicates() {
        let pred = ComponentPredicate::simple("x", PropertyPredicate::gt(json!(0)));
        let ast = QueryAst::component_with_predicates("Position", vec![pred]);
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::ComponentFilter { component, predicates } => {
                assert_eq!(component.name, "Position");
                assert_eq!(predicates.len(), 1);
                assert_eq!(predicates[0].path.to_dotted(), "x");
                assert_eq!(predicates[0].op, PredicateOp::Gt);
            }
            _ => panic!("Expected ComponentFilter"),
        }
    }

    #[test]
    fn test_translate_and() {
        let ast = QueryAst::and(vec![
            QueryAst::component("Position"),
            QueryAst::component("Velocity"),
        ]);
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::Intersect(sets) => {
                assert_eq!(sets.len(), 2);
            }
            _ => panic!("Expected Intersect"),
        }
    }

    #[test]
    fn test_translate_and_single() {
        let ast = QueryAst::and(vec![QueryAst::component("Position")]);
        let plan = translate(&ast).unwrap();

        assert!(matches!(plan, PlanSet::ComponentFilter { .. }));
    }

    #[test]
    fn test_translate_and_empty() {
        let ast = QueryAst::and(vec![]);
        let plan = translate(&ast).unwrap();

        assert!(matches!(plan, PlanSet::Base));
    }

    #[test]
    fn test_translate_or() {
        let ast = QueryAst::or(vec![
            QueryAst::component("Player"),
            QueryAst::component("NPC"),
        ]);
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::Union(sets) => {
                assert_eq!(sets.len(), 2);
            }
            _ => panic!("Expected Union"),
        }
    }

    #[test]
    fn test_translate_not() {
        let ast = QueryAst::negate(QueryAst::component("Dead"));
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::Except { left, right } => {
                assert!(matches!(*left, PlanSet::Base));
                assert!(matches!(*right, PlanSet::ComponentFilter { .. }));
            }
            _ => panic!("Expected Except"),
        }
    }

    #[test]
    fn test_translate_has_child() {
        let ast = QueryAst::has_child(QueryAst::component("Weapon"));
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::HasRelationship {
                direction,
                relationship_type,
                ..
            } => {
                assert_eq!(direction, RelationshipDirection::Parent);
                assert!(relationship_type.is_none());
            }
            _ => panic!("Expected HasRelationship"),
        }
    }

    #[test]
    fn test_translate_has_child_with_type() {
        let ast = QueryAst::has_child_of_type("equips", QueryAst::component("Weapon"));
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::HasRelationship {
                direction,
                relationship_type,
                ..
            } => {
                assert_eq!(direction, RelationshipDirection::Parent);
                assert_eq!(relationship_type, Some("equips".to_string()));
            }
            _ => panic!("Expected HasRelationship"),
        }
    }

    #[test]
    fn test_translate_has_parent() {
        let ast = QueryAst::has_parent(QueryAst::component("Player"));
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::HasRelationship { direction, .. } => {
                assert_eq!(direction, RelationshipDirection::Child);
            }
            _ => panic!("Expected HasRelationship"),
        }
    }

    #[test]
    fn test_translate_owned_by() {
        let user_id = Uuid::new_v4();
        let ast = QueryAst::owned_by(user_id);
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::OwnedBy { user_id: uid, inner } => {
                assert_eq!(uid, user_id);
                assert!(matches!(*inner, PlanSet::Base));
            }
            _ => panic!("Expected OwnedBy"),
        }
    }

    #[test]
    fn test_translate_created_by() {
        let user_id = Uuid::new_v4();
        let ast = QueryAst::created_by(user_id);
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::CreatedBy { user_id: uid, .. } => {
                assert_eq!(uid, user_id);
            }
            _ => panic!("Expected CreatedBy"),
        }
    }

    #[test]
    fn test_translate_mine_without_context() {
        let ast = QueryAst::mine();
        let result = translate(&ast);

        assert!(matches!(result, Err(TranslateError::MineRequiresContext)));
    }

    #[test]
    fn test_translate_mine_with_context() {
        let user_id = Uuid::new_v4();
        let ast = QueryAst::mine();
        let ctx = TranslateContext::with_current_user(user_id);
        let plan = translate_with_context(&ast, ctx).unwrap();

        match plan {
            PlanSet::OwnedBy { user_id: uid, .. } => {
                assert_eq!(uid, user_id);
            }
            _ => panic!("Expected OwnedBy"),
        }
    }

    #[test]
    fn test_translate_as_of() {
        let ts = Utc::now();
        let ast = QueryAst::as_of(ts, QueryAst::component("Position"));
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::AsOf { timestamp, inner } => {
                assert_eq!(timestamp, ts.timestamp_millis());
                assert!(matches!(*inner, PlanSet::ComponentFilter { .. }));
            }
            _ => panic!("Expected AsOf"),
        }
    }

    #[test]
    fn test_translate_during() {
        let from = Utc::now() - Duration::hours(1);
        let to = Utc::now();
        let ast = QueryAst::during(from, to, QueryAst::component("Position"));
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::During {
                from: f,
                to: t,
                inner,
            } => {
                assert_eq!(f, from.timestamp_millis());
                assert_eq!(t, to.timestamp_millis());
                assert!(matches!(*inner, PlanSet::ComponentFilter { .. }));
            }
            _ => panic!("Expected During"),
        }
    }

    #[test]
    fn test_translate_during_invalid_range() {
        let from = Utc::now();
        let to = from - Duration::hours(1);
        let ast = QueryAst::during(from, to, QueryAst::component("Position"));
        let result = translate(&ast);

        assert!(matches!(result, Err(TranslateError::InvalidTemporalRange { .. })));
    }

    #[test]
    fn test_translate_changed() {
        let from = Utc::now() - Duration::hours(1);
        let to = Utc::now();
        let ast = QueryAst::changed(from, to, Some(vec!["Position".to_string()]));
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::Changed {
                from: f,
                to: t,
                components,
            } => {
                assert_eq!(f, from.timestamp_millis());
                assert_eq!(t, to.timestamp_millis());
                assert_eq!(components, Some(vec!["Position".to_string()]));
            }
            _ => panic!("Expected Changed"),
        }
    }

    #[test]
    fn test_translate_aggregate() {
        let ast = QueryAst::Aggregate {
            source: Box::new(QueryAst::component("Score")),
            spec: AggregateSpec {
                select: vec![AstSelection::sum("Score", "points")],
                group_by: vec![AstGroupByExpr::new("Player", "team")],
                having: None,
                order_by: vec![],
                limit: None,
            },
        };
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::Aggregate {
                selections,
                group_by,
                ..
            } => {
                assert_eq!(selections.len(), 1);
                assert_eq!(selections[0].op, AggregateOp::Sum);
                assert_eq!(group_by.len(), 1);
                assert_eq!(group_by[0].component, "Player");
            }
            _ => panic!("Expected Aggregate"),
        }
    }

    #[test]
    fn test_translate_predicate_equal() {
        let pred = ComponentPredicate::simple("name", PropertyPredicate::eq(json!("test")));
        let ast = QueryAst::component_with_predicates("Player", vec![pred]);
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::ComponentFilter { predicates, .. } => {
                assert_eq!(predicates[0].op, PredicateOp::Eq);
                assert_eq!(predicates[0].value, PredicateValue::String("test".to_string()));
            }
            _ => panic!("Expected ComponentFilter"),
        }
    }

    #[test]
    fn test_translate_predicate_in() {
        let pred = ComponentPredicate::simple(
            "status",
            PropertyPredicate::in_values(vec![json!("active"), json!("pending")]),
        );
        let ast = QueryAst::component_with_predicates("Task", vec![pred]);
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::ComponentFilter { predicates, .. } => {
                assert_eq!(predicates[0].op, PredicateOp::In);
                match &predicates[0].value {
                    PredicateValue::Array(arr) => {
                        assert_eq!(arr.len(), 2);
                    }
                    _ => panic!("Expected Array"),
                }
            }
            _ => panic!("Expected ComponentFilter"),
        }
    }

    #[test]
    fn test_translate_predicate_between() {
        let pred = ComponentPredicate::simple("score", PropertyPredicate::between(json!(0), json!(100)));
        let ast = QueryAst::component_with_predicates("Player", vec![pred]);
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::ComponentFilter { predicates, .. } => {
                assert_eq!(predicates[0].op, PredicateOp::Between);
                match &predicates[0].value {
                    PredicateValue::Array(arr) => {
                        assert_eq!(arr.len(), 2);
                        assert_eq!(arr[0], PredicateValue::Integer(0));
                        assert_eq!(arr[1], PredicateValue::Integer(100));
                    }
                    _ => panic!("Expected Array"),
                }
            }
            _ => panic!("Expected ComponentFilter"),
        }
    }

    #[test]
    fn test_translate_predicate_ilike() {
        let pred = ComponentPredicate::simple("name", PropertyPredicate::ilike("john%"));
        let ast = QueryAst::component_with_predicates("Player", vec![pred]);
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::ComponentFilter { predicates, .. } => {
                assert_eq!(predicates[0].op, PredicateOp::ILike);
                assert_eq!(predicates[0].value, PredicateValue::String("john%".to_string()));
            }
            _ => panic!("Expected ComponentFilter"),
        }
    }

    #[test]
    fn test_translate_predicate_exists() {
        let pred = ComponentPredicate::simple("optional", PropertyPredicate::exists(true));
        let ast = QueryAst::component_with_predicates("Config", vec![pred]);
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::ComponentFilter { predicates, .. } => {
                assert_eq!(predicates[0].op, PredicateOp::Exists);
                assert_eq!(predicates[0].value, PredicateValue::Bool(true));
            }
            _ => panic!("Expected ComponentFilter"),
        }
    }

    #[test]
    fn test_translate_predicate_contains() {
        let pred = ComponentPredicate::simple("tags", PropertyPredicate::contains(json!("featured")));
        let ast = QueryAst::component_with_predicates("Article", vec![pred]);
        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::ComponentFilter { predicates, .. } => {
                assert_eq!(predicates[0].op, PredicateOp::Contains);
            }
            _ => panic!("Expected ComponentFilter"),
        }
    }

    #[test]
    fn test_translate_complex_query() {
        let ts = Utc::now() - Duration::hours(1);
        let pred = ComponentPredicate::simple("x", PropertyPredicate::gt(json!(0)));

        let ast = QueryAst::as_of(
            ts,
            QueryAst::and(vec![
                QueryAst::component_with_predicates("Position", vec![pred]),
                QueryAst::negate(QueryAst::component("Dead")),
            ]),
        );

        let plan = translate(&ast).unwrap();

        match plan {
            PlanSet::AsOf { inner, .. } => {
                assert!(matches!(*inner, PlanSet::Intersect(_)));
            }
            _ => panic!("Expected AsOf"),
        }
    }

    #[test]
    fn test_json_to_predicate_value_null() {
        let v = json_to_predicate_value(&json!(null)).unwrap();
        assert_eq!(v, PredicateValue::Null);
    }

    #[test]
    fn test_json_to_predicate_value_bool() {
        let v = json_to_predicate_value(&json!(true)).unwrap();
        assert_eq!(v, PredicateValue::Bool(true));
    }

    #[test]
    fn test_json_to_predicate_value_integer() {
        let v = json_to_predicate_value(&json!(42)).unwrap();
        assert_eq!(v, PredicateValue::Integer(42));
    }

    #[test]
    fn test_json_to_predicate_value_float() {
        let v = json_to_predicate_value(&json!(3.14)).unwrap();
        assert_eq!(v, PredicateValue::Float(3.14));
    }

    #[test]
    fn test_json_to_predicate_value_string() {
        let v = json_to_predicate_value(&json!("hello")).unwrap();
        assert_eq!(v, PredicateValue::String("hello".to_string()));
    }

    #[test]
    fn test_json_to_predicate_value_array() {
        let v = json_to_predicate_value(&json!([1, 2, 3])).unwrap();
        match v {
            PredicateValue::Array(arr) => {
                assert_eq!(arr.len(), 3);
                assert_eq!(arr[0], PredicateValue::Integer(1));
            }
            _ => panic!("Expected Array"),
        }
    }

    #[test]
    fn test_json_to_predicate_value_object_error() {
        let result = json_to_predicate_value(&json!({"key": "value"}));
        assert!(matches!(result, Err(TranslateError::InvalidPredicateValue(_))));
    }
}
