//! Graph traversal algorithms for relationship navigation.
//!
//! This module provides BFS and DFS traversal implementations for navigating
//! relationship graphs. Traversals support depth limits, relationship type
//! filtering, cycle detection, and path tracking.
//!
//! # Example
//!
//! ```ignore
//! use ecsdb_core::edge::{GraphTraversal, TraversalConfig, RelationshipDirection};
//! use uuid::Uuid;
//!
//! // Assuming `manager` implements RelationshipManager
//! let traversal = GraphTraversal::new(&manager);
//!
//! // Find all descendants up to depth 3
//! let config = TraversalConfig::new()
//!     .with_max_depth(3)
//!     .with_direction(RelationshipDirection::Outgoing);
//!
//! let result = traversal.bfs(start_entity, config);
//! for node in result.visited {
//!     println!("Visited {} at depth {}", node.entity, node.depth);
//! }
//! ```

use std::collections::{HashSet, VecDeque};

use uuid::Uuid;

use super::{Edge, RelationshipDirection, RelationshipFilter, RelationshipManager};

/// Stack entry for DFS: (entity, depth, path, edge)
type DfsStackEntry = (Uuid, usize, Option<Vec<Uuid>>, Option<Edge>);

/// Configuration for traversal operations.
///
/// Use the builder pattern to configure traversal behavior.
#[derive(Debug, Clone)]
pub struct TraversalConfig {
    /// Maximum depth to traverse (None = unlimited).
    pub max_depth: Option<usize>,
    /// Relationship types to follow (None = all types).
    pub relationship_types: Option<Vec<String>>,
    /// Direction to traverse.
    pub direction: RelationshipDirection,
    /// Whether to include the starting entity in results.
    pub include_start: bool,
    /// Maximum number of entities to visit.
    pub max_visits: Option<usize>,
    /// Whether to track the path taken to each entity.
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
    /// Create a new traversal configuration with defaults.
    pub fn new() -> Self {
        Self::default()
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

    /// Set relationship types to follow.
    pub fn with_relationship_types(mut self, types: Vec<String>) -> Self {
        self.relationship_types = Some(types);
        self
    }

    /// Add a single relationship type to follow.
    pub fn with_relationship_type(mut self, rel_type: impl Into<String>) -> Self {
        let types = self.relationship_types.get_or_insert_with(Vec::new);
        types.push(rel_type.into());
        self
    }

    /// Include the starting entity in results.
    pub fn include_start(mut self) -> Self {
        self.include_start = true;
        self
    }

    /// Set maximum number of entities to visit.
    pub fn with_max_visits(mut self, max: usize) -> Self {
        self.max_visits = Some(max);
        self
    }

    /// Enable path tracking.
    pub fn track_paths(mut self) -> Self {
        self.track_paths = true;
        self
    }

    /// Check if a depth is within limits.
    fn is_within_depth(&self, depth: usize) -> bool {
        match self.max_depth {
            Some(max) => depth < max,
            None => true,
        }
    }

    /// Check if visit count is within limits.
    fn is_within_visits(&self, count: usize) -> bool {
        match self.max_visits {
            Some(max) => count < max,
            None => true,
        }
    }
}

/// A visited entity during traversal.
#[derive(Debug, Clone)]
pub struct TraversalNode {
    /// The entity that was visited.
    pub entity: Uuid,
    /// Depth from the starting entity.
    pub depth: usize,
    /// The edge used to reach this entity (None for start).
    pub edge: Option<Edge>,
    /// Path from start to this entity (if tracking enabled).
    pub path: Option<Vec<Uuid>>,
}

impl TraversalNode {
    /// Create a new traversal node.
    pub fn new(entity: Uuid, depth: usize) -> Self {
        Self {
            entity,
            depth,
            edge: None,
            path: None,
        }
    }

    /// Create a node with an edge.
    pub fn with_edge(mut self, edge: Edge) -> Self {
        self.edge = Some(edge);
        self
    }

