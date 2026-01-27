//! Visibility checking for tuple versions.
//!
//! This module provides visibility checks for MVCC tuple versions,
//! determining which versions are visible to a given transaction based
//! on snapshot isolation or read-committed semantics.
//!
//! # MVCC Visibility Rules
//!
//! A tuple version is visible to a transaction if:
//!
//! 1. **Self-created tuples**: If xmin equals the current transaction ID,
//!    the tuple is visible unless the transaction also deleted it (xmax = current).
//!
//! 2. **Committed tuples**: If xmin is committed (relative to the snapshot),
//!    visibility depends on xmax:
//!    - No xmax: VISIBLE
//!    - xmax = current transaction: NOT VISIBLE (we deleted it)
//!    - xmax committed: NOT VISIBLE (deleted)
//!    - xmax aborted: VISIBLE (delete rolled back)
//!    - xmax in-progress: VISIBLE (delete not committed yet)
//!
//! 3. **Aborted xmin**: NOT VISIBLE
//!
//! 4. **In-progress xmin (not current)**: NOT VISIBLE
//!
//! # Hint Bits
//!
//! Hint bits are used to cache transaction status to avoid repeated lookups.
//! They are stored as an AtomicU8 for thread-safe updates without locks.

use std::sync::atomic::{AtomicU8, Ordering};

use crate::id::TransactionId;
use crate::snapshot::Snapshot;
use crate::state::TransactionState;

/// Hint bit flags for caching transaction commit/abort status.
///
/// These flags are stored in an AtomicU8 for thread-safe updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HintBitFlag {
    /// xmin transaction is known to be committed.
    XminCommitted = 1,
    /// xmin transaction is known to be aborted.
    XminAborted = 2,
    /// xmax transaction is known to be committed.
    XmaxCommitted = 4,
    /// xmax transaction is known to be aborted.
    XmaxAborted = 8,
}

/// Hint bits for tuple visibility optimization.
///
/// Stores cached transaction status to avoid repeated lookups.
/// Uses AtomicU8 for thread-safe lock-free updates.
#[derive(Debug)]
pub struct HintBits(AtomicU8);

impl HintBits {
    /// Create new hint bits with no information.
    pub fn new() -> Self {
        Self(AtomicU8::new(0))
    }

    /// Create hint bits from a raw value.
    pub fn from_raw(raw: u8) -> Self {
        Self(AtomicU8::new(raw))
    }

    /// Get the raw value.
    pub fn raw(&self) -> u8 {
        self.0.load(Ordering::Relaxed)
    }

    /// Set xmin as committed.
    pub fn set_xmin_committed(&self) {
        self.0
            .fetch_or(HintBitFlag::XminCommitted as u8, Ordering::Relaxed);
    }

    /// Set xmin as aborted.
    pub fn set_xmin_aborted(&self) {
        self.0
            .fetch_or(HintBitFlag::XminAborted as u8, Ordering::Relaxed);
    }

    /// Set xmax as committed.
    pub fn set_xmax_committed(&self) {
        self.0
            .fetch_or(HintBitFlag::XmaxCommitted as u8, Ordering::Relaxed);
    }

    /// Set xmax as aborted.
    pub fn set_xmax_aborted(&self) {
        self.0
            .fetch_or(HintBitFlag::XmaxAborted as u8, Ordering::Relaxed);
    }

    /// Check if xmin status is known.
    ///
    /// Returns:
    /// - `Some(true)` if xmin is committed
    /// - `Some(false)` if xmin is aborted
    /// - `None` if status is unknown
    pub fn xmin_status(&self) -> Option<bool> {
        let bits = self.0.load(Ordering::Relaxed);
        if bits & (HintBitFlag::XminCommitted as u8) != 0 {
            Some(true)
        } else if bits & (HintBitFlag::XminAborted as u8) != 0 {
            Some(false)
        } else {
            None
        }
    }

