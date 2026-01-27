//! Deadlock detection for transaction locking.
//!
//! This module provides deadlock detection using a wait-for graph approach
//! with Tarjan's strongly connected components algorithm for efficient
//! cycle detection.
//!
//! # Architecture
//!
//! ```text
//! ┌─────────────────────────────────────────────────────────────┐
//! │                    LockManager                              │
//! │  ┌─────────┐ ┌─────────┐ ┌─────────┐                       │
//! │  │Partition│ │Partition│ │Partition│ ...                   │
//! │  │ Entry 1 │ │ Entry 1 │ │ Entry 1 │                       │
//! │  │ Entry 2 │ │ Entry 2 │ │ Entry 2 │                       │
//! │  └─────────┘ └─────────┘ └─────────┘                       │
//! └─────────────────────────────────────────────────────────────┘
//!                          │
//!                          ▼ build_from_lock_manager()
//! ┌─────────────────────────────────────────────────────────────┐
//! │                    WaitForGraph                             │
//! │  T1 ──waits──▶ T2 ──waits──▶ T3                            │
//! │   ▲                          │                              │
//! │   └──────────waits───────────┘                              │
//! └─────────────────────────────────────────────────────────────┘
//!                          │
//!                          ▼ TarjanScc::find_cycles()
//! ┌─────────────────────────────────────────────────────────────┐
//! │  DeadlockCycle { transactions: [T1, T2, T3], edges: [...] } │
//! └─────────────────────────────────────────────────────────────┘
//!                          │
//!                          ▼ select_victim()
//! ┌─────────────────────────────────────────────────────────────┐
//! │  Victim: T3 (based on policy: Youngest/Oldest/LeastWork)    │
//! └─────────────────────────────────────────────────────────────┘
//! ```

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hashbrown::HashMap as FastHashMap;
use parking_lot::RwLock;

use crate::id::TransactionId;
use crate::lock::{LockManager, LockMode, LockResource, NUM_PARTITIONS};

// ============================================================================
// Wait-For Edge
// ============================================================================

/// An edge in the wait-for graph with full context.
///
/// Represents that `waiter` is waiting for `holder` to release a lock
/// on `resource`.
#[derive(Debug, Clone)]
pub struct WaitForEdge {
    /// The transaction that is waiting.
    pub waiter: TransactionId,
    /// The transaction that holds the lock.
    pub holder: TransactionId,
    /// The resource being waited on.
    pub resource: LockResource,
    /// The lock mode the waiter requested.
    pub waiter_mode: LockMode,
    /// The lock mode the holder has.
    pub holder_mode: LockMode,
}

impl WaitForEdge {
    /// Create a new wait-for edge.
    pub fn new(
        waiter: TransactionId,
        holder: TransactionId,
        resource: LockResource,
        waiter_mode: LockMode,
        holder_mode: LockMode,
    ) -> Self {
        Self {
            waiter,
            holder,
            resource,
            waiter_mode,
            holder_mode,
        }
    }
}

// ============================================================================
// Wait-For Graph
// ============================================================================

/// A wait-for graph for deadlock detection.
///
/// Each edge (A -> B) means transaction A is waiting for transaction B.
/// The graph can be built from the current lock state or constructed
/// manually for testing.
#[derive(Debug, Default)]
pub struct WaitForGraph {
    /// Edges: key waits for values (with full edge info).
    edges: FastHashMap<TransactionId, Vec<WaitForEdge>>,
    /// All nodes (transactions) in the graph.
    nodes: HashSet<TransactionId>,
    /// Simple edges for backwards compatibility.
    simple_edges: HashMap<TransactionId, HashSet<TransactionId>>,
}

impl WaitForGraph {
    /// Create a new empty wait-for graph.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a wait-for edge with full context.
    pub fn add_wait_for_edge(&mut self, edge: WaitForEdge) {
        self.nodes.insert(edge.waiter);
        self.nodes.insert(edge.holder);
        self.simple_edges
            .entry(edge.waiter)
            .or_default()
            .insert(edge.holder);
        self.edges.entry(edge.waiter).or_default().push(edge);
    }

    /// Add a simple wait-for edge: waiter is waiting for holder.
    pub fn add_edge(&mut self, waiter: TransactionId, holder: TransactionId) {
        self.nodes.insert(waiter);
        self.nodes.insert(holder);
        self.simple_edges.entry(waiter).or_default().insert(holder);
    }

