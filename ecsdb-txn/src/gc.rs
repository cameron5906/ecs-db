//! Garbage collection for old tuple versions.
//!
//! This module provides types and utilities for garbage collecting
//! old tuple versions that are no longer visible to any transaction.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::id::TransactionId;

/// Configuration for garbage collection.
#[derive(Debug, Clone)]
pub struct GcConfig {
    /// Minimum interval between GC runs.
    pub min_interval: Duration,
    /// Maximum number of versions to clean per run.
    pub max_versions_per_run: usize,
    /// Threshold for triggering GC based on dead version count.
    pub dead_version_threshold: usize,
    /// Whether to run GC automatically.
    pub auto_gc: bool,
}

impl Default for GcConfig {
    fn default() -> Self {
        Self {
            min_interval: Duration::from_secs(60),
            max_versions_per_run: 10000,
            dead_version_threshold: 1000,
            auto_gc: true,
        }
    }
}

/// Statistics from a garbage collection run.
#[derive(Debug, Clone, Default)]
pub struct GcStats {
    /// Number of versions examined.
    pub versions_examined: u64,
    /// Number of versions removed.
    pub versions_removed: u64,
    /// Number of tables/resources processed.
    pub resources_processed: u64,
    /// Duration of the GC run.
    pub duration: Duration,
}

impl GcStats {
    /// Create new empty statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Merge statistics from another run.
    pub fn merge(&mut self, other: &GcStats) {
        self.versions_examined += other.versions_examined;
        self.versions_removed += other.versions_removed;
        self.resources_processed += other.resources_processed;
        self.duration += other.duration;
    }
}

/// Tracks which transaction IDs are safe to garbage collect.
///
/// A transaction ID is safe to GC if no active transaction can see
/// versions created by that transaction.
#[derive(Debug)]
pub struct GcHorizon {
    /// The oldest transaction ID that might still be visible.
    /// Versions from transactions older than this can be GC'd.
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
    pub fn update(&mut self, xmin: TransactionId, active: impl IntoIterator<Item = TransactionId>) {
        self.horizon = xmin;
        self.active_txns = active.into_iter().collect();
        self.last_update = Instant::now();
    }

    /// Get the current horizon.
    pub fn horizon(&self) -> TransactionId {
        self.horizon
    }

    /// Check if a transaction ID is safe to garbage collect.
    ///
    /// A version is safe to GC if:
    /// - It was deleted by a transaction older than the horizon
    /// - No active transaction might need it
    pub fn can_gc(&self, xmax: TransactionId) -> bool {
        // If xmax is invalid, the version is not deleted
        if !xmax.is_valid() {
            return false;
        }

        // If the deleting transaction is still active, can't GC
        if self.active_txns.contains(&xmax) {
            return false;
        }

        // If xmax is older than horizon, safe to GC
        xmax.precedes(self.horizon)
    }

