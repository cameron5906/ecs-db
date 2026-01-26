# TICKET-12-004: Checkpoint Creation

## Metadata
- **Sprint:** 12
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-12-002, TICKET-12-003
- **Blocks:** TICKET-12-006, TICKET-12-007

## Description
Implement automatic checkpoint creation triggered on entity changes with configurable frequency controls. The system captures entity state at modification time, enabling temporal queries without requiring explicit user intervention.

## Acceptance Criteria
- [ ] Automatic checkpoint on entity modification
- [ ] Configurable checkpoint frequency (time-based, change-count)
- [ ] Batched checkpoint creation for efficiency
- [ ] Integration with transaction commit
- [ ] Skip unchanged entities optimization
- [ ] Checkpoint creation statistics

## Technical Details

### Checkpoint Trigger Configuration
```rust
// ecsdb-temporal/src/checkpoint/trigger.rs

use crate::Timestamp;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct CheckpointTriggerConfig {
    pub mode: TriggerMode,
    pub min_interval: Duration,
    pub max_changes_before_checkpoint: usize,
    pub batch_size: usize,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerMode {
    OnEveryChange,
    TimeInterval,
    ChangeCount,
    Hybrid,
}

impl Default for CheckpointTriggerConfig {
    fn default() -> Self {
        Self {
            mode: TriggerMode::OnEveryChange,
            min_interval: Duration::from_millis(100),
            max_changes_before_checkpoint: 100,
            batch_size: 1000,
            enabled: true,
        }
    }
}

impl CheckpointTriggerConfig {
    pub fn on_every_change() -> Self {
        Self {
            mode: TriggerMode::OnEveryChange,
            ..Default::default()
        }
    }

    pub fn time_interval(interval: Duration) -> Self {
        Self {
            mode: TriggerMode::TimeInterval,
            min_interval: interval,
            ..Default::default()
        }
    }

    pub fn change_count(count: usize) -> Self {
        Self {
            mode: TriggerMode::ChangeCount,
            max_changes_before_checkpoint: count,
            ..Default::default()
        }
    }

    pub fn hybrid(interval: Duration, count: usize) -> Self {
        Self {
            mode: TriggerMode::Hybrid,
            min_interval: interval,
            max_changes_before_checkpoint: count,
            ..Default::default()
        }
    }
}
```

### Entity Change Tracker
```rust
// ecsdb-temporal/src/checkpoint/tracker.rs

use crate::Timestamp;
use hashbrown::HashMap;
use parking_lot::RwLock;
use std::time::Instant;
use uuid::Uuid;

#[derive(Debug)]
pub struct EntityChangeTracker {
    pending_changes: RwLock<HashMap<Uuid, PendingChange>>,
    last_checkpoint: RwLock<HashMap<Uuid, CheckpointInfo>>,
}

#[derive(Debug, Clone)]
pub struct PendingChange {
    pub entity_id: Uuid,
    pub modified_components: Vec<String>,
    pub first_change_at: Instant,
    pub change_count: usize,
    pub transaction_id: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct CheckpointInfo {
    pub timestamp: Timestamp,
    pub checkpoint_id: u64,
    pub created_at: Instant,
}

impl EntityChangeTracker {
    pub fn new() -> Self {
        Self {
            pending_changes: RwLock::new(HashMap::new()),
            last_checkpoint: RwLock::new(HashMap::new()),
        }
    }

    pub fn record_change(
        &self,
        entity_id: Uuid,
        component: String,
        transaction_id: Option<u64>,
    ) {
        let mut pending = self.pending_changes.write();

        pending
            .entry(entity_id)
            .and_modify(|change| {
                if !change.modified_components.contains(&component) {
                    change.modified_components.push(component.clone());
                }
                change.change_count += 1;
            })
            .or_insert_with(|| PendingChange {
                entity_id,
                modified_components: vec![component],
                first_change_at: Instant::now(),
                change_count: 1,
                transaction_id,
            });
    }

    pub fn take_pending(&self, entity_id: Uuid) -> Option<PendingChange> {
        self.pending_changes.write().remove(&entity_id)
    }

    pub fn take_all_pending(&self) -> Vec<PendingChange> {
        std::mem::take(&mut *self.pending_changes.write())
            .into_values()
            .collect()
    }

    pub fn record_checkpoint(&self, entity_id: Uuid, info: CheckpointInfo) {
        self.last_checkpoint.write().insert(entity_id, info);
    }

    pub fn last_checkpoint(&self, entity_id: Uuid) -> Option<CheckpointInfo> {
        self.last_checkpoint.read().get(&entity_id).cloned()
    }

    pub fn pending_count(&self) -> usize {
        self.pending_changes.read().len()
    }

    pub fn entities_with_pending(&self) -> Vec<Uuid> {
        self.pending_changes.read().keys().copied().collect()
    }
}

impl Default for EntityChangeTracker {
    fn default() -> Self {
        Self::new()
    }
}
```