    /// Create a node with a path.
    pub fn with_path(mut self, path: Vec<Uuid>) -> Self {
        self.path = Some(path);
        self
    }
}

/// Result of a traversal operation.
#[derive(Debug, Default)]
pub struct TraversalResult {
    /// Entities visited in order.
    pub visited: Vec<TraversalNode>,
    /// Total number of entities visited.
    pub visit_count: usize,
    /// Whether traversal was terminated early.
    pub terminated_early: bool,
    /// Cycles detected: (from, to) pairs.
    pub cycles_detected: Vec<(Uuid, Uuid)>,
}

impl TraversalResult {
    /// Create a new empty result.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get just the entity IDs in visit order.
    pub fn entities(&self) -> Vec<Uuid> {
        self.visited.iter().map(|n| n.entity).collect()
    }

    /// Get path to a specific entity (if path tracking was enabled).
    pub fn path_to(&self, entity: Uuid) -> Option<&Vec<Uuid>> {
        self.visited
            .iter()
            .find(|n| n.entity == entity)
            .and_then(|n| n.path.as_ref())
    }

    /// Check if an entity was visited.
    pub fn contains(&self, entity: Uuid) -> bool {
        self.visited.iter().any(|n| n.entity == entity)
    }

    /// Get the node for a specific entity.
    pub fn get(&self, entity: Uuid) -> Option<&TraversalNode> {
        self.visited.iter().find(|n| n.entity == entity)
    }

    /// Get the depth at which an entity was visited.
    pub fn depth_of(&self, entity: Uuid) -> Option<usize> {
        self.get(entity).map(|n| n.depth)
    }

    /// Check if any cycles were detected.
    pub fn has_cycles(&self) -> bool {
        !self.cycles_detected.is_empty()
    }

    /// Get the maximum depth reached.
    pub fn max_depth(&self) -> usize {
        self.visited.iter().map(|n| n.depth).max().unwrap_or(0)
    }

    /// Check if the traversal is empty.
    pub fn is_empty(&self) -> bool {
        self.visited.is_empty()
    }

    /// Get the number of visited entities.
    pub fn len(&self) -> usize {
        self.visited.len()
    }
}

/// Visitor trait for custom traversal logic.
///
/// Implement this trait to perform custom processing during traversal.
pub trait TraversalVisitor {
    /// Called when an entity is visited.
    ///
    /// Return `true` to continue traversing from this entity,
    /// or `false` to skip its neighbors.
    fn visit(&mut self, node: &TraversalNode) -> bool;

    /// Called when traversal is complete.
    fn finish(&mut self, _result: &TraversalResult) {}
}

/// Default visitor that collects all visited nodes.
#[derive(Debug, Default)]
pub struct CollectingVisitor {
    /// Collected nodes.
    pub nodes: Vec<TraversalNode>,
}

impl CollectingVisitor {
    /// Create a new collecting visitor.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get the collected entities.
    pub fn entities(&self) -> Vec<Uuid> {
        self.nodes.iter().map(|n| n.entity).collect()
    }
}

impl TraversalVisitor for CollectingVisitor {
    fn visit(&mut self, node: &TraversalNode) -> bool {
        self.nodes.push(node.clone());
        true
    }
}

/// Visitor that stops when a target entity is found.
#[derive(Debug)]
pub struct FindEntityVisitor {
    target: Uuid,
    found: bool,
}

impl FindEntityVisitor {
    /// Create a visitor that searches for a specific entity.
    pub fn new(target: Uuid) -> Self {
        Self {
            target,
            found: false,
        }
    }

