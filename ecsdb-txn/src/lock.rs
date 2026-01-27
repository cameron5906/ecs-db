//! Lock types and lock table for transaction isolation.
//!
//! This module provides the lock primitives used to implement
//! transaction isolation levels. It supports a 256-partition lock
//! table for reduced contention and multiple lock modes including
//! intention locks for hierarchical locking.
//!
//! # Lock Modes
//!
//! - **S** (Shared): Read lock, compatible with other shared locks
//! - **X** (Exclusive): Write lock, incompatible with all other locks
//! - **IS** (Intent Shared): Signals intent to acquire shared locks on descendants
//! - **IX** (Intent Exclusive): Signals intent to acquire exclusive locks on descendants
//! - **SIX** (Shared + Intent Exclusive): Shared lock with intent to exclusively lock descendants

use crate::id::TransactionId;
use hashbrown::HashMap;
use parking_lot::RwLock;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;
use uuid::Uuid;

/// Number of partitions in the lock table for reduced contention.
pub const NUM_PARTITIONS: usize = 256;

/// Lock modes for transaction locking.
///
/// The lock modes follow the standard SQL/DB2 locking protocol with
/// intention locks for hierarchical locking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum LockMode {
    /// Shared lock (read) - compatible with other shared locks.
    Shared = 0,
    /// Exclusive lock (write) - incompatible with all other locks.
    Exclusive = 1,
    /// Intent Shared - signals intent to read descendants.
    IntentShared = 2,
    /// Intent Exclusive - signals intent to write descendants.
    IntentExclusive = 3,
    /// Shared + Intent Exclusive - read lock with intent to write descendants.
    SharedIntentExclusive = 4,
}

/// Lock compatibility matrix.
///
/// ```text
///         │  S  │  X  │ IS  │ IX  │ SIX │
///     ────┼─────┼─────┼─────┼─────┼─────┤
///      S  │  Y  │  N  │  Y  │  N  │  N  │
///      X  │  N  │  N  │  N  │  N  │  N  │
///     IS  │  Y  │  N  │  Y  │  Y  │  Y  │
///     IX  │  N  │  N  │  Y  │  Y  │  N  │
///     SIX │  N  │  N  │  Y  │  N  │  N  │
/// ```
const COMPATIBILITY_MATRIX: [[bool; 5]; 5] = [
    // S      X      IS     IX     SIX
    [true, false, true, false, false],  // S
    [false, false, false, false, false], // X
    [true, false, true, true, true],     // IS
    [false, false, true, true, false],   // IX
    [false, false, true, false, false],  // SIX
];

impl LockMode {
    /// Check if this lock mode is compatible with another.
    pub fn is_compatible(self, other: Self) -> bool {
        COMPATIBILITY_MATRIX[self as usize][other as usize]
    }

    /// Check if this is an intention lock mode.
    pub fn is_intent(self) -> bool {
        matches!(
            self,
            Self::IntentShared | Self::IntentExclusive | Self::SharedIntentExclusive
        )
    }

    /// Get the strength of this lock mode for upgrade comparison.
    ///
    /// Higher strength means stronger lock.
    pub fn strength(self) -> u8 {
        match self {
            Self::IntentShared => 1,
            Self::Shared => 2,
            Self::IntentExclusive => 3,
            Self::SharedIntentExclusive => 4,
            Self::Exclusive => 5,
        }
    }

    /// Check if this lock mode can be upgraded to the target mode.
    pub fn can_upgrade_to(self, target: Self) -> bool {
        target.strength() > self.strength()
    }

    /// Check if this lock mode conflicts with another (not compatible).
    pub fn conflicts_with(self, other: Self) -> bool {
        !self.is_compatible(other)
    }
}

impl std::fmt::Display for LockMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shared => write!(f, "S"),
            Self::Exclusive => write!(f, "X"),
            Self::IntentShared => write!(f, "IS"),
            Self::IntentExclusive => write!(f, "IX"),
            Self::SharedIntentExclusive => write!(f, "SIX"),
        }
    }
}

/// A resource that can be locked.
///
/// Resources form a hierarchy: Table -> ComponentType -> Entity -> Component
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LockResource {
    /// Lock on a specific entity.
    Entity(Uuid),
    /// Lock on a specific component of an entity.
    Component(Uuid, String),
    /// Lock on a component type (all components of this type).
    ComponentType(String),
    /// Lock on the entire table.
    Table,
    /// Lock on a predicate (for predicate locking / phantom prevention).
    Predicate(u64),
}

impl LockResource {
    /// Get the partition ID for this resource.
    ///
    /// Uses hashing to distribute resources across partitions.
    pub fn partition_id(&self) -> usize {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.hash(&mut hasher);
        (hasher.finish() as usize) % NUM_PARTITIONS
    }

    /// Create an entity lock resource.
    pub fn entity(id: Uuid) -> Self {
        Self::Entity(id)
    }

    /// Create a component lock resource.
    pub fn component(entity_id: Uuid, component_type: impl Into<String>) -> Self {
        Self::Component(entity_id, component_type.into())
    }

    /// Create a component type lock resource.
    pub fn component_type(name: impl Into<String>) -> Self {
        Self::ComponentType(name.into())
    }

    /// Create a predicate lock resource.
    pub fn predicate(hash: u64) -> Self {
        Self::Predicate(hash)
    }

    /// Create a table lock resource.
    pub fn table() -> Self {
        Self::Table
    }
}

