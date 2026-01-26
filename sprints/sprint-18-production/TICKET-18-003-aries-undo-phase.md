# TICKET-18-003: ARIES Recovery - Undo Phase

## Summary
Implement the Undo phase of ARIES recovery. This phase rolls back all uncommitted transactions by applying their before images in reverse order, generating Compensation Log Records (CLRs) for crash safety.

## Priority
Critical

## Estimated Effort
5 story points

## Technical Details

### Undo Phase Concept

The undo phase:
1. Processes transactions in the active transaction list
2. Follows undo chain backward using prevLSN pointers
3. Writes CLRs for each undone operation
4. CLRs ensure idempotency if crash occurs during undo

### Compensation Log Records (CLRs)

```rust
/// Compensation Log Record structure
#[derive(Debug, Clone)]
pub struct CompensationLogRecord {
    /// Transaction ID
    pub txn_id: TransactionId,

    /// Page being compensated
    pub page_id: PageId,

    /// LSN of the original update being undone
    pub original_lsn: LSN,

    /// Next LSN to undo (skip over this CLR's original)
    pub undo_next_lsn: LSN,

    /// Compensation data (before image of original)
    pub compensation: Vec<u8>,
}

impl CompensationLogRecord {
    pub fn to_wal_record(&self, lsn: LSN) -> WalRecord {
        WalRecord {
            lsn,
            record_type: WalRecordType::CLR {
                txn_id: self.txn_id,
                page_id: self.page_id,
                undo_next_lsn: self.undo_next_lsn,
                compensation: self.compensation.clone(),
            },
            checksum: 0, // Computed during write
        }
    }
}
```

### Undo Phase Implementation

