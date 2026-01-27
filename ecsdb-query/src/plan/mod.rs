//! Query plan types for the ECSdb query planner.
//!
//! This module defines the logical query plan representation that bridges
//! the gap between parsed AST and physical execution. The `PlanSet` enum
//! represents different ways to produce a set of entities.
//!
//! # Overview
//!
//! Query planning transforms a `QueryAst` into a `PlanSet` tree, which can
//! then be optimized and executed. Each `PlanSet` variant describes a
//! specific operation for producing entity sets.
//!
//! # Examples
//!
//! ```rust
//! use ecsdb_query::plan::{PlanSet, ComponentRef};
//!
//! // Simple component filter
//! let plan = PlanSet::component_filter(
//!     ComponentRef::new("Position"),
//!     vec![],
//! );
//!
//! // Intersection of two component filters (AND)
//! let plan = PlanSet::intersect(vec![
//!     PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
//!     PlanSet::component_filter(ComponentRef::new("Velocity"), vec![]),
//! ]);
//! ```

pub mod expression;
pub mod schema;
pub mod translate;
mod transform;
pub mod validate;
mod visitor;

pub use transform::{
    ComposedTransformer, FlattenSetOps, IdentityTransformer, PlanTransformer, SimplifySingleElement,
};
pub use visitor::{ComponentCollector, NodeCounter, PlanVisitor, walk_plan};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Represents a set of entities in the logical query plan.
///
/// Each variant describes how to produce that set of entities.
/// Plans form a tree structure that can be traversed and transformed.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum PlanSet {
    /// All entities in the database (full table scan).
    Base,

    /// Direct lookup by entity IDs.
    IdScan(Vec<Uuid>),

    /// Filter entities by component presence and predicates.
    ComponentFilter {
        /// Component type to filter on.
        component: ComponentRef,
        /// Predicates to apply to component properties.
        predicates: Vec<Predicate>,
    },

    /// Union of multiple sets (OR semantics).
    Union(Vec<Box<PlanSet>>),

    /// Intersection of multiple sets (AND semantics).
    Intersect(Vec<Box<PlanSet>>),

    /// Set difference (left - right).
    Except {
        /// Left operand.
        left: Box<PlanSet>,
        /// Right operand (to subtract).
        right: Box<PlanSet>,
    },

    /// Entities with specific relationship.
    HasRelationship {
        /// Direction of the relationship traversal.
        direction: RelationshipDirection,
        /// Type of relationship to traverse (None = any type).
        relationship_type: Option<String>,
        /// Child set to match against.
        child_set: Box<PlanSet>,
    },

    /// Point-in-time temporal query.
    AsOf {
        /// Timestamp to query at (Unix milliseconds).
        timestamp: i64,
        /// Inner plan to execute at that time.
        inner: Box<PlanSet>,
    },

    /// Range temporal query.
    During {
        /// Start of time range (inclusive, Unix milliseconds).
        from: i64,
        /// End of time range (exclusive, Unix milliseconds).
        to: i64,
        /// Inner plan to execute over range.
        inner: Box<PlanSet>,
    },

    /// Aggregation with optional grouping.
    Aggregate {
        /// Source set to aggregate over.
        source: Box<PlanSet>,
        /// Selection expressions (aggregates and scalars).
        selections: Vec<Selection>,
        /// Group by expressions.
        group_by: Vec<GroupByExpr>,
    },

    /// Filter by owner user ID.
    OwnedBy {
        /// User ID to filter by.
        user_id: Uuid,
        /// Inner plan to filter.
        inner: Box<PlanSet>,
    },

    /// Filter by creator user ID.
    CreatedBy {
        /// User ID to filter by.
        user_id: Uuid,
        /// Inner plan to filter.
        inner: Box<PlanSet>,
    },

    /// Entities that changed within a time range.
    Changed {
        /// Start of time range (Unix milliseconds).
        from: i64,
        /// End of time range (Unix milliseconds).
        to: i64,
        /// Optional component types to check for changes.
        components: Option<Vec<String>>,
    },

    /// General expression-based filter.
    ///
    /// Filters the input set using an IrExpression condition.
    /// Used for predicates that span multiple components or
    /// complex conditions that can't be pushed to ComponentFilter.
    Filter {
        /// The source set to filter.
        source: Box<PlanSet>,
        /// The filter condition (must evaluate to boolean).
        condition: expression::IrExpression,
    },

    /// Index scan with explicit index selection.
    ///
    /// This variant is produced by the index selection optimization rule.
    /// It contains the selected index and separates predicates into
    /// those that can be pushed to the index vs residual predicates.
    IndexScan {
        /// Component type to scan.
        component: ComponentRef,
        /// Selected index name (None = table scan).
        index: Option<String>,
        /// Predicates that can be evaluated using the index.
        index_predicates: Vec<Predicate>,
        /// Predicates that must be evaluated after index lookup.
        residual_predicates: Vec<Predicate>,
        /// Estimated cost for this access path.
        estimated_cost: f64,
    },
}

