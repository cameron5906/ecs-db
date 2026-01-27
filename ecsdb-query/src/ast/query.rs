//! QueryAst enum definition for Nebula.Queries.
//!
//! This module defines the abstract syntax tree representation for queries,
//! including all logical operators, component filters, relationship traversals,
//! ownership filters, temporal operators, and aggregations.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::aggregate::AggregateSpec;
use super::predicate::PropertyPredicate;

/// Abstract syntax tree node for Nebula.Queries.
///
/// Each variant represents a different query operator that can appear
/// in the JSON query language. Variants can be composed to form complex
/// query expressions.
///
/// # Examples
///
/// ```rust
/// use ecsdb_query::ast::{QueryAst, ComponentPredicate, PropertyPath, PropertyPredicate};
///
/// // Simple component query
/// let query = QueryAst::component("Position");
///
/// // Logical combination
/// let combined = QueryAst::and(vec![
///     QueryAst::component("Position"),
///     QueryAst::component("Velocity"),
/// ]);
///
/// // NOT query
/// let negated = QueryAst::negate(QueryAst::component("Dead"));
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum QueryAst {
    /// Logical AND - all conditions must match.
    /// JSON: `{ "$and": [...] }`
    And(Vec<QueryAst>),

    /// Logical OR - at least one condition must match.
    /// JSON: `{ "$or": [...] }`
    Or(Vec<QueryAst>),

    /// Logical NOT - negates the inner condition.
    /// JSON: `{ "$not": {...} }`
    Not(Box<QueryAst>),

    /// Component filter with optional property predicates.
    /// JSON: `{ "ComponentName": { "property": {...} } }`
    Component {
        /// The component type name (e.g., "Position", "Health")
        name: String,
        /// Property predicates to apply to the component
        predicates: Vec<ComponentPredicate>,
    },

    /// Entities that have children matching the inner query.
    /// JSON: `{ "$child": {...} }`
    HasChild {
        /// Optional relationship type filter
        relationship_type: Option<String>,
        /// Query that children must match
        query: Box<QueryAst>,
    },

    /// Entities that have a parent matching the inner query.
    /// JSON: `{ "$parent": {...} }`
    HasParent {
        /// Optional relationship type filter
        relationship_type: Option<String>,
        /// Query that parent must match
        query: Box<QueryAst>,
    },

    /// Filter by owner user ID.
    /// JSON: `{ "$ownedBy": "user-uuid" }`
    OwnedBy(Uuid),

    /// Filter by creator user ID.
    /// JSON: `{ "$createdBy": "user-uuid" }`
    CreatedBy(Uuid),

    /// Filter to entities owned by the current user.
    /// JSON: `{ "$mine": true }`
    Mine,

    /// Direct entity ID lookup.
    /// JSON: `{ "$id": "entity-uuid" }` or `{ "$id": ["uuid1", "uuid2"] }`
    Id(Vec<Uuid>),

    /// Point-in-time temporal query.
    /// JSON: `{ "$asOf": "2024-01-01T00:00:00Z", ...query }`
    AsOf {
        /// The timestamp to query at
        timestamp: DateTime<Utc>,
        /// The query to execute at that point in time
        query: Box<QueryAst>,
    },

    /// Time range temporal query.
    /// JSON: `{ "$during": { "from": "...", "to": "..." }, ...query }`
    During {
        /// Start of the time range (inclusive)
        from: DateTime<Utc>,
        /// End of the time range (exclusive)
        to: DateTime<Utc>,
        /// The query to execute over the time range
        query: Box<QueryAst>,
    },

    /// Entities that changed within a time range.
    /// JSON: `{ "$changed": { "from": "...", "to": "...", "components": [...] } }`
    Changed {
        /// Start of the time range
        from: DateTime<Utc>,
        /// End of the time range
        to: DateTime<Utc>,
        /// Optional list of component types to check for changes
        components: Option<Vec<String>>,
    },

    /// Aggregation query.
    /// JSON: `{ "$aggregate": { "select": [...], "groupBy": [...] }, ...source }`
    Aggregate {
        /// The source query to aggregate over
        source: Box<QueryAst>,
        /// Aggregation specification
        spec: AggregateSpec,
    },

    /// Match all entities (implicit when no filters specified).
    All,
}