    /// Remove all edges involving a transaction (when it completes).
    pub fn remove_transaction(&mut self, txn_id: TransactionId) {
        self.edges.remove(&txn_id);
        self.simple_edges.remove(&txn_id);
        for edges in self.edges.values_mut() {
            edges.retain(|e| e.holder != txn_id);
        }
        for holders in self.simple_edges.values_mut() {
            holders.remove(&txn_id);
        }
        self.simple_edges.retain(|_, holders| !holders.is_empty());
        self.nodes.remove(&txn_id);
    }

    /// Remove a specific wait-for edge.
    pub fn remove_edge(&mut self, waiter: TransactionId, holder: TransactionId) {
        if let Some(edges) = self.edges.get_mut(&waiter) {
            edges.retain(|e| e.holder != holder);
            if edges.is_empty() {
                self.edges.remove(&waiter);
            }
        }
        if let Some(holders) = self.simple_edges.get_mut(&waiter) {
            holders.remove(&holder);
            if holders.is_empty() {
                self.simple_edges.remove(&waiter);
            }
        }
    }

    /// Get all edges from a transaction (detailed).
    pub fn get_edges(&self, txn_id: TransactionId) -> &[WaitForEdge] {
        self.edges.get(&txn_id).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// Get all transactions that a given transaction is waiting for.
    pub fn get_waiters(&self, txn_id: TransactionId) -> Option<&HashSet<TransactionId>> {
        self.simple_edges.get(&txn_id)
    }

    /// Get the number of nodes in the graph.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Get the number of edges in the graph.
    pub fn edge_count(&self) -> usize {
        self.simple_edges.values().map(|s| s.len()).sum()
    }

    /// Check if the graph is empty.
    pub fn is_empty(&self) -> bool {
        self.simple_edges.is_empty()
    }

    /// Get all nodes in the graph.
    pub fn nodes(&self) -> &HashSet<TransactionId> {
        &self.nodes
    }

    /// Build a wait-for graph from the current lock manager state.
    ///
    /// This scans all partitions and creates edges from waiters to holders
    /// where the lock modes are incompatible.
    pub fn build_from_lock_manager(manager: &LockManager) -> Self {
        let mut graph = Self::new();

        for i in 0..NUM_PARTITIONS {
            let partition = manager.partition_by_id(i);

            partition.with_locks(|locks| {
                for (resource, entry) in locks.iter() {
                    for waiter in entry.waiters.iter() {
                        for holder in entry.holders.iter() {
                            // Only create edge if the modes conflict
                            if !waiter.mode.is_compatible(holder.mode) {
                                graph.add_wait_for_edge(WaitForEdge::new(
                                    waiter.txn_id,
                                    holder.txn_id,
                                    resource.clone(),
                                    waiter.mode,
                                    holder.mode,
                                ));
                            }
                        }
                    }
                }
            });
        }

        graph
    }

    /// Detect if there is a cycle (deadlock) in the graph using DFS.
    ///
    /// Returns Some(cycle) if a deadlock is detected, None otherwise.
    /// The cycle is a vector of transaction IDs forming the cycle.
    pub fn detect_cycle(&self) -> Option<Vec<TransactionId>> {
        let mut visited = HashSet::new();
        let mut rec_stack = HashSet::new();
        let mut path = Vec::new();

        for &start in self.simple_edges.keys() {
            if !visited.contains(&start) {
                if let Some(cycle) = self.dfs_cycle(start, &mut visited, &mut rec_stack, &mut path) {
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

        if let Some(neighbors) = self.simple_edges.get(&node) {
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
                if let Some(neighbors) = self.simple_edges.get(&current) {
                    for &neighbor in neighbors {
                        queue.push_back(neighbor);
                    }
                }
            }
        }

        false
    }
}

// ============================================================================
// Tarjan's Strongly Connected Components Algorithm
// ============================================================================

/// Internal state for Tarjan's algorithm.
#[derive(Debug)]
struct TarjanState {
    index: u32,
    lowlink: u32,
    on_stack: bool,
}

/// Tarjan's algorithm for finding strongly connected components.
///
/// A strongly connected component with more than one node represents
/// a deadlock cycle.
pub struct TarjanScc<'a> {
    graph: &'a WaitForGraph,
    index_counter: u32,
    stack: Vec<TransactionId>,
    state: FastHashMap<TransactionId, TarjanState>,
    sccs: Vec<Vec<TransactionId>>,
}

impl<'a> TarjanScc<'a> {
    /// Create a new Tarjan SCC finder for a graph.
    pub fn new(graph: &'a WaitForGraph) -> Self {
        Self {
            graph,
            index_counter: 0,
            stack: Vec::new(),
            state: FastHashMap::new(),
            sccs: Vec::new(),
        }
    }

    /// Find all cycles (SCCs with size > 1 or self-loops) in the graph.
    ///
    /// Returns a vector of cycles, where each cycle is a vector of
    /// transaction IDs.
    pub fn find_cycles(mut self) -> Vec<Vec<TransactionId>> {
        for &node in self.graph.nodes() {
            if !self.state.contains_key(&node) {
                self.strongconnect(node);
            }
        }

        // Filter to only SCCs that represent cycles (size > 1 or self-loop)
        // We need to extract graph before consuming sccs to avoid borrow issues
        let graph = self.graph;
        self.sccs
            .into_iter()
            .filter(|scc| {
                if scc.len() > 1 {
                    return true;
                }
                // Check for self-loop in single-node SCC
                if scc.len() == 1 {
                    let v = scc[0];
                    return graph
                        .get_waiters(v)
                        .map(|ws| ws.contains(&v))
                        .unwrap_or(false);
                }
                false
            })
            .collect()
    }

    fn strongconnect(&mut self, v: TransactionId) {
        let v_index = self.index_counter;
        self.index_counter += 1;

        self.state.insert(
            v,
            TarjanState {
                index: v_index,
                lowlink: v_index,
                on_stack: true,
            },
        );
        self.stack.push(v);

        // Get neighbors (transactions v is waiting for)
        if let Some(neighbors) = self.graph.get_waiters(v) {
            for &w in neighbors {
                if let Some(w_state) = self.state.get(&w) {
                    if w_state.on_stack {
                        let w_index = w_state.index;
                        let v_state = self.state.get_mut(&v).unwrap();
                        v_state.lowlink = v_state.lowlink.min(w_index);
                    }
                } else {
                    self.strongconnect(w);
                    let w_lowlink = self.state.get(&w).unwrap().lowlink;
                    let v_state = self.state.get_mut(&v).unwrap();
                    v_state.lowlink = v_state.lowlink.min(w_lowlink);
                }
            }
        }

        // Check if v is root of an SCC
        let v_state = self.state.get(&v).unwrap();
        if v_state.lowlink == v_state.index {
            let mut scc = Vec::new();
            loop {
                let w = self.stack.pop().unwrap();
                self.state.get_mut(&w).unwrap().on_stack = false;
                scc.push(w);
                if w == v {
                    break;
                }
            }
            self.sccs.push(scc);
        }
    }

}

// ============================================================================
// Victim Selection
// ============================================================================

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
    /// Choose the transaction holding the most locks.
    MostLocks,
    /// Choose a random transaction.
    Random,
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
        VictimSelection::MostLocks => {
            // Without lock count info, default to youngest
            *cycle.iter().max().unwrap()
        }
        VictimSelection::Random => {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            Instant::now().hash(&mut hasher);
            let index = (hasher.finish() as usize) % cycle.len();
            cycle[index]
        }
    }
}

