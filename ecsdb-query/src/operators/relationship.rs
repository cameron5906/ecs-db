//! Relationship query operators for filtering entities by their relationships.
//!
//! This module provides operators for:
//! - Checking relationship existence (`HasRelationship`)
//! - Counting relationships (`RelationshipCount`)
//! - Checking direct connections (`HasRelationshipTo`)
//! - Transitive reachability (`ReachableFrom`)
//! - Path existence (`PathExists`)
//! - Composite logic (`AndOperator`, `OrOperator`, `NotOperator`)
//!
//! # Example
//!
//! ```ignore
//! use ecsdb_query::operators::{RelationshipQueryBuilder, RelationshipOperator};
//!
//! // Build a query for entities with at least 3 outgoing relationships
//! // and an incoming "parent_of" relationship
//! let query = RelationshipQueryBuilder::new()
//!     .min_outgoing(3)
//!     .has_incoming(Some("parent_of".to_string()))
//!     .build_and();
//!
//! // Evaluate against entities
//! for entity in entities {
//!     if query.evaluate(entity, &manager) {
//!         println!("{} matches", entity);
//!     }
//! }
//! ```

use std::collections::{HashSet, VecDeque};
use std::fmt::Debug;

use uuid::Uuid;

use ecsdb_core::edge::{RelationshipDirection, RelationshipManager};

/// Perform BFS to find all reachable entities from a source.
fn bfs_reachable(
    source: Uuid,
    manager: &dyn RelationshipManager,
    direction: RelationshipDirection,
    max_depth: Option<usize>,
    relationship_type: Option<&str>,
) -> HashSet<Uuid> {
    let mut visited = HashSet::new();
    let mut queue: VecDeque<(Uuid, usize)> = VecDeque::new();

    queue.push_back((source, 0));
    visited.insert(source);

    while let Some((current, depth)) = queue.pop_front() {
        // Check depth limit
        if let Some(max) = max_depth {
            if depth >= max {
                continue;
            }
        }

        // Get neighbors based on direction
        let neighbors = get_neighbors(current, manager, direction, relationship_type);

        for neighbor in neighbors {
            if !visited.contains(&neighbor) {
                visited.insert(neighbor);
                queue.push_back((neighbor, depth + 1));
            }
        }
    }

    // Remove source from result (we want only reachable entities, not source itself)
    visited.remove(&source);
    visited
}

/// Perform BFS to find shortest path between two entities.
fn bfs_shortest_path(
    from: Uuid,
    to: Uuid,
    manager: &dyn RelationshipManager,
    max_depth: Option<usize>,
    relationship_type: Option<&str>,
) -> Option<Vec<Uuid>> {
    if from == to {
        return Some(vec![from]);
    }

    let mut visited = HashSet::new();
    let mut queue: VecDeque<(Uuid, Vec<Uuid>)> = VecDeque::new();

    queue.push_back((from, vec![from]));
    visited.insert(from);

    while let Some((current, path)) = queue.pop_front() {
        // Check depth limit
        if let Some(max) = max_depth {
            if path.len() > max {
                continue;
            }
        }

        // Get neighbors (use Both direction for path finding)
        let neighbors = get_neighbors(current, manager, RelationshipDirection::Both, relationship_type);

        for neighbor in neighbors {
            if neighbor == to {
                let mut result = path.clone();
                result.push(neighbor);
                return Some(result);
            }

            if !visited.contains(&neighbor) {
                visited.insert(neighbor);
                let mut new_path = path.clone();
                new_path.push(neighbor);
                queue.push_back((neighbor, new_path));
            }
        }
    }

    None
}

/// Get neighbors of an entity in the specified direction.
fn get_neighbors(
    entity: Uuid,
    manager: &dyn RelationshipManager,
    direction: RelationshipDirection,
    _relationship_type: Option<&str>,
) -> Vec<Uuid> {
    // Note: We ignore relationship_type filtering here for simplicity
    // A full implementation would filter by type
    manager
        .get_neighbors(entity, direction, _relationship_type)
        .unwrap_or_default()
}

/// Comparison operators for numeric constraints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComparisonOp {
    /// Equal (==)
    Equal,
    /// Not equal (!=)
    NotEqual,
    /// Less than (<)
    LessThan,
    /// Less than or equal (<=)
    LessThanOrEqual,
    /// Greater than (>)
    GreaterThan,
    /// Greater than or equal (>=)
    GreaterThanOrEqual,
}

impl ComparisonOp {
    /// Evaluate the comparison between two values.
    pub fn evaluate(&self, left: usize, right: usize) -> bool {
        match self {
            ComparisonOp::Equal => left == right,
            ComparisonOp::NotEqual => left != right,
            ComparisonOp::LessThan => left < right,
            ComparisonOp::LessThanOrEqual => left <= right,
            ComparisonOp::GreaterThan => left > right,
            ComparisonOp::GreaterThanOrEqual => left >= right,
        }
    }
}

impl std::fmt::Display for ComparisonOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ComparisonOp::Equal => write!(f, "=="),
            ComparisonOp::NotEqual => write!(f, "!="),
            ComparisonOp::LessThan => write!(f, "<"),
            ComparisonOp::LessThanOrEqual => write!(f, "<="),
            ComparisonOp::GreaterThan => write!(f, ">"),
            ComparisonOp::GreaterThanOrEqual => write!(f, ">="),
        }
    }
}

/// Base trait for relationship operators.
///
/// Operators can evaluate entities against relationship criteria and
/// provide optimization hints for query planning.
pub trait RelationshipOperator: Send + Sync + Debug {
    /// Evaluate the operator for a single entity.
    fn evaluate(&self, entity: Uuid, manager: &dyn RelationshipManager) -> bool;

    /// Evaluate the operator for multiple entities, returning matching ones.
    ///
    /// Default implementation iterates through entities, but implementations
    /// may override for better performance.
    fn filter(&self, entities: &[Uuid], manager: &dyn RelationshipManager) -> Vec<Uuid> {
        entities
            .iter()
            .filter(|&e| self.evaluate(*e, manager))
            .copied()
            .collect()
    }

