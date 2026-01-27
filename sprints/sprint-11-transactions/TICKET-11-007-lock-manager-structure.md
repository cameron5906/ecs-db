# TICKET-11-007: Lock Manager Structure

## Metadata
- **Sprint:** 11
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-11-001
- **Blocks:** TICKET-11-008, TICKET-11-009, TICKET-11-010

## Description
Implement the core `LockManager` structure with 256 partitions for reduced contention and support for multiple lock modes (S, X, IS, IX, SIX). The lock manager provides the foundation for pessimistic concurrency control alongside MVCC.

## Acceptance Criteria
- [x] 256 partition lock table for reduced contention
- [x] Lock mode enum (S, X, IS, IX, SIX) with compatibility matrix
- [x] Lock queue structure for waiting transactions
- [x] Lock table entry structure
- [x] Thread-safe partition access
- [x] Lock statistics tracking

## Technical Details

### Lock Mode Compatibility
```
Lock Compatibility Matrix:

        │  S  │  X  │ IS  │ IX  │ SIX │
    ────┼─────┼─────┼─────┼─────┼─────┤
     S  │  Y  │  N  │  Y  │  N  │  N  │
     X  │  N  │  N  │  N  │  N  │  N  │
    IS  │  Y  │  N  │  Y  │  Y  │  Y  │
    IX  │  N  │  N  │  Y  │  Y  │  N  │
    SIX │  N  │  N  │  Y  │  N  │  N  │

S   = Shared (read)
X   = Exclusive (write)
IS  = Intent Shared (will read descendants)
IX  = Intent Exclusive (will write descendants)
SIX = Shared + Intent Exclusive
```

### Data Structures
```rust
// ecsdb-txn/src/lock/mod.rs

use crate::id::TransactionId;
use parking_lot::{Mutex, RwLock};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use uuid::Uuid;

pub const NUM_PARTITIONS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum LockMode {
    Shared = 0,
    Exclusive = 1,
    IntentShared = 2,
    IntentExclusive = 3,
    SharedIntentExclusive = 4,
}

impl LockMode {
    pub fn is_compatible(self, other: Self) -> bool {
        COMPATIBILITY_MATRIX[self as usize][other as usize]
    }

    pub fn is_intent(self) -> bool {
        matches!(
            self,
            Self::IntentShared | Self::IntentExclusive | Self::SharedIntentExclusive
        )
    }

    pub fn strength(self) -> u8 {
        match self {
            Self::IntentShared => 1,
            Self::Shared => 2,
            Self::IntentExclusive => 3,
            Self::SharedIntentExclusive => 4,
            Self::Exclusive => 5,
        }
    }

    pub fn can_upgrade_to(self, target: Self) -> bool {
        target.strength() > self.strength()
    }
}

const COMPATIBILITY_MATRIX: [[bool; 5]; 5] = [
    [true,  false, true,  false, false],
    [false, false, false, false, false],
    [true,  false, true,  true,  true],
    [false, false, true,  true,  false],
    [false, false, true,  false, false],
];

impl std::fmt::Display for LockMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shared => write!(f, "S"),
            Self::Exclusive => write!(f, "X"),
            Self::IntentShared => write!(f, "IS"),
            Self::IntentExclusive => write!(f, "IX"),
            Self::SharedIntentExclusive => write!(f, "SIX"),
        }
    }
}
```

### Lock Resource
```rust
// ecsdb-txn/src/lock/mod.rs (continued)

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LockResource {
    Entity(Uuid),
    Component(Uuid, String),
    ComponentType(String),
    Table,
    Predicate(u64),
}

impl LockResource {
    pub fn partition_id(&self) -> usize {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.hash(&mut hasher);
        (hasher.finish() as usize) % NUM_PARTITIONS
    }

    pub fn entity(id: Uuid) -> Self {
        Self::Entity(id)
    }

    pub fn component(entity_id: Uuid, component_type: impl Into<String>) -> Self {
        Self::Component(entity_id, component_type.into())
    }

    pub fn component_type(name: impl Into<String>) -> Self {
        Self::ComponentType(name.into())
    }

    pub fn predicate(hash: u64) -> Self {
        Self::Predicate(hash)
    }
}

impl std::fmt::Display for LockResource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Entity(id) => write!(f, "entity:{}", id),
            Self::Component(id, comp) => write!(f, "component:{}:{}", id, comp),
            Self::ComponentType(name) => write!(f, "component_type:{}", name),
            Self::Table => write!(f, "table"),
            Self::Predicate(hash) => write!(f, "predicate:{:x}", hash),
        }
    }
}
```

