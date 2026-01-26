# TICKET-11-009: Deadlock Detection

## Metadata
- **Sprint:** 11
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-11-007, TICKET-11-008
- **Blocks:** TICKET-11-012

## Description
Implement deadlock detection using Tarjan's strongly connected components algorithm to find cycles in the wait-for graph. When a deadlock is detected, the system selects a victim transaction to abort based on configurable policies.

## Acceptance Criteria
- [ ] Wait-for graph construction from lock state
- [ ] Tarjan's SCC algorithm for cycle detection
- [ ] Deadlock victim selection policy (youngest, least work, etc.)
- [ ] Background deadlock detection thread option
- [ ] On-demand deadlock check during lock wait
- [ ] Deadlock statistics tracking

## Technical Details

### Wait-For Graph
```rust
// ecsdb-txn/src/deadlock.rs

use crate::id::TransactionId;
use crate::lock::{LockManager, LockResource, LockMode};
use hashbrown::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone)]
pub struct WaitForEdge {
    pub waiter: TransactionId,
    pub holder: TransactionId,
    pub resource: LockResource,
    pub waiter_mode: LockMode,
    pub holder_mode: LockMode,
}

#[derive(Debug, Default)]
pub struct WaitForGraph {
    edges: HashMap<TransactionId, Vec<WaitForEdge>>,
    nodes: HashSet<TransactionId>,
}

impl WaitForGraph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_edge(&mut self, edge: WaitForEdge) {
        self.nodes.insert(edge.waiter);
        self.nodes.insert(edge.holder);
        self.edges.entry(edge.waiter).or_default().push(edge);
    }

    pub fn remove_node(&mut self, txn_id: TransactionId) {
        self.edges.remove(&txn_id);
        for edges in self.edges.values_mut() {
            edges.retain(|e| e.holder != txn_id);
        }
        self.nodes.remove(&txn_id);
    }

    pub fn get_edges(&self, txn_id: TransactionId) -> &[WaitForEdge] {
        self.edges.get(&txn_id).map(|v| v.as_slice()).unwrap_or(&[])
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.values().map(|v| v.len()).sum()
    }

    pub fn build_from_lock_manager(manager: &LockManager) -> Self {
        let mut graph = Self::new();

        for i in 0..crate::lock::NUM_PARTITIONS {
            let partition = manager.partition_by_id(i);
            let locks = partition.locks.read();

            for (resource, entry) in locks.iter() {
                for waiter in &entry.waiters {
                    for holder in &entry.holders {
                        if !waiter.mode.is_compatible(holder.mode) {
                            graph.add_edge(WaitForEdge {
                                waiter: waiter.txn_id,
                                holder: holder.txn_id,
                                resource: resource.clone(),
                                waiter_mode: waiter.mode,
                                holder_mode: holder.mode,
                            });
                        }
                    }
                }
            }
        }

        graph
    }
}
```

### Tarjan's Algorithm
```rust
// ecsdb-txn/src/deadlock.rs (continued)

#[derive(Debug)]
struct TarjanState {
    index: u32,
    lowlink: u32,
    on_stack: bool,
}

pub struct TarjanScc<'a> {
    graph: &'a WaitForGraph,
    index_counter: u32,
    stack: Vec<TransactionId>,
    state: HashMap<TransactionId, TarjanState>,
    sccs: Vec<Vec<TransactionId>>,
}

impl<'a> TarjanScc<'a> {
    pub fn new(graph: &'a WaitForGraph) -> Self {
        Self {
            graph,
            index_counter: 0,
            stack: Vec::new(),
            state: HashMap::new(),
            sccs: Vec::new(),
        }
    }

    pub fn find_cycles(mut self) -> Vec<Vec<TransactionId>> {
        for &node in &self.graph.nodes {
            if !self.state.contains_key(&node) {
                self.strongconnect(node);
            }
        }

        self.sccs
            .into_iter()
            .filter(|scc| scc.len() > 1 || self.has_self_loop(scc))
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

        for edge in self.graph.get_edges(v) {
            let w = edge.holder;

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

    fn has_self_loop(&self, scc: &[TransactionId]) -> bool {
        if scc.len() != 1 {
            return false;
        }
        let v = scc[0];
        self.graph
            .get_edges(v)
            .iter()
            .any(|e| e.holder == v)
    }
}
```

