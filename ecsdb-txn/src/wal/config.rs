//! WAL configuration types.

use std::path::PathBuf;
use std::time::Duration;

/// WAL sync mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WalSyncMode {
    /// Sync after every write (safest, slowest).
    Sync,
    /// Batch writes and sync periodically (balanced).
    #[default]
    GroupCommit,
    /// No sync (fastest, least durable).
    NoSync,
}

impl WalSyncMode {
    /// Check if this mode requires immediate sync.
    pub fn requires_immediate_sync(self) -> bool {
        matches!(self, Self::Sync)
    }

    /// Check if this mode uses group commit.
    pub fn uses_group_commit(self) -> bool {
        matches!(self, Self::GroupCommit)
    }
}

impl std::fmt::Display for WalSyncMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sync => write!(f, "Sync"),
            Self::GroupCommit => write!(f, "GroupCommit"),
            Self::NoSync => write!(f, "NoSync"),
        }
    }
}

/// Group commit configuration.
#[derive(Debug, Clone)]
pub struct GroupCommitConfig {
    /// Maximum delay before forcing sync.
    pub max_delay: Duration,
    /// Maximum bytes before forcing sync.
    pub max_bytes: usize,
    /// Maximum entries before forcing sync.
    pub max_entries: usize,
}

impl Default for GroupCommitConfig {
    fn default() -> Self {
        Self {
            max_delay: Duration::from_micros(100),
            max_bytes: 256 * 1024,
            max_entries: 1000,
        }
    }
}

impl GroupCommitConfig {
    /// Create a new group commit config.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the maximum delay.
    pub fn max_delay(mut self, delay: Duration) -> Self {
        self.max_delay = delay;
        self
    }

    /// Set the maximum bytes.
    pub fn max_bytes(mut self, bytes: usize) -> Self {
        self.max_bytes = bytes;
        self
    }

    /// Set the maximum entries.
    pub fn max_entries(mut self, entries: usize) -> Self {
        self.max_entries = entries;
        self
    }

    /// Create a low-latency config (smaller batches, faster sync).
    pub fn low_latency() -> Self {
        Self {
            max_delay: Duration::from_micros(50),
            max_bytes: 64 * 1024,
            max_entries: 100,
        }
    }

    /// Create a high-throughput config (larger batches, less sync).
    pub fn high_throughput() -> Self {
        Self {
            max_delay: Duration::from_millis(1),
            max_bytes: 1024 * 1024,
            max_entries: 10000,
        }
    }
}

/// WAL configuration.
#[derive(Debug, Clone)]
pub struct WalConfig {
    /// Directory for WAL files.
    pub dir: PathBuf,
    /// Maximum segment size before rotation.
    pub segment_size: u64,
    /// Sync mode.
    pub sync_mode: WalSyncMode,
    /// Group commit settings.
    pub group_commit: GroupCommitConfig,
    /// Number of segments to retain.
    pub max_segments: usize,
    /// Whether to preallocate segment files.
    pub preallocate: bool,
}

impl Default for WalConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::from("data/wal"),
            segment_size: 64 * 1024 * 1024, // 64 MB
            sync_mode: WalSyncMode::GroupCommit,
            group_commit: GroupCommitConfig::default(),
            max_segments: 10,
            preallocate: false,
        }
    }
}