impl std::fmt::Display for LockResource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Entity(id) => write!(f, "entity:{}", id),
            Self::Component(id, comp) => write!(f, "component:{}:{}", id, comp),
            Self::ComponentType(name) => write!(f, "component_type:{}", name),
            Self::Table => write!(f, "table"),
            Self::Predicate(hash) => write!(f, "predicate:{:x}", hash),
        }
    }
}

/// A transaction that currently holds a lock.
#[derive(Debug, Clone)]
pub struct LockHolder {
    /// The transaction holding the lock.
    pub txn_id: TransactionId,
    /// The lock mode held.
    pub mode: LockMode,
    /// When the lock was acquired.
    pub acquired_at: Instant,
}

impl LockHolder {
    /// Create a new lock holder.
    pub fn new(txn_id: TransactionId, mode: LockMode) -> Self {
        Self {
            txn_id,
            mode,
            acquired_at: Instant::now(),
        }
    }
}

/// A transaction waiting to acquire a lock.
#[derive(Debug)]
pub struct LockWaiter {
    /// The transaction waiting for the lock.
    pub txn_id: TransactionId,
    /// The lock mode requested.
    pub mode: LockMode,
    /// When the wait started.
    pub enqueued_at: Instant,
    /// Condition variable for notification when lock is granted.
    pub notifier: Arc<(Mutex<bool>, Condvar)>,
}

