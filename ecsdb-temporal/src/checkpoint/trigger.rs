//! Checkpoint trigger configuration and modes.
//!
//! This module defines when checkpoints should be created based on configurable
//! policies. Triggers determine the tradeoff between storage overhead and
//! temporal query performance.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Configuration for when checkpoints should be created.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointTriggerConfig {
    /// The trigger mode determining checkpoint creation policy.
    pub mode: TriggerMode,
    /// Whether to force a full checkpoint after a certain number of deltas.
    pub force_full_after_deltas: Option<usize>,
    /// Whether to create checkpoints for entity creation.
    pub checkpoint_on_create: bool,
    /// Whether to create checkpoints for entity deletion.
    pub checkpoint_on_delete: bool,
}

impl Default for CheckpointTriggerConfig {
    fn default() -> Self {
        Self {
            mode: TriggerMode::default(),
            force_full_after_deltas: Some(crate::MAX_DELTA_CHAIN_LENGTH),
            checkpoint_on_create: true,
            checkpoint_on_delete: true,
        }
    }
}

impl CheckpointTriggerConfig {
    /// Create a new trigger configuration with the given mode.
    pub fn new(mode: TriggerMode) -> Self {
        Self {
            mode,
            ..Default::default()
        }
    }

    /// Create a configuration that checkpoints on every change.
    pub fn on_every_change() -> Self {
        Self::new(TriggerMode::OnEveryChange)
    }

    /// Create a configuration that checkpoints at time intervals.
    pub fn time_interval(interval: Duration) -> Self {
        Self::new(TriggerMode::TimeInterval { interval })
    }

    /// Create a configuration that checkpoints after N changes.
    pub fn change_count(count: usize) -> Self {
        Self::new(TriggerMode::ChangeCount { count })
    }

    /// Create a hybrid configuration.
    pub fn hybrid(max_interval: Duration, max_changes: usize) -> Self {
        Self::new(TriggerMode::Hybrid {
            max_interval,
            max_changes,
        })
    }

    /// Set the maximum delta chain length before forcing a full checkpoint.
    pub fn with_max_delta_chain(mut self, length: usize) -> Self {
        self.force_full_after_deltas = Some(length);
        self
    }

    /// Disable the maximum delta chain length limit.
    pub fn without_delta_chain_limit(mut self) -> Self {
        self.force_full_after_deltas = None;
        self
    }

    /// Enable or disable checkpoint on entity creation.
    pub fn with_checkpoint_on_create(mut self, enabled: bool) -> Self {
        self.checkpoint_on_create = enabled;
        self
    }

    /// Enable or disable checkpoint on entity deletion.
    pub fn with_checkpoint_on_delete(mut self, enabled: bool) -> Self {
        self.checkpoint_on_delete = enabled;
        self
    }

    /// Check if a checkpoint should be triggered for a given entity based on
    /// the elapsed time and change count since the last checkpoint.
    pub fn should_checkpoint(
        &self,
        elapsed_since_last: Duration,
        changes_since_last: usize,
        delta_chain_length: usize,
    ) -> bool {
        // Always checkpoint if delta chain is too long
        if let Some(max) = self.force_full_after_deltas {
            if delta_chain_length >= max {
                return true;
            }
        }

        match &self.mode {
            TriggerMode::OnEveryChange => true,
            TriggerMode::TimeInterval { interval } => elapsed_since_last >= *interval,
            TriggerMode::ChangeCount { count } => changes_since_last >= *count,
            TriggerMode::Hybrid {
                max_interval,
                max_changes,
            } => elapsed_since_last >= *max_interval || changes_since_last >= *max_changes,
        }
    }
}

