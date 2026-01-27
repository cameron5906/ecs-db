//! Lock escalation for automatic lock coarsening.
//!
//! This module implements lock escalation that automatically converts many
//! fine-grained locks into a single coarse-grained lock when a transaction
//! exceeds configured thresholds. This prevents memory exhaustion from
//! excessive lock tracking and reduces lock manager overhead.
//!
//! # Escalation Hierarchy
//!
//! ```text
//!                     ┌─────────────┐
//!                     │   Table     │
//!                     │   (S/X)     │
//!                     └──────┬──────┘
//!                            │ escalates to
//!             ┌──────────────┼──────────────┐
//!             │              │              │
//!       ┌─────▼─────┐  ┌─────▼─────┐  ┌─────▼─────┐
//!       │Component  │  │Component  │  │Component  │
//!       │  Type     │  │  Type     │  │  Type     │
//!       │ (IS/IX)   │  │ (IS/IX)   │  │ (IS/IX)   │
//!       └─────┬─────┘  └───────────┘  └───────────┘
//!             │ escalates to
//!     ┌───────┼───────┐
//!     │       │       │
//! ┌───▼───┐ ┌─▼─┐ ┌───▼───┐
//! │Entity1│ │...│ │EntityN│
//! │ (S/X) │ │   │ │ (S/X) │
//! └───┬───┘ └───┘ └───────┘
//!     │ escalates to
//! ┌───▼────────────────────┐
//! │Component1, Component2..│
//! │       (S/X)            │
//! └────────────────────────┘
//! ```

use super::{LockManager, LockMode, LockResource, LockResult, TransactionLockTracker};
use crate::id::TransactionId;
use crate::TxnResult;
use hashbrown::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Default threshold for triggering lock escalation.
pub const DEFAULT_ESCALATION_THRESHOLD: usize = 5000;

/// Default threshold for component-to-entity escalation.
pub const DEFAULT_COMPONENT_TO_ENTITY_THRESHOLD: usize = 50;

/// Default threshold for entity-to-type escalation.
pub const DEFAULT_ENTITY_TO_TYPE_THRESHOLD: usize = 1000;

/// Default threshold for type-to-table escalation.
pub const DEFAULT_TYPE_TO_TABLE_THRESHOLD: usize = 5000;

// ============================================================================
// Escalation Level
// ============================================================================

/// Level in the lock hierarchy for escalation purposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EscalationLevel {
    /// Individual component lock (finest granularity).
    Component,
    /// Entity lock (covers all components of an entity).
    Entity,
    /// Component type lock (covers all entities with this component).
    ComponentType,
    /// Table lock (coarsest granularity).
    Table,
}

impl EscalationLevel {
    /// Get the parent level in the escalation hierarchy.
    ///
    /// Returns `None` if this is the coarsest level (Table).
    pub fn parent(self) -> Option<Self> {
        match self {
            Self::Component => Some(Self::Entity),
            Self::Entity => Some(Self::ComponentType),
            Self::ComponentType => Some(Self::Table),
            Self::Table => None,
        }
    }

    /// Determine the escalation level for a lock resource.
    pub fn from_resource(resource: &LockResource) -> Self {
        match resource {
            LockResource::Component(_, _) => Self::Component,
            LockResource::Entity(_) => Self::Entity,
            LockResource::ComponentType(_) => Self::ComponentType,
            LockResource::Table => Self::Table,
            LockResource::Predicate(_) => Self::Table,
        }
    }

    /// Get the display name for this level.
    pub fn name(self) -> &'static str {
        match self {
            Self::Component => "Component",
            Self::Entity => "Entity",
            Self::ComponentType => "ComponentType",
            Self::Table => "Table",
        }
    }
}

impl std::fmt::Display for EscalationLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name())
    }
}

// ============================================================================
// Escalation Configuration
// ============================================================================

/// Configuration for lock escalation behavior.
#[derive(Debug, Clone)]
pub struct EscalationConfig {
    /// Global threshold for triggering escalation analysis.
    pub threshold: usize,
    /// Whether escalation is enabled.
    pub enabled: bool,
    /// Threshold for escalating component locks to entity locks.
    pub component_to_entity_threshold: usize,
    /// Threshold for escalating entity locks to component type locks.
    pub entity_to_type_threshold: usize,
    /// Threshold for escalating component type locks to table locks.
    pub type_to_table_threshold: usize,
}

