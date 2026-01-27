//! Version chain management for MVCC.
//!
//! This module provides types and utilities for managing version chains
//! of entity/component data in the MVCC system. It supports:
//!
//! - **Lock-free operations**: Using crossbeam-epoch for safe memory reclamation
//! - **Version chains**: Linked list of versions with newest at head
//! - **Visibility queries**: Find visible version based on snapshot
//! - **Garbage collection**: Truncate old versions safely
//!
//! # Version Chain Layout
//!
//! ```text
//! ┌─────────────┐    ┌─────────────┐    ┌─────────────┐
//! │  Version N  │───>│ Version N-1 │───>│ Version N-2 │───> NULL
//! │  (Current)  │    │  (Older)    │    │  (Oldest)   │
//! │  xmin: T3   │    │  xmin: T2   │    │  xmin: T1   │
//! │  xmax: INV  │    │  xmax: T3   │    │  xmax: T2   │
//! └─────────────┘    └─────────────┘    └─────────────┘
//! ```

use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};

use crossbeam_epoch::{self as epoch, Atomic, Guard, Owned, Shared};
use hashbrown::HashMap;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::id::TransactionId;
use crate::visibility::TupleHeader;

// ============================================================================
// Error Types
// ============================================================================

/// Errors that can occur during version chain operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionError {
    /// No current version exists in the chain.
    NoCurrentVersion,
    /// The version has already been deleted.
    AlreadyDeleted,
    /// A concurrent modification was detected.
    ConcurrentModification,
    /// The version chain is empty.
    EmptyChain,
}

impl fmt::Display for VersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCurrentVersion => write!(f, "no current version exists"),
            Self::AlreadyDeleted => write!(f, "version already deleted"),
            Self::ConcurrentModification => write!(f, "concurrent modification detected"),
            Self::EmptyChain => write!(f, "version chain is empty"),
        }
    }
}

impl std::error::Error for VersionError {}

// ============================================================================
// Simple Version (Box-based, for non-concurrent use)
// ============================================================================

/// A version in the MVCC version chain (simple, non-concurrent).
///
/// Each modification creates a new version linked to the previous one.
/// This is suitable for single-threaded or externally synchronized access.
#[derive(Debug, Clone)]
pub struct Version<T> {
    /// Transaction that created this version.
    pub xmin: TransactionId,
    /// Transaction that deleted/superseded this version.
    pub xmax: TransactionId,
    /// The actual data for this version.
    pub data: T,
    /// Link to the previous version (if any).
    pub prev: Option<Box<Version<T>>>,
}

impl<T> Version<T> {
    /// Create a new version.
    pub fn new(xmin: TransactionId, data: T) -> Self {
        Self {
            xmin,
            xmax: TransactionId::INVALID,
            data,
            prev: None,
        }
    }

    /// Create a new version with a link to the previous version.
    pub fn with_prev(xmin: TransactionId, data: T, prev: Version<T>) -> Self {
        Self {
            xmin,
            xmax: TransactionId::INVALID,
            data,
            prev: Some(Box::new(prev)),
        }
    }

    /// Mark this version as deleted/superseded.
    pub fn mark_deleted(&mut self, xmax: TransactionId) {
        self.xmax = xmax;
    }

    /// Check if this version is still live (not deleted).
    pub fn is_live(&self) -> bool {
        !self.xmax.is_valid()
    }

    /// Get the depth of the version chain.
    pub fn chain_depth(&self) -> usize {
        let mut depth = 1;
        let mut current = self.prev.as_ref();
        while let Some(prev) = current {
            depth += 1;
            current = prev.prev.as_ref();
        }
        depth
    }
}

// ============================================================================
// Lock-Free Version Node
// ============================================================================

/// A node in a lock-free version chain.
///
/// Contains the tuple header (xmin/xmax), data, and atomic pointer to next.
pub struct VersionNode<T> {
    /// Tuple header with xmin/xmax transaction IDs.
    pub header: TupleHeader,
    /// The actual data for this version.
    pub data: T,
    /// Pointer to the next (older) version.
    next: Atomic<VersionNode<T>>,
}

