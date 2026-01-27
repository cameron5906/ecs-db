//! Visibility checking for tuple versions.
//!
//! This module provides visibility checks for MVCC tuple versions,
//! determining which versions are visible to a given transaction.

use crate::id::TransactionId;
use crate::snapshot::Snapshot;

/// Visibility status of a tuple version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    /// Tuple is visible to the checking transaction.
    Visible,
    /// Tuple is not visible (created by uncommitted or future transaction).
    Invisible,
    /// Tuple is deleted (xmax is set and committed).
    Deleted,
    /// Visibility cannot be determined (need to check commit status).
    Unknown,
}

/// Hint bits for tuple visibility optimization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HintBits {
    /// xmin is known to be committed.
    pub xmin_committed: bool,
    /// xmin is known to be aborted.
    pub xmin_aborted: bool,
    /// xmax is known to be committed.
    pub xmax_committed: bool,
    /// xmax is known to be aborted.
    pub xmax_aborted: bool,
}

impl HintBits {
    /// Create new hint bits with no information.
    pub fn new() -> Self {
        Self::default()
    }

    /// Check if xmin status is known.
    pub fn xmin_known(&self) -> bool {
        self.xmin_committed || self.xmin_aborted
    }

    /// Check if xmax status is known.
    pub fn xmax_known(&self) -> bool {
        self.xmax_committed || self.xmax_aborted
    }
}

/// Tuple header for visibility information.
///
/// This contains the minimal information needed for visibility checks.
#[derive(Debug, Clone)]
pub struct TupleHeader {
    /// Transaction that created this tuple version.
    pub xmin: TransactionId,
    /// Transaction that deleted this tuple version (or INVALID if not deleted).
    pub xmax: TransactionId,
    /// Hint bits for fast visibility checking.
    pub hints: HintBits,
}

impl TupleHeader {
    /// Create a new tuple header.
    pub fn new(xmin: TransactionId, xmax: TransactionId) -> Self {
        Self {
            xmin,
            xmax,
            hints: HintBits::new(),
        }
    }

    /// Create a tuple header for a newly inserted tuple.
    pub fn for_insert(xmin: TransactionId) -> Self {
        Self::new(xmin, TransactionId::INVALID)
    }
}

/// Check visibility of a tuple version against a snapshot.
///
/// This is a stub implementation that will be expanded in future tickets.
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

    fn make_snapshot() -> Snapshot {
        Snapshot::new(
            TransactionId::new(10),
            TransactionId::new(5),
            TransactionId::new(15),
            vec![TransactionId::new(7), TransactionId::new(9)],
        )
    }

    #[test]
    fn test_visibility_enum() {
        assert_ne!(Visibility::Visible, Visibility::Invisible);
        assert_ne!(Visibility::Visible, Visibility::Deleted);
        assert_ne!(Visibility::Visible, Visibility::Unknown);
    }

    #[test]
    fn test_hint_bits_new() {
        let hints = HintBits::new();
        assert!(!hints.xmin_committed);
        assert!(!hints.xmin_aborted);
        assert!(!hints.xmax_committed);
        assert!(!hints.xmax_aborted);
    }

    #[test]
    fn test_hint_bits_known() {
        let mut hints = HintBits::new();
        assert!(!hints.xmin_known());
        assert!(!hints.xmax_known());

        hints.xmin_committed = true;
        assert!(hints.xmin_known());

        hints.xmax_aborted = true;
        assert!(hints.xmax_known());
    }

    #[test]
    fn test_tuple_header_new() {
        let header = TupleHeader::new(TransactionId::new(5), TransactionId::new(10));
        assert_eq!(header.xmin, TransactionId::new(5));
        assert_eq!(header.xmax, TransactionId::new(10));
    }

    #[test]
    fn test_tuple_header_for_insert() {
        let header = TupleHeader::for_insert(TransactionId::new(5));
        assert_eq!(header.xmin, TransactionId::new(5));
        assert_eq!(header.xmax, TransactionId::INVALID);
    }

    #[test]
    fn test_check_visibility_invalid_xmin() {
        let snapshot = make_snapshot();
        let header = TupleHeader::new(TransactionId::INVALID, TransactionId::INVALID);
        assert_eq!(check_visibility(&header, &snapshot), Visibility::Invisible);
    }

    #[test]
    fn test_check_visibility_frozen() {
        let snapshot = make_snapshot();
        let header = TupleHeader::new(TransactionId::FROZEN, TransactionId::INVALID);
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
        let header = TupleHeader::new(TransactionId::new(3), TransactionId::new(4));
        assert_eq!(check_visibility(&header, &snapshot), Visibility::Deleted);
    }

    #[test]
    fn test_check_visibility_deleted_not_visible() {
        let snapshot = make_snapshot();
        // Created by committed transaction, deleted by in-progress transaction
        let header = TupleHeader::new(TransactionId::new(3), TransactionId::new(7));
        // xmax is in-progress, so deletion not visible yet
        assert_eq!(check_visibility(&header, &snapshot), Visibility::Visible);
    }
}
