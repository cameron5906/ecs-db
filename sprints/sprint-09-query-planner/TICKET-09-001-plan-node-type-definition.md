# TICKET-09-001: PlanNode Type Definition

## Priority: P0 (Critical)
## Story Points: 5
## Component: Query Planner
## Dependencies: None

## Description

Define the `PlanSet` enum that represents logical query plan nodes. This forms the intermediate representation between parsed AST and physical execution. Each variant captures a specific set operation or data source that will be translated to physical operators during execution.

## Technical Details

### Core PlanSet Enum

The plan node types must support all query patterns in ECSdb including entity filtering, set operations, relationships, temporal queries, and aggregations.

```rust
// ecsdb-query/src/plan/mod.rs

use uuid::Uuid;
use std::sync::Arc;

/// Represents a set of entities in the logical query plan.
/// Each variant describes how to produce that set.
#[derive(Debug, Clone, PartialEq)]
pub enum PlanSet {
    /// All entities in the database (full table scan)
    Base,

    /// Direct lookup by entity IDs
    IdScan(Vec<Uuid>),

    /// Filter entities by component presence and predicates
    ComponentFilter {
        /// Component type to filter on
        component: ComponentRef,
        /// Predicates to apply to component properties
        predicates: Vec<Predicate>,
    },

    /// Union of multiple sets (OR semantics)
    Union(Vec<Box<PlanSet>>),

    /// Intersection of multiple sets (AND semantics)
    Intersect(Vec<Box<PlanSet>>),

    /// Set difference (left - right)
    Except {
        left: Box<PlanSet>,
        right: Box<PlanSet>,
    },

    /// Entities with specific relationship
    HasRelationship {
        /// Direction of the relationship traversal
        direction: RelationshipDirection,
        /// Type of relationship to traverse
        relationship_type: Option<String>,
        /// Child set to match against
        child_set: Box<PlanSet>,
    },

    /// Point-in-time query
    AsOf {
        /// Timestamp to query at
        timestamp: i64,
        /// Inner plan to execute at that time
        inner: Box<PlanSet>,
    },

    /// Range temporal query
    During {
        /// Start of time range (inclusive)
        from: i64,
        /// End of time range (exclusive)
        to: i64,
        /// Inner plan to execute over range
        inner: Box<PlanSet>,
    },

    /// Aggregation with optional grouping
    Aggregate {
        /// Source set to aggregate over
        source: Box<PlanSet>,
        /// Selection expressions (aggregates and scalars)
        selections: Vec<Selection>,
        /// Group by expressions
        group_by: Vec<GroupByExpr>,
    },
}

/// Reference to a component type
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ComponentRef {
    /// Component type name
    pub name: String,
    /// Optional alias for the component in the query
    pub alias: Option<String>,
}

/// Predicate for filtering entities
#[derive(Debug, Clone, PartialEq)]
pub struct Predicate {
    /// The expression to evaluate
    pub expr: IrExpression,
}

/// Direction for relationship traversal
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelationshipDirection {
    /// Entity is parent (has children)
    Parent,
    /// Entity is child (has parent)
    Child,
    /// Either direction
    Any,
}

/// Selection in aggregate queries
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    /// Expression to select
    pub expr: IrExpression,
    /// Optional alias
    pub alias: Option<String>,
}

/// Group by expression
#[derive(Debug, Clone, PartialEq)]
pub struct GroupByExpr {
    /// Expression to group by
    pub expr: IrExpression,
}

impl PlanSet {
    /// Create a new base scan
    pub fn base() -> Self {
        PlanSet::Base
    }

    /// Create an ID scan for specific entities
    pub fn id_scan(ids: Vec<Uuid>) -> Self {
        PlanSet::IdScan(ids)
    }

    /// Create a component filter
    pub fn component_filter(component: ComponentRef, predicates: Vec<Predicate>) -> Self {
        PlanSet::ComponentFilter { component, predicates }
    }

    /// Create a union of sets
    pub fn union(sets: Vec<PlanSet>) -> Self {
        PlanSet::Union(sets.into_iter().map(Box::new).collect())
    }

    /// Create an intersection of sets
    pub fn intersect(sets: Vec<PlanSet>) -> Self {
        PlanSet::Intersect(sets.into_iter().map(Box::new).collect())
    }

    /// Create a set difference
    pub fn except(left: PlanSet, right: PlanSet) -> Self {
        PlanSet::Except {
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    /// Check if this is a leaf node (no children)
    pub fn is_leaf(&self) -> bool {
        matches!(self, PlanSet::Base | PlanSet::IdScan(_))
    }

    /// Get child plan sets for tree traversal
    pub fn children(&self) -> Vec<&PlanSet> {
        match self {
            PlanSet::Base | PlanSet::IdScan(_) => vec![],
            PlanSet::ComponentFilter { .. } => vec![],
            PlanSet::Union(sets) | PlanSet::Intersect(sets) => {
                sets.iter().map(|s| s.as_ref()).collect()
            }
            PlanSet::Except { left, right } => vec![left.as_ref(), right.as_ref()],
            PlanSet::HasRelationship { child_set, .. } => vec![child_set.as_ref()],
            PlanSet::AsOf { inner, .. } | PlanSet::During { inner, .. } => {
                vec![inner.as_ref()]
            }
            PlanSet::Aggregate { source, .. } => vec![source.as_ref()],
        }
    }

    /// Get mutable child plan sets
    pub fn children_mut(&mut self) -> Vec<&mut PlanSet> {
        match self {
            PlanSet::Base | PlanSet::IdScan(_) => vec![],
            PlanSet::ComponentFilter { .. } => vec![],
            PlanSet::Union(sets) | PlanSet::Intersect(sets) => {
                sets.iter_mut().map(|s| s.as_mut()).collect()
            }
            PlanSet::Except { left, right } => vec![left.as_mut(), right.as_mut()],
            PlanSet::HasRelationship { child_set, .. } => vec![child_set.as_mut()],
            PlanSet::AsOf { inner, .. } | PlanSet::During { inner, .. } => {
                vec![inner.as_mut()]
            }
            PlanSet::Aggregate { source, .. } => vec![source.as_mut()],
        }
    }
}

impl ComponentRef {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            alias: None,
        }
    }

    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.alias = Some(alias.into());
        self
    }

    /// Get the effective name (alias if present, otherwise name)
    pub fn effective_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}
```