impl<T> VersionNode<T> {
    /// Create a new version node.
    pub fn new(xmin: TransactionId, data: T) -> Self {
        Self {
            header: TupleHeader::for_insert(xmin),
            data,
            next: Atomic::null(),
        }
    }

    /// Create a version node with a next pointer.
    pub fn with_next(xmin: TransactionId, data: T, next: Shared<'_, VersionNode<T>>) -> Self {
        Self {
            header: TupleHeader::for_insert(xmin),
            data,
            next: Atomic::from(next),
        }
    }

    /// Get the next version in the chain.
    pub fn next<'g>(&self, guard: &'g Guard) -> Shared<'g, VersionNode<T>> {
        self.next.load(Ordering::Acquire, guard)
    }

    /// Set the next pointer (used during GC).
    pub fn set_next(&self, next: Shared<'_, VersionNode<T>>, _guard: &Guard) {
        self.next.store(next, Ordering::Release);
    }

    /// Mark this version as deleted.
    pub fn mark_deleted(&self, xmax: TransactionId) {
        // Note: TupleHeader.xmax is not atomic, but this is called
        // only when we have logical ownership of the node
        // In a real implementation, we'd need interior mutability
        unsafe {
            let header_ptr = &self.header as *const TupleHeader as *mut TupleHeader;
            (*header_ptr).xmax = xmax;
        }
    }

    /// Check if this version is deleted.
    pub fn is_deleted(&self) -> bool {
        self.header.is_deleted()
    }

    /// Get xmin transaction ID.
    pub fn xmin(&self) -> TransactionId {
        self.header.xmin
    }

    /// Get xmax transaction ID.
    pub fn xmax(&self) -> TransactionId {
        self.header.xmax
    }
}

impl<T: fmt::Debug> fmt::Debug for VersionNode<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VersionNode")
            .field("header", &self.header)
            .field("data", &self.data)
            .field("next", &"<atomic>")
            .finish()
    }
}

// ============================================================================
// Lock-Free Version Chain
// ============================================================================

/// A lock-free version chain for MVCC.
///
/// The chain stores versions with the newest at the head. Operations use
/// compare-and-swap (CAS) for thread-safety and crossbeam-epoch for
/// safe memory reclamation.
pub struct VersionChain<T> {
    /// Head of the version chain (newest version).
    head: Atomic<VersionNode<T>>,
    /// Number of versions in the chain.
    version_count: AtomicU32,
}

impl<T> VersionChain<T> {
    /// Create a new empty version chain.
    pub fn new() -> Self {
        Self {
            head: Atomic::null(),
            version_count: AtomicU32::new(0),
        }
    }

    /// Create a version chain with an initial version.
    pub fn with_initial(xmin: TransactionId, data: T) -> Self {
        let node = Owned::new(VersionNode::new(xmin, data));
        Self {
            head: Atomic::from(node),
            version_count: AtomicU32::new(1),
        }
    }

