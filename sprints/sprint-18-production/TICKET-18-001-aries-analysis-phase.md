# TICKET-18-001: ARIES Recovery - Analysis Phase

## Summary
Implement the Analysis phase of ARIES (Algorithm for Recovery and Isolation Exploiting Semantics) recovery. This phase scans the WAL to build transaction and dirty page tables needed for recovery.

## Priority
Critical

## Estimated Effort
5 story points

## Technical Details

### ARIES Overview

ARIES recovery consists of three phases:
1. **Analysis**: Scan WAL to determine transaction states and dirty pages
2. **Redo**: Replay all changes to restore database to crash point
3. **Undo**: Roll back uncommitted transactions

### Analysis Phase Data Structures

```rust
use std::collections::{HashMap, HashSet, BTreeMap};

/// Log Sequence Number - unique identifier for WAL records
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LSN(pub u64);

impl LSN {
    pub const INVALID: LSN = LSN(0);

    pub fn next(self) -> LSN {
        LSN(self.0 + 1)
    }

    pub fn is_valid(self) -> bool {
        self.0 > 0
    }
}

/// Transaction state during recovery
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryTxnState {
    /// Transaction in progress
    Active,
    /// Transaction committed but not yet applied
    Committed,
    /// Transaction aborted
    Aborted,
    /// Transaction state unknown
    Unknown,
}

/// Entry in the transaction table
#[derive(Debug, Clone)]
pub struct TransactionTableEntry {
    /// Transaction ID
    pub txn_id: TransactionId,

    /// Current state
    pub state: RecoveryTxnState,

    /// LSN of last log record for this transaction
    pub last_lsn: LSN,

    /// LSN to undo to (for rollback)
    pub undo_next_lsn: Option<LSN>,
}

/// Entry in the dirty page table
#[derive(Debug, Clone)]
pub struct DirtyPageEntry {
    /// Page identifier
    pub page_id: PageId,

    /// LSN of first change that made page dirty
    pub recovery_lsn: LSN,
}

/// Page identifier
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageId {
    pub file_id: u32,
    pub page_num: u64,
}

/// Result of the analysis phase
#[derive(Debug)]
pub struct AnalysisResult {
    /// Transaction table: txn_id -> entry
    pub transaction_table: HashMap<TransactionId, TransactionTableEntry>,

    /// Dirty page table: page_id -> entry
    pub dirty_page_table: HashMap<PageId, DirtyPageEntry>,

    /// LSN to start redo from
    pub redo_lsn: LSN,

    /// Active transactions that need undo
    pub active_transactions: HashSet<TransactionId>,

    /// Last checkpoint LSN found
    pub last_checkpoint_lsn: Option<LSN>,

    /// End of log LSN
    pub end_of_log_lsn: LSN,
}
```

### WAL Record Types

```rust
/// Types of WAL records
#[derive(Debug, Clone)]
pub enum WalRecordType {
    /// Begin transaction
    Begin {
        txn_id: TransactionId,
    },

    /// Transaction commit
    Commit {
        txn_id: TransactionId,
    },

    /// Transaction abort
    Abort {
        txn_id: TransactionId,
    },

    /// Data update
    Update {
        txn_id: TransactionId,
        page_id: PageId,
        prev_lsn: LSN,
        before_image: Vec<u8>,
        after_image: Vec<u8>,
    },

    /// Compensation Log Record (for undo)
    CLR {
        txn_id: TransactionId,
        page_id: PageId,
        undo_next_lsn: LSN,
        compensation: Vec<u8>,
    },

    /// Checkpoint begin
    CheckpointBegin {
        active_transactions: Vec<TransactionId>,
    },

    /// Checkpoint end
    CheckpointEnd {
        transaction_table: HashMap<TransactionId, TransactionTableEntry>,
        dirty_page_table: HashMap<PageId, DirtyPageEntry>,
    },

    /// End of transaction
    End {
        txn_id: TransactionId,
    },
}

/// Complete WAL record
#[derive(Debug, Clone)]
pub struct WalRecord {
    /// Log sequence number
    pub lsn: LSN,

    /// Record type and data
    pub record_type: WalRecordType,

    /// Checksum for integrity
    pub checksum: u32,
}
```

