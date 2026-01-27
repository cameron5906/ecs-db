//! Garbage collection for old tuple versions.
//!
//! This module provides epoch-based garbage collection for safe reclamation
//! of old tuple versions that are no longer visible to any active transaction.
//!
//! # Architecture
//!
//! The GC system uses epochs to track the oldest active transaction and
//! reclaims versions that are invisible to all possible future readers.
//!
//! ```text
//! Garbage Collection Strategy:
//!
//! 1. Safe Point Computation:
//!    - Find xmin of oldest active transaction (oldest_active_xmin)
//!    - Any version with xmax < oldest_active_xmin is invisible to all
//!    - Such versions can be safely reclaimed
//!
//! 2. Epoch-Based Reclamation:
//!    - Use crossbeam-epoch for safe memory reclamation
//!    - Defer destruction until no thread can access the data
//!    - Periodic epoch advancement triggers actual deallocation
//!
//! Timeline:
//! ─────────────────────────────────────────────────────────────────────►
//!     │         │              │              │
//!     V1        V2             V3             now
//!   (xmax=T1) (xmax=T2)     (current)
//!              │
//!              └── If T2 < oldest_active_xmin, V1 can be reclaimed
//! ```

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_epoch::{self as epoch, Guard};
use parking_lot::RwLock;

use crate::id::TransactionId;
use crate::manager::TransactionManager;
use crate::version::VersionChain;

// ============================================================================
// Configuration
// ============================================================================

/// Configuration for garbage collection.
#[derive(Debug, Clone)]
pub struct GcConfig {
    /// Interval between GC runs.
    pub interval: Duration,
    /// Maximum number of items to process per run.
    pub batch_size: usize,
    /// Whether GC is enabled.
    pub enabled: bool,
    /// Minimum number of versions to keep per entity.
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

impl GcConfig {
    /// Create a new config with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the GC interval.
    pub fn interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }

    /// Set the batch size.
    pub fn batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size;
        self
    }

    /// Enable or disable GC.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Set minimum versions to keep.
    pub fn min_versions_to_keep(mut self, min: usize) -> Self {
        self.min_versions_to_keep = min;
        self
    }
}

// ============================================================================
// Statistics
// ============================================================================

/// Statistics from garbage collection runs.
#[derive(Debug, Default)]
pub struct GcStats {
    /// Number of GC runs completed.
    pub runs: AtomicU64,
    /// Total versions scanned.
    pub versions_scanned: AtomicU64,
    /// Total versions reclaimed.
    pub versions_reclaimed: AtomicU64,
    /// Total bytes reclaimed.
    pub bytes_reclaimed: AtomicU64,
    /// Duration of last run in nanoseconds.
    pub last_run_duration_ns: AtomicU64,
    /// Last computed safe point.
    last_safe_point: RwLock<TransactionId>,
}

impl GcStats {
    /// Create new empty statistics.
    pub fn new() -> Self {
        Self {
            runs: AtomicU64::new(0),
            versions_scanned: AtomicU64::new(0),
            versions_reclaimed: AtomicU64::new(0),
            bytes_reclaimed: AtomicU64::new(0),
            last_run_duration_ns: AtomicU64::new(0),
            last_safe_point: RwLock::new(TransactionId::INVALID),
        }
    }

    /// Record a completed GC run.
    pub fn record_run(&self, scanned: u64, reclaimed: u64, duration: Duration) {
        self.runs.fetch_add(1, Ordering::Relaxed);
        self.versions_scanned.fetch_add(scanned, Ordering::Relaxed);
        self.versions_reclaimed.fetch_add(reclaimed, Ordering::Relaxed);
        self.last_run_duration_ns
            .store(duration.as_nanos() as u64, Ordering::Relaxed);
    }