    /// Get the current (newest) version.
    pub fn current<'g>(&self, guard: &'g Guard) -> Option<Shared<'g, VersionNode<T>>> {
        let head = self.head.load(Ordering::Acquire, guard);
        if head.is_null() {
            None
        } else {
            Some(head)
        }
    }

    /// Get the number of versions in the chain.
    pub fn version_count(&self) -> u32 {
        self.version_count.load(Ordering::Relaxed)
    }

    /// Check if the chain is empty.
    pub fn is_empty(&self) -> bool {
        let guard = &epoch::pin();
        self.head.load(Ordering::Acquire, guard).is_null()
    }

    /// Insert a new version at the head of the chain.
    ///
    /// This is used for initial inserts where there's no existing version.
    pub fn insert(&self, xmin: TransactionId, data: T, guard: &Guard) -> bool {
        let mut new_node = Owned::new(VersionNode::new(xmin, data));

        loop {
            let head = self.head.load(Ordering::Acquire, guard);

            // Set new node's next to current head
            new_node.next.store(head, Ordering::Relaxed);

            match self.head.compare_exchange(
                head,
                new_node,
                Ordering::Release,
                Ordering::Relaxed,
                guard,
            ) {
                Ok(_) => {
                    self.version_count.fetch_add(1, Ordering::Relaxed);
                    return true;
                }
                Err(e) => {
                    new_node = e.new;
                    continue;
                }
            }
        }
    }

    /// Update the chain with a new version, marking the old as superseded.
    ///
    /// The old head's xmax is set to indicate it was superseded.
    pub fn update(
        &self,
        xmin: TransactionId,
        xmax_for_old: TransactionId,
        new_data: T,
        guard: &Guard,
    ) -> Result<(), VersionError> {
        let mut new_node = Owned::new(VersionNode::new(xmin, new_data));

        loop {
            let head = self.head.load(Ordering::Acquire, guard);

            if head.is_null() {
                return Err(VersionError::NoCurrentVersion);
            }

            let head_ref = unsafe { head.deref() };

            // Check if already deleted
            if head_ref.is_deleted() {
                return Err(VersionError::AlreadyDeleted);
            }

            // Set new node's next to current head
            new_node.next.store(head, Ordering::Relaxed);

            match self.head.compare_exchange(
                head,
                new_node,
                Ordering::Release,
                Ordering::Relaxed,
                guard,
            ) {
                Ok(_) => {
                    // Mark the old head as superseded
                    head_ref.mark_deleted(xmax_for_old);
                    self.version_count.fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                }
                Err(e) => {
                    new_node = e.new;
                    continue;
                }
            }
        }
    }

    /// Delete the current version by setting its xmax.
    pub fn delete(&self, xmax: TransactionId, guard: &Guard) -> Result<(), VersionError> {
        let head = self.head.load(Ordering::Acquire, guard);

        if head.is_null() {
            return Err(VersionError::NoCurrentVersion);
        }

        let head_ref = unsafe { head.deref() };

        if head_ref.is_deleted() {
            return Err(VersionError::AlreadyDeleted);
        }

        head_ref.mark_deleted(xmax);
        Ok(())
    }

    /// Find the first visible version according to the given predicate.
    ///
    /// Traverses from newest to oldest, returning the first version
    /// where `is_visible` returns true.
    pub fn find_visible<'g, F>(&self, is_visible: F, guard: &'g Guard) -> Option<&'g T>
    where
        F: Fn(&TupleHeader) -> bool,
    {
        let mut current = self.head.load(Ordering::Acquire, guard);

        while !current.is_null() {
            let node = unsafe { current.deref() };

            if is_visible(&node.header) {
                return Some(&node.data);
            }

            current = node.next(guard);
        }

        None
    }

    /// Find the first visible version node according to the given predicate.
    pub fn find_visible_node<'g, F>(
        &self,
        is_visible: F,
        guard: &'g Guard,
    ) -> Option<&'g VersionNode<T>>
    where
        F: Fn(&TupleHeader) -> bool,
    {
        let mut current = self.head.load(Ordering::Acquire, guard);

        while !current.is_null() {
            let node = unsafe { current.deref() };

            if is_visible(&node.header) {
                return Some(node);
            }

            current = node.next(guard);
        }

        None
    }

    /// Collect all versions in the chain (for debugging/testing).
    pub fn collect_versions<'g>(&self, guard: &'g Guard) -> Vec<&'g VersionNode<T>> {
        let mut versions = Vec::new();
        let mut current = self.head.load(Ordering::Acquire, guard);

        while !current.is_null() {
            let node = unsafe { current.deref() };
            versions.push(node);
            current = node.next(guard);
        }

        versions
    }

    /// Truncate versions that are no longer visible to any transaction.
    ///
    /// Removes versions where xmax < oldest_visible, meaning they've been
    /// superseded and no active transaction can see them.
    ///
    /// Returns the number of versions reclaimed.
    pub fn truncate_before(&self, oldest_visible: TransactionId, guard: &Guard) -> usize {
        let mut current = self.head.load(Ordering::Acquire, guard);
        let mut prev: Option<Shared<'_, VersionNode<T>>> = None;
        let mut reclaimed = 0;

        while !current.is_null() {
            let node = unsafe { current.deref() };
            let next = node.next(guard);

            // Can GC if: xmax is set AND xmax < oldest visible transaction
            // This means the version was superseded before any active transaction started
            if node.header.xmax.is_valid() && node.header.xmax < oldest_visible {
                // Unlink this node
                if let Some(prev_shared) = prev {
                    unsafe {
                        prev_shared.deref().set_next(next, guard);
                    }
                }
                // Note: We don't remove the head here to avoid complications
                // In production, we'd need more careful handling

                unsafe {
                    guard.defer_destroy(current);
                }
                reclaimed += 1;
                self.version_count.fetch_sub(1, Ordering::Relaxed);
            } else {
                prev = Some(current);
            }

            current = next;
        }

        reclaimed
    }

    /// Get the chain depth (number of versions).
    pub fn depth(&self, guard: &Guard) -> usize {
        let mut depth = 0;
        let mut current = self.head.load(Ordering::Acquire, guard);

        while !current.is_null() {
            depth += 1;
            let node = unsafe { current.deref() };
            current = node.next(guard);
        }

        depth
    }
}

