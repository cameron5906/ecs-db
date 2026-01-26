# TICKET-08-002: QueryAst Type Definition

## Metadata
- **Sprint:** 08
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-08-001
- **Blocks:** TICKET-08-004, TICKET-08-005, TICKET-08-007, TICKET-08-008, TICKET-08-009

## Description
Define the `QueryAst` enum that represents the abstract syntax tree for Nebula.Queries JSON queries. This is the central data structure that captures all query semantics including logical operators (And, Or, Not), component queries, relationship traversals (HasChild, HasParent), ownership filters (OwnedBy, CreatedBy, Mine), direct lookups (Id), temporal operators (AsOf, During, Changed), and aggregations.

## Acceptance Criteria
- [ ] `QueryAst` enum defined with all operator variants
- [ ] All variants support recursive nesting where appropriate
- [ ] Serialization/deserialization with serde derives
- [ ] Debug and Clone implementations
- [ ] PartialEq for testing equality
- [ ] Builder pattern for programmatic construction
- [ ] Comprehensive documentation for each variant

## Technical Details

### Data Structures
```rust
// ecsdb-query/src/ast/query.rs

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use chrono::{DateTime, Utc};
use super::predicate::PropertyPredicate;
use super::aggregate::{AggregateSpec, Selection, GroupByExpr};

/// Abstract syntax tree node for Nebula.Queries.
///
/// Each variant represents a different query operator that can appear
/// in the JSON query language. Variants can be composed to form complex
/// query expressions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum QueryAst {
    /// Logical AND - all conditions must match
    /// JSON: `{ "$and": [...] }`
    And(Vec<QueryAst>),

    /// Logical OR - at least one condition must match
    /// JSON: `{ "$or": [...] }`
    Or(Vec<QueryAst>),

    /// Logical NOT - negates the inner condition
    /// JSON: `{ "$not": {...} }`
    Not(Box<QueryAst>),

    /// Component filter with optional property predicates
    /// JSON: `{ "ComponentName": { "property": {...} } }`
    Component {
        /// The component type name (e.g., "Position", "Health")
        name: String,
        /// Property predicates to apply to the component
        predicates: Vec<ComponentPredicate>,
    },

    /// Entities that have children matching the inner query
    /// JSON: `{ "$child": {...} }`
    HasChild {
        /// Optional relationship type filter
        relationship_type: Option<String>,
        /// Query that children must match
        query: Box<QueryAst>,
    },

    /// Entities that have a parent matching the inner query
    /// JSON: `{ "$parent": {...} }`
    HasParent {
        /// Optional relationship type filter
        relationship_type: Option<String>,
        /// Query that parent must match
        query: Box<QueryAst>,
    },

    /// Filter by owner user ID
    /// JSON: `{ "$ownedBy": "user-uuid" }`
    OwnedBy(Uuid),

    /// Filter by creator user ID
    /// JSON: `{ "$createdBy": "user-uuid" }`
    CreatedBy(Uuid),

    /// Filter to entities owned by the current user
    /// JSON: `{ "$mine": true }`
    Mine,

    /// Direct entity ID lookup
    /// JSON: `{ "$id": "entity-uuid" }` or `{ "$id": ["uuid1", "uuid2"] }`
    Id(Vec<Uuid>),

    /// Point-in-time temporal query
    /// JSON: `{ "$asOf": "2024-01-01T00:00:00Z", ...query }`
    AsOf {
        /// The timestamp to query at
        timestamp: DateTime<Utc>,
        /// The query to execute at that point in time
        query: Box<QueryAst>,
    },

    /// Time range temporal query
    /// JSON: `{ "$during": { "from": "...", "to": "..." }, ...query }`
    During {
        /// Start of the time range (inclusive)
        from: DateTime<Utc>,
        /// End of the time range (exclusive)
        to: DateTime<Utc>,
        /// The query to execute over the time range
        query: Box<QueryAst>,
    },

    /// Entities that changed within a time range
    /// JSON: `{ "$changed": { "from": "...", "to": "...", "components": [...] } }`
    Changed {
        /// Start of the time range
        from: DateTime<Utc>,
        /// End of the time range
        to: DateTime<Utc>,
        /// Optional list of component types to check for changes
        components: Option<Vec<String>>,
    },

    /// Aggregation query
    /// JSON: `{ "$aggregate": { "select": [...], "groupBy": [...] }, ...source }`
    Aggregate {
        /// The source query to aggregate over
        source: Box<QueryAst>,
        /// Aggregation specification
        spec: AggregateSpec,
    },

    /// Match all entities (implicit when no filters specified)
    All,
}

/// A predicate applied to a component's properties
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentPredicate {
    /// The property path (e.g., "x", "nested.field")
    pub path: PropertyPath,
    /// The predicate to apply
    pub predicate: PropertyPredicate,
}

/// A path to a property, potentially nested
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PropertyPath {
    /// Path segments (e.g., ["nested", "field"] for "nested.field")
    pub segments: Vec<String>,
}

impl PropertyPath {
    pub fn new(segments: Vec<String>) -> Self {
        Self { segments }
    }

    pub fn single(name: impl Into<String>) -> Self {
        Self { segments: vec![name.into()] }
    }

    pub fn from_dotted(path: &str) -> Self {
        Self {
            segments: path.split('.').map(String::from).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    pub fn to_dotted(&self) -> String {
        self.segments.join(".")
    }
}

impl std::fmt::Display for PropertyPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_dotted())
    }
}

impl QueryAst {
    /// Create an AND node
    pub fn and(conditions: Vec<QueryAst>) -> Self {
        QueryAst::And(conditions)
    }

    /// Create an OR node
    pub fn or(conditions: Vec<QueryAst>) -> Self {
        QueryAst::Or(conditions)
    }

    /// Create a NOT node
    pub fn not(inner: QueryAst) -> Self {
        QueryAst::Not(Box::new(inner))
    }

    /// Create a Component node
    pub fn component(name: impl Into<String>) -> Self {
        QueryAst::Component {
            name: name.into(),
            predicates: Vec::new(),
        }
    }

    /// Create a Component node with predicates
    pub fn component_with_predicates(
        name: impl Into<String>,
        predicates: Vec<ComponentPredicate>,
    ) -> Self {
        QueryAst::Component {
            name: name.into(),
            predicates,
        }
    }

    /// Create a HasChild node
    pub fn has_child(query: QueryAst) -> Self {
        QueryAst::HasChild {
            relationship_type: None,
            query: Box::new(query),
        }
    }

    /// Create a HasChild node with relationship type
    pub fn has_child_of_type(relationship_type: impl Into<String>, query: QueryAst) -> Self {
        QueryAst::HasChild {
            relationship_type: Some(relationship_type.into()),
            query: Box::new(query),
        }
    }

    /// Create a HasParent node
    pub fn has_parent(query: QueryAst) -> Self {
        QueryAst::HasParent {
            relationship_type: None,
            query: Box::new(query),
        }
    }

    /// Create an Id lookup node
    pub fn id(ids: Vec<Uuid>) -> Self {
        QueryAst::Id(ids)
    }

    /// Create a single Id lookup
    pub fn single_id(id: Uuid) -> Self {
        QueryAst::Id(vec![id])
    }

    /// Create an AsOf temporal query
    pub fn as_of(timestamp: DateTime<Utc>, query: QueryAst) -> Self {
        QueryAst::AsOf {
            timestamp,
            query: Box::new(query),
        }
    }

    /// Create a During temporal query
    pub fn during(from: DateTime<Utc>, to: DateTime<Utc>, query: QueryAst) -> Self {
        QueryAst::During {
            from,
            to,
            query: Box::new(query),
        }
    }

    /// Check if this is a leaf node (no nested queries)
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

    /// Get all child AST nodes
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

    /// Recursively count all nodes in the AST
    pub fn node_count(&self) -> usize {
        1 + self.children().iter().map(|c| c.node_count()).sum::<usize>()
    }
}
```

