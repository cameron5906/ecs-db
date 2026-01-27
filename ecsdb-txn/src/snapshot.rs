//! Snapshot types for MVCC visibility.
//!
//! This module defines the `Snapshot` type that captures a point-in-time
//! view of transaction state for visibility checks. Snapshots are essential
//! for implementing snapshot isolation in MVCC.
//!
//! # Visibility Rules
//!
//! A tuple with xmin=T is visible if:
//! 1. T < snapshot.xmin (committed before snapshot), OR
//! 2. T >= snapshot.xmin AND T < snapshot.xmax AND T NOT IN active_txns
//!
//! # Memory Efficiency
//!
//! The snapshot uses a hybrid storage strategy for active transactions:
//! - SmallVec for ≤64 active transactions (common case, no heap allocation)
//! - BTreeSet for larger transaction sets (ordered for efficient iteration)

use std::collections::BTreeSet;
use std::time::Instant;

use smallvec::SmallVec;

use crate::id::TransactionId;

/// Threshold for switching from SmallVec to BTreeSet storage.
const SMALL_THRESHOLD: usize = 64;

/// A snapshot of the transaction state at a point in time.
///
/// Snapshots are used for MVCC visibility checks to determine which
/// tuple versions are visible to a transaction.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// The transaction ID that created this snapshot.
    xid: TransactionId,
    /// The minimum transaction ID that was active when snapshot was taken.
    /// All transactions with ID < xmin are guaranteed to be committed.
    xmin: TransactionId,
    /// The first transaction ID that was not yet assigned when snapshot was taken.
    /// All transactions with ID >= xmax are not visible.
    xmax: TransactionId,
    /// Transaction IDs that were in-progress when snapshot was taken.
    active_txns: ActiveTransactions,
    /// When this snapshot was taken.
    taken_at: Instant,
}

/// Hybrid storage for active transactions.
///
/// Uses SmallVec for small transaction counts (common case) to avoid
/// heap allocation, and BTreeSet for larger sets to maintain ordering
/// and enable efficient operations.
#[derive(Debug, Clone)]
enum ActiveTransactions {
    /// Small set stored inline (no heap allocation for ≤16 transactions).
    Small(SmallVec<[TransactionId; 16]>),
    /// Large set stored in a BTreeSet for ordered iteration.
    Large(BTreeSet<TransactionId>),
}

impl ActiveTransactions {
    /// Create a new empty active transactions set.
    fn new() -> Self {
        Self::Small(SmallVec::new())
    }

    /// Create from a vector of transaction IDs.
    fn from_vec(txns: Vec<TransactionId>) -> Self {
        if txns.len() <= SMALL_THRESHOLD {
            let mut sv = SmallVec::new();
            sv.extend(txns);
            Self::Small(sv)
        } else {
            Self::Large(txns.into_iter().collect())
        }
    }

    /// Check if a transaction ID is in the active set.
    fn contains(&self, txn_id: TransactionId) -> bool {
        match self {
            Self::Small(sv) => sv.contains(&txn_id),
            Self::Large(set) => set.contains(&txn_id),
        }
    }

    /// Get the number of active transactions.
    fn len(&self) -> usize {
        match self {
            Self::Small(sv) => sv.len(),
            Self::Large(set) => set.len(),
        }
    }

    /// Check if there are no active transactions.
    fn is_empty(&self) -> bool {
        match self {
            Self::Small(sv) => sv.is_empty(),
            Self::Large(set) => set.is_empty(),
        }
    }

    /// Get the oldest (minimum) active transaction ID.
    fn oldest(&self) -> Option<TransactionId> {
        match self {
            Self::Small(sv) => sv.iter().min().copied(),
            Self::Large(set) => set.iter().next().copied(),
        }
    }

    /// Remove all transactions with ID < new_xmin.
    fn retain_from(&mut self, new_xmin: TransactionId) {
        match self {
            Self::Small(sv) => {
                sv.retain(|id| *id >= new_xmin);
            }
            Self::Large(set) => {
                *set = set.split_off(&new_xmin);
            }
        }
    }

    /// Iterate over active transaction IDs.
    fn iter(&self) -> ActiveTxnIter<'_> {
        match self {
            Self::Small(sv) => ActiveTxnIter::Small(sv.iter().copied()),
            Self::Large(set) => ActiveTxnIter::Large(set.iter().copied()),
        }
    }
}