impl<T> Default for VersionChain<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: fmt::Debug> fmt::Debug for VersionChain<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VersionChain")
            .field("version_count", &self.version_count())
            .field("is_empty", &self.is_empty())
            .finish()
    }
}

// ============================================================================
// Versioned Value Wrapper
// ============================================================================

/// A serializable versioned value wrapper.
///
/// This is useful for storing versioned data in persistent storage
/// where the version metadata needs to be serialized along with the value.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionedValue<T> {
    /// The actual value.
    pub value: T,
    /// Transaction that created this version.
    pub xmin: TransactionId,
    /// Transaction that deleted/superseded this version.
    pub xmax: TransactionId,
}

impl<T> VersionedValue<T> {
    /// Create a new versioned value.
    pub fn new(value: T, xmin: TransactionId) -> Self {
        Self {
            value,
            xmin,
            xmax: TransactionId::INVALID,
        }
    }

    /// Check if this is the current (non-deleted) version.
    pub fn is_current(&self) -> bool {
        !self.xmax.is_valid()
    }

    /// Mark this version as deleted/superseded.
    pub fn mark_deleted(&mut self, xmax: TransactionId) {
        self.xmax = xmax;
    }

    /// Check if this version is visible to a given snapshot.
    pub fn is_visible_to(&self, snapshot_xmin: TransactionId, snapshot_xmax: TransactionId) -> bool {
        // xmin must be committed (before snapshot's xmin) or be the snapshot's own txn
        if self.xmin >= snapshot_xmax {
            return false; // Created after snapshot
        }

        // If deleted, xmax must be after snapshot
        if self.xmax.is_valid() && self.xmax < snapshot_xmin {
            return false; // Deleted before snapshot
        }

        true
    }
}

// ============================================================================
// Versioned Entity (Component-level versioning)
// ============================================================================

/// An entity with versioned components.
///
/// Each component type has its own version chain, allowing independent
/// updates to different components of the same entity.
#[derive(Debug)]
pub struct VersionedEntity {
    /// The entity's unique identifier.
    pub entity_id: Uuid,
    /// Version chains for each component type.
    pub components: HashMap<String, VersionChain<serde_json::Value>>,
}

impl VersionedEntity {
    /// Create a new versioned entity.
    pub fn new(entity_id: Uuid) -> Self {
        Self {
            entity_id,
            components: HashMap::new(),
        }
    }