    /// Get an estimate of selectivity (0.0 to 1.0).
    ///
    /// Lower values indicate more selective operators (fewer matches).
    /// Used by query optimizer to order operator evaluation.
    fn selectivity_estimate(&self) -> f64 {
        0.5
    }

    /// Check if this operator can use an index for faster evaluation.
    fn can_use_index(&self) -> bool {
        false
    }

    /// Get an iterator over matching entities (lazy evaluation).
    ///
    /// Returns None if lazy evaluation is not supported.
    fn iter_matches<'a>(
        &'a self,
        _entities: &'a [Uuid],
        _manager: &'a dyn RelationshipManager,
    ) -> Option<Box<dyn Iterator<Item = Uuid> + 'a>> {
        None
    }
}

/// Operator: Entity has a relationship of a specific type.
///
/// Checks if an entity has at least one relationship in the specified
/// direction, optionally filtered by relationship type.
#[derive(Debug, Clone)]
pub struct HasRelationship {
    /// Direction to check (Outgoing, Incoming, or Both).
    pub direction: RelationshipDirection,
    /// Optional relationship type filter.
    pub relationship_type: Option<String>,
}

impl HasRelationship {
    /// Create operator for outgoing relationships.
    pub fn outgoing(relationship_type: Option<String>) -> Self {
        Self {
            direction: RelationshipDirection::Outgoing,
            relationship_type,
        }
    }

    /// Create operator for incoming relationships.
    pub fn incoming(relationship_type: Option<String>) -> Self {
        Self {
            direction: RelationshipDirection::Incoming,
            relationship_type,
        }
    }

    /// Create operator for any direction.
    pub fn any(relationship_type: Option<String>) -> Self {
        Self {
            direction: RelationshipDirection::Both,
            relationship_type,
        }
    }

    /// Create operator with explicit direction.
    pub fn with_direction(direction: RelationshipDirection, relationship_type: Option<String>) -> Self {
        Self {
            direction,
            relationship_type,
        }
    }
}

impl RelationshipOperator for HasRelationship {
    fn evaluate(&self, entity: Uuid, manager: &dyn RelationshipManager) -> bool {
        let count = manager.count_relationships(
            entity,
            self.direction,
            self.relationship_type.as_deref(),
        );
        count > 0
    }

    fn selectivity_estimate(&self) -> f64 {
        // Having any relationship is fairly common
        0.3
    }

    fn can_use_index(&self) -> bool {
        // Can use adjacency index
        true
    }
}

/// Operator: Entity relationship count matches a condition.
///
/// Filters entities based on the number of relationships they have.
#[derive(Debug, Clone)]
pub struct RelationshipCount {
    /// Direction to count.
    pub direction: RelationshipDirection,
    /// Optional relationship type filter.
    pub relationship_type: Option<String>,
    /// Comparison operator.
    pub comparison: ComparisonOp,
    /// Value to compare against.
    pub value: usize,
}

impl RelationshipCount {
    /// Create operator for exact count match.
    pub fn exactly(
        direction: RelationshipDirection,
        relationship_type: Option<String>,
        count: usize,
    ) -> Self {
        Self {
            direction,
            relationship_type,
            comparison: ComparisonOp::Equal,
            value: count,
        }
    }

    /// Create operator for minimum count.
    pub fn at_least(
        direction: RelationshipDirection,
        relationship_type: Option<String>,
        count: usize,
    ) -> Self {
        Self {
            direction,
            relationship_type,
            comparison: ComparisonOp::GreaterThanOrEqual,
            value: count,
        }
    }

    /// Create operator for maximum count.
    pub fn at_most(
        direction: RelationshipDirection,
        relationship_type: Option<String>,
        count: usize,
    ) -> Self {
        Self {
            direction,
            relationship_type,
            comparison: ComparisonOp::LessThanOrEqual,
            value: count,
        }
    }

    /// Create operator for more than count.
    pub fn more_than(
        direction: RelationshipDirection,
        relationship_type: Option<String>,
        count: usize,
    ) -> Self {
        Self {
            direction,
            relationship_type,
            comparison: ComparisonOp::GreaterThan,
            value: count,
        }
    }

    /// Create operator for fewer than count.
    pub fn fewer_than(
        direction: RelationshipDirection,
        relationship_type: Option<String>,
        count: usize,
    ) -> Self {
        Self {
            direction,
            relationship_type,
            comparison: ComparisonOp::LessThan,
            value: count,
        }
    }

    /// Create operator with custom comparison.
    pub fn with_comparison(
        direction: RelationshipDirection,
        relationship_type: Option<String>,
        comparison: ComparisonOp,
        value: usize,
    ) -> Self {
        Self {
            direction,
            relationship_type,
            comparison,
            value,
        }
    }
}

impl RelationshipOperator for RelationshipCount {
    fn evaluate(&self, entity: Uuid, manager: &dyn RelationshipManager) -> bool {
        let count = manager.count_relationships(
            entity,
            self.direction,
            self.relationship_type.as_deref(),
        );
        self.comparison.evaluate(count, self.value)
    }

    fn selectivity_estimate(&self) -> f64 {
        match self.comparison {
            ComparisonOp::Equal if self.value == 0 => 0.7, // Many entities have no relationships
            ComparisonOp::Equal => 0.1, // Exact count is rare
            ComparisonOp::GreaterThan | ComparisonOp::GreaterThanOrEqual => 0.3,
            ComparisonOp::LessThan | ComparisonOp::LessThanOrEqual => 0.7,
            ComparisonOp::NotEqual => 0.9,
        }
    }
}

/// Operator: Entity has a direct relationship to a specific entity.
#[derive(Debug, Clone)]
pub struct HasRelationshipTo {
    /// Target entity to check connection to.
    pub target: Uuid,
    /// Direction of the relationship.
    pub direction: RelationshipDirection,
    /// Optional relationship type filter.
    pub relationship_type: Option<String>,
}

