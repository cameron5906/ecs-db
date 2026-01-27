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

pub mod escalation;

use crate::id::TransactionId;
use hashbrown::HashMap;
use parking_lot::{Condvar as ParkingCondvar, Mutex as ParkingMutex, RwLock};
use smallvec::SmallVec;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Number of partitions in the lock table for reduced contention.
pub const NUM_PARTITIONS: usize = 256;

/// Default lock acquisition timeout in milliseconds.
pub const DEFAULT_LOCK_TIMEOUT_MS: u64 = 5000;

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

// ============================================================================
// Lock Acquisition Types
// ============================================================================

/// Result of a lock acquisition attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockResult {
    /// Lock was successfully acquired.
    Granted,
    /// Lock was upgraded to a stronger mode.
    Upgraded,
    /// Transaction already holds an equal or stronger lock.
    AlreadyHeld,
    /// Timed out waiting for the lock.
    Timeout,
    /// Deadlock was detected.
    Deadlock,
}

impl LockResult {
    /// Check if the lock acquisition was successful.
    pub fn is_success(&self) -> bool {
        matches!(self, Self::Granted | Self::Upgraded | Self::AlreadyHeld)
    }

    /// Check if the lock acquisition failed due to timeout.
    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout)
    }

    /// Check if the lock acquisition failed due to deadlock.
    pub fn is_deadlock(&self) -> bool {
        matches!(self, Self::Deadlock)
    }
}

/// A wait queue for blocking lock acquisition.
///
/// Uses a condition variable to efficiently wait for lock availability.
#[derive(Debug)]
pub struct WaitQueue {
    condvar: ParkingCondvar,
    mutex: ParkingMutex<()>,
}

impl WaitQueue {
    /// Create a new wait queue.
    pub fn new() -> Self {
        Self {
            condvar: ParkingCondvar::new(),
            mutex: ParkingMutex::new(()),
        }
    }

    /// Wait for notification with a timeout.
    ///
    /// Returns true if the wait timed out, false if notified.
    pub fn wait(&self, timeout: Duration) -> bool {
        let mut guard = self.mutex.lock();
        self.condvar.wait_for(&mut guard, timeout).timed_out()
    }

    /// Notify one waiting thread.
    pub fn notify_one(&self) {
        self.condvar.notify_one();
    }

    /// Notify all waiting threads.
    pub fn notify_all(&self) {
        self.condvar.notify_all();
    }
}

impl Default for WaitQueue {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// Lock Acquisition Methods
// ============================================================================

impl LockPartition {
    /// Execute a function with read access to the locks map.
    pub fn with_locks<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&HashMap<LockResource, LockEntry>) -> R,
    {
        f(&self.locks.read())
    }

    /// Execute a function with write access to the locks map.
    pub fn with_locks_mut<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&mut HashMap<LockResource, LockEntry>) -> R,
    {
        f(&mut self.locks.write())
    }
}

