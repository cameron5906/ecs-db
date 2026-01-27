# TICKET-11-010: Lock Escalation

## Metadata
- **Sprint:** 11
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-11-007, TICKET-11-008
- **Blocks:** TICKET-11-012

## Description
Implement lock escalation that automatically converts many fine-grained locks into a single coarse-grained lock when a transaction exceeds 5000 locks. This prevents memory exhaustion from excessive lock tracking and reduces lock manager overhead for bulk operations.

## Acceptance Criteria
- [x] Lock escalation triggered at 5000 locks threshold
- [x] Escalation from row-level to table-level locks
- [x] Escalation from component-level to entity-level locks
- [x] Configurable escalation thresholds
- [x] Escalation statistics tracking
- [x] Graceful handling of escalation conflicts

## Technical Details

### Escalation Hierarchy
```
Lock Escalation Hierarchy:

                    ┌─────────────┐
                    │   Table     │
                    │   (S/X)     │
                    └──────┬──────┘
                           │ escalates to
            ┌──────────────┼──────────────┐
            │              │              │
      ┌─────▼─────┐  ┌─────▼─────┐  ┌─────▼─────┐
      │Component  │  │Component  │  │Component  │
      │  Type     │  │  Type     │  │  Type     │
      │ (IS/IX)   │  │ (IS/IX)   │  │ (IS/IX)   │
      └─────┬─────┘  └───────────┘  └───────────┘
            │ escalates to
    ┌───────┼───────┐
    │       │       │
┌───▼───┐ ┌─▼─┐ ┌───▼───┐
│Entity1│ │...│ │EntityN│
│ (S/X) │ │   │ │ (S/X) │
└───┬───┘ └───┘ └───────┘
    │ escalates to
┌───▼────────────────────┐
│Component1, Component2..│
│       (S/X)            │
└────────────────────────┘
```

### Data Structures
```rust
// ecsdb-txn/src/lock/escalation.rs

use super::*;
use crate::id::TransactionId;
use std::sync::atomic::{AtomicUsize, Ordering};

pub const DEFAULT_ESCALATION_THRESHOLD: usize = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscalationLevel {
    Component,
    Entity,
    ComponentType,
    Table,
}

impl EscalationLevel {
    pub fn parent(self) -> Option<Self> {
        match self {
            Self::Component => Some(Self::Entity),
            Self::Entity => Some(Self::ComponentType),
            Self::ComponentType => Some(Self::Table),
            Self::Table => None,
        }
    }

    pub fn from_resource(resource: &LockResource) -> Self {
        match resource {
            LockResource::Component(_, _) => Self::Component,
            LockResource::Entity(_) => Self::Entity,
            LockResource::ComponentType(_) => Self::ComponentType,
            LockResource::Table => Self::Table,
            LockResource::Predicate(_) => Self::Table,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EscalationConfig {
    pub threshold: usize,
    pub enabled: bool,
    pub component_to_entity_threshold: usize,
    pub entity_to_type_threshold: usize,
    pub type_to_table_threshold: usize,
}

impl Default for EscalationConfig {
    fn default() -> Self {
        Self {
            threshold: DEFAULT_ESCALATION_THRESHOLD,
            enabled: true,
            component_to_entity_threshold: 50,
            entity_to_type_threshold: 1000,
            type_to_table_threshold: 5000,
        }
    }
}

#[derive(Debug, Default)]
pub struct EscalationStats {
    pub escalations_attempted: AtomicUsize,
    pub escalations_succeeded: AtomicUsize,
    pub escalations_failed: AtomicUsize,
    pub locks_released_by_escalation: AtomicUsize,
}
```