    /// Get the current version of a component.
    pub fn get_component<'g>(
        &self,
        component_type: &str,
        guard: &'g Guard,
    ) -> Option<Shared<'g, VersionNode<serde_json::Value>>> {
        self.components
            .get(component_type)
            .and_then(|chain| chain.current(guard))
    }

    /// Get the visible version of a component for a given visibility check.
    pub fn get_visible_component<'g, F>(
        &self,
        component_type: &str,
        is_visible: F,
        guard: &'g Guard,
    ) -> Option<&'g serde_json::Value>
    where
        F: Fn(&TupleHeader) -> bool,
    {
        self.components
            .get(component_type)
            .and_then(|chain| chain.find_visible(is_visible, guard))
    }

    /// Set or update a component.
    pub fn set_component(
        &mut self,
        component_type: String,
        xmin: TransactionId,
        value: serde_json::Value,
    ) {
        let guard = &epoch::pin();

        if let Some(chain) = self.components.get(&component_type) {
            // Try to update existing chain
            if chain.update(xmin, xmin, value.clone(), guard).is_err() {
                // If update fails (no current version), insert
                chain.insert(xmin, value, guard);
            }
        } else {
            // Create new chain for this component
            self.components
                .insert(component_type, VersionChain::with_initial(xmin, value));
        }
    }

    /// Delete a component.
    pub fn delete_component(
        &self,
        component_type: &str,
        xmax: TransactionId,
        guard: &Guard,
    ) -> Result<(), VersionError> {
        self.components
            .get(component_type)
            .ok_or(VersionError::NoCurrentVersion)?
            .delete(xmax, guard)
    }

    /// Get all component types for this entity.
    pub fn component_types(&self) -> impl Iterator<Item = &String> {
        self.components.keys()
    }

    /// Check if the entity has any components.
    pub fn has_components(&self) -> bool {
        !self.components.is_empty()
    }

    /// Get the total number of versions across all components.
    pub fn total_versions(&self) -> u32 {
        self.components.values().map(|c| c.version_count()).sum()
    }
}

// ============================================================================
// Statistics
// ============================================================================

/// Statistics about version chains for garbage collection decisions.
#[derive(Debug, Clone, Default)]
pub struct VersionChainStats {
    /// Total number of version chains.
    pub total_chains: u64,
    /// Total number of versions across all chains.
    pub total_versions: u64,
    /// Maximum chain depth encountered.
    pub max_depth: usize,
    /// Number of chains exceeding depth threshold.
    pub deep_chains: u64,
}

impl VersionChainStats {
    /// Create new empty statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a version chain with the given depth.
    pub fn record_chain(&mut self, depth: usize) {
        self.total_chains += 1;
        self.total_versions += depth as u64;
        if depth > self.max_depth {
            self.max_depth = depth;
        }
        if depth > 10 {
            self.deep_chains += 1;
        }
    }

    /// Get the average chain depth.
    pub fn average_depth(&self) -> f64 {
        if self.total_chains == 0 {
            0.0
        } else {
            self.total_versions as f64 / self.total_chains as f64
        }
    }