impl PlanSet {
    /// Create a new base scan (all entities).
    pub fn base() -> Self {
        PlanSet::Base
    }

    /// Create an ID scan for specific entities.
    pub fn id_scan(ids: Vec<Uuid>) -> Self {
        PlanSet::IdScan(ids)
    }

    /// Create a component filter.
    pub fn component_filter(component: ComponentRef, predicates: Vec<Predicate>) -> Self {
        PlanSet::ComponentFilter {
            component,
            predicates,
        }
    }

    /// Create a union of sets (OR semantics).
    pub fn union(sets: Vec<PlanSet>) -> Self {
        PlanSet::Union(sets.into_iter().map(Box::new).collect())
    }

    /// Create an intersection of sets (AND semantics).
    pub fn intersect(sets: Vec<PlanSet>) -> Self {
        PlanSet::Intersect(sets.into_iter().map(Box::new).collect())
    }

    /// Create a set difference (left - right).
    pub fn except(left: PlanSet, right: PlanSet) -> Self {
        PlanSet::Except {
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    /// Create a relationship filter.
    pub fn has_relationship(
        direction: RelationshipDirection,
        relationship_type: Option<String>,
        child_set: PlanSet,
    ) -> Self {
        PlanSet::HasRelationship {
            direction,
            relationship_type,
            child_set: Box::new(child_set),
        }
    }

    /// Create a point-in-time temporal query.
    pub fn as_of(timestamp: i64, inner: PlanSet) -> Self {
        PlanSet::AsOf {
            timestamp,
            inner: Box::new(inner),
        }
    }

    /// Create a range temporal query.
    pub fn during(from: i64, to: i64, inner: PlanSet) -> Self {
        PlanSet::During {
            from,
            to,
            inner: Box::new(inner),
        }
    }

    /// Create an aggregation plan.
    pub fn aggregate(
        source: PlanSet,
        selections: Vec<Selection>,
        group_by: Vec<GroupByExpr>,
    ) -> Self {
        PlanSet::Aggregate {
            source: Box::new(source),
            selections,
            group_by,
        }
    }

    /// Create an owned-by filter.
    pub fn owned_by(user_id: Uuid, inner: PlanSet) -> Self {
        PlanSet::OwnedBy {
            user_id,
            inner: Box::new(inner),
        }
    }

    /// Create a created-by filter.
    pub fn created_by(user_id: Uuid, inner: PlanSet) -> Self {
        PlanSet::CreatedBy {
            user_id,
            inner: Box::new(inner),
        }
    }

    /// Create a changed filter.
    pub fn changed(from: i64, to: i64, components: Option<Vec<String>>) -> Self {
        PlanSet::Changed {
            from,
            to,
            components,
        }
    }

    /// Create a general expression filter.
    pub fn filter(source: PlanSet, condition: expression::IrExpression) -> Self {
        PlanSet::Filter {
            source: Box::new(source),
            condition,
        }
    }

    /// Create an index scan.
    pub fn index_scan(
        component: ComponentRef,
        index: Option<String>,
        index_predicates: Vec<Predicate>,
        residual_predicates: Vec<Predicate>,
        estimated_cost: f64,
    ) -> Self {
        PlanSet::IndexScan {
            component,
            index,
            index_predicates,
            residual_predicates,
            estimated_cost,
        }
    }

    /// Check if this is a leaf node (no child plans).
    pub fn is_leaf(&self) -> bool {
        matches!(
            self,
            PlanSet::Base | PlanSet::IdScan(_) | PlanSet::Changed { .. } | PlanSet::IndexScan { .. }
        )
    }

    /// Get child plan sets for tree traversal.
    pub fn children(&self) -> Vec<&PlanSet> {
        match self {
            PlanSet::Base | PlanSet::IdScan(_) | PlanSet::Changed { .. } => vec![],
            PlanSet::ComponentFilter { .. } | PlanSet::IndexScan { .. } => vec![],
            PlanSet::Union(sets) | PlanSet::Intersect(sets) => {
                sets.iter().map(|s| s.as_ref()).collect()
            }
            PlanSet::Except { left, right } => vec![left.as_ref(), right.as_ref()],
            PlanSet::HasRelationship { child_set, .. } => vec![child_set.as_ref()],
            PlanSet::AsOf { inner, .. }
            | PlanSet::During { inner, .. }
            | PlanSet::OwnedBy { inner, .. }
            | PlanSet::CreatedBy { inner, .. } => vec![inner.as_ref()],
            PlanSet::Aggregate { source, .. } => vec![source.as_ref()],
            PlanSet::Filter { source, .. } => vec![source.as_ref()],
        }
    }

    /// Get mutable child plan sets.
    pub fn children_mut(&mut self) -> Vec<&mut PlanSet> {
        match self {
            PlanSet::Base | PlanSet::IdScan(_) | PlanSet::Changed { .. } => vec![],
            PlanSet::ComponentFilter { .. } | PlanSet::IndexScan { .. } => vec![],
            PlanSet::Union(sets) | PlanSet::Intersect(sets) => {
                sets.iter_mut().map(|s| s.as_mut()).collect()
            }
            PlanSet::Except { left, right } => vec![left.as_mut(), right.as_mut()],
            PlanSet::HasRelationship { child_set, .. } => vec![child_set.as_mut()],
            PlanSet::AsOf { inner, .. }
            | PlanSet::During { inner, .. }
            | PlanSet::OwnedBy { inner, .. }
            | PlanSet::CreatedBy { inner, .. } => vec![inner.as_mut()],
            PlanSet::Aggregate { source, .. } => vec![source.as_mut()],
            PlanSet::Filter { source, .. } => vec![source.as_mut()],
        }
    }

    /// Count total nodes in the plan tree.
    pub fn node_count(&self) -> usize {
        1 + self.children().iter().map(|c| c.node_count()).sum::<usize>()
    }

    /// Get the depth of the plan tree.
    pub fn depth(&self) -> usize {
        1 + self
            .children()
            .iter()
            .map(|c| c.depth())
            .max()
            .unwrap_or(0)
    }
}

/// Reference to a component type in a plan.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ComponentRef {
    /// Component type name.
    pub name: String,
    /// Optional alias for the component in the query.
    pub alias: Option<String>,
}

impl ComponentRef {
    /// Create a new component reference.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            alias: None,
        }
    }

    /// Add an alias to this component reference.
    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.alias = Some(alias.into());
        self
    }

    /// Get the effective name (alias if present, otherwise name).
    pub fn effective_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