impl HasRelationshipTo {
    /// Create operator checking for outgoing relationship to target.
    pub fn new(target: Uuid, relationship_type: Option<String>) -> Self {
        Self {
            target,
            direction: RelationshipDirection::Outgoing,
            relationship_type,
        }
    }

    /// Create operator with explicit direction.
    pub fn with_direction(
        target: Uuid,
        direction: RelationshipDirection,
        relationship_type: Option<String>,
    ) -> Self {
        Self {
            target,
            direction,
            relationship_type,
        }
    }
}

impl RelationshipOperator for HasRelationshipTo {
    fn evaluate(&self, entity: Uuid, manager: &dyn RelationshipManager) -> bool {
        match self.direction {
            RelationshipDirection::Outgoing => {
                manager.has_relationship(entity, self.target, self.relationship_type.as_deref())
            }
            RelationshipDirection::Incoming => {
                manager.has_relationship(self.target, entity, self.relationship_type.as_deref())
            }
            RelationshipDirection::Both => {
                manager.has_relationship(entity, self.target, self.relationship_type.as_deref())
                    || manager.has_relationship(self.target, entity, self.relationship_type.as_deref())
            }
        }
    }

    fn selectivity_estimate(&self) -> f64 {
        // Direct relationship to specific entity is very selective
        0.01
    }

    fn can_use_index(&self) -> bool {
        true
    }
}

/// Operator: Entity is reachable from another entity within N hops.
///
/// Uses BFS traversal to check transitive reachability.
#[derive(Debug, Clone)]
pub struct ReachableFrom {
    /// Source entity to check reachability from.
    pub source: Uuid,
    /// Maximum traversal depth (None = unlimited).
    pub max_depth: Option<usize>,
    /// Direction of traversal.
    pub direction: RelationshipDirection,
    /// Optional relationship type filter.
    pub relationship_type: Option<String>,
}

impl ReachableFrom {
    /// Create operator with default settings (outgoing, unlimited depth).
    pub fn new(source: Uuid) -> Self {
        Self {
            source,
            max_depth: None,
            direction: RelationshipDirection::Outgoing,
            relationship_type: None,
        }
    }

    /// Set maximum traversal depth.
    pub fn with_max_depth(mut self, depth: usize) -> Self {
        self.max_depth = Some(depth);
        self
    }

    /// Set traversal direction.
    pub fn with_direction(mut self, direction: RelationshipDirection) -> Self {
        self.direction = direction;
        self
    }

    /// Set relationship type filter.
    pub fn with_relationship_type(mut self, rtype: impl Into<String>) -> Self {
        self.relationship_type = Some(rtype.into());
        self
    }

    /// Compute the set of all reachable entities (for caching).
    pub fn compute_reachable_set(&self, manager: &dyn RelationshipManager) -> HashSet<Uuid> {
        bfs_reachable(
            self.source,
            manager,
            self.direction,
            self.max_depth,
            self.relationship_type.as_deref(),
        )
    }
}

impl RelationshipOperator for ReachableFrom {
    fn evaluate(&self, entity: Uuid, manager: &dyn RelationshipManager) -> bool {
        if entity == self.source {
            return true;
        }

        let reachable = bfs_reachable(
            self.source,
            manager,
            self.direction,
            self.max_depth,
            self.relationship_type.as_deref(),
        );
        reachable.contains(&entity)
    }

    fn filter(&self, entities: &[Uuid], manager: &dyn RelationshipManager) -> Vec<Uuid> {
        // Compute reachable set once for better performance
        let reachable = self.compute_reachable_set(manager);
        entities
            .iter()
            .filter(|&e| *e == self.source || reachable.contains(e))
            .copied()
            .collect()
    }

    fn selectivity_estimate(&self) -> f64 {
        match self.max_depth {
            Some(1) => 0.05,
            Some(2) => 0.15,
            Some(d) if d <= 5 => 0.3,
            _ => 0.5,
        }
    }
}

/// Operator: Path exists between two specific entities.
///
/// Note: This operator ignores the entity being evaluated and instead
/// checks connectivity between `from` and `to`. Useful for global
/// connectivity constraints.
#[derive(Debug, Clone)]
pub struct PathExists {
    /// Source entity.
    pub from: Uuid,
    /// Target entity.
    pub to: Uuid,
    /// Maximum path length (None = unlimited).
    pub max_depth: Option<usize>,
    /// Optional relationship type filter.
    pub relationship_type: Option<String>,
}

impl PathExists {
    /// Create operator checking path existence.
    pub fn new(from: Uuid, to: Uuid) -> Self {
        Self {
            from,
            to,
            max_depth: None,
            relationship_type: None,
        }
    }

    /// Set maximum path depth.
    pub fn with_max_depth(mut self, depth: usize) -> Self {
        self.max_depth = Some(depth);
        self
    }

    /// Set relationship type filter.
    pub fn with_relationship_type(mut self, rtype: impl Into<String>) -> Self {
        self.relationship_type = Some(rtype.into());
        self
    }

    /// Find the shortest path (not just existence check).
    pub fn find_path(&self, manager: &dyn RelationshipManager) -> Option<Vec<Uuid>> {
        bfs_shortest_path(
            self.from,
            self.to,
            manager,
            self.max_depth,
            self.relationship_type.as_deref(),
        )
    }

    /// Check if a path exists.
    pub fn exists(&self, manager: &dyn RelationshipManager) -> bool {
        if self.from == self.to {
            return true;
        }

        let reachable = bfs_reachable(
            self.from,
            manager,
            RelationshipDirection::Both,
            self.max_depth,
            self.relationship_type.as_deref(),
        );
        reachable.contains(&self.to)
    }
}

impl RelationshipOperator for PathExists {
    fn evaluate(&self, _entity: Uuid, manager: &dyn RelationshipManager) -> bool {
        self.exists(manager)
    }

    fn selectivity_estimate(&self) -> f64 {
        0.1
    }
}