### Checkpoint Creator
```rust
// ecsdb-temporal/src/checkpoint/creator.rs

use super::tracker::{EntityChangeTracker, PendingChange, CheckpointInfo};
use super::trigger::CheckpointTriggerConfig;
use crate::checkpoint::{Checkpoint, CheckpointBuilder, CheckpointReason};
use crate::error::{TemporalError, TemporalResult};
use crate::storage::CheckpointStorage;
use crate::Timestamp;
use parking_lot::RwLock;
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

pub trait EntityStateProvider: Send + Sync {
    fn get_entity_state(&self, entity_id: Uuid) -> Option<BTreeMap<String, JsonValue>>;
    fn get_entity_relationships(&self, entity_id: Uuid) -> Vec<(String, Uuid, bool)>;
}

pub struct CheckpointCreator {
    storage: Arc<CheckpointStorage>,
    tracker: EntityChangeTracker,
    config: CheckpointTriggerConfig,
    stats: CheckpointCreatorStats,
}

#[derive(Debug, Default)]
pub struct CheckpointCreatorStats {
    pub checkpoints_created: AtomicU64,
    pub entities_tracked: AtomicU64,
    pub skipped_unchanged: AtomicU64,
    pub batch_creates: AtomicU64,
}

impl CheckpointCreator {
    pub fn new(storage: Arc<CheckpointStorage>, config: CheckpointTriggerConfig) -> Self {
        Self {
            storage,
            tracker: EntityChangeTracker::new(),
            config,
            stats: CheckpointCreatorStats::default(),
        }
    }

    pub fn on_entity_change(
        &self,
        entity_id: Uuid,
        component: String,
        transaction_id: Option<u64>,
    ) {
        if !self.config.enabled {
            return;
        }

        self.tracker.record_change(entity_id, component, transaction_id);
        self.stats.entities_tracked.fetch_add(1, Ordering::Relaxed);
    }

    pub fn should_checkpoint(&self, entity_id: Uuid) -> bool {
        if !self.config.enabled {
            return false;
        }

        let pending = match self.tracker.pending_changes.read().get(&entity_id) {
            Some(p) => p.clone(),
            None => return false,
        };

        match self.config.mode {
            TriggerMode::OnEveryChange => true,
            TriggerMode::TimeInterval => {
                pending.first_change_at.elapsed() >= self.config.min_interval
            }
            TriggerMode::ChangeCount => {
                pending.change_count >= self.config.max_changes_before_checkpoint
            }
            TriggerMode::Hybrid => {
                pending.first_change_at.elapsed() >= self.config.min_interval
                    || pending.change_count >= self.config.max_changes_before_checkpoint
            }
        }
    }

    pub fn create_checkpoint<P: EntityStateProvider>(
        &self,
        entity_id: Uuid,
        provider: &P,
    ) -> TemporalResult<Option<Checkpoint>> {
        let pending = match self.tracker.take_pending(entity_id) {
            Some(p) => p,
            None => {
                self.stats.skipped_unchanged.fetch_add(1, Ordering::Relaxed);
                return Ok(None);
            }
        };

        let state = provider
            .get_entity_state(entity_id)
            .ok_or_else(|| TemporalError::Internal("Entity not found".into()))?;

        let checkpoint_id = self.storage.allocate_id();
        let timestamp = Timestamp::now();

        let mut builder = CheckpointBuilder::new(entity_id)
            .timestamp(timestamp)
            .components(state)
            .reason(CheckpointReason::Modification);

        if let Some(txn_id) = pending.transaction_id {
            builder = builder.transaction(txn_id);
        }

        if let Some(last) = self.tracker.last_checkpoint(entity_id) {
            builder = builder.previous_checkpoint(crate::error::CheckpointId::new(last.checkpoint_id));
        }

        for (rel_type, target, is_parent) in provider.get_entity_relationships(entity_id) {
            use crate::checkpoint::RelationshipDirection;
            builder = builder.relationship(
                rel_type,
                target,
                if is_parent { RelationshipDirection::Parent } else { RelationshipDirection::Child },
            );
        }

        let checkpoint = builder.build(checkpoint_id);

        self.storage.store(&checkpoint)?;

        self.tracker.record_checkpoint(entity_id, CheckpointInfo {
            timestamp,
            checkpoint_id: checkpoint_id.0,
            created_at: Instant::now(),
        });

        self.stats.checkpoints_created.fetch_add(1, Ordering::Relaxed);

        Ok(Some(checkpoint))
    }

    pub fn create_batch<P: EntityStateProvider>(
        &self,
        provider: &P,
    ) -> TemporalResult<Vec<Checkpoint>> {
        let pending = self.tracker.take_all_pending();

        if pending.is_empty() {
            return Ok(Vec::new());
        }

        self.stats.batch_creates.fetch_add(1, Ordering::Relaxed);

        let mut checkpoints = Vec::with_capacity(pending.len());

        for change in pending.into_iter().take(self.config.batch_size) {
            if let Some(state) = provider.get_entity_state(change.entity_id) {
                let checkpoint_id = self.storage.allocate_id();
                let timestamp = Timestamp::now();

                let mut builder = CheckpointBuilder::new(change.entity_id)
                    .timestamp(timestamp)
                    .components(state)
                    .reason(CheckpointReason::Modification);

                if let Some(txn_id) = change.transaction_id {
                    builder = builder.transaction(txn_id);
                }

                let checkpoint = builder.build(checkpoint_id);

                self.storage.store(&checkpoint)?;
                self.stats.checkpoints_created.fetch_add(1, Ordering::Relaxed);

                checkpoints.push(checkpoint);
            }
        }

        Ok(checkpoints)
    }

    pub fn flush<P: EntityStateProvider>(&self, provider: &P) -> TemporalResult<usize> {
        let checkpoints = self.create_batch(provider)?;
        Ok(checkpoints.len())
    }

    pub fn stats(&self) -> &CheckpointCreatorStats {
        &self.stats
    }

    pub fn pending_count(&self) -> usize {
        self.tracker.pending_count()
    }
}
```

