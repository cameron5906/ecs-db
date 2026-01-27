//! Visitor pattern for plan tree traversal.
//!
//! This module provides the `PlanVisitor` trait for read-only traversal
//! of plan trees, and the `walk_plan` function for dispatching to visitor methods.

use uuid::Uuid;

use super::expression::IrExpression;
use super::{ComponentRef, GroupByExpr, PlanSet, Predicate, RelationshipDirection, Selection};

/// Visitor trait for traversing plan trees.
///
/// Implement this trait to perform operations on plan nodes without modifying them.
/// Each method corresponds to a `PlanSet` variant and receives the relevant data.
///
/// # Example
///
/// ```rust,ignore
/// use ecsdb_query::plan::{PlanVisitor, PlanSet, ComponentRef};
///
/// struct NodeCounter {
///     count: usize,
/// }
///
/// impl PlanVisitor for NodeCounter {
///     type Output = usize;
///     type Error = std::convert::Infallible;
///
///     fn visit_base(&mut self) -> Result<Self::Output, Self::Error> {
///         self.count += 1;
///         Ok(self.count)
///     }
///     // ... implement other methods
/// }
/// ```
pub trait PlanVisitor {
    /// The output type produced by visiting a node.
    type Output;
    /// The error type that can occur during visitation.
    type Error;

    /// Visit a Base node (full table scan).
    fn visit_base(&mut self) -> Result<Self::Output, Self::Error>;

    /// Visit an IdScan node.
    fn visit_id_scan(&mut self, ids: &[Uuid]) -> Result<Self::Output, Self::Error>;

    /// Visit a ComponentFilter node.
    fn visit_component_filter(
        &mut self,
        component: &ComponentRef,
        predicates: &[Predicate],
    ) -> Result<Self::Output, Self::Error>;

    /// Visit a Union node.
    fn visit_union(&mut self, sets: &[Box<PlanSet>]) -> Result<Self::Output, Self::Error>;

    /// Visit an Intersect node.
    fn visit_intersect(&mut self, sets: &[Box<PlanSet>]) -> Result<Self::Output, Self::Error>;

    /// Visit an Except node.
    fn visit_except(
        &mut self,
        left: &PlanSet,
        right: &PlanSet,
    ) -> Result<Self::Output, Self::Error>;

    /// Visit a HasRelationship node.
    fn visit_has_relationship(
        &mut self,
        direction: RelationshipDirection,
        relationship_type: Option<&str>,
        child_set: &PlanSet,
    ) -> Result<Self::Output, Self::Error>;

    /// Visit an AsOf node.
    fn visit_as_of(&mut self, timestamp: i64, inner: &PlanSet)
        -> Result<Self::Output, Self::Error>;

    /// Visit a During node.
    fn visit_during(
        &mut self,
        from: i64,
        to: i64,
        inner: &PlanSet,
    ) -> Result<Self::Output, Self::Error>;

    /// Visit an Aggregate node.
    fn visit_aggregate(
        &mut self,
        source: &PlanSet,
        selections: &[Selection],
        group_by: &[GroupByExpr],
    ) -> Result<Self::Output, Self::Error>;

    /// Visit an OwnedBy node.
    fn visit_owned_by(
        &mut self,
        user_id: Uuid,
        inner: &PlanSet,
    ) -> Result<Self::Output, Self::Error>;

    /// Visit a CreatedBy node.
    fn visit_created_by(
        &mut self,
        user_id: Uuid,
        inner: &PlanSet,
    ) -> Result<Self::Output, Self::Error>;

    /// Visit a Changed node.
    fn visit_changed(
        &mut self,
        from: i64,
        to: i64,
        components: Option<&[String]>,
    ) -> Result<Self::Output, Self::Error>;

    /// Visit a Filter node.
    fn visit_filter(
        &mut self,
        source: &PlanSet,
        condition: &IrExpression,
    ) -> Result<Self::Output, Self::Error>;

    /// Visit an IndexScan node.
    fn visit_index_scan(
        &mut self,
        component: &ComponentRef,
        index: Option<&str>,
        index_predicates: &[Predicate],
        residual_predicates: &[Predicate],
        estimated_cost: f64,
    ) -> Result<Self::Output, Self::Error>;
}

