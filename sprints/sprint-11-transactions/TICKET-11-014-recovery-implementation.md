# TICKET-11-014: Transaction Recovery Implementation

## Metadata
- **Sprint:** 11
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-11-012, TICKET-11-013 (WAL Writer)
- **Blocks:** Sprint 15 (gRPC Server)

## Description
Implement transaction recovery from the Write-Ahead Log (WAL) to restore the database to a consistent state after a crash or restart. This includes replaying committed transactions, rolling back incomplete transactions, and rebuilding in-memory state.

The architecture plan references "Recovery and durability integration" but no specific ticket addresses crash recovery.

## Acceptance Criteria
- [ ] Recover committed transactions from WAL
- [ ] Roll back incomplete transactions
- [ ] Rebuild transaction state on startup
- [ ] Checkpoint-based recovery optimization
- [ ] Recovery progress monitoring
- [ ] Handle corrupted WAL entries gracefully
- [ ] Support point-in-time recovery
- [ ] Verify data consistency after recovery

## Technical Details

### Recovery Manager
```rust
use crate::wal::{WalReader, WalEntry, WalEntryType, WalSequenceNumber};
use crate::txn::{TransactionId, TransactionState, TransactionManager};
use crate::storage::StorageEngine;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RecoveryError {
    #[error("WAL read error: {0}")]
    WalError(#[from] WalError),

    #[error("Storage error: {0}")]
    StorageError(#[from] StorageError),

    #[error("Corrupted WAL entry at LSN {0}")]
    CorruptedEntry(WalSequenceNumber),

    #[error("Checksum mismatch at LSN {0}")]
    ChecksumMismatch(WalSequenceNumber),

    #[error("Recovery state inconsistent: {0}")]
    InconsistentState(String),

    #[error("Recovery aborted")]
    Aborted,
}

pub type RecoveryResult<T> = Result<T, RecoveryError>;

/// Configuration for recovery
#[derive(Debug, Clone)]
pub struct RecoveryConfig {
    /// Skip corrupted entries instead of failing
    pub skip_corrupted: bool,
    /// Maximum entries to recover (None = all)
    pub max_entries: Option<usize>,
    /// Recover to specific point in time
    pub recover_to: Option<WalSequenceNumber>,
    /// Parallel recovery threads
    pub parallelism: usize,
    /// Checkpoint interval during recovery
    pub checkpoint_interval: usize,
}

impl Default for RecoveryConfig {
    fn default() -> Self {
        Self {
            skip_corrupted: false,
            max_entries: None,
            recover_to: None,
            parallelism: 4,
            checkpoint_interval: 10000,
        }
    }
}

/// Statistics from recovery
#[derive(Debug, Default)]
pub struct RecoveryStats {
    pub wal_entries_read: usize,
    pub transactions_recovered: usize,
    pub transactions_rolled_back: usize,
    pub entries_applied: usize,
    pub entries_skipped: usize,
    pub corrupted_entries: usize,
    pub recovery_time_ms: u64,
    pub checkpoint_time_ms: u64,
}

/// Progress callback for recovery monitoring
pub trait RecoveryProgressCallback: Send + Sync {
    fn on_progress(&self, progress: RecoveryProgress);
}

#[derive(Debug, Clone)]
pub struct RecoveryProgress {
    pub entries_processed: usize,
    pub entries_total: Option<usize>,
    pub current_lsn: WalSequenceNumber,
    pub phase: RecoveryPhase,
    pub active_transactions: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryPhase {
    Scanning,
    Analysis,
    Redo,
    Undo,
    Checkpoint,
    Complete,
}

/// Transaction recovery manager
pub struct RecoveryManager {
    config: RecoveryConfig,
    wal_reader: Arc<WalReader>,
    storage: Arc<dyn StorageEngine>,
    txn_manager: Arc<TransactionManager>,
    progress_callback: Option<Box<dyn RecoveryProgressCallback>>,
}

impl RecoveryManager {
    pub fn new(
        config: RecoveryConfig,
        wal_reader: Arc<WalReader>,
        storage: Arc<dyn StorageEngine>,
        txn_manager: Arc<TransactionManager>,
    ) -> Self {
        Self {
            config,
            wal_reader,
            storage,
            txn_manager,
            progress_callback: None,
        }
    }

    pub fn with_progress_callback(
        mut self,
        callback: Box<dyn RecoveryProgressCallback>,
    ) -> Self {
        self.progress_callback = Some(callback);
        self
    }

    /// Perform full recovery from WAL
    pub fn recover(&self) -> RecoveryResult<RecoveryStats> {
        let start = std::time::Instant::now();
        let mut stats = RecoveryStats::default();

        let last_checkpoint = self.find_last_checkpoint()?;

        let start_lsn = last_checkpoint
            .map(|cp| cp.lsn)
            .unwrap_or(WalSequenceNumber::ZERO);

        let analysis = self.analysis_phase(start_lsn, &mut stats)?;

        self.redo_phase(&analysis, &mut stats)?;

        self.undo_phase(&analysis, &mut stats)?;

        self.create_checkpoint(&mut stats)?;

        stats.recovery_time_ms = start.elapsed().as_millis() as u64;
        Ok(stats)
    }

    /// Analysis phase - determine which transactions need redo/undo
    fn analysis_phase(
        &self,
        start_lsn: WalSequenceNumber,
        stats: &mut RecoveryStats,
    ) -> RecoveryResult<AnalysisResult> {
        self.report_progress(RecoveryPhase::Analysis, 0, start_lsn, 0);

        let mut committed: HashSet<TransactionId> = HashSet::new();
        let mut active: HashMap<TransactionId, Vec<WalEntry>> = HashMap::new();

        let mut entries_processed = 0;
        let mut iter = self.wal_reader.iter_from(start_lsn)?;

        while let Some(entry_result) = iter.next() {
            let entry = match entry_result {
                Ok(e) => e,
                Err(e) if self.config.skip_corrupted => {
                    stats.corrupted_entries += 1;
                    continue;
                }
                Err(e) => return Err(e.into()),
            };

            if let Some(max_lsn) = self.config.recover_to {
                if entry.lsn > max_lsn {
                    break;
                }
            }

            match entry.entry_type {
                WalEntryType::Begin(txn_id) => {
                    active.insert(txn_id, vec![entry]);
                }
                WalEntryType::Commit(txn_id) => {
                    committed.insert(txn_id);
                    active.remove(&txn_id);
                }
                WalEntryType::Abort(txn_id) => {
                    active.remove(&txn_id);
                }
                WalEntryType::Insert { txn_id, .. }
                | WalEntryType::Update { txn_id, .. }
                | WalEntryType::Delete { txn_id, .. } => {
                    if let Some(entries) = active.get_mut(&txn_id) {
                        entries.push(entry);
                    }
                }
                WalEntryType::Checkpoint(_) => {}
            }

            entries_processed += 1;
            stats.wal_entries_read += 1;

            if entries_processed % 1000 == 0 {
                self.report_progress(
                    RecoveryPhase::Analysis,
                    entries_processed,
                    entry.lsn,
                    active.len(),
                );
            }
        }

        Ok(AnalysisResult {
            committed,
            active,
            last_lsn: self.wal_reader.last_lsn()?,
        })
    }

    /// Redo phase - replay committed transactions
    fn redo_phase(
        &self,
        analysis: &AnalysisResult,
        stats: &mut RecoveryStats,
    ) -> RecoveryResult<()> {
        self.report_progress(RecoveryPhase::Redo, 0, WalSequenceNumber::ZERO, 0);

        for txn_id in &analysis.committed {
            self.txn_manager.mark_committed(*txn_id)?;
            stats.transactions_recovered += 1;
        }

        let mut iter = self.wal_reader.iter_from(WalSequenceNumber::ZERO)?;
        let mut entries_applied = 0;

        while let Some(entry_result) = iter.next() {
            let entry = entry_result?;

            if let Some(max_lsn) = self.config.recover_to {
                if entry.lsn > max_lsn {
                    break;
                }
            }

            match &entry.entry_type {
                WalEntryType::Insert { txn_id, entity_id, component, data }
                    if analysis.committed.contains(txn_id) =>
                {
                    self.storage.insert(*entity_id, component, data)?;
                    entries_applied += 1;
                }
                WalEntryType::Update { txn_id, entity_id, component, data }
                    if analysis.committed.contains(txn_id) =>
                {
                    self.storage.update(*entity_id, component, data)?;
                    entries_applied += 1;
                }
                WalEntryType::Delete { txn_id, entity_id, component }
                    if analysis.committed.contains(txn_id) =>
                {
                    self.storage.delete(*entity_id, component)?;
                    entries_applied += 1;
                }
                _ => {}
            }

            if entries_applied % 1000 == 0 {
                self.report_progress(RecoveryPhase::Redo, entries_applied, entry.lsn, 0);
            }
        }

        stats.entries_applied = entries_applied;
        Ok(())
    }

    /// Undo phase - roll back incomplete transactions
    fn undo_phase(
        &self,
        analysis: &AnalysisResult,
        stats: &mut RecoveryStats,
    ) -> RecoveryResult<()> {
        self.report_progress(RecoveryPhase::Undo, 0, WalSequenceNumber::ZERO, analysis.active.len());

        for (txn_id, entries) in &analysis.active {
            for entry in entries.iter().rev() {
                match &entry.entry_type {
                    WalEntryType::Insert { entity_id, component, .. } => {
                        let _ = self.storage.delete(*entity_id, component);
                    }
                    WalEntryType::Update { entity_id, component, old_data, .. } => {
                        if let Some(old) = old_data {
                            let _ = self.storage.update(*entity_id, component, old);
                        }
                    }
                    WalEntryType::Delete { entity_id, component, old_data, .. } => {
                        if let Some(old) = old_data {
                            let _ = self.storage.insert(*entity_id, component, old);
                        }
                    }
                    _ => {}
                }
            }

            self.txn_manager.mark_aborted(*txn_id)?;
            stats.transactions_rolled_back += 1;
        }

        Ok(())
    }

    /// Create checkpoint after recovery
    fn create_checkpoint(&self, stats: &mut RecoveryStats) -> RecoveryResult<()> {
        let start = std::time::Instant::now();
        self.report_progress(RecoveryPhase::Checkpoint, 0, WalSequenceNumber::ZERO, 0);

        self.storage.flush()?;
        self.wal_reader.writer().checkpoint()?;

        stats.checkpoint_time_ms = start.elapsed().as_millis() as u64;
        self.report_progress(RecoveryPhase::Complete, 0, WalSequenceNumber::ZERO, 0);
        Ok(())
    }

    fn find_last_checkpoint(&self) -> RecoveryResult<Option<CheckpointInfo>> {
        self.wal_reader.find_last_checkpoint()
            .map_err(Into::into)
    }

    fn report_progress(
        &self,
        phase: RecoveryPhase,
        processed: usize,
        lsn: WalSequenceNumber,
        active_txns: usize,
    ) {
        if let Some(ref cb) = self.progress_callback {
            cb.on_progress(RecoveryProgress {
                entries_processed: processed,
                entries_total: None,
                current_lsn: lsn,
                phase,
                active_transactions: active_txns,
            });
        }
    }
}

struct AnalysisResult {
    committed: HashSet<TransactionId>,
    active: HashMap<TransactionId, Vec<WalEntry>>,
    last_lsn: WalSequenceNumber,
}

struct CheckpointInfo {
    lsn: WalSequenceNumber,
    timestamp: i64,
}
```