### Plan Node Visitor Pattern

```rust
// ecsdb-query/src/plan/visitor.rs

use super::{PlanSet, ComponentRef, Predicate};

/// Visitor for traversing plan trees
pub trait PlanVisitor {
    type Output;
    type Error;

    fn visit_base(&mut self) -> Result<Self::Output, Self::Error>;

    fn visit_id_scan(&mut self, ids: &[Uuid]) -> Result<Self::Output, Self::Error>;

    fn visit_component_filter(
        &mut self,
        component: &ComponentRef,
        predicates: &[Predicate],
    ) -> Result<Self::Output, Self::Error>;

    fn visit_union(&mut self, sets: &[Box<PlanSet>]) -> Result<Self::Output, Self::Error>;

    fn visit_intersect(&mut self, sets: &[Box<PlanSet>]) -> Result<Self::Output, Self::Error>;

    fn visit_except(
        &mut self,
        left: &PlanSet,
        right: &PlanSet,
    ) -> Result<Self::Output, Self::Error>;

    fn visit_has_relationship(
        &mut self,
        direction: RelationshipDirection,
        relationship_type: Option<&str>,
        child_set: &PlanSet,
    ) -> Result<Self::Output, Self::Error>;

    fn visit_as_of(
        &mut self,
        timestamp: i64,
        inner: &PlanSet,
    ) -> Result<Self::Output, Self::Error>;

    fn visit_during(
        &mut self,
        from: i64,
        to: i64,
        inner: &PlanSet,
    ) -> Result<Self::Output, Self::Error>;

    fn visit_aggregate(
        &mut self,
        source: &PlanSet,
        selections: &[Selection],
        group_by: &[GroupByExpr],
    ) -> Result<Self::Output, Self::Error>;
}

/// Walk a plan tree with a visitor
pub fn walk_plan<V: PlanVisitor>(visitor: &mut V, plan: &PlanSet) -> Result<V::Output, V::Error> {
    match plan {
        PlanSet::Base => visitor.visit_base(),
        PlanSet::IdScan(ids) => visitor.visit_id_scan(ids),
        PlanSet::ComponentFilter { component, predicates } => {
            visitor.visit_component_filter(component, predicates)
        }
        PlanSet::Union(sets) => visitor.visit_union(sets),
        PlanSet::Intersect(sets) => visitor.visit_intersect(sets),
        PlanSet::Except { left, right } => visitor.visit_except(left, right),
        PlanSet::HasRelationship { direction, relationship_type, child_set } => {
            visitor.visit_has_relationship(*direction, relationship_type.as_deref(), child_set)
        }
        PlanSet::AsOf { timestamp, inner } => visitor.visit_as_of(*timestamp, inner),
        PlanSet::During { from, to, inner } => visitor.visit_during(*from, *to, inner),
        PlanSet::Aggregate { source, selections, group_by } => {
            visitor.visit_aggregate(source, selections, group_by)
        }
    }
}
```

### Plan Node Transformer