/// Walk a plan tree with a visitor.
///
/// This function dispatches to the appropriate visitor method based on
/// the plan node type.
///
/// # Example
///
/// ```rust,ignore
/// use ecsdb_query::plan::{walk_plan, PlanSet, PlanVisitor};
///
/// let plan = PlanSet::base();
/// let mut visitor = MyVisitor::new();
/// let result = walk_plan(&mut visitor, &plan)?;
/// ```
pub fn walk_plan<V: PlanVisitor>(visitor: &mut V, plan: &PlanSet) -> Result<V::Output, V::Error> {
    match plan {
        PlanSet::Base => visitor.visit_base(),
        PlanSet::IdScan(ids) => visitor.visit_id_scan(ids),
        PlanSet::ComponentFilter {
            component,
            predicates,
        } => visitor.visit_component_filter(component, predicates),
        PlanSet::Union(sets) => visitor.visit_union(sets),
        PlanSet::Intersect(sets) => visitor.visit_intersect(sets),
        PlanSet::Except { left, right } => visitor.visit_except(left, right),
        PlanSet::HasRelationship {
            direction,
            relationship_type,
            child_set,
        } => visitor.visit_has_relationship(*direction, relationship_type.as_deref(), child_set),
        PlanSet::AsOf { timestamp, inner } => visitor.visit_as_of(*timestamp, inner),
        PlanSet::During { from, to, inner } => visitor.visit_during(*from, *to, inner),
        PlanSet::Aggregate {
            source,
            selections,
            group_by,
        } => visitor.visit_aggregate(source, selections, group_by),
        PlanSet::OwnedBy { user_id, inner } => visitor.visit_owned_by(*user_id, inner),
        PlanSet::CreatedBy { user_id, inner } => visitor.visit_created_by(*user_id, inner),
        PlanSet::Changed {
            from,
            to,
            components,
        } => visitor.visit_changed(*from, *to, components.as_deref()),
        PlanSet::Filter { source, condition } => visitor.visit_filter(source, condition),
        PlanSet::IndexScan {
            component,
            index,
            index_predicates,
            residual_predicates,
            estimated_cost,
        } => visitor.visit_index_scan(
            component,
            index.as_deref(),
            index_predicates,
            residual_predicates,
            *estimated_cost,
        ),
    }
}

/// A simple visitor that counts nodes in a plan tree.
pub struct NodeCounter {
    count: usize,
}

impl NodeCounter {
    /// Create a new node counter.
    pub fn new() -> Self {
        Self { count: 0 }
    }

    /// Get the current count.
    pub fn count(&self) -> usize {
        self.count
    }

    /// Count nodes in a plan tree.
    pub fn count_nodes(plan: &PlanSet) -> usize {
        let mut counter = Self::new();
        let _ = counter.count_recursive(plan);
        counter.count
    }

    fn count_recursive(&mut self, plan: &PlanSet) -> Result<(), std::convert::Infallible> {
        self.count += 1;
        for child in plan.children() {
            self.count_recursive(child)?;
        }
        Ok(())
    }
}

impl Default for NodeCounter {
    fn default() -> Self {
        Self::new()
    }
}

/// A visitor that collects all component references in a plan.
pub struct ComponentCollector {
    components: Vec<String>,
}

impl ComponentCollector {
    /// Create a new component collector.
    pub fn new() -> Self {
        Self {
            components: Vec::new(),
        }
    }

    /// Get the collected components.
    pub fn components(&self) -> &[String] {
        &self.components
    }

    /// Collect all component references from a plan.
    pub fn collect(plan: &PlanSet) -> Vec<String> {
        let mut collector = Self::new();
        collector.collect_recursive(plan);
        collector.components
    }

    fn collect_recursive(&mut self, plan: &PlanSet) {
        match plan {
            PlanSet::ComponentFilter { component, .. } | PlanSet::IndexScan { component, .. } => {
                if !self.components.contains(&component.name) {
                    self.components.push(component.name.clone());
                }
            }
            _ => {}
        }
        for child in plan.children() {
            self.collect_recursive(child);
        }
    }
}

impl Default for ComponentCollector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_node_counter() {
        let plan = PlanSet::intersect(vec![
            PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
            PlanSet::component_filter(ComponentRef::new("Velocity"), vec![]),
        ]);

        assert_eq!(NodeCounter::count_nodes(&plan), 3);
    }

    #[test]
    fn test_node_counter_nested() {
        let plan = PlanSet::as_of(
            1000,
            PlanSet::intersect(vec![
                PlanSet::component_filter(ComponentRef::new("A"), vec![]),
                PlanSet::component_filter(ComponentRef::new("B"), vec![]),
            ]),
        );

        assert_eq!(NodeCounter::count_nodes(&plan), 4);
    }

    #[test]
    fn test_component_collector() {
        let plan = PlanSet::intersect(vec![
            PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
            PlanSet::component_filter(ComponentRef::new("Velocity"), vec![]),
            PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
        ]);

        let components = ComponentCollector::collect(&plan);
        assert_eq!(components.len(), 2);
        assert!(components.contains(&"Position".to_string()));
        assert!(components.contains(&"Velocity".to_string()));
    }

    #[test]
    fn test_component_collector_nested() {
        let plan = PlanSet::as_of(
            1000,
            PlanSet::except(
                PlanSet::component_filter(ComponentRef::new("Entity"), vec![]),
                PlanSet::component_filter(ComponentRef::new("Dead"), vec![]),
            ),
        );

        let components = ComponentCollector::collect(&plan);
        assert_eq!(components.len(), 2);
        assert!(components.contains(&"Entity".to_string()));
        assert!(components.contains(&"Dead".to_string()));
    }
}
