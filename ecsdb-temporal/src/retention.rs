//! Checkpoint retention policies.
//!
//! Defines policies for how long to keep historical checkpoints and deltas.
//! Supports time-based, count-based, and indefinite retention.
//!
//! This module will be fully implemented in TICKET-12-013.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Policy for retaining historical checkpoints.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub enum RetentionPolicy {
    /// Keep all history indefinitely.
    #[default]
    Indefinite,
    /// Keep history for a specified duration.
    Duration(Duration),
    /// Keep a maximum number of checkpoints per entity.
    MaxCheckpoints(usize),
    /// Keep a maximum number of versions per entity.
    MaxVersions(usize),
    /// Combined policy: keep for duration OR max checkpoints, whichever is more restrictive.
    Combined {
        /// Maximum age of checkpoints.
        max_age: Duration,
        /// Maximum number of checkpoints.
        max_checkpoints: usize,
    },
}

impl RetentionPolicy {
    /// Create a policy that keeps all history.
    pub fn indefinite() -> Self {
        Self::Indefinite
    }

    /// Create a policy that keeps history for a duration.
    pub fn for_duration(duration: Duration) -> Self {
        Self::Duration(duration)
    }

    /// Create a policy that keeps at most N checkpoints.
    pub fn max_checkpoints(count: usize) -> Self {
        Self::MaxCheckpoints(count)
    }

    /// Create a policy that keeps at most N versions.
    pub fn max_versions(count: usize) -> Self {
        Self::MaxVersions(count)
    }

    /// Create a combined policy.
    pub fn combined(max_age: Duration, max_checkpoints: usize) -> Self {
        Self::Combined {
            max_age,
            max_checkpoints,
        }
    }

    /// Check if this is an indefinite retention policy.
    pub fn is_indefinite(&self) -> bool {
        matches!(self, Self::Indefinite)
    }

    /// Get the maximum age, if applicable.
    pub fn max_age(&self) -> Option<Duration> {
        match self {
            Self::Duration(d) => Some(*d),
            Self::Combined { max_age, .. } => Some(*max_age),
            _ => None,
        }
    }

    /// Get the maximum checkpoint count, if applicable.
    pub fn max_checkpoint_count(&self) -> Option<usize> {
        match self {
            Self::MaxCheckpoints(n) => Some(*n),
            Self::Combined { max_checkpoints, .. } => Some(*max_checkpoints),
            _ => None,
        }
    }
}

/// Configuration for the retention manager.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetentionConfig {
    /// Default policy for all entities.
    pub default_policy: RetentionPolicy,
    /// How often to run cleanup (in milliseconds).
    pub cleanup_interval_ms: u64,
    /// Whether cleanup is enabled.
    pub enabled: bool,
}

impl Default for RetentionConfig {
    fn default() -> Self {
        Self {
            default_policy: RetentionPolicy::Indefinite,
            cleanup_interval_ms: 60_000,
            enabled: true,
        }
    }
}

impl RetentionConfig {
    /// Create a new retention config.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the default policy.
    pub fn with_policy(mut self, policy: RetentionPolicy) -> Self {
        self.default_policy = policy;
        self
    }

    /// Set the cleanup interval.
    pub fn with_cleanup_interval(mut self, interval_ms: u64) -> Self {
        self.cleanup_interval_ms = interval_ms;
        self
    }

    /// Enable or disable cleanup.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_retention_policy_indefinite() {
        let policy = RetentionPolicy::indefinite();
        assert!(policy.is_indefinite());
        assert!(policy.max_age().is_none());
        assert!(policy.max_checkpoint_count().is_none());
    }

    #[test]
    fn test_retention_policy_duration() {
        let policy = RetentionPolicy::for_duration(Duration::from_secs(3600));
        assert!(!policy.is_indefinite());
        assert_eq!(policy.max_age(), Some(Duration::from_secs(3600)));
    }

    #[test]
    fn test_retention_policy_max_checkpoints() {
        let policy = RetentionPolicy::max_checkpoints(100);
        assert!(!policy.is_indefinite());
        assert_eq!(policy.max_checkpoint_count(), Some(100));
    }

    #[test]
    fn test_retention_policy_combined() {
        let policy = RetentionPolicy::combined(Duration::from_secs(3600), 100);
        assert!(!policy.is_indefinite());
        assert_eq!(policy.max_age(), Some(Duration::from_secs(3600)));
        assert_eq!(policy.max_checkpoint_count(), Some(100));
    }

    #[test]
    fn test_retention_config_default() {
        let config = RetentionConfig::default();
        assert!(config.default_policy.is_indefinite());
        assert_eq!(config.cleanup_interval_ms, 60_000);
        assert!(config.enabled);
    }

    #[test]
    fn test_retention_config_builder() {
        let config = RetentionConfig::new()
            .with_policy(RetentionPolicy::max_checkpoints(50))
            .with_cleanup_interval(30_000)
            .enabled(false);

        assert!(!config.default_policy.is_indefinite());
        assert_eq!(config.cleanup_interval_ms, 30_000);
        assert!(!config.enabled);
    }
}
