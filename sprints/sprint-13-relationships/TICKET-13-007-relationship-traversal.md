# TICKET-13-007: Relationship Traversal

## Metadata
- **Sprint:** 13
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-13-002, TICKET-13-003, TICKET-13-006
- **Blocks:** TICKET-13-008

## Description
Implement traversal algorithms for navigating relationship graphs, including depth-first, breadth-first, and pattern-based traversals. These algorithms form the foundation for graph queries like "find all descendants" or "find shortest path between entities". The implementation must be memory-efficient for large graphs and support early termination.

## Acceptance Criteria
- [ ] Breadth-first traversal (BFS) implementation
- [ ] Depth-first traversal (DFS) implementation
- [ ] Configurable traversal depth limits
- [ ] Relationship type filtering during traversal
- [ ] Cycle detection to prevent infinite loops
- [ ] Visitor pattern for custom traversal logic
- [ ] Path tracking for shortest path queries
- [ ] Memory-efficient iterative implementations

## Technical Details

### Data Structures
```rust
use std::collections::{HashSet, VecDeque, HashMap};
use uuid::Uuid;

use crate::edge::{Edge, EdgeId, RelationshipDirection, RelationshipManager};

/// Configuration for traversal operations
#[derive(Debug, Clone)]
pub struct TraversalConfig {
    /// Maximum depth to traverse (None = unlimited)
    pub max_depth: Option<usize>,
    /// Relationship types to follow (None = all types)
    pub relationship_types: Option<Vec<String>>,
    /// Direction to traverse
    pub direction: RelationshipDirection,
    /// Whether to include the starting entity in results
    pub include_start: bool,
    /// Maximum number of entities to visit
    pub max_visits: Option<usize>,
    /// Whether to track the path taken to each entity
    pub track_paths: bool,
}

impl Default for TraversalConfig {
    fn default() -> Self {
        Self {
            max_depth: None,
            relationship_types: None,
            direction: RelationshipDirection::Outgoing,
            include_start: false,
            max_visits: None,
            track_paths: false,
        }
    }
}

impl TraversalConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_max_depth(mut self, depth: usize) -> Self {
        self.max_depth = Some(depth);
        self
    }

    pub fn with_direction(mut self, direction: RelationshipDirection) -> Self {
        self.direction = direction;
        self
    }

    pub fn with_relationship_types(mut self, types: Vec<String>) -> Self {
        self.relationship_types = Some(types);
        self
    }

    pub fn include_start(mut self) -> Self {
        self.include_start = true;
        self
    }

    pub fn track_paths(mut self) -> Self {
        self.track_paths = true;
        self
    }
}

/// A visited entity during traversal
#[derive(Debug, Clone)]
pub struct TraversalNode {
    pub entity: Uuid,
    pub depth: usize,
    pub edge: Option<Edge>,
    pub path: Option<Vec<Uuid>>,
}

/// Result of a traversal operation
#[derive(Debug)]
pub struct TraversalResult {
    /// Entities visited in order
    pub visited: Vec<TraversalNode>,
    /// Total number of entities visited
    pub visit_count: usize,
    /// Whether traversal was terminated early
    pub terminated_early: bool,
    /// Cycles detected (if any)
    pub cycles_detected: Vec<(Uuid, Uuid)>,
}

impl TraversalResult {
    pub fn new() -> Self {
        Self {
            visited: Vec::new(),
            visit_count: 0,
            terminated_early: false,
            cycles_detected: Vec::new(),
        }
    }

    /// Get just the entity IDs
    pub fn entities(&self) -> Vec<Uuid> {
        self.visited.iter().map(|n| n.entity).collect()
    }

    /// Get path to a specific entity (if path tracking was enabled)
    pub fn path_to(&self, entity: Uuid) -> Option<&Vec<Uuid>> {
        self.visited
            .iter()
            .find(|n| n.entity == entity)
            .and_then(|n| n.path.as_ref())
    }
}

impl Default for TraversalResult {
    fn default() -> Self {
        Self::new()
    }
}

/// Visitor trait for custom traversal logic
pub trait TraversalVisitor {
    /// Called when an entity is visited; return false to stop traversing from this entity
    fn visit(&mut self, node: &TraversalNode) -> bool;

    /// Called when traversal is complete
    fn finish(&mut self, result: &TraversalResult) {}
}

/// Default visitor that collects all visited nodes
pub struct CollectingVisitor {
    pub nodes: Vec<TraversalNode>,
}

impl CollectingVisitor {
    pub fn new() -> Self {
        Self { nodes: Vec::new() }
    }
}

impl Default for CollectingVisitor {
    fn default() -> Self {
        Self::new()
    }
}

impl TraversalVisitor for CollectingVisitor {
    fn visit(&mut self, node: &TraversalNode) -> bool {
        self.nodes.push(node.clone());
        true
    }
}

/// Graph traversal algorithms
pub struct GraphTraversal<'a, M: RelationshipManager> {
    manager: &'a M,
}

impl<'a, M: RelationshipManager> GraphTraversal<'a, M> {
    pub fn new(manager: &'a M) -> Self {
        Self { manager }
    }

    /// Perform breadth-first traversal from a starting entity
    pub fn bfs(&self, start: Uuid, config: TraversalConfig) -> TraversalResult {
        let mut result = TraversalResult::new();
        let mut visited: HashSet<Uuid> = HashSet::new();
        let mut queue: VecDeque<(Uuid, usize, Option<Vec<Uuid>>)> = VecDeque::new();

        // Initialize with starting entity
        let initial_path = if config.track_paths {
            Some(vec![start])
        } else {
            None
        };
        queue.push_back((start, 0, initial_path));
        visited.insert(start);

        if config.include_start {
            result.visited.push(TraversalNode {
                entity: start,
                depth: 0,
                edge: None,
                path: if config.track_paths { Some(vec![start]) } else { None },
            });
        }

        while let Some((current, depth, path)) = queue.pop_front() {
            // Check depth limit
            if let Some(max_depth) = config.max_depth {
                if depth >= max_depth {
                    continue;
                }
            }

            // Check visit limit
            if let Some(max_visits) = config.max_visits {
                if result.visit_count >= max_visits {
                    result.terminated_early = true;
                    break;
                }
            }

            // Get neighbors based on direction
            let neighbors = self.get_neighbors_with_edges(current, &config);

            for (neighbor, edge) in neighbors {
                if visited.contains(&neighbor) {
                    result.cycles_detected.push((current, neighbor));
                    continue;
                }

                visited.insert(neighbor);
                result.visit_count += 1;

                let new_path = if config.track_paths {
                    let mut p = path.clone().unwrap_or_default();
                    p.push(neighbor);
                    Some(p)
                } else {
                    None
                };

                let node = TraversalNode {
                    entity: neighbor,
                    depth: depth + 1,
                    edge: Some(edge),
                    path: new_path.clone(),
                };

                result.visited.push(node);
                queue.push_back((neighbor, depth + 1, new_path));
            }
        }

        result
    }

    /// Perform depth-first traversal from a starting entity
    pub fn dfs(&self, start: Uuid, config: TraversalConfig) -> TraversalResult {
        let mut result = TraversalResult::new();
        let mut visited: HashSet<Uuid> = HashSet::new();
        let mut stack: Vec<(Uuid, usize, Option<Vec<Uuid>>)> = Vec::new();

        // Initialize with starting entity
        let initial_path = if config.track_paths {
            Some(vec![start])
        } else {
            None
        };
        stack.push((start, 0, initial_path));

        if config.include_start {
            result.visited.push(TraversalNode {
                entity: start,
                depth: 0,
                edge: None,
                path: if config.track_paths { Some(vec![start]) } else { None },
            });
            visited.insert(start);
        }

        while let Some((current, depth, path)) = stack.pop() {
            if !config.include_start || current != start {
                if visited.contains(&current) {
                    continue;
                }
                visited.insert(current);
            }

            // Check depth limit
            if let Some(max_depth) = config.max_depth {
                if depth >= max_depth {
                    continue;
                }
            }

            // Check visit limit
            if let Some(max_visits) = config.max_visits {
                if result.visit_count >= max_visits {
                    result.terminated_early = true;
                    break;
                }
            }

            // Get neighbors based on direction
            let neighbors = self.get_neighbors_with_edges(current, &config);

            for (neighbor, edge) in neighbors {
                if visited.contains(&neighbor) {
                    result.cycles_detected.push((current, neighbor));
                    continue;
                }

                result.visit_count += 1;

                let new_path = if config.track_paths {
                    let mut p = path.clone().unwrap_or_default();
                    p.push(neighbor);
                    Some(p)
                } else {
                    None
                };

                let node = TraversalNode {
                    entity: neighbor,
                    depth: depth + 1,
                    edge: Some(edge),
                    path: new_path.clone(),
                };

                result.visited.push(node);
                stack.push((neighbor, depth + 1, new_path));
            }
        }

        result
    }

    /// Perform traversal with a custom visitor
    pub fn traverse_with_visitor<V: TraversalVisitor>(
        &self,
        start: Uuid,
        config: TraversalConfig,
        visitor: &mut V,
    ) -> TraversalResult {
        let mut result = TraversalResult::new();
        let mut visited: HashSet<Uuid> = HashSet::new();
        let mut queue: VecDeque<(Uuid, usize, Option<Vec<Uuid>>)> = VecDeque::new();

        let initial_path = if config.track_paths {
            Some(vec![start])
        } else {
            None
        };
        queue.push_back((start, 0, initial_path));
        visited.insert(start);

        if config.include_start {
            let node = TraversalNode {
                entity: start,
                depth: 0,
                edge: None,
                path: if config.track_paths { Some(vec![start]) } else { None },
            };
            if !visitor.visit(&node) {
                visitor.finish(&result);
                return result;
            }
            result.visited.push(node);
        }

        while let Some((current, depth, path)) = queue.pop_front() {
            if let Some(max_depth) = config.max_depth {
                if depth >= max_depth {
                    continue;
                }
            }

            let neighbors = self.get_neighbors_with_edges(current, &config);

            for (neighbor, edge) in neighbors {
                if visited.contains(&neighbor) {
                    continue;
                }

                visited.insert(neighbor);
                result.visit_count += 1;

                let new_path = if config.track_paths {
                    let mut p = path.clone().unwrap_or_default();
                    p.push(neighbor);
                    Some(p)
                } else {
                    None
                };

                let node = TraversalNode {
                    entity: neighbor,
                    depth: depth + 1,
                    edge: Some(edge),
                    path: new_path.clone(),
                };

                if !visitor.visit(&node) {
                    continue;
                }

                result.visited.push(node);
                queue.push_back((neighbor, depth + 1, new_path));
            }
        }

        visitor.finish(&result);
        result
    }

    /// Find all descendants (transitive closure of outgoing relationships)
    pub fn find_descendants(&self, entity: Uuid, max_depth: Option<usize>) -> Vec<Uuid> {
        let config = TraversalConfig::new()
            .with_direction(RelationshipDirection::Outgoing)
            .with_max_depth(max_depth.unwrap_or(usize::MAX));
        self.bfs(entity, config).entities()
    }

    /// Find all ancestors (transitive closure of incoming relationships)
    pub fn find_ancestors(&self, entity: Uuid, max_depth: Option<usize>) -> Vec<Uuid> {
        let config = TraversalConfig::new()
            .with_direction(RelationshipDirection::Incoming)
            .with_max_depth(max_depth.unwrap_or(usize::MAX));
        self.bfs(entity, config).entities()
    }

    /// Find shortest path between two entities
    pub fn find_shortest_path(&self, from: Uuid, to: Uuid) -> Option<Vec<Uuid>> {
        let config = TraversalConfig::new()
            .with_direction(RelationshipDirection::Both)
            .track_paths();

        let result = self.bfs(from, config);
        result.path_to(to).cloned()
    }

    fn get_neighbors_with_edges(
        &self,
        entity: Uuid,
        config: &TraversalConfig,
    ) -> Vec<(Uuid, Edge)> {
        let mut neighbors = Vec::new();
        let filter = crate::edge::RelationshipFilter::new();

        match config.direction {
            RelationshipDirection::Outgoing => {
                if let Ok(edges) = self.manager.get_relationships(
                    entity,
                    RelationshipDirection::Outgoing,
                    filter,
                ) {
                    for edge in edges {
                        if self.matches_type_filter(&edge, config) {
                            neighbors.push((edge.target, edge));
                        }
                    }
                }
            }
            RelationshipDirection::Incoming => {
                if let Ok(edges) = self.manager.get_relationships(
                    entity,
                    RelationshipDirection::Incoming,
                    filter,
                ) {
                    for edge in edges {
                        if self.matches_type_filter(&edge, config) {
                            neighbors.push((edge.source, edge));
                        }
                    }
                }
            }
            RelationshipDirection::Both => {
                if let Ok(edges) = self.manager.get_relationships(
                    entity,
                    RelationshipDirection::Outgoing,
                    filter.clone(),
                ) {
                    for edge in edges {
                        if self.matches_type_filter(&edge, config) {
                            neighbors.push((edge.target, edge));
                        }
                    }
                }
                if let Ok(edges) = self.manager.get_relationships(
                    entity,
                    RelationshipDirection::Incoming,
                    filter,
                ) {
                    for edge in edges {
                        if self.matches_type_filter(&edge, config) {
                            neighbors.push((edge.source, edge));
                        }
                    }
                }
            }
        }

        neighbors
    }

    fn matches_type_filter(&self, edge: &Edge, config: &TraversalConfig) -> bool {
        match &config.relationship_types {
            Some(types) => types.contains(&edge.relationship_type.name),
            None => true,
        }
    }
}
```

### Implementation Notes
- BFS is preferred for shortest path queries due to level-order exploration
- DFS uses less memory for deep graphs but may not find shortest paths
- Cycle detection prevents infinite loops in cyclic graphs
- Path tracking adds memory overhead but enables path reconstruction
- Visitor pattern allows custom processing without algorithm modification
- Consider parallel traversal for large graphs
- Early termination via max_visits prevents runaway queries

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/edge/traversal.rs` | Create | GraphTraversal implementation |
| `ecsdb-core/src/edge/mod.rs` | Modify | Add traversal module |

## Testing Requirements
- [ ] Unit tests for BFS with depth limits
- [ ] Unit tests for DFS with depth limits
- [ ] Unit tests for cycle detection
- [ ] Unit tests for path tracking
- [ ] Unit tests for relationship type filtering
- [ ] Unit tests for shortest path finding
- [ ] Unit tests for ancestor/descendant finding
- [ ] Unit tests for visitor pattern
- [ ] Performance tests for large graphs
- [ ] Memory usage tests

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