impl QueryAst {
    /// Create an AND node.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use ecsdb_query::ast::QueryAst;
    ///
    /// let query = QueryAst::and(vec![
    ///     QueryAst::component("Position"),
    ///     QueryAst::component("Velocity"),
    /// ]);
    /// ```
    pub fn and(conditions: Vec<QueryAst>) -> Self {
        QueryAst::And(conditions)
    }

    /// Create an OR node.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use ecsdb_query::ast::QueryAst;
    ///
    /// let query = QueryAst::or(vec![
    ///     QueryAst::component("Player"),
    ///     QueryAst::component("NPC"),
    /// ]);
    /// ```
    pub fn or(conditions: Vec<QueryAst>) -> Self {
        QueryAst::Or(conditions)
    }

    /// Create a NOT node.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use ecsdb_query::ast::QueryAst;
    ///
    /// let query = QueryAst::negate(QueryAst::component("Dead"));
    /// ```
    pub fn negate(inner: QueryAst) -> Self {
        QueryAst::Not(Box::new(inner))
    }

    /// Create a Component node without predicates.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use ecsdb_query::ast::QueryAst;
    ///
    /// let query = QueryAst::component("Position");
    /// ```
    pub fn component(name: impl Into<String>) -> Self {
        QueryAst::Component {
            name: name.into(),
            predicates: Vec::new(),
        }
    }

    /// Create a Component node with predicates.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use ecsdb_query::ast::{QueryAst, ComponentPredicate, PropertyPath, PropertyPredicate};
    ///
    /// let predicate = ComponentPredicate {
    ///     path: PropertyPath::single("x"),
    ///     predicate: PropertyPredicate::GreaterThan(serde_json::json!(0)),
    /// };
    /// let query = QueryAst::component_with_predicates("Position", vec![predicate]);
    /// ```
    pub fn component_with_predicates(
        name: impl Into<String>,
        predicates: Vec<ComponentPredicate>,
    ) -> Self {
        QueryAst::Component {
            name: name.into(),
            predicates,
        }
    }

    /// Create a HasChild node.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use ecsdb_query::ast::QueryAst;
    ///
    /// let query = QueryAst::has_child(QueryAst::component("Weapon"));
    /// ```
    pub fn has_child(query: QueryAst) -> Self {
        QueryAst::HasChild {
            relationship_type: None,
            query: Box::new(query),
        }
    }

    /// Create a HasChild node with relationship type filter.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use ecsdb_query::ast::QueryAst;
    ///
    /// let query = QueryAst::has_child_of_type("equips", QueryAst::component("Weapon"));
    /// ```
    pub fn has_child_of_type(relationship_type: impl Into<String>, query: QueryAst) -> Self {
        QueryAst::HasChild {
            relationship_type: Some(relationship_type.into()),
            query: Box::new(query),
        }
    }

    /// Create a HasParent node.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use ecsdb_query::ast::QueryAst;
    ///
    /// let query = QueryAst::has_parent(QueryAst::component("Player"));
    /// ```
    pub fn has_parent(query: QueryAst) -> Self {
        QueryAst::HasParent {
            relationship_type: None,
            query: Box::new(query),
        }
    }

    /// Create a HasParent node with relationship type filter.
    pub fn has_parent_of_type(relationship_type: impl Into<String>, query: QueryAst) -> Self {
        QueryAst::HasParent {
            relationship_type: Some(relationship_type.into()),
            query: Box::new(query),
        }
    }

    /// Create an OwnedBy node.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use ecsdb_query::ast::QueryAst;
    /// use uuid::Uuid;
    ///
    /// let user_id = Uuid::new_v4();
    /// let query = QueryAst::owned_by(user_id);
    /// ```
    pub fn owned_by(user_id: Uuid) -> Self {
        QueryAst::OwnedBy(user_id)
    }

