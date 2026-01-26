# TICKET-11-013: Garbage Collection

## Metadata
- **Sprint:** 11
- **Priority:** P1
- **Complexity:** L
- **Depends On:** TICKET-11-006, TICKET-11-012
- **Blocks:** None

## Description
Implement epoch-based garbage collection for safe reclamation of old tuple versions that are no longer visible to any active transaction. The GC system uses epochs to track the oldest active transaction and reclaims versions that are invisible to all possible future readers.

## Acceptance Criteria
- [ ] Epoch-based safe point computation
- [ ] Version chain truncation for old versions
- [ ] Background GC thread with configurable interval
- [ ] GC statistics and monitoring
- [ ] Integration with transaction manager
- [ ] Memory-safe reclamation using crossbeam-epoch

## Technical Details

### Epoch and Safe Point
```
Garbage Collection Strategy:

1. Safe Point Computation:
   - Find xmin of oldest active transaction (oldest_active_xmin)
   - Any version with xmax < oldest_active_xmin is invisible to all
   - Such versions can be safely reclaimed

2. Epoch-Based Reclamation:
   - Use crossbeam-epoch for safe memory reclamation
   - Defer destruction until no thread can access the data
   - Periodic epoch advancement triggers actual deallocation

Timeline:
─────────────────────────────────────────────────────────────────────►
    │         │              │              │
    V1        V2             V3             now
  (xmax=T1) (xmax=T2)     (current)
             │
             └── If T2 < oldest_active_xmin, V1 can be reclaimed
```

### Data Structures
```rust
// ecsdb-txn/src/gc.rs

use crate::id::TransactionId;
use crate::manager::TransactionManager;
use crate::version::VersionChain;
use crossbeam_epoch::{self as epoch, Guard};
use parking_lot::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct GcConfig {
    pub interval: Duration,
    pub batch_size: usize,
    pub enabled: bool,
    pub min_versions_to_keep: usize,
}

impl Default for GcConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_millis(100),
            batch_size: 1000,
            enabled: true,
            min_versions_to_keep: 1,
        }
    }
}

#[derive(Debug, Default)]
pub struct GcStats {
    pub runs: AtomicU64,
    pub versions_scanned: AtomicU64,
    pub versions_reclaimed: AtomicU64,
    pub bytes_reclaimed: AtomicU64,
    pub last_run_duration_ns: AtomicU64,
    pub last_safe_point: RwLock<TransactionId>,
}

impl GcStats {
    pub fn record_run(&self, scanned: u64, reclaimed: u64, duration: Duration) {
        self.runs.fetch_add(1, Ordering::Relaxed);
        self.versions_scanned.fetch_add(scanned, Ordering::Relaxed);
        self.versions_reclaimed.fetch_add(reclaimed, Ordering::Relaxed);
        self.last_run_duration_ns.store(duration.as_nanos() as u64, Ordering::Relaxed);
    }

    pub fn update_safe_point(&self, safe_point: TransactionId) {
        *self.last_safe_point.write() = safe_point;
    }
}
```

### Safe Point Calculator
```rust
// ecsdb-txn/src/gc.rs (continued)

pub struct SafePointCalculator {
    txn_manager: Arc<TransactionManager>,
}

impl SafePointCalculator {
    pub fn new(txn_manager: Arc<TransactionManager>) -> Self {
        Self { txn_manager }
    }

    pub fn compute_safe_point(&self) -> TransactionId {
        let transactions = self.txn_manager.transactions.read();

        let oldest_active = transactions
            .iter()
            .filter(|(_, txn)| txn.is_active())
            .map(|(id, _)| *id)
            .min();

        match oldest_active {
            Some(id) => id,
            None => self.txn_manager.id_allocator.current(),
        }
    }

    pub fn is_reclaimable(&self, xmax: TransactionId, safe_point: TransactionId) -> bool {
        xmax.is_valid() && xmax < safe_point
    }
}
```