/// Iterator over active transaction IDs.
enum ActiveTxnIter<'a> {
    Small(std::iter::Copied<std::slice::Iter<'a, TransactionId>>),
    Large(std::iter::Copied<std::collections::btree_set::Iter<'a, TransactionId>>),
}

impl<'a> Iterator for ActiveTxnIter<'a> {
    type Item = TransactionId;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Small(iter) => iter.next(),
            Self::Large(iter) => iter.next(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Small(iter) => iter.size_hint(),
            Self::Large(iter) => iter.size_hint(),
        }
    }
}

impl<'a> ExactSizeIterator for ActiveTxnIter<'a> {}

impl Snapshot {
    /// Create a new snapshot.
    ///
    /// # Arguments
    /// * `xid` - The transaction ID that owns this snapshot
    /// * `xmin` - The oldest active transaction ID at snapshot time
    /// * `xmax` - The first unassigned transaction ID at snapshot time
    /// * `active` - List of transaction IDs that were active at snapshot time
    pub fn new(
        xid: TransactionId,
        xmin: TransactionId,
        xmax: TransactionId,
        active: Vec<TransactionId>,
    ) -> Self {
        Self {
            xid,
            xmin,
            xmax,
            active_txns: ActiveTransactions::from_vec(active),
            taken_at: Instant::now(),
        }
    }

    /// Create an empty snapshot with minimal bounds.
    ///
    /// This is useful for bootstrapping or when no transactions are active.
    pub fn empty() -> Self {
        Self {
            xid: TransactionId::MIN,
            xmin: TransactionId::MIN,
            xmax: TransactionId::MIN,
            active_txns: ActiveTransactions::new(),
            taken_at: Instant::now(),
        }
    }

    /// Get the transaction ID that created this snapshot.
    pub fn xid(&self) -> TransactionId {
        self.xid
    }

    /// Get the minimum active transaction ID when snapshot was taken.
    ///
    /// All transactions with ID < xmin are guaranteed to have committed.
    pub fn xmin(&self) -> TransactionId {
        self.xmin
    }

    /// Get the first unassigned transaction ID when snapshot was taken.
    ///
    /// All transactions with ID >= xmax were not started yet.
    pub fn xmax(&self) -> TransactionId {
        self.xmax
    }

    /// Get when this snapshot was taken.
    pub fn taken_at(&self) -> Instant {
        self.taken_at
    }

    /// Get the in-progress transaction IDs when snapshot was taken.
    ///
    /// Note: This allocates a new Vec. For iteration, use `active_transactions()`.
    pub fn xip(&self) -> Vec<TransactionId> {
        self.active_txns.iter().collect()
    }

    /// Check if a transaction ID was in-progress when snapshot was taken.
    pub fn is_in_progress(&self, txid: TransactionId) -> bool {
        // Must be in the valid range
        if txid < self.xmin || txid >= self.xmax {
            return false;
        }
        self.active_txns.contains(txid)
    }

    /// Alias for is_in_progress - check if a transaction was active at snapshot time.
    pub fn is_txn_active(&self, txn_id: TransactionId) -> bool {
        self.is_in_progress(txn_id)
    }

    /// Check if a transaction ID has committed according to this snapshot.
    ///
    /// A transaction is committed if:
    /// - It has ID < xmin (definitely committed before snapshot)
    /// - It has ID in [xmin, xmax) and is NOT in the active set
    pub fn is_txn_committed(&self, txn_id: TransactionId) -> bool {
        if txn_id < self.xmin {
            return true;
        }
        if txn_id >= self.xmax {
            return false;
        }
        !self.active_txns.contains(txn_id)
    }

    /// Check if a transaction ID is visible according to this snapshot.
    ///
    /// A transaction is visible if:
    /// - It committed before xmin (definitely committed)
    /// - It is the snapshot's own transaction
    /// - It is in [xmin, xmax) and not in the active set (committed)
    pub fn is_visible(&self, txid: TransactionId) -> bool {
        // Own transaction is always visible
        if txid == self.xid {
            return true;
        }

        // Transactions before xmin are definitely committed and visible
        if txid < self.xmin {
            return true;
        }

        // Transactions at or after xmax were not started yet
        if txid >= self.xmax {
            return false;
        }

        // Check if transaction was in-progress when snapshot was taken
        !self.active_txns.contains(txid)
    }

