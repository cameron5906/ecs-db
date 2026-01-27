//! Deadlock detection for transaction locking.
//!
//! This module provides deadlock detection using a wait-for graph approach.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::id::TransactionId;

/// A wait-for graph for deadlock detection.
///
/// Each edge (A -> B) means transaction A is waiting for transaction B.
#[derive(Debug, Default)]
pub struct WaitForGraph {
    /// Edges: key waits for values.
    edges: HashMap<TransactionId, HashSet<TransactionId>>,
}

impl WaitForGraph {
    /// Create a new empty wait-for graph.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a wait-for edge: waiter is waiting for holder.
    pub fn add_edge(&mut self, waiter: TransactionId, holder: TransactionId) {
        self.edges.entry(waiter).or_default().insert(holder);
    }

    /// Remove all edges involving a transaction (when it completes).
    pub fn remove_transaction(&mut self, txn_id: TransactionId) {
        self.edges.remove(&txn_id);
        for holders in self.edges.values_mut() {
            holders.remove(&txn_id);
        }
        // Clean up empty entries
        self.edges.retain(|_, holders| !holders.is_empty());
    }

    /// Remove a specific wait-for edge.
    pub fn remove_edge(&mut self, waiter: TransactionId, holder: TransactionId) {
        if let Some(holders) = self.edges.get_mut(&waiter) {
            holders.remove(&holder);
            if holders.is_empty() {
                self.edges.remove(&waiter);
            }
        }
    }

    /// Detect if there is a cycle (deadlock) in the graph.
    ///
    /// Returns Some(cycle) if a deadlock is detected, None otherwise.
    /// The cycle is a vector of transaction IDs forming the cycle.
    pub fn detect_cycle(&self) -> Option<Vec<TransactionId>> {
        let mut visited = HashSet::new();
        let mut rec_stack = HashSet::new();
        let mut path = Vec::new();

        for &start in self.edges.keys() {
            if !visited.contains(&start) {
                if let Some(cycle) = self.dfs_cycle(start, &mut visited, &mut rec_stack, &mut path)
                {
                    return Some(cycle);
                }
            }
        }

        None
    }

    /// DFS helper for cycle detection.
    fn dfs_cycle(
        &self,
        node: TransactionId,
        visited: &mut HashSet<TransactionId>,
        rec_stack: &mut HashSet<TransactionId>,
        path: &mut Vec<TransactionId>,
    ) -> Option<Vec<TransactionId>> {
        visited.insert(node);
        rec_stack.insert(node);
        path.push(node);

        if let Some(neighbors) = self.edges.get(&node) {
            for &neighbor in neighbors {
                if !visited.contains(&neighbor) {
                    if let Some(cycle) = self.dfs_cycle(neighbor, visited, rec_stack, path) {
                        return Some(cycle);
                    }
                } else if rec_stack.contains(&neighbor) {
                    // Found a cycle - extract it from path
                    let cycle_start = path.iter().position(|&n| n == neighbor).unwrap();
                    let mut cycle: Vec<_> = path[cycle_start..].to_vec();
                    cycle.push(neighbor); // Close the cycle
                    return Some(cycle);
                }
            }
        }

        path.pop();
        rec_stack.remove(&node);
        None
    }

    /// Check if adding an edge would create a cycle.
    pub fn would_create_cycle(&self, waiter: TransactionId, holder: TransactionId) -> bool {
        // Check if there's already a path from holder to waiter
        let mut visited = HashSet::new();
        let mut queue = VecDeque::new();
        queue.push_back(holder);

        while let Some(current) = queue.pop_front() {
            if current == waiter {
                return true;
            }
            if visited.insert(current) {
                if let Some(neighbors) = self.edges.get(&current) {
                    for &neighbor in neighbors {
                        queue.push_back(neighbor);
                    }
                }
            }
        }

        false
    }

    /// Get all transactions that a given transaction is waiting for.
    pub fn get_waiters(&self, txn_id: TransactionId) -> Option<&HashSet<TransactionId>> {
        self.edges.get(&txn_id)
    }

    /// Get the number of edges in the graph.
    pub fn edge_count(&self) -> usize {
        self.edges.values().map(|s| s.len()).sum()
    }