    /// Create a CreatedBy node.
    pub fn created_by(user_id: Uuid) -> Self {
        QueryAst::CreatedBy(user_id)
    }

    /// Create a Mine node (entities owned by current user).
    pub fn mine() -> Self {
        QueryAst::Mine
    }

    /// Create an Id lookup node.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use ecsdb_query::ast::QueryAst;
    /// use uuid::Uuid;
    ///
    /// let id1 = Uuid::new_v4();
    /// let id2 = Uuid::new_v4();
    /// let query = QueryAst::id(vec![id1, id2]);
    /// ```
    pub fn id(ids: Vec<Uuid>) -> Self {
        QueryAst::Id(ids)
    }

    /// Create a single Id lookup.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use ecsdb_query::ast::QueryAst;
    /// use uuid::Uuid;
    ///
    /// let entity_id = Uuid::new_v4();
    /// let query = QueryAst::single_id(entity_id);
    /// ```
    pub fn single_id(id: Uuid) -> Self {
        QueryAst::Id(vec![id])
    }

    /// Create an AsOf temporal query.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use ecsdb_query::ast::QueryAst;
    /// use chrono::Utc;
    ///
    /// let query = QueryAst::as_of(Utc::now(), QueryAst::component("Position"));
    /// ```
    pub fn as_of(timestamp: DateTime<Utc>, query: QueryAst) -> Self {
        QueryAst::AsOf {
            timestamp,
            query: Box::new(query),
        }
    }

    /// Create a During temporal query.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use ecsdb_query::ast::QueryAst;
    /// use chrono::{Utc, Duration};
    ///
    /// let now = Utc::now();
    /// let one_hour_ago = now - Duration::hours(1);
    /// let query = QueryAst::during(one_hour_ago, now, QueryAst::component("Position"));
    /// ```
    pub fn during(from: DateTime<Utc>, to: DateTime<Utc>, query: QueryAst) -> Self {
        QueryAst::During {
            from,
            to,
            query: Box::new(query),
        }
    }

    /// Create a Changed query.
    pub fn changed(
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        components: Option<Vec<String>>,
    ) -> Self {
        QueryAst::Changed {
            from,
            to,
            components,
        }
    }

    /// Create an All query (matches all entities).
    pub fn all() -> Self {
        QueryAst::All
    }

    /// Check if this is a leaf node (no nested queries).
    pub fn is_leaf(&self) -> bool {
        matches!(
            self,
            QueryAst::Component { .. }
                | QueryAst::OwnedBy(_)
                | QueryAst::CreatedBy(_)
                | QueryAst::Mine
                | QueryAst::Id(_)
                | QueryAst::All
                | QueryAst::Changed { .. }
        )
    }

    /// Get all child AST nodes.
    pub fn children(&self) -> Vec<&QueryAst> {
        match self {
            QueryAst::And(children) | QueryAst::Or(children) => children.iter().collect(),
            QueryAst::Not(inner) => vec![inner.as_ref()],
            QueryAst::HasChild { query, .. } | QueryAst::HasParent { query, .. } => {
                vec![query.as_ref()]
            }
            QueryAst::AsOf { query, .. } | QueryAst::During { query, .. } => vec![query.as_ref()],
            QueryAst::Aggregate { source, .. } => vec![source.as_ref()],
            _ => vec![],
        }
    }

    /// Recursively count all nodes in the AST.
    pub fn node_count(&self) -> usize {
        1 + self
            .children()
            .iter()
            .map(|c| c.node_count())
            .sum::<usize>()
    }
}

/// A predicate applied to a component's properties.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentPredicate {
    /// The property path (e.g., "x", "nested.field")
    pub path: PropertyPath,
    /// The predicate to apply
    pub predicate: PropertyPredicate,
}

impl ComponentPredicate {
    /// Create a new component predicate.
    pub fn new(path: PropertyPath, predicate: PropertyPredicate) -> Self {
        Self { path, predicate }
    }