/// Composite operator: AND combination.
///
/// Matches entities that satisfy ALL child operators.
pub struct AndOperator {
    /// Child operators (all must match).
    pub operators: Vec<Box<dyn RelationshipOperator>>,
}

impl Debug for AndOperator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AndOperator")
            .field("operators", &format!("[{} operators]", self.operators.len()))
            .finish()
    }
}

impl AndOperator {
    /// Create AND operator from list of operators.
    pub fn new(operators: Vec<Box<dyn RelationshipOperator>>) -> Self {
        Self { operators }
    }

    /// Create AND operator from two operators.
    pub fn pair(
        left: Box<dyn RelationshipOperator>,
        right: Box<dyn RelationshipOperator>,
    ) -> Self {
        Self {
            operators: vec![left, right],
        }
    }
}

impl RelationshipOperator for AndOperator {
    fn evaluate(&self, entity: Uuid, manager: &dyn RelationshipManager) -> bool {
        self.operators.iter().all(|op| op.evaluate(entity, manager))
    }

    fn filter(&self, entities: &[Uuid], manager: &dyn RelationshipManager) -> Vec<Uuid> {
        // Order operators by selectivity for short-circuit optimization
        let mut sorted_ops: Vec<_> = self.operators.iter().collect();
        sorted_ops.sort_by(|a, b| {
            a.selectivity_estimate()
                .partial_cmp(&b.selectivity_estimate())
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let mut result: Vec<Uuid> = entities.to_vec();
        for op in sorted_ops {
            if result.is_empty() {
                break;
            }
            result = op.filter(&result, manager);
        }
        result
    }

    fn selectivity_estimate(&self) -> f64 {
        // Product of selectivities (assuming independence)
        self.operators
            .iter()
            .map(|op| op.selectivity_estimate())
            .product()
    }
}

/// Composite operator: OR combination.
///
/// Matches entities that satisfy ANY child operator.
pub struct OrOperator {
    /// Child operators (any must match).
    pub operators: Vec<Box<dyn RelationshipOperator>>,
}

impl Debug for OrOperator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrOperator")
            .field("operators", &format!("[{} operators]", self.operators.len()))
            .finish()
    }
}

impl OrOperator {
    /// Create OR operator from list of operators.
    pub fn new(operators: Vec<Box<dyn RelationshipOperator>>) -> Self {
        Self { operators }
    }

    /// Create OR operator from two operators.
    pub fn pair(
        left: Box<dyn RelationshipOperator>,
        right: Box<dyn RelationshipOperator>,
    ) -> Self {
        Self {
            operators: vec![left, right],
        }
    }
}

impl RelationshipOperator for OrOperator {
    fn evaluate(&self, entity: Uuid, manager: &dyn RelationshipManager) -> bool {
        self.operators.iter().any(|op| op.evaluate(entity, manager))
    }

    fn filter(&self, entities: &[Uuid], manager: &dyn RelationshipManager) -> Vec<Uuid> {
        let mut result_set: HashSet<Uuid> = HashSet::new();

        for op in &self.operators {
            for entity in op.filter(entities, manager) {
                result_set.insert(entity);
            }
        }

        result_set.into_iter().collect()
    }

    fn selectivity_estimate(&self) -> f64 {
        // P(A or B) = 1 - P(not A) * P(not B)
        let product: f64 = self
            .operators
            .iter()
            .map(|op| 1.0 - op.selectivity_estimate())
            .product();
        1.0 - product
    }
}

/// Composite operator: NOT (negation).
///
/// Matches entities that do NOT satisfy the inner operator.
pub struct NotOperator {
    /// Inner operator to negate.
    pub inner: Box<dyn RelationshipOperator>,
}

impl Debug for NotOperator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotOperator")
            .field("inner", &self.inner)
            .finish()
    }
}

impl NotOperator {
    /// Create NOT operator.
    pub fn new(inner: Box<dyn RelationshipOperator>) -> Self {
        Self { inner }
    }
}

impl RelationshipOperator for NotOperator {
    fn evaluate(&self, entity: Uuid, manager: &dyn RelationshipManager) -> bool {
        !self.inner.evaluate(entity, manager)
    }

    fn filter(&self, entities: &[Uuid], manager: &dyn RelationshipManager) -> Vec<Uuid> {
        let matches: HashSet<Uuid> = self.inner.filter(entities, manager).into_iter().collect();
        entities
            .iter()
            .filter(|e| !matches.contains(e))
            .copied()
            .collect()
    }

    fn selectivity_estimate(&self) -> f64 {
        1.0 - self.inner.selectivity_estimate()
    }
}

/// Builder for constructing complex relationship queries.
///
/// Provides a fluent API for building relationship operator trees.
#[derive(Default)]
pub struct RelationshipQueryBuilder {
    operators: Vec<Box<dyn RelationshipOperator>>,
}

impl Debug for RelationshipQueryBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelationshipQueryBuilder")
            .field("operator_count", &self.operators.len())
            .finish()
    }
}

impl RelationshipQueryBuilder {
    /// Create a new builder.
    pub fn new() -> Self {
        Self {
            operators: Vec::new(),
        }
    }

    /// Add a HasRelationship check for outgoing relationships.
    pub fn has_outgoing(mut self, relationship_type: Option<String>) -> Self {
        self.operators
            .push(Box::new(HasRelationship::outgoing(relationship_type)));
        self
    }

    /// Add a HasRelationship check for incoming relationships.
    pub fn has_incoming(mut self, relationship_type: Option<String>) -> Self {
        self.operators
            .push(Box::new(HasRelationship::incoming(relationship_type)));
        self
    }

    /// Add a HasRelationship check for any direction.
    pub fn has_any(mut self, relationship_type: Option<String>) -> Self {
        self.operators
            .push(Box::new(HasRelationship::any(relationship_type)));
        self
    }

    /// Add minimum outgoing relationship count constraint.
    pub fn min_outgoing(mut self, count: usize) -> Self {
        self.operators.push(Box::new(RelationshipCount::at_least(
            RelationshipDirection::Outgoing,
            None,
            count,
        )));
        self
    }