### Analysis Phase Implementation

```rust
/// ARIES Analysis Phase
pub struct AnalysisPhase {
    /// WAL reader
    wal_reader: WalReader,

    /// Transaction table
    transaction_table: HashMap<TransactionId, TransactionTableEntry>,

    /// Dirty page table
    dirty_page_table: HashMap<PageId, DirtyPageEntry>,
}

impl AnalysisPhase {
    pub fn new(wal_reader: WalReader) -> Self {
        Self {
            wal_reader,
            transaction_table: HashMap::new(),
            dirty_page_table: HashMap::new(),
        }
    }

    /// Run the analysis phase
    pub fn analyze(&mut self, checkpoint_lsn: Option<LSN>) -> Result<AnalysisResult, RecoveryError> {
        // Start from checkpoint or beginning of log
        let start_lsn = self.find_start_lsn(checkpoint_lsn)?;

        // If we have a checkpoint, initialize tables from it
        if let Some(cp_lsn) = checkpoint_lsn {
            self.initialize_from_checkpoint(cp_lsn)?;
        }

        // Scan forward through the log
        let mut current_lsn = start_lsn;
        let mut end_lsn = start_lsn;

        while let Some(record) = self.wal_reader.read_record(current_lsn)? {
            self.process_record(&record)?;
            end_lsn = record.lsn;
            current_lsn = record.lsn.next();
        }

        // Calculate redo LSN (minimum recovery LSN from dirty page table)
        let redo_lsn = self.dirty_page_table
            .values()
            .map(|entry| entry.recovery_lsn)
            .min()
            .unwrap_or(end_lsn);

        // Find active transactions that need undo
        let active_transactions: HashSet<_> = self.transaction_table
            .iter()
            .filter(|(_, entry)| entry.state == RecoveryTxnState::Active)
            .map(|(txn_id, _)| *txn_id)
            .collect();

        Ok(AnalysisResult {
            transaction_table: self.transaction_table.clone(),
            dirty_page_table: self.dirty_page_table.clone(),
            redo_lsn,
            active_transactions,
            last_checkpoint_lsn: checkpoint_lsn,
            end_of_log_lsn: end_lsn,
        })
    }

    /// Find the LSN to start analysis from
    fn find_start_lsn(&self, checkpoint_lsn: Option<LSN>) -> Result<LSN, RecoveryError> {
        match checkpoint_lsn {
            Some(lsn) => Ok(lsn),
            None => {
                // No checkpoint, start from beginning
                self.wal_reader.first_lsn()
            }
        }
    }

    /// Initialize tables from checkpoint record
    fn initialize_from_checkpoint(&mut self, checkpoint_lsn: LSN) -> Result<(), RecoveryError> {
        // Read checkpoint records
        let begin_record = self.wal_reader.read_record(checkpoint_lsn)?
            .ok_or(RecoveryError::CorruptedWal("Checkpoint begin not found".into()))?;

        // Find checkpoint end
        let mut current = checkpoint_lsn.next();
        while let Some(record) = self.wal_reader.read_record(current)? {
            if let WalRecordType::CheckpointEnd { transaction_table, dirty_page_table } = record.record_type {
                // Initialize from checkpoint
                self.transaction_table = transaction_table;
                self.dirty_page_table = dirty_page_table;
                return Ok(());
            }
            current = record.lsn.next();
        }

        Err(RecoveryError::CorruptedWal("Checkpoint end not found".into()))
    }

    /// Process a single WAL record
    fn process_record(&mut self, record: &WalRecord) -> Result<(), RecoveryError> {
        match &record.record_type {
            WalRecordType::Begin { txn_id } => {
                self.transaction_table.insert(*txn_id, TransactionTableEntry {
                    txn_id: *txn_id,
                    state: RecoveryTxnState::Active,
                    last_lsn: record.lsn,
                    undo_next_lsn: None,
                });
            }

            WalRecordType::Commit { txn_id } => {
                if let Some(entry) = self.transaction_table.get_mut(txn_id) {
                    entry.state = RecoveryTxnState::Committed;
                    entry.last_lsn = record.lsn;
                }
            }

            WalRecordType::Abort { txn_id } => {
                if let Some(entry) = self.transaction_table.get_mut(txn_id) {
                    entry.state = RecoveryTxnState::Aborted;
                    entry.last_lsn = record.lsn;
                }
            }

            WalRecordType::Update { txn_id, page_id, prev_lsn, .. } => {
                // Update transaction table
                if let Some(entry) = self.transaction_table.get_mut(txn_id) {
                    entry.last_lsn = record.lsn;
                    entry.undo_next_lsn = Some(*prev_lsn);
                }

                // Update dirty page table
                self.dirty_page_table.entry(*page_id)
                    .or_insert(DirtyPageEntry {
                        page_id: *page_id,
                        recovery_lsn: record.lsn,
                    });
            }

            WalRecordType::CLR { txn_id, page_id, undo_next_lsn, .. } => {
                // Update transaction table
                if let Some(entry) = self.transaction_table.get_mut(txn_id) {
                    entry.last_lsn = record.lsn;
                    entry.undo_next_lsn = Some(*undo_next_lsn);
                }

                // Update dirty page table
                self.dirty_page_table.entry(*page_id)
                    .or_insert(DirtyPageEntry {
                        page_id: *page_id,
                        recovery_lsn: record.lsn,
                    });
            }

            WalRecordType::End { txn_id } => {
                // Remove from transaction table
                self.transaction_table.remove(txn_id);
            }

            WalRecordType::CheckpointBegin { .. } |
            WalRecordType::CheckpointEnd { .. } => {
                // Checkpoints don't affect tables during forward scan
            }
        }

        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    #[error("Corrupted WAL: {0}")]
    CorruptedWal(String),

    #[error("IO error: {0}")]
    IoError(#[from] std::io::Error),

    #[error("Missing log record at LSN {0:?}")]
    MissingRecord(LSN),

    #[error("Checksum mismatch at LSN {0:?}")]
    ChecksumMismatch(LSN),
}
```

