//! Recovery manager implementation.
//!
//! The RecoveryManager orchestrates the three-phase recovery process:
//! 1. **Analysis**: Scan WAL to identify committed and active transactions
//! 2. **Redo**: Replay operations from committed transactions
//! 3. **Undo**: Roll back operations from incomplete transactions

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use uuid::Uuid;

use crate::id::TransactionId;
use crate::wal::entry::{WalEntry, WalEntryType, WalSequenceNumber};
use crate::wal::reader::WalReader;

use super::analysis::AnalysisResult;
use super::config::RecoveryConfig;
use super::error::{RecoveryError, RecoveryResult};
use super::progress::{RecoveryPhase, RecoveryProgress, RecoveryProgressCallback};
use super::stats::{RecoveryStats, RecoveryStatsSnapshot};

/// Trait for applying recovered operations to storage.
///
/// Implementations provide the actual storage operations for redo/undo.
pub trait RecoveryTarget: Send + Sync {
    /// Apply an insert operation.
    fn apply_insert(&self, entity_id: Uuid, component: &str, data: &[u8]) -> RecoveryResult<()>;

    /// Apply an update operation.
    fn apply_update(&self, entity_id: Uuid, component: &str, data: &[u8]) -> RecoveryResult<()>;

    /// Apply a delete operation.
    fn apply_delete(&self, entity_id: Uuid, component: &str) -> RecoveryResult<()>;

    /// Mark a transaction as committed (for state recovery).
    fn mark_committed(&self, txn_id: TransactionId) -> RecoveryResult<()>;

    /// Mark a transaction as aborted (for state recovery).
    fn mark_aborted(&self, txn_id: TransactionId) -> RecoveryResult<()>;

    /// Flush all pending operations.
    fn flush(&self) -> RecoveryResult<()>;
}

/// No-op recovery target for testing or dry-run recovery.
pub struct NoOpRecoveryTarget;

impl RecoveryTarget for NoOpRecoveryTarget {
    fn apply_insert(&self, _entity_id: Uuid, _component: &str, _data: &[u8]) -> RecoveryResult<()> {
        Ok(())
    }

    fn apply_update(&self, _entity_id: Uuid, _component: &str, _data: &[u8]) -> RecoveryResult<()> {
        Ok(())
    }

    fn apply_delete(&self, _entity_id: Uuid, _component: &str) -> RecoveryResult<()> {
        Ok(())
    }

    fn mark_committed(&self, _txn_id: TransactionId) -> RecoveryResult<()> {
        Ok(())
    }

    fn mark_aborted(&self, _txn_id: TransactionId) -> RecoveryResult<()> {
        Ok(())
    }

    fn flush(&self) -> RecoveryResult<()> {
        Ok(())
    }
}

/// Transaction recovery manager.
///
/// Implements the ARIES-style recovery protocol with three phases:
/// - Analysis: Determine what needs to be redone/undone
/// - Redo: Replay committed transactions
/// - Undo: Roll back incomplete transactions
pub struct RecoveryManager<T: RecoveryTarget> {
    config: RecoveryConfig,
    target: Arc<T>,
    progress_callback: Option<Box<dyn RecoveryProgressCallback>>,
    stats: RecoveryStats,
}

impl<T: RecoveryTarget> RecoveryManager<T> {
    /// Create a new recovery manager.
    pub fn new(config: RecoveryConfig, target: Arc<T>) -> Self {
        Self {
            config,
            target,
            progress_callback: None,
            stats: RecoveryStats::new(),
        }
    }

    /// Set a progress callback.
    pub fn with_progress_callback(
        mut self,
        callback: Box<dyn RecoveryProgressCallback>,
    ) -> Self {
        self.progress_callback = Some(callback);
        self
    }

    /// Get recovery statistics.
    pub fn stats(&self) -> &RecoveryStats {
        &self.stats
    }