/// Predicate for filtering entities.
///
/// Predicates are evaluated against component properties to determine
/// which entities match a query.
#[derive(Debug, Clone, PartialEq)]
pub struct Predicate {
    /// Property path to evaluate.
    pub path: PropertyPath,
    /// Comparison operator.
    pub op: PredicateOp,
    /// Value to compare against.
    pub value: PredicateValue,
}

impl Predicate {
    /// Create a new predicate.
    pub fn new(path: PropertyPath, op: PredicateOp, value: PredicateValue) -> Self {
        Self { path, op, value }
    }

    /// Create an equality predicate.
    pub fn eq(path: impl Into<PropertyPath>, value: impl Into<PredicateValue>) -> Self {
        Self::new(path.into(), PredicateOp::Eq, value.into())
    }

    /// Create a not-equal predicate.
    pub fn neq(path: impl Into<PropertyPath>, value: impl Into<PredicateValue>) -> Self {
        Self::new(path.into(), PredicateOp::Neq, value.into())
    }

    /// Create a greater-than predicate.
    pub fn gt(path: impl Into<PropertyPath>, value: impl Into<PredicateValue>) -> Self {
        Self::new(path.into(), PredicateOp::Gt, value.into())
    }

    /// Create a greater-than-or-equal predicate.
    pub fn gte(path: impl Into<PropertyPath>, value: impl Into<PredicateValue>) -> Self {
        Self::new(path.into(), PredicateOp::Gte, value.into())
    }