    /// Check if the target was found.
    pub fn found(&self) -> bool {
        self.found
    }
}

impl TraversalVisitor for FindEntityVisitor {
    fn visit(&mut self, node: &TraversalNode) -> bool {
        if node.entity == self.target {
            self.found = true;
            false // Stop traversal
        } else {
            true
        }
    }
}

/// Visitor that collects entities matching a predicate.
pub struct FilteringVisitor<F>
where
    F: FnMut(&TraversalNode) -> bool,
{
    predicate: F,
    matches: Vec<TraversalNode>,
}

impl<F> FilteringVisitor<F>
where
    F: FnMut(&TraversalNode) -> bool,
{
    /// Create a visitor with a filter predicate.
    pub fn new(predicate: F) -> Self {
        Self {
            predicate,
            matches: Vec::new(),
        }
    }

    /// Get matching nodes.
    pub fn matches(&self) -> &[TraversalNode] {
        &self.matches
    }

    /// Get matching entities.
    pub fn entities(&self) -> Vec<Uuid> {
        self.matches.iter().map(|n| n.entity).collect()
    }
}

impl<F> TraversalVisitor for FilteringVisitor<F>
where
    F: FnMut(&TraversalNode) -> bool,
{
    fn visit(&mut self, node: &TraversalNode) -> bool {
        if (self.predicate)(node) {
            self.matches.push(node.clone());
        }
        true // Continue traversal
    }
}

/// Graph traversal algorithms.
///
/// Provides BFS and DFS implementations for navigating relationship graphs.
pub struct GraphTraversal<'a, M: RelationshipManager> {
    manager: &'a M,
}

impl<'a, M: RelationshipManager> GraphTraversal<'a, M> {
    /// Create a new graph traversal with the given relationship manager.
    pub fn new(manager: &'a M) -> Self {
        Self { manager }
    }

    /// Perform breadth-first traversal from a starting entity.
    ///
    /// BFS explores neighbors level by level, making it ideal for:
    /// - Finding shortest paths
    /// - Level-order exploration
    /// - Finding all entities within a certain depth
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
        queue.push_back((start, 0, initial_path.clone()));
        visited.insert(start);

        if config.include_start {
            result.visited.push(TraversalNode {
                entity: start,
                depth: 0,
                edge: None,
                path: initial_path,
            });
        }

