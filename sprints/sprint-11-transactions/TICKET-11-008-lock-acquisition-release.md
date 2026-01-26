# TICKET-11-008: Lock Acquisition and Release

## Metadata
- **Sprint:** 11
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-11-007
- **Blocks:** TICKET-11-009, TICKET-11-010, TICKET-11-012

## Description
Implement lock acquisition and release operations for the lock manager, including blocking waits with timeout, lock upgrade support, and proper wake-up of waiting transactions when locks are released.

## Acceptance Criteria
- [ ] Lock acquisition with timeout support
- [ ] Non-blocking try_lock operation
- [ ] Lock release with waiter notification
- [ ] Lock upgrade from S to X
- [ ] RAII LockGuard for automatic release
- [ ] Transaction lock tracking for bulk release

## Technical Details

### Lock Result Types
```rust
// ecsdb-txn/src/lock/acquire.rs

use super::*;
use crate::error::{TxnError, TxnResult};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockResult {
    Granted,
    Upgraded,
    AlreadyHeld,
    Timeout,
    Deadlock,
}

impl LockResult {
    pub fn is_success(&self) -> bool {
        matches!(self, Self::Granted | Self::Upgraded | Self::AlreadyHeld)
    }
}

#[derive(Debug)]
pub struct LockRequest {
    pub txn_id: TransactionId,
    pub resource: LockResource,
    pub mode: LockMode,
    pub timeout: Duration,
}

impl LockRequest {
    pub fn new(txn_id: TransactionId, resource: LockResource, mode: LockMode) -> Self {
        Self {
            txn_id,
            resource,
            mode,
            timeout: Duration::from_millis(crate::DEFAULT_LOCK_TIMEOUT_MS),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn no_wait(mut self) -> Self {
        self.timeout = Duration::ZERO;
        self
    }
}
```

### Lock Acquisition
```rust
// ecsdb-txn/src/lock/acquire.rs (continued)

impl LockManager {
    pub fn acquire(
        &self,
        txn_id: TransactionId,
        resource: LockResource,
        mode: LockMode,
        timeout: Duration,
    ) -> TxnResult<LockResult> {
        let partition = self.partition(&resource);
        let deadline = Instant::now() + timeout;

        loop {
            {
                let mut locks = partition.locks.write();
                let entry = locks
                    .entry(resource.clone())
                    .or_insert_with(|| LockEntry::new(resource.clone()));

                if let Some(holder) = entry.get_holder(txn_id) {
                    if holder.mode == mode {
                        return Ok(LockResult::AlreadyHeld);
                    }
                    if !mode.can_upgrade_to(holder.mode) {
                        return Ok(LockResult::AlreadyHeld);
                    }
                }

                if entry.can_grant(mode, txn_id) {
                    let was_upgrade = entry.is_held_by(txn_id);
                    entry.add_holder(txn_id, mode);
                    partition.record_acquisition();
                    self.record_acquisition();

                    return Ok(if was_upgrade {
                        LockResult::Upgraded
                    } else {
                        LockResult::Granted
                    });
                }

                if timeout.is_zero() {
                    return Ok(LockResult::Timeout);
                }

                partition.record_contention();
                self.record_contention();
            }

            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(LockResult::Timeout);
            }

            std::thread::sleep(Duration::from_micros(100).min(remaining));
        }
    }

    pub fn try_acquire(
        &self,
        txn_id: TransactionId,
        resource: LockResource,
        mode: LockMode,
    ) -> TxnResult<LockResult> {
        self.acquire(txn_id, resource, mode, Duration::ZERO)
    }

    pub fn acquire_shared(
        &self,
        txn_id: TransactionId,
        resource: LockResource,
        timeout: Duration,
    ) -> TxnResult<LockResult> {
        self.acquire(txn_id, resource, LockMode::Shared, timeout)
    }

    pub fn acquire_exclusive(
        &self,
        txn_id: TransactionId,
        resource: LockResource,
        timeout: Duration,
    ) -> TxnResult<LockResult> {
        self.acquire(txn_id, resource, LockMode::Exclusive, timeout)
    }
}
```