    /// Check if xmax status is known.
    ///
    /// Returns:
    /// - `Some(true)` if xmax is committed
    /// - `Some(false)` if xmax is aborted
    /// - `None` if status is unknown
    pub fn xmax_status(&self) -> Option<bool> {
        let bits = self.0.load(Ordering::Relaxed);
        if bits & (HintBitFlag::XmaxCommitted as u8) != 0 {
            Some(true)
        } else if bits & (HintBitFlag::XmaxAborted as u8) != 0 {
            Some(false)
        } else {
            None
        }
    }

    /// Check if xmin is known to be committed.
    pub fn is_xmin_committed(&self) -> Option<bool> {
        self.xmin_status()
    }

    /// Check if xmax is known to be committed.
    pub fn is_xmax_committed(&self) -> Option<bool> {
        self.xmax_status()
    }

    /// Check if any xmin status is known.
    pub fn xmin_known(&self) -> bool {
        let bits = self.0.load(Ordering::Relaxed);
        bits & (HintBitFlag::XminCommitted as u8 | HintBitFlag::XminAborted as u8) != 0
    }

    /// Check if any xmax status is known.
    pub fn xmax_known(&self) -> bool {
        let bits = self.0.load(Ordering::Relaxed);
        bits & (HintBitFlag::XmaxCommitted as u8 | HintBitFlag::XmaxAborted as u8) != 0
    }
}

impl Default for HintBits {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for HintBits {
    fn clone(&self) -> Self {
        Self(AtomicU8::new(self.0.load(Ordering::Relaxed)))
    }
}

/// Tuple header for visibility information.
///
/// This contains the minimal information needed for visibility checks:
/// - xmin: Transaction that created this tuple version
/// - xmax: Transaction that deleted this tuple version (INVALID if not deleted)
/// - hints: Cached commit/abort status
#[derive(Debug)]
pub struct TupleHeader {
    /// Transaction that created this tuple version.
    pub xmin: TransactionId,
    /// Transaction that deleted this tuple version (or INVALID if not deleted).
    pub xmax: TransactionId,
    /// Hint bits for fast visibility checking.
    hints: HintBits,
}

impl TupleHeader {
    /// Constant for invalid xmax (tuple not deleted).
    pub const XMAX_INVALID: TransactionId = TransactionId::INVALID;

    /// Create a new tuple header for an insert.
    pub fn new(xmin: TransactionId) -> Self {
        Self {
            xmin,
            xmax: Self::XMAX_INVALID,
            hints: HintBits::new(),
        }
    }

    /// Create a tuple header with both xmin and xmax.
    pub fn with_xmin_xmax(xmin: TransactionId, xmax: TransactionId) -> Self {
        Self {
            xmin,
            xmax,
            hints: HintBits::new(),
        }
    }

    /// Set xmax (mark as deleted).
    pub fn with_xmax(mut self, xmax: TransactionId) -> Self {
        self.xmax = xmax;
        self
    }

    /// Create a tuple header for a newly inserted tuple.
    pub fn for_insert(xmin: TransactionId) -> Self {
        Self::new(xmin)
    }

    /// Check if this tuple has been deleted.
    pub fn is_deleted(&self) -> bool {
        self.xmax.is_valid()
    }

    /// Set xmin as committed.
    pub fn set_xmin_committed(&self) {
        self.hints.set_xmin_committed();
    }

    /// Set xmin as aborted.
    pub fn set_xmin_aborted(&self) {
        self.hints.set_xmin_aborted();
    }

    /// Set xmax as committed.
    pub fn set_xmax_committed(&self) {
        self.hints.set_xmax_committed();
    }

    /// Set xmax as aborted.
    pub fn set_xmax_aborted(&self) {
        self.hints.set_xmax_aborted();
    }

    /// Get xmin commit status from hint bits.
    pub fn is_xmin_committed(&self) -> Option<bool> {
        self.hints.is_xmin_committed()
    }