        while let Some((current, depth, path)) = queue.pop_front() {
            // Check depth limit
            if !config.is_within_depth(depth) {
                continue;
            }

            // Get neighbors based on direction
            let neighbors = self.get_neighbors_with_edges(current, &config);

            for (neighbor, edge) in neighbors {
                if visited.contains(&neighbor) {
                    result.cycles_detected.push((current, neighbor));
                    continue;
                }

                // Check visit limit before adding this neighbor
                if !config.is_within_visits(result.visit_count) {
                    result.terminated_early = true;
                    break;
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

            if result.terminated_early {
                break;
            }
        }

        result
    }

    /// Perform depth-first traversal from a starting entity.
    ///
    /// DFS explores as deep as possible before backtracking, making it ideal for:
    /// - Finding any path (not necessarily shortest)
    /// - Topological sorting
    /// - Detecting cycles
    /// - Memory-efficient deep graph exploration
    pub fn dfs(&self, start: Uuid, config: TraversalConfig) -> TraversalResult {
        let mut result = TraversalResult::new();
        let mut visited: HashSet<Uuid> = HashSet::new();
        let mut stack: Vec<DfsStackEntry> = Vec::new();

        // Initialize with starting entity
        let initial_path = if config.track_paths {
            Some(vec![start])
        } else {
            None
        };

        visited.insert(start);

        if config.include_start {
            result.visited.push(TraversalNode {
                entity: start,
                depth: 0,
                edge: None,
                path: initial_path.clone(),
            });
        }

        // Push start's neighbors onto stack
        if config.is_within_depth(0) {
            let neighbors = self.get_neighbors_with_edges(start, &config);
            for (neighbor, edge) in neighbors.into_iter().rev() {
                let new_path = if config.track_paths {
                    let mut p = initial_path.clone().unwrap_or_default();
                    p.push(neighbor);
                    Some(p)
                } else {
                    None
                };
                stack.push((neighbor, 1, new_path, Some(edge)));
            }
        }

        while let Some((current, depth, path, edge)) = stack.pop() {
            if visited.contains(&current) {
                continue;
            }

            // Check visit limit
            if !config.is_within_visits(result.visit_count) {
                result.terminated_early = true;
                break;
            }

            visited.insert(current);
            result.visit_count += 1;

            let node = TraversalNode {
                entity: current,
                depth,
                edge,
                path: path.clone(),
            };
            result.visited.push(node);

            // Check depth limit before adding neighbors
            if !config.is_within_depth(depth) {
                continue;
            }

            // Get neighbors and push onto stack (reversed for correct order)
            let neighbors = self.get_neighbors_with_edges(current, &config);
            for (neighbor, edge) in neighbors.into_iter().rev() {
                if visited.contains(&neighbor) {
                    result.cycles_detected.push((current, neighbor));
                    continue;
                }

                let new_path = if config.track_paths {
                    let mut p = path.clone().unwrap_or_default();
                    p.push(neighbor);
                    Some(p)
                } else {
                    None
                };
                stack.push((neighbor, depth + 1, new_path, Some(edge)));
            }
        }

        result
    }

    /// Perform traversal with a custom visitor.
    ///
    /// Uses BFS by default. The visitor can control whether to continue
    /// exploring from each visited node.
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
        queue.push_back((start, 0, initial_path.clone()));
        visited.insert(start);

        if config.include_start {
            let node = TraversalNode {
                entity: start,
                depth: 0,
                edge: None,
                path: initial_path,
            };
            let should_continue = visitor.visit(&node);
            result.visited.push(node);
            if !should_continue {
                visitor.finish(&result);
                return result;
            }
        }

        while let Some((current, depth, path)) = queue.pop_front() {
            if !config.is_within_depth(depth) {
                continue;
            }

            let neighbors = self.get_neighbors_with_edges(current, &config);

            for (neighbor, edge) in neighbors {
                if visited.contains(&neighbor) {
                    result.cycles_detected.push((current, neighbor));
                    continue;
                }

                // Check visit limit before adding this neighbor
                if !config.is_within_visits(result.visit_count) {
                    result.terminated_early = true;
                    break;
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

                let should_continue = visitor.visit(&node);
                result.visited.push(node);

                if should_continue {
                    queue.push_back((neighbor, depth + 1, new_path));
                }
            }

            if result.terminated_early {
                break;
            }
        }

        visitor.finish(&result);
        result
    }

    /// Find all descendants (transitive closure of outgoing relationships).
    pub fn find_descendants(&self, entity: Uuid, max_depth: Option<usize>) -> Vec<Uuid> {
        let mut config = TraversalConfig::new().with_direction(RelationshipDirection::Outgoing);
        if let Some(depth) = max_depth {
            config = config.with_max_depth(depth);
        }
        self.bfs(entity, config).entities()
    }

    /// Find all ancestors (transitive closure of incoming relationships).
    pub fn find_ancestors(&self, entity: Uuid, max_depth: Option<usize>) -> Vec<Uuid> {
        let mut config = TraversalConfig::new().with_direction(RelationshipDirection::Incoming);
        if let Some(depth) = max_depth {
            config = config.with_max_depth(depth);
        }
        self.bfs(entity, config).entities()
    }

    /// Find shortest path between two entities.
    ///
    /// Returns the path as a list of entity IDs from `from` to `to`,
    /// or None if no path exists.
    pub fn find_shortest_path(&self, from: Uuid, to: Uuid) -> Option<Vec<Uuid>> {
        if from == to {
            return Some(vec![from]);
        }

        let config = TraversalConfig::new()
            .with_direction(RelationshipDirection::Both)
            .track_paths();

        let result = self.bfs(from, config);
        result.path_to(to).cloned()
    }

    /// Find shortest path following only specific relationship types.
    pub fn find_shortest_path_by_type(
        &self,
        from: Uuid,
        to: Uuid,
        relationship_types: Vec<String>,
    ) -> Option<Vec<Uuid>> {
        if from == to {
            return Some(vec![from]);
        }

        let config = TraversalConfig::new()
            .with_direction(RelationshipDirection::Both)
            .with_relationship_types(relationship_types)
            .track_paths();

        let result = self.bfs(from, config);
        result.path_to(to).cloned()
    }

    /// Check if there is a path from one entity to another.
    pub fn has_path(&self, from: Uuid, to: Uuid) -> bool {
        if from == to {
            return true;
        }

        let mut visitor = FindEntityVisitor::new(to);
        let config = TraversalConfig::new().with_direction(RelationshipDirection::Both);
        self.traverse_with_visitor(from, config, &mut visitor);
        visitor.found()
    }

    /// Check if there is a directed path from one entity to another.
    pub fn has_directed_path(&self, from: Uuid, to: Uuid) -> bool {
        if from == to {
            return true;
        }

        let mut visitor = FindEntityVisitor::new(to);
        let config = TraversalConfig::new().with_direction(RelationshipDirection::Outgoing);
        self.traverse_with_visitor(from, config, &mut visitor);
        visitor.found()
    }

    /// Get all entities within a certain distance.
    pub fn within_distance(&self, entity: Uuid, distance: usize) -> Vec<Uuid> {
        let config = TraversalConfig::new()
            .with_max_depth(distance)
            .with_direction(RelationshipDirection::Both)
            .include_start();
        self.bfs(entity, config).entities()
    }

    /// Get neighbors with their edges based on configuration.
    fn get_neighbors_with_edges(&self, entity: Uuid, config: &TraversalConfig) -> Vec<(Uuid, Edge)> {
        let mut neighbors = Vec::new();
        let filter = RelationshipFilter::new();

        match config.direction {
            RelationshipDirection::Outgoing => {
                if let Ok(edges) =
                    self.manager
                        .get_relationships(entity, RelationshipDirection::Outgoing, filter)
                {
                    for edge in edges {
                        if self.matches_type_filter(&edge, config) {
                            neighbors.push((edge.target, edge));
                        }
                    }
                }
            }
            RelationshipDirection::Incoming => {
                if let Ok(edges) =
                    self.manager
                        .get_relationships(entity, RelationshipDirection::Incoming, filter)
                {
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
                if let Ok(edges) =
                    self.manager
                        .get_relationships(entity, RelationshipDirection::Incoming, filter)
                {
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

    /// Check if an edge matches the type filter.
    fn matches_type_filter(&self, edge: &Edge, config: &TraversalConfig) -> bool {
        match &config.relationship_types {
            Some(types) => types.contains(&edge.relationship_type.name),
            None => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edge::{
        CreateEdgeRequest, EdgeStore, RelationshipDirection, RelationshipFilter,
        RelationshipManager, RelationshipResult, RelationshipStats, RelationshipType,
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

        fn get_relationship(
            &self,
            edge_id: super::super::EdgeId,
        ) -> RelationshipResult<Edge> {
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
                None => self.store.get_outgoing_edges(source).iter().any(|e| e.target == target),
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
            edge_id: super::super::EdgeId,
            payload: Option<Vec<u8>>,
            txn_id: u64,
        ) -> RelationshipResult<Edge> {
            let request = super::super::UpdateEdgeRequest {
                edge_id,
                payload,
            };
            self.store.update_edge(request, txn_id)
        }

        fn delete_relationship(
            &self,
            edge_id: super::super::EdgeId,
            txn_id: u64,
        ) -> RelationshipResult<()> {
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

    // TraversalConfig tests
    #[test]
    fn test_config_default() {
        let config = TraversalConfig::default();
        assert!(config.max_depth.is_none());
        assert!(config.relationship_types.is_none());
        assert_eq!(config.direction, RelationshipDirection::Outgoing);
        assert!(!config.include_start);
        assert!(config.max_visits.is_none());
        assert!(!config.track_paths);
    }

    #[test]
    fn test_config_builder() {
        let config = TraversalConfig::new()
            .with_max_depth(5)
            .with_direction(RelationshipDirection::Both)
            .with_relationship_type("owns")
            .include_start()
            .with_max_visits(100)
            .track_paths();

        assert_eq!(config.max_depth, Some(5));
        assert_eq!(config.direction, RelationshipDirection::Both);
        assert_eq!(config.relationship_types, Some(vec!["owns".to_string()]));
        assert!(config.include_start);
        assert_eq!(config.max_visits, Some(100));
        assert!(config.track_paths);
    }

    #[test]
    fn test_config_within_limits() {
        let config = TraversalConfig::new().with_max_depth(3).with_max_visits(10);

        assert!(config.is_within_depth(0));
        assert!(config.is_within_depth(2));
        assert!(!config.is_within_depth(3));
        assert!(!config.is_within_depth(5));

        assert!(config.is_within_visits(0));
        assert!(config.is_within_visits(9));
        assert!(!config.is_within_visits(10));
    }

    // TraversalResult tests
    #[test]
    fn test_result_new() {
        let result = TraversalResult::new();
        assert!(result.visited.is_empty());
        assert_eq!(result.visit_count, 0);
        assert!(!result.terminated_early);
        assert!(result.cycles_detected.is_empty());
    }

    #[test]
    fn test_result_entities() {
        let mut result = TraversalResult::new();
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();

        result.visited.push(TraversalNode::new(e1, 0));
        result.visited.push(TraversalNode::new(e2, 1));

        let entities = result.entities();
        assert_eq!(entities.len(), 2);
        assert!(entities.contains(&e1));
        assert!(entities.contains(&e2));
    }

    #[test]
    fn test_result_path_to() {
        let mut result = TraversalResult::new();
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();

        result
            .visited
            .push(TraversalNode::new(e1, 0).with_path(vec![e1]));
        result
            .visited
            .push(TraversalNode::new(e2, 1).with_path(vec![e1, e2]));

        assert_eq!(result.path_to(e1), Some(&vec![e1]));
        assert_eq!(result.path_to(e2), Some(&vec![e1, e2]));
        assert!(result.path_to(Uuid::new_v4()).is_none());
    }

    #[test]
    fn test_result_contains() {
        let mut result = TraversalResult::new();
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();

        result.visited.push(TraversalNode::new(e1, 0));

        assert!(result.contains(e1));
        assert!(!result.contains(e2));
    }

    // CollectingVisitor tests
    #[test]
    fn test_collecting_visitor() {
        let mut visitor = CollectingVisitor::new();
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();

        assert!(visitor.visit(&TraversalNode::new(e1, 0)));
        assert!(visitor.visit(&TraversalNode::new(e2, 1)));

        assert_eq!(visitor.nodes.len(), 2);
        assert_eq!(visitor.entities(), vec![e1, e2]);
    }

    // FindEntityVisitor tests
    #[test]
    fn test_find_entity_visitor() {
        let target = Uuid::new_v4();
        let other = Uuid::new_v4();

        let mut visitor = FindEntityVisitor::new(target);
        assert!(!visitor.found());

        assert!(visitor.visit(&TraversalNode::new(other, 0)));
        assert!(!visitor.found());

        assert!(!visitor.visit(&TraversalNode::new(target, 1)));
        assert!(visitor.found());
    }

    // GraphTraversal tests
    #[test]
    fn test_bfs_simple_chain() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");

        let traversal = GraphTraversal::new(&manager);
        let config = TraversalConfig::new().with_direction(RelationshipDirection::Outgoing);
        let result = traversal.bfs(a, config);

        assert_eq!(result.visited.len(), 2);
        assert_eq!(result.visited[0].entity, b);
        assert_eq!(result.visited[0].depth, 1);
        assert_eq!(result.visited[1].entity, c);
        assert_eq!(result.visited[1].depth, 2);
    }

    #[test]
    fn test_bfs_with_depth_limit() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();
        let d = Uuid::new_v4();

        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");
        manager.add_edge(c, d, "next");

        let traversal = GraphTraversal::new(&manager);
        let config = TraversalConfig::new()
            .with_direction(RelationshipDirection::Outgoing)
            .with_max_depth(2);
        let result = traversal.bfs(a, config);

        // Should only visit b (depth 1) and c (depth 2), not d
        assert_eq!(result.visited.len(), 2);
        assert!(result.entities().contains(&b));
        assert!(result.entities().contains(&c));
        assert!(!result.entities().contains(&d));
    }

    #[test]
    fn test_bfs_include_start() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();

        manager.add_edge(a, b, "next");

        let traversal = GraphTraversal::new(&manager);
        let config = TraversalConfig::new()
            .with_direction(RelationshipDirection::Outgoing)
            .include_start();
        let result = traversal.bfs(a, config);

        assert_eq!(result.visited.len(), 2);
        assert_eq!(result.visited[0].entity, a);
        assert_eq!(result.visited[0].depth, 0);
    }

    #[test]
    fn test_bfs_path_tracking() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");

        let traversal = GraphTraversal::new(&manager);
        let config = TraversalConfig::new()
            .with_direction(RelationshipDirection::Outgoing)
            .track_paths();
        let result = traversal.bfs(a, config);

        let path_to_c = result.path_to(c).unwrap();
        assert_eq!(path_to_c, &vec![a, b, c]);
    }

    #[test]
    fn test_bfs_cycle_detection() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");
        manager.add_edge(c, a, "next"); // Cycle back to a

        let traversal = GraphTraversal::new(&manager);
        let config = TraversalConfig::new().with_direction(RelationshipDirection::Outgoing);
        let result = traversal.bfs(a, config);

        assert!(result.has_cycles());
        assert!(result.cycles_detected.contains(&(c, a)));
    }

    #[test]
    fn test_dfs_simple_chain() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");

        let traversal = GraphTraversal::new(&manager);
        let config = TraversalConfig::new().with_direction(RelationshipDirection::Outgoing);
        let result = traversal.dfs(a, config);

        assert_eq!(result.visited.len(), 2);
        assert!(result.entities().contains(&b));
        assert!(result.entities().contains(&c));
    }

    #[test]
    fn test_dfs_with_depth_limit() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");

        let traversal = GraphTraversal::new(&manager);
        let config = TraversalConfig::new()
            .with_direction(RelationshipDirection::Outgoing)
            .with_max_depth(1);
        let result = traversal.dfs(a, config);

        assert_eq!(result.visited.len(), 1);
        assert!(result.entities().contains(&b));
        assert!(!result.entities().contains(&c));
    }

    #[test]
    fn test_find_descendants() {
        let manager = MockRelationshipManager::new();
        let root = Uuid::new_v4();
        let child1 = Uuid::new_v4();
        let child2 = Uuid::new_v4();
        let grandchild = Uuid::new_v4();

        manager.add_edge(root, child1, "has");
        manager.add_edge(root, child2, "has");
        manager.add_edge(child1, grandchild, "has");

        let traversal = GraphTraversal::new(&manager);
        let descendants = traversal.find_descendants(root, None);

        assert_eq!(descendants.len(), 3);
        assert!(descendants.contains(&child1));
        assert!(descendants.contains(&child2));
        assert!(descendants.contains(&grandchild));
    }

    #[test]
    fn test_find_ancestors() {
        let manager = MockRelationshipManager::new();
        let grandparent = Uuid::new_v4();
        let parent = Uuid::new_v4();
        let child = Uuid::new_v4();

        manager.add_edge(grandparent, parent, "has");
        manager.add_edge(parent, child, "has");

        let traversal = GraphTraversal::new(&manager);
        let ancestors = traversal.find_ancestors(child, None);

        assert_eq!(ancestors.len(), 2);
        assert!(ancestors.contains(&parent));
        assert!(ancestors.contains(&grandparent));
    }

    #[test]
    fn test_find_shortest_path() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();
        let d = Uuid::new_v4();

        // Two paths: a->b->c->d (length 3) and a->d (length 1)
        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");
        manager.add_edge(c, d, "next");
        manager.add_edge(a, d, "shortcut");

        let traversal = GraphTraversal::new(&manager);
        let path = traversal.find_shortest_path(a, d).unwrap();

        // Should find the shorter path
        assert_eq!(path.len(), 2); // [a, d]
        assert_eq!(path[0], a);
        assert_eq!(path[1], d);
    }

    #[test]
    fn test_find_shortest_path_same_entity() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();

        let traversal = GraphTraversal::new(&manager);
        let path = traversal.find_shortest_path(a, a).unwrap();

        assert_eq!(path, vec![a]);
    }

    #[test]
    fn test_find_shortest_path_no_path() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        // No edges between a and b

        let traversal = GraphTraversal::new(&manager);
        let path = traversal.find_shortest_path(a, b);

        assert!(path.is_none());
    }