### WAL Reader Interface

```rust
/// Interface for reading WAL records
pub trait WalReader: Send + Sync {
    /// Read a record at the given LSN
    fn read_record(&self, lsn: LSN) -> Result<Option<WalRecord>, RecoveryError>;

    /// Get the first LSN in the log
    fn first_lsn(&self) -> Result<LSN, RecoveryError>;

    /// Get the last LSN in the log
    fn last_lsn(&self) -> Result<LSN, RecoveryError>;

    /// Scan records in order
    fn scan_from(&self, start_lsn: LSN) -> Box<dyn Iterator<Item = Result<WalRecord, RecoveryError>>>;
}
```

### Integration

```rust
/// Run analysis phase as part of recovery
pub async fn run_analysis(
    wal_path: &Path,
    last_checkpoint: Option<LSN>,
) -> Result<AnalysisResult, RecoveryError> {
    let wal_reader = FileWalReader::open(wal_path)?;
    let mut analysis = AnalysisPhase::new(wal_reader);

    let result = analysis.analyze(last_checkpoint)?;

    tracing::info!(
        "Analysis complete: {} active txns, {} dirty pages, redo from {:?}",
        result.active_transactions.len(),
        result.dirty_page_table.len(),
        result.redo_lsn
    );

    Ok(result)
}
```

## Acceptance Criteria
- [ ] `LSN` type for log sequence numbers
- [ ] `TransactionTableEntry` tracks transaction state and LSNs
- [ ] `DirtyPageEntry` tracks dirty pages with recovery LSN
- [ ] `AnalysisPhase` scans WAL from checkpoint or beginning
- [ ] Checkpoint initialization loads tables from checkpoint records
- [ ] Forward scan updates transaction and dirty page tables
- [ ] `AnalysisResult` contains redo LSN and active transactions
- [ ] Handles all WAL record types correctly
- [ ] Error handling for corrupted or missing records
- [ ] Unit tests for analysis with various WAL scenarios

## Dependencies
- Existing WAL implementation

## Blocked By
- None

## Notes
- Analysis phase is read-only; no database modifications
- Transaction table tracks all active transactions at crash
- Dirty page table determines where redo must start
- Checkpoints reduce analysis scan time