### Lock Escalation Manager
```rust
// ecsdb-txn/src/lock/escalation.rs (continued)

use hashbrown::HashMap;

pub struct EscalationManager {
    config: EscalationConfig,
    stats: EscalationStats,
}

#[derive(Debug)]
pub struct EscalationPlan {
    pub txn_id: TransactionId,
    pub current_locks: Vec<(LockResource, LockMode)>,
    pub target_resource: LockResource,
    pub target_mode: LockMode,
    pub locks_to_release: Vec<LockResource>,
}

impl EscalationManager {
    pub fn new(config: EscalationConfig) -> Self {
        Self {
            config,
            stats: EscalationStats::default(),
        }
    }

    pub fn should_escalate(&self, lock_count: usize) -> bool {
        self.config.enabled && lock_count >= self.config.threshold
    }

    pub fn plan_escalation(
        &self,
        txn_id: TransactionId,
        locks: &[(LockResource, LockMode)],
    ) -> Option<EscalationPlan> {
        if !self.should_escalate(locks.len()) {
            return None;
        }

        let mut component_counts: HashMap<(uuid::Uuid, String), Vec<&LockResource>> = HashMap::new();
        let mut entity_counts: HashMap<uuid::Uuid, Vec<&LockResource>> = HashMap::new();
        let mut type_counts: HashMap<String, Vec<&LockResource>> = HashMap::new();

        for (resource, _) in locks {
            match resource {
                LockResource::Component(entity_id, component_type) => {
                    component_counts
                        .entry((*entity_id, component_type.clone()))
                        .or_default()
                        .push(resource);
                    entity_counts.entry(*entity_id).or_default().push(resource);
                    type_counts.entry(component_type.clone()).or_default().push(resource);
                }
                LockResource::Entity(entity_id) => {
                    entity_counts.entry(*entity_id).or_default().push(resource);
                }
                LockResource::ComponentType(name) => {
                    type_counts.entry(name.clone()).or_default().push(resource);
                }
                _ => {}
            }
        }

        if let Some((comp_type, resources)) = type_counts
            .iter()
            .find(|(_, v)| v.len() >= self.config.type_to_table_threshold)
        {
            let max_mode = self.get_max_mode_for_resources(resources, locks);
            return Some(EscalationPlan {
                txn_id,
                current_locks: locks.to_vec(),
                target_resource: LockResource::Table,
                target_mode: self.escalate_mode(max_mode),
                locks_to_release: resources.iter().map(|&r| r.clone()).collect(),
            });
        }

        if let Some((entity_id, resources)) = entity_counts
            .iter()
            .find(|(_, v)| v.len() >= self.config.component_to_entity_threshold)
        {
            let max_mode = self.get_max_mode_for_resources(resources, locks);
            return Some(EscalationPlan {
                txn_id,
                current_locks: locks.to_vec(),
                target_resource: LockResource::Entity(*entity_id),
                target_mode: self.escalate_mode(max_mode),
                locks_to_release: resources
                    .iter()
                    .filter(|r| matches!(r, LockResource::Component(_, _)))
                    .map(|&r| r.clone())
                    .collect(),
            });
        }

        None
    }

    fn get_max_mode_for_resources(
        &self,
        resources: &[&LockResource],
        locks: &[(LockResource, LockMode)],
    ) -> LockMode {
        let mut max_mode = LockMode::IntentShared;

        for resource in resources {
            if let Some((_, mode)) = locks.iter().find(|(r, _)| r == *resource) {
                if mode.strength() > max_mode.strength() {
                    max_mode = *mode;
                }
            }
        }

        max_mode
    }

    fn escalate_mode(&self, mode: LockMode) -> LockMode {
        match mode {
            LockMode::IntentShared => LockMode::Shared,
            LockMode::IntentExclusive => LockMode::Exclusive,
            LockMode::SharedIntentExclusive => LockMode::Exclusive,
            other => other,
        }
    }

    pub fn stats(&self) -> &EscalationStats {
        &self.stats
    }

    pub fn record_attempted(&self) {
        self.stats.escalations_attempted.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_succeeded(&self, locks_released: usize) {
        self.stats.escalations_succeeded.fetch_add(1, Ordering::Relaxed);
        self.stats.locks_released_by_escalation.fetch_add(locks_released, Ordering::Relaxed);
    }

    pub fn record_failed(&self) {
        self.stats.escalations_failed.fetch_add(1, Ordering::Relaxed);
    }
}

impl Default for EscalationManager {
    fn default() -> Self {
        Self::new(EscalationConfig::default())
    }
}
```

### Lock Manager Integration
```rust
// ecsdb-txn/src/lock/escalation.rs (continued)

use std::time::Duration;

impl LockManager {
    pub fn acquire_with_escalation(
        &self,
        txn_id: TransactionId,
        resource: LockResource,
        mode: LockMode,
        timeout: Duration,
        tracker: &TransactionLockTracker,
        escalation_mgr: &EscalationManager,
    ) -> TxnResult<LockResult> {
        let lock_count = tracker.count();

        if escalation_mgr.should_escalate(lock_count) {
            let locks = tracker.get_all();

            if let Some(plan) = escalation_mgr.plan_escalation(txn_id, &locks) {
                escalation_mgr.record_attempted();

                match self.execute_escalation(&plan, timeout) {
                    Ok(result) if result.is_success() => {
                        for lock in &plan.locks_to_release {
                            tracker.remove(lock);
                        }
                        tracker.add(plan.target_resource.clone(), plan.target_mode);
                        escalation_mgr.record_succeeded(plan.locks_to_release.len());
                    }
                    Ok(_) | Err(_) => {
                        escalation_mgr.record_failed();
                    }
                }
            }
        }

        let result = self.acquire(txn_id, resource.clone(), mode, timeout)?;

        if result.is_success() {
            tracker.add(resource, mode);
        }

        Ok(result)
    }

    fn execute_escalation(
        &self,
        plan: &EscalationPlan,
        timeout: Duration,
    ) -> TxnResult<LockResult> {
        let result = self.acquire(
            plan.txn_id,
            plan.target_resource.clone(),
            plan.target_mode,
            timeout,
        )?;

        if result.is_success() {
            for lock in &plan.locks_to_release {
                let _ = self.release(plan.txn_id, lock);
            }
        }

        Ok(result)
    }
}
```