// ============================================================================
// Deadlock Cycle
// ============================================================================

/// A detected deadlock cycle.
#[derive(Debug, Clone)]
pub struct DeadlockCycle {
    /// The transactions involved in the cycle.
    pub transactions: Vec<TransactionId>,
    /// The edges forming the cycle.
    pub edges: Vec<WaitForEdge>,
    /// When the deadlock was detected.
    pub detected_at: Instant,
}

impl DeadlockCycle {
    /// Create a new deadlock cycle.
    pub fn new(transactions: Vec<TransactionId>, edges: Vec<WaitForEdge>) -> Self {
        Self {
            transactions,
            edges,
            detected_at: Instant::now(),
        }
    }

    /// Get the number of transactions in the cycle.
    pub fn len(&self) -> usize {
        self.transactions.len()
    }

    /// Check if the cycle is empty.
    pub fn is_empty(&self) -> bool {
        self.transactions.is_empty()
    }
}

// ============================================================================
// Deadlock Statistics
// ============================================================================

/// Statistics for deadlock detection.
#[derive(Debug, Default)]
pub struct DeadlockStats {
    /// Number of detection checks performed.
    pub checks_performed: AtomicU64,
    /// Number of deadlocks found.
    pub deadlocks_found: AtomicU64,
    /// Number of victims selected.
    pub victims_selected: AtomicU64,
    /// Total time spent in detection (nanoseconds).
    pub check_duration_ns: AtomicU64,
}

