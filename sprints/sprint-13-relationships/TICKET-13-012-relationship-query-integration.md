# TICKET-13-012: Relationship Query Integration

## Metadata
- **Sprint:** 13
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-13-006, TICKET-13-011, Sprint 09 (Query Planner)
- **Blocks:** Sprint 15 (gRPC Server)

## Description
Integrate relationship traversal with the Query Planner and Executor to support relationship-based queries. This enables queries like "find all entities related to X" or "find entities with children matching criteria" through the standard query interface.

The relationship storage and manager exist, but there's no integration with the query execution pipeline.

## Acceptance Criteria
- [ ] Plan and execute HAS_PARENT queries
- [ ] Plan and execute HAS_CHILD queries
- [ ] Support relationship type filtering in queries
- [ ] Support recursive relationship traversal
- [ ] Optimize relationship joins with indices
- [ ] Combine relationship and component filters
- [ ] Support relationship predicates in WHERE clause

## Technical Details

### Relationship Plan Nodes
```rust
use crate::plan::{PlanSet, Predicate};
use uuid::Uuid;

/// Direction for relationship traversal in queries
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraversalDirection {
    /// Find entities that are parents of the source
    ToParent,
    /// Find entities that are children of the source
    ToChild,
    /// Find entities connected in either direction
    Both,
}

/// Relationship traversal plan node
#[derive(Debug, Clone)]
pub struct RelationshipPlan {
    /// Source set to start traversal from
    pub source: Box<PlanSet>,
    /// Direction of traversal
    pub direction: TraversalDirection,
    /// Filter by relationship type (None = any type)
    pub relationship_type: Option<String>,
    /// Predicates on relationship properties
    pub predicates: Vec<Predicate>,
    /// Maximum depth for recursive traversal (1 = immediate only)
    pub max_depth: usize,
}

impl RelationshipPlan {
    pub fn parent_of(source: PlanSet) -> Self {
        Self {
            source: Box::new(source),
            direction: TraversalDirection::ToParent,
            relationship_type: None,
            predicates: vec![],
            max_depth: 1,
        }
    }

    pub fn child_of(source: PlanSet) -> Self {
        Self {
            source: Box::new(source),
            direction: TraversalDirection::ToChild,
            relationship_type: None,
            predicates: vec![],
            max_depth: 1,
        }
    }

    pub fn with_type(mut self, rel_type: impl Into<String>) -> Self {
        self.relationship_type = Some(rel_type.into());
        self
    }

    pub fn with_max_depth(mut self, depth: usize) -> Self {
        self.max_depth = depth;
        self
    }

    pub fn with_predicates(mut self, predicates: Vec<Predicate>) -> Self {
        self.predicates = predicates;
        self
    }
}
```

