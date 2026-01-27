//! Recovery statistics.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Statistics from recovery operations.
#[derive(Debug, Default)]
pub struct RecoveryStats {
    /// WAL entries read.
    pub wal_entries_read: AtomicUsize,
    /// Transactions successfully recovered.
    pub transactions_recovered: AtomicUsize,
    /// Transactions rolled back.
    pub transactions_rolled_back: AtomicUsize,
    /// Entries applied during redo.
    pub entries_applied: AtomicUsize,
    /// Entries skipped.
    pub entries_skipped: AtomicUsize,
    /// Corrupted entries encountered.
    pub corrupted_entries: AtomicUsize,
    /// Time spent in analysis phase (ms).
    pub analysis_time_ms: AtomicU64,
    /// Time spent in redo phase (ms).
    pub redo_time_ms: AtomicU64,
    /// Time spent in undo phase (ms).
    pub undo_time_ms: AtomicU64,
    /// Total recovery time (ms).
    pub total_time_ms: AtomicU64,
}

impl RecoveryStats {
    /// Create new recovery stats.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a WAL entry read.
    pub fn record_entry_read(&self) {
        self.wal_entries_read.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a recovered transaction.
    pub fn record_transaction_recovered(&self) {
        self.transactions_recovered.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a rolled-back transaction.
    pub fn record_transaction_rolled_back(&self) {
        self.transactions_rolled_back.fetch_add(1, Ordering::Relaxed);
    }

    /// Record an applied entry.
    pub fn record_entry_applied(&self) {
        self.entries_applied.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a skipped entry.
    pub fn record_entry_skipped(&self) {
        self.entries_skipped.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a corrupted entry.
    pub fn record_corrupted_entry(&self) {
        self.corrupted_entries.fetch_add(1, Ordering::Relaxed);
    }

    /// Get a snapshot of the stats.
    pub fn snapshot(&self) -> RecoveryStatsSnapshot {
        RecoveryStatsSnapshot {
            wal_entries_read: self.wal_entries_read.load(Ordering::Relaxed),
            transactions_recovered: self.transactions_recovered.load(Ordering::Relaxed),
            transactions_rolled_back: self.transactions_rolled_back.load(Ordering::Relaxed),
            entries_applied: self.entries_applied.load(Ordering::Relaxed),
            entries_skipped: self.entries_skipped.load(Ordering::Relaxed),
            corrupted_entries: self.corrupted_entries.load(Ordering::Relaxed),
            analysis_time_ms: self.analysis_time_ms.load(Ordering::Relaxed),
            redo_time_ms: self.redo_time_ms.load(Ordering::Relaxed),
            undo_time_ms: self.undo_time_ms.load(Ordering::Relaxed),
            total_time_ms: self.total_time_ms.load(Ordering::Relaxed),
        }
    }
}

/// Point-in-time snapshot of recovery stats.
#[derive(Debug, Clone, Default)]
pub struct RecoveryStatsSnapshot {
    /// WAL entries read.
    pub wal_entries_read: usize,
    /// Transactions successfully recovered.
    pub transactions_recovered: usize,
    /// Transactions rolled back.
    pub transactions_rolled_back: usize,
    /// Entries applied during redo.
    pub entries_applied: usize,
    /// Entries skipped.
    pub entries_skipped: usize,
    /// Corrupted entries encountered.
    pub corrupted_entries: usize,
    /// Time spent in analysis phase (ms).
    pub analysis_time_ms: u64,
    /// Time spent in redo phase (ms).
    pub redo_time_ms: u64,
    /// Time spent in undo phase (ms).
    pub undo_time_ms: u64,
    /// Total recovery time (ms).
    pub total_time_ms: u64,
}

impl RecoveryStatsSnapshot {
    /// Check if recovery completed successfully.
    pub fn is_successful(&self) -> bool {
        self.corrupted_entries == 0
    }

    /// Calculate recovery throughput (entries/sec).
    pub fn entries_per_second(&self) -> f64 {
        if self.total_time_ms == 0 {
            return 0.0;
        }
        (self.wal_entries_read as f64 * 1000.0) / self.total_time_ms as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_recovery_stats_new() {
        let stats = RecoveryStats::new();
        let snapshot = stats.snapshot();
        assert_eq!(snapshot.wal_entries_read, 0);
        assert_eq!(snapshot.transactions_recovered, 0);
        assert_eq!(snapshot.transactions_rolled_back, 0);
    }

    #[test]
    fn test_recovery_stats_record_entry_read() {
        let stats = RecoveryStats::new();
        stats.record_entry_read();
        stats.record_entry_read();
        assert_eq!(stats.snapshot().wal_entries_read, 2);
    }

    #[test]
    fn test_recovery_stats_record_transactions() {
        let stats = RecoveryStats::new();
        stats.record_transaction_recovered();
        stats.record_transaction_rolled_back();
        stats.record_transaction_rolled_back();

        let snapshot = stats.snapshot();
        assert_eq!(snapshot.transactions_recovered, 1);
        assert_eq!(snapshot.transactions_rolled_back, 2);
    }

    #[test]
    fn test_recovery_stats_record_entries() {
        let stats = RecoveryStats::new();
        stats.record_entry_applied();
        stats.record_entry_applied();
        stats.record_entry_skipped();
        stats.record_corrupted_entry();

        let snapshot = stats.snapshot();
        assert_eq!(snapshot.entries_applied, 2);
        assert_eq!(snapshot.entries_skipped, 1);
        assert_eq!(snapshot.corrupted_entries, 1);
    }

    #[test]
    fn test_recovery_stats_snapshot_is_successful() {
        let mut snapshot = RecoveryStatsSnapshot::default();
        assert!(snapshot.is_successful());

        snapshot.corrupted_entries = 1;
        assert!(!snapshot.is_successful());
    }

    #[test]
    fn test_recovery_stats_snapshot_throughput() {
        let mut snapshot = RecoveryStatsSnapshot::default();
        assert_eq!(snapshot.entries_per_second(), 0.0);

        snapshot.wal_entries_read = 1000;
        snapshot.total_time_ms = 500;
        assert!((snapshot.entries_per_second() - 2000.0).abs() < 0.001);
    }
}