impl Default for EscalationConfig {
    fn default() -> Self {
        Self {
            threshold: DEFAULT_ESCALATION_THRESHOLD,
            enabled: true,
            component_to_entity_threshold: DEFAULT_COMPONENT_TO_ENTITY_THRESHOLD,
            entity_to_type_threshold: DEFAULT_ENTITY_TO_TYPE_THRESHOLD,
            type_to_table_threshold: DEFAULT_TYPE_TO_TABLE_THRESHOLD,
        }
    }
}

impl EscalationConfig {
    /// Create a new configuration with a custom global threshold.
    pub fn with_threshold(threshold: usize) -> Self {
        Self {
            threshold,
            ..Default::default()
        }
    }

    /// Create a disabled escalation configuration.
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Default::default()
        }
    }

    /// Set whether escalation is enabled.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Set the global escalation threshold.
    pub fn threshold(mut self, threshold: usize) -> Self {
        self.threshold = threshold;
        self
    }

    /// Set the component-to-entity escalation threshold.
    pub fn component_to_entity_threshold(mut self, threshold: usize) -> Self {
        self.component_to_entity_threshold = threshold;
        self
    }

    /// Set the entity-to-type escalation threshold.
    pub fn entity_to_type_threshold(mut self, threshold: usize) -> Self {
        self.entity_to_type_threshold = threshold;
        self
    }

    /// Set the type-to-table escalation threshold.
    pub fn type_to_table_threshold(mut self, threshold: usize) -> Self {
        self.type_to_table_threshold = threshold;
        self
    }
}

// ============================================================================
// Escalation Statistics
// ============================================================================

/// Statistics about lock escalation operations.
#[derive(Debug, Default)]
pub struct EscalationStats {
    /// Number of escalation attempts.
    pub escalations_attempted: AtomicUsize,
    /// Number of successful escalations.
    pub escalations_succeeded: AtomicUsize,
    /// Number of failed escalations.
    pub escalations_failed: AtomicUsize,
    /// Total locks released due to escalation.
    pub locks_released_by_escalation: AtomicUsize,
}

impl EscalationStats {
    /// Create new statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get a snapshot of the statistics.
    pub fn snapshot(&self) -> EscalationStatsSnapshot {
        EscalationStatsSnapshot {
            escalations_attempted: self.escalations_attempted.load(Ordering::Relaxed),
            escalations_succeeded: self.escalations_succeeded.load(Ordering::Relaxed),
            escalations_failed: self.escalations_failed.load(Ordering::Relaxed),
            locks_released_by_escalation: self.locks_released_by_escalation.load(Ordering::Relaxed),
        }
    }

    /// Record an escalation attempt.
    pub fn record_attempted(&self) {
        self.escalations_attempted.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a successful escalation.
    pub fn record_succeeded(&self, locks_released: usize) {
        self.escalations_succeeded.fetch_add(1, Ordering::Relaxed);
        self.locks_released_by_escalation
            .fetch_add(locks_released, Ordering::Relaxed);
    }

    /// Record a failed escalation.
    pub fn record_failed(&self) {
        self.escalations_failed.fetch_add(1, Ordering::Relaxed);
    }

    /// Reset all statistics to zero.
    pub fn reset(&self) {
        self.escalations_attempted.store(0, Ordering::Relaxed);
        self.escalations_succeeded.store(0, Ordering::Relaxed);
        self.escalations_failed.store(0, Ordering::Relaxed);
        self.locks_released_by_escalation.store(0, Ordering::Relaxed);
    }
}

/// A point-in-time snapshot of escalation statistics.
#[derive(Debug, Clone, Default)]
pub struct EscalationStatsSnapshot {
    /// Number of escalation attempts.
    pub escalations_attempted: usize,
    /// Number of successful escalations.
    pub escalations_succeeded: usize,
    /// Number of failed escalations.
    pub escalations_failed: usize,
    /// Total locks released due to escalation.
    pub locks_released_by_escalation: usize,
}

impl EscalationStatsSnapshot {
    /// Calculate the success rate (0.0 to 1.0).
    pub fn success_rate(&self) -> f64 {
        if self.escalations_attempted == 0 {
            0.0
        } else {
            self.escalations_succeeded as f64 / self.escalations_attempted as f64
        }
    }