    /// Record bytes reclaimed.
    pub fn record_bytes(&self, bytes: u64) {
        self.bytes_reclaimed.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Update the last safe point.
    pub fn update_safe_point(&self, safe_point: TransactionId) {
        *self.last_safe_point.write() = safe_point;
    }

    /// Get the last safe point.
    pub fn last_safe_point(&self) -> TransactionId {
        *self.last_safe_point.read()
    }

    /// Get a snapshot of the statistics.
    pub fn snapshot(&self) -> GcStatsSnapshot {
        GcStatsSnapshot {
            runs: self.runs.load(Ordering::Relaxed),
            versions_scanned: self.versions_scanned.load(Ordering::Relaxed),
            versions_reclaimed: self.versions_reclaimed.load(Ordering::Relaxed),
            bytes_reclaimed: self.bytes_reclaimed.load(Ordering::Relaxed),
            last_run_duration_ns: self.last_run_duration_ns.load(Ordering::Relaxed),
            last_safe_point: *self.last_safe_point.read(),
        }
    }
}

/// A point-in-time snapshot of GC statistics.
#[derive(Debug, Clone, Default)]
pub struct GcStatsSnapshot {
    /// Number of GC runs completed.
    pub runs: u64,
    /// Total versions scanned.
    pub versions_scanned: u64,
    /// Total versions reclaimed.
    pub versions_reclaimed: u64,
    /// Total bytes reclaimed.
    pub bytes_reclaimed: u64,
    /// Duration of last run in nanoseconds.
    pub last_run_duration_ns: u64,
    /// Last computed safe point.
    pub last_safe_point: TransactionId,
}

// ============================================================================
// GC Horizon (legacy compatibility)
// ============================================================================

/// Tracks which transaction IDs are safe to garbage collect.
///
/// A transaction ID is safe to GC if no active transaction can see
/// versions created by that transaction.
#[derive(Debug)]
pub struct GcHorizon {
    /// The oldest transaction ID that might still be visible.
    horizon: TransactionId,
    /// Active transaction IDs to exclude from GC.
    active_txns: HashSet<TransactionId>,
    /// Last update time.
    last_update: Instant,
}

impl GcHorizon {
    /// Create a new GC horizon.
    pub fn new(horizon: TransactionId) -> Self {
        Self {
            horizon,
            active_txns: HashSet::new(),
            last_update: Instant::now(),
        }
    }

    /// Update the horizon based on active transactions.
    pub fn update(
        &mut self,
        xmin: TransactionId,
        active: impl IntoIterator<Item = TransactionId>,
    ) {
        self.horizon = xmin;
        self.active_txns = active.into_iter().collect();
        self.last_update = Instant::now();
    }

    /// Get the current horizon.
    pub fn horizon(&self) -> TransactionId {
        self.horizon
    }

    /// Check if a transaction ID is safe to garbage collect.
    pub fn can_gc(&self, xmax: TransactionId) -> bool {
        if !xmax.is_valid() {
            return false;
        }
        if self.active_txns.contains(&xmax) {
            return false;
        }
        xmax.precedes(self.horizon)
    }

    /// Check if a version with given xmin/xmax can be garbage collected.
    pub fn can_gc_version(&self, xmin: TransactionId, xmax: TransactionId) -> bool {
        if !xmax.is_valid() {
            return false;
        }
        self.can_gc(xmax) && xmin.precedes(self.horizon)
    }

    /// Get the time since last update.
    pub fn age(&self) -> Duration {
        self.last_update.elapsed()
    }
}

impl Default for GcHorizon {
    fn default() -> Self {
        Self::new(TransactionId::FIRST_NORMAL)
    }
}

// ============================================================================
// Safe Point Calculator
// ============================================================================

/// Calculates the safe point for garbage collection.
///
/// The safe point is the oldest transaction ID that might still be visible.
/// Any version superseded before this point can be safely reclaimed.
pub struct SafePointCalculator {
    txn_manager: Arc<TransactionManager>,
}

impl SafePointCalculator {
    /// Create a new safe point calculator.
    pub fn new(txn_manager: Arc<TransactionManager>) -> Self {
        Self { txn_manager }
    }

    /// Compute the current safe point.
    ///
    /// Returns the xmin of the oldest active transaction, or the current
    /// transaction ID if no transactions are active.
    pub fn compute_safe_point(&self) -> TransactionId {
        self.txn_manager.xmin()
    }

    /// Check if a version is reclaimable.
    ///
    /// A version is reclaimable if it was deleted (xmax is set) and
    /// the deleting transaction is older than the safe point.
    pub fn is_reclaimable(&self, xmax: TransactionId, safe_point: TransactionId) -> bool {
        xmax.is_valid() && xmax < safe_point
    }
}

// ============================================================================
// Version Chain Cleaner
// ============================================================================

/// Cleans old versions from version chains.
pub struct VersionChainCleaner {
    safe_point: TransactionId,
    min_versions: usize,
}

impl VersionChainCleaner {
    /// Create a new version chain cleaner.
    pub fn new(safe_point: TransactionId, min_versions: usize) -> Self {
        Self {
            safe_point,
            min_versions,
        }
    }