    /// Perform full recovery from WAL.
    pub fn recover(&self, wal_dir: impl AsRef<Path>) -> RecoveryResult<RecoveryStatsSnapshot> {
        let start = Instant::now();

        self.report_progress(RecoveryProgress::new(
            RecoveryPhase::Scanning,
            WalSequenceNumber::ZERO,
        ));

        let reader = WalReader::new(wal_dir.as_ref())?;

        let analysis_start = Instant::now();
        let analysis = self.analysis_phase(reader)?;
        self.stats
            .analysis_time_ms
            .store(analysis_start.elapsed().as_millis() as u64, Ordering::Relaxed);

        let redo_start = Instant::now();
        self.redo_phase(&analysis)?;
        self.stats
            .redo_time_ms
            .store(redo_start.elapsed().as_millis() as u64, Ordering::Relaxed);

        let undo_start = Instant::now();
        self.undo_phase(&analysis)?;
        self.stats
            .undo_time_ms
            .store(undo_start.elapsed().as_millis() as u64, Ordering::Relaxed);

        self.target.flush()?;

        self.stats
            .total_time_ms
            .store(start.elapsed().as_millis() as u64, Ordering::Relaxed);

        self.report_progress(RecoveryProgress {
            phase: RecoveryPhase::Complete,
            entries_processed: analysis.entries_scanned,
            entries_total: Some(analysis.entries_scanned),
            current_lsn: analysis.last_lsn,
            active_transactions: 0,
            committed_transactions: analysis.committed.len(),
        });

        Ok(self.stats.snapshot())
    }

    /// Perform analysis-only (dry run) recovery.
    pub fn analyze(&self, wal_dir: impl AsRef<Path>) -> RecoveryResult<AnalysisResult> {
        let reader = WalReader::new(wal_dir.as_ref())?;
        self.analysis_phase(reader)
    }

    /// Analysis phase - scan WAL to identify transactions.
    fn analysis_phase(&self, mut reader: WalReader) -> RecoveryResult<AnalysisResult> {
        let mut result = AnalysisResult::new();

        self.report_progress(RecoveryProgress {
            phase: RecoveryPhase::Analysis,
            entries_processed: 0,
            entries_total: None,
            current_lsn: WalSequenceNumber::ZERO,
            active_transactions: 0,
            committed_transactions: 0,
        });

        let mut entries_processed = 0;

        while let Some(entry_result) = reader.read_next()? {
            let entry = if self.config.verify_checksums {
                if !entry_result.verify_checksum() {
                    if self.config.skip_corrupted {
                        self.stats.record_corrupted_entry();
                        continue;
                    }
                    return Err(RecoveryError::ChecksumMismatch(entry_result.header.lsn));
                }
                entry_result
            } else {
                entry_result
            };

            if let Some(max_lsn) = self.config.recover_to {
                if entry.header.lsn > max_lsn {
                    break;
                }
            }

            if let Some(max) = self.config.max_entries {
                if entries_processed >= max {
                    break;
                }
            }

            result.process_entry(entry);
            self.stats.record_entry_read();
            entries_processed += 1;

            if entries_processed % self.config.progress_interval == 0 {
                self.report_progress(RecoveryProgress {
                    phase: RecoveryPhase::Analysis,
                    entries_processed,
                    entries_total: None,
                    current_lsn: result.last_lsn,
                    active_transactions: result.active.len(),
                    committed_transactions: result.committed.len(),
                });
            }
        }

        Ok(result)
    }

    /// Redo phase - replay committed transactions.
    fn redo_phase(&self, analysis: &AnalysisResult) -> RecoveryResult<()> {
        self.report_progress(RecoveryProgress {
            phase: RecoveryPhase::Redo,
            entries_processed: 0,
            entries_total: Some(analysis.data_entries.len()),
            current_lsn: WalSequenceNumber::ZERO,
            active_transactions: 0,
            committed_transactions: analysis.committed.len(),
        });

        for txn_id in &analysis.committed {
            self.target.mark_committed(*txn_id)?;
            self.stats.record_transaction_recovered();
        }

        let mut entries_applied = 0;

        for entry in analysis.committed_data_entries() {
            self.apply_entry_redo(entry)?;
            self.stats.record_entry_applied();
            entries_applied += 1;

            if entries_applied % self.config.progress_interval == 0 {
                self.report_progress(RecoveryProgress {
                    phase: RecoveryPhase::Redo,
                    entries_processed: entries_applied,
                    entries_total: Some(analysis.data_entries.len()),
                    current_lsn: entry.header.lsn,
                    active_transactions: 0,
                    committed_transactions: analysis.committed.len(),
                });
            }
        }

        Ok(())
    }