    /// Create a predicate for a simple (non-nested) property.
    pub fn simple(name: impl Into<String>, predicate: PropertyPredicate) -> Self {
        Self {
            path: PropertyPath::single(name),
            predicate,
        }
    }
}

/// A path to a property, potentially nested.
///
/// # Examples
///
/// ```rust
/// use ecsdb_query::ast::PropertyPath;
///
/// // Single property
/// let path = PropertyPath::single("x");
/// assert_eq!(path.to_dotted(), "x");
///
/// // Nested property
/// let path = PropertyPath::from_dotted("inventory.items.0.name");
/// assert_eq!(path.segments.len(), 4);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PropertyPath {
    /// Path segments (e.g., ["nested", "field"] for "nested.field")
    pub segments: Vec<String>,
}

impl PropertyPath {
    /// Create a new property path from segments.
    pub fn new(segments: Vec<String>) -> Self {
        Self { segments }
    }

    /// Create a property path with a single segment.
    pub fn single(name: impl Into<String>) -> Self {
        Self {
            segments: vec![name.into()],
        }
    }

    /// Parse a dotted path string (e.g., "nested.field").
    pub fn from_dotted(path: &str) -> Self {
        Self {
            segments: path.split('.').map(String::from).collect(),
        }
    }

    /// Check if the path is empty.
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// Get the number of segments.
    pub fn len(&self) -> usize {
        self.segments.len()
    }

    /// Convert to a dotted string representation.
    pub fn to_dotted(&self) -> String {
        self.segments.join(".")
    }

    /// Get the first segment (property name).
    pub fn first(&self) -> Option<&str> {
        self.segments.first().map(|s| s.as_str())
    }

    /// Get the last segment.
    pub fn last(&self) -> Option<&str> {
        self.segments.last().map(|s| s.as_str())
    }

    /// Check if this path starts with another path.
    pub fn starts_with(&self, other: &PropertyPath) -> bool {
        if other.segments.len() > self.segments.len() {
            return false;
        }
        self.segments[..other.segments.len()] == other.segments[..]
    }
}