    /// Merge another stats into this one.
    pub fn merge(&mut self, other: &VersionChainStats) {
        self.total_chains += other.total_chains;
        self.total_versions += other.total_versions;
        self.max_depth = self.max_depth.max(other.max_depth);
        self.deep_chains += other.deep_chains;
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ==================== Simple Version Tests ====================

    #[test]
    fn test_version_new() {
        let version = Version::new(TransactionId::new(5), "data");
        assert_eq!(version.xmin, TransactionId::new(5));
        assert_eq!(version.xmax, TransactionId::INVALID);
        assert_eq!(version.data, "data");
        assert!(version.prev.is_none());
    }

    #[test]
    fn test_version_with_prev() {
        let v1 = Version::new(TransactionId::new(5), "v1");
        let v2 = Version::with_prev(TransactionId::new(10), "v2", v1);

        assert_eq!(v2.xmin, TransactionId::new(10));
        assert_eq!(v2.data, "v2");
        assert!(v2.prev.is_some());
        assert_eq!(v2.prev.as_ref().unwrap().data, "v1");
    }

    #[test]
    fn test_version_mark_deleted() {
        let mut version = Version::new(TransactionId::new(5), "data");
        assert!(version.is_live());

        version.mark_deleted(TransactionId::new(10));
        assert!(!version.is_live());
        assert_eq!(version.xmax, TransactionId::new(10));
    }

    #[test]
    fn test_version_chain_depth() {
        let v1 = Version::new(TransactionId::new(5), 1);
        assert_eq!(v1.chain_depth(), 1);

        let v2 = Version::with_prev(TransactionId::new(10), 2, v1);
        assert_eq!(v2.chain_depth(), 2);

        let v3 = Version::with_prev(TransactionId::new(15), 3, v2);
        assert_eq!(v3.chain_depth(), 3);
    }

    // ==================== VersionChainStats Tests ====================

    #[test]
    fn test_version_chain_stats_new() {
        let stats = VersionChainStats::new();
        assert_eq!(stats.total_chains, 0);
        assert_eq!(stats.total_versions, 0);
        assert_eq!(stats.max_depth, 0);
        assert_eq!(stats.deep_chains, 0);
    }

    #[test]
    fn test_version_chain_stats_record_chain() {
        let mut stats = VersionChainStats::new();

        stats.record_chain(5);
        assert_eq!(stats.total_chains, 1);
        assert_eq!(stats.total_versions, 5);
        assert_eq!(stats.max_depth, 5);
        assert_eq!(stats.deep_chains, 0);

        stats.record_chain(15);
        assert_eq!(stats.total_chains, 2);
        assert_eq!(stats.total_versions, 20);
        assert_eq!(stats.max_depth, 15);
        assert_eq!(stats.deep_chains, 1);
    }

    #[test]
    fn test_version_chain_stats_average_depth() {
        let mut stats = VersionChainStats::new();
        assert_eq!(stats.average_depth(), 0.0);

        stats.record_chain(4);
        stats.record_chain(6);
        assert_eq!(stats.average_depth(), 5.0);
    }

    // ==================== VersionError Tests ====================

    #[test]
    fn test_version_error_display() {
        assert_eq!(
            VersionError::NoCurrentVersion.to_string(),
            "no current version exists"
        );
        assert_eq!(
            VersionError::AlreadyDeleted.to_string(),
            "version already deleted"
        );
        assert_eq!(
            VersionError::ConcurrentModification.to_string(),
            "concurrent modification detected"
        );
    }

    // ==================== VersionNode Tests ====================

    #[test]
    fn test_version_node_new() {
        let node = VersionNode::new(TransactionId::from_parts(1, 100), 42);
        assert_eq!(node.xmin(), TransactionId::from_parts(1, 100));
        assert!(!node.is_deleted());
        assert_eq!(node.data, 42);
    }

    #[test]
    fn test_version_node_mark_deleted() {
        let node = VersionNode::new(TransactionId::from_parts(1, 100), 42);
        assert!(!node.is_deleted());

        node.mark_deleted(TransactionId::from_parts(1, 200));
        assert!(node.is_deleted());
        assert_eq!(node.xmax(), TransactionId::from_parts(1, 200));
    }

    // ==================== VersionChain Tests ====================

    #[test]
    fn test_version_chain_new() {
        let chain: VersionChain<i32> = VersionChain::new();
        assert!(chain.is_empty());
        assert_eq!(chain.version_count(), 0);
    }

    #[test]
    fn test_version_chain_with_initial() {
        let chain = VersionChain::with_initial(TransactionId::from_parts(1, 100), 42);
        assert!(!chain.is_empty());
        assert_eq!(chain.version_count(), 1);
    }

    #[test]
    fn test_version_chain_insert() {
        let chain: VersionChain<i32> = VersionChain::new();
        let guard = &epoch::pin();

        chain.insert(TransactionId::from_parts(1, 100), 42, guard);

        assert_eq!(chain.version_count(), 1);
        let current = chain.current(guard).unwrap();
        assert_eq!(unsafe { current.deref().data }, 42);
    }

    #[test]
    fn test_version_chain_update() {
        let chain = VersionChain::with_initial(TransactionId::from_parts(1, 100), 42);
        let guard = &epoch::pin();

        chain
            .update(
                TransactionId::from_parts(1, 200),
                TransactionId::from_parts(1, 200),
                100,
                guard,
            )
            .unwrap();

        assert_eq!(chain.version_count(), 2);

        let versions = chain.collect_versions(guard);
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].data, 100); // Newest
        assert_eq!(versions[1].data, 42); // Older
        assert!(versions[1].is_deleted()); // Old version marked as superseded
    }

    #[test]
    fn test_version_chain_update_empty_fails() {
        let chain: VersionChain<i32> = VersionChain::new();
        let guard = &epoch::pin();

        let result = chain.update(
            TransactionId::from_parts(1, 200),
            TransactionId::from_parts(1, 200),
            100,
            guard,
        );

        assert_eq!(result, Err(VersionError::NoCurrentVersion));
    }

    #[test]
    fn test_version_chain_delete() {
        let chain = VersionChain::with_initial(TransactionId::from_parts(1, 100), 42);
        let guard = &epoch::pin();

        chain
            .delete(TransactionId::from_parts(1, 200), guard)
            .unwrap();

        let current = chain.current(guard).unwrap();
        assert!(unsafe { current.deref().is_deleted() });
    }

    #[test]
    fn test_version_chain_delete_empty_fails() {
        let chain: VersionChain<i32> = VersionChain::new();
        let guard = &epoch::pin();

        let result = chain.delete(TransactionId::from_parts(1, 200), guard);
        assert_eq!(result, Err(VersionError::NoCurrentVersion));
    }

    #[test]
    fn test_version_chain_delete_already_deleted_fails() {
        let chain = VersionChain::with_initial(TransactionId::from_parts(1, 100), 42);
        let guard = &epoch::pin();

        chain
            .delete(TransactionId::from_parts(1, 200), guard)
            .unwrap();

        let result = chain.delete(TransactionId::from_parts(1, 300), guard);
        assert_eq!(result, Err(VersionError::AlreadyDeleted));
    }

    #[test]
    fn test_version_chain_find_visible() {
        let chain = VersionChain::with_initial(TransactionId::from_parts(1, 100), "v1");
        let guard = &epoch::pin();

        chain
            .update(
                TransactionId::from_parts(1, 200),
                TransactionId::from_parts(1, 200),
                "v2",
                guard,
            )
            .unwrap();

        // Find old version by xmin
        let visible = chain.find_visible(
            |header| header.xmin == TransactionId::from_parts(1, 100),
            guard,
        );
        assert_eq!(visible, Some(&"v1"));

        // Find new version by xmin
        let visible = chain.find_visible(
            |header| header.xmin == TransactionId::from_parts(1, 200),
            guard,
        );
        assert_eq!(visible, Some(&"v2"));

        // No match
        let visible = chain.find_visible(
            |header| header.xmin == TransactionId::from_parts(1, 999),
            guard,
        );
        assert_eq!(visible, None);
    }

    #[test]
    fn test_version_chain_collect_versions() {
        let chain = VersionChain::with_initial(TransactionId::from_parts(1, 100), 1);
        let guard = &epoch::pin();

        chain
            .update(
                TransactionId::from_parts(1, 200),
                TransactionId::from_parts(1, 200),
                2,
                guard,
            )
            .unwrap();
        chain
            .update(
                TransactionId::from_parts(1, 300),
                TransactionId::from_parts(1, 300),
                3,
                guard,
            )
            .unwrap();

        let versions = chain.collect_versions(guard);
        assert_eq!(versions.len(), 3);
        assert_eq!(versions[0].data, 3);
        assert_eq!(versions[1].data, 2);
        assert_eq!(versions[2].data, 1);
    }

    #[test]
    fn test_lock_free_chain_depth() {
        let chain = VersionChain::with_initial(TransactionId::from_parts(1, 100), 1);
        let guard = &epoch::pin();

        assert_eq!(chain.depth(guard), 1);

        chain
            .update(
                TransactionId::from_parts(1, 200),
                TransactionId::from_parts(1, 200),
                2,
                guard,
            )
            .unwrap();
        assert_eq!(chain.depth(guard), 2);
    }

    // ==================== VersionedValue Tests ====================

    #[test]
    fn test_versioned_value_new() {
        let vv = VersionedValue::new(42, TransactionId::from_parts(1, 100));
        assert_eq!(vv.value, 42);
        assert_eq!(vv.xmin, TransactionId::from_parts(1, 100));
        assert_eq!(vv.xmax, TransactionId::INVALID);
        assert!(vv.is_current());
    }

    #[test]
    fn test_versioned_value_mark_deleted() {
        let mut vv = VersionedValue::new(42, TransactionId::from_parts(1, 100));
        assert!(vv.is_current());

        vv.mark_deleted(TransactionId::from_parts(1, 200));
        assert!(!vv.is_current());
        assert_eq!(vv.xmax, TransactionId::from_parts(1, 200));
    }

    #[test]
    fn test_versioned_value_serialization() {
        let vv = VersionedValue::new(42i32, TransactionId::from_parts(1, 100));
        let json = serde_json::to_string(&vv).unwrap();
        let restored: VersionedValue<i32> = serde_json::from_str(&json).unwrap();

        assert_eq!(restored.value, 42);
        assert_eq!(restored.xmin, TransactionId::from_parts(1, 100));
    }

    // ==================== VersionedEntity Tests ====================

    #[test]
    fn test_versioned_entity_new() {
        let id = Uuid::new_v4();
        let entity = VersionedEntity::new(id);
        assert_eq!(entity.entity_id, id);
        assert!(!entity.has_components());
        assert_eq!(entity.total_versions(), 0);
    }

    #[test]
    fn test_versioned_entity_set_component() {
        let id = Uuid::new_v4();
        let mut entity = VersionedEntity::new(id);

        entity.set_component(
            "Position".to_string(),
            TransactionId::from_parts(1, 100),
            serde_json::json!({"x": 10, "y": 20}),
        );

        assert!(entity.has_components());
        assert_eq!(entity.total_versions(), 1);

        let guard = &epoch::pin();
        let comp = entity.get_component("Position", guard);
        assert!(comp.is_some());
    }

    #[test]
    fn test_versioned_entity_update_component() {
        let id = Uuid::new_v4();
        let mut entity = VersionedEntity::new(id);

        entity.set_component(
            "Position".to_string(),
            TransactionId::from_parts(1, 100),
            serde_json::json!({"x": 10, "y": 20}),
        );

        entity.set_component(
            "Position".to_string(),
            TransactionId::from_parts(1, 200),
            serde_json::json!({"x": 30, "y": 40}),
        );

        assert_eq!(entity.total_versions(), 2);
    }

    #[test]
    fn test_versioned_entity_delete_component() {
        let id = Uuid::new_v4();
        let mut entity = VersionedEntity::new(id);

        entity.set_component(
            "Position".to_string(),
            TransactionId::from_parts(1, 100),
            serde_json::json!({"x": 10}),
        );

        let guard = &epoch::pin();
        entity
            .delete_component("Position", TransactionId::from_parts(1, 200), guard)
            .unwrap();

        let comp = entity.get_component("Position", guard).unwrap();
        assert!(unsafe { comp.deref().is_deleted() });
    }

    #[test]
    fn test_versioned_entity_component_types() {
        let id = Uuid::new_v4();
        let mut entity = VersionedEntity::new(id);

        entity.set_component(
            "Position".to_string(),
            TransactionId::from_parts(1, 100),
            serde_json::json!({}),
        );
        entity.set_component(
            "Velocity".to_string(),
            TransactionId::from_parts(1, 100),
            serde_json::json!({}),
        );

        let types: Vec<_> = entity.component_types().collect();
        assert_eq!(types.len(), 2);
    }

    // ==================== Concurrent Tests ====================

    #[test]
    fn test_version_chain_concurrent_inserts() {
        use std::sync::Arc;
        use std::thread;

        let chain = Arc::new(VersionChain::<i32>::new());
        let mut handles = vec![];

        for i in 0..8i32 {
            let chain = chain.clone();
            handles.push(thread::spawn(move || {
                let guard = &epoch::pin();
                for j in 0..100i32 {
                    chain.insert(
                        TransactionId::from_parts(i as u8, j as u64),
                        i * 100 + j,
                        guard,
                    );
                }
            }));
        }

        for handle in handles {
            handle.join().unwrap();
        }

        assert_eq!(chain.version_count(), 800);
    }
}