    #[test]
    fn test_has_path() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();
        let d = Uuid::new_v4();

        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");

        let traversal = GraphTraversal::new(&manager);

        // has_path uses Both direction - treats graph as undirected
        assert!(traversal.has_path(a, c));
        assert!(traversal.has_path(c, a)); // Can traverse in reverse with Both direction

        // d is disconnected - no path
        assert!(!traversal.has_path(a, d));
    }

    #[test]
    fn test_has_directed_path() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();

        manager.add_edge(a, b, "next");

        let traversal = GraphTraversal::new(&manager);

        assert!(traversal.has_directed_path(a, b));
        assert!(!traversal.has_directed_path(b, a));
    }

    #[test]
    fn test_within_distance() {
        let manager = MockRelationshipManager::new();
        let center = Uuid::new_v4();
        let near1 = Uuid::new_v4();
        let near2 = Uuid::new_v4();
        let far = Uuid::new_v4();

        manager.add_edge(center, near1, "link");
        manager.add_edge(center, near2, "link");
        manager.add_edge(near1, far, "link");

        let traversal = GraphTraversal::new(&manager);
        let nearby = traversal.within_distance(center, 1);

        assert!(nearby.contains(&center)); // include_start is used
        assert!(nearby.contains(&near1));
        assert!(nearby.contains(&near2));
        assert!(!nearby.contains(&far)); // Too far
    }

    #[test]
    fn test_traverse_with_visitor() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "next");
        manager.add_edge(b, c, "next");

        let traversal = GraphTraversal::new(&manager);
        let mut visitor = CollectingVisitor::new();
        let config = TraversalConfig::new().with_direction(RelationshipDirection::Outgoing);

        traversal.traverse_with_visitor(a, config, &mut visitor);

        assert_eq!(visitor.nodes.len(), 2);
    }

    #[test]
    fn test_relationship_type_filtering() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "owns");
        manager.add_edge(a, c, "manages");

        let traversal = GraphTraversal::new(&manager);
        let config = TraversalConfig::new()
            .with_direction(RelationshipDirection::Outgoing)
            .with_relationship_type("owns");
        let result = traversal.bfs(a, config);

        assert_eq!(result.visited.len(), 1);
        assert!(result.entities().contains(&b));
        assert!(!result.entities().contains(&c));
    }

    #[test]
    fn test_max_visits_limit() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let nodes: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();

        for node in &nodes {
            manager.add_edge(a, *node, "has");
        }

        let traversal = GraphTraversal::new(&manager);
        let config = TraversalConfig::new()
            .with_direction(RelationshipDirection::Outgoing)
            .with_max_visits(5);
        let result = traversal.bfs(a, config);

        assert!(result.terminated_early);
        assert!(result.visited.len() <= 5);
    }

    #[test]
    fn test_bidirectional_traversal() {
        let manager = MockRelationshipManager::new();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        manager.add_edge(a, b, "next"); // a -> b
        manager.add_edge(c, b, "prev"); // c -> b

        let traversal = GraphTraversal::new(&manager);
        let config = TraversalConfig::new().with_direction(RelationshipDirection::Both);
        let result = traversal.bfs(b, config);

        // From b, we can reach a (incoming from b->a edge? no, a->b)
        // Actually: a->b means b has incoming from a
        // c->b means b has incoming from c
        assert_eq!(result.visited.len(), 2);
        assert!(result.entities().contains(&a));
        assert!(result.entities().contains(&c));
    }
}