    /// Calculate the average locks released per successful escalation.
    pub fn avg_locks_released(&self) -> f64 {
        if self.escalations_succeeded == 0 {
            0.0
        } else {
            self.locks_released_by_escalation as f64 / self.escalations_succeeded as f64
        }
    }
}

// ============================================================================
// Escalation Plan
// ============================================================================

/// A plan for escalating locks to a coarser granularity.
#[derive(Debug, Clone)]
pub struct EscalationPlan {
    /// The transaction performing the escalation.
    pub txn_id: TransactionId,
    /// Current locks held by the transaction.
    pub current_locks: Vec<(LockResource, LockMode)>,
    /// The target resource to lock (coarser granularity).
    pub target_resource: LockResource,
    /// The lock mode for the target resource.
    pub target_mode: LockMode,
    /// Locks that will be released after acquiring the target lock.
    pub locks_to_release: Vec<LockResource>,
    /// The level being escalated from.
    pub from_level: EscalationLevel,
    /// The level being escalated to.
    pub to_level: EscalationLevel,
}

impl EscalationPlan {
    /// Get the number of locks that will be consolidated.
    pub fn locks_consolidated(&self) -> usize {
        self.locks_to_release.len()
    }

    /// Check if this escalation is worthwhile (releases significant locks).
    pub fn is_worthwhile(&self, min_locks: usize) -> bool {
        self.locks_to_release.len() >= min_locks
    }
}

// ============================================================================
// Escalation Manager
// ============================================================================

/// Manages lock escalation for a transaction system.
///
/// The escalation manager analyzes lock patterns and creates escalation
/// plans when transactions exceed configured thresholds.
#[derive(Debug)]
pub struct EscalationManager {
    config: EscalationConfig,
    stats: EscalationStats,
}

impl EscalationManager {
    /// Create a new escalation manager with the given configuration.
    pub fn new(config: EscalationConfig) -> Self {
        Self {
            config,
            stats: EscalationStats::default(),
        }
    }

    /// Check if escalation should be considered for the given lock count.
    pub fn should_escalate(&self, lock_count: usize) -> bool {
        self.config.enabled && lock_count >= self.config.threshold
    }

    /// Plan an escalation based on current locks.
    ///
    /// Returns `None` if no beneficial escalation can be performed.
    pub fn plan_escalation(
        &self,
        txn_id: TransactionId,
        locks: &[(LockResource, LockMode)],
    ) -> Option<EscalationPlan> {
        if !self.should_escalate(locks.len()) {
            return None;
        }

        // Group locks by different criteria
        let mut entity_components: HashMap<Uuid, Vec<(LockResource, LockMode)>> = HashMap::new();
        let mut type_locks: HashMap<String, Vec<(LockResource, LockMode)>> = HashMap::new();

        for (resource, mode) in locks {
            match resource {
                LockResource::Component(entity_id, component_type) => {
                    entity_components
                        .entry(*entity_id)
                        .or_default()
                        .push((resource.clone(), *mode));
                    type_locks
                        .entry(component_type.clone())
                        .or_default()
                        .push((resource.clone(), *mode));
                }
                LockResource::Entity(entity_id) => {
                    entity_components
                        .entry(*entity_id)
                        .or_default()
                        .push((resource.clone(), *mode));
                }
                LockResource::ComponentType(name) => {
                    type_locks
                        .entry(name.clone())
                        .or_default()
                        .push((resource.clone(), *mode));
                }
                _ => {}
            }
        }

        // Check for type-to-table escalation (highest priority)
        if let Some(plan) = self.try_type_to_table_escalation(txn_id, locks, &type_locks) {
            return Some(plan);
        }

        // Check for entity-to-type escalation
        if let Some(plan) = self.try_entity_to_type_escalation(txn_id, locks, &type_locks) {
            return Some(plan);
        }

        // Check for component-to-entity escalation
        if let Some(plan) = self.try_component_to_entity_escalation(txn_id, locks, &entity_components)
        {
            return Some(plan);
        }

        None
    }