### Version Chain Cleaner
```rust
// ecsdb-txn/src/gc.rs (continued)

pub struct VersionChainCleaner {
    safe_point: TransactionId,
    min_versions: usize,
    stats: GcStats,
}

impl VersionChainCleaner {
    pub fn new(safe_point: TransactionId, min_versions: usize) -> Self {
        Self {
            safe_point,
            min_versions,
            stats: GcStats::default(),
        }
    }

    pub fn clean<T>(&self, chain: &VersionChain<T>, guard: &Guard) -> usize {
        let version_count = chain.version_count() as usize;

        if version_count <= self.min_versions {
            return 0;
        }

        chain.truncate_before(self.safe_point, guard)
    }

    pub fn clean_batch<T>(
        &self,
        chains: &[&VersionChain<T>],
        guard: &Guard,
    ) -> usize {
        let mut total_reclaimed = 0;

        for chain in chains {
            total_reclaimed += self.clean(*chain, guard);
        }

        total_reclaimed
    }
}
```

### Garbage Collector
```rust
// ecsdb-txn/src/gc.rs (continued)

use std::thread::{self, JoinHandle};

pub trait GcTarget: Send + Sync {
    fn collect(&self, safe_point: TransactionId, guard: &Guard) -> GcResult;
}

#[derive(Debug, Default)]
pub struct GcResult {
    pub versions_scanned: u64,
    pub versions_reclaimed: u64,
    pub bytes_reclaimed: u64,
}

impl GcResult {
    pub fn merge(&mut self, other: GcResult) {
        self.versions_scanned += other.versions_scanned;
        self.versions_reclaimed += other.versions_reclaimed;
        self.bytes_reclaimed += other.bytes_reclaimed;
    }
}

pub struct GarbageCollector {
    config: GcConfig,
    safe_point_calc: SafePointCalculator,
    targets: RwLock<Vec<Arc<dyn GcTarget>>>,
    stats: Arc<GcStats>,
    running: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl GarbageCollector {
    pub fn new(txn_manager: Arc<TransactionManager>, config: GcConfig) -> Self {
        Self {
            config,
            safe_point_calc: SafePointCalculator::new(txn_manager),
            targets: RwLock::new(Vec::new()),
            stats: Arc::new(GcStats::default()),
            running: Arc::new(AtomicBool::new(false)),
            handle: None,
        }
    }

    pub fn register_target(&self, target: Arc<dyn GcTarget>) {
        self.targets.write().push(target);
    }

    pub fn run_once(&self) -> GcResult {
        let start = Instant::now();
        let safe_point = self.safe_point_calc.compute_safe_point();

        self.stats.update_safe_point(safe_point);

        let guard = &epoch::pin();

        let mut total_result = GcResult::default();

        for target in self.targets.read().iter() {
            let result = target.collect(safe_point, guard);
            total_result.merge(result);
        }

        epoch::pin().flush();

        let duration = start.elapsed();
        self.stats.record_run(
            total_result.versions_scanned,
            total_result.versions_reclaimed,
            duration,
        );

        total_result
    }

    pub fn start(&mut self) {
        if !self.config.enabled || self.running.load(Ordering::SeqCst) {
            return;
        }

        self.running.store(true, Ordering::SeqCst);

        let running = Arc::clone(&self.running);
        let stats = Arc::clone(&self.stats);
        let interval = self.config.interval;
        let targets = self.targets.read().clone();
        let safe_point_calc = SafePointCalculator::new(
            Arc::clone(&self.safe_point_calc.txn_manager)
        );

        self.handle = Some(thread::spawn(move || {
            while running.load(Ordering::SeqCst) {
                let start = Instant::now();
                let safe_point = safe_point_calc.compute_safe_point();

                stats.update_safe_point(safe_point);

                let guard = &epoch::pin();
                let mut total = GcResult::default();

                for target in &targets {
                    let result = target.collect(safe_point, guard);
                    total.merge(result);
                }

                epoch::pin().flush();

                let duration = start.elapsed();
                stats.record_run(
                    total.versions_scanned,
                    total.versions_reclaimed,
                    duration,
                );

                if duration < interval {
                    thread::sleep(interval - duration);
                }
            }
        }));
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);

        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    pub fn stats(&self) -> &Arc<GcStats> {
        &self.stats
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

impl Drop for GarbageCollector {
    fn drop(&mut self) {
        self.stop();
    }
}
```

