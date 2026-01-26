# TICKET-17-002: Consistent Hashing Ring

## Summary
Implement a Ketama-style consistent hashing ring for partition-to-node mapping. This algorithm minimizes data movement when nodes are added or removed from the cluster.

## Priority
High

## Estimated Effort
5 story points

## Technical Details

### Core Implementation

```rust
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use xxhash_rust::xxh3::xxh3_64;

/// Number of virtual nodes per physical node
/// Higher values = better distribution but more memory
const VIRTUAL_NODES_PER_NODE: u32 = 150;

/// A point on the hash ring
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct RingPosition(u64);

/// Consistent hashing ring using Ketama algorithm
pub struct ConsistentHashRing {
    /// Sorted map of ring positions to node IDs
    ring: BTreeMap<RingPosition, NodeId>,

    /// Reverse mapping: node -> its virtual node positions
    node_positions: HashMap<NodeId, Vec<RingPosition>>,

    /// Number of virtual nodes per physical node
    virtual_nodes: u32,
}

impl ConsistentHashRing {
    pub fn new() -> Self {
        Self::with_virtual_nodes(VIRTUAL_NODES_PER_NODE)
    }

    pub fn with_virtual_nodes(virtual_nodes: u32) -> Self {
        Self {
            ring: BTreeMap::new(),
            node_positions: HashMap::new(),
            virtual_nodes,
        }
    }

    /// Add a node to the ring
    pub fn add_node(&mut self, node_id: NodeId) {
        if self.node_positions.contains_key(&node_id) {
            return; // Already present
        }

        let mut positions = Vec::with_capacity(self.virtual_nodes as usize);

        for i in 0..self.virtual_nodes {
            let position = self.hash_node_virtual(&node_id, i);
            positions.push(position);
            self.ring.insert(position, node_id.clone());
        }

        self.node_positions.insert(node_id, positions);
    }

    /// Remove a node from the ring
    pub fn remove_node(&mut self, node_id: &NodeId) -> bool {
        if let Some(positions) = self.node_positions.remove(node_id) {
            for position in positions {
                self.ring.remove(&position);
            }
            true
        } else {
            false
        }
    }

    /// Get the node responsible for a key
    pub fn get_node(&self, key: &[u8]) -> Option<&NodeId> {
        if self.ring.is_empty() {
            return None;
        }

        let position = self.hash_key(key);

        // Find the first node at or after this position
        self.ring
            .range(position..)
            .next()
            .or_else(|| self.ring.iter().next()) // Wrap around
            .map(|(_, node)| node)
    }

    /// Get the node responsible for a partition
    pub fn get_node_for_partition(&self, partition_id: PartitionId) -> Option<&NodeId> {
        let key = partition_id.0.to_le_bytes();
        self.get_node(&key)
    }

    /// Get N nodes for a key (for replication)
    pub fn get_nodes(&self, key: &[u8], count: usize) -> Vec<&NodeId> {
        if self.ring.is_empty() || count == 0 {
            return Vec::new();
        }

        let position = self.hash_key(key);
        let mut result = Vec::with_capacity(count);
        let mut seen = HashSet::new();

        // Start from position and walk clockwise
        let iter = self.ring
            .range(position..)
            .chain(self.ring.iter());

        for (_, node) in iter {
            if seen.insert(node) {
                result.push(node);
                if result.len() >= count {
                    break;
                }
            }
        }

        result
    }

    /// Calculate which partitions would move when adding a node
    pub fn calculate_migration_plan(
        &self,
        new_node: &NodeId,
        partition_map: &PartitionMap,
    ) -> Vec<(PartitionId, NodeId, NodeId)> {
        let mut migrations = Vec::new();
        let mut simulated_ring = self.clone();
        simulated_ring.add_node(new_node.clone());

        for partition_id in 0..partition_map.num_partitions() {
            let partition = PartitionId(partition_id);
            let key = partition_id.to_le_bytes();

            let current = self.get_node(&key);
            let new = simulated_ring.get_node(&key);

            if let (Some(from), Some(to)) = (current, new) {
                if from != to {
                    migrations.push((partition, from.clone(), to.clone()));
                }
            }
        }

        migrations
    }

    /// Hash a key to a ring position
    fn hash_key(&self, key: &[u8]) -> RingPosition {
        RingPosition(xxh3_64(key))
    }

    /// Hash a node's virtual node to a ring position
    fn hash_node_virtual(&self, node_id: &NodeId, virtual_index: u32) -> RingPosition {
        let mut hasher_input = Vec::new();
        hasher_input.extend_from_slice(node_id.0.as_bytes());
        hasher_input.extend_from_slice(&virtual_index.to_le_bytes());
        RingPosition(xxh3_64(&hasher_input))
    }

    /// Get statistics about the ring distribution
    pub fn distribution_stats(&self, num_partitions: u32) -> RingStats {
        let mut node_counts: HashMap<&NodeId, u32> = HashMap::new();

        for partition_id in 0..num_partitions {
            let key = partition_id.to_le_bytes();
            if let Some(node) = self.get_node(&key) {
                *node_counts.entry(node).or_default() += 1;
            }
        }

        let counts: Vec<u32> = node_counts.values().copied().collect();
        let num_nodes = counts.len();

        if num_nodes == 0 {
            return RingStats::default();
        }

        let expected = num_partitions as f64 / num_nodes as f64;
        let min = counts.iter().copied().min().unwrap_or(0);
        let max = counts.iter().copied().max().unwrap_or(0);
        let variance: f64 = counts.iter()
            .map(|&c| (c as f64 - expected).powi(2))
            .sum::<f64>() / num_nodes as f64;

        RingStats {
            num_nodes,
            min_partitions: min,
            max_partitions: max,
            expected_partitions: expected,
            std_deviation: variance.sqrt(),
        }
    }
}

impl Clone for ConsistentHashRing {
    fn clone(&self) -> Self {
        Self {
            ring: self.ring.clone(),
            node_positions: self.node_positions.clone(),
            virtual_nodes: self.virtual_nodes,
        }
    }
}

#[derive(Debug, Default)]
pub struct RingStats {
    pub num_nodes: usize,
    pub min_partitions: u32,
    pub max_partitions: u32,
    pub expected_partitions: f64,
    pub std_deviation: f64,
}

impl RingStats {
    /// Check if distribution is acceptable (std dev < 10% of expected)
    pub fn is_balanced(&self) -> bool {
        self.std_deviation < self.expected_partitions * 0.1
    }
}
```