impl DeadlockStats {
    /// Create new statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get a snapshot of the statistics.
    pub fn snapshot(&self) -> DeadlockStatsSnapshot {
        DeadlockStatsSnapshot {
            checks_performed: self.checks_performed.load(Ordering::Relaxed),
            deadlocks_found: self.deadlocks_found.load(Ordering::Relaxed),
            victims_selected: self.victims_selected.load(Ordering::Relaxed),
            check_duration_ns: self.check_duration_ns.load(Ordering::Relaxed),
        }
    }
}

/// A point-in-time snapshot of deadlock statistics.
#[derive(Debug, Clone, Default)]
pub struct DeadlockStatsSnapshot {
    /// Number of detection checks performed.
    pub checks_performed: u64,
    /// Number of deadlocks found.
    pub deadlocks_found: u64,
    /// Number of victims selected.
    pub victims_selected: u64,
    /// Total time spent in detection (nanoseconds).
    pub check_duration_ns: u64,
}

impl DeadlockStatsSnapshot {
    /// Get the average check duration in microseconds.
    pub fn avg_check_duration_us(&self) -> f64 {
        if self.checks_performed == 0 {
            0.0
        } else {
            (self.check_duration_ns as f64) / (self.checks_performed as f64) / 1000.0
        }
    }
}

// ============================================================================
// Deadlock Detector
// ============================================================================

/// A deadlock detector with configurable victim selection.
#[derive(Debug)]
pub struct DeadlockDetector {
    /// The victim selection policy.
    policy: VictimSelection,
    /// Statistics.
    stats: DeadlockStats,
}

impl DeadlockDetector {
    /// Create a new deadlock detector with the given policy.
    pub fn new(policy: VictimSelection) -> Self {
        Self {
            policy,
            stats: DeadlockStats::new(),
        }
    }

    /// Set the victim selection policy.
    pub fn with_policy(mut self, policy: VictimSelection) -> Self {
        self.policy = policy;
        self
    }

    /// Get the current policy.
    pub fn policy(&self) -> VictimSelection {
        self.policy
    }

    /// Detect deadlocks in the lock manager.
    ///
    /// Returns a vector of deadlock cycles found.
    pub fn detect(&self, manager: &LockManager) -> Vec<DeadlockCycle> {
        let start = Instant::now();
        self.stats.checks_performed.fetch_add(1, Ordering::Relaxed);

        // Build the wait-for graph
        let graph = WaitForGraph::build_from_lock_manager(manager);

        if graph.node_count() == 0 {
            return Vec::new();
        }

        // Find cycles using Tarjan's algorithm
        let tarjan = TarjanScc::new(&graph);
        let sccs = tarjan.find_cycles();

        // Convert SCCs to DeadlockCycles
        let cycles: Vec<_> = sccs
            .into_iter()
            .map(|scc| {
                let edges = scc
                    .iter()
                    .flat_map(|&txn| graph.get_edges(txn).iter().cloned())
                    .filter(|e| scc.contains(&e.holder))
                    .collect();

                DeadlockCycle::new(scc, edges)
            })
            .collect();

        if !cycles.is_empty() {
            self.stats
                .deadlocks_found
                .fetch_add(cycles.len() as u64, Ordering::Relaxed);
        }

        let duration = start.elapsed();
        self.stats
            .check_duration_ns
            .fetch_add(duration.as_nanos() as u64, Ordering::Relaxed);

        cycles
    }

    /// Detect deadlocks using the simpler DFS approach.
    ///
    /// Returns the first cycle found, or None.
    pub fn detect_simple(&self, manager: &LockManager) -> Option<Vec<TransactionId>> {
        let start = Instant::now();
        self.stats.checks_performed.fetch_add(1, Ordering::Relaxed);

        let graph = WaitForGraph::build_from_lock_manager(manager);
        let result = graph.detect_cycle();

        if result.is_some() {
            self.stats.deadlocks_found.fetch_add(1, Ordering::Relaxed);
        }

        let duration = start.elapsed();
        self.stats
            .check_duration_ns
            .fetch_add(duration.as_nanos() as u64, Ordering::Relaxed);

        result
    }