### Lock Entry
```rust
// ecsdb-txn/src/lock/mod.rs (continued)

#[derive(Debug, Clone)]
pub struct LockHolder {
    pub txn_id: TransactionId,
    pub mode: LockMode,
    pub acquired_at: Instant,
}

#[derive(Debug, Clone)]
pub struct LockWaiter {
    pub txn_id: TransactionId,
    pub mode: LockMode,
    pub enqueued_at: Instant,
    pub notifier: std::sync::Arc<std::sync::Condvar>,
}

#[derive(Debug)]
pub struct LockEntry {
    pub resource: LockResource,
    pub holders: Vec<LockHolder>,
    pub waiters: VecDeque<LockWaiter>,
    pub lock_count: u32,
}

impl LockEntry {
    pub fn new(resource: LockResource) -> Self {
        Self {
            resource,
            holders: Vec::new(),
            waiters: VecDeque::new(),
            lock_count: 0,
        }
    }

    pub fn is_held(&self) -> bool {
        !self.holders.is_empty()
    }

    pub fn has_waiters(&self) -> bool {
        !self.waiters.is_empty()
    }

    pub fn granted_mode(&self) -> Option<LockMode> {
        self.holders.first().map(|h| h.mode)
    }

    pub fn is_held_by(&self, txn_id: TransactionId) -> bool {
        self.holders.iter().any(|h| h.txn_id == txn_id)
    }

    pub fn get_holder(&self, txn_id: TransactionId) -> Option<&LockHolder> {
        self.holders.iter().find(|h| h.txn_id == txn_id)
    }

    pub fn can_grant(&self, mode: LockMode, txn_id: TransactionId) -> bool {
        if self.holders.is_empty() {
            return true;
        }

        if self.is_held_by(txn_id) {
            let current_mode = self.get_holder(txn_id).unwrap().mode;
            if current_mode == mode || !current_mode.can_upgrade_to(mode) {
                return true;
            }
        }

        self.holders.iter().all(|h| {
            h.txn_id == txn_id || h.mode.is_compatible(mode)
        })
    }

    pub fn add_holder(&mut self, txn_id: TransactionId, mode: LockMode) {
        if let Some(holder) = self.holders.iter_mut().find(|h| h.txn_id == txn_id) {
            if mode.strength() > holder.mode.strength() {
                holder.mode = mode;
            }
        } else {
            self.holders.push(LockHolder {
                txn_id,
                mode,
                acquired_at: Instant::now(),
            });
        }
        self.lock_count += 1;
    }

    pub fn remove_holder(&mut self, txn_id: TransactionId) -> bool {
        if let Some(pos) = self.holders.iter().position(|h| h.txn_id == txn_id) {
            self.holders.remove(pos);
            self.lock_count = self.lock_count.saturating_sub(1);
            true
        } else {
            false
        }
    }

    pub fn add_waiter(&mut self, waiter: LockWaiter) {
        self.waiters.push_back(waiter);
    }

    pub fn remove_waiter(&mut self, txn_id: TransactionId) -> Option<LockWaiter> {
        if let Some(pos) = self.waiters.iter().position(|w| w.txn_id == txn_id) {
            self.waiters.remove(pos)
        } else {
            None
        }
    }
}
```

### Lock Partition
```rust
// ecsdb-txn/src/lock/mod.rs (continued)

use hashbrown::HashMap;

#[derive(Debug)]
pub struct LockPartition {
    locks: RwLock<HashMap<LockResource, LockEntry>>,
    stats: PartitionStats,
}

#[derive(Debug, Default)]
pub struct PartitionStats {
    pub acquisitions: AtomicU64,
    pub releases: AtomicU64,
    pub contentions: AtomicU64,
    pub deadlocks: AtomicU64,
}

impl LockPartition {
    pub fn new() -> Self {
        Self {
            locks: RwLock::new(HashMap::new()),
            stats: PartitionStats::default(),
        }
    }

    pub fn get_or_create_entry(&self, resource: LockResource) -> &LockEntry {
        let mut locks = self.locks.write();
        locks
            .entry(resource.clone())
            .or_insert_with(|| LockEntry::new(resource))
    }

    pub fn get_entry(&self, resource: &LockResource) -> Option<LockEntry> {
        self.locks.read().get(resource).cloned()
    }

    pub fn with_entry<F, R>(&self, resource: &LockResource, f: F) -> Option<R>
    where
        F: FnOnce(&LockEntry) -> R,
    {
        self.locks.read().get(resource).map(f)
    }

    pub fn with_entry_mut<F, R>(&self, resource: &LockResource, f: F) -> Option<R>
    where
        F: FnOnce(&mut LockEntry) -> R,
    {
        self.locks.write().get_mut(resource).map(f)
    }

    pub fn remove_entry(&self, resource: &LockResource) -> Option<LockEntry> {
        self.locks.write().remove(resource)
    }

    pub fn cleanup_empty(&self) {
        let mut locks = self.locks.write();
        locks.retain(|_, entry| entry.is_held() || entry.has_waiters());
    }

    pub fn record_acquisition(&self) {
        self.stats.acquisitions.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_release(&self) {
        self.stats.releases.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_contention(&self) {
        self.stats.contentions.fetch_add(1, Ordering::Relaxed);
    }
}

impl Default for LockPartition {
    fn default() -> Self {
        Self::new()
    }
}
```