    /// Clean a single version chain.
    ///
    /// Returns the number of versions reclaimed.
    pub fn clean<T>(&self, chain: &VersionChain<T>, guard: &Guard) -> usize {
        let version_count = chain.version_count() as usize;

        if version_count <= self.min_versions {
            return 0;
        }

        chain.truncate_before(self.safe_point, guard)
    }

    /// Clean a batch of version chains.
    ///
    /// Returns the total number of versions reclaimed.
    pub fn clean_batch<T>(&self, chains: &[&VersionChain<T>], guard: &Guard) -> usize {
        let mut total_reclaimed = 0;

        for chain in chains {
            total_reclaimed += self.clean(*chain, guard);
        }

        total_reclaimed
    }
}

// ============================================================================
// GC Result
// ============================================================================

/// Result of a garbage collection run.
#[derive(Debug, Default, Clone)]
pub struct GcResult {
    /// Number of versions scanned.
    pub versions_scanned: u64,
    /// Number of versions reclaimed.
    pub versions_reclaimed: u64,
    /// Bytes reclaimed.
    pub bytes_reclaimed: u64,
}

impl GcResult {
    /// Create a new empty result.
    pub fn new() -> Self {
        Self::default()
    }

    /// Merge another result into this one.
    pub fn merge(&mut self, other: GcResult) {
        self.versions_scanned += other.versions_scanned;
        self.versions_reclaimed += other.versions_reclaimed;
        self.bytes_reclaimed += other.bytes_reclaimed;
    }
}

// ============================================================================
// GC Target Trait
// ============================================================================

/// Trait for types that can be garbage collected.
pub trait GcTarget: Send + Sync {
    /// Perform garbage collection.
    ///
    /// # Arguments
    /// * `safe_point` - Versions older than this can be reclaimed
    /// * `guard` - Epoch guard for safe memory reclamation
    ///
    /// # Returns
    /// The result of the collection operation.
    fn collect(&self, safe_point: TransactionId, guard: &Guard) -> GcResult;
}

// ============================================================================
// Transaction Cleanup Target
// ============================================================================

/// GC target that cleans up finished transactions.
pub struct TransactionCleanupTarget {
    txn_manager: Arc<TransactionManager>,
    retention_threshold: Option<TransactionId>,
}

impl TransactionCleanupTarget {
    /// Create a new transaction cleanup target.
    pub fn new(txn_manager: Arc<TransactionManager>) -> Self {
        Self {
            txn_manager,
            retention_threshold: None,
        }
    }

    /// Set a retention threshold.
    ///
    /// Transactions older than this will be cleaned up regardless of safe point.
    pub fn with_retention(mut self, threshold: TransactionId) -> Self {
        self.retention_threshold = Some(threshold);
        self
    }
}

impl GcTarget for TransactionCleanupTarget {
    fn collect(&self, safe_point: TransactionId, _guard: &Guard) -> GcResult {
        let cleanup_point = match self.retention_threshold {
            Some(threshold) if threshold < safe_point => threshold,
            _ => safe_point,
        };

        self.txn_manager.cleanup_finished(cleanup_point);

        GcResult::default()
    }
}

// ============================================================================
// Epoch Advancer
// ============================================================================

/// Manages crossbeam epoch advancement for safe memory reclamation.
pub struct EpochAdvancer {
    last_advance: RwLock<Instant>,
    interval: Duration,
}

impl EpochAdvancer {
    /// Create a new epoch advancer with the given interval.
    pub fn new(interval: Duration) -> Self {
        Self {
            last_advance: RwLock::new(Instant::now()),
            interval,
        }
    }

    /// Advance the epoch if enough time has passed.
    pub fn maybe_advance(&self) {
        let mut last = self.last_advance.write();

        if last.elapsed() >= self.interval {
            epoch::pin().flush();
            *last = Instant::now();
        }
    }

