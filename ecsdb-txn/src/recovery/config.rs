//! Recovery configuration.

use crate::wal::entry::WalSequenceNumber;

/// Configuration for recovery operations.
#[derive(Debug, Clone)]
pub struct RecoveryConfig {
    /// Skip corrupted entries instead of failing.
    pub skip_corrupted: bool,
    /// Maximum entries to recover (None = all).
    pub max_entries: Option<usize>,
    /// Recover to specific point in time (LSN).
    pub recover_to: Option<WalSequenceNumber>,
    /// Parallel recovery threads.
    pub parallelism: usize,
    /// Progress report interval (number of entries).
    pub progress_interval: usize,
    /// Verify checksums during recovery.
    pub verify_checksums: bool,
}

impl Default for RecoveryConfig {
    fn default() -> Self {
        Self {
            skip_corrupted: false,
            max_entries: None,
            recover_to: None,
            parallelism: 4,
            progress_interval: 1000,
            verify_checksums: true,
        }
    }
}

impl RecoveryConfig {
    /// Create a new recovery config with defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set whether to skip corrupted entries.
    pub fn skip_corrupted(mut self, skip: bool) -> Self {
        self.skip_corrupted = skip;
        self
    }

    /// Set maximum entries to recover.
    pub fn max_entries(mut self, max: usize) -> Self {
        self.max_entries = Some(max);
        self
    }

    /// Set point-in-time recovery target.
    pub fn recover_to(mut self, lsn: WalSequenceNumber) -> Self {
        self.recover_to = Some(lsn);
        self
    }

    /// Set parallelism for recovery.
    pub fn parallelism(mut self, threads: usize) -> Self {
        self.parallelism = threads.max(1);
        self
    }

    /// Set progress report interval.
    pub fn progress_interval(mut self, interval: usize) -> Self {
        self.progress_interval = interval.max(1);
        self
    }

    /// Set checksum verification.
    pub fn verify_checksums(mut self, verify: bool) -> Self {
        self.verify_checksums = verify;
        self
    }

    /// Create config for testing with fast settings.
    pub fn for_testing() -> Self {
        Self {
            skip_corrupted: false,
            max_entries: None,
            recover_to: None,
            parallelism: 1,
            progress_interval: 10,
            verify_checksums: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_recovery_config_default() {
        let config = RecoveryConfig::default();
        assert!(!config.skip_corrupted);
        assert!(config.max_entries.is_none());
        assert!(config.recover_to.is_none());
        assert_eq!(config.parallelism, 4);
        assert_eq!(config.progress_interval, 1000);
        assert!(config.verify_checksums);
    }

    #[test]
    fn test_recovery_config_builder() {
        let config = RecoveryConfig::new()
            .skip_corrupted(true)
            .max_entries(100)
            .recover_to(WalSequenceNumber::new(50))
            .parallelism(2)
            .progress_interval(500)
            .verify_checksums(false);

        assert!(config.skip_corrupted);
        assert_eq!(config.max_entries, Some(100));
        assert_eq!(config.recover_to, Some(WalSequenceNumber::new(50)));
        assert_eq!(config.parallelism, 2);
        assert_eq!(config.progress_interval, 500);
        assert!(!config.verify_checksums);
    }

    #[test]
    fn test_recovery_config_parallelism_min() {
        let config = RecoveryConfig::new().parallelism(0);
        assert_eq!(config.parallelism, 1);
    }

    #[test]
    fn test_recovery_config_for_testing() {
        let config = RecoveryConfig::for_testing();
        assert_eq!(config.parallelism, 1);
        assert_eq!(config.progress_interval, 10);
    }
}