    /// Alias for is_visible - check if a transaction's changes are visible.
    pub fn is_txn_visible(&self, txn_id: TransactionId) -> bool {
        self.is_visible(txn_id)
    }

    /// Get the number of active transactions in this snapshot.
    pub fn active_count(&self) -> usize {
        self.active_txns.len()
    }

    /// Check if there are no active transactions.
    pub fn is_empty(&self) -> bool {
        self.active_txns.is_empty()
    }

    /// Iterate over active transaction IDs.
    pub fn active_transactions(&self) -> impl ExactSizeIterator<Item = TransactionId> + '_ {
        self.active_txns.iter()
    }

    /// Get the oldest active transaction ID, if any.
    ///
    /// This is useful for garbage collection to know the oldest
    /// transaction that might still need old tuple versions.
    pub fn oldest_active(&self) -> Option<TransactionId> {
        self.active_txns.oldest()
    }

    /// Check if this snapshot is newer than another.
    ///
    /// A snapshot is newer if its xmax is greater (it was taken later).
    pub fn is_newer_than(&self, other: &Snapshot) -> bool {
        self.xmax > other.xmax
    }

    /// Check if this snapshot contains another.
    ///
    /// Snapshot A contains snapshot B if A's range [xmin, xmax) fully
    /// encompasses B's range. This means anything visible in B is also
    /// visible in A.
    pub fn contains(&self, other: &Snapshot) -> bool {
        self.xmin <= other.xmin && self.xmax >= other.xmax
    }

    /// Advance the xmin boundary.
    ///
    /// This is used when we know older transactions have completed,
    /// allowing us to trim the active transaction set. This is useful
    /// for garbage collection.
    ///
    /// Note: This does not change xmax, only xmin and the active set.
    pub fn advance_xmin(&mut self, new_xmin: TransactionId) {
        if new_xmin > self.xmin {
            self.xmin = new_xmin;
            self.active_txns.retain_from(new_xmin);
        }
    }

    /// Serialize the snapshot to bytes for WAL or storage.
    ///
    /// Format:
    /// - 8 bytes: xid (little-endian u64)
    /// - 8 bytes: xmin (little-endian u64)
    /// - 8 bytes: xmax (little-endian u64)
    /// - 8 bytes: count of active transactions (little-endian u64)
    /// - N * 8 bytes: active transaction IDs (little-endian u64 each)
    pub fn serialize(&self) -> Vec<u8> {
        let count = self.active_count();
        let mut buf = Vec::with_capacity(32 + count * 8);

        buf.extend_from_slice(&self.xid.raw().to_le_bytes());
        buf.extend_from_slice(&self.xmin.raw().to_le_bytes());
        buf.extend_from_slice(&self.xmax.raw().to_le_bytes());
        buf.extend_from_slice(&(count as u64).to_le_bytes());

        for txn_id in self.active_transactions() {
            buf.extend_from_slice(&txn_id.raw().to_le_bytes());
        }

        buf
    }

    /// Deserialize a snapshot from bytes.
    ///
    /// Returns None if the bytes are invalid or too short.
    pub fn deserialize(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 32 {
            return None;
        }

        let xid = TransactionId::new(u64::from_le_bytes(bytes[0..8].try_into().ok()?));
        let xmin = TransactionId::new(u64::from_le_bytes(bytes[8..16].try_into().ok()?));
        let xmax = TransactionId::new(u64::from_le_bytes(bytes[16..24].try_into().ok()?));
        let count = u64::from_le_bytes(bytes[24..32].try_into().ok()?) as usize;

        if bytes.len() < 32 + count * 8 {
            return None;
        }

        let mut active = Vec::with_capacity(count);
        for i in 0..count {
            let offset = 32 + i * 8;
            let txn_id =
                TransactionId::new(u64::from_le_bytes(bytes[offset..offset + 8].try_into().ok()?));
            active.push(txn_id);
        }

        Some(Self {
            xid,
            xmin,
            xmax,
            active_txns: ActiveTransactions::from_vec(active),
            taken_at: Instant::now(), // Cannot restore original time
        })
    }
}