    /// Add minimum incoming relationship count constraint.
    pub fn min_incoming(mut self, count: usize) -> Self {
        self.operators.push(Box::new(RelationshipCount::at_least(
            RelationshipDirection::Incoming,
            None,
            count,
        )));
        self
    }

    /// Add maximum outgoing relationship count constraint.
    pub fn max_outgoing(mut self, count: usize) -> Self {
        self.operators.push(Box::new(RelationshipCount::at_most(
            RelationshipDirection::Outgoing,
            None,
            count,
        )));
        self
    }

    /// Add maximum incoming relationship count constraint.
    pub fn max_incoming(mut self, count: usize) -> Self {
        self.operators.push(Box::new(RelationshipCount::at_most(
            RelationshipDirection::Incoming,
            None,
            count,
        )));
        self
    }

    /// Add exact outgoing relationship count constraint.
    pub fn exactly_outgoing(mut self, count: usize) -> Self {
        self.operators.push(Box::new(RelationshipCount::exactly(
            RelationshipDirection::Outgoing,
            None,
            count,
        )));
        self
    }

    /// Add exact incoming relationship count constraint.
    pub fn exactly_incoming(mut self, count: usize) -> Self {
        self.operators.push(Box::new(RelationshipCount::exactly(
            RelationshipDirection::Incoming,
            None,
            count,
        )));
        self
    }

    /// Add direct connection constraint.
    pub fn connected_to(mut self, target: Uuid, relationship_type: Option<String>) -> Self {
        self.operators
            .push(Box::new(HasRelationshipTo::new(target, relationship_type)));
        self
    }

    /// Add reachability constraint.
    pub fn reachable_from(mut self, source: Uuid, max_depth: Option<usize>) -> Self {
        let mut op = ReachableFrom::new(source);
        if let Some(depth) = max_depth {
            op = op.with_max_depth(depth);
        }
        self.operators.push(Box::new(op));
        self
    }

    /// Add custom operator.
    pub fn with_operator(mut self, op: Box<dyn RelationshipOperator>) -> Self {
        self.operators.push(op);
        self
    }

    /// Build as AND operator (all conditions must match).
    pub fn build_and(self) -> Box<dyn RelationshipOperator> {
        if self.operators.len() == 1 {
            self.operators.into_iter().next().unwrap()
        } else {
            Box::new(AndOperator::new(self.operators))
        }
    }

    /// Build as OR operator (any condition must match).
    pub fn build_or(self) -> Box<dyn RelationshipOperator> {
        if self.operators.len() == 1 {
            self.operators.into_iter().next().unwrap()
        } else {
            Box::new(OrOperator::new(self.operators))
        }
    }

    /// Check if builder has any operators.
    pub fn is_empty(&self) -> bool {
        self.operators.is_empty()
    }

