//! Analysis phase for recovery.
//!
//! The analysis phase scans the WAL to identify:
//! - Committed transactions (need redo)
//! - Active/incomplete transactions (need undo)
//! - Last checkpoint position

use std::collections::{HashMap, HashSet};

use crate::id::TransactionId;
use crate::wal::entry::{WalEntry, WalEntryType, WalSequenceNumber};

/// Result of the analysis phase.
#[derive(Debug)]
pub struct AnalysisResult {
    /// Transaction IDs that were committed.
    pub committed: HashSet<TransactionId>,
    /// Transaction IDs that were explicitly aborted.
    pub aborted: HashSet<TransactionId>,
    /// Active (uncommitted) transactions and their entries.
    pub active: HashMap<TransactionId, Vec<WalEntry>>,
    /// All data modification entries (for redo).
    pub data_entries: Vec<WalEntry>,
    /// Last LSN processed.
    pub last_lsn: WalSequenceNumber,
    /// Last checkpoint LSN found.
    pub last_checkpoint_lsn: Option<WalSequenceNumber>,
    /// Total entries scanned.
    pub entries_scanned: usize,
}

impl AnalysisResult {
    /// Create a new empty analysis result.
    pub fn new() -> Self {
        Self {
            committed: HashSet::new(),
            aborted: HashSet::new(),
            active: HashMap::new(),
            data_entries: Vec::new(),
            last_lsn: WalSequenceNumber::ZERO,
            last_checkpoint_lsn: None,
            entries_scanned: 0,
        }
    }

    /// Process a WAL entry during analysis.
    pub fn process_entry(&mut self, entry: WalEntry) {
        self.entries_scanned += 1;
        self.last_lsn = entry.header.lsn;

        match entry.header.entry_type {
            WalEntryType::Begin => {
                let txn_id = entry.header.txn_id;
                self.active.insert(txn_id, vec![entry]);
            }
            WalEntryType::Commit => {
                let txn_id = entry.header.txn_id;
                self.committed.insert(txn_id);
                self.active.remove(&txn_id);
            }
            WalEntryType::Abort => {
                let txn_id = entry.header.txn_id;
                self.aborted.insert(txn_id);
                self.active.remove(&txn_id);
            }
            WalEntryType::Insert | WalEntryType::Update | WalEntryType::Delete => {
                let txn_id = entry.header.txn_id;
                if let Some(entries) = self.active.get_mut(&txn_id) {
                    entries.push(entry.clone());
                }
                self.data_entries.push(entry);
            }
            WalEntryType::Checkpoint => {
                self.last_checkpoint_lsn = Some(entry.header.lsn);
            }
        }
    }

    /// Check if a transaction is committed.
    pub fn is_committed(&self, txn_id: TransactionId) -> bool {
        self.committed.contains(&txn_id)
    }

    /// Check if a transaction needs redo (committed but might not be applied).
    pub fn needs_redo(&self, txn_id: TransactionId) -> bool {
        self.committed.contains(&txn_id)
    }

    /// Check if a transaction needs undo (started but not committed/aborted).
    pub fn needs_undo(&self, txn_id: TransactionId) -> bool {
        self.active.contains_key(&txn_id)
    }

    /// Get number of transactions that need redo.
    pub fn redo_count(&self) -> usize {
        self.committed.len()
    }

    /// Get number of transactions that need undo.
    pub fn undo_count(&self) -> usize {
        self.active.len()
    }

    /// Get entries for an active transaction (for undo).
    pub fn get_active_entries(&self, txn_id: TransactionId) -> Option<&Vec<WalEntry>> {
        self.active.get(&txn_id)
    }

    /// Get all data entries for committed transactions (for redo).
    pub fn committed_data_entries(&self) -> impl Iterator<Item = &WalEntry> {
        self.data_entries
            .iter()
            .filter(|e| self.committed.contains(&e.header.txn_id))
    }
}

impl Default for AnalysisResult {
    fn default() -> Self {
        Self::new()
    }
}

/// Checkpoint information found during analysis.
#[derive(Debug, Clone)]
pub struct CheckpointInfo {
    /// LSN of the checkpoint.
    pub lsn: WalSequenceNumber,
    /// Timestamp of the checkpoint.
    pub timestamp: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_begin_entry(lsn: u64, txn_id: u64) -> WalEntry {
        WalEntry::transaction_control(
            WalSequenceNumber::new(lsn),
            1000,
            TransactionId::new(txn_id),
            WalEntryType::Begin,
        )
    }

    fn make_commit_entry(lsn: u64, txn_id: u64) -> WalEntry {
        WalEntry::transaction_control(
            WalSequenceNumber::new(lsn),
            1000,
            TransactionId::new(txn_id),
            WalEntryType::Commit,
        )
    }

    fn make_abort_entry(lsn: u64, txn_id: u64) -> WalEntry {
        WalEntry::transaction_control(
            WalSequenceNumber::new(lsn),
            1000,
            TransactionId::new(txn_id),
            WalEntryType::Abort,
        )
    }