/// Builder for constructing snapshots.
///
/// # Example
///
/// ```
/// use ecsdb_txn::{Snapshot, TransactionId};
/// use ecsdb_txn::snapshot::SnapshotBuilder;
///
/// let snapshot = SnapshotBuilder::new()
///     .xid(TransactionId::new(10))
///     .xmin(TransactionId::new(5))
///     .xmax(TransactionId::new(15))
///     .add_active(TransactionId::new(7))
///     .add_active(TransactionId::new(9))
///     .build();
/// ```
#[derive(Debug, Default)]
pub struct SnapshotBuilder {
    xid: Option<TransactionId>,
    xmin: Option<TransactionId>,
    xmax: Option<TransactionId>,
    active: Vec<TransactionId>,
}

impl SnapshotBuilder {
    /// Create a new snapshot builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the transaction ID that owns this snapshot.
    pub fn xid(mut self, xid: TransactionId) -> Self {
        self.xid = Some(xid);
        self
    }

    /// Set the minimum active transaction ID.
    pub fn xmin(mut self, xmin: TransactionId) -> Self {
        self.xmin = Some(xmin);
        self
    }

    /// Set the first unassigned transaction ID.
    pub fn xmax(mut self, xmax: TransactionId) -> Self {
        self.xmax = Some(xmax);
        self
    }

    /// Add an active transaction ID.
    pub fn add_active(mut self, txn_id: TransactionId) -> Self {
        self.active.push(txn_id);
        self
    }

    /// Add multiple active transaction IDs.
    pub fn active_transactions(mut self, txns: impl IntoIterator<Item = TransactionId>) -> Self {
        self.active.extend(txns);
        self
    }