### Integration with PartitionMap

```rust
impl PartitionMap {
    /// Rebalance partitions using consistent hashing
    pub fn rebalance_with_ring(&mut self, ring: &ConsistentHashRing) {
        for partition_id in 0..self.num_partitions {
            let partition = PartitionId(partition_id);
            let key = partition_id.to_le_bytes();

            if let Some(node) = ring.get_node(&key) {
                if let Some(config) = self.partitions.get(&partition) {
                    if &config.primary_node != node {
                        let _ = self.reassign_partition(partition, node.clone());
                    }
                }
            }
        }
    }
}
```

## Acceptance Criteria
- [ ] Ketama-style consistent hashing with configurable virtual nodes
- [ ] 150 virtual nodes per physical node by default
- [ ] `add_node()` and `remove_node()` operations
- [ ] `get_node()` returns responsible node for any key
- [ ] `get_nodes()` returns N nodes for replication
- [ ] `calculate_migration_plan()` shows partition movements
- [ ] Distribution stats show standard deviation < 10% of expected
- [ ] Adding/removing nodes only moves ~1/N of partitions
- [ ] Unit tests verifying minimal data movement

## Dependencies
- TICKET-17-001: PartitionMap Structure

## Blocked By
- TICKET-17-001

## Notes
- Ketama algorithm from memcached provides excellent distribution
- 150 virtual nodes balances distribution vs memory overhead
- xxhash provides fast, high-quality hashing
- BTreeMap enables efficient clockwise traversal