impl LockWaiter {
    /// Create a new lock waiter.
    pub fn new(txn_id: TransactionId, mode: LockMode) -> Self {
        Self {
            txn_id,
            mode,
            enqueued_at: Instant::now(),
            notifier: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    /// Get a clone of the notifier for signaling.
    pub fn notifier(&self) -> Arc<(Mutex<bool>, Condvar)> {
        Arc::clone(&self.notifier)
    }

    /// Notify this waiter that the lock is available.
    pub fn notify(&self) {
        let (lock, cvar) = &*self.notifier;
        let mut granted = lock.lock().unwrap();
        *granted = true;
        cvar.notify_one();
    }
}

impl Clone for LockWaiter {
    fn clone(&self) -> Self {
        Self {
            txn_id: self.txn_id,
            mode: self.mode,
            enqueued_at: self.enqueued_at,
            notifier: Arc::clone(&self.notifier),
        }
    }
}

/// A lock entry for a specific resource.
///
/// Contains the current holders and waiting transactions.
#[derive(Debug)]
pub struct LockEntry {
    /// The resource being locked.
    pub resource: LockResource,
    /// Transactions currently holding the lock.
    pub holders: Vec<LockHolder>,
    /// Transactions waiting for the lock.
    pub waiters: VecDeque<LockWaiter>,
    /// Total number of lock acquisitions on this entry.
    pub lock_count: u32,
}

impl LockEntry {
    /// Create a new lock entry for a resource.
    pub fn new(resource: LockResource) -> Self {
        Self {
            resource,
            holders: Vec::new(),
            waiters: VecDeque::new(),
            lock_count: 0,
        }
    }

    /// Check if the lock is currently held.
    pub fn is_held(&self) -> bool {
        !self.holders.is_empty()
    }

    /// Check if there are waiting transactions.
    pub fn has_waiters(&self) -> bool {
        !self.waiters.is_empty()
    }

    /// Get the strongest granted lock mode, if any.
    pub fn granted_mode(&self) -> Option<LockMode> {
        self.holders
            .iter()
            .map(|h| h.mode)
            .max_by_key(|m| m.strength())
    }

    /// Check if a specific transaction holds the lock.
    pub fn is_held_by(&self, txn_id: TransactionId) -> bool {
        self.holders.iter().any(|h| h.txn_id == txn_id)
    }

    /// Get the lock holder for a specific transaction.
    pub fn get_holder(&self, txn_id: TransactionId) -> Option<&LockHolder> {
        self.holders.iter().find(|h| h.txn_id == txn_id)
    }

    /// Get the lock mode held by a specific transaction.
    pub fn mode_held_by(&self, txn_id: TransactionId) -> Option<LockMode> {
        self.get_holder(txn_id).map(|h| h.mode)
    }

    /// Check if a lock can be granted to a transaction.
    pub fn can_grant(&self, mode: LockMode, txn_id: TransactionId) -> bool {
        // If no holders, always grant
        if self.holders.is_empty() {
            return true;
        }

        // If transaction already holds a lock
        if let Some(holder) = self.get_holder(txn_id) {
            // Same or weaker mode - already have it
            if holder.mode == mode || !holder.mode.can_upgrade_to(mode) {
                return true;
            }
            // Check if upgrade is possible (no conflicting holders)
        }

        // Check compatibility with all current holders
        self.holders
            .iter()
            .all(|h| h.txn_id == txn_id || h.mode.is_compatible(mode))
    }

    /// Add a lock holder.
    ///
    /// If the transaction already holds a lock, upgrade if the new mode is stronger.
    pub fn add_holder(&mut self, txn_id: TransactionId, mode: LockMode) {
        if let Some(holder) = self.holders.iter_mut().find(|h| h.txn_id == txn_id) {
            // Upgrade if new mode is stronger
            if mode.strength() > holder.mode.strength() {
                holder.mode = mode;
                holder.acquired_at = Instant::now();
            }
        } else {
            self.holders.push(LockHolder::new(txn_id, mode));
        }
        self.lock_count += 1;
    }

    /// Remove a lock holder.
    ///
    /// Returns true if the holder was found and removed.
    pub fn remove_holder(&mut self, txn_id: TransactionId) -> bool {
        if let Some(pos) = self.holders.iter().position(|h| h.txn_id == txn_id) {
            self.holders.remove(pos);
            self.lock_count = self.lock_count.saturating_sub(1);
            true
        } else {
            false
        }
    }

    /// Add a waiter to the queue.
    pub fn add_waiter(&mut self, waiter: LockWaiter) {
        self.waiters.push_back(waiter);
    }

    /// Remove a waiter from the queue.
    pub fn remove_waiter(&mut self, txn_id: TransactionId) -> Option<LockWaiter> {
        if let Some(pos) = self.waiters.iter().position(|w| w.txn_id == txn_id) {
            self.waiters.remove(pos)
        } else {
            None
        }
    }

    /// Get the next waiter that can be granted.
    pub fn next_grantable_waiter(&self) -> Option<&LockWaiter> {
        self.waiters.iter().find(|w| self.can_grant(w.mode, w.txn_id))
    }

    /// Grant locks to waiting transactions if possible.
    ///
    /// Returns the number of waiters that were granted.
    pub fn grant_waiting(&mut self) -> usize {
        let mut granted = 0;

        // Try to grant to each waiter in order
        while let Some(waiter) = self.waiters.front() {
            if self.can_grant(waiter.mode, waiter.txn_id) {
                let waiter = self.waiters.pop_front().unwrap();
                self.add_holder(waiter.txn_id, waiter.mode);
                waiter.notify();
                granted += 1;
            } else {
                break; // Stop at first non-grantable to maintain fairness
            }
        }

        granted
    }

    /// Check if an exclusive lock is held.
    pub fn has_exclusive(&self) -> bool {
        self.holders.iter().any(|h| h.mode == LockMode::Exclusive)
    }

    /// Get the holder of an exclusive lock.
    pub fn exclusive_holder(&self) -> Option<TransactionId> {
        self.holders
            .iter()
            .find(|h| h.mode == LockMode::Exclusive)
            .map(|h| h.txn_id)
    }

    /// Get all transactions holding locks.
    pub fn holder_txns(&self) -> Vec<TransactionId> {
        self.holders.iter().map(|h| h.txn_id).collect()
    }

    /// Get all transactions waiting for locks.
    pub fn waiter_txns(&self) -> Vec<TransactionId> {
        self.waiters.iter().map(|w| w.txn_id).collect()
    }
}

impl Default for LockEntry {
    fn default() -> Self {
        Self::new(LockResource::Table)
    }
}

impl Clone for LockEntry {
    fn clone(&self) -> Self {
        Self {
            resource: self.resource.clone(),
            holders: self.holders.clone(),
            waiters: self.waiters.iter().cloned().collect(),
            lock_count: self.lock_count,
        }
    }
}

/// Statistics for a lock partition.
#[derive(Debug, Default)]
pub struct PartitionStats {
    /// Number of lock acquisitions.
    pub acquisitions: AtomicU64,
    /// Number of lock releases.
    pub releases: AtomicU64,
    /// Number of contentions (had to wait).
    pub contentions: AtomicU64,
    /// Number of deadlocks detected.
    pub deadlocks: AtomicU64,
}

impl PartitionStats {
    /// Get a snapshot of the statistics.
    pub fn snapshot(&self) -> PartitionStatsSnapshot {
        PartitionStatsSnapshot {
            acquisitions: self.acquisitions.load(Ordering::Relaxed),
            releases: self.releases.load(Ordering::Relaxed),
            contentions: self.contentions.load(Ordering::Relaxed),
            deadlocks: self.deadlocks.load(Ordering::Relaxed),
        }
    }
}

/// A point-in-time snapshot of partition statistics.
#[derive(Debug, Clone, Default)]
pub struct PartitionStatsSnapshot {
    /// Number of lock acquisitions.
    pub acquisitions: u64,
    /// Number of lock releases.
    pub releases: u64,
    /// Number of contentions.
    pub contentions: u64,
    /// Number of deadlocks.
    pub deadlocks: u64,
}

/// A partition of the lock table.
///
/// Each partition is independently locked to reduce contention.
#[derive(Debug)]
pub struct LockPartition {
    /// Lock entries in this partition.
    locks: RwLock<HashMap<LockResource, LockEntry>>,
    /// Statistics for this partition.
    stats: PartitionStats,
}

impl LockPartition {
    /// Create a new lock partition.
    pub fn new() -> Self {
        Self {
            locks: RwLock::new(HashMap::new()),
            stats: PartitionStats::default(),
        }
    }

    /// Get or create a lock entry for a resource.
    pub fn get_or_create(&self, resource: LockResource) -> LockEntry {
        let mut locks = self.locks.write();
        locks
            .entry(resource.clone())
            .or_insert_with(|| LockEntry::new(resource))
            .clone()
    }

    /// Get a lock entry if it exists.
    pub fn get_entry(&self, resource: &LockResource) -> Option<LockEntry> {
        self.locks.read().get(resource).cloned()
    }

    /// Execute a function with read access to an entry.
    pub fn with_entry<F, R>(&self, resource: &LockResource, f: F) -> Option<R>
    where
        F: FnOnce(&LockEntry) -> R,
    {
        self.locks.read().get(resource).map(f)
    }

    /// Execute a function with write access to an entry.
    pub fn with_entry_mut<F, R>(&self, resource: &LockResource, f: F) -> Option<R>
    where
        F: FnOnce(&mut LockEntry) -> R,
    {
        self.locks.write().get_mut(resource).map(f)
    }

    /// Insert or update an entry.
    pub fn upsert_entry(&self, entry: LockEntry) {
        self.locks.write().insert(entry.resource.clone(), entry);
    }

    /// Remove a lock entry.
    pub fn remove_entry(&self, resource: &LockResource) -> Option<LockEntry> {
        self.locks.write().remove(resource)
    }

    /// Clean up empty entries (no holders, no waiters).
    pub fn cleanup_empty(&self) {
        let mut locks = self.locks.write();
        locks.retain(|_, entry| entry.is_held() || entry.has_waiters());
    }

    /// Record a lock acquisition.
    pub fn record_acquisition(&self) {
        self.stats.acquisitions.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a lock release.
    pub fn record_release(&self) {
        self.stats.releases.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a contention event.
    pub fn record_contention(&self) {
        self.stats.contentions.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a deadlock.
    pub fn record_deadlock(&self) {
        self.stats.deadlocks.fetch_add(1, Ordering::Relaxed);
    }

    /// Get partition statistics.
    pub fn stats(&self) -> &PartitionStats {
        &self.stats
    }

    /// Get all lock entries in this partition.
    pub fn entries(&self) -> Vec<LockEntry> {
        self.locks.read().values().cloned().collect()
    }

    /// Get the number of entries in this partition.
    pub fn entry_count(&self) -> usize {
        self.locks.read().len()
    }
}

impl Default for LockPartition {
    fn default() -> Self {
        Self::new()
    }
}

/// Global lock statistics.
#[derive(Debug, Default)]
pub struct LockStats {
    /// Total lock acquisitions.
    pub total_acquisitions: AtomicU64,
    /// Total lock releases.
    pub total_releases: AtomicU64,
    /// Total contentions.
    pub total_contentions: AtomicU64,
    /// Total deadlocks.
    pub total_deadlocks: AtomicU64,
    /// Total timeouts.
    pub total_timeouts: AtomicU64,
}

impl LockStats {
    /// Get a snapshot of the statistics.
    pub fn snapshot(&self) -> LockStatsSnapshot {
        LockStatsSnapshot {
            total_acquisitions: self.total_acquisitions.load(Ordering::Relaxed),
            total_releases: self.total_releases.load(Ordering::Relaxed),
            total_contentions: self.total_contentions.load(Ordering::Relaxed),
            total_deadlocks: self.total_deadlocks.load(Ordering::Relaxed),
            total_timeouts: self.total_timeouts.load(Ordering::Relaxed),
        }
    }
}

/// A point-in-time snapshot of lock statistics.
#[derive(Debug, Clone, Default)]
pub struct LockStatsSnapshot {
    /// Total lock acquisitions.
    pub total_acquisitions: u64,
    /// Total lock releases.
    pub total_releases: u64,
    /// Total contentions.
    pub total_contentions: u64,
    /// Total deadlocks.
    pub total_deadlocks: u64,
    /// Total timeouts.
    pub total_timeouts: u64,
}

/// The lock manager with partitioned lock table.
///
/// Uses 256 partitions to reduce contention. Resources are hashed
/// to determine their partition.
pub struct LockManager {
    /// The lock partitions.
    partitions: Box<[LockPartition; NUM_PARTITIONS]>,
    /// Global statistics.
    global_stats: LockStats,
}

impl LockManager {
    /// Create a new lock manager.
    pub fn new() -> Self {
        let partitions: Vec<LockPartition> =
            (0..NUM_PARTITIONS).map(|_| LockPartition::new()).collect();

        Self {
            partitions: partitions
                .try_into()
                .map_err(|_| "Failed to create partitions")
                .unwrap(),
            global_stats: LockStats::default(),
        }
    }

    /// Get the partition for a resource.
    pub fn partition(&self, resource: &LockResource) -> &LockPartition {
        &self.partitions[resource.partition_id()]
    }

    /// Get a partition by ID.
    pub fn partition_by_id(&self, id: usize) -> &LockPartition {
        &self.partitions[id % NUM_PARTITIONS]
    }

    /// Get the global statistics.
    pub fn stats(&self) -> &LockStats {
        &self.global_stats
    }

    /// Record a lock acquisition.
    pub fn record_acquisition(&self) {
        self.global_stats
            .total_acquisitions
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Record a lock release.
    pub fn record_release(&self) {
        self.global_stats
            .total_releases
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Record a contention event.
    pub fn record_contention(&self) {
        self.global_stats
            .total_contentions
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Record a deadlock.
    pub fn record_deadlock(&self) {
        self.global_stats
            .total_deadlocks
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Record a timeout.
    pub fn record_timeout(&self) {
        self.global_stats
            .total_timeouts
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Clean up empty entries in all partitions.
    pub fn cleanup(&self) {
        for partition in self.partitions.iter() {
            partition.cleanup_empty();
        }
    }

    /// Get the total number of lock entries.
    pub fn entry_count(&self) -> usize {
        self.partitions.iter().map(|p| p.entry_count()).sum()
    }

    /// Get all partitions.
    pub fn partitions(&self) -> &[LockPartition; NUM_PARTITIONS] {
        &self.partitions
    }
}

impl Default for LockManager {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for LockManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LockManager")
            .field("num_partitions", &NUM_PARTITIONS)
            .field("entry_count", &self.entry_count())
            .field("stats", &self.global_stats.snapshot())
            .finish()
    }
}

// Legacy types for backwards compatibility
// These map to the new types with simplified interface

/// A lock request from a transaction (legacy compatibility).
#[derive(Debug, Clone)]
pub struct LockRequest {
    /// The transaction requesting the lock.
    pub txn_id: TransactionId,
    /// The requested lock mode.
    pub mode: LockMode,
    /// Whether this request is granted.
    pub granted: bool,
}

impl LockRequest {
    /// Create a new lock request.
    pub fn new(txn_id: TransactionId, mode: LockMode) -> Self {
        Self {
            txn_id,
            mode,
            granted: false,
        }
    }

    /// Create a granted lock request.
    pub fn granted(txn_id: TransactionId, mode: LockMode) -> Self {
        Self {
            txn_id,
            mode,
            granted: true,
        }
    }
}

/// Simple lock table (legacy compatibility).
///
/// This is a simplified lock table that wraps the partitioned LockManager.
#[derive(Debug, Default)]
pub struct LockTable {
    /// The underlying lock manager.
    manager: LockManager,
}

impl LockTable {
    /// Create a new lock table.
    pub fn new() -> Self {
        Self {
            manager: LockManager::new(),
        }
    }

    /// Try to acquire a lock on a resource.
    ///
    /// Returns Ok(true) if lock was granted immediately,
    /// Ok(false) if lock request was queued,
    /// Err if there was a conflict.
    pub fn try_lock(
        &self,
        resource: &str,
        txn_id: TransactionId,
        mode: LockMode,
    ) -> crate::TxnResult<bool> {
        let lock_resource = LockResource::ComponentType(resource.to_string());
        let partition = self.manager.partition(&lock_resource);

        let mut entry = partition.get_or_create(lock_resource.clone());

        // Check if we can grant the lock
        if entry.can_grant(mode, txn_id) {
            entry.add_holder(txn_id, mode);
            partition.upsert_entry(entry);
            partition.record_acquisition();
            self.manager.record_acquisition();
            Ok(true)
        } else {
            // Find the conflicting holder
            let holder = entry
                .holders
                .iter()
                .find(|h| h.txn_id != txn_id && h.mode.conflicts_with(mode))
                .map(|h| h.txn_id)
                .unwrap_or(TransactionId::INVALID);

            Err(crate::TxnError::LockConflict {
                holder,
                resource: resource.to_string(),
            })
        }
    }

    /// Release a lock on a resource.
    pub fn unlock(&self, resource: &str, txn_id: TransactionId) -> bool {
        let lock_resource = LockResource::ComponentType(resource.to_string());
        let partition = self.manager.partition(&lock_resource);

        let result = partition.with_entry_mut(&lock_resource, |entry| {
            let removed = entry.remove_holder(txn_id);
            if removed {
                entry.grant_waiting();
            }
            removed
        });

        if result.unwrap_or(false) {
            partition.record_release();
            self.manager.record_release();
            true
        } else {
            false
        }
    }

    /// Release all locks held by a transaction.
    pub fn release_all(&self, txn_id: TransactionId) {
        for partition in self.manager.partitions().iter() {
            for mut entry in partition.entries() {
                let mut modified = false;

                if entry.remove_holder(txn_id) {
                    entry.grant_waiting();
                    partition.record_release();
                    self.manager.record_release();
                    modified = true;
                }

                if entry.remove_waiter(txn_id).is_some() {
                    modified = true;
                }

                if modified {
                    partition.upsert_entry(entry);
                }
            }
        }
    }

    /// Get the number of locks currently in the table.
    pub fn lock_count(&self) -> usize {
        self.manager
            .partitions()
            .iter()
            .flat_map(|p| p.entries())
            .map(|e| e.holders.len())
            .sum()
    }

    /// Check if a resource is locked.
    pub fn is_locked(&self, resource: &str) -> bool {
        let lock_resource = LockResource::ComponentType(resource.to_string());
        let partition = self.manager.partition(&lock_resource);
        partition
            .with_entry(&lock_resource, |e| e.is_held())
            .unwrap_or(false)
    }

    /// Get the underlying lock manager.
    pub fn manager(&self) -> &LockManager {
        &self.manager
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lock_mode_compatibility_shared() {
        assert!(LockMode::Shared.is_compatible(LockMode::Shared));
        assert!(!LockMode::Shared.is_compatible(LockMode::Exclusive));
        assert!(LockMode::Shared.is_compatible(LockMode::IntentShared));
        assert!(!LockMode::Shared.is_compatible(LockMode::IntentExclusive));
        assert!(!LockMode::Shared.is_compatible(LockMode::SharedIntentExclusive));
    }

    #[test]
    fn test_lock_mode_compatibility_exclusive() {
        assert!(!LockMode::Exclusive.is_compatible(LockMode::Shared));
        assert!(!LockMode::Exclusive.is_compatible(LockMode::Exclusive));
        assert!(!LockMode::Exclusive.is_compatible(LockMode::IntentShared));
        assert!(!LockMode::Exclusive.is_compatible(LockMode::IntentExclusive));
        assert!(!LockMode::Exclusive.is_compatible(LockMode::SharedIntentExclusive));
    }

    #[test]
    fn test_lock_mode_compatibility_intent_shared() {
        assert!(LockMode::IntentShared.is_compatible(LockMode::Shared));
        assert!(!LockMode::IntentShared.is_compatible(LockMode::Exclusive));
        assert!(LockMode::IntentShared.is_compatible(LockMode::IntentShared));
        assert!(LockMode::IntentShared.is_compatible(LockMode::IntentExclusive));
        assert!(LockMode::IntentShared.is_compatible(LockMode::SharedIntentExclusive));
    }

    #[test]
    fn test_lock_mode_compatibility_intent_exclusive() {
        assert!(!LockMode::IntentExclusive.is_compatible(LockMode::Shared));
        assert!(!LockMode::IntentExclusive.is_compatible(LockMode::Exclusive));
        assert!(LockMode::IntentExclusive.is_compatible(LockMode::IntentShared));
        assert!(LockMode::IntentExclusive.is_compatible(LockMode::IntentExclusive));
        assert!(!LockMode::IntentExclusive.is_compatible(LockMode::SharedIntentExclusive));
    }

    #[test]
    fn test_lock_mode_compatibility_six() {
        assert!(!LockMode::SharedIntentExclusive.is_compatible(LockMode::Shared));
        assert!(!LockMode::SharedIntentExclusive.is_compatible(LockMode::Exclusive));
        assert!(LockMode::SharedIntentExclusive.is_compatible(LockMode::IntentShared));
        assert!(!LockMode::SharedIntentExclusive.is_compatible(LockMode::IntentExclusive));
        assert!(!LockMode::SharedIntentExclusive.is_compatible(LockMode::SharedIntentExclusive));
    }

    #[test]
    fn test_lock_mode_is_intent() {
        assert!(!LockMode::Shared.is_intent());
        assert!(!LockMode::Exclusive.is_intent());
        assert!(LockMode::IntentShared.is_intent());
        assert!(LockMode::IntentExclusive.is_intent());
        assert!(LockMode::SharedIntentExclusive.is_intent());
    }

    #[test]
    fn test_lock_mode_strength() {
        assert!(LockMode::IntentShared.strength() < LockMode::Shared.strength());
        assert!(LockMode::Shared.strength() < LockMode::IntentExclusive.strength());
        assert!(LockMode::IntentExclusive.strength() < LockMode::SharedIntentExclusive.strength());
        assert!(LockMode::SharedIntentExclusive.strength() < LockMode::Exclusive.strength());
    }

    #[test]
    fn test_lock_mode_can_upgrade() {
        assert!(LockMode::Shared.can_upgrade_to(LockMode::Exclusive));
        assert!(LockMode::IntentShared.can_upgrade_to(LockMode::Shared));
        assert!(!LockMode::Exclusive.can_upgrade_to(LockMode::Shared));
        assert!(!LockMode::Shared.can_upgrade_to(LockMode::Shared));
    }

    #[test]
    fn test_lock_mode_display() {
        assert_eq!(format!("{}", LockMode::Shared), "S");
        assert_eq!(format!("{}", LockMode::Exclusive), "X");
        assert_eq!(format!("{}", LockMode::IntentShared), "IS");
        assert_eq!(format!("{}", LockMode::IntentExclusive), "IX");
        assert_eq!(format!("{}", LockMode::SharedIntentExclusive), "SIX");
    }

    #[test]
    fn test_lock_resource_partition_distribution() {
        let mut counts = vec![0usize; NUM_PARTITIONS];

        for _ in 0..10000 {
            let resource = LockResource::entity(Uuid::new_v4());
            counts[resource.partition_id()] += 1;
        }

        let min = *counts.iter().min().unwrap();
        let max = *counts.iter().max().unwrap();
        let avg = 10000.0 / NUM_PARTITIONS as f64;

        // Allow for reasonable distribution variance
        assert!(
            (min as f64) > avg * 0.3,
            "Poor distribution: min={}, avg={}",
            min,
            avg
        );
        assert!(
            (max as f64) < avg * 2.0,
            "Poor distribution: max={}, avg={}",
            max,
            avg
        );
    }

    #[test]
    fn test_lock_resource_display() {
        let entity_id = Uuid::nil();
        assert_eq!(
            format!("{}", LockResource::Entity(entity_id)),
            format!("entity:{}", entity_id)
        );
        assert_eq!(
            format!("{}", LockResource::Component(entity_id, "Health".into())),
            format!("component:{}:Health", entity_id)
        );
        assert_eq!(
            format!("{}", LockResource::ComponentType("Position".into())),
            "component_type:Position"
        );
        assert_eq!(format!("{}", LockResource::Table), "table");
        assert_eq!(format!("{}", LockResource::Predicate(0xDEAD)), "predicate:dead");
    }

    #[test]
    fn test_lock_entry_new() {
        let resource = LockResource::entity(Uuid::new_v4());
        let entry = LockEntry::new(resource.clone());

        assert_eq!(entry.resource, resource);
        assert!(!entry.is_held());
        assert!(!entry.has_waiters());
        assert_eq!(entry.lock_count, 0);
    }

    #[test]
    fn test_lock_entry_add_remove_holder() {
        let resource = LockResource::entity(Uuid::new_v4());
        let mut entry = LockEntry::new(resource);
        let txn = TransactionId::from_parts(1, 100);

        entry.add_holder(txn, LockMode::Shared);
        assert!(entry.is_held());
        assert!(entry.is_held_by(txn));
        assert_eq!(entry.mode_held_by(txn), Some(LockMode::Shared));

        assert!(entry.remove_holder(txn));
        assert!(!entry.is_held());
        assert!(!entry.is_held_by(txn));
    }

    #[test]
    fn test_lock_entry_can_grant() {
        let resource = LockResource::entity(Uuid::new_v4());
        let mut entry = LockEntry::new(resource);
        let txn1 = TransactionId::from_parts(1, 100);
        let txn2 = TransactionId::from_parts(1, 101);

        // Empty entry - can grant anything
        assert!(entry.can_grant(LockMode::Shared, txn1));
        assert!(entry.can_grant(LockMode::Exclusive, txn1));

        // Add shared lock
        entry.add_holder(txn1, LockMode::Shared);

        // Shared is compatible with shared
        assert!(entry.can_grant(LockMode::Shared, txn2));
        // Exclusive conflicts with shared
        assert!(!entry.can_grant(LockMode::Exclusive, txn2));
        // Same transaction can upgrade
        assert!(entry.can_grant(LockMode::Exclusive, txn1));
    }

    #[test]
    fn test_lock_entry_upgrade() {
        let resource = LockResource::entity(Uuid::new_v4());
        let mut entry = LockEntry::new(resource);
        let txn = TransactionId::from_parts(1, 100);

        entry.add_holder(txn, LockMode::Shared);
        assert_eq!(entry.mode_held_by(txn), Some(LockMode::Shared));

        // Upgrade to exclusive
        entry.add_holder(txn, LockMode::Exclusive);
        assert_eq!(entry.mode_held_by(txn), Some(LockMode::Exclusive));
        assert_eq!(entry.holders.len(), 1); // Should not add duplicate holder
    }

    #[test]
    fn test_lock_entry_waiters() {
        let resource = LockResource::entity(Uuid::new_v4());
        let mut entry = LockEntry::new(resource);
        let txn1 = TransactionId::from_parts(1, 100);
        let txn2 = TransactionId::from_parts(1, 101);

        entry.add_waiter(LockWaiter::new(txn1, LockMode::Shared));
        entry.add_waiter(LockWaiter::new(txn2, LockMode::Exclusive));

        assert!(entry.has_waiters());
        assert_eq!(entry.waiters.len(), 2);

        let removed = entry.remove_waiter(txn1);
        assert!(removed.is_some());
        assert_eq!(entry.waiters.len(), 1);
    }

    #[test]
    fn test_lock_entry_grant_waiting() {
        let resource = LockResource::entity(Uuid::new_v4());
        let mut entry = LockEntry::new(resource);
        let txn1 = TransactionId::from_parts(1, 100);
        let txn2 = TransactionId::from_parts(1, 101);

        // Add waiters
        entry.add_waiter(LockWaiter::new(txn1, LockMode::Shared));
        entry.add_waiter(LockWaiter::new(txn2, LockMode::Shared));

        // Grant waiting - both should be granted since Shared is compatible
        let granted = entry.grant_waiting();
        assert_eq!(granted, 2);
        assert_eq!(entry.holders.len(), 2);
        assert!(!entry.has_waiters());
    }

    #[test]
    fn test_lock_manager_new() {
        let manager = LockManager::new();
        assert_eq!(manager.entry_count(), 0);
    }

    #[test]
    fn test_lock_manager_partition() {
        let manager = LockManager::new();
        let resource = LockResource::entity(Uuid::new_v4());
        let partition = manager.partition(&resource);

        assert_eq!(partition.entry_count(), 0);
    }

    #[test]
    fn test_lock_manager_stats() {
        let manager = LockManager::new();

        manager.record_acquisition();
        manager.record_acquisition();
        manager.record_release();
        manager.record_contention();
        manager.record_deadlock();
        manager.record_timeout();

        let stats = manager.stats().snapshot();
        assert_eq!(stats.total_acquisitions, 2);
        assert_eq!(stats.total_releases, 1);
        assert_eq!(stats.total_contentions, 1);
        assert_eq!(stats.total_deadlocks, 1);
        assert_eq!(stats.total_timeouts, 1);
    }

    #[test]
    fn test_lock_partition_get_or_create() {
        let partition = LockPartition::new();
        let resource = LockResource::entity(Uuid::new_v4());

        let entry = partition.get_or_create(resource.clone());
        assert_eq!(entry.resource, resource);

        // Second call should return same entry
        let entry2 = partition.get_or_create(resource.clone());
        assert_eq!(entry2.resource, resource);
    }

    #[test]
    fn test_lock_partition_cleanup() {
        let partition = LockPartition::new();
        let resource = LockResource::entity(Uuid::new_v4());
        let txn = TransactionId::from_parts(1, 100);

        // Create entry with holder
        let mut entry = partition.get_or_create(resource.clone());
        entry.add_holder(txn, LockMode::Shared);
        partition.upsert_entry(entry);

        assert_eq!(partition.entry_count(), 1);

        // Cleanup should not remove entries with holders
        partition.cleanup_empty();
        assert_eq!(partition.entry_count(), 1);

        // Remove holder
        partition.with_entry_mut(&resource, |e| e.remove_holder(txn));

        // Cleanup should now remove empty entry
        partition.cleanup_empty();
        assert_eq!(partition.entry_count(), 0);
    }

    // Legacy LockTable tests for backwards compatibility
    #[test]
    fn test_lock_table_try_lock_success() {
        let table = LockTable::new();
        let result = table.try_lock("resource1", TransactionId::new(5), LockMode::Shared);
        assert!(result.unwrap());
        assert!(table.is_locked("resource1"));
    }

    #[test]
    fn test_lock_table_shared_compatible() {
        let table = LockTable::new();
        table
            .try_lock("resource1", TransactionId::new(5), LockMode::Shared)
            .unwrap();
        let result = table.try_lock("resource1", TransactionId::new(6), LockMode::Shared);
        assert!(result.unwrap());
    }

    #[test]
    fn test_lock_table_exclusive_conflict() {
        let table = LockTable::new();
        table
            .try_lock("resource1", TransactionId::new(5), LockMode::Exclusive)
            .unwrap();
        let result = table.try_lock("resource1", TransactionId::new(6), LockMode::Shared);
        assert!(result.is_err());
    }

    #[test]
    fn test_lock_table_unlock() {
        let table = LockTable::new();
        table
            .try_lock("resource1", TransactionId::new(5), LockMode::Exclusive)
            .unwrap();
        assert!(table.is_locked("resource1"));

        table.unlock("resource1", TransactionId::new(5));
        assert!(!table.is_locked("resource1"));
    }

    #[test]
    fn test_lock_table_release_all() {
        let table = LockTable::new();
        table
            .try_lock("r1", TransactionId::new(5), LockMode::Shared)
            .unwrap();
        table
            .try_lock("r2", TransactionId::new(5), LockMode::Exclusive)
            .unwrap();
        table
            .try_lock("r3", TransactionId::new(6), LockMode::Shared)
            .unwrap();

        table.release_all(TransactionId::new(5));

        assert!(!table.is_locked("r1"));
        assert!(!table.is_locked("r2"));
        assert!(table.is_locked("r3"));
    }

    #[test]
    fn test_lock_table_reacquire_same_lock() {
        let table = LockTable::new();
        table
            .try_lock("r1", TransactionId::new(5), LockMode::Shared)
            .unwrap();
        // Reacquiring same lock should succeed
        let result = table.try_lock("r1", TransactionId::new(5), LockMode::Shared);
        assert!(result.unwrap());
    }

    #[test]
    fn test_lock_table_lock_count() {
        let table = LockTable::new();
        assert_eq!(table.lock_count(), 0);

        table
            .try_lock("r1", TransactionId::new(5), LockMode::Shared)
            .unwrap();
        table
            .try_lock("r2", TransactionId::new(5), LockMode::Shared)
            .unwrap();
        assert_eq!(table.lock_count(), 2);
    }

    #[test]
    fn test_lock_holder_new() {
        let txn = TransactionId::from_parts(1, 100);
        let holder = LockHolder::new(txn, LockMode::Shared);

        assert_eq!(holder.txn_id, txn);
        assert_eq!(holder.mode, LockMode::Shared);
    }

    #[test]
    fn test_lock_waiter_notify() {
        let txn = TransactionId::from_parts(1, 100);
        let waiter = LockWaiter::new(txn, LockMode::Exclusive);

        // Check initial state
        {
            let (lock, _) = &*waiter.notifier;
            let granted = lock.lock().unwrap();
            assert!(!*granted);
        }

        // Notify
        waiter.notify();

        // Check notified state
        {
            let (lock, _) = &*waiter.notifier;
            let granted = lock.lock().unwrap();
            assert!(*granted);
        }
    }

    #[test]
    fn test_lock_request_new() {
        let req = LockRequest::new(TransactionId::new(5), LockMode::Shared);
        assert_eq!(req.txn_id, TransactionId::new(5));
        assert_eq!(req.mode, LockMode::Shared);
        assert!(!req.granted);
    }

    #[test]
    fn test_lock_request_granted() {
        let req = LockRequest::granted(TransactionId::new(5), LockMode::Exclusive);
        assert!(req.granted);
    }

    #[test]
    fn test_lock_entry_has_exclusive() {
        let resource = LockResource::entity(Uuid::new_v4());
        let mut entry = LockEntry::new(resource);
        let txn = TransactionId::from_parts(1, 100);

        assert!(!entry.has_exclusive());

        entry.add_holder(txn, LockMode::Exclusive);
        assert!(entry.has_exclusive());
        assert_eq!(entry.exclusive_holder(), Some(txn));
    }

    #[test]
    fn test_lock_entry_holder_and_waiter_txns() {
        let resource = LockResource::entity(Uuid::new_v4());
        let mut entry = LockEntry::new(resource);
        let txn1 = TransactionId::from_parts(1, 100);
        let txn2 = TransactionId::from_parts(1, 101);
        let txn3 = TransactionId::from_parts(1, 102);

        entry.add_holder(txn1, LockMode::Shared);
        entry.add_holder(txn2, LockMode::Shared);
        entry.add_waiter(LockWaiter::new(txn3, LockMode::Exclusive));

        let holders = entry.holder_txns();
        assert_eq!(holders.len(), 2);
        assert!(holders.contains(&txn1));
        assert!(holders.contains(&txn2));

        let waiters = entry.waiter_txns();
        assert_eq!(waiters.len(), 1);
        assert!(waiters.contains(&txn3));
    }

    #[test]
    fn test_intent_lock_hierarchy() {
        let resource = LockResource::entity(Uuid::new_v4());
        let mut entry = LockEntry::new(resource);
        let txn1 = TransactionId::from_parts(1, 100);
        let txn2 = TransactionId::from_parts(1, 101);

        // IS locks are compatible with IX locks
        entry.add_holder(txn1, LockMode::IntentShared);
        assert!(entry.can_grant(LockMode::IntentExclusive, txn2));

        // IS locks are compatible with S locks
        assert!(entry.can_grant(LockMode::Shared, txn2));

        // IX locks are not compatible with S locks
        entry.add_holder(txn2, LockMode::IntentExclusive);
        let txn3 = TransactionId::from_parts(1, 102);
        assert!(!entry.can_grant(LockMode::Shared, txn3));
    }
}