    /// Apply a single entry during redo.
    fn apply_entry_redo(&self, entry: &WalEntry) -> RecoveryResult<()> {
        let (entity_id, component) = Self::parse_key(&entry.key)?;

        match entry.header.entry_type {
            WalEntryType::Insert => {
                self.target.apply_insert(entity_id, &component, &entry.value)?;
            }
            WalEntryType::Update => {
                let (_, new_data) = Self::parse_update_value(&entry.value)?;
                self.target.apply_update(entity_id, &component, new_data)?;
            }
            WalEntryType::Delete => {
                self.target.apply_delete(entity_id, &component)?;
            }
            _ => {}
        }

        Ok(())
    }

    /// Undo phase - roll back incomplete transactions.
    fn undo_phase(&self, analysis: &AnalysisResult) -> RecoveryResult<()> {
        self.report_progress(RecoveryProgress {
            phase: RecoveryPhase::Undo,
            entries_processed: 0,
            entries_total: Some(analysis.active.len()),
            current_lsn: WalSequenceNumber::ZERO,
            active_transactions: analysis.active.len(),
            committed_transactions: analysis.committed.len(),
        });

        let mut txns_undone = 0;

        for (txn_id, entries) in &analysis.active {
            for entry in entries.iter().rev() {
                self.apply_entry_undo(entry)?;
            }

            self.target.mark_aborted(*txn_id)?;
            self.stats.record_transaction_rolled_back();
            txns_undone += 1;

            if txns_undone % self.config.progress_interval == 0 {
                self.report_progress(RecoveryProgress {
                    phase: RecoveryPhase::Undo,
                    entries_processed: txns_undone,
                    entries_total: Some(analysis.active.len()),
                    current_lsn: WalSequenceNumber::ZERO,
                    active_transactions: analysis.active.len() - txns_undone,
                    committed_transactions: analysis.committed.len(),
                });
            }
        }

        Ok(())
    }

    /// Apply a single entry during undo (reverse the operation).
    fn apply_entry_undo(&self, entry: &WalEntry) -> RecoveryResult<()> {
        let (entity_id, component) = Self::parse_key(&entry.key)?;

        match entry.header.entry_type {
            WalEntryType::Insert => {
                let _ = self.target.apply_delete(entity_id, &component);
            }
            WalEntryType::Update => {
                let (old_data, _) = Self::parse_update_value(&entry.value)?;
                let _ = self.target.apply_update(entity_id, &component, old_data);
            }
            WalEntryType::Delete => {
                let _ = self.target.apply_insert(entity_id, &component, &entry.value);
            }
            _ => {}
        }

        Ok(())
    }

    /// Parse entity ID and component from a key.
    fn parse_key(key: &[u8]) -> RecoveryResult<(Uuid, String)> {
        if key.len() < 17 {
            return Ok((Uuid::nil(), String::new()));
        }

        let entity_bytes: [u8; 16] = key[..16]
            .try_into()
            .map_err(|_| RecoveryError::InconsistentState("invalid entity ID".to_string()))?;
        let entity_id = Uuid::from_bytes(entity_bytes);

        let component = if key.len() > 17 {
            String::from_utf8_lossy(&key[17..]).to_string()
        } else {
            String::new()
        };

        Ok((entity_id, component))
    }

    /// Parse old and new data from an update value.
    fn parse_update_value(value: &[u8]) -> RecoveryResult<(&[u8], &[u8])> {
        if value.len() < 4 {
            return Ok((&[], &[]));
        }

        let old_len = u32::from_le_bytes(
            value[..4]
                .try_into()
                .map_err(|_| RecoveryError::InconsistentState("invalid update value".to_string()))?,
        ) as usize;

        if value.len() < 4 + old_len {
            return Err(RecoveryError::InconsistentState(
                "update value too short".to_string(),
            ));
        }

        let old_data = &value[4..4 + old_len];
        let new_data = &value[4 + old_len..];

        Ok((old_data, new_data))
    }