    /// Force an epoch advancement.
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

// ============================================================================
// Garbage Collector
// ============================================================================

/// The main garbage collector.
///
/// Coordinates garbage collection across all registered targets using
/// epoch-based safe memory reclamation.
pub struct GarbageCollector {
    /// Configuration.
    config: GcConfig,
    /// Safe point calculator.
    safe_point_calc: SafePointCalculator,
    /// Registered GC targets.
    targets: RwLock<Vec<Arc<dyn GcTarget>>>,
    /// Statistics.
    stats: Arc<GcStats>,
    /// Whether the background thread is running.
    running: Arc<AtomicBool>,
    /// Background thread handle.
    handle: Option<JoinHandle<()>>,
    /// Epoch advancer.
    epoch_advancer: EpochAdvancer,
}

impl GarbageCollector {
    /// Create a new garbage collector.
    pub fn new(txn_manager: Arc<TransactionManager>, config: GcConfig) -> Self {
        Self {
            config,
            safe_point_calc: SafePointCalculator::new(txn_manager),
            targets: RwLock::new(Vec::new()),
            stats: Arc::new(GcStats::new()),
            running: Arc::new(AtomicBool::new(false)),
            handle: None,
            epoch_advancer: EpochAdvancer::default(),
        }
    }

    /// Register a target for garbage collection.
    pub fn register_target(&self, target: Arc<dyn GcTarget>) {
        self.targets.write().push(target);
    }

    /// Run a single garbage collection pass.
    ///
    /// Returns the combined result from all targets.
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

        // Advance epoch to trigger deferred destruction
        self.epoch_advancer.force_advance();

        let duration = start.elapsed();
        self.stats.record_run(
            total_result.versions_scanned,
            total_result.versions_reclaimed,
            duration,
        );

        if total_result.bytes_reclaimed > 0 {
            self.stats.record_bytes(total_result.bytes_reclaimed);
        }

        total_result
    }

    /// Start the background GC thread.
    pub fn start(&mut self) {
        if !self.config.enabled || self.running.load(Ordering::SeqCst) {
            return;
        }

        self.running.store(true, Ordering::SeqCst);

        let running = Arc::clone(&self.running);
        let stats = Arc::clone(&self.stats);
        let interval = self.config.interval;
        let targets: Vec<_> = self.targets.read().clone();
        let safe_point_calc = SafePointCalculator::new(Arc::clone(
            &self.safe_point_calc.txn_manager,
        ));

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
                stats.record_run(total.versions_scanned, total.versions_reclaimed, duration);

                if total.bytes_reclaimed > 0 {
                    stats.record_bytes(total.bytes_reclaimed);
                }

                if duration < interval {
                    thread::sleep(interval - duration);
                }
            }
        }));
    }

    /// Stop the background GC thread.
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);

        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    /// Get the statistics.
    pub fn stats(&self) -> &Arc<GcStats> {
        &self.stats
    }

    /// Check if the background thread is running.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Get the configuration.
    pub fn config(&self) -> &GcConfig {
        &self.config
    }
}

impl Drop for GarbageCollector {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_txn(seq: u64) -> TransactionId {
        TransactionId::new(seq)
    }

    #[test]
    fn test_gc_config_default() {
        let config = GcConfig::default();
        assert_eq!(config.interval, Duration::from_millis(100));
        assert_eq!(config.batch_size, 1000);
        assert!(config.enabled);
        assert_eq!(config.min_versions_to_keep, 1);
    }

    #[test]
    fn test_gc_config_builder() {
        let config = GcConfig::new()
            .interval(Duration::from_secs(1))
            .batch_size(500)
            .enabled(false)
            .min_versions_to_keep(2);

        assert_eq!(config.interval, Duration::from_secs(1));
        assert_eq!(config.batch_size, 500);
        assert!(!config.enabled);
        assert_eq!(config.min_versions_to_keep, 2);
    }