### Condition Variable Based Waiting
```rust
// ecsdb-txn/src/lock/acquire.rs (continued)

use parking_lot::Condvar;
use std::sync::Arc;

pub struct WaitQueue {
    condvar: Condvar,
    mutex: parking_lot::Mutex<()>,
}

impl WaitQueue {
    pub fn new() -> Self {
        Self {
            condvar: Condvar::new(),
            mutex: parking_lot::Mutex::new(()),
        }
    }

    pub fn wait(&self, timeout: Duration) -> bool {
        let mut guard = self.mutex.lock();
        self.condvar.wait_for(&mut guard, timeout).timed_out()
    }

    pub fn notify_one(&self) {
        self.condvar.notify_one();
    }

    pub fn notify_all(&self) {
        self.condvar.notify_all();
    }
}

impl Default for WaitQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl LockManager {
    pub fn acquire_with_wait(
        &self,
        txn_id: TransactionId,
        resource: LockResource,
        mode: LockMode,
        timeout: Duration,
        wait_queue: &WaitQueue,
    ) -> TxnResult<LockResult> {
        let partition = self.partition(&resource);
        let deadline = Instant::now() + timeout;

        {
            let mut locks = partition.locks.write();
            let entry = locks
                .entry(resource.clone())
                .or_insert_with(|| LockEntry::new(resource.clone()));

            if entry.can_grant(mode, txn_id) {
                entry.add_holder(txn_id, mode);
                partition.record_acquisition();
                self.record_acquisition();
                return Ok(LockResult::Granted);
            }

            if timeout.is_zero() {
                return Ok(LockResult::Timeout);
            }

            partition.record_contention();
            self.record_contention();
        }

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(LockResult::Timeout);
            }

            let timed_out = wait_queue.wait(remaining);

            {
                let mut locks = partition.locks.write();
                if let Some(entry) = locks.get_mut(&resource) {
                    if entry.can_grant(mode, txn_id) {
                        entry.add_holder(txn_id, mode);
                        partition.record_acquisition();
                        self.record_acquisition();
                        return Ok(LockResult::Granted);
                    }
                }
            }

            if timed_out {
                return Ok(LockResult::Timeout);
            }
        }
    }
}
```

### Lock Release
```rust
// ecsdb-txn/src/lock/acquire.rs (continued)

impl LockManager {
    pub fn release(
        &self,
        txn_id: TransactionId,
        resource: &LockResource,
    ) -> TxnResult<bool> {
        let partition = self.partition(resource);

        let mut locks = partition.locks.write();

        if let Some(entry) = locks.get_mut(resource) {
            if entry.remove_holder(txn_id) {
                partition.record_release();
                self.record_release();

                if !entry.is_held() && !entry.has_waiters() {
                    locks.remove(resource);
                }

                return Ok(true);
            }
        }

        Ok(false)
    }

    pub fn release_all(&self, txn_id: TransactionId, resources: &[LockResource]) -> usize {
        let mut released = 0;

        for resource in resources {
            if self.release(txn_id, resource).unwrap_or(false) {
                released += 1;
            }
        }

        released
    }

    pub fn release_all_for_transaction(
        &self,
        txn_id: TransactionId,
    ) -> usize {
        let mut released = 0;

        for partition in self.partitions.iter() {
            let mut locks = partition.locks.write();
            let mut to_remove = Vec::new();

            for (resource, entry) in locks.iter_mut() {
                if entry.remove_holder(txn_id) {
                    released += 1;
                    partition.record_release();

                    if !entry.is_held() && !entry.has_waiters() {
                        to_remove.push(resource.clone());
                    }
                }
            }

            for resource in to_remove {
                locks.remove(&resource);
            }
        }

        self.global_stats.total_releases.fetch_add(released as u64, Ordering::Relaxed);
        released
    }
}
```

### RAII Lock Guard
```rust
// ecsdb-txn/src/lock/guard.rs

use super::*;
use std::sync::Arc;

pub struct LockGuard {
    manager: Arc<LockManager>,
    txn_id: TransactionId,
    resource: LockResource,
    mode: LockMode,
    released: bool,
}

impl LockGuard {
    pub fn new(
        manager: Arc<LockManager>,
        txn_id: TransactionId,
        resource: LockResource,
        mode: LockMode,
    ) -> Self {
        Self {
            manager,
            txn_id,
            resource,
            mode,
            released: false,
        }
    }

    pub fn resource(&self) -> &LockResource {
        &self.resource
    }

    pub fn mode(&self) -> LockMode {
        self.mode
    }

    pub fn txn_id(&self) -> TransactionId {
        self.txn_id
    }

    pub fn release(mut self) -> bool {
        self.do_release()
    }

    fn do_release(&mut self) -> bool {
        if self.released {
            return false;
        }

        self.released = true;
        self.manager.release(self.txn_id, &self.resource).unwrap_or(false)
    }

    pub fn upgrade(&mut self, new_mode: LockMode, timeout: Duration) -> TxnResult<LockResult> {
        if !self.mode.can_upgrade_to(new_mode) {
            return Ok(LockResult::AlreadyHeld);
        }

        let result = self.manager.acquire(
            self.txn_id,
            self.resource.clone(),
            new_mode,
            timeout,
        )?;

        if result.is_success() {
            self.mode = new_mode;
        }

        Ok(result)
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        self.do_release();
    }
}

impl LockManager {
    pub fn acquire_guard(
        self: &Arc<Self>,
        txn_id: TransactionId,
        resource: LockResource,
        mode: LockMode,
        timeout: Duration,
    ) -> TxnResult<Option<LockGuard>> {
        let result = self.acquire(txn_id, resource.clone(), mode, timeout)?;

        if result.is_success() {
            Ok(Some(LockGuard::new(
                Arc::clone(self),
                txn_id,
                resource,
                mode,
            )))
        } else {
            Ok(None)
        }
    }
}
```