### Interfaces/Traits
```rust
// ecsdb-query/src/ast/mod.rs

mod query;
mod predicate;
mod aggregate;

pub use query::{QueryAst, ComponentPredicate, PropertyPath};
pub use predicate::PropertyPredicate;
pub use aggregate::{AggregateSpec, Selection, GroupByExpr, AggregateOp};

/// Visitor trait for traversing QueryAst trees
pub trait AstVisitor {
    type Output;
    type Error;

    fn visit(&mut self, node: &QueryAst) -> Result<Self::Output, Self::Error>;

    fn visit_and(&mut self, children: &[QueryAst]) -> Result<Self::Output, Self::Error>;
    fn visit_or(&mut self, children: &[QueryAst]) -> Result<Self::Output, Self::Error>;
    fn visit_not(&mut self, inner: &QueryAst) -> Result<Self::Output, Self::Error>;
    fn visit_component(
        &mut self,
        name: &str,
        predicates: &[ComponentPredicate],
    ) -> Result<Self::Output, Self::Error>;
}

/// Walk an AST tree with a visitor
pub fn walk_ast<V: AstVisitor>(visitor: &mut V, ast: &QueryAst) -> Result<V::Output, V::Error> {
    match ast {
        QueryAst::And(children) => visitor.visit_and(children),
        QueryAst::Or(children) => visitor.visit_or(children),
        QueryAst::Not(inner) => visitor.visit_not(inner),
        QueryAst::Component { name, predicates } => visitor.visit_component(name, predicates),
        _ => visitor.visit(ast),
    }
}
```

### Implementation Notes
- Use `Box<QueryAst>` for recursive types to keep enum size manageable
- `#[non_exhaustive]` allows adding variants without breaking changes
- `PropertyPath` supports nested property access like `"inventory.items.0.name"`
- Timestamps use `chrono::DateTime<Utc>` for consistency with the rest of the system
- Builder methods return `Self` for method chaining

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/ast/mod.rs` | Create | AST module with re-exports |
| `ecsdb-query/src/ast/query.rs` | Create | QueryAst enum definition |
| `ecsdb-query/src/lib.rs` | Modify | Export QueryAst types |

## Testing Requirements
- [ ] Unit tests for QueryAst construction
- [ ] Unit tests for is_leaf() and children()
- [ ] Unit tests for node_count()
- [ ] Unit tests for PropertyPath parsing
- [ ] Serialization round-trip tests
- [ ] Nested query construction tests

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types
- [ ] Code reviewed