    /// Create a less-than predicate.
    pub fn lt(path: impl Into<PropertyPath>, value: impl Into<PredicateValue>) -> Self {
        Self::new(path.into(), PredicateOp::Lt, value.into())
    }

    /// Create a less-than-or-equal predicate.
    pub fn lte(path: impl Into<PropertyPath>, value: impl Into<PredicateValue>) -> Self {
        Self::new(path.into(), PredicateOp::Lte, value.into())
    }

    /// Create an "in" predicate.
    pub fn in_values(path: impl Into<PropertyPath>, values: Vec<PredicateValue>) -> Self {
        Self::new(path.into(), PredicateOp::In, PredicateValue::Array(values))
    }
}

/// Property path for predicate evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PropertyPath {
    /// Path segments (e.g., ["nested", "field"]).
    pub segments: Vec<String>,
}

impl PropertyPath {
    /// Create a new property path.
    pub fn new(segments: Vec<String>) -> Self {
        Self { segments }
    }

    /// Create a single-segment path.
    pub fn single(name: impl Into<String>) -> Self {
        Self {
            segments: vec![name.into()],
        }
    }

    /// Parse a dotted path string.
    pub fn from_dotted(path: &str) -> Self {
        Self {
            segments: path.split('.').map(String::from).collect(),
        }
    }

    /// Convert to dotted string representation.
    pub fn to_dotted(&self) -> String {
        self.segments.join(".")
    }

    /// Check if path is empty.
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }
}

impl From<&str> for PropertyPath {
    fn from(s: &str) -> Self {
        PropertyPath::from_dotted(s)
    }
}

impl From<String> for PropertyPath {
    fn from(s: String) -> Self {
        PropertyPath::from_dotted(&s)
    }
}

/// Predicate comparison operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PredicateOp {
    /// Equal.
    Eq,
    /// Not equal.
    Neq,
    /// Greater than.
    Gt,
    /// Greater than or equal.
    Gte,
    /// Less than.
    Lt,
    /// Less than or equal.
    Lte,
    /// Value is in set.
    In,
    /// Value is not in set.
    NotIn,
    /// Case-insensitive like.
    ILike,
    /// Regular expression match.
    Regex,
    /// Property exists.
    Exists,
    /// Array contains value.
    Contains,
    /// Array contains all values.
    ContainsAll,
    /// Array contains any value.
    ContainsAny,
    /// Value is between bounds.
    Between,
}

/// Value for predicate comparison.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PredicateValue {
    /// Null value.
    Null,
    /// Boolean value.
    Bool(bool),
    /// Integer value.
    Integer(i64),
    /// Float value.
    Float(f64),
    /// String value.
    String(String),
    /// Array of values.
    Array(Vec<PredicateValue>),
}

impl From<bool> for PredicateValue {
    fn from(v: bool) -> Self {
        PredicateValue::Bool(v)
    }
}

impl From<i64> for PredicateValue {
    fn from(v: i64) -> Self {
        PredicateValue::Integer(v)
    }
}

impl From<i32> for PredicateValue {
    fn from(v: i32) -> Self {
        PredicateValue::Integer(v as i64)
    }
}

impl From<f64> for PredicateValue {
    fn from(v: f64) -> Self {
        PredicateValue::Float(v)
    }
}

impl From<&str> for PredicateValue {
    fn from(v: &str) -> Self {
        PredicateValue::String(v.to_string())
    }
}

impl From<String> for PredicateValue {
    fn from(v: String) -> Self {
        PredicateValue::String(v)
    }
}

