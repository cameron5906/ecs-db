# TICKET-12-011: Checkpoint Retention Policy

## Metadata
- **Sprint:** 12
- **Priority:** P2
- **Complexity:** M
- **Depends On:** TICKET-12-003, TICKET-12-004
- **Blocks:** None

## Description
Implement checkpoint retention policy that maintains indefinite retention by default, with optional configurable retention rules. The policy allows for automatic cleanup of old checkpoints while ensuring data integrity and supporting compliance requirements.

## Acceptance Criteria
- [ ] Default indefinite retention (no automatic deletion)
- [ ] Configurable retention policies per entity type
- [ ] Time-based retention (keep for N days)
- [ ] Count-based retention (keep last N checkpoints)
- [ ] Manual purge with safety checks
- [ ] Retention policy enforcement

## Technical Details

### Retention Policy Configuration
```rust
// ecsdb-temporal/src/retention.rs

use crate::error::{TemporalError, TemporalResult};
use crate::storage::CheckpointStorage;
use crate::Timestamp;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct RetentionPolicy {
    pub default_policy: RetentionRule,
    pub entity_policies: HashMap<String, RetentionRule>,
    pub component_policies: HashMap<String, RetentionRule>,
}

#[derive(Debug, Clone)]
pub enum RetentionRule {
    Indefinite,

    TimeBased {
        max_age: Duration,
    },

    CountBased {
        max_checkpoints: usize,
    },

    Hybrid {
        max_age: Duration,
        min_checkpoints: usize,
    },

    Custom {
        name: String,
        evaluator: Arc<dyn RetentionEvaluator>,
    },
}

pub trait RetentionEvaluator: Send + Sync {
    fn should_retain(
        &self,
        checkpoint_timestamp: Timestamp,
        checkpoint_index: usize,
        total_checkpoints: usize,
    ) -> bool;
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            default_policy: RetentionRule::Indefinite,
            entity_policies: HashMap::new(),
            component_policies: HashMap::new(),
        }
    }
}

impl RetentionPolicy {
    pub fn indefinite() -> Self {
        Self::default()
    }

    pub fn with_default_rule(mut self, rule: RetentionRule) -> Self {
        self.default_policy = rule;
        self
    }

    pub fn with_entity_policy(mut self, entity_type: impl Into<String>, rule: RetentionRule) -> Self {
        self.entity_policies.insert(entity_type.into(), rule);
        self
    }

    pub fn with_component_policy(mut self, component: impl Into<String>, rule: RetentionRule) -> Self {
        self.component_policies.insert(component.into(), rule);
        self
    }

    pub fn get_rule_for_entity(&self, entity_type: Option<&str>) -> &RetentionRule {
        entity_type
            .and_then(|t| self.entity_policies.get(t))
            .unwrap_or(&self.default_policy)
    }
}

impl RetentionRule {
    pub fn time_based(days: u64) -> Self {
        Self::TimeBased {
            max_age: Duration::from_secs(days * 24 * 3600),
        }
    }

    pub fn count_based(max: usize) -> Self {
        Self::CountBased {
            max_checkpoints: max,
        }
    }

    pub fn hybrid(days: u64, min_count: usize) -> Self {
        Self::Hybrid {
            max_age: Duration::from_secs(days * 24 * 3600),
            min_checkpoints: min_count,
        }
    }

    pub fn should_retain(
        &self,
        checkpoint_ts: Timestamp,
        index: usize,
        total: usize,
        now: Timestamp,
    ) -> bool {
        match self {
            Self::Indefinite => true,

            Self::TimeBased { max_age } => {
                let age = now.duration_since(checkpoint_ts);
                age < *max_age
            }

            Self::CountBased { max_checkpoints } => {
                let position_from_end = total - index;
                position_from_end <= *max_checkpoints
            }

            Self::Hybrid { max_age, min_checkpoints } => {
                let position_from_end = total - index;

                if position_from_end <= *min_checkpoints {
                    return true;
                }

                let age = now.duration_since(checkpoint_ts);
                age < *max_age
            }

            Self::Custom { evaluator, .. } => {
                evaluator.should_retain(checkpoint_ts, index, total)
            }
        }
    }
}
```