    /// Check if a version with given xmin/xmax can be garbage collected.
    pub fn can_gc_version(&self, xmin: TransactionId, xmax: TransactionId) -> bool {
        // If the version is not deleted, can't GC
        if !xmax.is_valid() {
            return false;
        }

        // Both creator and deleter must be committed and older than horizon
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

/// Garbage collector state.
#[derive(Debug)]
pub struct GarbageCollector {
    /// Configuration.
    config: GcConfig,
    /// Current GC horizon.
    horizon: GcHorizon,
    /// Last GC run time.
    last_run: Option<Instant>,
    /// Cumulative statistics.
    total_stats: GcStats,
}

impl GarbageCollector {
    /// Create a new garbage collector with default configuration.
    pub fn new() -> Self {
        Self::with_config(GcConfig::default())
    }

    /// Create a new garbage collector with custom configuration.
    pub fn with_config(config: GcConfig) -> Self {
        Self {
            config,
            horizon: GcHorizon::default(),
            last_run: None,
            total_stats: GcStats::new(),
        }
    }

    /// Update the GC horizon.
    pub fn update_horizon(
        &mut self,
        xmin: TransactionId,
        active: impl IntoIterator<Item = TransactionId>,
    ) {
        self.horizon.update(xmin, active);
    }

    /// Check if GC should run based on configuration.
    pub fn should_run(&self) -> bool {
        if !self.config.auto_gc {
            return false;
        }

        match self.last_run {
            None => true,
            Some(last) => last.elapsed() >= self.config.min_interval,
        }
    }

    /// Get the current horizon.
    pub fn horizon(&self) -> &GcHorizon {
        &self.horizon
    }

    /// Get the configuration.
    pub fn config(&self) -> &GcConfig {
        &self.config
    }

    /// Get cumulative statistics.
    pub fn total_stats(&self) -> &GcStats {
        &self.total_stats
    }

    /// Record a completed GC run.
    pub fn record_run(&mut self, stats: GcStats) {
        self.total_stats.merge(&stats);
        self.last_run = Some(Instant::now());
    }
}

impl Default for GarbageCollector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gc_config_default() {
        let config = GcConfig::default();
        assert_eq!(config.min_interval, Duration::from_secs(60));
        assert!(config.auto_gc);
    }

    #[test]
    fn test_gc_stats_new() {
        let stats = GcStats::new();
        assert_eq!(stats.versions_examined, 0);
        assert_eq!(stats.versions_removed, 0);
    }

    #[test]
    fn test_gc_stats_merge() {
        let mut stats1 = GcStats {
            versions_examined: 100,
            versions_removed: 50,
            resources_processed: 5,
            duration: Duration::from_secs(1),
        };
        let stats2 = GcStats {
            versions_examined: 200,
            versions_removed: 100,
            resources_processed: 10,
            duration: Duration::from_secs(2),
        };

        stats1.merge(&stats2);

        assert_eq!(stats1.versions_examined, 300);
        assert_eq!(stats1.versions_removed, 150);
        assert_eq!(stats1.resources_processed, 15);
        assert_eq!(stats1.duration, Duration::from_secs(3));
    }

    #[test]
    fn test_gc_horizon_new() {
        let horizon = GcHorizon::new(TransactionId::new(10));
        assert_eq!(horizon.horizon(), TransactionId::new(10));
    }

    #[test]
    fn test_gc_horizon_update() {
        let mut horizon = GcHorizon::new(TransactionId::new(5));
        horizon.update(
            TransactionId::new(10),
            vec![TransactionId::new(11), TransactionId::new(12)],
        );

        assert_eq!(horizon.horizon(), TransactionId::new(10));
    }

    #[test]
    fn test_gc_horizon_can_gc_invalid() {
        let horizon = GcHorizon::new(TransactionId::new(10));
        // Invalid xmax means not deleted, can't GC
        assert!(!horizon.can_gc(TransactionId::INVALID));
    }

    #[test]
    fn test_gc_horizon_can_gc_old() {
        let horizon = GcHorizon::new(TransactionId::new(10));
        // Transaction 5 is before horizon 10, can GC
        assert!(horizon.can_gc(TransactionId::new(5)));
    }

    #[test]
    fn test_gc_horizon_can_gc_new() {
        let horizon = GcHorizon::new(TransactionId::new(10));
        // Transaction 15 is after horizon 10, can't GC
        assert!(!horizon.can_gc(TransactionId::new(15)));
    }

    #[test]
    fn test_gc_horizon_can_gc_active() {
        let mut horizon = GcHorizon::new(TransactionId::new(10));
        horizon.update(TransactionId::new(10), vec![TransactionId::new(5)]);

        // Transaction 5 is active, can't GC even though it's "old"
        assert!(!horizon.can_gc(TransactionId::new(5)));
    }

    #[test]
    fn test_gc_horizon_can_gc_version() {
        let horizon = GcHorizon::new(TransactionId::new(10));

        // Created at 3, deleted at 5 - both before horizon, can GC
        assert!(horizon.can_gc_version(TransactionId::new(3), TransactionId::new(5)));

        // Created at 3, not deleted - can't GC
        assert!(!horizon.can_gc_version(TransactionId::new(3), TransactionId::INVALID));

        // Created at 3, deleted at 15 - deletion after horizon, can't GC
        assert!(!horizon.can_gc_version(TransactionId::new(3), TransactionId::new(15)));
    }

    #[test]
    fn test_garbage_collector_new() {
        let gc = GarbageCollector::new();
        assert!(gc.config().auto_gc);
        assert_eq!(gc.total_stats().versions_removed, 0);
    }

    #[test]
    fn test_garbage_collector_should_run_first_time() {
        let gc = GarbageCollector::new();
        assert!(gc.should_run());
    }

    #[test]
    fn test_garbage_collector_should_run_disabled() {
        let config = GcConfig {
            auto_gc: false,
            ..Default::default()
        };
        let gc = GarbageCollector::with_config(config);
        assert!(!gc.should_run());
    }

    #[test]
    fn test_garbage_collector_record_run() {
        let mut gc = GarbageCollector::new();
        let stats = GcStats {
            versions_examined: 100,
            versions_removed: 50,
            resources_processed: 5,
            duration: Duration::from_secs(1),
        };

        gc.record_run(stats);

        assert_eq!(gc.total_stats().versions_removed, 50);
    }

    #[test]
    fn test_garbage_collector_update_horizon() {
        let mut gc = GarbageCollector::new();
        gc.update_horizon(TransactionId::new(20), vec![TransactionId::new(25)]);

        assert_eq!(gc.horizon().horizon(), TransactionId::new(20));
    }
}