    /// Select a victim from a deadlock cycle.
    pub fn select_victim(&self, cycle: &DeadlockCycle) -> TransactionId {
        self.stats.victims_selected.fetch_add(1, Ordering::Relaxed);

        match self.policy {
            VictimSelection::Youngest => *cycle.transactions.iter().max().unwrap(),
            VictimSelection::Oldest => *cycle.transactions.iter().min().unwrap(),
            VictimSelection::LeastWork => {
                // Default to youngest without work tracking
                *cycle.transactions.iter().max().unwrap()
            }
            VictimSelection::MostLocks => {
                // Count locks held per transaction from edges
                let mut lock_counts: FastHashMap<TransactionId, usize> = FastHashMap::new();
                for edge in &cycle.edges {
                    *lock_counts.entry(edge.holder).or_default() += 1;
                }
                *lock_counts
                    .iter()
                    .max_by_key(|(_, &count)| count)
                    .map(|(txn, _)| txn)
                    .unwrap_or(&cycle.transactions[0])
            }
            VictimSelection::Random => {
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                Instant::now().hash(&mut hasher);
                let index = (hasher.finish() as usize) % cycle.transactions.len();
                cycle.transactions[index]
            }
        }
    }

    /// Select a victim from a simple cycle (list of transaction IDs).
    pub fn select_victim_simple(&self, cycle: &[TransactionId]) -> TransactionId {
        self.stats.victims_selected.fetch_add(1, Ordering::Relaxed);
        select_victim(cycle, self.policy)
    }

    /// Detect deadlocks and return the victims to abort.
    pub fn detect_and_resolve(&self, manager: &LockManager) -> Vec<TransactionId> {
        let cycles = self.detect(manager);
        cycles
            .iter()
            .map(|cycle| self.select_victim(cycle))
            .collect()
    }

    /// Get the statistics.
    pub fn stats(&self) -> &DeadlockStats {
        &self.stats
    }
}

impl Default for DeadlockDetector {
    fn default() -> Self {
        Self::new(VictimSelection::Youngest)
    }
}

// ============================================================================
// Background Deadlock Detector
// ============================================================================

/// A background thread that periodically checks for deadlocks.
pub struct BackgroundDeadlockDetector {
    /// The underlying detector.
    detector: Arc<DeadlockDetector>,
    /// The lock manager to check.
    manager: Arc<LockManager>,
    /// Check interval.
    interval: Duration,
    /// Whether the detector is running.
    running: Arc<AtomicBool>,
    /// List of victims found.
    victims: Arc<RwLock<Vec<TransactionId>>>,
    /// The background thread handle.
    handle: Option<JoinHandle<()>>,
}

impl BackgroundDeadlockDetector {
    /// Create a new background deadlock detector.
    pub fn new(
        manager: Arc<LockManager>,
        policy: VictimSelection,
        interval: Duration,
    ) -> Self {
        Self {
            detector: Arc::new(DeadlockDetector::new(policy)),
            manager,
            interval,
            running: Arc::new(AtomicBool::new(false)),
            victims: Arc::new(RwLock::new(Vec::new())),
            handle: None,
        }
    }

    /// Start the background detection thread.
    pub fn start(&mut self) {
        if self.running.load(Ordering::SeqCst) {
            return;
        }

        self.running.store(true, Ordering::SeqCst);

        let detector = Arc::clone(&self.detector);
        let manager = Arc::clone(&self.manager);
        let running = Arc::clone(&self.running);
        let victims = Arc::clone(&self.victims);
        let interval = self.interval;

        self.handle = Some(thread::spawn(move || {
            while running.load(Ordering::SeqCst) {
                let new_victims = detector.detect_and_resolve(&manager);

                if !new_victims.is_empty() {
                    victims.write().extend(new_victims);
                }

                thread::sleep(interval);
            }
        }));
    }

    /// Stop the background detection thread.
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);

        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    /// Check if the detector is running.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Take all victims found since the last call.
    pub fn take_victims(&self) -> Vec<TransactionId> {
        std::mem::take(&mut *self.victims.write())
    }

    /// Check if a transaction is marked as a victim.
    pub fn is_victim(&self, txn_id: TransactionId) -> bool {
        self.victims.read().contains(&txn_id)
    }

    /// Remove a transaction from the victims list.
    pub fn remove_victim(&self, txn_id: TransactionId) {
        self.victims.write().retain(|&id| id != txn_id);
    }

    /// Get the statistics.
    pub fn stats(&self) -> &DeadlockStats {
        self.detector.stats()
    }

    /// Get the detection interval.
    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Run a single detection check (for on-demand detection).
    pub fn check_now(&self) -> Vec<TransactionId> {
        self.detector.detect_and_resolve(&self.manager)
    }
}