### Relationship Executor
```rust
use crate::executor::{PlanExecutor, BatchIterator, EntityResult, QueryError};
use crate::edge::{RelationshipManager, RelationshipDirection, RelationshipFilter};
use std::collections::HashSet;
use std::sync::Arc;

/// Executor for relationship traversal
pub struct RelationshipExecutor {
    source: Box<dyn PlanExecutor>,
    relationship_manager: Arc<dyn RelationshipManager>,
    direction: TraversalDirection,
    relationship_type: Option<String>,
    predicates: Vec<Predicate>,
    max_depth: usize,
}

impl RelationshipExecutor {
    pub fn new(
        source: Box<dyn PlanExecutor>,
        relationship_manager: Arc<dyn RelationshipManager>,
        plan: &RelationshipPlan,
    ) -> Self {
        Self {
            source,
            relationship_manager,
            direction: plan.direction,
            relationship_type: plan.relationship_type.clone(),
            predicates: plan.predicates.clone(),
            max_depth: plan.max_depth,
        }
    }

    fn get_related_entities(&self, entity_id: Uuid) -> Result<Vec<Uuid>, QueryError> {
        let direction = match self.direction {
            TraversalDirection::ToParent => RelationshipDirection::Incoming,
            TraversalDirection::ToChild => RelationshipDirection::Outgoing,
            TraversalDirection::Both => RelationshipDirection::Both,
        };

        let filter = RelationshipFilter::new()
            .with_source(entity_id);

        let filter = if let Some(ref rel_type) = self.relationship_type {
            filter.with_type(rel_type)
        } else {
            filter
        };

        let edges = self.relationship_manager
            .get_relationships(entity_id, direction, filter)
            .map_err(|e| QueryError::Internal(format!("Relationship query failed: {}", e)))?;

        Ok(edges.iter()
            .map(|e| match self.direction {
                TraversalDirection::ToParent => e.source,
                TraversalDirection::ToChild => e.target,
                TraversalDirection::Both => {
                    if e.source == entity_id { e.target } else { e.source }
                }
            })
            .collect())
    }

    fn traverse_recursive(&self, start: Uuid, depth: usize) -> Result<Vec<Uuid>, QueryError> {
        if depth == 0 {
            return Ok(vec![]);
        }

        let mut visited = HashSet::new();
        let mut current_level = vec![start];
        let mut all_results = Vec::new();

        for _ in 0..depth {
            let mut next_level = Vec::new();

            for entity_id in current_level {
                if visited.contains(&entity_id) {
                    continue;
                }
                visited.insert(entity_id);

                let related = self.get_related_entities(entity_id)?;
                for related_id in related {
                    if !visited.contains(&related_id) {
                        next_level.push(related_id);
                        all_results.push(related_id);
                    }
                }
            }

            if next_level.is_empty() {
                break;
            }
            current_level = next_level;
        }

        Ok(all_results)
    }
}

impl PlanExecutor for RelationshipExecutor {
    fn execute_batched(
        &self,
        batch_size: usize,
    ) -> Result<Box<dyn BatchIterator>, QueryError> {
        let source_iter = self.source.execute_batched(batch_size)?;

        Ok(Box::new(RelationshipBatchIterator {
            source_iter,
            executor: self,
            pending_results: vec![],
        }))
    }

    fn schema(&self) -> &ExecutorSchema {
        self.source.schema()
    }
}

struct RelationshipBatchIterator<'a> {
    source_iter: Box<dyn BatchIterator>,
    executor: &'a RelationshipExecutor,
    pending_results: Vec<Uuid>,
}

impl<'a> BatchIterator for RelationshipBatchIterator<'a> {
    fn next_batch(&mut self) -> Result<Option<Vec<EntityResult>>, QueryError> {
        while self.pending_results.is_empty() {
            let source_batch = match self.source_iter.next_batch()? {
                Some(b) => b,
                None => return Ok(None),
            };

            for entity in source_batch {
                let related = if self.executor.max_depth > 1 {
                    self.executor.traverse_recursive(entity.entity_id, self.executor.max_depth)?
                } else {
                    self.executor.get_related_entities(entity.entity_id)?
                };
                self.pending_results.extend(related);
            }
        }

        let batch: Vec<Uuid> = self.pending_results.drain(..).collect();

        let results: Vec<EntityResult> = batch
            .into_iter()
            .map(|id| EntityResult {
                entity_id: id,
                components: Default::default(),
                metadata: Default::default(),
            })
            .collect();

        Ok(Some(results))
    }
}
```

### Query Planner Integration
```rust
use crate::plan::{PlanTranslator, TranslateError};
use crate::ast::{RelationshipClause, FromClause};

impl PlanTranslator {
    /// Translate relationship clause to plan node
    fn translate_relationship(
        &mut self,
        clause: &RelationshipClause,
    ) -> Result<PlanSet, TranslateError> {
        let source_plan = self.translate_from(&clause.source)?;

        let direction = match clause.direction {
            ast::RelDirection::Parent => TraversalDirection::ToParent,
            ast::RelDirection::Child => TraversalDirection::ToChild,
            ast::RelDirection::Any => TraversalDirection::Both,
        };

        let target_plan = if let Some(ref target) = clause.target {
            Some(self.translate_from(target)?)
        } else {
            None
        };

        let rel_plan = RelationshipPlan {
            source: Box::new(source_plan),
            direction,
            relationship_type: clause.relationship_type.clone(),
            predicates: vec![],
            max_depth: clause.depth.unwrap_or(1),
        };

        let rel_set = PlanSet::HasRelationship {
            direction: match direction {
                TraversalDirection::ToParent => RelationshipDirection::Parent,
                TraversalDirection::ToChild => RelationshipDirection::Child,
                TraversalDirection::Both => RelationshipDirection::Any,
            },
            relationship_type: rel_plan.relationship_type,
            child_set: target_plan.map(Box::new).unwrap_or_else(|| Box::new(PlanSet::Base)),
        };

        Ok(rel_set)
    }
}
```