### Transaction Lock Tracker
```rust
// ecsdb-txn/src/lock/tracker.rs

use super::*;
use smallvec::SmallVec;

pub struct TransactionLockTracker {
    locks: parking_lot::RwLock<SmallVec<[(LockResource, LockMode); 16]>>,
    lock_count: std::sync::atomic::AtomicUsize,
}

impl TransactionLockTracker {
    pub fn new() -> Self {
        Self {
            locks: parking_lot::RwLock::new(SmallVec::new()),
            lock_count: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub fn add(&self, resource: LockResource, mode: LockMode) {
        let mut locks = self.locks.write();

        if let Some(entry) = locks.iter_mut().find(|(r, _)| *r == resource) {
            if mode.strength() > entry.1.strength() {
                entry.1 = mode;
            }
        } else {
            locks.push((resource, mode));
            self.lock_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    pub fn remove(&self, resource: &LockResource) -> bool {
        let mut locks = self.locks.write();
        if let Some(pos) = locks.iter().position(|(r, _)| r == resource) {
            locks.remove(pos);
            self.lock_count.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    pub fn count(&self) -> usize {
        self.lock_count.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn get_all(&self) -> Vec<(LockResource, LockMode)> {
        self.locks.read().to_vec()
    }

    pub fn clear(&self) -> Vec<(LockResource, LockMode)> {
        let mut locks = self.locks.write();
        self.lock_count.store(0, std::sync::atomic::Ordering::Relaxed);
        std::mem::take(&mut *locks).to_vec()
    }

    pub fn has_exclusive_locks(&self) -> bool {
        self.locks.read().iter().any(|(_, mode)| *mode == LockMode::Exclusive)
    }
}

impl Default for TransactionLockTracker {
    fn default() -> Self {
        Self::new()
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/src/lock/acquire.rs` | Create | Lock acquisition/release |
| `ecsdb-txn/src/lock/guard.rs` | Create | RAII lock guard |
| `ecsdb-txn/src/lock/tracker.rs` | Create | Per-transaction lock tracking |
| `ecsdb-txn/src/lock/mod.rs` | Modify | Add submodules |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn test_acquire_release() {
        let manager = LockManager::new();
        let txn = TransactionId::from_parts(1, 100);
        let resource = LockResource::entity(Uuid::new_v4());

        let result = manager.acquire(
            txn,
            resource.clone(),
            LockMode::Exclusive,
            Duration::from_secs(1),
        ).unwrap();

        assert_eq!(result, LockResult::Granted);

        assert!(manager.release(txn, &resource).unwrap());
    }

    #[test]
    fn test_shared_locks_compatible() {
        let manager = LockManager::new();
        let resource = LockResource::entity(Uuid::new_v4());

        let txn1 = TransactionId::from_parts(1, 100);
        let txn2 = TransactionId::from_parts(1, 101);

        assert!(manager.acquire(txn1, resource.clone(), LockMode::Shared, Duration::from_secs(1)).unwrap().is_success());
        assert!(manager.acquire(txn2, resource.clone(), LockMode::Shared, Duration::from_secs(1)).unwrap().is_success());
    }

    #[test]
    fn test_exclusive_blocks() {
        let manager = LockManager::new();
        let resource = LockResource::entity(Uuid::new_v4());

        let txn1 = TransactionId::from_parts(1, 100);
        let txn2 = TransactionId::from_parts(1, 101);

        manager.acquire(txn1, resource.clone(), LockMode::Exclusive, Duration::from_secs(1)).unwrap();

        let result = manager.try_acquire(txn2, resource.clone(), LockMode::Shared).unwrap();
        assert_eq!(result, LockResult::Timeout);
    }

    #[test]
    fn test_lock_guard_auto_release() {
        let manager = Arc::new(LockManager::new());
        let txn = TransactionId::from_parts(1, 100);
        let resource = LockResource::entity(Uuid::new_v4());

        {
            let _guard = manager.acquire_guard(
                txn,
                resource.clone(),
                LockMode::Exclusive,
                Duration::from_secs(1),
            ).unwrap().unwrap();
        }

        let txn2 = TransactionId::from_parts(1, 101);
        let result = manager.try_acquire(txn2, resource, LockMode::Exclusive).unwrap();
        assert_eq!(result, LockResult::Granted);
    }

    #[test]
    fn test_lock_upgrade() {
        let manager = Arc::new(LockManager::new());
        let txn = TransactionId::from_parts(1, 100);
        let resource = LockResource::entity(Uuid::new_v4());

        let mut guard = manager.acquire_guard(
            txn,
            resource.clone(),
            LockMode::Shared,
            Duration::from_secs(1),
        ).unwrap().unwrap();

        let result = guard.upgrade(LockMode::Exclusive, Duration::from_secs(1)).unwrap();
        assert_eq!(result, LockResult::Upgraded);
        assert_eq!(guard.mode(), LockMode::Exclusive);
    }
}
```

## Performance Considerations
- Spin-wait with short sleeps for low-contention scenarios
- Condition variable for high-contention waits
- SmallVec in tracker avoids allocation for typical transaction sizes
- Batch release scans partitions once per transaction

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Lock acquisition/release verified thread-safe
- [ ] Timeout behavior tested
- [ ] Documentation added for public types
