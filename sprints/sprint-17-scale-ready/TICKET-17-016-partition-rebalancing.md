# TICKET-17-016: Partition Rebalancing

## Metadata
- **Sprint:** 17
- **Priority:** P1
- **Complexity:** XL
- **Depends On:** TICKET-17-001, TICKET-17-002, TICKET-17-003, TICKET-17-009
- **Blocks:** None

## Description
Implement partition rebalancing to redistribute data when partitions become unbalanced or when nodes are added/removed. This is critical for maintaining performance and enabling horizontal scaling. Rebalancing must be online (no downtime) and minimize data movement.

## Acceptance Criteria
- [ ] Detect partition imbalance via metrics
- [ ] Calculate optimal partition distribution
- [ ] Online data migration between partitions
- [ ] Maintain read/write availability during rebalancing
- [ ] Minimize data movement (incremental rebalancing)
- [ ] Support adding new nodes
- [ ] Support removing nodes gracefully
- [ ] Progress tracking and cancellation
- [ ] Consistent routing during migration

## Technical Details

### Rebalancing Manager

```rust
pub struct RebalancingManager {
    partition_map: Arc<RwLock<PartitionMap>>,
    storage: Arc<Storage>,
    config: RebalancingConfig,
    state: RwLock<RebalancingState>,
}

#[derive(Clone)]
pub struct RebalancingConfig {
    pub imbalance_threshold: f64,
    pub min_partition_size: usize,
    pub max_concurrent_migrations: usize,
    pub migration_batch_size: usize,
    pub migration_rate_limit: Option<usize>,
    pub check_interval: Duration,
}

impl Default for RebalancingConfig {
    fn default() -> Self {
        Self {
            imbalance_threshold: 0.2, // 20% imbalance triggers rebalancing
            min_partition_size: 1000,
            max_concurrent_migrations: 2,
            migration_batch_size: 100,
            migration_rate_limit: Some(1000), // entities per second
            check_interval: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone)]
pub enum RebalancingState {
    Idle,
    Analyzing,
    Planning { plan: RebalancePlan },
    Executing { plan: RebalancePlan, progress: MigrationProgress },
    Completed { stats: RebalanceStats },
    Failed { error: String },
}

impl RebalancingManager {
    pub fn new(
        partition_map: Arc<RwLock<PartitionMap>>,
        storage: Arc<Storage>,
        config: RebalancingConfig,
    ) -> Self {
        Self {
            partition_map,
            storage,
            config,
            state: RwLock::new(RebalancingState::Idle),
        }
    }

    pub async fn check_and_rebalance(&self) -> Result<Option<RebalanceStats>, RebalanceError> {
        *self.state.write() = RebalancingState::Analyzing;

        // Collect partition statistics
        let stats = self.collect_partition_stats().await?;

        // Check if rebalancing is needed
        if !self.needs_rebalancing(&stats) {
            *self.state.write() = RebalancingState::Idle;
            return Ok(None);
        }

        // Create rebalancing plan
        let plan = self.create_plan(&stats)?;
        *self.state.write() = RebalancingState::Planning { plan: plan.clone() };

        // Execute the plan
        let result = self.execute_plan(plan).await;

        match result {
            Ok(stats) => {
                *self.state.write() = RebalancingState::Completed { stats: stats.clone() };
                Ok(Some(stats))
            }
            Err(e) => {
                *self.state.write() = RebalancingState::Failed { error: e.to_string() };
                Err(e)
            }
        }
    }

    async fn collect_partition_stats(&self) -> Result<PartitionStats, RebalanceError> {
        let map = self.partition_map.read();
        let mut stats = PartitionStats::new();

        for partition_id in map.all_partition_ids() {
            let count = self.storage.count_entities_in_partition(partition_id).await?;
            let size = self.storage.partition_size_bytes(partition_id).await?;

            stats.add(partition_id, PartitionMetrics {
                entity_count: count,
                size_bytes: size,
                write_rate: self.storage.partition_write_rate(partition_id),
                read_rate: self.storage.partition_read_rate(partition_id),
            });
        }

        Ok(stats)
    }

    fn needs_rebalancing(&self, stats: &PartitionStats) -> bool {
        let sizes: Vec<_> = stats.partitions.values().map(|p| p.entity_count).collect();

        if sizes.is_empty() {
            return false;
        }

        let avg = sizes.iter().sum::<u64>() as f64 / sizes.len() as f64;
        let max_deviation = sizes.iter()
            .map(|&s| ((s as f64 - avg) / avg).abs())
            .max_by(|a, b| a.partial_cmp(b).unwrap())
            .unwrap_or(0.0);

        max_deviation > self.config.imbalance_threshold
    }

    fn create_plan(&self, stats: &PartitionStats) -> Result<RebalancePlan, RebalanceError> {
        let mut plan = RebalancePlan::new();

        // Calculate target size per partition
        let total_entities: u64 = stats.partitions.values().map(|p| p.entity_count).sum();
        let num_partitions = stats.partitions.len();
        let target_size = total_entities / num_partitions as u64;

        // Find overloaded and underloaded partitions
        let mut overloaded: Vec<_> = stats.partitions.iter()
            .filter(|(_, m)| m.entity_count > target_size + target_size / 5)
            .map(|(id, m)| (*id, m.entity_count - target_size))
            .collect();

        let mut underloaded: Vec<_> = stats.partitions.iter()
            .filter(|(_, m)| m.entity_count < target_size - target_size / 5)
            .map(|(id, m)| (*id, target_size - m.entity_count))
            .collect();

        // Sort by imbalance magnitude
        overloaded.sort_by_key(|(_, excess)| std::cmp::Reverse(*excess));
        underloaded.sort_by_key(|(_, deficit)| std::cmp::Reverse(*deficit));

        // Create migration tasks
        for (source, excess) in overloaded {
            let mut remaining = excess;

            for (target, deficit) in &mut underloaded {
                if remaining == 0 {
                    break;
                }

                let to_move = remaining.min(*deficit);
                if to_move > 0 {
                    plan.add_migration(MigrationTask {
                        source_partition: source,
                        target_partition: *target,
                        entity_count: to_move as usize,
                    });

                    remaining -= to_move;
                    *deficit -= to_move;
                }
            }
        }

        Ok(plan)
    }

    async fn execute_plan(&self, plan: RebalancePlan) -> Result<RebalanceStats, RebalanceError> {
        let mut stats = RebalanceStats::new();
        let progress = MigrationProgress::new(&plan);

        *self.state.write() = RebalancingState::Executing {
            plan: plan.clone(),
            progress: progress.clone(),
        };

        // Execute migrations with controlled concurrency
        let semaphore = Arc::new(tokio::sync::Semaphore::new(
            self.config.max_concurrent_migrations
        ));

        let mut handles = Vec::new();

        for task in plan.tasks {
            let permit = semaphore.clone().acquire_owned().await?;
            let storage = self.storage.clone();
            let partition_map = self.partition_map.clone();
            let batch_size = self.config.migration_batch_size;
            let rate_limit = self.config.migration_rate_limit;

            let handle = tokio::spawn(async move {
                let result = execute_migration(
                    storage,
                    partition_map,
                    task,
                    batch_size,
                    rate_limit,
                ).await;
                drop(permit);
                result
            });

            handles.push(handle);
        }

        // Collect results
        for handle in handles {
            let result = handle.await??;
            stats.merge(result);
        }

        Ok(stats)
    }
}
```