### Escalation Event
```rust
// ecsdb-txn/src/lock/escalation.rs (continued)

#[derive(Debug, Clone)]
pub struct EscalationEvent {
    pub txn_id: TransactionId,
    pub from_level: EscalationLevel,
    pub to_level: EscalationLevel,
    pub locks_before: usize,
    pub locks_after: usize,
    pub target_resource: LockResource,
    pub timestamp: std::time::Instant,
}

pub trait EscalationObserver: Send + Sync {
    fn on_escalation(&self, event: &EscalationEvent);
    fn on_escalation_failed(&self, txn_id: TransactionId, reason: &str);
}

pub struct LoggingEscalationObserver;

impl EscalationObserver for LoggingEscalationObserver {
    fn on_escalation(&self, event: &EscalationEvent) {
        tracing::info!(
            txn_id = %event.txn_id,
            from = ?event.from_level,
            to = ?event.to_level,
            locks_before = event.locks_before,
            locks_after = event.locks_after,
            "Lock escalation performed"
        );
    }

    fn on_escalation_failed(&self, txn_id: TransactionId, reason: &str) {
        tracing::warn!(
            txn_id = %txn_id,
            reason = reason,
            "Lock escalation failed"
        );
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/src/lock/escalation.rs` | Create | Lock escalation implementation |
| `ecsdb-txn/src/lock/mod.rs` | Modify | Add escalation submodule |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_escalation_threshold() {
        let manager = EscalationManager::new(EscalationConfig {
            threshold: 100,
            ..Default::default()
        });

        assert!(!manager.should_escalate(50));
        assert!(manager.should_escalate(100));
        assert!(manager.should_escalate(150));
    }

    #[test]
    fn test_escalation_plan_entity() {
        let manager = EscalationManager::new(EscalationConfig {
            threshold: 10,
            component_to_entity_threshold: 5,
            ..Default::default()
        });

        let txn = TransactionId::from_parts(1, 100);
        let entity = Uuid::new_v4();

        let locks: Vec<_> = (0..10)
            .map(|i| {
                (
                    LockResource::Component(entity, format!("Component{}", i)),
                    LockMode::Shared,
                )
            })
            .collect();

        let plan = manager.plan_escalation(txn, &locks).unwrap();

        assert_eq!(plan.target_resource, LockResource::Entity(entity));
        assert_eq!(plan.target_mode, LockMode::Shared);
        assert_eq!(plan.locks_to_release.len(), 10);
    }

    #[test]
    fn test_escalation_mode_upgrade() {
        let manager = EscalationManager::default();

        assert_eq!(
            manager.escalate_mode(LockMode::IntentShared),
            LockMode::Shared
        );
        assert_eq!(
            manager.escalate_mode(LockMode::IntentExclusive),
            LockMode::Exclusive
        );
        assert_eq!(
            manager.escalate_mode(LockMode::Exclusive),
            LockMode::Exclusive
        );
    }

    #[test]
    fn test_escalation_level_hierarchy() {
        assert_eq!(
            EscalationLevel::Component.parent(),
            Some(EscalationLevel::Entity)
        );
        assert_eq!(
            EscalationLevel::Entity.parent(),
            Some(EscalationLevel::ComponentType)
        );
        assert_eq!(
            EscalationLevel::ComponentType.parent(),
            Some(EscalationLevel::Table)
        );
        assert_eq!(EscalationLevel::Table.parent(), None);
    }

    #[test]
    fn test_escalation_stats() {
        let manager = EscalationManager::default();

        manager.record_attempted();
        manager.record_succeeded(100);
        manager.record_failed();

        assert_eq!(
            manager.stats().escalations_attempted.load(Ordering::Relaxed),
            1
        );
        assert_eq!(
            manager.stats().escalations_succeeded.load(Ordering::Relaxed),
            1
        );
        assert_eq!(
            manager.stats().escalations_failed.load(Ordering::Relaxed),
            1
        );
        assert_eq!(
            manager.stats().locks_released_by_escalation.load(Ordering::Relaxed),
            100
        );
    }
}
```

## Performance Considerations
- Escalation planning is O(n) in number of locks
- HashMap-based counting for efficient grouping
- Lazy escalation only when threshold exceeded
- Single coarse lock replaces many fine-grained locks

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Escalation correctly reduces lock count
- [ ] Statistics tracking verified
- [ ] Documentation added for public types
