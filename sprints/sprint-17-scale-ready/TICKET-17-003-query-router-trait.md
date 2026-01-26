# TICKET-17-003: QueryRouter Trait

## Summary
Define the `QueryRouter` trait that determines how queries are routed to partitions. This abstraction enables swapping between local and distributed query execution strategies.

## Priority
High

## Estimated Effort
3 story points

## Technical Details

### Query Plan Types

```rust
use std::collections::HashSet;

/// Describes how a query should be executed across partitions
#[derive(Debug, Clone)]
pub enum QueryPlan {
    /// Execute entirely on local node
    Local,

    /// Execute on a single specific partition
    SinglePartition {
        partition_id: PartitionId,
        node_id: NodeId,
    },

    /// Scatter to multiple partitions, then gather results
    ScatterGather {
        /// Partitions to query
        partitions: Vec<PartitionTarget>,
        /// How to combine results
        merge_strategy: MergeStrategy,
    },

    /// Query requires coordination across all partitions
    GlobalQuery {
        /// All partitions that must participate
        partitions: Vec<PartitionTarget>,
        /// Coordination type
        coordination: CoordinationType,
    },
}

/// Target partition with routing information
#[derive(Debug, Clone)]
pub struct PartitionTarget {
    pub partition_id: PartitionId,
    pub primary_node: NodeId,
    pub replica_nodes: Vec<NodeId>,
}

/// Strategy for merging results from multiple partitions
#[derive(Debug, Clone)]
pub enum MergeStrategy {
    /// Simply concatenate all results
    Concat,

    /// Union and deduplicate by entity ID
    UnionById,

    /// Sort merged results
    SortBy {
        field: String,
        ascending: bool,
    },

    /// Aggregate results
    Aggregate {
        aggregation: AggregationType,
    },

    /// Take first N results after merging
    Limit {
        count: usize,
        inner: Box<MergeStrategy>,
    },
}

/// Aggregation types for distributed queries
#[derive(Debug, Clone)]
pub enum AggregationType {
    Count,
    Sum { field: String },
    Min { field: String },
    Max { field: String },
    Avg { field: String },
}

/// Coordination requirements for global queries
#[derive(Debug, Clone)]
pub enum CoordinationType {
    /// Read-only, can use any replica
    ReadAny,
    /// Must read from primary for consistency
    ReadPrimary,
    /// Requires distributed transaction
    Transactional,
}
```

### QueryRouter Trait

```rust
use async_trait::async_trait;

/// Context provided to the router for making routing decisions
#[derive(Debug, Clone)]
pub struct RoutingContext {
    /// The query being routed
    pub query: QuerySpec,

    /// Entity IDs explicitly referenced (if known)
    pub target_entities: Option<Vec<EntityId>>,

    /// Partition hints from the query
    pub partition_hints: Vec<PartitionId>,

    /// Transaction context if within a transaction
    pub transaction_id: Option<TransactionId>,

    /// Consistency requirements
    pub consistency: ConsistencyLevel,
}

/// Query specification for routing decisions
#[derive(Debug, Clone)]
pub enum QuerySpec {
    /// Point lookup by entity ID
    GetEntity {
        entity_id: EntityId,
    },

    /// Query entities with archetype filter
    QueryArchetype {
        archetype_filter: ArchetypeFilter,
        component_filter: Option<ComponentFilter>,
    },

    /// Query with component predicates
    QueryComponents {
        required_components: Vec<ComponentTypeId>,
        predicates: Vec<Predicate>,
    },

    /// Aggregate query
    Aggregate {
        aggregation: AggregationType,
        filter: Option<ArchetypeFilter>,
    },

    /// Count entities
    Count {
        filter: Option<ArchetypeFilter>,
    },
}

/// Consistency level for queries
#[derive(Debug, Clone, Copy, Default)]
pub enum ConsistencyLevel {
    /// Read from any replica (fastest, may be stale)
    ReadAny,

    /// Read from primary (consistent)
    #[default]
    ReadPrimary,

    /// Linearizable read (slowest, strongest)
    Linearizable,
}

/// The main query router trait
#[async_trait]
pub trait QueryRouter: Send + Sync {
    /// Route a query to determine its execution plan
    fn route(&self, context: &RoutingContext) -> Result<QueryPlan, RoutingError>;

    /// Get the partition for a specific entity ID
    fn partition_for_entity(&self, entity_id: EntityId) -> PartitionId;

    /// Get all partitions that might contain entities matching a filter
    fn partitions_for_filter(
        &self,
        filter: &ArchetypeFilter,
    ) -> Vec<PartitionId>;

    /// Check if a query can be executed locally
    fn is_local(&self, plan: &QueryPlan) -> bool;

    /// Get routing statistics
    fn stats(&self) -> RouterStats;
}

#[derive(Debug, thiserror::Error)]
pub enum RoutingError {
    #[error("No partition found for entity {0:?}")]
    NoPartitionFound(EntityId),

    #[error("Partition {0:?} is unavailable")]
    PartitionUnavailable(PartitionId),

    #[error("Query requires unavailable nodes: {0:?}")]
    NodesUnavailable(Vec<NodeId>),

    #[error("Cross-partition query not supported: {0}")]
    CrossPartitionNotSupported(String),

    #[error("Invalid query: {0}")]
    InvalidQuery(String),
}

/// Router statistics for monitoring
#[derive(Debug, Default, Clone)]
pub struct RouterStats {
    pub local_queries: u64,
    pub single_partition_queries: u64,
    pub scatter_gather_queries: u64,
    pub global_queries: u64,
    pub routing_errors: u64,
}
```