```rust
use std::collections::BinaryHeap;
use std::cmp::Reverse;

/// ARIES Undo Phase
pub struct UndoPhase {
    /// WAL reader
    wal_reader: Arc<dyn WalReader>,

    /// WAL writer for CLRs
    wal_writer: Arc<dyn WalWriter>,

    /// Buffer pool
    buffer_pool: Arc<BufferPool>,

    /// Transaction table from analysis
    transaction_table: HashMap<TransactionId, TransactionTableEntry>,

    /// Active transactions to undo
    active_transactions: HashSet<TransactionId>,

    /// Statistics
    stats: UndoStats,
}

#[derive(Debug, Default, Clone)]
pub struct UndoStats {
    pub transactions_undone: u64,
    pub operations_undone: u64,
    pub clrs_written: u64,
    pub pages_touched: u64,
}

/// Entry in the undo priority queue
#[derive(Debug, Clone, Eq, PartialEq)]
struct UndoEntry {
    lsn: LSN,
    txn_id: TransactionId,
}

impl Ord for UndoEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Reverse order - highest LSN first
        other.lsn.cmp(&self.lsn)
    }
}

impl PartialOrd for UndoEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl UndoPhase {
    pub fn new(
        wal_reader: Arc<dyn WalReader>,
        wal_writer: Arc<dyn WalWriter>,
        buffer_pool: Arc<BufferPool>,
        analysis: AnalysisResult,
    ) -> Self {
        Self {
            wal_reader,
            wal_writer,
            buffer_pool,
            transaction_table: analysis.transaction_table,
            active_transactions: analysis.active_transactions,
            stats: UndoStats::default(),
        }
    }

    /// Run the undo phase
    pub async fn undo(&mut self) -> Result<UndoStats, RecoveryError> {
        tracing::info!(
            "Starting undo phase for {} active transactions",
            self.active_transactions.len()
        );

        // Build priority queue of operations to undo
        let mut undo_queue = BinaryHeap::new();

        for txn_id in &self.active_transactions {
            if let Some(entry) = self.transaction_table.get(txn_id) {
                let lsn = entry.undo_next_lsn.unwrap_or(entry.last_lsn);
                if lsn.is_valid() {
                    undo_queue.push(UndoEntry { lsn, txn_id: *txn_id });
                }
            }
        }

        // Process undo queue (highest LSN first)
        while let Some(UndoEntry { lsn, txn_id }) = undo_queue.pop() {
            if let Some(record) = self.wal_reader.read_record(lsn)? {
                if let Some(next_lsn) = self.undo_record(&record).await? {
                    if next_lsn.is_valid() {
                        undo_queue.push(UndoEntry { lsn: next_lsn, txn_id });
                    } else {
                        // Transaction fully undone
                        self.write_end_record(txn_id).await?;
                        self.stats.transactions_undone += 1;
                    }
                }
            }
        }

        tracing::info!(
            "Undo complete: {} transactions, {} operations, {} CLRs",
            self.stats.transactions_undone,
            self.stats.operations_undone,
            self.stats.clrs_written
        );

        Ok(self.stats.clone())
    }

    /// Undo a single record and return next LSN to undo
    async fn undo_record(&mut self, record: &WalRecord) -> Result<Option<LSN>, RecoveryError> {
        match &record.record_type {
            WalRecordType::Update { txn_id, page_id, prev_lsn, before_image, .. } => {
                // Apply before image to undo the change
                self.apply_undo(*txn_id, *page_id, *prev_lsn, before_image).await?;
                self.stats.operations_undone += 1;
                Ok(Some(*prev_lsn))
            }

            WalRecordType::CLR { undo_next_lsn, .. } => {
                // Skip over already-undone operations
                Ok(Some(*undo_next_lsn))
            }

            WalRecordType::Begin { .. } => {
                // Reached beginning of transaction
                Ok(Some(LSN::INVALID))
            }

            _ => {
                // Other records don't need undo
                Ok(None)
            }
        }
    }

    /// Apply undo for an update and write CLR
    async fn apply_undo(
        &mut self,
        txn_id: TransactionId,
        page_id: PageId,
        prev_lsn: LSN,
        before_image: &[u8],
    ) -> Result<(), RecoveryError> {
        // Get page from buffer pool
        let page = self.buffer_pool.get_page(page_id).await?;
        let mut page_guard = page.write().await;

        // Apply before image
        self.apply_before_image(&mut page_guard, before_image)?;

        // Write CLR
        let clr = CompensationLogRecord {
            txn_id,
            page_id,
            original_lsn: LSN::INVALID, // TODO: Track original LSN
            undo_next_lsn: prev_lsn,
            compensation: before_image.to_vec(),
        };

        let clr_lsn = self.wal_writer.write_clr(&clr).await?;

        // Update page LSN
        self.update_page_lsn(&mut page_guard, clr_lsn)?;

        page_guard.set_dirty(true);

        self.stats.clrs_written += 1;
        self.stats.pages_touched += 1;

        Ok(())
    }

    /// Apply before image to page
    fn apply_before_image(
        &self,
        page: &mut PageGuard,
        before_image: &[u8],
    ) -> Result<(), RecoveryError> {
        // Format: (offset, data)
        if before_image.len() < 4 {
            return Err(RecoveryError::CorruptedWal("Invalid before image".into()));
        }

        let offset = u32::from_le_bytes(before_image[0..4].try_into().unwrap()) as usize;
        let data = &before_image[4..];
        let page_data = page.data_mut();

        if offset + data.len() > page_data.len() {
            return Err(RecoveryError::CorruptedWal("Before image exceeds page size".into()));
        }

        page_data[offset..offset + data.len()].copy_from_slice(data);

        Ok(())
    }

    /// Update page LSN after undo
    fn update_page_lsn(&self, page: &mut PageGuard, lsn: LSN) -> Result<(), RecoveryError> {
        let data = page.data_mut();
        data[0..8].copy_from_slice(&lsn.0.to_le_bytes());
        Ok(())
    }

    /// Write end record for fully undone transaction
    async fn write_end_record(&self, txn_id: TransactionId) -> Result<(), RecoveryError> {
        self.wal_writer.write_record(&WalRecord {
            lsn: LSN::INVALID, // Assigned by writer
            record_type: WalRecordType::End { txn_id },
            checksum: 0,
        }).await?;
        Ok(())
    }
}
```