    /// Report progress to callback.
    fn report_progress(&self, progress: RecoveryProgress) {
        if let Some(ref callback) = self.progress_callback {
            callback.on_progress(&progress);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wal::{WalConfig, WalSyncMode, WalWriter};
    use parking_lot::Mutex;
    use tempfile::TempDir;

    struct MockRecoveryTarget {
        inserts: Mutex<Vec<(Uuid, String, Vec<u8>)>>,
        updates: Mutex<Vec<(Uuid, String, Vec<u8>)>>,
        deletes: Mutex<Vec<(Uuid, String)>>,
        committed: Mutex<Vec<TransactionId>>,
        aborted: Mutex<Vec<TransactionId>>,
    }

    impl MockRecoveryTarget {
        fn new() -> Self {
            Self {
                inserts: Mutex::new(Vec::new()),
                updates: Mutex::new(Vec::new()),
                deletes: Mutex::new(Vec::new()),
                committed: Mutex::new(Vec::new()),
                aborted: Mutex::new(Vec::new()),
            }
        }
    }

    impl RecoveryTarget for MockRecoveryTarget {
        fn apply_insert(&self, entity_id: Uuid, component: &str, data: &[u8]) -> RecoveryResult<()> {
            self.inserts
                .lock()
                .push((entity_id, component.to_string(), data.to_vec()));
            Ok(())
        }

        fn apply_update(&self, entity_id: Uuid, component: &str, data: &[u8]) -> RecoveryResult<()> {
            self.updates
                .lock()
                .push((entity_id, component.to_string(), data.to_vec()));
            Ok(())
        }

        fn apply_delete(&self, entity_id: Uuid, component: &str) -> RecoveryResult<()> {
            self.deletes.lock().push((entity_id, component.to_string()));
            Ok(())
        }

        fn mark_committed(&self, txn_id: TransactionId) -> RecoveryResult<()> {
            self.committed.lock().push(txn_id);
            Ok(())
        }

        fn mark_aborted(&self, txn_id: TransactionId) -> RecoveryResult<()> {
            self.aborted.lock().push(txn_id);
            Ok(())
        }

        fn flush(&self) -> RecoveryResult<()> {
            Ok(())
        }
    }

    fn create_test_wal(dir: &Path) -> WalWriter {
        let config = WalConfig::for_testing(dir).sync_mode(WalSyncMode::Sync);
        WalWriter::new(config).unwrap()
    }

    #[test]
    fn test_recovery_manager_new() {
        let target = Arc::new(NoOpRecoveryTarget);
        let config = RecoveryConfig::default();
        let manager = RecoveryManager::new(config, target);
        assert_eq!(manager.stats().snapshot().wal_entries_read, 0);
    }

    #[test]
    fn test_recovery_manager_empty_wal() {
        let dir = TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path()).unwrap();

        let target = Arc::new(MockRecoveryTarget::new());
        let config = RecoveryConfig::for_testing();
        let manager = RecoveryManager::new(config, target.clone());

        let stats = manager.recover(dir.path()).unwrap();

        assert_eq!(stats.transactions_recovered, 0);
        assert_eq!(stats.transactions_rolled_back, 0);
        assert!(target.committed.lock().is_empty());
    }

    #[test]
    fn test_recovery_committed_transaction() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn_id = TransactionId::new(1);
        let entity_id = Uuid::new_v4();
        writer.write_begin(txn_id).unwrap();
        writer.write_insert(txn_id, entity_id, "Position", b"data").unwrap();
        writer.write_commit(txn_id).unwrap();

        drop(writer);

        let target = Arc::new(MockRecoveryTarget::new());
        let config = RecoveryConfig::for_testing();
        let manager = RecoveryManager::new(config, target.clone());

        let stats = manager.recover(dir.path()).unwrap();

        assert_eq!(stats.transactions_recovered, 1);
        assert_eq!(stats.transactions_rolled_back, 0);
        assert_eq!(stats.entries_applied, 1);

        let committed = target.committed.lock();
        assert_eq!(committed.len(), 1);
        assert_eq!(committed[0], txn_id);

        let inserts = target.inserts.lock();
        assert_eq!(inserts.len(), 1);
        assert_eq!(inserts[0].0, entity_id);
        assert_eq!(inserts[0].1, "Position");
        assert_eq!(inserts[0].2, b"data");
    }