    /// Build the snapshot.
    ///
    /// Uses MIN for any unset values.
    pub fn build(self) -> Snapshot {
        let xid = self.xid.unwrap_or(TransactionId::MIN);
        let xmin = self.xmin.unwrap_or(TransactionId::MIN);
        let xmax = self.xmax.unwrap_or(TransactionId::MIN);
        Snapshot::new(xid, xmin, xmax, self.active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_snapshot_new() {
        let snapshot = Snapshot::new(
            TransactionId::new(10),
            TransactionId::new(5),
            TransactionId::new(15),
            vec![TransactionId::new(7), TransactionId::new(9)],
        );

        assert_eq!(snapshot.xid(), TransactionId::new(10));
        assert_eq!(snapshot.xmin(), TransactionId::new(5));
        assert_eq!(snapshot.xmax(), TransactionId::new(15));
        assert_eq!(snapshot.active_count(), 2);
    }

    #[test]
    fn test_snapshot_empty() {
        let snapshot = Snapshot::empty();
        assert_eq!(snapshot.xid(), TransactionId::MIN);
        assert_eq!(snapshot.xmin(), TransactionId::MIN);
        assert_eq!(snapshot.xmax(), TransactionId::MIN);
        assert_eq!(snapshot.active_count(), 0);
        assert!(snapshot.is_empty());
    }

    #[test]
    fn test_snapshot_is_in_progress() {
        let snapshot = Snapshot::new(
            TransactionId::new(10),
            TransactionId::new(5),
            TransactionId::new(15),
            vec![TransactionId::new(7), TransactionId::new(9)],
        );

        assert!(snapshot.is_in_progress(TransactionId::new(7)));
        assert!(snapshot.is_in_progress(TransactionId::new(9)));
        assert!(!snapshot.is_in_progress(TransactionId::new(8)));
        assert!(!snapshot.is_in_progress(TransactionId::new(3))); // Before xmin
        assert!(!snapshot.is_in_progress(TransactionId::new(20))); // After xmax
    }

    #[test]
    fn test_snapshot_own_transaction_visible() {
        let snapshot = Snapshot::new(
            TransactionId::new(10),
            TransactionId::new(5),
            TransactionId::new(15),
            vec![TransactionId::new(7), TransactionId::new(9)],
        );

        assert!(snapshot.is_visible(TransactionId::new(10)));
    }

    #[test]
    fn test_snapshot_old_transaction_visible() {
        let snapshot = Snapshot::new(
            TransactionId::new(10),
            TransactionId::new(5),
            TransactionId::new(15),
            vec![TransactionId::new(7), TransactionId::new(9)],
        );

        // Transactions before xmin are visible
        assert!(snapshot.is_visible(TransactionId::new(3)));
        assert!(snapshot.is_visible(TransactionId::new(4)));
    }

    #[test]
    fn test_snapshot_future_transaction_not_visible() {
        let snapshot = Snapshot::new(
            TransactionId::new(10),
            TransactionId::new(5),
            TransactionId::new(15),
            vec![TransactionId::new(7), TransactionId::new(9)],
        );

        // Transactions at or after xmax are not visible
        assert!(!snapshot.is_visible(TransactionId::new(15)));
        assert!(!snapshot.is_visible(TransactionId::new(20)));
    }

    #[test]
    fn test_snapshot_in_progress_not_visible() {
        let snapshot = Snapshot::new(
            TransactionId::new(10),
            TransactionId::new(5),
            TransactionId::new(15),
            vec![TransactionId::new(7), TransactionId::new(9)],
        );

        // In-progress transactions are not visible
        assert!(!snapshot.is_visible(TransactionId::new(7)));
        assert!(!snapshot.is_visible(TransactionId::new(9)));
    }

    #[test]
    fn test_snapshot_committed_between_visible() {
        let snapshot = Snapshot::new(
            TransactionId::new(10),
            TransactionId::new(5),
            TransactionId::new(15),
            vec![TransactionId::new(7), TransactionId::new(9)],
        );

        // Committed transactions between xmin and xmax (not in xip) are visible
        assert!(snapshot.is_visible(TransactionId::new(6)));
        assert!(snapshot.is_visible(TransactionId::new(8)));
        assert!(snapshot.is_visible(TransactionId::new(11)));
    }

    #[test]
    fn test_snapshot_builder() {
        let snapshot = SnapshotBuilder::new()
            .xid(TransactionId::new(10))
            .xmin(TransactionId::new(5))
            .xmax(TransactionId::new(15))
            .add_active(TransactionId::new(7))
            .add_active(TransactionId::new(9))
            .build();

        assert_eq!(snapshot.xid(), TransactionId::new(10));
        assert_eq!(snapshot.xmin(), TransactionId::new(5));
        assert_eq!(snapshot.xmax(), TransactionId::new(15));
        assert_eq!(snapshot.active_count(), 2);
        assert!(snapshot.is_in_progress(TransactionId::new(7)));
        assert!(snapshot.is_in_progress(TransactionId::new(9)));
    }

    #[test]
    fn test_snapshot_builder_active_transactions() {
        let active = vec![
            TransactionId::new(7),
            TransactionId::new(8),
            TransactionId::new(9),
        ];

        let snapshot = SnapshotBuilder::new()
            .xid(TransactionId::new(10))
            .xmin(TransactionId::new(5))
            .xmax(TransactionId::new(15))
            .active_transactions(active)
            .build();

        assert_eq!(snapshot.active_count(), 3);
    }

    #[test]
    fn test_snapshot_visibility_ticket_examples() {
        // Test cases from ticket specification
        let snapshot = SnapshotBuilder::new()
            .xid(TransactionId::new(200)) // Own transaction
            .xmin(TransactionId::from_parts(1, 100))
            .xmax(TransactionId::from_parts(1, 200))
            .add_active(TransactionId::from_parts(1, 150))
            .add_active(TransactionId::from_parts(1, 175))
            .build();

        // Before xmin - visible
        assert!(snapshot.is_txn_visible(TransactionId::from_parts(1, 50)));
        // In range, committed - visible
        assert!(snapshot.is_txn_visible(TransactionId::from_parts(1, 120)));
        // In range, active - NOT visible
        assert!(!snapshot.is_txn_visible(TransactionId::from_parts(1, 150)));
        assert!(!snapshot.is_txn_visible(TransactionId::from_parts(1, 175)));
        // After xmax - NOT visible
        assert!(!snapshot.is_txn_visible(TransactionId::from_parts(1, 250)));
    }

    #[test]
    fn test_snapshot_active_tracking_large() {
        // Test with more than SMALL_THRESHOLD transactions
        let active: Vec<_> = (100..200).map(TransactionId::new).collect();

        let snapshot = Snapshot::new(
            TransactionId::new(50),
            TransactionId::new(100),
            TransactionId::new(300),
            active.clone(),
        );

        assert_eq!(snapshot.active_count(), 100);

        for id in &active {
            assert!(snapshot.is_txn_active(*id));
        }

        // Not in active set
        assert!(!snapshot.is_txn_active(TransactionId::new(250)));
    }

    #[test]
    fn test_snapshot_serialization() {
        let snapshot = SnapshotBuilder::new()
            .xid(TransactionId::new(10))
            .xmin(TransactionId::from_parts(1, 100))
            .xmax(TransactionId::from_parts(1, 200))
            .add_active(TransactionId::from_parts(1, 150))
            .build();

        let bytes = snapshot.serialize();
        let restored = Snapshot::deserialize(&bytes).unwrap();

        assert_eq!(restored.xid(), snapshot.xid());
        assert_eq!(restored.xmin(), snapshot.xmin());
        assert_eq!(restored.xmax(), snapshot.xmax());
        assert_eq!(restored.active_count(), snapshot.active_count());
    }

    #[test]
    fn test_snapshot_serialization_empty() {
        let snapshot = Snapshot::empty();
        let bytes = snapshot.serialize();
        let restored = Snapshot::deserialize(&bytes).unwrap();

        assert_eq!(restored.xid(), snapshot.xid());
        assert_eq!(restored.xmin(), snapshot.xmin());
        assert_eq!(restored.xmax(), snapshot.xmax());
        assert_eq!(restored.active_count(), 0);
    }

    #[test]
    fn test_snapshot_serialization_large() {
        let active: Vec<_> = (100..200).map(TransactionId::new).collect();
        let snapshot = Snapshot::new(
            TransactionId::new(50),
            TransactionId::new(100),
            TransactionId::new(300),
            active,
        );

        let bytes = snapshot.serialize();
        let restored = Snapshot::deserialize(&bytes).unwrap();

        assert_eq!(restored.active_count(), 100);
        for i in 100..200 {
            assert!(restored.is_txn_active(TransactionId::new(i)));
        }
    }

    #[test]
    fn test_snapshot_deserialize_invalid() {
        // Too short
        assert!(Snapshot::deserialize(&[0; 16]).is_none());

        // Count mismatch (claims 100 transactions but no data)
        let mut bytes = vec![0u8; 32];
        bytes[24..32].copy_from_slice(&100u64.to_le_bytes());
        assert!(Snapshot::deserialize(&bytes).is_none());
    }

    #[test]
    fn test_snapshot_advance_xmin() {
        let mut snapshot = SnapshotBuilder::new()
            .xid(TransactionId::new(10))
            .xmin(TransactionId::from_parts(1, 100))
            .xmax(TransactionId::from_parts(1, 200))
            .add_active(TransactionId::from_parts(1, 110))
            .add_active(TransactionId::from_parts(1, 150))
            .build();

        snapshot.advance_xmin(TransactionId::from_parts(1, 120));

        assert_eq!(snapshot.xmin(), TransactionId::from_parts(1, 120));
        assert!(!snapshot.is_txn_active(TransactionId::from_parts(1, 110)));
        assert!(snapshot.is_txn_active(TransactionId::from_parts(1, 150)));
        assert_eq!(snapshot.active_count(), 1);
    }

    #[test]
    fn test_snapshot_advance_xmin_no_change() {
        let mut snapshot = SnapshotBuilder::new()
            .xmin(TransactionId::new(100))
            .xmax(TransactionId::new(200))
            .add_active(TransactionId::new(150))
            .build();

        // Try to "advance" to a smaller value - should have no effect
        snapshot.advance_xmin(TransactionId::new(50));

        assert_eq!(snapshot.xmin(), TransactionId::new(100));
        assert_eq!(snapshot.active_count(), 1);
    }

    #[test]
    fn test_snapshot_oldest_active() {
        let snapshot = SnapshotBuilder::new()
            .xmin(TransactionId::new(100))
            .xmax(TransactionId::new(200))
            .add_active(TransactionId::new(150))
            .add_active(TransactionId::new(120))
            .add_active(TransactionId::new(180))
            .build();

        assert_eq!(snapshot.oldest_active(), Some(TransactionId::new(120)));
    }

    #[test]
    fn test_snapshot_oldest_active_empty() {
        let snapshot = Snapshot::empty();
        assert_eq!(snapshot.oldest_active(), None);
    }

    #[test]
    fn test_snapshot_is_newer_than() {
        let older = SnapshotBuilder::new()
            .xmin(TransactionId::new(100))
            .xmax(TransactionId::new(150))
            .build();

        let newer = SnapshotBuilder::new()
            .xmin(TransactionId::new(120))
            .xmax(TransactionId::new(200))
            .build();

        assert!(newer.is_newer_than(&older));
        assert!(!older.is_newer_than(&newer));
        assert!(!older.is_newer_than(&older));
    }

    #[test]
    fn test_snapshot_contains() {
        let wide = SnapshotBuilder::new()
            .xmin(TransactionId::new(100))
            .xmax(TransactionId::new(300))
            .build();

        let narrow = SnapshotBuilder::new()
            .xmin(TransactionId::new(150))
            .xmax(TransactionId::new(250))
            .build();

        assert!(wide.contains(&narrow));
        assert!(!narrow.contains(&wide));
        assert!(wide.contains(&wide));
    }

    #[test]
    fn test_snapshot_active_transactions_iter() {
        let snapshot = SnapshotBuilder::new()
            .xmin(TransactionId::new(100))
            .xmax(TransactionId::new(200))
            .add_active(TransactionId::new(110))
            .add_active(TransactionId::new(120))
            .add_active(TransactionId::new(130))
            .build();

        let collected: Vec<_> = snapshot.active_transactions().collect();
        assert_eq!(collected.len(), 3);
        assert!(collected.contains(&TransactionId::new(110)));
        assert!(collected.contains(&TransactionId::new(120)));
        assert!(collected.contains(&TransactionId::new(130)));
    }

    #[test]
    fn test_snapshot_is_txn_committed() {
        let snapshot = SnapshotBuilder::new()
            .xid(TransactionId::new(10))
            .xmin(TransactionId::new(100))
            .xmax(TransactionId::new(200))
            .add_active(TransactionId::new(150))
            .build();

        // Before xmin - committed
        assert!(snapshot.is_txn_committed(TransactionId::new(50)));
        // In range, not active - committed
        assert!(snapshot.is_txn_committed(TransactionId::new(120)));
        // In range, active - NOT committed
        assert!(!snapshot.is_txn_committed(TransactionId::new(150)));
        // After xmax - NOT committed (not started)
        assert!(!snapshot.is_txn_committed(TransactionId::new(250)));
    }

    #[test]
    fn test_snapshot_xip_compatibility() {
        let snapshot = SnapshotBuilder::new()
            .xmin(TransactionId::new(100))
            .xmax(TransactionId::new(200))
            .add_active(TransactionId::new(110))
            .add_active(TransactionId::new(120))
            .build();

        let xip = snapshot.xip();
        assert_eq!(xip.len(), 2);
        assert!(xip.contains(&TransactionId::new(110)));
        assert!(xip.contains(&TransactionId::new(120)));
    }

    #[test]
    fn test_active_transactions_hybrid_storage() {
        // Test SmallVec path (< threshold)
        let small_active: Vec<_> = (0..16).map(TransactionId::new).collect();
        let small_snapshot = Snapshot::new(
            TransactionId::new(0),
            TransactionId::new(0),
            TransactionId::new(100),
            small_active,
        );
        assert_eq!(small_snapshot.active_count(), 16);

        // Test BTreeSet path (> threshold)
        let large_active: Vec<_> = (0..100).map(TransactionId::new).collect();
        let large_snapshot = Snapshot::new(
            TransactionId::new(0),
            TransactionId::new(0),
            TransactionId::new(200),
            large_active,
        );
        assert_eq!(large_snapshot.active_count(), 100);

        // Both should work correctly
        for i in 0..16 {
            assert!(small_snapshot.is_txn_active(TransactionId::new(i)));
        }
        for i in 0..100 {
            assert!(large_snapshot.is_txn_active(TransactionId::new(i)));
        }
    }
}