### Migration Execution

```rust
async fn execute_migration(
    storage: Arc<Storage>,
    partition_map: Arc<RwLock<PartitionMap>>,
    task: MigrationTask,
    batch_size: usize,
    rate_limit: Option<usize>,
) -> Result<MigrationStats, RebalanceError> {
    let mut stats = MigrationStats::new();
    let mut migrated = 0;

    let rate_limiter = rate_limit.map(|r| {
        governor::RateLimiter::direct(
            governor::Quota::per_second(std::num::NonZeroU32::new(r as u32).unwrap())
        )
    });

    while migrated < task.entity_count {
        // Get batch of entities to migrate
        let batch = storage.get_migration_batch(
            task.source_partition,
            batch_size.min(task.entity_count - migrated),
        ).await?;

        if batch.is_empty() {
            break;
        }

        // Apply rate limiting
        if let Some(ref limiter) = rate_limiter {
            for _ in 0..batch.len() {
                limiter.until_ready().await;
            }
        }

        // Phase 1: Copy data to target (dual-write period)
        storage.copy_entities_to_partition(&batch, task.target_partition).await?;

        // Phase 2: Update partition map for these entities
        {
            let mut map = partition_map.write();
            for entity in &batch {
                map.update_entity_partition(entity.id, task.target_partition);
            }
        }

        // Phase 3: Remove from source (after routing updated)
        storage.remove_entities_from_partition(&batch, task.source_partition).await?;

        migrated += batch.len();
        stats.entities_migrated += batch.len() as u64;
        stats.bytes_migrated += batch.iter().map(|e| e.size_bytes()).sum::<u64>();
    }

    Ok(stats)
}
```

### Online Migration Protocol