### Helper Functions

```rust
impl QueryPlan {
    /// Check if this plan executes entirely locally
    pub fn is_local(&self) -> bool {
        matches!(self, QueryPlan::Local)
    }

    /// Get all nodes involved in this plan
    pub fn involved_nodes(&self) -> HashSet<NodeId> {
        match self {
            QueryPlan::Local => {
                let mut set = HashSet::new();
                set.insert(NodeId::local());
                set
            }
            QueryPlan::SinglePartition { node_id, .. } => {
                let mut set = HashSet::new();
                set.insert(node_id.clone());
                set
            }
            QueryPlan::ScatterGather { partitions, .. } |
            QueryPlan::GlobalQuery { partitions, .. } => {
                partitions.iter()
                    .map(|p| p.primary_node.clone())
                    .collect()
            }
        }
    }

    /// Get all partitions involved in this plan
    pub fn involved_partitions(&self) -> Vec<PartitionId> {
        match self {
            QueryPlan::Local => Vec::new(),
            QueryPlan::SinglePartition { partition_id, .. } => {
                vec![*partition_id]
            }
            QueryPlan::ScatterGather { partitions, .. } |
            QueryPlan::GlobalQuery { partitions, .. } => {
                partitions.iter()
                    .map(|p| p.partition_id)
                    .collect()
            }
        }
    }
}

impl RoutingContext {
    /// Create context for a simple entity lookup
    pub fn for_entity(entity_id: EntityId) -> Self {
        Self {
            query: QuerySpec::GetEntity { entity_id },
            target_entities: Some(vec![entity_id]),
            partition_hints: Vec::new(),
            transaction_id: None,
            consistency: ConsistencyLevel::default(),
        }
    }

    /// Create context for an archetype query
    pub fn for_archetype_query(filter: ArchetypeFilter) -> Self {
        Self {
            query: QuerySpec::QueryArchetype {
                archetype_filter: filter,
                component_filter: None,
            },
            target_entities: None,
            partition_hints: Vec::new(),
            transaction_id: None,
            consistency: ConsistencyLevel::default(),
        }
    }

    /// Set transaction context
    pub fn with_transaction(mut self, txn_id: TransactionId) -> Self {
        self.transaction_id = Some(txn_id);
        self
    }

    /// Set consistency level
    pub fn with_consistency(mut self, level: ConsistencyLevel) -> Self {
        self.consistency = level;
        self
    }
}
```

## Acceptance Criteria
- [ ] `QueryRouter` trait with `route()` method
- [ ] `QueryPlan` enum covering Local, SinglePartition, ScatterGather, GlobalQuery
- [ ] `RoutingContext` with query spec, entity hints, and consistency level
- [ ] `MergeStrategy` for combining distributed results
- [ ] `ConsistencyLevel` enum (ReadAny, ReadPrimary, Linearizable)
- [ ] Helper methods on QueryPlan for node/partition enumeration
- [ ] `RouterStats` for monitoring routing decisions
- [ ] Comprehensive error types for routing failures

## Dependencies
- TICKET-17-001: PartitionMap Structure

## Blocked By
- TICKET-17-001

## Notes
- Trait enables both local and distributed implementations
- MergeStrategy supports common distributed query patterns
- ConsistencyLevel allows trading latency for consistency
- Stats help identify optimization opportunities