### WAL Writer Interface

```rust
/// Interface for writing WAL records
#[async_trait]
pub trait WalWriter: Send + Sync {
    /// Write a WAL record and return its LSN
    async fn write_record(&self, record: &WalRecord) -> Result<LSN, RecoveryError>;

    /// Write a CLR and return its LSN
    async fn write_clr(&self, clr: &CompensationLogRecord) -> Result<LSN, RecoveryError>;

    /// Force WAL to disk
    async fn sync(&self) -> Result<(), RecoveryError>;
}
```

### Nested Undo Handling

```rust
impl UndoPhase {
    /// Handle nested transaction undo (savepoints)
    async fn undo_to_savepoint(
        &mut self,
        txn_id: TransactionId,
        savepoint_lsn: LSN,
    ) -> Result<(), RecoveryError> {
        if let Some(entry) = self.transaction_table.get(&txn_id) {
            let mut current_lsn = entry.undo_next_lsn.unwrap_or(entry.last_lsn);

            while current_lsn.is_valid() && current_lsn > savepoint_lsn {
                if let Some(record) = self.wal_reader.read_record(current_lsn)? {
                    match self.undo_record(&record).await? {
                        Some(next) => current_lsn = next,
                        None => break,
                    }
                } else {
                    break;
                }
            }
        }

        Ok(())
    }

    /// Abort a specific transaction (during normal operation)
    pub async fn abort_transaction(&mut self, txn_id: TransactionId) -> Result<(), RecoveryError> {
        // Add to active transactions
        self.active_transactions.insert(txn_id);

        // Run undo for just this transaction
        if let Some(entry) = self.transaction_table.get(&txn_id).cloned() {
            let mut current_lsn = entry.undo_next_lsn.unwrap_or(entry.last_lsn);

            while current_lsn.is_valid() {
                if let Some(record) = self.wal_reader.read_record(current_lsn)? {
                    match self.undo_record(&record).await? {
                        Some(next) => current_lsn = next,
                        None => break,
                    }
                } else {
                    break;
                }
            }

            // Write end record
            self.write_end_record(txn_id).await?;
        }

        Ok(())
    }
}
```

### Undo Progress Tracking

```rust
/// Progress tracker for undo phase
pub struct UndoProgress {
    /// Total operations to undo (estimated)
    pub total_operations: u64,

    /// Operations undone so far
    pub completed_operations: u64,

    /// Transactions remaining
    pub remaining_transactions: usize,

    /// Current transaction being undone
    pub current_transaction: Option<TransactionId>,

    /// Current LSN being processed
    pub current_lsn: LSN,
}

impl UndoPhase {
    /// Get current progress
    pub fn progress(&self) -> UndoProgress {
        UndoProgress {
            total_operations: 0, // Would need to be computed
            completed_operations: self.stats.operations_undone,
            remaining_transactions: self.active_transactions.len(),
            current_transaction: None,
            current_lsn: LSN::INVALID,
        }
    }
}
```

## Acceptance Criteria
- [ ] `UndoPhase` processes all active transactions from analysis
- [ ] Priority queue ensures highest-LSN records undone first
- [ ] Before images correctly applied to restore previous state
- [ ] CLRs written for each undone operation
- [ ] CLR's undo_next_lsn correctly skips undone operations
- [ ] End record written when transaction fully undone
- [ ] Page LSN updated after each undo
- [ ] Nested undo (savepoints) supported
- [ ] Single transaction abort during normal operation
- [ ] Statistics track operations and CLRs
- [ ] Unit tests for undo scenarios

## Dependencies
- TICKET-18-001: ARIES Recovery - Analysis Phase
- TICKET-18-002: ARIES Recovery - Redo Phase

## Blocked By
- TICKET-18-002

## Notes
- CLRs ensure undo is idempotent if crash during undo
- Highest-LSN first ensures correct undo ordering
- undo_next_lsn in CLR creates "skip chain" for efficiency
- End record marks transaction as fully undone