impl LockManager {
    /// Acquire a lock on a resource with timeout.
    ///
    /// This performs a spin-wait with short sleeps for low-contention scenarios.
    /// For high-contention scenarios, use `acquire_with_wait` with a WaitQueue.
    pub fn acquire(
        &self,
        txn_id: TransactionId,
        resource: LockResource,
        mode: LockMode,
        timeout: Duration,
    ) -> crate::TxnResult<LockResult> {
        let partition = self.partition(&resource);
        let deadline = Instant::now() + timeout;

        loop {
            // Try to acquire the lock
            let result = partition.with_locks_mut(|locks| {
                let entry = locks
                    .entry(resource.clone())
                    .or_insert_with(|| LockEntry::new(resource.clone()));

                // Check if we already hold this lock
                if let Some(holder) = entry.get_holder(txn_id) {
                    if holder.mode == mode {
                        return Some(LockResult::AlreadyHeld);
                    }
                    // Check if we already have a stronger lock
                    if !holder.mode.can_upgrade_to(mode) {
                        return Some(LockResult::AlreadyHeld);
                    }
                }

                // Check if we can grant the lock
                if entry.can_grant(mode, txn_id) {
                    let was_upgrade = entry.is_held_by(txn_id);
                    entry.add_holder(txn_id, mode);
                    return Some(if was_upgrade {
                        LockResult::Upgraded
                    } else {
                        LockResult::Granted
                    });
                }

                None // Need to wait
            });

            if let Some(lock_result) = result {
                if lock_result.is_success() {
                    partition.record_acquisition();
                    self.record_acquisition();
                }
                return Ok(lock_result);
            }

            // Lock not immediately available
            if timeout.is_zero() {
                self.record_timeout();
                return Ok(LockResult::Timeout);
            }

            partition.record_contention();
            self.record_contention();

            // Check deadline
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.record_timeout();
                return Ok(LockResult::Timeout);
            }

            // Short sleep before retry
            std::thread::sleep(Duration::from_micros(100).min(remaining));
        }
    }

    /// Try to acquire a lock without waiting.
    ///
    /// Returns immediately with `Timeout` if the lock is not available.
    pub fn try_acquire(
        &self,
        txn_id: TransactionId,
        resource: LockResource,
        mode: LockMode,
    ) -> crate::TxnResult<LockResult> {
        self.acquire(txn_id, resource, mode, Duration::ZERO)
    }

    /// Acquire a shared lock with timeout.
    pub fn acquire_shared(
        &self,
        txn_id: TransactionId,
        resource: LockResource,
        timeout: Duration,
    ) -> crate::TxnResult<LockResult> {
        self.acquire(txn_id, resource, LockMode::Shared, timeout)
    }

    /// Acquire an exclusive lock with timeout.
    pub fn acquire_exclusive(
        &self,
        txn_id: TransactionId,
        resource: LockResource,
        timeout: Duration,
    ) -> crate::TxnResult<LockResult> {
        self.acquire(txn_id, resource, LockMode::Exclusive, timeout)
    }

    /// Acquire a lock using a wait queue for efficient blocking.
    pub fn acquire_with_wait(
        &self,
        txn_id: TransactionId,
        resource: LockResource,
        mode: LockMode,
        timeout: Duration,
        wait_queue: &WaitQueue,
    ) -> crate::TxnResult<LockResult> {
        let partition = self.partition(&resource);
        let deadline = Instant::now() + timeout;

        // First try without waiting
        let initial_result = partition.with_locks_mut(|locks| {
            let entry = locks
                .entry(resource.clone())
                .or_insert_with(|| LockEntry::new(resource.clone()));

            if entry.can_grant(mode, txn_id) {
                entry.add_holder(txn_id, mode);
                return Some(LockResult::Granted);
            }

            None
        });

        if let Some(result) = initial_result {
            partition.record_acquisition();
            self.record_acquisition();
            return Ok(result);
        }

        if timeout.is_zero() {
            self.record_timeout();
            return Ok(LockResult::Timeout);
        }

        partition.record_contention();
        self.record_contention();

        // Wait loop
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.record_timeout();
                return Ok(LockResult::Timeout);
            }

            let timed_out = wait_queue.wait(remaining);

            // Check if lock is now available
            let result = partition.with_locks_mut(|locks| {
                if let Some(entry) = locks.get_mut(&resource) {
                    if entry.can_grant(mode, txn_id) {
                        entry.add_holder(txn_id, mode);
                        return Some(LockResult::Granted);
                    }
                }
                None
            });

            if let Some(lock_result) = result {
                partition.record_acquisition();
                self.record_acquisition();
                return Ok(lock_result);
            }

            if timed_out {
                self.record_timeout();
                return Ok(LockResult::Timeout);
            }
        }
    }

    /// Release a lock on a resource.
    ///
    /// Returns true if a lock was actually released.
    pub fn release(
        &self,
        txn_id: TransactionId,
        resource: &LockResource,
    ) -> crate::TxnResult<bool> {
        let partition = self.partition(resource);

        let released = partition.with_locks_mut(|locks| {
            if let Some(entry) = locks.get_mut(resource) {
                if entry.remove_holder(txn_id) {
                    // Grant waiting transactions
                    entry.grant_waiting();

                    // Clean up if empty
                    if !entry.is_held() && !entry.has_waiters() {
                        locks.remove(resource);
                    }

                    return true;
                }
            }
            false
        });

        if released {
            partition.record_release();
            self.record_release();
        }

        Ok(released)
    }

    /// Release multiple locks held by a transaction.
    ///
    /// Returns the number of locks released.
    pub fn release_many(
        &self,
        txn_id: TransactionId,
        resources: &[LockResource],
    ) -> usize {
        let mut released = 0;

        for resource in resources {
            if self.release(txn_id, resource).unwrap_or(false) {
                released += 1;
            }
        }

        released
    }

    /// Release all locks held by a transaction across all partitions.
    ///
    /// Returns the number of locks released.
    pub fn release_all_for_transaction(&self, txn_id: TransactionId) -> usize {
        let mut released = 0;

        for partition in self.partitions.iter() {
            let partition_released = partition.with_locks_mut(|locks| {
                let mut count = 0;
                let mut to_remove = Vec::new();

                for (resource, entry) in locks.iter_mut() {
                    if entry.remove_holder(txn_id) {
                        count += 1;
                        entry.grant_waiting();

                        if !entry.is_held() && !entry.has_waiters() {
                            to_remove.push(resource.clone());
                        }
                    }
                }

                for resource in to_remove {
                    locks.remove(&resource);
                }

                count
            });

            if partition_released > 0 {
                for _ in 0..partition_released {
                    partition.record_release();
                }
                released += partition_released;
            }
        }

        self.global_stats
            .total_releases
            .fetch_add(released as u64, Ordering::Relaxed);
        released
    }

    /// Acquire a lock and return an RAII guard.
    ///
    /// The lock is automatically released when the guard is dropped.
    pub fn acquire_guard(
        self: &Arc<Self>,
        txn_id: TransactionId,
        resource: LockResource,
        mode: LockMode,
        timeout: Duration,
    ) -> crate::TxnResult<Option<LockGuard>> {
        let result = self.acquire(txn_id, resource.clone(), mode, timeout)?;

        if result.is_success() {
            Ok(Some(LockGuard::new(
                Arc::clone(self),
                txn_id,
                resource,
                mode,
            )))
        } else {
            Ok(None)
        }
    }
}