    fn try_type_to_table_escalation(
        &self,
        txn_id: TransactionId,
        locks: &[(LockResource, LockMode)],
        type_locks: &HashMap<String, Vec<(LockResource, LockMode)>>,
    ) -> Option<EscalationPlan> {
        // Find a component type with enough locks to escalate to table
        for (_comp_type, type_specific_locks) in type_locks {
            if type_specific_locks.len() >= self.config.type_to_table_threshold {
                let max_mode = self.get_max_mode(type_specific_locks);
                let locks_to_release: Vec<_> = type_specific_locks
                    .iter()
                    .map(|(r, _)| r.clone())
                    .collect();

                return Some(EscalationPlan {
                    txn_id,
                    current_locks: locks.to_vec(),
                    target_resource: LockResource::Table,
                    target_mode: self.escalate_mode(max_mode),
                    locks_to_release,
                    from_level: EscalationLevel::ComponentType,
                    to_level: EscalationLevel::Table,
                });
            }
        }
        None
    }

    fn try_entity_to_type_escalation(
        &self,
        txn_id: TransactionId,
        locks: &[(LockResource, LockMode)],
        type_locks: &HashMap<String, Vec<(LockResource, LockMode)>>,
    ) -> Option<EscalationPlan> {
        // Find a component type with enough entity locks
        for (comp_type, type_specific_locks) in type_locks {
            if type_specific_locks.len() >= self.config.entity_to_type_threshold {
                let max_mode = self.get_max_mode(type_specific_locks);
                let locks_to_release: Vec<_> = type_specific_locks
                    .iter()
                    .filter(|(r, _)| matches!(r, LockResource::Component(_, _)))
                    .map(|(r, _)| r.clone())
                    .collect();

                if !locks_to_release.is_empty() {
                    return Some(EscalationPlan {
                        txn_id,
                        current_locks: locks.to_vec(),
                        target_resource: LockResource::ComponentType(comp_type.clone()),
                        target_mode: self.escalate_mode(max_mode),
                        locks_to_release,
                        from_level: EscalationLevel::Entity,
                        to_level: EscalationLevel::ComponentType,
                    });
                }
            }
        }
        None
    }

    fn try_component_to_entity_escalation(
        &self,
        txn_id: TransactionId,
        locks: &[(LockResource, LockMode)],
        entity_components: &HashMap<Uuid, Vec<(LockResource, LockMode)>>,
    ) -> Option<EscalationPlan> {
        // Find an entity with enough component locks
        for (entity_id, entity_locks) in entity_components {
            let component_locks: Vec<_> = entity_locks
                .iter()
                .filter(|(r, _)| matches!(r, LockResource::Component(_, _)))
                .cloned()
                .collect();

            if component_locks.len() >= self.config.component_to_entity_threshold {
                let max_mode = self.get_max_mode(&component_locks);
                let locks_to_release: Vec<_> =
                    component_locks.iter().map(|(r, _)| r.clone()).collect();

                return Some(EscalationPlan {
                    txn_id,
                    current_locks: locks.to_vec(),
                    target_resource: LockResource::Entity(*entity_id),
                    target_mode: self.escalate_mode(max_mode),
                    locks_to_release,
                    from_level: EscalationLevel::Component,
                    to_level: EscalationLevel::Entity,
                });
            }
        }
        None
    }

    fn get_max_mode(&self, locks: &[(LockResource, LockMode)]) -> LockMode {
        locks
            .iter()
            .map(|(_, mode)| *mode)
            .max_by_key(|m| m.strength())
            .unwrap_or(LockMode::IntentShared)
    }

    /// Convert intention locks to their non-intention equivalents for escalation.
    fn escalate_mode(&self, mode: LockMode) -> LockMode {
        match mode {
            LockMode::IntentShared => LockMode::Shared,
            LockMode::IntentExclusive => LockMode::Exclusive,
            LockMode::SharedIntentExclusive => LockMode::Exclusive,
            other => other,
        }
    }

    /// Get the escalation statistics.
    pub fn stats(&self) -> &EscalationStats {
        &self.stats
    }

    /// Get the current configuration.
    pub fn config(&self) -> &EscalationConfig {
        &self.config
    }

    /// Record an escalation attempt.
    pub fn record_attempted(&self) {
        self.stats.record_attempted();
    }

    /// Record a successful escalation.
    pub fn record_succeeded(&self, locks_released: usize) {
        self.stats.record_succeeded(locks_released);
    }