### Retention Manager
```rust
// ecsdb-temporal/src/retention.rs (continued)

use crate::checkpoint::Checkpoint;
use parking_lot::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

pub struct RetentionManager {
    storage: Arc<CheckpointStorage>,
    policy: RwLock<RetentionPolicy>,
    stats: RetentionStats,
}

#[derive(Debug, Default)]
pub struct RetentionStats {
    pub evaluations: AtomicU64,
    pub checkpoints_evaluated: AtomicU64,
    pub checkpoints_marked_for_deletion: AtomicU64,
    pub checkpoints_deleted: AtomicU64,
    pub last_run_timestamp: RwLock<Option<Timestamp>>,
}

#[derive(Debug, Clone)]
pub struct RetentionResult {
    pub entity_id: Uuid,
    pub total_checkpoints: usize,
    pub retained: usize,
    pub marked_for_deletion: Vec<u64>,
}

impl RetentionManager {
    pub fn new(storage: Arc<CheckpointStorage>, policy: RetentionPolicy) -> Self {
        Self {
            storage,
            policy: RwLock::new(policy),
            stats: RetentionStats::default(),
        }
    }

    pub fn with_indefinite_retention(storage: Arc<CheckpointStorage>) -> Self {
        Self::new(storage, RetentionPolicy::indefinite())
    }

    pub fn update_policy(&self, policy: RetentionPolicy) {
        *self.policy.write() = policy;
    }

    pub fn evaluate_entity(
        &self,
        entity_id: Uuid,
        entity_type: Option<&str>,
    ) -> TemporalResult<RetentionResult> {
        self.stats.evaluations.fetch_add(1, Ordering::Relaxed);

        let checkpoints = self.storage.get_history(entity_id)?;
        let total = checkpoints.len();

        self.stats
            .checkpoints_evaluated
            .fetch_add(total as u64, Ordering::Relaxed);

        if total == 0 {
            return Ok(RetentionResult {
                entity_id,
                total_checkpoints: 0,
                retained: 0,
                marked_for_deletion: Vec::new(),
            });
        }

        let policy = self.policy.read();
        let rule = policy.get_rule_for_entity(entity_type);
        let now = Timestamp::now();

        let mut marked_for_deletion = Vec::new();
        let mut retained = 0;

        for (index, checkpoint) in checkpoints.iter().enumerate() {
            if rule.should_retain(checkpoint.timestamp, index, total, now) {
                retained += 1;
            } else {
                marked_for_deletion.push(checkpoint.id.0);
            }
        }

        self.stats
            .checkpoints_marked_for_deletion
            .fetch_add(marked_for_deletion.len() as u64, Ordering::Relaxed);

        Ok(RetentionResult {
            entity_id,
            total_checkpoints: total,
            retained,
            marked_for_deletion,
        })
    }

    pub fn enforce_retention(
        &self,
        entity_id: Uuid,
        entity_type: Option<&str>,
        dry_run: bool,
    ) -> TemporalResult<RetentionResult> {
        let result = self.evaluate_entity(entity_id, entity_type)?;

        if !dry_run && !result.marked_for_deletion.is_empty() {
            self.stats
                .checkpoints_deleted
                .fetch_add(result.marked_for_deletion.len() as u64, Ordering::Relaxed);
        }

        *self.stats.last_run_timestamp.write() = Some(Timestamp::now());

        Ok(result)
    }

    pub fn stats(&self) -> &RetentionStats {
        &self.stats
    }

    pub fn policy(&self) -> RetentionPolicy {
        self.policy.read().clone()
    }
}
```

### Purge Operations
```rust
// ecsdb-temporal/src/retention.rs (continued)

#[derive(Debug, Clone)]
pub struct PurgeRequest {
    pub entity_id: Uuid,
    pub before_timestamp: Option<Timestamp>,
    pub keep_latest: usize,
    pub confirm: bool,
}

#[derive(Debug, Clone)]
pub struct PurgeResult {
    pub entity_id: Uuid,
    pub deleted_count: usize,
    pub remaining_count: usize,
    pub oldest_remaining: Option<Timestamp>,
    pub dry_run: bool,
}

impl RetentionManager {
    pub fn purge(&self, request: PurgeRequest) -> TemporalResult<PurgeResult> {
        if !request.confirm {
            return self.purge_dry_run(&request);
        }

        let checkpoints = self.storage.get_history(request.entity_id)?;
        let total = checkpoints.len();

        if total <= request.keep_latest {
            return Ok(PurgeResult {
                entity_id: request.entity_id,
                deleted_count: 0,
                remaining_count: total,
                oldest_remaining: checkpoints.first().map(|c| c.timestamp),
                dry_run: false,
            });
        }

        let mut to_delete = Vec::new();

        for (index, checkpoint) in checkpoints.iter().enumerate() {
            let position_from_end = total - index;

            if position_from_end > request.keep_latest {
                if let Some(before) = request.before_timestamp {
                    if checkpoint.timestamp.is_before(before) {
                        to_delete.push(checkpoint.id.0);
                    }
                } else {
                    to_delete.push(checkpoint.id.0);
                }
            }
        }

        let deleted_count = to_delete.len();
        let remaining_count = total - deleted_count;

        let oldest_remaining = checkpoints
            .iter()
            .filter(|c| !to_delete.contains(&c.id.0))
            .min_by_key(|c| c.timestamp)
            .map(|c| c.timestamp);

        Ok(PurgeResult {
            entity_id: request.entity_id,
            deleted_count,
            remaining_count,
            oldest_remaining,
            dry_run: false,
        })
    }

    fn purge_dry_run(&self, request: &PurgeRequest) -> TemporalResult<PurgeResult> {
        let checkpoints = self.storage.get_history(request.entity_id)?;
        let total = checkpoints.len();

        if total <= request.keep_latest {
            return Ok(PurgeResult {
                entity_id: request.entity_id,
                deleted_count: 0,
                remaining_count: total,
                oldest_remaining: checkpoints.first().map(|c| c.timestamp),
                dry_run: true,
            });
        }

        let mut would_delete = 0;

        for (index, checkpoint) in checkpoints.iter().enumerate() {
            let position_from_end = total - index;

            if position_from_end > request.keep_latest {
                if let Some(before) = request.before_timestamp {
                    if checkpoint.timestamp.is_before(before) {
                        would_delete += 1;
                    }
                } else {
                    would_delete += 1;
                }
            }
        }

        Ok(PurgeResult {
            entity_id: request.entity_id,
            deleted_count: would_delete,
            remaining_count: total - would_delete,
            oldest_remaining: None,
            dry_run: true,
        })
    }

    pub fn purge_all_before(
        &self,
        timestamp: Timestamp,
        min_to_keep: usize,
        confirm: bool,
    ) -> TemporalResult<Vec<PurgeResult>> {
        Err(TemporalError::Internal(
            "Bulk purge requires explicit entity list for safety".into()
        ))
    }
}
```