impl Drop for BackgroundDeadlockDetector {
    fn drop(&mut self) {
        self.stop();
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn make_txn(seq: u64) -> TransactionId {
        TransactionId::from_parts(1, seq)
    }

    fn make_resource() -> LockResource {
        LockResource::Entity(Uuid::new_v4())
    }

    // Basic WaitForGraph tests
    #[test]
    fn test_wait_for_graph_new() {
        let graph = WaitForGraph::new();
        assert!(graph.is_empty());
        assert_eq!(graph.edge_count(), 0);
        assert_eq!(graph.node_count(), 0);
    }

    #[test]
    fn test_wait_for_graph_add_edge() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(make_txn(1), make_txn(2));

        assert!(!graph.is_empty());
        assert_eq!(graph.edge_count(), 1);
        assert_eq!(graph.node_count(), 2);
    }

    #[test]
    fn test_wait_for_graph_add_wait_for_edge() {
        let mut graph = WaitForGraph::new();
        let resource = make_resource();

        graph.add_wait_for_edge(WaitForEdge::new(
            make_txn(1),
            make_txn(2),
            resource,
            LockMode::Exclusive,
            LockMode::Exclusive,
        ));

        assert_eq!(graph.node_count(), 2);
        assert_eq!(graph.edge_count(), 1);
        assert_eq!(graph.get_edges(make_txn(1)).len(), 1);
    }

    #[test]
    fn test_wait_for_graph_remove_edge() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(make_txn(1), make_txn(2));
        graph.add_edge(make_txn(1), make_txn(3));