### Transaction Cleanup Target
```rust
// ecsdb-txn/src/gc.rs (continued)

pub struct TransactionCleanupTarget {
    txn_manager: Arc<TransactionManager>,
    retention_threshold: TransactionId,
}

impl TransactionCleanupTarget {
    pub fn new(txn_manager: Arc<TransactionManager>) -> Self {
        Self {
            txn_manager,
            retention_threshold: TransactionId::INVALID,
        }
    }

    pub fn with_retention(mut self, threshold: TransactionId) -> Self {
        self.retention_threshold = threshold;
        self
    }
}

impl GcTarget for TransactionCleanupTarget {
    fn collect(&self, safe_point: TransactionId, _guard: &Guard) -> GcResult {
        let cleanup_point = if self.retention_threshold.is_valid() {
            std::cmp::min(safe_point, self.retention_threshold)
        } else {
            safe_point
        };

        self.txn_manager.cleanup_committed(cleanup_point);

        GcResult::default()
    }
}
```

### Epoch Advancement
```rust
// ecsdb-txn/src/gc.rs (continued)

pub struct EpochAdvancer {
    last_advance: RwLock<Instant>,
    interval: Duration,
}

impl EpochAdvancer {
    pub fn new(interval: Duration) -> Self {
        Self {
            last_advance: RwLock::new(Instant::now()),
            interval,
        }
    }

    pub fn maybe_advance(&self) {
        let mut last = self.last_advance.write();

        if last.elapsed() >= self.interval {
            epoch::pin().flush();
            *last = Instant::now();
        }
    }

    pub fn force_advance(&self) {
        epoch::pin().flush();
        *self.last_advance.write() = Instant::now();
    }
}

impl Default for EpochAdvancer {
    fn default() -> Self {
        Self::new(Duration::from_millis(10))
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/src/gc.rs` | Create | Garbage collection implementation |
| `ecsdb-txn/src/lib.rs` | Modify | Add gc module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn make_txn(seq: u64) -> TransactionId {
        TransactionId::from_parts(1, seq)
    }

    #[test]
    fn test_safe_point_no_active() {
        let manager = Arc::new(TransactionManager::default());
        let calc = SafePointCalculator::new(Arc::clone(&manager));

        let safe_point = calc.compute_safe_point();
        assert!(safe_point.is_valid());
    }

    #[test]
    fn test_safe_point_with_active() {
        let manager = Arc::new(TransactionManager::default());

        let _h1 = manager.begin().unwrap();
        let _h2 = manager.begin().unwrap();

        let calc = SafePointCalculator::new(Arc::clone(&manager));
        let safe_point = calc.compute_safe_point();

        assert!(safe_point <= _h1.id());
    }

    #[test]
    fn test_reclaimable() {
        let manager = Arc::new(TransactionManager::default());
        let calc = SafePointCalculator::new(manager);

        let safe_point = make_txn(100);

        assert!(calc.is_reclaimable(make_txn(50), safe_point));
        assert!(!calc.is_reclaimable(make_txn(150), safe_point));
        assert!(!calc.is_reclaimable(TransactionId::INVALID, safe_point));
    }

    #[test]
    fn test_gc_stats() {
        let stats = GcStats::default();

        stats.record_run(100, 50, Duration::from_millis(10));
        stats.record_run(200, 100, Duration::from_millis(20));

        assert_eq!(stats.runs.load(Ordering::Relaxed), 2);
        assert_eq!(stats.versions_scanned.load(Ordering::Relaxed), 300);
        assert_eq!(stats.versions_reclaimed.load(Ordering::Relaxed), 150);
    }

    #[test]
    fn test_gc_result_merge() {
        let mut r1 = GcResult {
            versions_scanned: 100,
            versions_reclaimed: 50,
            bytes_reclaimed: 1000,
        };

        let r2 = GcResult {
            versions_scanned: 200,
            versions_reclaimed: 100,
            bytes_reclaimed: 2000,
        };

        r1.merge(r2);

        assert_eq!(r1.versions_scanned, 300);
        assert_eq!(r1.versions_reclaimed, 150);
        assert_eq!(r1.bytes_reclaimed, 3000);
    }

    #[test]
    fn test_epoch_advancer() {
        let advancer = EpochAdvancer::new(Duration::from_millis(1));

        advancer.force_advance();

        thread::sleep(Duration::from_millis(5));

        advancer.maybe_advance();
    }
}
```

## Performance Considerations
- Background GC runs at configurable intervals
- Epoch-based reclamation avoids blocking operations
- Batch processing reduces overhead per version
- Safe point computation is O(active transactions)
- Deferred destruction spreads deallocation cost

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Background GC tested under load
- [ ] Memory reclamation verified
- [ ] Documentation added for public types