impl WalConfig {
    /// Create a new WAL config with defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the WAL directory.
    pub fn dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.dir = dir.into();
        self
    }

    /// Set the segment size.
    pub fn segment_size(mut self, size: u64) -> Self {
        self.segment_size = size;
        self
    }

    /// Set the sync mode.
    pub fn sync_mode(mut self, mode: WalSyncMode) -> Self {
        self.sync_mode = mode;
        self
    }

    /// Set the group commit config.
    pub fn group_commit(mut self, config: GroupCommitConfig) -> Self {
        self.group_commit = config;
        self
    }

    /// Set the maximum number of segments to retain.
    pub fn max_segments(mut self, max: usize) -> Self {
        self.max_segments = max;
        self
    }

    /// Enable or disable preallocation.
    pub fn preallocate(mut self, enable: bool) -> Self {
        self.preallocate = enable;
        self
    }

    /// Create a config optimized for durability.
    pub fn durable() -> Self {
        Self {
            sync_mode: WalSyncMode::Sync,
            ..Default::default()
        }
    }

    /// Create a config optimized for performance.
    pub fn fast() -> Self {
        Self {
            sync_mode: WalSyncMode::NoSync,
            group_commit: GroupCommitConfig::high_throughput(),
            ..Default::default()
        }
    }

    /// Create a config for testing (small segments, fast sync).
    pub fn for_testing(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            segment_size: 1024 * 1024, // 1 MB
            sync_mode: WalSyncMode::NoSync,
            group_commit: GroupCommitConfig::default(),
            max_segments: 5,
            preallocate: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wal_sync_mode_default() {
        assert_eq!(WalSyncMode::default(), WalSyncMode::GroupCommit);
    }

    #[test]
    fn test_wal_sync_mode_requires_immediate_sync() {
        assert!(WalSyncMode::Sync.requires_immediate_sync());
        assert!(!WalSyncMode::GroupCommit.requires_immediate_sync());
        assert!(!WalSyncMode::NoSync.requires_immediate_sync());
    }

    #[test]
    fn test_wal_sync_mode_uses_group_commit() {
        assert!(!WalSyncMode::Sync.uses_group_commit());
        assert!(WalSyncMode::GroupCommit.uses_group_commit());
        assert!(!WalSyncMode::NoSync.uses_group_commit());
    }

    #[test]
    fn test_wal_sync_mode_display() {
        assert_eq!(format!("{}", WalSyncMode::Sync), "Sync");
        assert_eq!(format!("{}", WalSyncMode::GroupCommit), "GroupCommit");
        assert_eq!(format!("{}", WalSyncMode::NoSync), "NoSync");
    }

    #[test]
    fn test_group_commit_config_default() {
        let config = GroupCommitConfig::default();
        assert_eq!(config.max_delay, Duration::from_micros(100));
        assert_eq!(config.max_bytes, 256 * 1024);
        assert_eq!(config.max_entries, 1000);
    }

    #[test]
    fn test_group_commit_config_builder() {
        let config = GroupCommitConfig::new()
            .max_delay(Duration::from_millis(5))
            .max_bytes(1024)
            .max_entries(50);

        assert_eq!(config.max_delay, Duration::from_millis(5));
        assert_eq!(config.max_bytes, 1024);
        assert_eq!(config.max_entries, 50);
    }

    #[test]
    fn test_group_commit_config_presets() {
        let low_latency = GroupCommitConfig::low_latency();
        assert!(low_latency.max_bytes < GroupCommitConfig::default().max_bytes);

        let high_throughput = GroupCommitConfig::high_throughput();
        assert!(high_throughput.max_bytes > GroupCommitConfig::default().max_bytes);
    }

    #[test]
    fn test_wal_config_default() {
        let config = WalConfig::default();
        assert_eq!(config.dir, PathBuf::from("data/wal"));
        assert_eq!(config.segment_size, 64 * 1024 * 1024);
        assert_eq!(config.sync_mode, WalSyncMode::GroupCommit);
        assert_eq!(config.max_segments, 10);
        assert!(!config.preallocate);
    }

    #[test]
    fn test_wal_config_builder() {
        let config = WalConfig::new()
            .dir("/tmp/wal")
            .segment_size(1024 * 1024)
            .sync_mode(WalSyncMode::Sync)
            .max_segments(5)
            .preallocate(true);

        assert_eq!(config.dir, PathBuf::from("/tmp/wal"));
        assert_eq!(config.segment_size, 1024 * 1024);
        assert_eq!(config.sync_mode, WalSyncMode::Sync);
        assert_eq!(config.max_segments, 5);
        assert!(config.preallocate);
    }

    #[test]
    fn test_wal_config_presets() {
        let durable = WalConfig::durable();
        assert_eq!(durable.sync_mode, WalSyncMode::Sync);

        let fast = WalConfig::fast();
        assert_eq!(fast.sync_mode, WalSyncMode::NoSync);
    }

    #[test]
    fn test_wal_config_for_testing() {
        let config = WalConfig::for_testing("/tmp/test-wal");
        assert_eq!(config.dir, PathBuf::from("/tmp/test-wal"));
        assert_eq!(config.segment_size, 1024 * 1024);
        assert_eq!(config.sync_mode, WalSyncMode::NoSync);
    }
}