    /// Get xmax commit status from hint bits.
    pub fn is_xmax_committed(&self) -> Option<bool> {
        self.hints.is_xmax_committed()
    }

    /// Get the hint bits.
    pub fn hints(&self) -> &HintBits {
        &self.hints
    }
}

impl Clone for TupleHeader {
    fn clone(&self) -> Self {
        Self {
            xmin: self.xmin,
            xmax: self.xmax,
            hints: self.hints.clone(),
        }
    }
}

/// Visibility status of a tuple version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    /// Tuple is visible to the checking transaction.
    Visible,
    /// Tuple is not visible (created by uncommitted or future transaction).
    Invisible,
    /// Tuple is deleted (xmax is set and committed).
    Deleted,
    /// Visibility cannot be determined (need to recheck).
    MaybeVisible,
}

impl Visibility {
    /// Check if the tuple is visible.
    pub fn is_visible(self) -> bool {
        matches!(self, Self::Visible)
    }

    /// Check if visibility needs rechecking.
    pub fn needs_recheck(self) -> bool {
        matches!(self, Self::MaybeVisible)
    }
}

/// Trait for looking up transaction status.
///
/// This allows the visibility checker to query transaction commit/abort status
/// from the transaction manager or other backends.
pub trait TransactionStatusLookup {
    /// Get the status of a transaction.
    ///
    /// Returns the current state of the transaction, or None if unknown.
    fn get_status(&self, txn_id: TransactionId) -> Option<TransactionState>;
}

/// Visibility checker for snapshot-based isolation (RepeatableRead, Serializable).
///
/// Uses a snapshot to determine which transactions' changes are visible.
/// This provides repeatable reads within a transaction.
pub struct VisibilityChecker<'a, L: TransactionStatusLookup> {
    /// The current transaction ID.
    current_txn: TransactionId,
    /// The snapshot for visibility decisions.
    snapshot: &'a Snapshot,
    /// Transaction status lookup.
    lookup: &'a L,
}

impl<'a, L: TransactionStatusLookup> VisibilityChecker<'a, L> {
    /// Create a new visibility checker.
    pub fn new(current_txn: TransactionId, snapshot: &'a Snapshot, lookup: &'a L) -> Self {
        Self {
            current_txn,
            snapshot,
            lookup,
        }
    }

    /// Check if a tuple is visible to the current transaction.
    pub fn is_visible(&self, header: &TupleHeader) -> bool {
        // Self-created tuples
        if header.xmin == self.current_txn {
            return self.check_self_visibility(header);
        }

        // Check if xmin is visible (committed before snapshot)
        if !self.is_xmin_visible(header) {
            return false;
        }

        // xmin is visible, now check xmax
        self.is_xmax_allows_visibility(header)
    }

    /// Check visibility for tuples created by the current transaction.
    fn check_self_visibility(&self, header: &TupleHeader) -> bool {
        // If not deleted, it's visible
        if !header.xmax.is_valid() {
            return true;
        }
        // If deleted by ourselves, not visible
        header.xmax != self.current_txn
    }

    /// Check if xmin makes the tuple visible.
    fn is_xmin_visible(&self, header: &TupleHeader) -> bool {
        // Check hint bits first
        if let Some(committed) = header.is_xmin_committed() {
            if !committed {
                // xmin aborted
                return false;
            }
            // xmin committed, check if visible in snapshot
            return self.snapshot.is_visible(header.xmin);
        }

        // No hint bits, check based on snapshot boundaries

        // Before xmin boundary - definitely committed
        if header.xmin < self.snapshot.xmin() {
            header.set_xmin_committed();
            return true;
        }

        // At or after xmax boundary - not visible
        if header.xmin >= self.snapshot.xmax() {
            return false;
        }

        // In the active range - check if was active at snapshot time
        if self.snapshot.is_txn_active(header.xmin) {
            return false;
        }

        // Not in active set, need to lookup status
        match self.lookup.get_status(header.xmin) {
            Some(TransactionState::Committed) => {
                header.set_xmin_committed();
                true
            }
            Some(TransactionState::Aborted) => {
                header.set_xmin_aborted();
                false
            }
            _ => false, // Active or unknown - treat as not visible
        }
    }