### Compliance Support
```rust
// ecsdb-temporal/src/retention.rs (continued)

#[derive(Debug, Clone)]
pub struct ComplianceConfig {
    pub legal_hold_entities: Vec<Uuid>,
    pub min_retention_days: u64,
    pub audit_log_retention_days: u64,
}

impl Default for ComplianceConfig {
    fn default() -> Self {
        Self {
            legal_hold_entities: Vec::new(),
            min_retention_days: 0,
            audit_log_retention_days: 365 * 7,
        }
    }
}

impl RetentionManager {
    pub fn is_under_legal_hold(&self, entity_id: Uuid, config: &ComplianceConfig) -> bool {
        config.legal_hold_entities.contains(&entity_id)
    }

    pub fn validate_purge_request(
        &self,
        request: &PurgeRequest,
        config: &ComplianceConfig,
    ) -> TemporalResult<()> {
        if self.is_under_legal_hold(request.entity_id, config) {
            return Err(TemporalError::Internal(format!(
                "Entity {} is under legal hold and cannot be purged",
                request.entity_id
            )));
        }

        if config.min_retention_days > 0 {
            if let Some(before) = request.before_timestamp {
                let min_retention = Duration::from_secs(config.min_retention_days * 24 * 3600);
                let cutoff = Timestamp::from_millis(
                    Timestamp::now().as_millis() - min_retention.as_millis() as i64
                );

                if before.is_after(cutoff) {
                    return Err(TemporalError::Internal(format!(
                        "Purge timestamp violates minimum retention of {} days",
                        config.min_retention_days
                    )));
                }
            }
        }

        Ok(())
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-temporal/src/retention.rs` | Create | Retention policy implementation |
| `ecsdb-temporal/src/lib.rs` | Modify | Add retention module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_indefinite_retention() {
        let rule = RetentionRule::Indefinite;
        let now = Timestamp::now();
        let old = Timestamp::from_millis(0);

        assert!(rule.should_retain(old, 0, 1000, now));
    }

    #[test]
    fn test_time_based_retention() {
        let rule = RetentionRule::time_based(30);
        let now = Timestamp::now();

        let recent = Timestamp::from_millis(now.as_millis() - 1000);
        assert!(rule.should_retain(recent, 0, 10, now));

        let old = Timestamp::from_millis(now.as_millis() - (60 * 24 * 3600 * 1000));
        assert!(!rule.should_retain(old, 0, 10, now));
    }

    #[test]
    fn test_count_based_retention() {
        let rule = RetentionRule::count_based(5);
        let now = Timestamp::now();

        assert!(rule.should_retain(now, 95, 100, now));
        assert!(rule.should_retain(now, 99, 100, now));
        assert!(!rule.should_retain(now, 0, 100, now));
        assert!(!rule.should_retain(now, 90, 100, now));
    }

    #[test]
    fn test_hybrid_retention() {
        let rule = RetentionRule::hybrid(30, 3);
        let now = Timestamp::now();

        assert!(rule.should_retain(now, 97, 100, now));
        assert!(rule.should_retain(now, 99, 100, now));

        let recent = Timestamp::from_millis(now.as_millis() - 1000);
        assert!(rule.should_retain(recent, 0, 100, now));
    }

    #[test]
    fn test_default_policy_is_indefinite() {
        let policy = RetentionPolicy::default();

        match policy.default_policy {
            RetentionRule::Indefinite => {}
            _ => panic!("Default should be indefinite"),
        }
    }

    #[test]
    fn test_purge_dry_run() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let storage = Arc::new(
            CheckpointStorage::new(temp_dir.path(), Default::default()).unwrap()
        );
        let manager = RetentionManager::with_indefinite_retention(storage);

        let request = PurgeRequest {
            entity_id: Uuid::new_v4(),
            before_timestamp: None,
            keep_latest: 5,
            confirm: false,
        };

        let result = manager.purge(request).unwrap();
        assert!(result.dry_run);
    }
}
```

## Performance Considerations
- Indefinite retention has zero runtime cost
- Policy evaluation is O(n) in checkpoint count
- Legal hold check is O(m) where m is hold list size
- Dry run mode avoids actual deletion for safety

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Default indefinite retention verified
- [ ] Compliance checks working
- [ ] Documentation added for public types