/// Direction for relationship traversal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RelationshipDirection {
    /// Entity is parent (looking for children).
    Parent,
    /// Entity is child (looking for parent).
    Child,
    /// Either direction.
    Any,
}

/// Selection expression in aggregate queries.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    /// The aggregate operation.
    pub op: AggregateOp,
    /// Component and property to aggregate.
    pub component: String,
    /// Property path.
    pub property: PropertyPath,
    /// Optional alias for the result.
    pub alias: Option<String>,
}

impl Selection {
    /// Create a new selection.
    pub fn new(
        op: AggregateOp,
        component: impl Into<String>,
        property: impl Into<PropertyPath>,
    ) -> Self {
        Self {
            op,
            component: component.into(),
            property: property.into(),
            alias: None,
        }
    }

    /// Add an alias to this selection.
    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.alias = Some(alias.into());
        self
    }

    /// Create a COUNT selection.
    pub fn count(component: impl Into<String>) -> Self {
        Self {
            op: AggregateOp::Count,
            component: component.into(),
            property: PropertyPath::new(vec![]),
            alias: None,
        }
    }

    /// Create a SUM selection.
    pub fn sum(component: impl Into<String>, property: impl Into<PropertyPath>) -> Self {
        Self::new(AggregateOp::Sum, component, property)
    }

    /// Create an AVG selection.
    pub fn avg(component: impl Into<String>, property: impl Into<PropertyPath>) -> Self {
        Self::new(AggregateOp::Avg, component, property)
    }

    /// Create a MIN selection.
    pub fn min(component: impl Into<String>, property: impl Into<PropertyPath>) -> Self {
        Self::new(AggregateOp::Min, component, property)
    }

    /// Create a MAX selection.
    pub fn max(component: impl Into<String>, property: impl Into<PropertyPath>) -> Self {
        Self::new(AggregateOp::Max, component, property)
    }
}

/// Aggregate operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AggregateOp {
    /// Count entities/values.
    Count,
    /// Sum of values.
    Sum,
    /// Average of values.
    Avg,
    /// Minimum value.
    Min,
    /// Maximum value.
    Max,
    /// First value in group.
    First,
    /// Last value in group.
    Last,
}

/// Group by expression in aggregate queries.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupByExpr {
    /// Component name.
    pub component: String,
    /// Property path to group by.
    pub property: PropertyPath,
}