    /// Check if xmax allows visibility.
    fn is_xmax_allows_visibility(&self, header: &TupleHeader) -> bool {
        // No deletion - visible
        if !header.xmax.is_valid() {
            return true;
        }

        // Deleted by current transaction - not visible
        if header.xmax == self.current_txn {
            return false;
        }

        // Check hint bits
        if let Some(committed) = header.is_xmax_committed() {
            if committed {
                // xmax committed - check if visible in snapshot
                // If the delete is visible, tuple is not visible
                return !self.snapshot.is_visible(header.xmax);
            }
            // xmax aborted - tuple is visible
            return true;
        }

        // No hint bits, check based on snapshot boundaries

        // Before xmin boundary - definitely committed
        if header.xmax < self.snapshot.xmin() {
            header.set_xmax_committed();
            return false; // Delete committed, tuple not visible
        }

        // At or after xmax boundary - delete not visible yet
        if header.xmax >= self.snapshot.xmax() {
            return true;
        }

        // In the active range - check if was active at snapshot time
        if self.snapshot.is_txn_active(header.xmax) {
            return true; // Delete in progress, tuple still visible
        }

        // Not in active set, need to lookup status
        match self.lookup.get_status(header.xmax) {
            Some(TransactionState::Committed) => {
                header.set_xmax_committed();
                false // Delete committed
            }
            Some(TransactionState::Aborted) => {
                header.set_xmax_aborted();
                true // Delete aborted
            }
            _ => true, // Active or unknown - assume visible
        }
    }
}

/// Visibility checker for ReadCommitted isolation.
///
/// Uses only current commit status, not a snapshot. This means
/// each read sees the latest committed data at that moment.
pub struct ReadCommittedChecker<'a, L: TransactionStatusLookup> {
    /// The current transaction ID.
    current_txn: TransactionId,
    /// Transaction status lookup.
    lookup: &'a L,
}

impl<'a, L: TransactionStatusLookup> ReadCommittedChecker<'a, L> {
    /// Create a new ReadCommitted visibility checker.
    pub fn new(current_txn: TransactionId, lookup: &'a L) -> Self {
        Self { current_txn, lookup }
    }

    /// Check if a tuple is visible under ReadCommitted semantics.
    pub fn is_visible(&self, header: &TupleHeader) -> bool {
        // Self-created tuples
        if header.xmin == self.current_txn {
            if !header.xmax.is_valid() {
                return true;
            }
            return header.xmax != self.current_txn;
        }

        // Check if xmin is committed
        if !self.is_xmin_committed(header) {
            return false;
        }

        // xmin committed, check if xmax is not committed
        self.is_xmax_not_committed(header)
    }

    /// Check if xmin is committed.
    fn is_xmin_committed(&self, header: &TupleHeader) -> bool {
        // Check hint bits
        if let Some(committed) = header.is_xmin_committed() {
            return committed;
        }

        // Lookup status
        match self.lookup.get_status(header.xmin) {
            Some(TransactionState::Committed) => {
                header.set_xmin_committed();
                true
            }
            Some(TransactionState::Aborted) => {
                header.set_xmin_aborted();
                false
            }
            _ => false, // Not committed yet
        }
    }

    /// Check if xmax is NOT committed (tuple still visible).
    fn is_xmax_not_committed(&self, header: &TupleHeader) -> bool {
        // No deletion
        if !header.xmax.is_valid() {
            return true;
        }

        // Deleted by current transaction
        if header.xmax == self.current_txn {
            return false;
        }

        // Check hint bits
        if let Some(committed) = header.is_xmax_committed() {
            return !committed;
        }

        // Lookup status
        match self.lookup.get_status(header.xmax) {
            Some(TransactionState::Committed) => {
                header.set_xmax_committed();
                false // Delete committed, not visible
            }
            Some(TransactionState::Aborted) => {
                header.set_xmax_aborted();
                true // Delete aborted, visible
            }
            _ => true, // Not committed, still visible
        }
    }
}