    /// Record a failed escalation.
    pub fn record_failed(&self) {
        self.stats.record_failed();
    }
}

impl Default for EscalationManager {
    fn default() -> Self {
        Self::new(EscalationConfig::default())
    }
}

// ============================================================================
// Escalation Event
// ============================================================================

/// An event describing a lock escalation that occurred.
#[derive(Debug, Clone)]
pub struct EscalationEvent {
    /// The transaction that performed the escalation.
    pub txn_id: TransactionId,
    /// The level escalated from.
    pub from_level: EscalationLevel,
    /// The level escalated to.
    pub to_level: EscalationLevel,
    /// Number of locks before escalation.
    pub locks_before: usize,
    /// Number of locks after escalation.
    pub locks_after: usize,
    /// The target resource that was locked.
    pub target_resource: LockResource,
    /// When the escalation occurred.
    pub timestamp: Instant,
}

impl EscalationEvent {
    /// Create a new escalation event from a successful escalation.
    pub fn from_plan(plan: &EscalationPlan, locks_after: usize) -> Self {
        Self {
            txn_id: plan.txn_id,
            from_level: plan.from_level,
            to_level: plan.to_level,
            locks_before: plan.current_locks.len(),
            locks_after,
            target_resource: plan.target_resource.clone(),
            timestamp: Instant::now(),
        }
    }

    /// Get the number of locks saved by this escalation.
    pub fn locks_saved(&self) -> usize {
        self.locks_before.saturating_sub(self.locks_after)
    }
}

// ============================================================================
// Escalation Observer
// ============================================================================

/// Observer trait for monitoring escalation events.
pub trait EscalationObserver: Send + Sync {
    /// Called when an escalation is successfully performed.
    fn on_escalation(&self, event: &EscalationEvent);

    /// Called when an escalation attempt fails.
    fn on_escalation_failed(&self, txn_id: TransactionId, reason: &str);
}

/// A no-op observer that does nothing.
#[derive(Debug, Default)]
pub struct NoOpEscalationObserver;

impl EscalationObserver for NoOpEscalationObserver {
    fn on_escalation(&self, _event: &EscalationEvent) {}
    fn on_escalation_failed(&self, _txn_id: TransactionId, _reason: &str) {}
}

/// An observer that logs escalation events using tracing.
#[derive(Debug, Default)]
pub struct LoggingEscalationObserver;

impl EscalationObserver for LoggingEscalationObserver {
    fn on_escalation(&self, event: &EscalationEvent) {
        tracing::info!(
            txn_id = %event.txn_id,
            from = %event.from_level,
            to = %event.to_level,
            locks_before = event.locks_before,
            locks_after = event.locks_after,
            locks_saved = event.locks_saved(),
            "Lock escalation performed"
        );
    }

    fn on_escalation_failed(&self, txn_id: TransactionId, reason: &str) {
        tracing::warn!(
            txn_id = %txn_id,
            reason = reason,
            "Lock escalation failed"
        );
    }
}

// ============================================================================
// Lock Manager Integration
// ============================================================================

impl LockManager {
    /// Acquire a lock with automatic escalation support.
    ///
    /// This method checks if escalation should occur before acquiring the
    /// requested lock. If escalation is beneficial, it will consolidate
    /// existing locks into a coarser-grained lock.
    pub fn acquire_with_escalation(
        &self,
        txn_id: TransactionId,
        resource: LockResource,
        mode: LockMode,
        timeout: Duration,
        tracker: &TransactionLockTracker,
        escalation_mgr: &EscalationManager,
    ) -> TxnResult<LockResult> {
        let lock_count = tracker.count();

        // Check if escalation should be attempted
        if escalation_mgr.should_escalate(lock_count) {
            let locks = tracker.get_all();

            if let Some(plan) = escalation_mgr.plan_escalation(txn_id, &locks) {
                escalation_mgr.record_attempted();

                // Try to execute the escalation
                match self.execute_escalation(&plan, tracker, timeout) {
                    Ok(true) => {
                        escalation_mgr.record_succeeded(plan.locks_to_release.len());
                    }
                    Ok(false) | Err(_) => {
                        escalation_mgr.record_failed();
                    }
                }
            }
        }

        // Now acquire the requested lock
        let result = self.acquire(txn_id, resource.clone(), mode, timeout)?;

        if result.is_success() {
            tracker.add(resource, mode);
        }

        Ok(result)
    }