```rust
pub struct OnlineMigration {
    source: PartitionId,
    target: PartitionId,
    entities: HashSet<EntityId>,
    phase: MigrationPhase,
}

#[derive(Clone, Copy)]
pub enum MigrationPhase {
    Copying,
    DualWrite,
    SwitchingReads,
    Cleanup,
    Complete,
}

impl OnlineMigration {
    pub fn route_read(&self, entity_id: EntityId) -> PartitionId {
        match self.phase {
            MigrationPhase::Copying | MigrationPhase::DualWrite => self.source,
            MigrationPhase::SwitchingReads | MigrationPhase::Cleanup | MigrationPhase::Complete => {
                if self.entities.contains(&entity_id) {
                    self.target
                } else {
                    self.source
                }
            }
        }
    }

    pub fn route_write(&self, entity_id: EntityId) -> Vec<PartitionId> {
        match self.phase {
            MigrationPhase::DualWrite => {
                if self.entities.contains(&entity_id) {
                    vec![self.source, self.target]
                } else {
                    vec![self.source]
                }
            }
            MigrationPhase::SwitchingReads | MigrationPhase::Cleanup | MigrationPhase::Complete => {
                if self.entities.contains(&entity_id) {
                    vec![self.target]
                } else {
                    vec![self.source]
                }
            }
            _ => vec![self.source],
        }
    }
}
```

### Add/Remove Node Support

```rust
impl RebalancingManager {
    pub async fn add_node(&self, node_id: NodeId) -> Result<RebalanceStats, RebalanceError> {
        tracing::info!("Adding node {} to cluster", node_id);

        // Create new partitions for the node
        let new_partition_count = self.calculate_partitions_for_node();
        let new_partitions = self.create_partitions_for_node(node_id, new_partition_count).await?;

        // Update partition map
        {
            let mut map = self.partition_map.write();
            for partition in &new_partitions {
                map.add_partition(*partition, node_id);
            }
        }

        // Trigger rebalancing to populate new partitions
        self.check_and_rebalance().await?.ok_or(RebalanceError::NoRebalancingNeeded)
    }

    pub async fn remove_node(&self, node_id: NodeId) -> Result<RebalanceStats, RebalanceError> {
        tracing::info!("Removing node {} from cluster", node_id);

        // Get partitions on this node
        let partitions = {
            let map = self.partition_map.read();
            map.partitions_for_node(node_id)
        };

        // Migrate all data off this node
        let mut total_stats = RebalanceStats::new();

        for partition in partitions {
            let stats = self.evacuate_partition(partition).await?;
            total_stats.merge(stats);
        }

        // Remove partitions from map
        {
            let mut map = self.partition_map.write();
            map.remove_node(node_id);
        }

        Ok(total_stats)
    }

    async fn evacuate_partition(&self, partition: PartitionId) -> Result<MigrationStats, RebalanceError> {
        let target_partitions: Vec<_> = {
            let map = self.partition_map.read();
            map.all_partition_ids()
                .into_iter()
                .filter(|&p| p != partition)
                .collect()
        };

        // Distribute entities across remaining partitions
        let mut stats = MigrationStats::new();
        let mut target_idx = 0;

        loop {
            let batch = self.storage.get_migration_batch(partition, self.config.migration_batch_size).await?;

            if batch.is_empty() {
                break;
            }

            let target = target_partitions[target_idx % target_partitions.len()];
            target_idx += 1;

            let batch_stats = execute_migration(
                self.storage.clone(),
                self.partition_map.clone(),
                MigrationTask {
                    source_partition: partition,
                    target_partition: target,
                    entity_count: batch.len(),
                },
                self.config.migration_batch_size,
                self.config.migration_rate_limit,
            ).await?;

            stats.merge(batch_stats);
        }

        Ok(stats)
    }
}
```

### Implementation Notes
- Online rebalancing maintains availability throughout
- Dual-write phase ensures no data loss during transition
- Rate limiting prevents overwhelming the system
- Concurrent migrations bounded to limit resource usage
- Partition map updates are atomic
- Routing remains consistent during migration
- Supports both automatic and manual triggering

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/partition/rebalancing.rs` | Create | Rebalancing manager |
| `ecsdb-core/src/partition/migration.rs` | Create | Migration execution |
| `ecsdb-core/src/partition/mod.rs` | Modify | Export rebalancing |

## Testing Requirements
- [ ] Unit tests for imbalance detection
- [ ] Unit tests for plan creation
- [ ] Tests for migration execution
- [ ] Tests for online routing during migration
- [ ] Tests for add/remove node
- [ ] Integration tests with real data
- [ ] Stress tests under load

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] No data loss during rebalancing
- [ ] Reads/writes continue during rebalancing
- [ ] Documentation added
- [ ] Code reviewed