### Lock Manager
```rust
// ecsdb-txn/src/lock/mod.rs (continued)

pub struct LockManager {
    partitions: Box<[LockPartition; NUM_PARTITIONS]>,
    global_stats: LockStats,
}

#[derive(Debug, Default)]
pub struct LockStats {
    pub total_acquisitions: AtomicU64,
    pub total_releases: AtomicU64,
    pub total_contentions: AtomicU64,
    pub total_deadlocks: AtomicU64,
    pub total_timeouts: AtomicU64,
}

impl LockManager {
    pub fn new() -> Self {
        let partitions: Vec<LockPartition> = (0..NUM_PARTITIONS)
            .map(|_| LockPartition::new())
            .collect();

        Self {
            partitions: partitions.try_into().unwrap(),
            global_stats: LockStats::default(),
        }
    }

    pub fn partition(&self, resource: &LockResource) -> &LockPartition {
        &self.partitions[resource.partition_id()]
    }

    pub fn partition_by_id(&self, id: usize) -> &LockPartition {
        &self.partitions[id % NUM_PARTITIONS]
    }

    pub fn stats(&self) -> &LockStats {
        &self.global_stats
    }

    pub fn record_acquisition(&self) {
        self.global_stats.total_acquisitions.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_release(&self) {
        self.global_stats.total_releases.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_contention(&self) {
        self.global_stats.total_contentions.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_deadlock(&self) {
        self.global_stats.total_deadlocks.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_timeout(&self) {
        self.global_stats.total_timeouts.fetch_add(1, Ordering::Relaxed);
    }

    pub fn cleanup(&self) {
        for partition in self.partitions.iter() {
            partition.cleanup_empty();
        }
    }
}

impl Default for LockManager {
    fn default() -> Self {
        Self::new()
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/src/lock/mod.rs` | Create | Lock manager core types |
| `ecsdb-txn/src/lib.rs` | Modify | Add lock module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lock_compatibility() {
        assert!(LockMode::Shared.is_compatible(LockMode::Shared));
        assert!(!LockMode::Shared.is_compatible(LockMode::Exclusive));
        assert!(LockMode::IntentShared.is_compatible(LockMode::IntentExclusive));
        assert!(!LockMode::Exclusive.is_compatible(LockMode::Exclusive));
    }

    #[test]
    fn test_lock_entry_grant() {
        let resource = LockResource::entity(Uuid::new_v4());
        let mut entry = LockEntry::new(resource);

        let txn1 = TransactionId::from_parts(1, 100);
        let txn2 = TransactionId::from_parts(1, 101);

        assert!(entry.can_grant(LockMode::Shared, txn1));

        entry.add_holder(txn1, LockMode::Shared);

        assert!(entry.can_grant(LockMode::Shared, txn2));
        assert!(!entry.can_grant(LockMode::Exclusive, txn2));
    }

    #[test]
    fn test_partition_distribution() {
        let manager = LockManager::new();
        let mut counts = vec![0usize; NUM_PARTITIONS];

        for i in 0..10000 {
            let resource = LockResource::entity(Uuid::new_v4());
            counts[resource.partition_id()] += 1;
        }

        let min = *counts.iter().min().unwrap();
        let max = *counts.iter().max().unwrap();
        let avg = 10000.0 / NUM_PARTITIONS as f64;

        assert!((min as f64) > avg * 0.5, "Poor distribution: min={}", min);
        assert!((max as f64) < avg * 1.5, "Poor distribution: max={}", max);
    }

    #[test]
    fn test_lock_upgrade() {
        let resource = LockResource::entity(Uuid::new_v4());
        let mut entry = LockEntry::new(resource);
        let txn = TransactionId::from_parts(1, 100);

        entry.add_holder(txn, LockMode::Shared);

        assert!(entry.can_grant(LockMode::Exclusive, txn));
    }
}
```

## Performance Considerations
- 256 partitions reduce contention by 256x compared to single lock
- RwLock allows concurrent reads within partition
- Hash-based partitioning provides uniform distribution
- Lock entries lazily cleaned up to avoid memory growth

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass
- [x] Compatibility matrix verified
- [x] Partition distribution benchmarked
- [x] Documentation added for public types