    #[test]
    fn test_recovery_incomplete_transaction() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn_id = TransactionId::new(1);
        let entity_id = Uuid::new_v4();
        writer.write_begin(txn_id).unwrap();
        writer.write_insert(txn_id, entity_id, "Position", b"data").unwrap();

        drop(writer);

        let target = Arc::new(MockRecoveryTarget::new());
        let config = RecoveryConfig::for_testing();
        let manager = RecoveryManager::new(config, target.clone());

        let stats = manager.recover(dir.path()).unwrap();

        assert_eq!(stats.transactions_recovered, 0);
        assert_eq!(stats.transactions_rolled_back, 1);

        let aborted = target.aborted.lock();
        assert_eq!(aborted.len(), 1);
        assert_eq!(aborted[0], txn_id);

        let deletes = target.deletes.lock();
        assert_eq!(deletes.len(), 1);
    }

    #[test]
    fn test_recovery_aborted_transaction() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn_id = TransactionId::new(1);
        let entity_id = Uuid::new_v4();
        writer.write_begin(txn_id).unwrap();
        writer.write_insert(txn_id, entity_id, "Position", b"data").unwrap();
        writer.write_abort(txn_id).unwrap();

        drop(writer);

        let target = Arc::new(MockRecoveryTarget::new());
        let config = RecoveryConfig::for_testing();
        let manager = RecoveryManager::new(config, target.clone());

        let stats = manager.recover(dir.path()).unwrap();

        assert_eq!(stats.transactions_recovered, 0);
        assert_eq!(stats.transactions_rolled_back, 0);
    }

    #[test]
    fn test_recovery_multiple_transactions() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn1 = TransactionId::new(1);
        let txn2 = TransactionId::new(2);
        let txn3 = TransactionId::new(3);
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        writer.write_begin(txn1).unwrap();
        writer.write_insert(txn1, entity1, "Position", b"data1").unwrap();
        writer.write_commit(txn1).unwrap();

        writer.write_begin(txn2).unwrap();
        writer.write_insert(txn2, entity2, "Velocity", b"data2").unwrap();

        writer.write_begin(txn3).unwrap();
        writer.write_insert(txn3, entity1, "Health", b"data3").unwrap();
        writer.write_commit(txn3).unwrap();

        drop(writer);

        let target = Arc::new(MockRecoveryTarget::new());
        let config = RecoveryConfig::for_testing();
        let manager = RecoveryManager::new(config, target.clone());

        let stats = manager.recover(dir.path()).unwrap();

        assert_eq!(stats.transactions_recovered, 2);
        assert_eq!(stats.transactions_rolled_back, 1);
        assert_eq!(stats.entries_applied, 2);
    }

    #[test]
    fn test_recovery_point_in_time() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn1 = TransactionId::new(1);
        let txn2 = TransactionId::new(2);
        let entity = Uuid::new_v4();

        writer.write_begin(txn1).unwrap();
        writer.write_insert(txn1, entity, "Position", b"data1").unwrap();
        let commit_lsn = writer.write_commit(txn1).unwrap();

        writer.write_begin(txn2).unwrap();
        writer.write_insert(txn2, entity, "Position", b"data2").unwrap();
        writer.write_commit(txn2).unwrap();

        drop(writer);

        let target = Arc::new(MockRecoveryTarget::new());
        let config = RecoveryConfig::for_testing().recover_to(commit_lsn);
        let manager = RecoveryManager::new(config, target.clone());

        let stats = manager.recover(dir.path()).unwrap();

        assert_eq!(stats.transactions_recovered, 1);
        assert_eq!(stats.entries_applied, 1);
    }

    #[test]
    fn test_recovery_update_redo() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn_id = TransactionId::new(1);
        let entity_id = Uuid::new_v4();
        writer.write_begin(txn_id).unwrap();
        writer
            .write_update(txn_id, entity_id, "Position", b"old", b"new")
            .unwrap();
        writer.write_commit(txn_id).unwrap();

        drop(writer);

        let target = Arc::new(MockRecoveryTarget::new());
        let config = RecoveryConfig::for_testing();
        let manager = RecoveryManager::new(config, target.clone());

        manager.recover(dir.path()).unwrap();

        let updates = target.updates.lock();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].2, b"new");
    }

    #[test]
    fn test_recovery_delete_redo() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn_id = TransactionId::new(1);
        let entity_id = Uuid::new_v4();
        writer.write_begin(txn_id).unwrap();
        writer.write_delete(txn_id, entity_id, "Position", b"data").unwrap();
        writer.write_commit(txn_id).unwrap();

        drop(writer);

        let target = Arc::new(MockRecoveryTarget::new());
        let config = RecoveryConfig::for_testing();
        let manager = RecoveryManager::new(config, target.clone());

        manager.recover(dir.path()).unwrap();

        let deletes = target.deletes.lock();
        assert_eq!(deletes.len(), 1);
        assert_eq!(deletes[0].0, entity_id);
    }

    #[test]
    fn test_recovery_analyze_only() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn1 = TransactionId::new(1);
        let txn2 = TransactionId::new(2);
        let entity = Uuid::new_v4();

        writer.write_begin(txn1).unwrap();
        writer.write_insert(txn1, entity, "Position", b"data1").unwrap();
        writer.write_commit(txn1).unwrap();

        writer.write_begin(txn2).unwrap();
        writer.write_insert(txn2, entity, "Velocity", b"data2").unwrap();

        drop(writer);

        let target = Arc::new(NoOpRecoveryTarget);
        let config = RecoveryConfig::for_testing();
        let manager = RecoveryManager::new(config, target);

        let analysis = manager.analyze(dir.path()).unwrap();

        assert_eq!(analysis.committed.len(), 1);
        assert!(analysis.committed.contains(&txn1));
        assert_eq!(analysis.active.len(), 1);
        assert!(analysis.active.contains_key(&txn2));
        assert_eq!(analysis.entries_scanned, 5);
    }

    #[test]
    fn test_recovery_max_entries() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn_id = TransactionId::new(1);
        writer.write_begin(txn_id).unwrap();
        for i in 0..10 {
            writer
                .write_insert(txn_id, Uuid::new_v4(), &format!("Component{}", i), b"data")
                .unwrap();
        }
        writer.write_commit(txn_id).unwrap();

        drop(writer);

        let target = Arc::new(NoOpRecoveryTarget);
        let config = RecoveryConfig::for_testing().max_entries(5);
        let manager = RecoveryManager::new(config, target);

        let analysis = manager.analyze(dir.path()).unwrap();
        assert_eq!(analysis.entries_scanned, 5);
    }

    #[test]
    fn test_recovery_parse_key() {
        let entity_id = Uuid::new_v4();
        let mut key = Vec::new();
        key.extend_from_slice(entity_id.as_bytes());
        key.push(b':');
        key.extend_from_slice(b"Position");

        let (parsed_id, component) = RecoveryManager::<NoOpRecoveryTarget>::parse_key(&key).unwrap();
        assert_eq!(parsed_id, entity_id);
        assert_eq!(component, "Position");
    }

    #[test]
    fn test_recovery_parse_update_value() {
        let old_data = b"old";
        let new_data = b"new";
        let mut value = Vec::new();
        value.extend_from_slice(&(old_data.len() as u32).to_le_bytes());
        value.extend_from_slice(old_data);
        value.extend_from_slice(new_data);

        let (parsed_old, parsed_new) =
            RecoveryManager::<NoOpRecoveryTarget>::parse_update_value(&value).unwrap();
        assert_eq!(parsed_old, old_data);
        assert_eq!(parsed_new, new_data);
    }

    #[test]
    fn test_recovery_stats() {
        let dir = TempDir::new().unwrap();
        let writer = create_test_wal(dir.path());

        let txn_id = TransactionId::new(1);
        writer.write_begin(txn_id).unwrap();
        writer.write_insert(txn_id, Uuid::new_v4(), "Test", b"data").unwrap();
        writer.write_commit(txn_id).unwrap();

        drop(writer);

        let target = Arc::new(MockRecoveryTarget::new());
        let config = RecoveryConfig::for_testing();
        let manager = RecoveryManager::new(config, target);

        let stats = manager.recover(dir.path()).unwrap();

        assert!(stats.total_time_ms > 0);
        assert!(stats.analysis_time_ms > 0 || stats.total_time_ms > 0);
        assert_eq!(stats.wal_entries_read, 3);
    }
}