impl GroupByExpr {
    /// Create a new group by expression.
    pub fn new(component: impl Into<String>, property: impl Into<PropertyPath>) -> Self {
        Self {
            component: component.into(),
            property: property.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_plan_base() {
        let plan = PlanSet::base();
        assert!(plan.is_leaf());
        assert!(plan.children().is_empty());
        assert_eq!(plan.node_count(), 1);
        assert_eq!(plan.depth(), 1);
    }

    #[test]
    fn test_plan_id_scan() {
        let id1 = Uuid::new_v4();
        let id2 = Uuid::new_v4();
        let plan = PlanSet::id_scan(vec![id1, id2]);

        assert!(plan.is_leaf());
        match plan {
            PlanSet::IdScan(ids) => {
                assert_eq!(ids.len(), 2);
                assert_eq!(ids[0], id1);
            }
            _ => panic!("Expected IdScan"),
        }
    }

    #[test]
    fn test_plan_component_filter() {
        let plan = PlanSet::component_filter(ComponentRef::new("Position"), vec![]);

        assert!(!plan.is_leaf());
        assert!(plan.children().is_empty());
        match plan {
            PlanSet::ComponentFilter {
                component,
                predicates,
            } => {
                assert_eq!(component.name, "Position");
                assert!(predicates.is_empty());
            }
            _ => panic!("Expected ComponentFilter"),
        }
    }

    #[test]
    fn test_plan_component_filter_with_predicates() {
        let pred = Predicate::gt("x", 0i64);
        let plan = PlanSet::component_filter(ComponentRef::new("Position"), vec![pred]);

        match plan {
            PlanSet::ComponentFilter { predicates, .. } => {
                assert_eq!(predicates.len(), 1);
                assert_eq!(predicates[0].op, PredicateOp::Gt);
            }
            _ => panic!("Expected ComponentFilter"),
        }
    }

    #[test]
    fn test_plan_union() {
        let plan = PlanSet::union(vec![
            PlanSet::component_filter(ComponentRef::new("Player"), vec![]),
            PlanSet::component_filter(ComponentRef::new("NPC"), vec![]),
        ]);

        assert!(!plan.is_leaf());
        assert_eq!(plan.children().len(), 2);
        assert_eq!(plan.node_count(), 3);
    }

    #[test]
    fn test_plan_intersect() {
        let plan = PlanSet::intersect(vec![
            PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
            PlanSet::component_filter(ComponentRef::new("Velocity"), vec![]),
        ]);

        assert!(!plan.is_leaf());
        assert_eq!(plan.children().len(), 2);
        assert_eq!(plan.node_count(), 3);
        assert_eq!(plan.depth(), 2);
    }

    #[test]
    fn test_plan_except() {
        let plan = PlanSet::except(
            PlanSet::component_filter(ComponentRef::new("Entity"), vec![]),
            PlanSet::component_filter(ComponentRef::new("Dead"), vec![]),
        );

        assert!(!plan.is_leaf());
        assert_eq!(plan.children().len(), 2);
    }

    #[test]
    fn test_plan_has_relationship() {
        let plan = PlanSet::has_relationship(
            RelationshipDirection::Parent,
            Some("contains".to_string()),
            PlanSet::component_filter(ComponentRef::new("Item"), vec![]),
        );

        assert_eq!(plan.children().len(), 1);
        match plan {
            PlanSet::HasRelationship {
                direction,
                relationship_type,
                ..
            } => {
                assert_eq!(direction, RelationshipDirection::Parent);
                assert_eq!(relationship_type, Some("contains".to_string()));
            }
            _ => panic!("Expected HasRelationship"),
        }
    }

    #[test]
    fn test_plan_as_of() {
        let plan = PlanSet::as_of(
            1000,
            PlanSet::component_filter(ComponentRef::new("Health"), vec![]),
        );

        assert_eq!(plan.children().len(), 1);
        match plan {
            PlanSet::AsOf { timestamp, .. } => {
                assert_eq!(timestamp, 1000);
            }
            _ => panic!("Expected AsOf"),
        }
    }

    #[test]
    fn test_plan_during() {
        let plan = PlanSet::during(
            1000,
            2000,
            PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
        );

        assert_eq!(plan.children().len(), 1);
        match plan {
            PlanSet::During { from, to, .. } => {
                assert_eq!(from, 1000);
                assert_eq!(to, 2000);
            }
            _ => panic!("Expected During"),
        }
    }

    #[test]
    fn test_plan_aggregate() {
        let plan = PlanSet::aggregate(
            PlanSet::component_filter(ComponentRef::new("Score"), vec![]),
            vec![Selection::sum("Score", "points")],
            vec![GroupByExpr::new("Player", "team")],
        );

        assert_eq!(plan.children().len(), 1);
        match plan {
            PlanSet::Aggregate {
                selections,
                group_by,
                ..
            } => {
                assert_eq!(selections.len(), 1);
                assert_eq!(group_by.len(), 1);
            }
            _ => panic!("Expected Aggregate"),
        }
    }

    #[test]
    fn test_plan_owned_by() {
        let user_id = Uuid::new_v4();
        let plan = PlanSet::owned_by(user_id, PlanSet::base());

        assert_eq!(plan.children().len(), 1);
        match plan {
            PlanSet::OwnedBy {
                user_id: uid,
                inner,
            } => {
                assert_eq!(uid, user_id);
                assert!(matches!(*inner, PlanSet::Base));
            }
            _ => panic!("Expected OwnedBy"),
        }
    }

    #[test]
    fn test_plan_changed() {
        let plan = PlanSet::changed(1000, 2000, Some(vec!["Position".to_string()]));

        assert!(plan.is_leaf());
        match plan {
            PlanSet::Changed {
                from,
                to,
                components,
            } => {
                assert_eq!(from, 1000);
                assert_eq!(to, 2000);
                assert_eq!(components, Some(vec!["Position".to_string()]));
            }
            _ => panic!("Expected Changed"),
        }
    }

    #[test]
    fn test_plan_nested() {
        let plan = PlanSet::as_of(
            1000,
            PlanSet::intersect(vec![
                PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
                PlanSet::except(
                    PlanSet::component_filter(ComponentRef::new("Entity"), vec![]),
                    PlanSet::component_filter(ComponentRef::new("Dead"), vec![]),
                ),
            ]),
        );

        assert_eq!(plan.node_count(), 6);
        assert_eq!(plan.depth(), 4);
    }

    #[test]
    fn test_component_ref_new() {
        let comp = ComponentRef::new("Position");
        assert_eq!(comp.name, "Position");
        assert!(comp.alias.is_none());
        assert_eq!(comp.effective_name(), "Position");
    }

    #[test]
    fn test_component_ref_with_alias() {
        let comp = ComponentRef::new("Position").with_alias("pos");
        assert_eq!(comp.name, "Position");
        assert_eq!(comp.alias, Some("pos".to_string()));
        assert_eq!(comp.effective_name(), "pos");
    }

    #[test]
    fn test_property_path_single() {
        let path = PropertyPath::single("x");
        assert_eq!(path.segments, vec!["x"]);
        assert_eq!(path.to_dotted(), "x");
    }

    #[test]
    fn test_property_path_from_dotted() {
        let path = PropertyPath::from_dotted("nested.field.value");
        assert_eq!(path.segments, vec!["nested", "field", "value"]);
        assert_eq!(path.to_dotted(), "nested.field.value");
    }

    #[test]
    fn test_property_path_from_str() {
        let path: PropertyPath = "a.b.c".into();
        assert_eq!(path.segments, vec!["a", "b", "c"]);
    }

    #[test]
    fn test_predicate_eq() {
        let pred = Predicate::eq("x", 100i64);
        assert_eq!(pred.path.to_dotted(), "x");
        assert_eq!(pred.op, PredicateOp::Eq);
        assert_eq!(pred.value, PredicateValue::Integer(100));
    }

    #[test]
    fn test_predicate_gt() {
        let pred = Predicate::gt("health", 0i64);
        assert_eq!(pred.op, PredicateOp::Gt);
    }

    #[test]
    fn test_predicate_in_values() {
        let pred = Predicate::in_values(
            "status",
            vec![
                PredicateValue::String("active".to_string()),
                PredicateValue::String("pending".to_string()),
            ],
        );
        assert_eq!(pred.op, PredicateOp::In);
        match pred.value {
            PredicateValue::Array(values) => {
                assert_eq!(values.len(), 2);
            }
            _ => panic!("Expected Array"),
        }
    }

    #[test]
    fn test_predicate_value_from() {
        assert_eq!(PredicateValue::from(true), PredicateValue::Bool(true));
        assert_eq!(PredicateValue::from(42i64), PredicateValue::Integer(42));
        assert_eq!(PredicateValue::from(3.14f64), PredicateValue::Float(3.14));
        assert_eq!(
            PredicateValue::from("hello"),
            PredicateValue::String("hello".to_string())
        );
    }

    #[test]
    fn test_selection_count() {
        let sel = Selection::count("Player");
        assert_eq!(sel.op, AggregateOp::Count);
        assert_eq!(sel.component, "Player");
        assert!(sel.property.is_empty());
    }

    #[test]
    fn test_selection_with_alias() {
        let sel = Selection::sum("Score", "points").with_alias("total_points");
        assert_eq!(sel.alias, Some("total_points".to_string()));
    }

    #[test]
    fn test_group_by_expr() {
        let expr = GroupByExpr::new("Player", "team");
        assert_eq!(expr.component, "Player");
        assert_eq!(expr.property.to_dotted(), "team");
    }

    #[test]
    fn test_children_mut() {
        let mut plan = PlanSet::intersect(vec![
            PlanSet::component_filter(ComponentRef::new("A"), vec![]),
            PlanSet::component_filter(ComponentRef::new("B"), vec![]),
        ]);

        let children = plan.children_mut();
        assert_eq!(children.len(), 2);
    }
}