    fn make_insert_entry(lsn: u64, txn_id: u64) -> WalEntry {
        WalEntry::new(
            WalSequenceNumber::new(lsn),
            1000,
            TransactionId::new(txn_id),
            WalEntryType::Insert,
            0,
            vec![1, 2, 3],
            vec![4, 5, 6],
        )
    }

    fn make_checkpoint_entry(lsn: u64) -> WalEntry {
        WalEntry::checkpoint(WalSequenceNumber::new(lsn), 1000)
    }

    #[test]
    fn test_analysis_result_new() {
        let result = AnalysisResult::new();
        assert!(result.committed.is_empty());
        assert!(result.aborted.is_empty());
        assert!(result.active.is_empty());
        assert!(result.data_entries.is_empty());
        assert_eq!(result.last_lsn, WalSequenceNumber::ZERO);
        assert!(result.last_checkpoint_lsn.is_none());
        assert_eq!(result.entries_scanned, 0);
    }

    #[test]
    fn test_analysis_result_process_begin() {
        let mut result = AnalysisResult::new();
        result.process_entry(make_begin_entry(1, 100));

        assert!(result.active.contains_key(&TransactionId::new(100)));
        assert_eq!(result.active.len(), 1);
        assert_eq!(result.last_lsn, WalSequenceNumber::new(1));
    }

    #[test]
    fn test_analysis_result_process_commit() {
        let mut result = AnalysisResult::new();
        result.process_entry(make_begin_entry(1, 100));
        result.process_entry(make_commit_entry(2, 100));

        assert!(result.committed.contains(&TransactionId::new(100)));
        assert!(!result.active.contains_key(&TransactionId::new(100)));
        assert_eq!(result.last_lsn, WalSequenceNumber::new(2));
    }

    #[test]
    fn test_analysis_result_process_abort() {
        let mut result = AnalysisResult::new();
        result.process_entry(make_begin_entry(1, 100));
        result.process_entry(make_abort_entry(2, 100));

        assert!(result.aborted.contains(&TransactionId::new(100)));
        assert!(!result.active.contains_key(&TransactionId::new(100)));
    }

    #[test]
    fn test_analysis_result_process_insert() {
        let mut result = AnalysisResult::new();
        result.process_entry(make_begin_entry(1, 100));
        result.process_entry(make_insert_entry(2, 100));

        assert_eq!(result.data_entries.len(), 1);
        let active_entries = result.get_active_entries(TransactionId::new(100)).unwrap();
        assert_eq!(active_entries.len(), 2);
    }

    #[test]
    fn test_analysis_result_process_checkpoint() {
        let mut result = AnalysisResult::new();
        result.process_entry(make_checkpoint_entry(50));

        assert_eq!(result.last_checkpoint_lsn, Some(WalSequenceNumber::new(50)));
    }

    #[test]
    fn test_analysis_result_is_committed() {
        let mut result = AnalysisResult::new();
        result.process_entry(make_begin_entry(1, 100));
        result.process_entry(make_commit_entry(2, 100));

        assert!(result.is_committed(TransactionId::new(100)));
        assert!(!result.is_committed(TransactionId::new(200)));
    }

    #[test]
    fn test_analysis_result_needs_redo_undo() {
        let mut result = AnalysisResult::new();
        result.process_entry(make_begin_entry(1, 100));
        result.process_entry(make_commit_entry(2, 100));
        result.process_entry(make_begin_entry(3, 200));

        assert!(result.needs_redo(TransactionId::new(100)));
        assert!(!result.needs_redo(TransactionId::new(200)));
        assert!(!result.needs_undo(TransactionId::new(100)));
        assert!(result.needs_undo(TransactionId::new(200)));
    }

    #[test]
    fn test_analysis_result_redo_undo_counts() {
        let mut result = AnalysisResult::new();
        result.process_entry(make_begin_entry(1, 100));
        result.process_entry(make_commit_entry(2, 100));
        result.process_entry(make_begin_entry(3, 200));
        result.process_entry(make_begin_entry(4, 300));

        assert_eq!(result.redo_count(), 1);
        assert_eq!(result.undo_count(), 2);
    }

    #[test]
    fn test_analysis_result_committed_data_entries() {
        let mut result = AnalysisResult::new();
        result.process_entry(make_begin_entry(1, 100));
        result.process_entry(make_insert_entry(2, 100));
        result.process_entry(make_commit_entry(3, 100));
        result.process_entry(make_begin_entry(4, 200));
        result.process_entry(make_insert_entry(5, 200));

        let committed: Vec<_> = result.committed_data_entries().collect();
        assert_eq!(committed.len(), 1);
        assert_eq!(committed[0].header.txn_id, TransactionId::new(100));
    }

    #[test]
    fn test_analysis_result_entries_scanned() {
        let mut result = AnalysisResult::new();
        result.process_entry(make_begin_entry(1, 100));
        result.process_entry(make_insert_entry(2, 100));
        result.process_entry(make_commit_entry(3, 100));

        assert_eq!(result.entries_scanned, 3);
    }
}