// ============================================================================
// RAII Lock Guard
// ============================================================================

/// RAII guard for automatic lock release.
///
/// When the guard is dropped, the lock is automatically released.
pub struct LockGuard {
    manager: Arc<LockManager>,
    txn_id: TransactionId,
    resource: LockResource,
    mode: LockMode,
    released: bool,
}

impl LockGuard {
    /// Create a new lock guard.
    ///
    /// The lock should already be held by the transaction.
    pub fn new(
        manager: Arc<LockManager>,
        txn_id: TransactionId,
        resource: LockResource,
        mode: LockMode,
    ) -> Self {
        Self {
            manager,
            txn_id,
            resource,
            mode,
            released: false,
        }
    }

    /// Get the locked resource.
    pub fn resource(&self) -> &LockResource {
        &self.resource
    }

    /// Get the lock mode.
    pub fn mode(&self) -> LockMode {
        self.mode
    }

    /// Get the transaction ID.
    pub fn txn_id(&self) -> TransactionId {
        self.txn_id
    }

    /// Check if the lock has been released.
    pub fn is_released(&self) -> bool {
        self.released
    }

    /// Manually release the lock.
    ///
    /// Returns true if the lock was released, false if already released.
    pub fn release(mut self) -> bool {
        self.do_release()
    }

    fn do_release(&mut self) -> bool {
        if self.released {
            return false;
        }

        self.released = true;
        self.manager
            .release(self.txn_id, &self.resource)
            .unwrap_or(false)
    }

    /// Upgrade the lock to a stronger mode.
    ///
    /// Returns the result of the upgrade attempt.
    pub fn upgrade(
        &mut self,
        new_mode: LockMode,
        timeout: Duration,
    ) -> crate::TxnResult<LockResult> {
        if !self.mode.can_upgrade_to(new_mode) {
            return Ok(LockResult::AlreadyHeld);
        }

        let result = self.manager.acquire(
            self.txn_id,
            self.resource.clone(),
            new_mode,
            timeout,
        )?;

        if result.is_success() {
            self.mode = new_mode;
        }

        Ok(result)
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        self.do_release();
    }
}