    /// Get the number of operators.
    pub fn len(&self) -> usize {
        self.operators.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecsdb_core::edge::{
        CreateEdgeRequest, Edge, EdgeId, EdgeStore, RelationshipFilter, RelationshipResult,
        RelationshipStats, RelationshipType,
    };

    // Mock implementation of RelationshipManager for testing
    struct MockRelationshipManager {
        store: EdgeStore,
    }

    impl MockRelationshipManager {
        fn new() -> Self {
            Self {
                store: EdgeStore::new(),
            }
        }

        fn add_edge(&self, source: Uuid, target: Uuid, rel_type: &str) {
            self.store
                .create_edge(CreateEdgeRequest::simple(source, target, rel_type), 1)
                .unwrap();
        }
    }

    impl RelationshipManager for MockRelationshipManager {
        fn create_relationship(
            &self,
            source: Uuid,
            target: Uuid,
            relationship_type: RelationshipType,
            payload: Option<Vec<u8>>,
            txn_id: u64,
        ) -> RelationshipResult<Edge> {
            let mut request = CreateEdgeRequest::new(source, target, relationship_type);
            if let Some(p) = payload {
                request = request.with_payload(p);
            }
            self.store.create_edge(request, txn_id)
        }

        fn create_relationships_batch(
            &self,
            requests: Vec<CreateEdgeRequest>,
            txn_id: u64,
        ) -> Vec<RelationshipResult<Edge>> {
            let summary = self.store.create_edges_batch(requests, txn_id);
            summary
                .results
                .into_iter()
                .map(|r| {
                    if r.success {
                        self.store.read_edge(r.edge_id)
                    } else {
                        Err(r.error.unwrap())
                    }
                })
                .collect()
        }

        fn get_relationship(&self, edge_id: EdgeId) -> RelationshipResult<Edge> {
            self.store.read_edge(edge_id)
        }

        fn get_relationships(
            &self,
            entity: Uuid,
            direction: RelationshipDirection,
            _filter: RelationshipFilter,
        ) -> RelationshipResult<Vec<Edge>> {
            match direction {
                RelationshipDirection::Outgoing => Ok(self.store.get_outgoing_edges(entity)),
                RelationshipDirection::Incoming => Ok(self.store.get_incoming_edges(entity)),
                RelationshipDirection::Both => Ok(self.store.get_edges_for_entity(entity)),
            }
        }

        fn get_neighbors(
            &self,
            entity: Uuid,
            direction: RelationshipDirection,
            _relationship_type: Option<&str>,
        ) -> RelationshipResult<Vec<Uuid>> {
            match direction {
                RelationshipDirection::Outgoing => Ok(self.store.get_targets(entity)),
                RelationshipDirection::Incoming => Ok(self.store.get_sources(entity)),
                RelationshipDirection::Both => {
                    let mut result = self.store.get_targets(entity);
                    result.extend(self.store.get_sources(entity));
                    Ok(result)
                }
            }
        }

        fn has_relationship(
            &self,
            source: Uuid,
            target: Uuid,
            relationship_type: Option<&str>,
        ) -> bool {
            match relationship_type {
                Some(rt) => self.store.edge_exists(source, target, rt),
                None => self
                    .store
                    .get_outgoing_edges(source)
                    .iter()
                    .any(|e| e.target == target),
            }
        }

        fn get_relationship_between(
            &self,
            source: Uuid,
            target: Uuid,
            relationship_type: Option<&str>,
        ) -> RelationshipResult<Option<Edge>> {
            match relationship_type {
                Some(rt) => Ok(self.store.find_edge(source, target, rt)),
                None => Ok(self
                    .store
                    .get_outgoing_edges(source)
                    .into_iter()
                    .find(|e| e.target == target)),
            }
        }

        fn update_relationship(
            &self,
            edge_id: EdgeId,
            payload: Option<Vec<u8>>,
            txn_id: u64,
        ) -> RelationshipResult<Edge> {
            let request = ecsdb_core::edge::UpdateEdgeRequest { edge_id, payload };
            self.store.update_edge(request, txn_id)
        }

        fn delete_relationship(&self, edge_id: EdgeId, txn_id: u64) -> RelationshipResult<()> {
            self.store.delete_edge(edge_id, txn_id)
        }

        fn delete_relationships_for_entity(
            &self,
            entity: Uuid,
            direction: RelationshipDirection,
            txn_id: u64,
        ) -> RelationshipResult<usize> {
            let edges = match direction {
                RelationshipDirection::Outgoing => self.store.get_outgoing_edges(entity),
                RelationshipDirection::Incoming => self.store.get_incoming_edges(entity),
                RelationshipDirection::Both => self.store.get_edges_for_entity(entity),
            };
            let count = edges.len();
            for edge in edges {
                self.store.delete_edge(edge.id, txn_id)?;
            }
            Ok(count)
        }

        fn count_relationships(
            &self,
            entity: Uuid,
            direction: RelationshipDirection,
            _relationship_type: Option<&str>,
        ) -> usize {
            match direction {
                RelationshipDirection::Outgoing => self.store.get_outgoing_edges(entity).len(),
                RelationshipDirection::Incoming => self.store.get_incoming_edges(entity).len(),
                RelationshipDirection::Both => self.store.get_edges_for_entity(entity).len(),
            }
        }

        fn get_stats(&self) -> RelationshipStats {
            RelationshipStats::default()
        }

        fn has_any_relationships(&self, entity: Uuid) -> bool {
            !self.store.get_edges_for_entity(entity).is_empty()
        }
    }

    // ComparisonOp tests
    #[test]
    fn test_comparison_op_evaluate() {
        assert!(ComparisonOp::Equal.evaluate(5, 5));
        assert!(!ComparisonOp::Equal.evaluate(5, 3));

        assert!(ComparisonOp::NotEqual.evaluate(5, 3));
        assert!(!ComparisonOp::NotEqual.evaluate(5, 5));

        assert!(ComparisonOp::LessThan.evaluate(3, 5));
        assert!(!ComparisonOp::LessThan.evaluate(5, 3));

        assert!(ComparisonOp::LessThanOrEqual.evaluate(3, 5));
        assert!(ComparisonOp::LessThanOrEqual.evaluate(5, 5));
        assert!(!ComparisonOp::LessThanOrEqual.evaluate(6, 5));

        assert!(ComparisonOp::GreaterThan.evaluate(5, 3));
        assert!(!ComparisonOp::GreaterThan.evaluate(3, 5));

        assert!(ComparisonOp::GreaterThanOrEqual.evaluate(5, 3));
        assert!(ComparisonOp::GreaterThanOrEqual.evaluate(5, 5));
        assert!(!ComparisonOp::GreaterThanOrEqual.evaluate(4, 5));
    }

    #[test]
    fn test_comparison_op_display() {
        assert_eq!(format!("{}", ComparisonOp::Equal), "==");
        assert_eq!(format!("{}", ComparisonOp::NotEqual), "!=");
        assert_eq!(format!("{}", ComparisonOp::LessThan), "<");
        assert_eq!(format!("{}", ComparisonOp::LessThanOrEqual), "<=");
        assert_eq!(format!("{}", ComparisonOp::GreaterThan), ">");
        assert_eq!(format!("{}", ComparisonOp::GreaterThanOrEqual), ">=");
    }

    // HasRelationship tests
    #[test]
    fn test_has_relationship_outgoing() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");

        let op = HasRelationship::outgoing(None);
        assert!(op.evaluate(a, &manager));
        assert!(!op.evaluate(c, &manager));
    }

    #[test]
    fn test_has_relationship_incoming() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");