/// Simple visibility check using only snapshot (no status lookup).
///
/// This is a convenience function for cases where transaction status
/// lookup is not needed (e.g., all transactions are known to be committed).
pub fn check_visibility(header: &TupleHeader, snapshot: &Snapshot) -> Visibility {
    // Check xmin visibility first
    if !header.xmin.is_valid() {
        return Visibility::Invisible;
    }

    // Frozen tuples are always visible
    if header.xmin.is_frozen() {
        if header.xmax.is_valid() && snapshot.is_visible(header.xmax) {
            return Visibility::Deleted;
        }
        return Visibility::Visible;
    }

    // Check if xmin is visible
    if !snapshot.is_visible(header.xmin) {
        return Visibility::Invisible;
    }

    // Check xmax (deletion)
    if header.xmax.is_valid() && snapshot.is_visible(header.xmax) {
        return Visibility::Deleted;
    }

    Visibility::Visible
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Mock lookup for testing.
    struct MockLookup {
        statuses: HashMap<TransactionId, TransactionState>,
    }

    impl MockLookup {
        fn new() -> Self {
            Self {
                statuses: HashMap::new(),
            }
        }

        fn with_status(mut self, txn_id: TransactionId, state: TransactionState) -> Self {
            self.statuses.insert(txn_id, state);
            self
        }
    }

    impl TransactionStatusLookup for MockLookup {
        fn get_status(&self, txn_id: TransactionId) -> Option<TransactionState> {
            self.statuses.get(&txn_id).copied()
        }
    }

    fn make_snapshot() -> Snapshot {
        Snapshot::new(
            TransactionId::new(10),
            TransactionId::new(5),
            TransactionId::new(15),
            vec![TransactionId::new(7), TransactionId::new(9)],
        )
    }

    // ==================== HintBits Tests ====================

    #[test]
    fn test_hint_bits_new() {
        let hints = HintBits::new();
        assert_eq!(hints.raw(), 0);
        assert!(!hints.xmin_known());
        assert!(!hints.xmax_known());
    }

    #[test]
    fn test_hint_bits_set_xmin_committed() {
        let hints = HintBits::new();
        hints.set_xmin_committed();
        assert_eq!(hints.xmin_status(), Some(true));
        assert!(hints.xmin_known());
    }

    #[test]
    fn test_hint_bits_set_xmin_aborted() {
        let hints = HintBits::new();
        hints.set_xmin_aborted();
        assert_eq!(hints.xmin_status(), Some(false));
        assert!(hints.xmin_known());
    }

    #[test]
    fn test_hint_bits_set_xmax_committed() {
        let hints = HintBits::new();
        hints.set_xmax_committed();
        assert_eq!(hints.xmax_status(), Some(true));
        assert!(hints.xmax_known());
    }

    #[test]
    fn test_hint_bits_set_xmax_aborted() {
        let hints = HintBits::new();
        hints.set_xmax_aborted();
        assert_eq!(hints.xmax_status(), Some(false));
        assert!(hints.xmax_known());
    }

    #[test]
    fn test_hint_bits_clone() {
        let hints = HintBits::new();
        hints.set_xmin_committed();
        hints.set_xmax_aborted();

        let cloned = hints.clone();
        assert_eq!(cloned.xmin_status(), Some(true));
        assert_eq!(cloned.xmax_status(), Some(false));
    }

    // ==================== TupleHeader Tests ====================

    #[test]
    fn test_tuple_header_new() {
        let header = TupleHeader::new(TransactionId::new(5));
        assert_eq!(header.xmin, TransactionId::new(5));
        assert_eq!(header.xmax, TransactionId::INVALID);
        assert!(!header.is_deleted());
    }

    #[test]
    fn test_tuple_header_with_xmax() {
        let header = TupleHeader::new(TransactionId::new(5)).with_xmax(TransactionId::new(10));
        assert_eq!(header.xmin, TransactionId::new(5));
        assert_eq!(header.xmax, TransactionId::new(10));
        assert!(header.is_deleted());
    }

    #[test]
    fn test_tuple_header_for_insert() {
        let header = TupleHeader::for_insert(TransactionId::new(5));
        assert_eq!(header.xmin, TransactionId::new(5));
        assert_eq!(header.xmax, TransactionId::INVALID);
    }

    #[test]
    fn test_tuple_header_hint_bits() {
        let header = TupleHeader::new(TransactionId::new(5));
        assert!(header.is_xmin_committed().is_none());

        header.set_xmin_committed();
        assert_eq!(header.is_xmin_committed(), Some(true));

        header.set_xmax_aborted();
        assert_eq!(header.is_xmax_committed(), Some(false));
    }

    // ==================== Visibility Enum Tests ====================

    #[test]
    fn test_visibility_enum() {
        assert!(Visibility::Visible.is_visible());
        assert!(!Visibility::Invisible.is_visible());
        assert!(!Visibility::Deleted.is_visible());
        assert!(!Visibility::MaybeVisible.is_visible());

        assert!(Visibility::MaybeVisible.needs_recheck());
        assert!(!Visibility::Visible.needs_recheck());
    }

    // ==================== VisibilityChecker Tests ====================

    #[test]
    fn test_self_created_visible() {
        let current = TransactionId::from_parts(1, 100);
        let header = TupleHeader::new(current);

        let lookup = MockLookup::new();
        let snapshot = Snapshot::empty();
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(checker.is_visible(&header));
    }

    #[test]
    fn test_self_deleted_invisible() {
        let current = TransactionId::from_parts(1, 100);
        let header = TupleHeader::new(current).with_xmax(current);

        let lookup = MockLookup::new();
        let snapshot = Snapshot::empty();
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(!checker.is_visible(&header));
    }

    #[test]
    fn test_self_created_deleted_by_other_visible() {
        let current = TransactionId::from_parts(1, 100);
        let other = TransactionId::from_parts(1, 101);
        let header = TupleHeader::new(current).with_xmax(other);

        let lookup = MockLookup::new();
        let snapshot = Snapshot::empty();
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        // Other transaction's delete is not committed, so still visible
        assert!(checker.is_visible(&header));
    }

    #[test]
    fn test_committed_visible() {
        let creator = TransactionId::from_parts(1, 50);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator);

        let lookup =
            MockLookup::new().with_status(creator, TransactionState::Committed);

        let snapshot = Snapshot::new(
            current,
            TransactionId::from_parts(1, 60),
            TransactionId::from_parts(1, 110),
            vec![],
        );
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(checker.is_visible(&header));
    }

    #[test]
    fn test_committed_before_xmin_visible() {
        let creator = TransactionId::from_parts(1, 50);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator);

        let lookup = MockLookup::new(); // No lookup needed for old transactions

        let snapshot = Snapshot::new(
            current,
            TransactionId::from_parts(1, 60), // xmin > creator
            TransactionId::from_parts(1, 110),
            vec![],
        );
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(checker.is_visible(&header));
        // Hint bit should be set
        assert_eq!(header.is_xmin_committed(), Some(true));
    }

    #[test]
    fn test_aborted_invisible() {
        let creator = TransactionId::from_parts(1, 70);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator);

        let lookup =
            MockLookup::new().with_status(creator, TransactionState::Aborted);

        let snapshot = Snapshot::new(
            current,
            TransactionId::from_parts(1, 60),
            TransactionId::from_parts(1, 110),
            vec![],
        );
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(!checker.is_visible(&header));
        // Hint bit should be set
        assert_eq!(header.is_xmin_committed(), Some(false));
    }

    #[test]
    fn test_in_progress_invisible() {
        let creator = TransactionId::from_parts(1, 70);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator);

        let lookup = MockLookup::new(); // No status = in progress

        let snapshot = Snapshot::new(
            current,
            TransactionId::from_parts(1, 60),
            TransactionId::from_parts(1, 110),
            vec![TransactionId::from_parts(1, 70)], // creator in active set
        );
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(!checker.is_visible(&header));
    }

    #[test]
    fn test_future_invisible() {
        let creator = TransactionId::from_parts(1, 120);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator);

        let lookup = MockLookup::new();

        let snapshot = Snapshot::new(
            current,
            TransactionId::from_parts(1, 60),
            TransactionId::from_parts(1, 110), // xmax < creator
            vec![],
        );
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(!checker.is_visible(&header));
    }

    #[test]
    fn test_deleted_by_committed_invisible() {
        let creator = TransactionId::from_parts(1, 50);
        let deleter = TransactionId::from_parts(1, 70);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator).with_xmax(deleter);

        let lookup = MockLookup::new()
            .with_status(creator, TransactionState::Committed)
            .with_status(deleter, TransactionState::Committed);

        let snapshot = Snapshot::new(
            current,
            TransactionId::from_parts(1, 80), // Both before xmin
            TransactionId::from_parts(1, 110),
            vec![],
        );
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(!checker.is_visible(&header));
    }

    #[test]
    fn test_deleted_by_aborted_visible() {
        let creator = TransactionId::from_parts(1, 50);
        let deleter = TransactionId::from_parts(1, 70);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator).with_xmax(deleter);

        let lookup = MockLookup::new()
            .with_status(creator, TransactionState::Committed)
            .with_status(deleter, TransactionState::Aborted);

        let snapshot = Snapshot::new(
            current,
            TransactionId::from_parts(1, 60),
            TransactionId::from_parts(1, 110),
            vec![],
        );
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(checker.is_visible(&header));
        assert_eq!(header.is_xmax_committed(), Some(false));
    }

    #[test]
    fn test_deleted_by_in_progress_visible() {
        let creator = TransactionId::from_parts(1, 50);
        let deleter = TransactionId::from_parts(1, 80);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator).with_xmax(deleter);

        let lookup =
            MockLookup::new().with_status(creator, TransactionState::Committed);

        let snapshot = Snapshot::new(
            current,
            TransactionId::from_parts(1, 60),
            TransactionId::from_parts(1, 110),
            vec![TransactionId::from_parts(1, 80)], // deleter in active set
        );
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(checker.is_visible(&header));
    }

    #[test]
    fn test_hint_bits_caching() {
        let creator = TransactionId::from_parts(1, 50);
        let header = TupleHeader::new(creator);

        assert!(header.is_xmin_committed().is_none());

        header.set_xmin_committed();
        assert_eq!(header.is_xmin_committed(), Some(true));

        header.set_xmax_aborted();
        assert_eq!(header.is_xmax_committed(), Some(false));
    }

    // ==================== ReadCommittedChecker Tests ====================

    #[test]
    fn test_read_committed_self_visible() {
        let current = TransactionId::from_parts(1, 100);
        let header = TupleHeader::new(current);

        let lookup = MockLookup::new();
        let checker = ReadCommittedChecker::new(current, &lookup);

        assert!(checker.is_visible(&header));
    }

    #[test]
    fn test_read_committed_self_deleted_invisible() {
        let current = TransactionId::from_parts(1, 100);
        let header = TupleHeader::new(current).with_xmax(current);

        let lookup = MockLookup::new();
        let checker = ReadCommittedChecker::new(current, &lookup);

        assert!(!checker.is_visible(&header));
    }

    #[test]
    fn test_read_committed_committed_visible() {
        let creator = TransactionId::from_parts(1, 50);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator);

        let lookup =
            MockLookup::new().with_status(creator, TransactionState::Committed);
        let checker = ReadCommittedChecker::new(current, &lookup);

        assert!(checker.is_visible(&header));
    }

    #[test]
    fn test_read_committed_uncommitted_invisible() {
        let creator = TransactionId::from_parts(1, 50);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator);

        let lookup =
            MockLookup::new().with_status(creator, TransactionState::Active);
        let checker = ReadCommittedChecker::new(current, &lookup);

        assert!(!checker.is_visible(&header));
    }

    #[test]
    fn test_read_committed_deleted_invisible() {
        let creator = TransactionId::from_parts(1, 50);
        let deleter = TransactionId::from_parts(1, 70);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator).with_xmax(deleter);

        let lookup = MockLookup::new()
            .with_status(creator, TransactionState::Committed)
            .with_status(deleter, TransactionState::Committed);
        let checker = ReadCommittedChecker::new(current, &lookup);

        assert!(!checker.is_visible(&header));
    }

    #[test]
    fn test_read_committed_delete_not_committed_visible() {
        let creator = TransactionId::from_parts(1, 50);
        let deleter = TransactionId::from_parts(1, 70);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator).with_xmax(deleter);

        let lookup = MockLookup::new()
            .with_status(creator, TransactionState::Committed)
            .with_status(deleter, TransactionState::Active);
        let checker = ReadCommittedChecker::new(current, &lookup);

        assert!(checker.is_visible(&header));
    }

    // ==================== Simple check_visibility Tests ====================

    #[test]
    fn test_check_visibility_invalid_xmin() {
        let snapshot = make_snapshot();
        let header = TupleHeader::with_xmin_xmax(TransactionId::INVALID, TransactionId::INVALID);
        assert_eq!(check_visibility(&header, &snapshot), Visibility::Invisible);
    }

    #[test]
    fn test_check_visibility_frozen() {
        let snapshot = make_snapshot();
        let header = TupleHeader::new(TransactionId::FROZEN);
        assert_eq!(check_visibility(&header, &snapshot), Visibility::Visible);
    }

    #[test]
    fn test_check_visibility_visible() {
        let snapshot = make_snapshot();
        // Transaction 3 is before xmin, so committed and visible
        let header = TupleHeader::for_insert(TransactionId::new(3));
        assert_eq!(check_visibility(&header, &snapshot), Visibility::Visible);
    }

    #[test]
    fn test_check_visibility_invisible_future() {
        let snapshot = make_snapshot();
        // Transaction 20 is after xmax, so not visible
        let header = TupleHeader::for_insert(TransactionId::new(20));
        assert_eq!(check_visibility(&header, &snapshot), Visibility::Invisible);
    }

    #[test]
    fn test_check_visibility_invisible_in_progress() {
        let snapshot = make_snapshot();
        // Transaction 7 is in xip, so in-progress and not visible
        let header = TupleHeader::for_insert(TransactionId::new(7));
        assert_eq!(check_visibility(&header, &snapshot), Visibility::Invisible);
    }

    #[test]
    fn test_check_visibility_deleted() {
        let snapshot = make_snapshot();
        // Created by committed transaction, deleted by committed transaction
        let header = TupleHeader::with_xmin_xmax(TransactionId::new(3), TransactionId::new(4));
        assert_eq!(check_visibility(&header, &snapshot), Visibility::Deleted);
    }

    #[test]
    fn test_check_visibility_deleted_not_visible() {
        let snapshot = make_snapshot();
        // Created by committed transaction, deleted by in-progress transaction
        let header = TupleHeader::with_xmin_xmax(TransactionId::new(3), TransactionId::new(7));
        // xmax is in-progress, so deletion not visible yet
        assert_eq!(check_visibility(&header, &snapshot), Visibility::Visible);
    }
}