        graph.remove_edge(make_txn(1), make_txn(2));
        assert_eq!(graph.edge_count(), 1);
    }

    #[test]
    fn test_wait_for_graph_remove_transaction() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(make_txn(1), make_txn(2));
        graph.add_edge(make_txn(2), make_txn(3));
        graph.add_edge(make_txn(3), make_txn(2));

        graph.remove_transaction(make_txn(2));

        assert!(graph.get_waiters(make_txn(1)).is_none());
    }

    #[test]
    fn test_wait_for_graph_no_cycle() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(make_txn(1), make_txn(2));
        graph.add_edge(make_txn(2), make_txn(3));

        assert!(graph.detect_cycle().is_none());
    }

    #[test]
    fn test_wait_for_graph_simple_cycle() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(make_txn(1), make_txn(2));
        graph.add_edge(make_txn(2), make_txn(1));

        let cycle = graph.detect_cycle();
        assert!(cycle.is_some());
        let cycle = cycle.unwrap();
        assert!(cycle.len() >= 2);
    }

    #[test]
    fn test_wait_for_graph_longer_cycle() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(make_txn(1), make_txn(2));
        graph.add_edge(make_txn(2), make_txn(3));
        graph.add_edge(make_txn(3), make_txn(1));

        let cycle = graph.detect_cycle();
        assert!(cycle.is_some());
    }

    #[test]
    fn test_wait_for_graph_would_create_cycle() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(make_txn(1), make_txn(2));
        graph.add_edge(make_txn(2), make_txn(3));

        // Adding 3->1 would create a cycle
        assert!(graph.would_create_cycle(make_txn(3), make_txn(1)));

        // Adding 3->4 would not create a cycle
        assert!(!graph.would_create_cycle(make_txn(3), make_txn(4)));
    }

    // Tarjan SCC tests
    #[test]
    fn test_tarjan_no_cycle() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(make_txn(1), make_txn(2));
        graph.add_edge(make_txn(2), make_txn(3));

        let tarjan = TarjanScc::new(&graph);
        let cycles = tarjan.find_cycles();

        assert!(cycles.is_empty());
    }

    #[test]
    fn test_tarjan_simple_cycle() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(make_txn(1), make_txn(2));
        graph.add_edge(make_txn(2), make_txn(1));

        let tarjan = TarjanScc::new(&graph);
        let cycles = tarjan.find_cycles();

        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].len(), 2);
    }

    #[test]
    fn test_tarjan_three_node_cycle() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(make_txn(1), make_txn(2));
        graph.add_edge(make_txn(2), make_txn(3));
        graph.add_edge(make_txn(3), make_txn(1));

        let tarjan = TarjanScc::new(&graph);
        let cycles = tarjan.find_cycles();

        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].len(), 3);
    }

    #[test]
    fn test_tarjan_multiple_cycles() {
        let mut graph = WaitForGraph::new();
        // Cycle 1: 1 -> 2 -> 1
        graph.add_edge(make_txn(1), make_txn(2));
        graph.add_edge(make_txn(2), make_txn(1));
        // Cycle 2: 3 -> 4 -> 3
        graph.add_edge(make_txn(3), make_txn(4));
        graph.add_edge(make_txn(4), make_txn(3));

        let tarjan = TarjanScc::new(&graph);
        let cycles = tarjan.find_cycles();

        assert_eq!(cycles.len(), 2);
    }

    #[test]
    fn test_tarjan_self_loop() {
        let mut graph = WaitForGraph::new();
        graph.add_edge(make_txn(1), make_txn(1));

        let tarjan = TarjanScc::new(&graph);
        let cycles = tarjan.find_cycles();

        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].len(), 1);
    }

    // Victim selection tests
    #[test]
    fn test_victim_selection_youngest() {
        let cycle = vec![make_txn(5), make_txn(10), make_txn(3)];
        let victim = select_victim(&cycle, VictimSelection::Youngest);
        assert_eq!(victim, make_txn(10));
    }

    #[test]
    fn test_victim_selection_oldest() {
        let cycle = vec![make_txn(5), make_txn(10), make_txn(3)];
        let victim = select_victim(&cycle, VictimSelection::Oldest);
        assert_eq!(victim, make_txn(3));
    }

    #[test]
    fn test_victim_selection_default() {
        assert_eq!(VictimSelection::default(), VictimSelection::Youngest);
    }

    // DeadlockCycle tests
    #[test]
    fn test_deadlock_cycle_new() {
        let transactions = vec![make_txn(1), make_txn(2)];
        let edges = vec![];
        let cycle = DeadlockCycle::new(transactions.clone(), edges);

        assert_eq!(cycle.len(), 2);
        assert!(!cycle.is_empty());
        assert_eq!(cycle.transactions, transactions);
    }

    // DeadlockDetector tests
    #[test]
    fn test_deadlock_detector_new() {
        let detector = DeadlockDetector::new(VictimSelection::Youngest);
        assert_eq!(detector.policy(), VictimSelection::Youngest);
    }

    #[test]
    fn test_deadlock_detector_default() {
        let detector = DeadlockDetector::default();
        assert_eq!(detector.policy(), VictimSelection::Youngest);
    }

    #[test]
    fn test_deadlock_detector_with_policy() {
        let detector = DeadlockDetector::new(VictimSelection::Youngest)
            .with_policy(VictimSelection::Oldest);
        assert_eq!(detector.policy(), VictimSelection::Oldest);
    }

    #[test]
    fn test_deadlock_detector_select_victim() {
        let detector = DeadlockDetector::new(VictimSelection::Youngest);

        let cycle = DeadlockCycle::new(
            vec![make_txn(100), make_txn(200), make_txn(150)],
            vec![],
        );

        let victim = detector.select_victim(&cycle);
        assert_eq!(victim, make_txn(200));
    }

    #[test]
    fn test_deadlock_detector_select_victim_most_locks() {
        let detector = DeadlockDetector::new(VictimSelection::MostLocks);
        let resource = make_resource();

        let edges = vec![
            WaitForEdge::new(make_txn(1), make_txn(2), resource.clone(), LockMode::Exclusive, LockMode::Exclusive),
            WaitForEdge::new(make_txn(2), make_txn(3), resource.clone(), LockMode::Exclusive, LockMode::Exclusive),
            WaitForEdge::new(make_txn(3), make_txn(2), resource.clone(), LockMode::Exclusive, LockMode::Exclusive),
        ];

        let cycle = DeadlockCycle::new(
            vec![make_txn(1), make_txn(2), make_txn(3)],
            edges,
        );

        let victim = detector.select_victim(&cycle);
        // Txn 2 holds 2 locks (edges where holder=2)
        assert_eq!(victim, make_txn(2));
    }

    #[test]
    fn test_deadlock_stats() {
        let stats = DeadlockStats::new();

        stats.checks_performed.fetch_add(5, Ordering::Relaxed);
        stats.deadlocks_found.fetch_add(2, Ordering::Relaxed);
        stats.check_duration_ns.fetch_add(10000, Ordering::Relaxed);

        let snapshot = stats.snapshot();
        assert_eq!(snapshot.checks_performed, 5);
        assert_eq!(snapshot.deadlocks_found, 2);
        assert_eq!(snapshot.check_duration_ns, 10000);
    }

    #[test]
    fn test_deadlock_stats_avg_duration() {
        let stats = DeadlockStats::new();
        stats.checks_performed.store(2, Ordering::Relaxed);
        stats.check_duration_ns.store(4000, Ordering::Relaxed);

        let snapshot = stats.snapshot();
        assert!((snapshot.avg_check_duration_us() - 2.0).abs() < 0.001);
    }

    #[test]
    fn test_deadlock_stats_avg_duration_zero() {
        let snapshot = DeadlockStatsSnapshot::default();
        assert_eq!(snapshot.avg_check_duration_us(), 0.0);
    }

    // Integration test with LockManager
    #[test]
    fn test_detect_no_deadlock_empty_manager() {
        let manager = LockManager::new();
        let detector = DeadlockDetector::new(VictimSelection::Youngest);

        let cycles = detector.detect(&manager);
        assert!(cycles.is_empty());
    }

    #[test]
    fn test_build_graph_from_empty_manager() {
        let manager = LockManager::new();
        let graph = WaitForGraph::build_from_lock_manager(&manager);

        assert!(graph.is_empty());
        assert_eq!(graph.node_count(), 0);
    }

    // BackgroundDeadlockDetector tests
    #[test]
    fn test_background_detector_new() {
        let manager = Arc::new(LockManager::new());
        let detector = BackgroundDeadlockDetector::new(
            manager,
            VictimSelection::Youngest,
            Duration::from_millis(100),
        );

        assert!(!detector.is_running());
        assert!(detector.take_victims().is_empty());
    }

    #[test]
    fn test_background_detector_start_stop() {
        let manager = Arc::new(LockManager::new());
        let mut detector = BackgroundDeadlockDetector::new(
            manager,
            VictimSelection::Youngest,
            Duration::from_millis(10),
        );

        detector.start();
        assert!(detector.is_running());

        // Let it run briefly
        std::thread::sleep(Duration::from_millis(30));

        detector.stop();
        assert!(!detector.is_running());

        // Stats should show at least one check
        let stats = detector.stats().snapshot();
        assert!(stats.checks_performed >= 1);
    }

    #[test]
    fn test_background_detector_check_now() {
        let manager = Arc::new(LockManager::new());
        let detector = BackgroundDeadlockDetector::new(
            manager,
            VictimSelection::Youngest,
            Duration::from_millis(100),
        );

        // Should work without starting the background thread
        let victims = detector.check_now();
        assert!(victims.is_empty());
    }

    #[test]
    fn test_background_detector_victim_management() {
        let manager = Arc::new(LockManager::new());
        let detector = BackgroundDeadlockDetector::new(
            manager,
            VictimSelection::Youngest,
            Duration::from_millis(100),
        );

        // Manually add a victim for testing
        detector.victims.write().push(make_txn(123));

        assert!(detector.is_victim(make_txn(123)));
        assert!(!detector.is_victim(make_txn(456)));

        detector.remove_victim(make_txn(123));
        assert!(!detector.is_victim(make_txn(123)));
    }

    #[test]
    fn test_background_detector_take_victims() {
        let manager = Arc::new(LockManager::new());
        let detector = BackgroundDeadlockDetector::new(
            manager,
            VictimSelection::Youngest,
            Duration::from_millis(100),
        );

        detector.victims.write().push(make_txn(1));
        detector.victims.write().push(make_txn(2));

        let victims = detector.take_victims();
        assert_eq!(victims.len(), 2);

        // Should be empty after take
        assert!(detector.take_victims().is_empty());
    }

    #[test]
    fn test_wait_for_edge_new() {
        let resource = make_resource();
        let edge = WaitForEdge::new(
            make_txn(1),
            make_txn(2),
            resource.clone(),
            LockMode::Exclusive,
            LockMode::Shared,
        );

        assert_eq!(edge.waiter, make_txn(1));
        assert_eq!(edge.holder, make_txn(2));
        assert_eq!(edge.waiter_mode, LockMode::Exclusive);
        assert_eq!(edge.holder_mode, LockMode::Shared);
    }
}
