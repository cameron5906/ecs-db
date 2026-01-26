# TICKET-13-008: Relationship Query Operators

## Metadata
- **Sprint:** 13
- **Priority:** P1
- **Complexity:** L
- **Depends On:** TICKET-13-006, TICKET-13-007
- **Blocks:** None

## Description
Implement query operators for filtering and matching entities based on their relationships. These operators integrate with the query planner to enable queries like "find all entities that have a 'parent_of' relationship" or "find entities with at least 3 incoming relationships". The operators support composition for complex relationship patterns.

## Acceptance Criteria
- [ ] `HasRelationship` operator for existence checks
- [ ] `RelationshipCount` operator for degree filtering
- [ ] `ReachableFrom` operator for transitive queries
- [ ] `PathExists` operator for connectivity checks
- [ ] Operator composition (AND, OR, NOT)
- [ ] Integration with query plan execution
- [ ] Index-aware optimization hints
- [ ] Lazy evaluation for large result sets

## Technical Details

### Data Structures
```rust
use std::collections::HashSet;
use uuid::Uuid;

use crate::edge::{RelationshipDirection, RelationshipManager, GraphTraversal, TraversalConfig};

/// Comparison operators for numeric constraints
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComparisonOp {
    Equal,
    NotEqual,
    LessThan,
    LessThanOrEqual,
    GreaterThan,
    GreaterThanOrEqual,
}

impl ComparisonOp {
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

/// Base trait for relationship operators
pub trait RelationshipOperator: Send + Sync {
    /// Evaluate the operator for a single entity
    fn evaluate(&self, entity: Uuid, manager: &dyn RelationshipManager) -> bool;

    /// Evaluate the operator for multiple entities, returning matching ones
    fn filter(&self, entities: &[Uuid], manager: &dyn RelationshipManager) -> Vec<Uuid> {
        entities
            .iter()
            .filter(|&e| self.evaluate(*e, manager))
            .copied()
            .collect()
    }

    /// Get an estimate of selectivity (0.0 to 1.0)
    fn selectivity_estimate(&self) -> f64 {
        0.5
    }

    /// Check if this operator can use an index
    fn can_use_index(&self) -> bool {
        false
    }
}

/// Operator: Entity has a relationship of a specific type
#[derive(Debug, Clone)]
pub struct HasRelationship {
    pub direction: RelationshipDirection,
    pub relationship_type: Option<String>,
}

impl HasRelationship {
    pub fn outgoing(relationship_type: Option<String>) -> Self {
        Self {
            direction: RelationshipDirection::Outgoing,
            relationship_type,
        }
    }

    pub fn incoming(relationship_type: Option<String>) -> Self {
        Self {
            direction: RelationshipDirection::Incoming,
            relationship_type,
        }
    }

    pub fn any(relationship_type: Option<String>) -> Self {
        Self {
            direction: RelationshipDirection::Both,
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
        0.3
    }

    fn can_use_index(&self) -> bool {
        true
    }
}

/// Operator: Entity relationship count matches a condition
#[derive(Debug, Clone)]
pub struct RelationshipCount {
    pub direction: RelationshipDirection,
    pub relationship_type: Option<String>,
    pub comparison: ComparisonOp,
    pub value: usize,
}

impl RelationshipCount {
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
            ComparisonOp::Equal if self.value == 0 => 0.7,
            ComparisonOp::Equal => 0.1,
            ComparisonOp::GreaterThan | ComparisonOp::GreaterThanOrEqual => 0.3,
            ComparisonOp::LessThan | ComparisonOp::LessThanOrEqual => 0.7,
            ComparisonOp::NotEqual => 0.9,
        }
    }
}

/// Operator: Entity has a direct relationship to a specific entity
#[derive(Debug, Clone)]
pub struct HasRelationshipTo {
    pub target: Uuid,
    pub direction: RelationshipDirection,
    pub relationship_type: Option<String>,
}

impl HasRelationshipTo {
    pub fn new(target: Uuid, relationship_type: Option<String>) -> Self {
        Self {
            target,
            direction: RelationshipDirection::Outgoing,
            relationship_type,
        }
    }
}

impl RelationshipOperator for HasRelationshipTo {
    fn evaluate(&self, entity: Uuid, manager: &dyn RelationshipManager) -> bool {
        manager.has_relationship(entity, self.target, self.relationship_type.as_deref())
    }

    fn selectivity_estimate(&self) -> f64 {
        0.01
    }

    fn can_use_index(&self) -> bool {
        true
    }
}

/// Operator: Entity is reachable from another entity within N hops
#[derive(Debug, Clone)]
pub struct ReachableFrom {
    pub source: Uuid,
    pub max_depth: Option<usize>,
    pub direction: RelationshipDirection,
    pub relationship_type: Option<String>,
}

impl ReachableFrom {
    pub fn new(source: Uuid) -> Self {
        Self {
            source,
            max_depth: None,
            direction: RelationshipDirection::Outgoing,
            relationship_type: None,
        }
    }

    pub fn with_max_depth(mut self, depth: usize) -> Self {
        self.max_depth = Some(depth);
        self
    }

    pub fn with_direction(mut self, direction: RelationshipDirection) -> Self {
        self.direction = direction;
        self
    }

    pub fn with_relationship_type(mut self, rtype: String) -> Self {
        self.relationship_type = Some(rtype);
        self
    }

    /// Compute the set of reachable entities (for caching)
    pub fn compute_reachable_set(&self, manager: &dyn RelationshipManager) -> HashSet<Uuid> {
        let traversal = GraphTraversal::new(manager);
        let mut config = TraversalConfig::new().with_direction(self.direction);
        if let Some(depth) = self.max_depth {
            config = config.with_max_depth(depth);
        }
        if let Some(ref rtype) = self.relationship_type {
            config = config.with_relationship_types(vec![rtype.clone()]);
        }

        traversal.bfs(self.source, config).entities().into_iter().collect()
    }
}

impl RelationshipOperator for ReachableFrom {
    fn evaluate(&self, entity: Uuid, manager: &dyn RelationshipManager) -> bool {
        if entity == self.source {
            return true;
        }

        let traversal = GraphTraversal::new(manager);
        let mut config = TraversalConfig::new().with_direction(self.direction);
        if let Some(depth) = self.max_depth {
            config = config.with_max_depth(depth);
        }
        if let Some(ref rtype) = self.relationship_type {
            config = config.with_relationship_types(vec![rtype.clone()]);
        }

        traversal.bfs(self.source, config).entities().contains(&entity)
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

/// Operator: Path exists between two entities
#[derive(Debug, Clone)]
pub struct PathExists {
    pub from: Uuid,
    pub to: Uuid,
    pub max_depth: Option<usize>,
    pub relationship_type: Option<String>,
}

impl PathExists {
    pub fn new(from: Uuid, to: Uuid) -> Self {
        Self {
            from,
            to,
            max_depth: None,
            relationship_type: None,
        }
    }

    /// Find the path (not just existence check)
    pub fn find_path(&self, manager: &dyn RelationshipManager) -> Option<Vec<Uuid>> {
        let traversal = GraphTraversal::new(manager);
        traversal.find_shortest_path(self.from, self.to)
    }
}

impl RelationshipOperator for PathExists {
    fn evaluate(&self, _entity: Uuid, manager: &dyn RelationshipManager) -> bool {
        self.find_path(manager).is_some()
    }

    fn selectivity_estimate(&self) -> f64 {
        0.1
    }
}

/// Composite operator: AND combination
#[derive(Debug)]
pub struct AndOperator {
    pub operators: Vec<Box<dyn RelationshipOperator>>,
}

impl AndOperator {
    pub fn new(operators: Vec<Box<dyn RelationshipOperator>>) -> Self {
        Self { operators }
    }
}

impl RelationshipOperator for AndOperator {
    fn evaluate(&self, entity: Uuid, manager: &dyn RelationshipManager) -> bool {
        self.operators.iter().all(|op| op.evaluate(entity, manager))
    }

    fn selectivity_estimate(&self) -> f64 {
        self.operators
            .iter()
            .map(|op| op.selectivity_estimate())
            .product()
    }
}

/// Composite operator: OR combination
#[derive(Debug)]
pub struct OrOperator {
    pub operators: Vec<Box<dyn RelationshipOperator>>,
}

impl OrOperator {
    pub fn new(operators: Vec<Box<dyn RelationshipOperator>>) -> Self {
        Self { operators }
    }
}

impl RelationshipOperator for OrOperator {
    fn evaluate(&self, entity: Uuid, manager: &dyn RelationshipManager) -> bool {
        self.operators.iter().any(|op| op.evaluate(entity, manager))
    }

    fn selectivity_estimate(&self) -> f64 {
        let product: f64 = self.operators
            .iter()
            .map(|op| 1.0 - op.selectivity_estimate())
            .product();
        1.0 - product
    }
}

/// Composite operator: NOT
#[derive(Debug)]
pub struct NotOperator {
    pub inner: Box<dyn RelationshipOperator>,
}

impl NotOperator {
    pub fn new(inner: Box<dyn RelationshipOperator>) -> Self {
        Self { inner }
    }
}

impl RelationshipOperator for NotOperator {
    fn evaluate(&self, entity: Uuid, manager: &dyn RelationshipManager) -> bool {
        !self.inner.evaluate(entity, manager)
    }

    fn selectivity_estimate(&self) -> f64 {
        1.0 - self.inner.selectivity_estimate()
    }
}

/// Builder for constructing complex relationship queries
pub struct RelationshipQueryBuilder {
    operators: Vec<Box<dyn RelationshipOperator>>,
}

impl RelationshipQueryBuilder {
    pub fn new() -> Self {
        Self {
            operators: Vec::new(),
        }
    }

    pub fn has_outgoing(mut self, relationship_type: Option<String>) -> Self {
        self.operators.push(Box::new(HasRelationship::outgoing(relationship_type)));
        self
    }

    pub fn has_incoming(mut self, relationship_type: Option<String>) -> Self {
        self.operators.push(Box::new(HasRelationship::incoming(relationship_type)));
        self
    }

    pub fn min_outgoing(mut self, count: usize) -> Self {
        self.operators.push(Box::new(RelationshipCount::at_least(
            RelationshipDirection::Outgoing,
            None,
            count,
        )));
        self
    }

    pub fn min_incoming(mut self, count: usize) -> Self {
        self.operators.push(Box::new(RelationshipCount::at_least(
            RelationshipDirection::Incoming,
            None,
            count,
        )));
        self
    }

    pub fn connected_to(mut self, target: Uuid, relationship_type: Option<String>) -> Self {
        self.operators.push(Box::new(HasRelationshipTo::new(target, relationship_type)));
        self
    }

    pub fn reachable_from(mut self, source: Uuid, max_depth: Option<usize>) -> Self {
        let mut op = ReachableFrom::new(source);
        if let Some(depth) = max_depth {
            op = op.with_max_depth(depth);
        }
        self.operators.push(Box::new(op));
        self
    }

    pub fn build_and(self) -> Box<dyn RelationshipOperator> {
        Box::new(AndOperator::new(self.operators))
    }

    pub fn build_or(self) -> Box<dyn RelationshipOperator> {
        Box::new(OrOperator::new(self.operators))
    }
}

impl Default for RelationshipQueryBuilder {
    fn default() -> Self {
        Self::new()
    }
}
```

### Implementation Notes
- Operators implement a common trait for polymorphic use
- Selectivity estimates help query optimizer choose execution order
- ReachableFrom can cache its result set for repeated evaluations
- Composite operators enable complex boolean logic
- Builder pattern provides ergonomic query construction
- Consider lazy iterator versions for large result sets
- Index hints inform the query planner about optimization opportunities

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/operators/relationship.rs` | Create | Relationship query operators |
| `ecsdb-query/src/operators/mod.rs` | Modify | Add relationship module |

## Testing Requirements
- [ ] Unit tests for HasRelationship operator
- [ ] Unit tests for RelationshipCount operator
- [ ] Unit tests for HasRelationshipTo operator
- [ ] Unit tests for ReachableFrom operator
- [ ] Unit tests for composite operators (AND, OR, NOT)
- [ ] Unit tests for selectivity estimates
- [ ] Unit tests for query builder
- [ ] Integration tests with real relationship data
- [ ] Performance tests for large graphs

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
