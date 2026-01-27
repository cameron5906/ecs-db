//! Recovery progress tracking.

use crate::wal::entry::WalSequenceNumber;

/// Current phase of recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecoveryPhase {
    /// Initial scanning of WAL files.
    Scanning,
    /// Analysis phase - identifying transactions.
    Analysis,
    /// Redo phase - replaying committed transactions.
    Redo,
    /// Undo phase - rolling back incomplete transactions.
    Undo,
    /// Final checkpoint creation.
    Checkpoint,
    /// Recovery complete.
    Complete,
}

impl std::fmt::Display for RecoveryPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Scanning => write!(f, "Scanning"),
            Self::Analysis => write!(f, "Analysis"),
            Self::Redo => write!(f, "Redo"),
            Self::Undo => write!(f, "Undo"),
            Self::Checkpoint => write!(f, "Checkpoint"),
            Self::Complete => write!(f, "Complete"),
        }
    }
}

/// Progress information for recovery monitoring.
#[derive(Debug, Clone)]
pub struct RecoveryProgress {
    /// Current recovery phase.
    pub phase: RecoveryPhase,
    /// Number of entries processed.
    pub entries_processed: usize,
    /// Total entries (if known).
    pub entries_total: Option<usize>,
    /// Current LSN being processed.
    pub current_lsn: WalSequenceNumber,
    /// Number of active (uncommitted) transactions found.
    pub active_transactions: usize,
    /// Number of committed transactions found.
    pub committed_transactions: usize,
}

impl RecoveryProgress {
    /// Create a new progress instance.
    pub fn new(phase: RecoveryPhase, current_lsn: WalSequenceNumber) -> Self {
        Self {
            phase,
            entries_processed: 0,
            entries_total: None,
            current_lsn,
            active_transactions: 0,
            committed_transactions: 0,
        }
    }

    /// Calculate percentage complete (0-100).
    pub fn percent_complete(&self) -> Option<f64> {
        self.entries_total.map(|total| {
            if total == 0 {
                100.0
            } else {
                (self.entries_processed as f64 / total as f64) * 100.0
            }
        })
    }
}

/// Callback trait for recovery progress monitoring.
pub trait RecoveryProgressCallback: Send + Sync {
    /// Called when recovery progress is updated.
    fn on_progress(&self, progress: &RecoveryProgress);
}

/// No-op progress callback.
pub struct NoOpProgressCallback;

impl RecoveryProgressCallback for NoOpProgressCallback {
    fn on_progress(&self, _progress: &RecoveryProgress) {}
}

/// Logging progress callback.
pub struct LoggingProgressCallback {
    prefix: String,
}

impl LoggingProgressCallback {
    /// Create a new logging callback.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }
}

impl RecoveryProgressCallback for LoggingProgressCallback {
    fn on_progress(&self, progress: &RecoveryProgress) {
        let percent = progress
            .percent_complete()
            .map(|p| format!(" ({:.1}%)", p))
            .unwrap_or_default();

        eprintln!(
            "[{}] Phase: {}, Entries: {}{}, LSN: {}, Active Txns: {}, Committed: {}",
            self.prefix,
            progress.phase,
            progress.entries_processed,
            percent,
            progress.current_lsn,
            progress.active_transactions,
            progress.committed_transactions,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_recovery_phase_display() {
        assert_eq!(format!("{}", RecoveryPhase::Scanning), "Scanning");
        assert_eq!(format!("{}", RecoveryPhase::Analysis), "Analysis");
        assert_eq!(format!("{}", RecoveryPhase::Redo), "Redo");
        assert_eq!(format!("{}", RecoveryPhase::Undo), "Undo");
        assert_eq!(format!("{}", RecoveryPhase::Checkpoint), "Checkpoint");
        assert_eq!(format!("{}", RecoveryPhase::Complete), "Complete");
    }

    #[test]
    fn test_recovery_progress_new() {
        let progress = RecoveryProgress::new(
            RecoveryPhase::Analysis,
            WalSequenceNumber::new(42),
        );

        assert_eq!(progress.phase, RecoveryPhase::Analysis);
        assert_eq!(progress.entries_processed, 0);
        assert_eq!(progress.current_lsn, WalSequenceNumber::new(42));
        assert_eq!(progress.active_transactions, 0);
        assert_eq!(progress.committed_transactions, 0);
    }

    #[test]
    fn test_recovery_progress_percent_complete() {
        let mut progress = RecoveryProgress::new(
            RecoveryPhase::Redo,
            WalSequenceNumber::ZERO,
        );

        assert!(progress.percent_complete().is_none());

        progress.entries_total = Some(100);
        progress.entries_processed = 50;
        assert_eq!(progress.percent_complete(), Some(50.0));

        progress.entries_processed = 100;
        assert_eq!(progress.percent_complete(), Some(100.0));

        progress.entries_total = Some(0);
        assert_eq!(progress.percent_complete(), Some(100.0));
    }

    #[test]
    fn test_no_op_progress_callback() {
        let callback = NoOpProgressCallback;
        let progress = RecoveryProgress::new(RecoveryPhase::Analysis, WalSequenceNumber::ZERO);
        callback.on_progress(&progress);
    }

    #[test]
    fn test_logging_progress_callback() {
        let callback = LoggingProgressCallback::new("test");
        let progress = RecoveryProgress::new(RecoveryPhase::Analysis, WalSequenceNumber::ZERO);
        callback.on_progress(&progress);
    }
}