### Deadlock Detector
```rust
// ecsdb-txn/src/deadlock.rs (continued)

use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VictimSelectionPolicy {
    Youngest,
    Oldest,
    LeastWork,
    MostLocks,
    Random,
}

#[derive(Debug, Clone)]
pub struct DeadlockCycle {
    pub transactions: Vec<TransactionId>,
    pub edges: Vec<WaitForEdge>,
    pub detected_at: Instant,
}

#[derive(Debug)]
pub struct DeadlockDetector {
    policy: VictimSelectionPolicy,
    stats: DeadlockStats,
}

#[derive(Debug, Default)]
pub struct DeadlockStats {
    pub checks_performed: AtomicU64,
    pub deadlocks_found: AtomicU64,
    pub victims_selected: AtomicU64,
    pub check_duration_ns: AtomicU64,
}

impl DeadlockDetector {
    pub fn new(policy: VictimSelectionPolicy) -> Self {
        Self {
            policy,
            stats: DeadlockStats::default(),
        }
    }

    pub fn with_policy(mut self, policy: VictimSelectionPolicy) -> Self {
        self.policy = policy;
        self
    }

    pub fn detect(&self, manager: &LockManager) -> Vec<DeadlockCycle> {
        let start = Instant::now();
        self.stats.checks_performed.fetch_add(1, Ordering::Relaxed);

        let graph = WaitForGraph::build_from_lock_manager(manager);

        if graph.node_count() == 0 {
            return Vec::new();
        }

        let tarjan = TarjanScc::new(&graph);
        let sccs = tarjan.find_cycles();

        let cycles: Vec<_> = sccs
            .into_iter()
            .map(|scc| {
                let edges = scc
                    .iter()
                    .flat_map(|&txn| graph.get_edges(txn).iter().cloned())
                    .filter(|e| scc.contains(&e.holder))
                    .collect();

                DeadlockCycle {
                    transactions: scc,
                    edges,
                    detected_at: Instant::now(),
                }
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

    pub fn select_victim(&self, cycle: &DeadlockCycle) -> TransactionId {
        self.stats.victims_selected.fetch_add(1, Ordering::Relaxed);

        match self.policy {
            VictimSelectionPolicy::Youngest => {
                *cycle.transactions.iter().max().unwrap()
            }
            VictimSelectionPolicy::Oldest => {
                *cycle.transactions.iter().min().unwrap()
            }
            VictimSelectionPolicy::LeastWork => {
                *cycle.transactions.iter().max().unwrap()
            }
            VictimSelectionPolicy::MostLocks => {
                let mut lock_counts: HashMap<TransactionId, usize> = HashMap::new();
                for edge in &cycle.edges {
                    *lock_counts.entry(edge.holder).or_default() += 1;
                }
                *lock_counts
                    .iter()
                    .max_by_key(|(_, &count)| count)
                    .map(|(txn, _)| txn)
                    .unwrap_or(&cycle.transactions[0])
            }
            VictimSelectionPolicy::Random => {
                use std::collections::hash_map::DefaultHasher;
                use std::hash::{Hash, Hasher};

                let mut hasher = DefaultHasher::new();
                Instant::now().hash(&mut hasher);
                let index = (hasher.finish() as usize) % cycle.transactions.len();
                cycle.transactions[index]
            }
        }
    }

    pub fn detect_and_resolve(
        &self,
        manager: &LockManager,
    ) -> Vec<TransactionId> {
        let cycles = self.detect(manager);
        cycles
            .iter()
            .map(|cycle| self.select_victim(cycle))
            .collect()
    }

    pub fn stats(&self) -> &DeadlockStats {
        &self.stats
    }
}

impl Default for DeadlockDetector {
    fn default() -> Self {
        Self::new(VictimSelectionPolicy::Youngest)
    }
}
```