### Query Syntax Examples
```sql
-- Find all parents of entities with Position
SELECT * FROM PARENT_OF(Position)

-- Find children with specific relationship type
SELECT * FROM CHILD_OF(Player) WITH TYPE 'OWNS'

-- Find ancestors up to 3 levels
SELECT * FROM PARENT_OF(Item) DEPTH 3

-- Combined with component filter
SELECT * FROM Position, Velocity
WHERE entity_id IN (SELECT * FROM CHILD_OF(World) WITH TYPE 'CONTAINS')

-- Relationship predicates
SELECT * FROM CHILD_OF(Player)
WHERE relationship.quantity > 10
```

### Executor Builder Extension
```rust
impl ExecutorBuilder {
    fn build_relationship(
        &self,
        plan: &PlanSet,
    ) -> Result<Box<dyn PlanExecutor>, QueryError> {
        if let PlanSet::HasRelationship { direction, relationship_type, child_set } = plan {
            let source_executor = self.build(child_set)?;

            let rel_plan = RelationshipPlan {
                source: child_set.clone(),
                direction: match direction {
                    RelationshipDirection::Parent => TraversalDirection::ToParent,
                    RelationshipDirection::Child => TraversalDirection::ToChild,
                    RelationshipDirection::Any => TraversalDirection::Both,
                },
                relationship_type: relationship_type.clone(),
                predicates: vec![],
                max_depth: 1,
            };

            Ok(Box::new(RelationshipExecutor::new(
                source_executor,
                self.relationship_manager.clone(),
                &rel_plan,
            )))
        } else {
            Err(QueryError::InvalidPlan("Not a relationship plan".into()))
        }
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/plan/relationship.rs` | Create | Relationship plan nodes |
| `ecsdb-query/src/executor/relationship.rs` | Create | Relationship executor |
| `ecsdb-query/src/plan/translate.rs` | Modify | Add relationship translation |
| `ecsdb-query/src/executor/builder.rs` | Modify | Add relationship executor building |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn setup_relationship_graph() -> (Storage, RelationshipManager) {
        let storage = create_test_storage();
        let rel_manager = create_test_rel_manager();

        let world = create_entity(&storage, "World", json!({"name": "test"}));
        let player = create_entity(&storage, "Player", json!({"name": "player1"}));
        let item1 = create_entity(&storage, "Item", json!({"name": "sword"}));
        let item2 = create_entity(&storage, "Item", json!({"name": "shield"}));

        rel_manager.link(world, player, "CONTAINS", 0).unwrap();
        rel_manager.link(player, item1, "OWNS", 0).unwrap();
        rel_manager.link(player, item2, "OWNS", 0).unwrap();

        (storage, rel_manager)
    }

    #[test]
    fn test_find_children() {
        let (storage, rel_manager) = setup_relationship_graph();
        let executor = create_executor(storage, rel_manager);

        let plan = parse_and_plan("SELECT * FROM CHILD_OF(Player)").unwrap();
        let result = executor.execute(&plan, &QueryOptions::default()).unwrap();

        assert_eq!(result.entities.len(), 2);
    }

    #[test]
    fn test_find_with_type() {
        let (storage, rel_manager) = setup_relationship_graph();
        let executor = create_executor(storage, rel_manager);

        let plan = parse_and_plan("SELECT * FROM CHILD_OF(Player) WITH TYPE 'OWNS'").unwrap();
        let result = executor.execute(&plan, &QueryOptions::default()).unwrap();

        assert_eq!(result.entities.len(), 2);
    }

    #[test]
    fn test_recursive_traversal() {
        let (storage, rel_manager) = setup_relationship_graph();
        let executor = create_executor(storage, rel_manager);

        let plan = parse_and_plan("SELECT * FROM CHILD_OF(World) DEPTH 2").unwrap();
        let result = executor.execute(&plan, &QueryOptions::default()).unwrap();

        assert_eq!(result.entities.len(), 3);
    }
}
```

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] PARENT_OF queries working
- [ ] CHILD_OF queries working
- [ ] Relationship type filtering working
- [ ] Recursive traversal working
- [ ] Combined with component filters working
- [ ] Documentation added for public types
