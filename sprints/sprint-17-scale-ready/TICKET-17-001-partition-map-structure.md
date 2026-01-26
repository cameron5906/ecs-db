# TICKET-17-001: PartitionMap Structure

## Summary
Implement the core `PartitionMap` data structure that manages virtual partitions and their mapping to physical nodes. This foundational structure enables horizontal scaling by abstracting partition placement.

## Priority
High

## Estimated Effort
3 story points

## Technical Details

### Core Structures

```rust
use std::collections::HashMap;
use std::sync::Arc;
use parking_lot::RwLock;

/// Unique identifier for a virtual partition
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PartitionId(pub u32);

/// Unique identifier for a physical node
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NodeId(pub String);

impl NodeId {
    pub fn local() -> Self {
        NodeId("local".to_string())
    }

    pub fn new(id: impl Into<String>) -> Self {
        NodeId(id.into())
    }
}

/// Configuration for a single partition
#[derive(Debug, Clone)]
pub struct PartitionConfig {
    pub id: PartitionId,
    pub primary_node: NodeId,
    pub replica_nodes: Vec<NodeId>,
    pub state: PartitionState,
}

/// State of a partition for migration/rebalancing
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartitionState {
    Active,
    Migrating { target: NodeId },
    ReadOnly,
    Offline,
}

/// The main partition map structure
pub struct PartitionMap {
    /// Total number of virtual partitions (fixed at creation)
    num_partitions: u32,

    /// Mapping from partition ID to its configuration
    partitions: HashMap<PartitionId, PartitionConfig>,

    /// Reverse mapping: node -> partitions it owns
    node_to_partitions: HashMap<NodeId, Vec<PartitionId>>,

    /// Version number for cache invalidation
    version: u64,
}

impl PartitionMap {
    /// Create a new partition map with specified number of virtual partitions
    pub fn new(num_partitions: u32) -> Self {
        Self {
            num_partitions,
            partitions: HashMap::with_capacity(num_partitions as usize),
            node_to_partitions: HashMap::new(),
            version: 0,
        }
    }

    /// Initialize all partitions on a single local node (standalone mode)
    pub fn initialize_standalone(&mut self) {
        let local_node = NodeId::local();
        let mut local_partitions = Vec::with_capacity(self.num_partitions as usize);

        for i in 0..self.num_partitions {
            let partition_id = PartitionId(i);
            local_partitions.push(partition_id);

            self.partitions.insert(partition_id, PartitionConfig {
                id: partition_id,
                primary_node: local_node.clone(),
                replica_nodes: Vec::new(),
                state: PartitionState::Active,
            });
        }

        self.node_to_partitions.insert(local_node, local_partitions);
        self.version += 1;
    }

    /// Get the node responsible for a partition
    pub fn get_primary_node(&self, partition_id: PartitionId) -> Option<&NodeId> {
        self.partitions.get(&partition_id).map(|c| &c.primary_node)
    }

    /// Get all partitions owned by a node
    pub fn get_node_partitions(&self, node_id: &NodeId) -> &[PartitionId] {
        self.node_to_partitions
            .get(node_id)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// Calculate partition ID from an entity ID hash
    pub fn partition_for_hash(&self, hash: u64) -> PartitionId {
        PartitionId((hash % self.num_partitions as u64) as u32)
    }

    /// Get partition configuration
    pub fn get_partition(&self, partition_id: PartitionId) -> Option<&PartitionConfig> {
        self.partitions.get(&partition_id)
    }

    /// Reassign a partition to a new node
    pub fn reassign_partition(
        &mut self,
        partition_id: PartitionId,
        new_primary: NodeId,
    ) -> Result<(), PartitionMapError> {
        let config = self.partitions.get_mut(&partition_id)
            .ok_or(PartitionMapError::PartitionNotFound(partition_id))?;

        let old_primary = config.primary_node.clone();

        // Remove from old node's list
        if let Some(partitions) = self.node_to_partitions.get_mut(&old_primary) {
            partitions.retain(|&p| p != partition_id);
        }

        // Add to new node's list
        self.node_to_partitions
            .entry(new_primary.clone())
            .or_default()
            .push(partition_id);

        config.primary_node = new_primary;
        self.version += 1;

        Ok(())
    }

    /// Get current version for cache invalidation
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Get total number of partitions
    pub fn num_partitions(&self) -> u32 {
        self.num_partitions
    }

    /// Iterate over all partitions
    pub fn iter_partitions(&self) -> impl Iterator<Item = &PartitionConfig> {
        self.partitions.values()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PartitionMapError {
    #[error("Partition {0:?} not found")]
    PartitionNotFound(PartitionId),

    #[error("Node {0:?} not found")]
    NodeNotFound(NodeId),

    #[error("Partition {0:?} is not in a valid state for this operation")]
    InvalidPartitionState(PartitionId),
}

/// Thread-safe wrapper for PartitionMap
pub type SharedPartitionMap = Arc<RwLock<PartitionMap>>;

pub fn create_shared_partition_map(num_partitions: u32) -> SharedPartitionMap {
    Arc::new(RwLock::new(PartitionMap::new(num_partitions)))
}
```

### Recommended Partition Count

```rust
/// Recommended default: 256 virtual partitions
/// - Enough granularity for rebalancing across many nodes
/// - Small enough to avoid excessive metadata overhead
/// - Power of 2 for efficient modulo via bitwise AND
pub const DEFAULT_NUM_PARTITIONS: u32 = 256;

/// For very large clusters, use 1024 partitions
pub const LARGE_CLUSTER_PARTITIONS: u32 = 1024;
```

## Acceptance Criteria
- [ ] `PartitionMap` struct with configurable number of virtual partitions
- [ ] `PartitionId` and `NodeId` types with proper hashing
- [ ] Standalone initialization assigns all partitions to local node
- [ ] `partition_for_hash()` consistently maps hashes to partitions
- [ ] `reassign_partition()` updates both mappings atomically
- [ ] Thread-safe wrapper via `Arc<RwLock<PartitionMap>>`
- [ ] Version tracking for cache invalidation
- [ ] Unit tests for partition assignment and reassignment

## Dependencies
- None (foundational structure)

## Blocked By
- None

## Notes
- Virtual partitions remain fixed; only node assignments change
- 256 partitions is a good default for clusters up to 64 nodes
- Version number enables clients to invalidate stale partition caches