/// Mode determining when checkpoints are created.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub enum TriggerMode {
    /// Create a checkpoint on every entity modification.
    ///
    /// This provides the best temporal query performance but uses the most storage.
    #[default]
    OnEveryChange,

    /// Create checkpoints at fixed time intervals.
    ///
    /// If an entity hasn't been modified since the last interval, no checkpoint
    /// is created (since the state is unchanged).
    TimeInterval {
        /// Duration between checkpoints for entities with changes.
        interval: Duration,
    },

    /// Create checkpoints after a certain number of changes.
    ///
    /// This is useful for entities that are modified frequently.
    ChangeCount {
        /// Number of changes that trigger a checkpoint.
        count: usize,
    },

    /// Hybrid mode: checkpoint on either time interval or change count, whichever comes first.
    ///
    /// This provides a balance between storage and query performance.
    Hybrid {
        /// Maximum time between checkpoints.
        max_interval: Duration,
        /// Maximum changes between checkpoints.
        max_changes: usize,
    },
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_trigger_config_default() {
        let config = CheckpointTriggerConfig::default();
        assert_eq!(config.mode, TriggerMode::OnEveryChange);
        assert_eq!(config.force_full_after_deltas, Some(100));
        assert!(config.checkpoint_on_create);
        assert!(config.checkpoint_on_delete);
    }

    #[test]
    fn test_trigger_config_on_every_change() {
        let config = CheckpointTriggerConfig::on_every_change();
        assert_eq!(config.mode, TriggerMode::OnEveryChange);
    }

    #[test]
    fn test_trigger_config_time_interval() {
        let config = CheckpointTriggerConfig::time_interval(Duration::from_secs(60));
        assert_eq!(
            config.mode,
            TriggerMode::TimeInterval {
                interval: Duration::from_secs(60)
            }
        );
    }

    #[test]
    fn test_trigger_config_change_count() {
        let config = CheckpointTriggerConfig::change_count(10);
        assert_eq!(config.mode, TriggerMode::ChangeCount { count: 10 });
    }

    #[test]
    fn test_trigger_config_hybrid() {
        let config = CheckpointTriggerConfig::hybrid(Duration::from_secs(300), 50);
        assert_eq!(
            config.mode,
            TriggerMode::Hybrid {
                max_interval: Duration::from_secs(300),
                max_changes: 50,
            }
        );
    }

    #[test]
    fn test_trigger_config_builder_methods() {
        let config = CheckpointTriggerConfig::on_every_change()
            .with_max_delta_chain(50)
            .with_checkpoint_on_create(false)
            .with_checkpoint_on_delete(false);

        assert_eq!(config.force_full_after_deltas, Some(50));
        assert!(!config.checkpoint_on_create);
        assert!(!config.checkpoint_on_delete);
    }

    #[test]
    fn test_trigger_config_without_delta_limit() {
        let config = CheckpointTriggerConfig::default().without_delta_chain_limit();
        assert_eq!(config.force_full_after_deltas, None);
    }

    #[test]
    fn test_should_checkpoint_on_every_change() {
        let config = CheckpointTriggerConfig::on_every_change();

        assert!(config.should_checkpoint(Duration::ZERO, 0, 0));
        assert!(config.should_checkpoint(Duration::from_secs(100), 100, 50));
    }

    #[test]
    fn test_should_checkpoint_time_interval() {
        let config = CheckpointTriggerConfig::time_interval(Duration::from_secs(60));

        assert!(!config.should_checkpoint(Duration::from_secs(30), 10, 0));
        assert!(config.should_checkpoint(Duration::from_secs(60), 10, 0));
        assert!(config.should_checkpoint(Duration::from_secs(120), 10, 0));
    }

    #[test]
    fn test_should_checkpoint_change_count() {
        let config = CheckpointTriggerConfig::change_count(10);

        assert!(!config.should_checkpoint(Duration::from_secs(1000), 5, 0));
        assert!(config.should_checkpoint(Duration::from_secs(1), 10, 0));
        assert!(config.should_checkpoint(Duration::from_secs(1), 15, 0));
    }

    #[test]
    fn test_should_checkpoint_hybrid() {
        let config = CheckpointTriggerConfig::hybrid(Duration::from_secs(60), 10);

        // Neither condition met
        assert!(!config.should_checkpoint(Duration::from_secs(30), 5, 0));

        // Time condition met
        assert!(config.should_checkpoint(Duration::from_secs(60), 5, 0));

        // Change count met
        assert!(config.should_checkpoint(Duration::from_secs(30), 10, 0));

        // Both conditions met
        assert!(config.should_checkpoint(Duration::from_secs(120), 20, 0));
    }

    #[test]
    fn test_should_checkpoint_delta_chain_limit() {
        let config = CheckpointTriggerConfig::time_interval(Duration::from_secs(60))
            .with_max_delta_chain(50);

        // Not enough time elapsed, but delta chain too long
        assert!(config.should_checkpoint(Duration::from_secs(1), 0, 50));
        assert!(config.should_checkpoint(Duration::from_secs(1), 0, 100));
    }

    #[test]
    fn test_should_checkpoint_no_delta_limit() {
        let config = CheckpointTriggerConfig::time_interval(Duration::from_secs(60))
            .without_delta_chain_limit();

        // Even with long delta chain, only time matters
        assert!(!config.should_checkpoint(Duration::from_secs(1), 0, 1000));
        assert!(config.should_checkpoint(Duration::from_secs(60), 0, 1000));
    }

    #[test]
    fn test_trigger_mode_default() {
        assert_eq!(TriggerMode::default(), TriggerMode::OnEveryChange);
    }

    #[test]
    fn test_trigger_config_serialization() {
        let config = CheckpointTriggerConfig::hybrid(Duration::from_secs(60), 10)
            .with_max_delta_chain(50);

        let json = serde_json::to_string(&config).unwrap();
        let restored: CheckpointTriggerConfig = serde_json::from_str(&json).unwrap();

        assert_eq!(config.mode, restored.mode);
        assert_eq!(
            config.force_full_after_deltas,
            restored.force_full_after_deltas
        );
    }
}