### Startup Integration
```rust
/// Database startup with recovery
pub struct DatabaseStarter {
    config: DatabaseConfig,
    recovery_config: RecoveryConfig,
}

impl DatabaseStarter {
    pub fn start(self) -> Result<Database, StartupError> {
        let storage = self.initialize_storage()?;
        let wal_reader = self.open_wal()?;
        let txn_manager = self.create_txn_manager()?;

        if wal_reader.has_entries()? {
            tracing::info!("WAL entries found, starting recovery...");

            let recovery = RecoveryManager::new(
                self.recovery_config.clone(),
                wal_reader.clone(),
                storage.clone(),
                txn_manager.clone(),
            );

            let stats = recovery.recover()?;

            tracing::info!(
                "Recovery complete: {} transactions recovered, {} rolled back, {} entries applied",
                stats.transactions_recovered,
                stats.transactions_rolled_back,
                stats.entries_applied
            );
        }

        Ok(Database::new(storage, txn_manager, wal_reader))
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/src/recovery/mod.rs` | Create | Recovery manager |
| `ecsdb-txn/src/recovery/analysis.rs` | Create | Analysis phase |
| `ecsdb-txn/src/recovery/redo.rs` | Create | Redo phase |
| `ecsdb-txn/src/recovery/undo.rs` | Create | Undo phase |
| `ecsdb-txn/src/lib.rs` | Modify | Export recovery module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_recover_committed_transaction() {
        let (wal, storage, txn_manager) = setup_test_env();

        let txn_id = TransactionId::from(1);
        wal.write_begin(txn_id);
        wal.write_insert(txn_id, entity_id, "Position", data);
        wal.write_commit(txn_id);

        storage.clear();

        let recovery = RecoveryManager::new(
            RecoveryConfig::default(),
            wal.reader(),
            storage.clone(),
            txn_manager,
        );

        let stats = recovery.recover().unwrap();

        assert_eq!(stats.transactions_recovered, 1);
        assert!(storage.exists(entity_id, "Position"));
    }

    #[test]
    fn test_rollback_incomplete_transaction() {
        let (wal, storage, txn_manager) = setup_test_env();

        let txn_id = TransactionId::from(1);
        wal.write_begin(txn_id);
        wal.write_insert(txn_id, entity_id, "Position", data);

        let recovery = RecoveryManager::new(
            RecoveryConfig::default(),
            wal.reader(),
            storage.clone(),
            txn_manager,
        );

        let stats = recovery.recover().unwrap();

        assert_eq!(stats.transactions_rolled_back, 1);
        assert!(!storage.exists(entity_id, "Position"));
    }

    #[test]
    fn test_point_in_time_recovery() {
        let (wal, storage, txn_manager) = setup_test_env();

        let txn1 = TransactionId::from(1);
        wal.write_begin(txn1);
        wal.write_insert(txn1, entity_id, "Position", data1);
        let commit_lsn = wal.write_commit(txn1);

        let txn2 = TransactionId::from(2);
        wal.write_begin(txn2);
        wal.write_update(txn2, entity_id, "Position", data2);
        wal.write_commit(txn2);

        storage.clear();

        let recovery = RecoveryManager::new(
            RecoveryConfig {
                recover_to: Some(commit_lsn),
                ..Default::default()
            },
            wal.reader(),
            storage.clone(),
            txn_manager,
        );

        recovery.recover().unwrap();

        assert_eq!(storage.get(entity_id, "Position"), data1);
    }
}
```

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Analysis phase identifies committed/active transactions
- [ ] Redo phase replays committed changes
- [ ] Undo phase rolls back incomplete transactions
- [ ] Point-in-time recovery working
- [ ] Documentation added for public types