        let op = HasRelationship::incoming(None);
        assert!(op.evaluate(b, &manager));
        assert!(!op.evaluate(c, &manager));
    }

    #[test]
    fn test_has_relationship_any() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");

        let op = HasRelationship::any(None);
        assert!(op.evaluate(a, &manager));
        assert!(op.evaluate(b, &manager));
        assert!(!op.evaluate(c, &manager));
    }

    #[test]
    fn test_has_relationship_selectivity() {
        let op = HasRelationship::outgoing(None);
        assert!((op.selectivity_estimate() - 0.3).abs() < 0.001);
    }

    #[test]
    fn test_has_relationship_can_use_index() {
        let op = HasRelationship::outgoing(None);
        assert!(op.can_use_index());
    }

    // RelationshipCount tests
    #[test]
    fn test_relationship_count_exactly() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");
        manager.add_edge(a, c, "owns");

        let op = RelationshipCount::exactly(RelationshipDirection::Outgoing, None, 2);
        assert!(op.evaluate(a, &manager));

        let op = RelationshipCount::exactly(RelationshipDirection::Outgoing, None, 1);
        assert!(!op.evaluate(a, &manager));
    }

    #[test]
    fn test_relationship_count_at_least() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");
        manager.add_edge(a, c, "owns");

        let op = RelationshipCount::at_least(RelationshipDirection::Outgoing, None, 2);
        assert!(op.evaluate(a, &manager));

        let op = RelationshipCount::at_least(RelationshipDirection::Outgoing, None, 3);
        assert!(!op.evaluate(a, &manager));
    }

    #[test]
    fn test_relationship_count_at_most() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");
        manager.add_edge(a, c, "owns");

        let op = RelationshipCount::at_most(RelationshipDirection::Outgoing, None, 2);
        assert!(op.evaluate(a, &manager));

        let op = RelationshipCount::at_most(RelationshipDirection::Outgoing, None, 1);
        assert!(!op.evaluate(a, &manager));
    }

    #[test]
    fn test_relationship_count_more_than() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");
        manager.add_edge(a, c, "owns");

        let op = RelationshipCount::more_than(RelationshipDirection::Outgoing, None, 1);
        assert!(op.evaluate(a, &manager));

        let op = RelationshipCount::more_than(RelationshipDirection::Outgoing, None, 2);
        assert!(!op.evaluate(a, &manager));
    }

    #[test]
    fn test_relationship_count_fewer_than() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");
        manager.add_edge(a, c, "owns");

        let op = RelationshipCount::fewer_than(RelationshipDirection::Outgoing, None, 3);
        assert!(op.evaluate(a, &manager));

        let op = RelationshipCount::fewer_than(RelationshipDirection::Outgoing, None, 2);
        assert!(!op.evaluate(a, &manager));
    }

    #[test]
    fn test_relationship_count_selectivity() {
        let op = RelationshipCount::exactly(RelationshipDirection::Outgoing, None, 0);
        assert!((op.selectivity_estimate() - 0.7).abs() < 0.001);

        let op = RelationshipCount::exactly(RelationshipDirection::Outgoing, None, 5);
        assert!((op.selectivity_estimate() - 0.1).abs() < 0.001);
    }

    // HasRelationshipTo tests
    #[test]
    fn test_has_relationship_to() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");

        let op = HasRelationshipTo::new(b, None);
        assert!(op.evaluate(a, &manager));
        assert!(!op.evaluate(c, &manager));
    }

    #[test]
    fn test_has_relationship_to_selectivity() {
        let op = HasRelationshipTo::new(Uuid::new_v4(), None);
        assert!((op.selectivity_estimate() - 0.01).abs() < 0.001);
    }

    #[test]
    fn test_has_relationship_to_can_use_index() {
        let op = HasRelationshipTo::new(Uuid::new_v4(), None);
        assert!(op.can_use_index());
    }

    // ReachableFrom tests
    #[test]
    fn test_reachable_from_direct() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();

        manager.add_edge(a, b, "next");

        let op = ReachableFrom::new(a);
        assert!(op.evaluate(a, &manager)); // Source itself
        assert!(op.evaluate(b, &manager)); // Direct connection
    }

    #[test]
    fn test_reachable_from_transitive() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");

        let op = ReachableFrom::new(a);
        assert!(op.evaluate(c, &manager));
    }

    #[test]
    fn test_reachable_from_with_depth_limit() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");

        let op = ReachableFrom::new(a).with_max_depth(1);
        assert!(op.evaluate(b, &manager));
        assert!(!op.evaluate(c, &manager));
    }

    #[test]
    fn test_reachable_from_compute_set() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");

        let op = ReachableFrom::new(a);
        let reachable = op.compute_reachable_set(&manager);

        assert!(reachable.contains(&b));
        assert!(reachable.contains(&c));
    }

    #[test]
    fn test_reachable_from_selectivity() {
        let op = ReachableFrom::new(Uuid::new_v4()).with_max_depth(1);
        assert!((op.selectivity_estimate() - 0.05).abs() < 0.001);

        let op = ReachableFrom::new(Uuid::new_v4()).with_max_depth(2);
        assert!((op.selectivity_estimate() - 0.15).abs() < 0.001);
    }

    // PathExists tests
    #[test]
    fn test_path_exists() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();
        let d = Uuid::new_v4();

        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");

        let op = PathExists::new(a, c);
        assert!(op.exists(&manager));
        assert!(op.evaluate(Uuid::new_v4(), &manager)); // Entity param is ignored

        let op = PathExists::new(a, d);
        assert!(!op.exists(&manager));
    }

    #[test]
    fn test_path_exists_find_path() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");

        let op = PathExists::new(a, c);
        let path = op.find_path(&manager).unwrap();

        assert_eq!(path.len(), 3);
        assert_eq!(path[0], a);
        assert_eq!(path[2], c);
    }

    #[test]
    fn test_path_exists_same_entity() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();

        let op = PathExists::new(a, a);
        assert!(op.exists(&manager));
    }

    // AndOperator tests
    #[test]
    fn test_and_operator() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");
        manager.add_edge(a, c, "owns");
        manager.add_edge(c, a, "uses");

        let op = AndOperator::new(vec![
            Box::new(HasRelationship::outgoing(None)),
            Box::new(HasRelationship::incoming(None)),
        ]);

        assert!(op.evaluate(a, &manager)); // Has both outgoing and incoming
        assert!(!op.evaluate(b, &manager)); // Only has incoming
    }

    #[test]
    fn test_and_operator_selectivity() {
        let op = AndOperator::new(vec![
            Box::new(HasRelationship::outgoing(None)),
            Box::new(HasRelationship::incoming(None)),
        ]);

        // 0.3 * 0.3 = 0.09
        assert!((op.selectivity_estimate() - 0.09).abs() < 0.01);
    }

    #[test]
    fn test_and_operator_filter() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");
        manager.add_edge(c, a, "uses");

        let op = AndOperator::new(vec![
            Box::new(HasRelationship::outgoing(None)),
            Box::new(HasRelationship::incoming(None)),
        ]);

        let entities = vec![a, b, c];
        let filtered = op.filter(&entities, &manager);

        assert_eq!(filtered.len(), 1);
        assert!(filtered.contains(&a));
    }

    // OrOperator tests
    #[test]
    fn test_or_operator() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();
        let d = Uuid::new_v4();

        manager.add_edge(a, b, "owns");

        let op = OrOperator::new(vec![
            Box::new(HasRelationship::outgoing(None)),
            Box::new(HasRelationship::incoming(None)),
        ]);

        assert!(op.evaluate(a, &manager)); // Has outgoing
        assert!(op.evaluate(b, &manager)); // Has incoming
        assert!(!op.evaluate(c, &manager)); // Has neither
        assert!(!op.evaluate(d, &manager)); // Has neither
    }

    #[test]
    fn test_or_operator_selectivity() {
        let op = OrOperator::new(vec![
            Box::new(HasRelationship::outgoing(None)),
            Box::new(HasRelationship::incoming(None)),
        ]);

        // 1 - (1-0.3) * (1-0.3) = 1 - 0.49 = 0.51
        assert!((op.selectivity_estimate() - 0.51).abs() < 0.01);
    }

    #[test]
    fn test_or_operator_filter() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");

        let op = OrOperator::new(vec![
            Box::new(HasRelationship::outgoing(None)),
            Box::new(HasRelationship::incoming(None)),
        ]);

        let entities = vec![a, b, c];
        let filtered = op.filter(&entities, &manager);

        assert_eq!(filtered.len(), 2);
        assert!(filtered.contains(&a));
        assert!(filtered.contains(&b));
    }

    // NotOperator tests
    #[test]
    fn test_not_operator() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");

        let op = NotOperator::new(Box::new(HasRelationship::outgoing(None)));

        assert!(!op.evaluate(a, &manager)); // Has outgoing
        assert!(op.evaluate(b, &manager)); // No outgoing
        assert!(op.evaluate(c, &manager)); // No outgoing
    }

    #[test]
    fn test_not_operator_selectivity() {
        let op = NotOperator::new(Box::new(HasRelationship::outgoing(None)));

        // 1 - 0.3 = 0.7
        assert!((op.selectivity_estimate() - 0.7).abs() < 0.01);
    }

    #[test]
    fn test_not_operator_filter() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");

        let op = NotOperator::new(Box::new(HasRelationship::outgoing(None)));

        let entities = vec![a, b, c];
        let filtered = op.filter(&entities, &manager);

        assert_eq!(filtered.len(), 2);
        assert!(filtered.contains(&b));
        assert!(filtered.contains(&c));
    }

    // RelationshipQueryBuilder tests
    #[test]
    fn test_builder_has_outgoing() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();

        manager.add_edge(a, b, "owns");

        let query = RelationshipQueryBuilder::new()
            .has_outgoing(None)
            .build_and();

        assert!(query.evaluate(a, &manager));
        assert!(!query.evaluate(b, &manager));
    }

    #[test]
    fn test_builder_has_incoming() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();

        manager.add_edge(a, b, "owns");

        let query = RelationshipQueryBuilder::new()
            .has_incoming(None)
            .build_and();

        assert!(!query.evaluate(a, &manager));
        assert!(query.evaluate(b, &manager));
    }

    #[test]
    fn test_builder_min_outgoing() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");
        manager.add_edge(a, c, "owns");

        let query = RelationshipQueryBuilder::new()
            .min_outgoing(2)
            .build_and();

        assert!(query.evaluate(a, &manager));

        let query = RelationshipQueryBuilder::new()
            .min_outgoing(3)
            .build_and();

        assert!(!query.evaluate(a, &manager));
    }

    #[test]
    fn test_builder_connected_to() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");

        let query = RelationshipQueryBuilder::new()
            .connected_to(b, None)
            .build_and();

        assert!(query.evaluate(a, &manager));
        assert!(!query.evaluate(c, &manager));
    }

    #[test]
    fn test_builder_reachable_from() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");

        let query = RelationshipQueryBuilder::new()
            .reachable_from(a, None)
            .build_and();

        assert!(query.evaluate(b, &manager));
        assert!(query.evaluate(c, &manager));
    }

    #[test]
    fn test_builder_complex_and() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");
        manager.add_edge(a, c, "owns");
        manager.add_edge(c, a, "uses");

        let query = RelationshipQueryBuilder::new()
            .min_outgoing(2)
            .has_incoming(None)
            .build_and();

        assert!(query.evaluate(a, &manager));
        assert!(!query.evaluate(b, &manager));
    }

    #[test]
    fn test_builder_build_or() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");

        let query = RelationshipQueryBuilder::new()
            .has_outgoing(None)
            .has_incoming(None)
            .build_or();

        assert!(query.evaluate(a, &manager)); // Has outgoing
        assert!(query.evaluate(b, &manager)); // Has incoming
        assert!(!query.evaluate(c, &manager)); // Has neither
    }

    #[test]
    fn test_builder_is_empty() {
        let builder = RelationshipQueryBuilder::new();
        assert!(builder.is_empty());

        let builder = RelationshipQueryBuilder::new().has_outgoing(None);
        assert!(!builder.is_empty());
    }

    #[test]
    fn test_builder_len() {
        let builder = RelationshipQueryBuilder::new();
        assert_eq!(builder.len(), 0);

        let builder = RelationshipQueryBuilder::new()
            .has_outgoing(None)
            .has_incoming(None);
        assert_eq!(builder.len(), 2);
    }

    #[test]
    fn test_builder_single_operator() {
        // When building with a single operator, it should be returned directly
        let query = RelationshipQueryBuilder::new()
            .has_outgoing(None)
            .build_and();

        // The result should be a HasRelationship, not an AndOperator
        // We can verify this indirectly through selectivity
        assert!((query.selectivity_estimate() - 0.3).abs() < 0.001);
    }

    // Debug implementation tests
    #[test]
    fn test_debug_implementations() {
        let _and = format!(
            "{:?}",
            AndOperator::new(vec![Box::new(HasRelationship::outgoing(None))])
        );
        let _or = format!(
            "{:?}",
            OrOperator::new(vec![Box::new(HasRelationship::outgoing(None))])
        );
        let _not = format!(
            "{:?}",
            NotOperator::new(Box::new(HasRelationship::outgoing(None)))
        );
        let _builder = format!("{:?}", RelationshipQueryBuilder::new());
    }
}