```rust
// ecsdb-query/src/plan/transform.rs

use super::PlanSet;

/// Transformer for rewriting plan trees
pub trait PlanTransformer {
    type Error;

    /// Transform a plan node, returning the transformed node
    fn transform(&mut self, plan: PlanSet) -> Result<PlanSet, Self::Error>;

    /// Transform a plan tree recursively (bottom-up)
    fn transform_recursive(&mut self, plan: PlanSet) -> Result<PlanSet, Self::Error> {
        let transformed_children = match plan {
            PlanSet::Base => PlanSet::Base,
            PlanSet::IdScan(ids) => PlanSet::IdScan(ids),
            PlanSet::ComponentFilter { component, predicates } => {
                PlanSet::ComponentFilter { component, predicates }
            }
            PlanSet::Union(sets) => {
                let transformed: Result<Vec<_>, _> = sets
                    .into_iter()
                    .map(|s| self.transform_recursive(*s).map(Box::new))
                    .collect();
                PlanSet::Union(transformed?)
            }
            PlanSet::Intersect(sets) => {
                let transformed: Result<Vec<_>, _> = sets
                    .into_iter()
                    .map(|s| self.transform_recursive(*s).map(Box::new))
                    .collect();
                PlanSet::Intersect(transformed?)
            }
            PlanSet::Except { left, right } => {
                PlanSet::Except {
                    left: Box::new(self.transform_recursive(*left)?),
                    right: Box::new(self.transform_recursive(*right)?),
                }
            }
            PlanSet::HasRelationship { direction, relationship_type, child_set } => {
                PlanSet::HasRelationship {
                    direction,
                    relationship_type,
                    child_set: Box::new(self.transform_recursive(*child_set)?),
                }
            }
            PlanSet::AsOf { timestamp, inner } => {
                PlanSet::AsOf {
                    timestamp,
                    inner: Box::new(self.transform_recursive(*inner)?),
                }
            }
            PlanSet::During { from, to, inner } => {
                PlanSet::During {
                    from,
                    to,
                    inner: Box::new(self.transform_recursive(*inner)?),
                }
            }
            PlanSet::Aggregate { source, selections, group_by } => {
                PlanSet::Aggregate {
                    source: Box::new(self.transform_recursive(*source)?),
                    selections,
                    group_by,
                }
            }
        };

        self.transform(transformed_children)
    }
}
```

## Files to Create/Modify

| File | Action | Description |
|------|--------|-------------|
| `ecsdb-query/src/plan/mod.rs` | Create | PlanSet enum and core types |
| `ecsdb-query/src/plan/visitor.rs` | Create | Visitor pattern for plan traversal |
| `ecsdb-query/src/plan/transform.rs` | Create | Transformer for plan rewriting |

## Acceptance Criteria

1. PlanSet enum covers all query patterns:
   - Base scan and ID scan
   - Component filtering with predicates
   - Set operations (union, intersect, except)
   - Relationship traversal
   - Temporal queries (as-of, during)
   - Aggregations with grouping

2. Helper methods implemented:
   - Constructors for each variant
   - Tree traversal (children, children_mut)
   - Leaf node detection

3. Visitor pattern implemented for read-only traversal
4. Transformer pattern implemented for plan rewriting
5. All types implement Debug, Clone, PartialEq
6. Unit tests for construction and traversal

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_plan_construction() {
        let plan = PlanSet::intersect(vec![
            PlanSet::component_filter(
                ComponentRef::new("Position"),
                vec![],
            ),
            PlanSet::component_filter(
                ComponentRef::new("Velocity"),
                vec![],
            ),
        ]);

        assert!(!plan.is_leaf());
        assert_eq!(plan.children().len(), 2);
    }

    #[test]
    fn test_temporal_nesting() {
        let plan = PlanSet::AsOf {
            timestamp: 1000,
            inner: Box::new(PlanSet::component_filter(
                ComponentRef::new("Health"),
                vec![],
            )),
        };

        assert_eq!(plan.children().len(), 1);
    }

    #[test]
    fn test_component_ref_alias() {
        let comp = ComponentRef::new("Position").with_alias("pos");
        assert_eq!(comp.effective_name(), "pos");

        let comp2 = ComponentRef::new("Position");
        assert_eq!(comp2.effective_name(), "Position");
    }
}
```

## Performance Considerations

- PlanSet uses Box for recursive types to keep enum size small
- Clone is cheap for leaf nodes, potentially expensive for deep trees
- Consider Arc<PlanSet> for shared subtrees in optimization phases

## Notes

- This ticket establishes the foundation for query planning
- IrExpression type (TICKET-09-002) will be used in predicates
- Plan translation (TICKET-09-003) converts AST to these types