### Background Deadlock Detection
```rust
// ecsdb-txn/src/deadlock.rs (continued)

use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use parking_lot::RwLock;

pub struct BackgroundDeadlockDetector {
    detector: Arc<DeadlockDetector>,
    manager: Arc<LockManager>,
    interval: Duration,
    running: Arc<std::sync::atomic::AtomicBool>,
    victims: Arc<RwLock<Vec<TransactionId>>>,
    handle: Option<JoinHandle<()>>,
}

impl BackgroundDeadlockDetector {
    pub fn new(
        manager: Arc<LockManager>,
        policy: VictimSelectionPolicy,
        interval: Duration,
    ) -> Self {
        Self {
            detector: Arc::new(DeadlockDetector::new(policy)),
            manager,
            interval,
            running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            victims: Arc::new(RwLock::new(Vec::new())),
            handle: None,
        }
    }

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

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);

        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    pub fn take_victims(&self) -> Vec<TransactionId> {
        std::mem::take(&mut *self.victims.write())
    }

    pub fn is_victim(&self, txn_id: TransactionId) -> bool {
        self.victims.read().contains(&txn_id)
    }

    pub fn stats(&self) -> &DeadlockStats {
        self.detector.stats()
    }
}

impl Drop for BackgroundDeadlockDetector {
    fn drop(&mut self) {
        self.stop();
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/src/deadlock.rs` | Create | Deadlock detection implementation |
| `ecsdb-txn/src/lib.rs` | Modify | Add deadlock module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn make_txn(seq: u64) -> TransactionId {
        TransactionId::from_parts(1, seq)
    }

    #[test]
    fn test_wait_for_graph() {
        let mut graph = WaitForGraph::new();

        graph.add_edge(WaitForEdge {
            waiter: make_txn(1),
            holder: make_txn(2),
            resource: LockResource::entity(Uuid::new_v4()),
            waiter_mode: LockMode::Exclusive,
            holder_mode: LockMode::Exclusive,
        });

        assert_eq!(graph.node_count(), 2);
        assert_eq!(graph.edge_count(), 1);
    }

    #[test]
    fn test_simple_cycle_detection() {
        let mut graph = WaitForGraph::new();
        let resource = LockResource::entity(Uuid::new_v4());

        graph.add_edge(WaitForEdge {
            waiter: make_txn(1),
            holder: make_txn(2),
            resource: resource.clone(),
            waiter_mode: LockMode::Exclusive,
            holder_mode: LockMode::Exclusive,
        });

        graph.add_edge(WaitForEdge {
            waiter: make_txn(2),
            holder: make_txn(1),
            resource,
            waiter_mode: LockMode::Exclusive,
            holder_mode: LockMode::Exclusive,
        });

        let tarjan = TarjanScc::new(&graph);
        let cycles = tarjan.find_cycles();

        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].len(), 2);
    }

    #[test]
    fn test_no_cycle() {
        let mut graph = WaitForGraph::new();
        let resource = LockResource::entity(Uuid::new_v4());

        graph.add_edge(WaitForEdge {
            waiter: make_txn(1),
            holder: make_txn(2),
            resource: resource.clone(),
            waiter_mode: LockMode::Exclusive,
            holder_mode: LockMode::Exclusive,
        });

        graph.add_edge(WaitForEdge {
            waiter: make_txn(2),
            holder: make_txn(3),
            resource,
            waiter_mode: LockMode::Exclusive,
            holder_mode: LockMode::Exclusive,
        });

        let tarjan = TarjanScc::new(&graph);
        let cycles = tarjan.find_cycles();

        assert!(cycles.is_empty());
    }

    #[test]
    fn test_victim_selection_youngest() {
        let detector = DeadlockDetector::new(VictimSelectionPolicy::Youngest);

        let cycle = DeadlockCycle {
            transactions: vec![make_txn(100), make_txn(200), make_txn(150)],
            edges: vec![],
            detected_at: Instant::now(),
        };

        let victim = detector.select_victim(&cycle);
        assert_eq!(victim, make_txn(200));
    }

    #[test]
    fn test_complex_cycle() {
        let mut graph = WaitForGraph::new();
        let resource = LockResource::entity(Uuid::new_v4());

        graph.add_edge(WaitForEdge {
            waiter: make_txn(1),
            holder: make_txn(2),
            resource: resource.clone(),
            waiter_mode: LockMode::Exclusive,
            holder_mode: LockMode::Exclusive,
        });
        graph.add_edge(WaitForEdge {
            waiter: make_txn(2),
            holder: make_txn(3),
            resource: resource.clone(),
            waiter_mode: LockMode::Exclusive,
            holder_mode: LockMode::Exclusive,
        });
        graph.add_edge(WaitForEdge {
            waiter: make_txn(3),
            holder: make_txn(1),
            resource,
            waiter_mode: LockMode::Exclusive,
            holder_mode: LockMode::Exclusive,
        });

        let tarjan = TarjanScc::new(&graph);
        let cycles = tarjan.find_cycles();

        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].len(), 3);
    }
}
```

## Performance Considerations
- Tarjan's algorithm runs in O(V + E) time
- Graph construction scans all partitions (parallelizable)
- Background detection avoids blocking transaction operations
- Victim selection policies balance fairness and efficiency

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Cycle detection verified with various graph topologies
- [ ] Background detector tested
- [ ] Documentation added for public types
