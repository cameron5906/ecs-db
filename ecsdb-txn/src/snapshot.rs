//! Snapshot types for MVCC visibility.
//!
//! This module defines the `Snapshot` type that captures a point-in-time
//! view of transaction state for visibility checks.

use crate::id::TransactionId;

/// A snapshot of the transaction state at a point in time.
///
/// Snapshots are used for MVCC visibility checks to determine which
/// tuple versions are visible to a transaction.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// The transaction ID that created this snapshot.
    xid: TransactionId,
    /// The minimum transaction ID that was active when snapshot was taken.
    xmin: TransactionId,
    /// The first transaction ID that was not yet assigned when snapshot was taken.
    xmax: TransactionId,
    /// Transaction IDs that were in-progress when snapshot was taken.
    xip: Vec<TransactionId>,
}

impl Snapshot {
    /// Create a new snapshot.
    pub fn new(
        xid: TransactionId,
        xmin: TransactionId,
        xmax: TransactionId,
        xip: Vec<TransactionId>,
    ) -> Self {
        Self {
            xid,
            xmin,
            xmax,
            xip,
        }
    }

    /// Get the transaction ID that created this snapshot.
    pub fn xid(&self) -> TransactionId {
        self.xid
    }

    /// Get the minimum active transaction ID when snapshot was taken.
    pub fn xmin(&self) -> TransactionId {
        self.xmin
    }

    /// Get the first unassigned transaction ID when snapshot was taken.
    pub fn xmax(&self) -> TransactionId {
        self.xmax
    }

    /// Get the in-progress transaction IDs when snapshot was taken.
    pub fn xip(&self) -> &[TransactionId] {
        &self.xip
    }

    /// Check if a transaction ID was in-progress when snapshot was taken.
    pub fn is_in_progress(&self, txid: TransactionId) -> bool {
        self.xip.binary_search(&txid).is_ok()
    }

    /// Check if a transaction ID is visible according to this snapshot.
    ///
    /// A transaction is visible if:
    /// - It committed before xmin (definitely committed)
    /// - It is the snapshot's own transaction
    /// - It committed and is not in the xip list
    pub fn is_visible(&self, txid: TransactionId) -> bool {
        // Own transaction is always visible
        if txid == self.xid {
            return true;
        }

        // Transactions before xmin are definitely committed and visible
        if txid.precedes(self.xmin) {
            return true;
        }

        // Transactions at or after xmax were not started yet
        if !txid.precedes(self.xmax) {
            return false;
        }

        // Check if transaction was in-progress when snapshot was taken
        !self.is_in_progress(txid)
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
        assert_eq!(snapshot.xip().len(), 2);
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
}