### Transaction Integration
```rust
// ecsdb-temporal/src/checkpoint/transaction.rs

use super::creator::{CheckpointCreator, EntityStateProvider};
use crate::error::TemporalResult;
use uuid::Uuid;

pub struct TransactionCheckpointHook<'a, P: EntityStateProvider> {
    creator: &'a CheckpointCreator,
    provider: &'a P,
    modified_entities: Vec<Uuid>,
    transaction_id: u64,
}

impl<'a, P: EntityStateProvider> TransactionCheckpointHook<'a, P> {
    pub fn new(
        creator: &'a CheckpointCreator,
        provider: &'a P,
        transaction_id: u64,
    ) -> Self {
        Self {
            creator,
            provider,
            modified_entities: Vec::new(),
            transaction_id,
        }
    }

    pub fn on_modify(&mut self, entity_id: Uuid, component: String) {
        self.creator.on_entity_change(entity_id, component, Some(self.transaction_id));

        if !self.modified_entities.contains(&entity_id) {
            self.modified_entities.push(entity_id);
        }
    }

    pub fn on_commit(&self) -> TemporalResult<usize> {
        let mut created = 0;

        for entity_id in &self.modified_entities {
            if self.creator.should_checkpoint(*entity_id) {
                if self.creator.create_checkpoint(*entity_id, self.provider)?.is_some() {
                    created += 1;
                }
            }
        }

        Ok(created)
    }

    pub fn on_abort(&self) {
        for entity_id in &self.modified_entities {
            self.creator.tracker.take_pending(*entity_id);
        }
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-temporal/src/checkpoint/trigger.rs` | Create | Trigger configuration |
| `ecsdb-temporal/src/checkpoint/tracker.rs` | Create | Change tracking |
| `ecsdb-temporal/src/checkpoint/creator.rs` | Create | Checkpoint creation |
| `ecsdb-temporal/src/checkpoint/transaction.rs` | Create | Transaction integration |
| `ecsdb-temporal/src/checkpoint/mod.rs` | Modify | Add submodules |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct MockProvider {
        entities: HashMap<Uuid, BTreeMap<String, JsonValue>>,
    }

    impl EntityStateProvider for MockProvider {
        fn get_entity_state(&self, entity_id: Uuid) -> Option<BTreeMap<String, JsonValue>> {
            self.entities.get(&entity_id).cloned()
        }

        fn get_entity_relationships(&self, _: Uuid) -> Vec<(String, Uuid, bool)> {
            Vec::new()
        }
    }

    #[test]
    fn test_change_tracking() {
        let tracker = EntityChangeTracker::new();
        let entity_id = Uuid::new_v4();

        tracker.record_change(entity_id, "Position".to_string(), Some(1));
        tracker.record_change(entity_id, "Velocity".to_string(), Some(1));
        tracker.record_change(entity_id, "Position".to_string(), Some(1));

        let pending = tracker.take_pending(entity_id).unwrap();

        assert_eq!(pending.modified_components.len(), 2);
        assert_eq!(pending.change_count, 3);
    }

    #[test]
    fn test_trigger_modes() {
        let config = CheckpointTriggerConfig::on_every_change();
        assert_eq!(config.mode, TriggerMode::OnEveryChange);

        let config = CheckpointTriggerConfig::change_count(50);
        assert_eq!(config.mode, TriggerMode::ChangeCount);
        assert_eq!(config.max_changes_before_checkpoint, 50);
    }

    #[test]
    fn test_checkpoint_creation() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let storage = Arc::new(
            CheckpointStorage::new(temp_dir.path(), Default::default()).unwrap()
        );

        let creator = CheckpointCreator::new(storage, CheckpointTriggerConfig::on_every_change());

        let entity_id = Uuid::new_v4();
        let mut entities = HashMap::new();
        let mut components = BTreeMap::new();
        components.insert("Test".to_string(), serde_json::json!({"value": 42}));
        entities.insert(entity_id, components);

        let provider = MockProvider { entities };

        creator.on_entity_change(entity_id, "Test".to_string(), None);

        let checkpoint = creator.create_checkpoint(entity_id, &provider).unwrap().unwrap();

        assert_eq!(checkpoint.entity_id, entity_id);
        assert!(checkpoint.has_component("Test"));
    }
}
```

## Performance Considerations
- Change tracking uses HashMap for O(1) updates
- Batch creation amortizes storage overhead
- Configurable triggers balance completeness vs overhead
- Pending changes cleared on checkpoint to avoid duplicates

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Trigger modes verified
- [ ] Transaction integration tested
- [ ] Documentation added for public types