impl std::fmt::Debug for LockGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LockGuard")
            .field("txn_id", &self.txn_id)
            .field("resource", &self.resource)
            .field("mode", &self.mode)
            .field("released", &self.released)
            .finish()
    }
}

// ============================================================================
// Transaction Lock Tracker
// ============================================================================

/// Tracks all locks held by a transaction.
///
/// This is useful for bulk release on commit/abort and for
/// tracking transaction resource usage.
#[derive(Debug)]
pub struct TransactionLockTracker {
    /// Locks held by this transaction.
    locks: RwLock<SmallVec<[(LockResource, LockMode); 16]>>,
    /// Number of locks held.
    lock_count: AtomicUsize,
}

impl TransactionLockTracker {
    /// Create a new lock tracker.
    pub fn new() -> Self {
        Self {
            locks: RwLock::new(SmallVec::new()),
            lock_count: AtomicUsize::new(0),
        }
    }

    /// Add a lock to the tracker.
    ///
    /// If the resource is already tracked, upgrades the mode if stronger.
    pub fn add(&self, resource: LockResource, mode: LockMode) {
        let mut locks = self.locks.write();

        if let Some(entry) = locks.iter_mut().find(|(r, _)| *r == resource) {
            // Upgrade if new mode is stronger
            if mode.strength() > entry.1.strength() {
                entry.1 = mode;
            }
        } else {
            locks.push((resource, mode));
            self.lock_count.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Remove a lock from the tracker.
    ///
    /// Returns true if the lock was found and removed.
    pub fn remove(&self, resource: &LockResource) -> bool {
        let mut locks = self.locks.write();
        if let Some(pos) = locks.iter().position(|(r, _)| r == resource) {
            locks.remove(pos);
            self.lock_count.fetch_sub(1, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    /// Get the number of locks tracked.
    pub fn count(&self) -> usize {
        self.lock_count.load(Ordering::Relaxed)
    }

    /// Check if any locks are tracked.
    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    /// Get all tracked locks.
    pub fn get_all(&self) -> Vec<(LockResource, LockMode)> {
        self.locks.read().to_vec()
    }

    /// Get just the resources.
    pub fn resources(&self) -> Vec<LockResource> {
        self.locks.read().iter().map(|(r, _)| r.clone()).collect()
    }

    /// Clear all tracked locks and return them.
    pub fn clear(&self) -> Vec<(LockResource, LockMode)> {
        let mut locks = self.locks.write();
        self.lock_count.store(0, Ordering::Relaxed);
        std::mem::take(&mut *locks).to_vec()
    }

    /// Check if any exclusive locks are held.
    pub fn has_exclusive_locks(&self) -> bool {
        self.locks
            .read()
            .iter()
            .any(|(_, mode)| *mode == LockMode::Exclusive)
    }

    /// Get the mode for a specific resource.
    pub fn get_mode(&self, resource: &LockResource) -> Option<LockMode> {
        self.locks
            .read()
            .iter()
            .find(|(r, _)| r == resource)
            .map(|(_, mode)| *mode)
    }
}

impl Default for TransactionLockTracker {
    fn default() -> Self {
        Self::new()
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

    // ========================================================================
    // Lock Acquisition Tests
    // ========================================================================

    #[test]
    fn test_lock_result_is_success() {
        assert!(LockResult::Granted.is_success());
        assert!(LockResult::Upgraded.is_success());
        assert!(LockResult::AlreadyHeld.is_success());
        assert!(!LockResult::Timeout.is_success());
        assert!(!LockResult::Deadlock.is_success());
    }

    #[test]
    fn test_lock_result_is_timeout() {
        assert!(!LockResult::Granted.is_timeout());
        assert!(LockResult::Timeout.is_timeout());
    }

    #[test]
    fn test_lock_result_is_deadlock() {
        assert!(!LockResult::Granted.is_deadlock());
        assert!(LockResult::Deadlock.is_deadlock());
    }

    #[test]
    fn test_wait_queue_new() {
        let queue = WaitQueue::new();
        // Just verify it can be created
        assert!(std::mem::size_of_val(&queue) > 0);
    }

    #[test]
    fn test_wait_queue_timeout() {
        let queue = WaitQueue::new();
        // Wait with very short timeout should return timed_out = true
        let timed_out = queue.wait(Duration::from_millis(1));
        assert!(timed_out);
    }

    #[test]
    fn test_manager_acquire_exclusive() {
        let manager = LockManager::new();
        let txn = TransactionId::from_parts(1, 100);
        let resource = LockResource::entity(Uuid::new_v4());

        let result = manager
            .acquire(txn, resource.clone(), LockMode::Exclusive, Duration::from_secs(1))
            .unwrap();

        assert_eq!(result, LockResult::Granted);

        // Verify the lock is held
        let partition = manager.partition(&resource);
        let entry = partition.get_entry(&resource).unwrap();
        assert!(entry.is_held_by(txn));
        assert_eq!(entry.mode_held_by(txn), Some(LockMode::Exclusive));
    }

    #[test]
    fn test_manager_acquire_shared() {
        let manager = LockManager::new();
        let txn = TransactionId::from_parts(1, 100);
        let resource = LockResource::entity(Uuid::new_v4());

        let result = manager
            .acquire_shared(txn, resource.clone(), Duration::from_secs(1))
            .unwrap();

        assert_eq!(result, LockResult::Granted);
    }

    #[test]
    fn test_manager_try_acquire_success() {
        let manager = LockManager::new();
        let txn = TransactionId::from_parts(1, 100);
        let resource = LockResource::entity(Uuid::new_v4());

        let result = manager.try_acquire(txn, resource, LockMode::Exclusive).unwrap();
        assert_eq!(result, LockResult::Granted);
    }

    #[test]
    fn test_manager_try_acquire_timeout() {
        let manager = LockManager::new();
        let txn1 = TransactionId::from_parts(1, 100);
        let txn2 = TransactionId::from_parts(1, 101);
        let resource = LockResource::entity(Uuid::new_v4());

        // First transaction acquires exclusive lock
        manager
            .acquire(txn1, resource.clone(), LockMode::Exclusive, Duration::from_secs(1))
            .unwrap();

        // Second transaction should timeout immediately
        let result = manager.try_acquire(txn2, resource, LockMode::Shared).unwrap();
        assert_eq!(result, LockResult::Timeout);
    }

    #[test]
    fn test_manager_acquire_already_held() {
        let manager = LockManager::new();
        let txn = TransactionId::from_parts(1, 100);
        let resource = LockResource::entity(Uuid::new_v4());

        // Acquire shared lock
        let result1 = manager
            .acquire(txn, resource.clone(), LockMode::Shared, Duration::from_secs(1))
            .unwrap();
        assert_eq!(result1, LockResult::Granted);

        // Try to acquire same lock again
        let result2 = manager
            .acquire(txn, resource, LockMode::Shared, Duration::from_secs(1))
            .unwrap();
        assert_eq!(result2, LockResult::AlreadyHeld);
    }

    #[test]
    fn test_manager_acquire_upgrade() {
        let manager = LockManager::new();
        let txn = TransactionId::from_parts(1, 100);
        let resource = LockResource::entity(Uuid::new_v4());

        // Acquire shared lock
        let result1 = manager
            .acquire(txn, resource.clone(), LockMode::Shared, Duration::from_secs(1))
            .unwrap();
        assert_eq!(result1, LockResult::Granted);

        // Upgrade to exclusive
        let result2 = manager
            .acquire(txn, resource.clone(), LockMode::Exclusive, Duration::from_secs(1))
            .unwrap();
        assert_eq!(result2, LockResult::Upgraded);

        // Verify mode was upgraded
        let partition = manager.partition(&resource);
        let entry = partition.get_entry(&resource).unwrap();
        assert_eq!(entry.mode_held_by(txn), Some(LockMode::Exclusive));
    }

    #[test]
    fn test_manager_shared_locks_compatible() {
        let manager = LockManager::new();
        let txn1 = TransactionId::from_parts(1, 100);
        let txn2 = TransactionId::from_parts(1, 101);
        let resource = LockResource::entity(Uuid::new_v4());

        let result1 = manager
            .acquire_shared(txn1, resource.clone(), Duration::from_secs(1))
            .unwrap();
        assert!(result1.is_success());

        let result2 = manager
            .acquire_shared(txn2, resource, Duration::from_secs(1))
            .unwrap();
        assert!(result2.is_success());
    }

    #[test]
    fn test_manager_release() {
        let manager = LockManager::new();
        let txn = TransactionId::from_parts(1, 100);
        let resource = LockResource::entity(Uuid::new_v4());

        manager
            .acquire(txn, resource.clone(), LockMode::Exclusive, Duration::from_secs(1))
            .unwrap();

        let released = manager.release(txn, &resource).unwrap();
        assert!(released);

        // Verify the lock is released
        let partition = manager.partition(&resource);
        assert!(partition.get_entry(&resource).is_none());
    }

    #[test]
    fn test_manager_release_nonexistent() {
        let manager = LockManager::new();
        let txn = TransactionId::from_parts(1, 100);
        let resource = LockResource::entity(Uuid::new_v4());

        let released = manager.release(txn, &resource).unwrap();
        assert!(!released);
    }

    #[test]
    fn test_manager_release_many() {
        let manager = LockManager::new();
        let txn = TransactionId::from_parts(1, 100);
        let resources: Vec<_> = (0..5).map(|_| LockResource::entity(Uuid::new_v4())).collect();

        for resource in &resources {
            manager
                .acquire(txn, resource.clone(), LockMode::Shared, Duration::from_secs(1))
                .unwrap();
        }

        let released = manager.release_many(txn, &resources);
        assert_eq!(released, 5);
    }

    #[test]
    fn test_manager_release_all_for_transaction() {
        let manager = LockManager::new();
        let txn1 = TransactionId::from_parts(1, 100);
        let txn2 = TransactionId::from_parts(1, 101);

        let resources: Vec<_> = (0..10).map(|_| LockResource::entity(Uuid::new_v4())).collect();

        // txn1 acquires 10 locks
        for resource in &resources {
            manager
                .acquire(txn1, resource.clone(), LockMode::Shared, Duration::from_secs(1))
                .unwrap();
        }

        // txn2 acquires 3 locks on different resources
        for resource in resources.iter().skip(10).take(3) {
            manager
                .acquire(txn2, resource.clone(), LockMode::Shared, Duration::from_secs(1))
                .unwrap();
        }

        // Release all locks for txn1
        let released = manager.release_all_for_transaction(txn1);
        assert_eq!(released, 10);

        // Verify locks are released
        for resource in &resources {
            let partition = manager.partition(resource);
            let entry = partition.get_entry(resource);
            // Should be None since entry is empty after release
            assert!(entry.is_none() || !entry.unwrap().is_held_by(txn1));
        }
    }

    // ========================================================================
    // Lock Guard Tests
    // ========================================================================

    #[test]
    fn test_lock_guard_new() {
        let manager = Arc::new(LockManager::new());
        let txn = TransactionId::from_parts(1, 100);
        let resource = LockResource::entity(Uuid::new_v4());

        // Manually acquire lock first
        manager
            .acquire(txn, resource.clone(), LockMode::Exclusive, Duration::from_secs(1))
            .unwrap();

        let guard = LockGuard::new(Arc::clone(&manager), txn, resource.clone(), LockMode::Exclusive);

        assert_eq!(guard.txn_id(), txn);
        assert_eq!(*guard.resource(), resource);
        assert_eq!(guard.mode(), LockMode::Exclusive);
        assert!(!guard.is_released());
    }

    #[test]
    fn test_lock_guard_auto_release_on_drop() {
        let manager = Arc::new(LockManager::new());
        let txn1 = TransactionId::from_parts(1, 100);
        let txn2 = TransactionId::from_parts(1, 101);
        let resource = LockResource::entity(Uuid::new_v4());

        // Acquire lock with guard
        {
            let _guard = manager
                .acquire_guard(txn1, resource.clone(), LockMode::Exclusive, Duration::from_secs(1))
                .unwrap()
                .unwrap();

            // Lock should be held
            let partition = manager.partition(&resource);
            let entry = partition.get_entry(&resource).unwrap();
            assert!(entry.is_held_by(txn1));
        }
        // Guard dropped, lock should be released

        // Another transaction should be able to acquire the lock now
        let result = manager.try_acquire(txn2, resource, LockMode::Exclusive).unwrap();
        assert_eq!(result, LockResult::Granted);
    }

    #[test]
    fn test_lock_guard_manual_release() {
        let manager = Arc::new(LockManager::new());
        let txn = TransactionId::from_parts(1, 100);
        let resource = LockResource::entity(Uuid::new_v4());

        let guard = manager
            .acquire_guard(txn, resource.clone(), LockMode::Shared, Duration::from_secs(1))
            .unwrap()
            .unwrap();

        let released = guard.release();
        assert!(released);

        // Verify lock is released
        let partition = manager.partition(&resource);
        assert!(partition.get_entry(&resource).is_none());
    }

    #[test]
    fn test_lock_guard_upgrade() {
        let manager = Arc::new(LockManager::new());
        let txn = TransactionId::from_parts(1, 100);
        let resource = LockResource::entity(Uuid::new_v4());

        let mut guard = manager
            .acquire_guard(txn, resource.clone(), LockMode::Shared, Duration::from_secs(1))
            .unwrap()
            .unwrap();

        assert_eq!(guard.mode(), LockMode::Shared);

        let result = guard.upgrade(LockMode::Exclusive, Duration::from_secs(1)).unwrap();
        assert_eq!(result, LockResult::Upgraded);
        assert_eq!(guard.mode(), LockMode::Exclusive);
    }

    #[test]
    fn test_lock_guard_upgrade_already_held() {
        let manager = Arc::new(LockManager::new());
        let txn = TransactionId::from_parts(1, 100);
        let resource = LockResource::entity(Uuid::new_v4());

        let mut guard = manager
            .acquire_guard(txn, resource.clone(), LockMode::Exclusive, Duration::from_secs(1))
            .unwrap()
            .unwrap();

        // Can't upgrade to a weaker mode
        let result = guard.upgrade(LockMode::Shared, Duration::from_secs(1)).unwrap();
        assert_eq!(result, LockResult::AlreadyHeld);
        assert_eq!(guard.mode(), LockMode::Exclusive);
    }

    #[test]
    fn test_acquire_guard_not_available() {
        let manager = Arc::new(LockManager::new());
        let txn1 = TransactionId::from_parts(1, 100);
        let txn2 = TransactionId::from_parts(1, 101);
        let resource = LockResource::entity(Uuid::new_v4());

        // txn1 holds exclusive lock
        manager
            .acquire(txn1, resource.clone(), LockMode::Exclusive, Duration::from_secs(1))
            .unwrap();

        // txn2 tries to acquire, should return None
        let guard = manager
            .acquire_guard(txn2, resource, LockMode::Shared, Duration::ZERO)
            .unwrap();
        assert!(guard.is_none());
    }

    // ========================================================================
    // Transaction Lock Tracker Tests
    // ========================================================================

    #[test]
    fn test_lock_tracker_new() {
        let tracker = TransactionLockTracker::new();
        assert_eq!(tracker.count(), 0);
        assert!(tracker.is_empty());
    }

    #[test]
    fn test_lock_tracker_add() {
        let tracker = TransactionLockTracker::new();
        let resource = LockResource::entity(Uuid::new_v4());

        tracker.add(resource.clone(), LockMode::Shared);
        assert_eq!(tracker.count(), 1);
        assert!(!tracker.is_empty());

        let locks = tracker.get_all();
        assert_eq!(locks.len(), 1);
        assert_eq!(locks[0], (resource, LockMode::Shared));
    }

    #[test]
    fn test_lock_tracker_add_upgrade() {
        let tracker = TransactionLockTracker::new();
        let resource = LockResource::entity(Uuid::new_v4());

        tracker.add(resource.clone(), LockMode::Shared);
        tracker.add(resource.clone(), LockMode::Exclusive);

        // Should still be 1 lock, but upgraded
        assert_eq!(tracker.count(), 1);

        let mode = tracker.get_mode(&resource);
        assert_eq!(mode, Some(LockMode::Exclusive));
    }

    #[test]
    fn test_lock_tracker_add_no_downgrade() {
        let tracker = TransactionLockTracker::new();
        let resource = LockResource::entity(Uuid::new_v4());

        tracker.add(resource.clone(), LockMode::Exclusive);
        tracker.add(resource.clone(), LockMode::Shared);

        // Mode should remain Exclusive
        let mode = tracker.get_mode(&resource);
        assert_eq!(mode, Some(LockMode::Exclusive));
    }

    #[test]
    fn test_lock_tracker_remove() {
        let tracker = TransactionLockTracker::new();
        let resource = LockResource::entity(Uuid::new_v4());

        tracker.add(resource.clone(), LockMode::Shared);
        assert_eq!(tracker.count(), 1);

        let removed = tracker.remove(&resource);
        assert!(removed);
        assert_eq!(tracker.count(), 0);
    }

    #[test]
    fn test_lock_tracker_remove_nonexistent() {
        let tracker = TransactionLockTracker::new();
        let resource = LockResource::entity(Uuid::new_v4());

        let removed = tracker.remove(&resource);
        assert!(!removed);
    }

    #[test]
    fn test_lock_tracker_clear() {
        let tracker = TransactionLockTracker::new();
        let resources: Vec<_> = (0..5).map(|_| LockResource::entity(Uuid::new_v4())).collect();

        for resource in &resources {
            tracker.add(resource.clone(), LockMode::Shared);
        }
        assert_eq!(tracker.count(), 5);

        let cleared = tracker.clear();
        assert_eq!(cleared.len(), 5);
        assert_eq!(tracker.count(), 0);
    }

    #[test]
    fn test_lock_tracker_has_exclusive_locks() {
        let tracker = TransactionLockTracker::new();
        let r1 = LockResource::entity(Uuid::new_v4());
        let r2 = LockResource::entity(Uuid::new_v4());

        tracker.add(r1, LockMode::Shared);
        assert!(!tracker.has_exclusive_locks());

        tracker.add(r2, LockMode::Exclusive);
        assert!(tracker.has_exclusive_locks());
    }

    #[test]
    fn test_lock_tracker_resources() {
        let tracker = TransactionLockTracker::new();
        let r1 = LockResource::entity(Uuid::new_v4());
        let r2 = LockResource::entity(Uuid::new_v4());

        tracker.add(r1.clone(), LockMode::Shared);
        tracker.add(r2.clone(), LockMode::Exclusive);

        let resources = tracker.resources();
        assert_eq!(resources.len(), 2);
        assert!(resources.contains(&r1));
        assert!(resources.contains(&r2));
    }

    #[test]
    fn test_lock_tracker_get_mode() {
        let tracker = TransactionLockTracker::new();
        let r1 = LockResource::entity(Uuid::new_v4());
        let r2 = LockResource::entity(Uuid::new_v4());

        tracker.add(r1.clone(), LockMode::Shared);

        assert_eq!(tracker.get_mode(&r1), Some(LockMode::Shared));
        assert_eq!(tracker.get_mode(&r2), None);
    }

    // ========================================================================
    // Concurrent Acquisition Tests
    // ========================================================================

    #[test]
    fn test_concurrent_shared_acquisition() {
        use std::thread;

        let manager = Arc::new(LockManager::new());
        let resource = LockResource::entity(Uuid::new_v4());

        let handles: Vec<_> = (0..10)
            .map(|i| {
                let manager = Arc::clone(&manager);
                let resource = resource.clone();
                thread::spawn(move || {
                    let txn = TransactionId::from_parts(1, 100 + i);
                    manager
                        .acquire_shared(txn, resource, Duration::from_secs(5))
                        .unwrap()
                })
            })
            .collect();

        for handle in handles {
            let result = handle.join().unwrap();
            assert!(result.is_success());
        }

        // All 10 shared locks should be held
        let partition = manager.partition(&resource);
        let entry = partition.get_entry(&resource).unwrap();
        assert_eq!(entry.holders.len(), 10);
    }
}