impl std::fmt::Display for PropertyPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_dotted())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_query_ast_component() {
        let query = QueryAst::component("Position");
        match query {
            QueryAst::Component { name, predicates } => {
                assert_eq!(name, "Position");
                assert!(predicates.is_empty());
            }
            _ => panic!("Expected Component variant"),
        }
    }

    #[test]
    fn test_query_ast_and() {
        let query = QueryAst::and(vec![
            QueryAst::component("Position"),
            QueryAst::component("Velocity"),
        ]);
        match query {
            QueryAst::And(conditions) => {
                assert_eq!(conditions.len(), 2);
            }
            _ => panic!("Expected And variant"),
        }
    }

    #[test]
    fn test_query_ast_or() {
        let query = QueryAst::or(vec![
            QueryAst::component("Player"),
            QueryAst::component("NPC"),
        ]);
        match query {
            QueryAst::Or(conditions) => {
                assert_eq!(conditions.len(), 2);
            }
            _ => panic!("Expected Or variant"),
        }
    }

    #[test]
    fn test_query_ast_not() {
        let query = QueryAst::negate(QueryAst::component("Dead"));
        match query {
            QueryAst::Not(inner) => {
                assert!(matches!(*inner, QueryAst::Component { .. }));
            }
            _ => panic!("Expected Not variant"),
        }
    }

    #[test]
    fn test_query_ast_has_child() {
        let query = QueryAst::has_child(QueryAst::component("Weapon"));
        match query {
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
    fn test_query_ast_has_child_of_type() {
        let query = QueryAst::has_child_of_type("equips", QueryAst::component("Weapon"));
        match query {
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
    fn test_query_ast_id() {
        let id1 = Uuid::new_v4();
        let id2 = Uuid::new_v4();
        let query = QueryAst::id(vec![id1, id2]);
        match query {
            QueryAst::Id(ids) => {
                assert_eq!(ids.len(), 2);
                assert_eq!(ids[0], id1);
                assert_eq!(ids[1], id2);
            }
            _ => panic!("Expected Id variant"),
        }
    }

    #[test]
    fn test_query_ast_single_id() {
        let id = Uuid::new_v4();
        let query = QueryAst::single_id(id);
        match query {
            QueryAst::Id(ids) => {
                assert_eq!(ids.len(), 1);
                assert_eq!(ids[0], id);
            }
            _ => panic!("Expected Id variant"),
        }
    }

    #[test]
    fn test_query_ast_owned_by() {
        let user_id = Uuid::new_v4();
        let query = QueryAst::owned_by(user_id);
        match query {
            QueryAst::OwnedBy(id) => {
                assert_eq!(id, user_id);
            }
            _ => panic!("Expected OwnedBy variant"),
        }
    }

    #[test]
    fn test_query_ast_mine() {
        let query = QueryAst::mine();
        assert!(matches!(query, QueryAst::Mine));
    }

    #[test]
    fn test_query_ast_as_of() {
        let ts = Utc::now();
        let query = QueryAst::as_of(ts, QueryAst::component("Position"));
        match query {
            QueryAst::AsOf { timestamp, query } => {
                assert_eq!(timestamp, ts);
                assert!(matches!(*query, QueryAst::Component { .. }));
            }
            _ => panic!("Expected AsOf variant"),
        }
    }

    #[test]
    fn test_query_ast_during() {
        let from = Utc::now() - chrono::Duration::hours(1);
        let to = Utc::now();
        let query = QueryAst::during(from, to, QueryAst::component("Position"));
        match query {
            QueryAst::During {
                from: f,
                to: t,
                query,
            } => {
                assert_eq!(f, from);
                assert_eq!(t, to);
                assert!(matches!(*query, QueryAst::Component { .. }));
            }
            _ => panic!("Expected During variant"),
        }
    }

    #[test]
    fn test_query_ast_changed() {
        let from = Utc::now() - chrono::Duration::hours(1);
        let to = Utc::now();
        let query = QueryAst::changed(from, to, Some(vec!["Position".to_string()]));
        match query {
            QueryAst::Changed {
                from: f,
                to: t,
                components,
            } => {
                assert_eq!(f, from);
                assert_eq!(t, to);
                assert_eq!(components, Some(vec!["Position".to_string()]));
            }
            _ => panic!("Expected Changed variant"),
        }
    }

    #[test]
    fn test_query_ast_all() {
        let query = QueryAst::all();
        assert!(matches!(query, QueryAst::All));
    }

    #[test]
    fn test_is_leaf() {
        assert!(QueryAst::component("Position").is_leaf());
        assert!(QueryAst::owned_by(Uuid::new_v4()).is_leaf());
        assert!(QueryAst::mine().is_leaf());
        assert!(QueryAst::all().is_leaf());
        assert!(QueryAst::single_id(Uuid::new_v4()).is_leaf());

        assert!(!QueryAst::and(vec![]).is_leaf());
        assert!(!QueryAst::or(vec![]).is_leaf());
        assert!(!QueryAst::negate(QueryAst::all()).is_leaf());
        assert!(!QueryAst::has_child(QueryAst::all()).is_leaf());
    }

    #[test]
    fn test_children() {
        // Leaf nodes have no children
        assert!(QueryAst::component("Position").children().is_empty());
        assert!(QueryAst::all().children().is_empty());

        // And/Or have their conditions as children
        let and = QueryAst::and(vec![
            QueryAst::component("A"),
            QueryAst::component("B"),
        ]);
        assert_eq!(and.children().len(), 2);

        // Not has one child
        let not = QueryAst::negate(QueryAst::all());
        assert_eq!(not.children().len(), 1);

        // HasChild has one child
        let has_child = QueryAst::has_child(QueryAst::all());
        assert_eq!(has_child.children().len(), 1);

        // AsOf has one child
        let as_of = QueryAst::as_of(Utc::now(), QueryAst::all());
        assert_eq!(as_of.children().len(), 1);
    }

    #[test]
    fn test_node_count() {
        // Single node
        assert_eq!(QueryAst::all().node_count(), 1);
        assert_eq!(QueryAst::component("Position").node_count(), 1);

        // And with 2 children = 3 nodes
        let and = QueryAst::and(vec![
            QueryAst::component("A"),
            QueryAst::component("B"),
        ]);
        assert_eq!(and.node_count(), 3);

        // Nested: not(and(a, b)) = 4 nodes
        let nested = QueryAst::negate(and.clone());
        assert_eq!(nested.node_count(), 4);
    }

    #[test]
    fn test_property_path_single() {
        let path = PropertyPath::single("x");
        assert_eq!(path.segments, vec!["x"]);
        assert_eq!(path.to_dotted(), "x");
        assert_eq!(path.len(), 1);
        assert!(!path.is_empty());
    }

    #[test]
    fn test_property_path_from_dotted() {
        let path = PropertyPath::from_dotted("inventory.items.0.name");
        assert_eq!(path.segments, vec!["inventory", "items", "0", "name"]);
        assert_eq!(path.to_dotted(), "inventory.items.0.name");
        assert_eq!(path.len(), 4);
    }

    #[test]
    fn test_property_path_empty() {
        let path = PropertyPath::new(vec![]);
        assert!(path.is_empty());
        assert_eq!(path.len(), 0);
        assert_eq!(path.to_dotted(), "");
    }

    #[test]
    fn test_property_path_first_last() {
        let path = PropertyPath::from_dotted("a.b.c");
        assert_eq!(path.first(), Some("a"));
        assert_eq!(path.last(), Some("c"));

        let empty = PropertyPath::new(vec![]);
        assert_eq!(empty.first(), None);
        assert_eq!(empty.last(), None);
    }

    #[test]
    fn test_property_path_starts_with() {
        let path = PropertyPath::from_dotted("a.b.c");
        assert!(path.starts_with(&PropertyPath::from_dotted("a")));
        assert!(path.starts_with(&PropertyPath::from_dotted("a.b")));
        assert!(path.starts_with(&PropertyPath::from_dotted("a.b.c")));
        assert!(!path.starts_with(&PropertyPath::from_dotted("a.b.c.d")));
        assert!(!path.starts_with(&PropertyPath::from_dotted("b")));
    }

    #[test]
    fn test_property_path_display() {
        let path = PropertyPath::from_dotted("a.b.c");
        assert_eq!(format!("{}", path), "a.b.c");
    }

    #[test]
    fn test_property_path_from_str() {
        let path: PropertyPath = "a.b.c".into();
        assert_eq!(path.segments, vec!["a", "b", "c"]);

        let path: PropertyPath = String::from("x.y").into();
        assert_eq!(path.segments, vec!["x", "y"]);
    }

    #[test]
    fn test_component_predicate_new() {
        let pred = ComponentPredicate::new(
            PropertyPath::single("x"),
            PropertyPredicate::GreaterThan(serde_json::json!(0)),
        );
        assert_eq!(pred.path.to_dotted(), "x");
    }

    #[test]
    fn test_component_predicate_simple() {
        let pred = ComponentPredicate::simple("health", PropertyPredicate::LessThan(serde_json::json!(50)));
        assert_eq!(pred.path.to_dotted(), "health");
    }

    #[test]
    fn test_serialization_round_trip() {
        let query = QueryAst::and(vec![
            QueryAst::component("Position"),
            QueryAst::negate(QueryAst::component("Dead")),
        ]);

        let json = serde_json::to_string(&query).unwrap();
        let restored: QueryAst = serde_json::from_str(&json).unwrap();
        assert_eq!(query, restored);
    }

    #[test]
    fn test_serialization_complex_query() {
        let id = Uuid::new_v4();
        let query = QueryAst::or(vec![
            QueryAst::single_id(id),
            QueryAst::has_child(QueryAst::component("Weapon")),
            QueryAst::mine(),
        ]);

        let json = serde_json::to_string(&query).unwrap();
        let restored: QueryAst = serde_json::from_str(&json).unwrap();
        assert_eq!(query, restored);
    }
}