    #[test]
    fn test_gc_stats_new() {
        let stats = GcStats::new();
        assert_eq!(stats.runs.load(Ordering::Relaxed), 0);
        assert_eq!(stats.versions_scanned.load(Ordering::Relaxed), 0);
        assert_eq!(stats.versions_reclaimed.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn test_gc_stats_record_run() {
        let stats = GcStats::new();

        stats.record_run(100, 50, Duration::from_millis(10));
        stats.record_run(200, 100, Duration::from_millis(20));

        assert_eq!(stats.runs.load(Ordering::Relaxed), 2);
        assert_eq!(stats.versions_scanned.load(Ordering::Relaxed), 300);
        assert_eq!(stats.versions_reclaimed.load(Ordering::Relaxed), 150);
    }

    #[test]
    fn test_gc_stats_record_bytes() {
        let stats = GcStats::new();

        stats.record_bytes(1000);
        stats.record_bytes(2000);

        assert_eq!(stats.bytes_reclaimed.load(Ordering::Relaxed), 3000);
    }

    #[test]
    fn test_gc_stats_update_safe_point() {
        let stats = GcStats::new();
        let txn = make_txn(100);

        stats.update_safe_point(txn);

        assert_eq!(stats.last_safe_point(), txn);
    }

    #[test]
    fn test_gc_stats_snapshot() {
        let stats = GcStats::new();
        stats.record_run(100, 50, Duration::from_millis(10));
        stats.update_safe_point(make_txn(42));

        let snapshot = stats.snapshot();

        assert_eq!(snapshot.runs, 1);
        assert_eq!(snapshot.versions_scanned, 100);
        assert_eq!(snapshot.versions_reclaimed, 50);
        assert_eq!(snapshot.last_safe_point, make_txn(42));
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
    fn test_gc_horizon_new() {
        let horizon = GcHorizon::new(make_txn(10));
        assert_eq!(horizon.horizon(), make_txn(10));
    }

    #[test]
    fn test_gc_horizon_update() {
        let mut horizon = GcHorizon::new(make_txn(5));
        horizon.update(make_txn(10), vec![make_txn(11), make_txn(12)]);

        assert_eq!(horizon.horizon(), make_txn(10));
    }

    #[test]
    fn test_gc_horizon_can_gc_invalid() {
        let horizon = GcHorizon::new(make_txn(10));
        assert!(!horizon.can_gc(TransactionId::INVALID));
    }

    #[test]
    fn test_gc_horizon_can_gc_old() {
        let horizon = GcHorizon::new(make_txn(10));
        assert!(horizon.can_gc(make_txn(5)));
    }

    #[test]
    fn test_gc_horizon_can_gc_new() {
        let horizon = GcHorizon::new(make_txn(10));
        assert!(!horizon.can_gc(make_txn(15)));
    }

    #[test]
    fn test_gc_horizon_can_gc_active() {
        let mut horizon = GcHorizon::new(make_txn(10));
        horizon.update(make_txn(10), vec![make_txn(5)]);

        assert!(!horizon.can_gc(make_txn(5)));
    }

    #[test]
    fn test_gc_horizon_can_gc_version() {
        let horizon = GcHorizon::new(make_txn(10));

        assert!(horizon.can_gc_version(make_txn(3), make_txn(5)));
        assert!(!horizon.can_gc_version(make_txn(3), TransactionId::INVALID));
        assert!(!horizon.can_gc_version(make_txn(3), make_txn(15)));
    }

    #[test]
    fn test_safe_point_calculator_no_active() {
        let manager = Arc::new(TransactionManager::new());
        let calc = SafePointCalculator::new(Arc::clone(&manager));

        let safe_point = calc.compute_safe_point();
        assert!(safe_point.is_valid() || safe_point == TransactionId::FIRST_NORMAL);
    }

    #[test]
    fn test_safe_point_calculator_with_active() {
        let manager = Arc::new(TransactionManager::new());

        let txn1 = manager.begin().unwrap();
        let _txn2 = manager.begin().unwrap();

        let calc = SafePointCalculator::new(Arc::clone(&manager));
        let safe_point = calc.compute_safe_point();

        assert!(safe_point <= txn1);
    }

    #[test]
    fn test_safe_point_calculator_is_reclaimable() {
        let manager = Arc::new(TransactionManager::new());
        let calc = SafePointCalculator::new(manager);

        let safe_point = make_txn(100);

        assert!(calc.is_reclaimable(make_txn(50), safe_point));
        assert!(!calc.is_reclaimable(make_txn(150), safe_point));
        assert!(!calc.is_reclaimable(TransactionId::INVALID, safe_point));
    }

    #[test]
    fn test_epoch_advancer_new() {
        let advancer = EpochAdvancer::new(Duration::from_millis(10));
        advancer.force_advance();
    }

    #[test]
    fn test_epoch_advancer_maybe_advance() {
        let advancer = EpochAdvancer::new(Duration::from_millis(1));

        advancer.force_advance();

        thread::sleep(Duration::from_millis(5));

        advancer.maybe_advance();
    }

    #[test]
    fn test_garbage_collector_new() {
        let manager = Arc::new(TransactionManager::new());
        let gc = GarbageCollector::new(manager, GcConfig::default());

        assert!(!gc.is_running());
        assert!(gc.config().enabled);
    }

    #[test]
    fn test_garbage_collector_run_once_empty() {
        let manager = Arc::new(TransactionManager::new());
        let gc = GarbageCollector::new(manager, GcConfig::default());

        let result = gc.run_once();

        assert_eq!(result.versions_scanned, 0);
        assert_eq!(result.versions_reclaimed, 0);
    }

    #[test]
    fn test_garbage_collector_with_transaction_target() {
        let manager = Arc::new(TransactionManager::new());
        let gc = GarbageCollector::new(Arc::clone(&manager), GcConfig::default());

        let target = Arc::new(TransactionCleanupTarget::new(Arc::clone(&manager)));
        gc.register_target(target);

        let _txn = manager.begin().unwrap();
        let result = gc.run_once();

        assert_eq!(result.versions_scanned, 0);
    }

    #[test]
    fn test_garbage_collector_stats() {
        let manager = Arc::new(TransactionManager::new());
        let gc = GarbageCollector::new(manager, GcConfig::default());

        gc.run_once();
        gc.run_once();

        let stats = gc.stats().snapshot();
        assert_eq!(stats.runs, 2);
    }

    #[test]
    fn test_garbage_collector_start_stop() {
        let manager = Arc::new(TransactionManager::new());
        let mut gc = GarbageCollector::new(manager, GcConfig::default().interval(Duration::from_millis(10)));

        gc.start();
        assert!(gc.is_running());

        thread::sleep(Duration::from_millis(50));

        gc.stop();
        assert!(!gc.is_running());

        let stats = gc.stats().snapshot();
        assert!(stats.runs > 0);
    }

    #[test]
    fn test_garbage_collector_disabled() {
        let manager = Arc::new(TransactionManager::new());
        let mut gc = GarbageCollector::new(manager, GcConfig::default().enabled(false));

        gc.start();
        assert!(!gc.is_running());
    }

    #[test]
    fn test_transaction_cleanup_target() {
        let manager = Arc::new(TransactionManager::new());

        let txn1 = manager.begin().unwrap();
        let txn2 = manager.begin().unwrap();

        manager.commit(txn1).unwrap();
        manager.commit(txn2).unwrap();

        let target = TransactionCleanupTarget::new(Arc::clone(&manager));
        let guard = &epoch::pin();

        let result = target.collect(txn2, guard);

        assert_eq!(result.versions_scanned, 0);
    }

    #[test]
    fn test_transaction_cleanup_target_with_retention() {
        let manager = Arc::new(TransactionManager::new());

        let target = TransactionCleanupTarget::new(Arc::clone(&manager))
            .with_retention(make_txn(50));

        let guard = &epoch::pin();
        let _ = target.collect(make_txn(100), guard);
    }

    #[test]
    fn test_version_chain_cleaner() {
        let cleaner = VersionChainCleaner::new(make_txn(100), 1);

        let chain: VersionChain<i32> = VersionChain::with_initial(make_txn(1), 42);
        let guard = &epoch::pin();

        let reclaimed = cleaner.clean(&chain, guard);

        assert_eq!(reclaimed, 0);
    }

    #[test]
    fn test_version_chain_cleaner_batch() {
        let cleaner = VersionChainCleaner::new(make_txn(100), 1);

        let chain1: VersionChain<i32> = VersionChain::with_initial(make_txn(1), 1);
        let chain2: VersionChain<i32> = VersionChain::with_initial(make_txn(2), 2);
        let guard = &epoch::pin();

        let chains: Vec<&VersionChain<i32>> = vec![&chain1, &chain2];
        let reclaimed = cleaner.clean_batch(&chains, guard);

        assert_eq!(reclaimed, 0);
    }

    #[test]
    fn test_gc_horizon_age() {
        let horizon = GcHorizon::new(make_txn(10));
        thread::sleep(Duration::from_millis(5));
        assert!(horizon.age() >= Duration::from_millis(5));
    }
}