    /// Check if the graph is empty.
    pub fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }
}

/// Strategy for selecting the victim in a deadlock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VictimSelection {
    /// Choose the youngest transaction (highest ID).
    #[default]
    Youngest,
    /// Choose the oldest transaction (lowest ID).
    Oldest,
    /// Choose the transaction with the least work done.
    LeastWork,
}

/// Select a victim from a deadlock cycle.
pub fn select_victim(cycle: &[TransactionId], strategy: VictimSelection) -> TransactionId {
    match strategy {
        VictimSelection::Youngest => *cycle.iter().max().unwrap(),
        VictimSelection::Oldest => *cycle.iter().min().unwrap(),
        VictimSelection::LeastWork => {
            // Without additional info, default to youngest
            *cycle.iter().max().unwrap()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wait_for_graph_new() {
        let graph = WaitForGraph::new();
        assert!(graph.is_empty());
        assert_eq!(graph.edge_count(), 0);
    }

    #[test]
    fn test_wait_for_graph_add_edge() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(TransactionId::new(1), TransactionId::new(2));

        assert!(!graph.is_empty());
        assert_eq!(graph.edge_count(), 1);
    }

    #[test]
    fn test_wait_for_graph_remove_edge() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(TransactionId::new(1), TransactionId::new(2));
        graph.add_edge(TransactionId::new(1), TransactionId::new(3));

        graph.remove_edge(TransactionId::new(1), TransactionId::new(2));
        assert_eq!(graph.edge_count(), 1);
    }

    #[test]
    fn test_wait_for_graph_remove_transaction() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(TransactionId::new(1), TransactionId::new(2));
        graph.add_edge(TransactionId::new(2), TransactionId::new(3));
        graph.add_edge(TransactionId::new(3), TransactionId::new(2));

        graph.remove_transaction(TransactionId::new(2));

        // Only edge 1->2 (removed) and edges involving 2 as holder should be gone
        assert!(graph.get_waiters(TransactionId::new(1)).is_none());
    }

    #[test]
    fn test_wait_for_graph_no_cycle() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(TransactionId::new(1), TransactionId::new(2));
        graph.add_edge(TransactionId::new(2), TransactionId::new(3));

        assert!(graph.detect_cycle().is_none());
    }

    #[test]
    fn test_wait_for_graph_simple_cycle() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(TransactionId::new(1), TransactionId::new(2));
        graph.add_edge(TransactionId::new(2), TransactionId::new(1));

        let cycle = graph.detect_cycle();
        assert!(cycle.is_some());
        let cycle = cycle.unwrap();
        assert!(cycle.len() >= 2);
    }

    #[test]
    fn test_wait_for_graph_longer_cycle() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(TransactionId::new(1), TransactionId::new(2));
        graph.add_edge(TransactionId::new(2), TransactionId::new(3));
        graph.add_edge(TransactionId::new(3), TransactionId::new(1));

        let cycle = graph.detect_cycle();
        assert!(cycle.is_some());
    }

    #[test]
    fn test_wait_for_graph_would_create_cycle() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(TransactionId::new(1), TransactionId::new(2));
        graph.add_edge(TransactionId::new(2), TransactionId::new(3));

        // Adding 3->1 would create a cycle
        assert!(graph.would_create_cycle(TransactionId::new(3), TransactionId::new(1)));

        // Adding 3->4 would not create a cycle
        assert!(!graph.would_create_cycle(TransactionId::new(3), TransactionId::new(4)));
    }

    #[test]
    fn test_victim_selection_youngest() {
        let cycle = vec![
            TransactionId::new(5),
            TransactionId::new(10),
            TransactionId::new(3),
        ];
        let victim = select_victim(&cycle, VictimSelection::Youngest);
        assert_eq!(victim, TransactionId::new(10));
    }

    #[test]
    fn test_victim_selection_oldest() {
        let cycle = vec![
            TransactionId::new(5),
            TransactionId::new(10),
            TransactionId::new(3),
        ];
        let victim = select_victim(&cycle, VictimSelection::Oldest);
        assert_eq!(victim, TransactionId::new(3));
    }

    #[test]
    fn test_victim_selection_default() {
        assert_eq!(VictimSelection::default(), VictimSelection::Youngest);
    }
}