    /// Execute an escalation plan.
    ///
    /// Returns `Ok(true)` if the escalation succeeded, `Ok(false)` if
    /// the target lock couldn't be acquired, or an error if something
    /// went wrong.
    fn execute_escalation(
        &self,
        plan: &EscalationPlan,
        tracker: &TransactionLockTracker,
        timeout: Duration,
    ) -> TxnResult<bool> {
        // First, try to acquire the target (coarser) lock
        let result = self.acquire(
            plan.txn_id,
            plan.target_resource.clone(),
            plan.target_mode,
            timeout,
        )?;

        if result.is_success() {
            // Release the fine-grained locks
            for lock in &plan.locks_to_release {
                let _ = self.release(plan.txn_id, lock);
                tracker.remove(lock);
            }

            // Track the new coarse lock
            tracker.add(plan.target_resource.clone(), plan.target_mode);

            Ok(true)
        } else {
            Ok(false)
        }
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_escalation_level_parent() {
        assert_eq!(
            EscalationLevel::Component.parent(),
            Some(EscalationLevel::Entity)
        );
        assert_eq!(
            EscalationLevel::Entity.parent(),
            Some(EscalationLevel::ComponentType)
        );
        assert_eq!(
            EscalationLevel::ComponentType.parent(),
            Some(EscalationLevel::Table)
        );
        assert_eq!(EscalationLevel::Table.parent(), None);
    }

    #[test]
    fn test_escalation_level_from_resource() {
        let entity_id = Uuid::new_v4();

        assert_eq!(
            EscalationLevel::from_resource(&LockResource::Component(entity_id, "Health".into())),
            EscalationLevel::Component
        );
        assert_eq!(
            EscalationLevel::from_resource(&LockResource::Entity(entity_id)),
            EscalationLevel::Entity
        );
        assert_eq!(
            EscalationLevel::from_resource(&LockResource::ComponentType("Position".into())),
            EscalationLevel::ComponentType
        );
        assert_eq!(
            EscalationLevel::from_resource(&LockResource::Table),
            EscalationLevel::Table
        );
        assert_eq!(
            EscalationLevel::from_resource(&LockResource::Predicate(123)),
            EscalationLevel::Table
        );
    }

    #[test]
    fn test_escalation_level_display() {
        assert_eq!(format!("{}", EscalationLevel::Component), "Component");
        assert_eq!(format!("{}", EscalationLevel::Entity), "Entity");
        assert_eq!(format!("{}", EscalationLevel::ComponentType), "ComponentType");
        assert_eq!(format!("{}", EscalationLevel::Table), "Table");
    }

    #[test]
    fn test_escalation_config_default() {
        let config = EscalationConfig::default();
        assert_eq!(config.threshold, DEFAULT_ESCALATION_THRESHOLD);
        assert!(config.enabled);
        assert_eq!(
            config.component_to_entity_threshold,
            DEFAULT_COMPONENT_TO_ENTITY_THRESHOLD
        );
        assert_eq!(
            config.entity_to_type_threshold,
            DEFAULT_ENTITY_TO_TYPE_THRESHOLD
        );
        assert_eq!(
            config.type_to_table_threshold,
            DEFAULT_TYPE_TO_TABLE_THRESHOLD
        );
    }

    #[test]
    fn test_escalation_config_builder() {
        let config = EscalationConfig::with_threshold(100)
            .component_to_entity_threshold(10)
            .entity_to_type_threshold(50)
            .type_to_table_threshold(200);

        assert_eq!(config.threshold, 100);
        assert_eq!(config.component_to_entity_threshold, 10);
        assert_eq!(config.entity_to_type_threshold, 50);
        assert_eq!(config.type_to_table_threshold, 200);
    }

    #[test]
    fn test_escalation_config_disabled() {
        let config = EscalationConfig::disabled();
        assert!(!config.enabled);
    }

    #[test]
    fn test_escalation_threshold() {
        let manager = EscalationManager::new(EscalationConfig::with_threshold(100));

        assert!(!manager.should_escalate(50));
        assert!(!manager.should_escalate(99));
        assert!(manager.should_escalate(100));
        assert!(manager.should_escalate(150));
    }

    #[test]
    fn test_escalation_threshold_disabled() {
        let manager = EscalationManager::new(EscalationConfig::disabled());

        assert!(!manager.should_escalate(50));
        assert!(!manager.should_escalate(5000));
        assert!(!manager.should_escalate(10000));
    }

    #[test]
    fn test_escalation_plan_entity() {
        let manager = EscalationManager::new(
            EscalationConfig::with_threshold(10).component_to_entity_threshold(5),
        );

        let txn = TransactionId::from_parts(1, 100);
        let entity = Uuid::new_v4();

        let locks: Vec<_> = (0..10)
            .map(|i| {
                (
                    LockResource::Component(entity, format!("Component{}", i)),
                    LockMode::Shared,
                )
            })
            .collect();

        let plan = manager.plan_escalation(txn, &locks).unwrap();

        assert_eq!(plan.target_resource, LockResource::Entity(entity));
        assert_eq!(plan.target_mode, LockMode::Shared);
        assert_eq!(plan.locks_to_release.len(), 10);
        assert_eq!(plan.from_level, EscalationLevel::Component);
        assert_eq!(plan.to_level, EscalationLevel::Entity);
    }

    #[test]
    fn test_escalation_plan_type() {
        let manager = EscalationManager::new(
            EscalationConfig::with_threshold(10).entity_to_type_threshold(5),
        );

        let txn = TransactionId::from_parts(1, 100);
        let comp_type = "Position".to_string();

        let locks: Vec<_> = (0..10)
            .map(|_| {
                (
                    LockResource::Component(Uuid::new_v4(), comp_type.clone()),
                    LockMode::IntentShared,
                )
            })
            .collect();

        let plan = manager.plan_escalation(txn, &locks).unwrap();

        assert_eq!(
            plan.target_resource,
            LockResource::ComponentType(comp_type)
        );
        assert_eq!(plan.target_mode, LockMode::Shared); // IS -> S
        assert_eq!(plan.locks_to_release.len(), 10);
    }

    #[test]
    fn test_escalation_plan_table() {
        let manager = EscalationManager::new(
            EscalationConfig::with_threshold(10).type_to_table_threshold(5),
        );

        let txn = TransactionId::from_parts(1, 100);
        let comp_type = "Health".to_string();

        let locks: Vec<_> = (0..10)
            .map(|_| {
                (
                    LockResource::Component(Uuid::new_v4(), comp_type.clone()),
                    LockMode::Exclusive,
                )
            })
            .collect();

        let plan = manager.plan_escalation(txn, &locks).unwrap();

        assert_eq!(plan.target_resource, LockResource::Table);
        assert_eq!(plan.target_mode, LockMode::Exclusive);
    }

    #[test]
    fn test_escalation_mode_upgrade() {
        let manager = EscalationManager::default();

        assert_eq!(
            manager.escalate_mode(LockMode::IntentShared),
            LockMode::Shared
        );
        assert_eq!(
            manager.escalate_mode(LockMode::IntentExclusive),
            LockMode::Exclusive
        );
        assert_eq!(
            manager.escalate_mode(LockMode::SharedIntentExclusive),
            LockMode::Exclusive
        );
        assert_eq!(manager.escalate_mode(LockMode::Shared), LockMode::Shared);
        assert_eq!(
            manager.escalate_mode(LockMode::Exclusive),
            LockMode::Exclusive
        );
    }

    #[test]
    fn test_escalation_stats() {
        let manager = EscalationManager::default();

        manager.record_attempted();
        manager.record_succeeded(100);
        manager.record_failed();

        let stats = manager.stats().snapshot();
        assert_eq!(stats.escalations_attempted, 1);
        assert_eq!(stats.escalations_succeeded, 1);
        assert_eq!(stats.escalations_failed, 1);
        assert_eq!(stats.locks_released_by_escalation, 100);
    }

    #[test]
    fn test_escalation_stats_snapshot_rates() {
        let stats = EscalationStatsSnapshot {
            escalations_attempted: 10,
            escalations_succeeded: 8,
            escalations_failed: 2,
            locks_released_by_escalation: 400,
        };

        assert!((stats.success_rate() - 0.8).abs() < 0.001);
        assert!((stats.avg_locks_released() - 50.0).abs() < 0.001);
    }

    #[test]
    fn test_escalation_stats_snapshot_rates_zero() {
        let stats = EscalationStatsSnapshot::default();

        assert_eq!(stats.success_rate(), 0.0);
        assert_eq!(stats.avg_locks_released(), 0.0);
    }

    #[test]
    fn test_escalation_plan_worthwhile() {
        let plan = EscalationPlan {
            txn_id: TransactionId::from_parts(1, 100),
            current_locks: vec![],
            target_resource: LockResource::Table,
            target_mode: LockMode::Shared,
            locks_to_release: vec![
                LockResource::entity(Uuid::new_v4()),
                LockResource::entity(Uuid::new_v4()),
            ],
            from_level: EscalationLevel::Entity,
            to_level: EscalationLevel::Table,
        };

        assert!(plan.is_worthwhile(2));
        assert!(!plan.is_worthwhile(3));
        assert_eq!(plan.locks_consolidated(), 2);
    }

    #[test]
    fn test_escalation_event_from_plan() {
        let plan = EscalationPlan {
            txn_id: TransactionId::from_parts(1, 100),
            current_locks: vec![
                (LockResource::entity(Uuid::new_v4()), LockMode::Shared),
                (LockResource::entity(Uuid::new_v4()), LockMode::Shared),
                (LockResource::entity(Uuid::new_v4()), LockMode::Shared),
            ],
            target_resource: LockResource::Table,
            target_mode: LockMode::Shared,
            locks_to_release: vec![
                LockResource::entity(Uuid::new_v4()),
                LockResource::entity(Uuid::new_v4()),
            ],
            from_level: EscalationLevel::Entity,
            to_level: EscalationLevel::Table,
        };

        let event = EscalationEvent::from_plan(&plan, 1);

        assert_eq!(event.txn_id, plan.txn_id);
        assert_eq!(event.from_level, EscalationLevel::Entity);
        assert_eq!(event.to_level, EscalationLevel::Table);
        assert_eq!(event.locks_before, 3);
        assert_eq!(event.locks_after, 1);
        assert_eq!(event.locks_saved(), 2);
    }

    #[test]
    fn test_escalation_no_plan_below_threshold() {
        let manager = EscalationManager::new(EscalationConfig::with_threshold(100));

        let txn = TransactionId::from_parts(1, 100);
        let locks: Vec<_> = (0..50)
            .map(|i| {
                (
                    LockResource::Component(Uuid::new_v4(), format!("Comp{}", i)),
                    LockMode::Shared,
                )
            })
            .collect();

        let plan = manager.plan_escalation(txn, &locks);
        assert!(plan.is_none());
    }

    #[test]
    fn test_noop_observer() {
        let observer = NoOpEscalationObserver;

        let event = EscalationEvent {
            txn_id: TransactionId::from_parts(1, 100),
            from_level: EscalationLevel::Component,
            to_level: EscalationLevel::Entity,
            locks_before: 10,
            locks_after: 1,
            target_resource: LockResource::entity(Uuid::new_v4()),
            timestamp: Instant::now(),
        };

        observer.on_escalation(&event);
        observer.on_escalation_failed(TransactionId::from_parts(1, 100), "test");
    }

    #[test]
    fn test_manager_default() {
        let manager = EscalationManager::default();
        assert!(manager.config().enabled);
        assert_eq!(manager.config().threshold, DEFAULT_ESCALATION_THRESHOLD);
    }

    #[test]
    fn test_stats_reset() {
        let stats = EscalationStats::new();
        stats.record_attempted();
        stats.record_succeeded(50);

        assert_eq!(stats.escalations_attempted.load(Ordering::Relaxed), 1);

        stats.reset();

        assert_eq!(stats.escalations_attempted.load(Ordering::Relaxed), 0);
        assert_eq!(stats.escalations_succeeded.load(Ordering::Relaxed), 0);
        assert_eq!(stats.locks_released_by_escalation.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn test_mixed_lock_types_escalation() {
        let manager = EscalationManager::new(
            EscalationConfig::with_threshold(15)
                .component_to_entity_threshold(5)
                .entity_to_type_threshold(10),
        );

        let txn = TransactionId::from_parts(1, 100);
        let entity = Uuid::new_v4();

        // Mix of component locks for same entity
        let mut locks: Vec<_> = (0..8)
            .map(|i| {
                (
                    LockResource::Component(entity, format!("Comp{}", i)),
                    LockMode::Shared,
                )
            })
            .collect();

        // Add some other locks to reach threshold
        for i in 0..7 {
            locks.push((
                LockResource::Component(Uuid::new_v4(), format!("OtherComp{}", i)),
                LockMode::Shared,
            ));
        }

        let plan = manager.plan_escalation(txn, &locks).unwrap();

        // Should escalate the entity with 8 component locks
        assert_eq!(plan.target_resource, LockResource::Entity(entity));
        assert_eq!(plan.locks_to_release.len(), 8);
    }
}
