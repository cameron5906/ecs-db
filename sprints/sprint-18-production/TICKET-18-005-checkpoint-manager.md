# TICKET-18-005: Checkpoint Manager

## Summary
Implement a checkpoint manager that creates periodic and fuzzy checkpoints. Checkpoints reduce recovery time by establishing known-good states in the database.

## Priority
High

## Estimated Effort
5 story points

## Technical Details

### Checkpoint Types

```rust
use std::time::{Duration, SystemTime};

/// Checkpoint record stored in WAL
#[derive(Debug, Clone)]
pub struct Checkpoint {
    /// Unique checkpoint ID
    pub id: CheckpointId,

    /// LSN where checkpoint begins
    pub lsn: LSN,

    /// Checkpoint type
    pub checkpoint_type: CheckpointType,

    /// Active transactions at checkpoint time
    pub active_transactions: HashMap<TransactionId, TransactionTableEntry>,

    /// Dirty pages at checkpoint time
    pub dirty_pages: HashMap<PageId, DirtyPageEntry>,

    /// Timestamp
    pub timestamp: SystemTime,

    /// Is this a clean shutdown checkpoint?
    pub is_clean_shutdown: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointType {
    /// Sharp checkpoint - all dirty pages flushed
    Sharp,

    /// Fuzzy checkpoint - dirty page table recorded, pages flushed lazily
    Fuzzy,

    /// Incremental checkpoint - only changed pages recorded
    Incremental,

    /// Clean shutdown checkpoint
    CleanShutdown,
}
```

### Checkpoint Manager

```rust
use std::sync::atomic::{AtomicU64, AtomicBool, Ordering};
use tokio::sync::Notify;

/// Manages checkpoint operations
pub struct CheckpointManager {
    /// WAL writer
    wal_writer: Arc<dyn WalWriter>,

    /// Buffer pool
    buffer_pool: Arc<BufferPool>,

    /// Transaction manager for active transaction list
    txn_manager: Arc<dyn TransactionManager>,

    /// Configuration
    config: CheckpointConfig,

    /// Next checkpoint ID
    next_checkpoint_id: AtomicU64,

    /// Last checkpoint info
    last_checkpoint: RwLock<Option<Checkpoint>>,

    /// Checkpoint in progress flag
    checkpoint_in_progress: AtomicBool,

    /// Shutdown signal
    shutdown: Notify,
}

#[derive(Debug, Clone)]
pub struct CheckpointConfig {
    /// Interval between checkpoints
    pub interval: Duration,

    /// Checkpoint type to use
    pub checkpoint_type: CheckpointType,

    /// Maximum dirty pages before forcing checkpoint
    pub max_dirty_pages: usize,

    /// Maximum WAL size before forcing checkpoint
    pub max_wal_size: u64,

    /// Enable automatic checkpointing
    pub auto_checkpoint: bool,

    /// Fuzzy checkpoint flush batch size
    pub flush_batch_size: usize,

    /// Flush delay for fuzzy checkpoints
    pub flush_delay: Duration,
}

impl Default for CheckpointConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(60),
            checkpoint_type: CheckpointType::Fuzzy,
            max_dirty_pages: 10000,
            max_wal_size: 100 * 1024 * 1024, // 100 MB
            auto_checkpoint: true,
            flush_batch_size: 100,
            flush_delay: Duration::from_millis(10),
        }
    }
}

impl CheckpointManager {
    pub fn new(
        wal_writer: Arc<dyn WalWriter>,
        buffer_pool: Arc<BufferPool>,
        txn_manager: Arc<dyn TransactionManager>,
        config: CheckpointConfig,
    ) -> Self {
        Self {
            wal_writer,
            buffer_pool,
            txn_manager,
            config,
            next_checkpoint_id: AtomicU64::new(1),
            last_checkpoint: RwLock::new(None),
            checkpoint_in_progress: AtomicBool::new(false),
            shutdown: Notify::new(),
        }
    }

    /// Start background checkpoint service
    pub fn start_service(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            manager.checkpoint_loop().await;
        })
    }

    /// Background checkpoint loop
    async fn checkpoint_loop(&self) {
        let mut interval = tokio::time::interval(self.config.interval);

        loop {
            tokio::select! {
                _ = interval.tick() => {
                    if self.config.auto_checkpoint {
                        if let Err(e) = self.create_checkpoint().await {
                            tracing::error!("Checkpoint failed: {}", e);
                        }
                    }
                }
                _ = self.shutdown.notified() => {
                    tracing::info!("Checkpoint service shutting down");
                    break;
                }
            }
        }
    }

    /// Create a checkpoint
    pub async fn create_checkpoint(&self) -> Result<Checkpoint, CheckpointError> {
        // Prevent concurrent checkpoints
        if self.checkpoint_in_progress.swap(true, Ordering::SeqCst) {
            return Err(CheckpointError::AlreadyInProgress);
        }

        let result = match self.config.checkpoint_type {
            CheckpointType::Sharp => self.create_sharp_checkpoint().await,
            CheckpointType::Fuzzy => self.create_fuzzy_checkpoint().await,
            CheckpointType::Incremental => self.create_incremental_checkpoint().await,
            CheckpointType::CleanShutdown => self.create_clean_shutdown_checkpoint().await,
        };

        self.checkpoint_in_progress.store(false, Ordering::SeqCst);
        result
    }

    /// Create a sharp checkpoint (all dirty pages flushed synchronously)
    async fn create_sharp_checkpoint(&self) -> Result<Checkpoint, CheckpointError> {
        let checkpoint_id = CheckpointId(
            self.next_checkpoint_id.fetch_add(1, Ordering::SeqCst)
        );

        tracing::info!("Starting sharp checkpoint {:?}", checkpoint_id);

        // Get current state
        let active_txns = self.txn_manager.get_active_transactions();
        let dirty_pages = self.buffer_pool.get_dirty_pages().await;

        // Write checkpoint begin
        let begin_lsn = self.wal_writer.write_record(&WalRecord {
            lsn: LSN::INVALID,
            record_type: WalRecordType::CheckpointBegin {
                active_transactions: active_txns.keys().copied().collect(),
            },
            checksum: 0,
        }).await?;

        // Flush all dirty pages
        self.buffer_pool.flush_all().await?;

        // Write checkpoint end
        self.wal_writer.write_record(&WalRecord {
            lsn: LSN::INVALID,
            record_type: WalRecordType::CheckpointEnd {
                transaction_table: active_txns.clone(),
                dirty_page_table: HashMap::new(), // All pages flushed
            },
            checksum: 0,
        }).await?;

        // Force WAL to disk
        self.wal_writer.sync().await?;

        let checkpoint = Checkpoint {
            id: checkpoint_id,
            lsn: begin_lsn,
            checkpoint_type: CheckpointType::Sharp,
            active_transactions: active_txns,
            dirty_pages: HashMap::new(),
            timestamp: SystemTime::now(),
            is_clean_shutdown: false,
        };

        *self.last_checkpoint.write() = Some(checkpoint.clone());

        tracing::info!("Sharp checkpoint {:?} completed at LSN {:?}", checkpoint_id, begin_lsn);

        Ok(checkpoint)
    }

    /// Create a fuzzy checkpoint (dirty pages recorded, flushed lazily)
    async fn create_fuzzy_checkpoint(&self) -> Result<Checkpoint, CheckpointError> {
        let checkpoint_id = CheckpointId(
            self.next_checkpoint_id.fetch_add(1, Ordering::SeqCst)
        );

        tracing::info!("Starting fuzzy checkpoint {:?}", checkpoint_id);

        // Get current state
        let active_txns = self.txn_manager.get_active_transactions();
        let dirty_pages = self.buffer_pool.get_dirty_pages().await;

        // Write checkpoint begin
        let begin_lsn = self.wal_writer.write_record(&WalRecord {
            lsn: LSN::INVALID,
            record_type: WalRecordType::CheckpointBegin {
                active_transactions: active_txns.keys().copied().collect(),
            },
            checksum: 0,
        }).await?;

        // Write checkpoint end with dirty page table
        self.wal_writer.write_record(&WalRecord {
            lsn: LSN::INVALID,
            record_type: WalRecordType::CheckpointEnd {
                transaction_table: active_txns.clone(),
                dirty_page_table: dirty_pages.clone(),
            },
            checksum: 0,
        }).await?;

        // Force WAL to disk
        self.wal_writer.sync().await?;

        let checkpoint = Checkpoint {
            id: checkpoint_id,
            lsn: begin_lsn,
            checkpoint_type: CheckpointType::Fuzzy,
            active_transactions: active_txns,
            dirty_pages: dirty_pages.clone(),
            timestamp: SystemTime::now(),
            is_clean_shutdown: false,
        };

        *self.last_checkpoint.write() = Some(checkpoint.clone());

        // Start background page flushing
        self.start_lazy_flush(dirty_pages).await;

        tracing::info!("Fuzzy checkpoint {:?} completed at LSN {:?}", checkpoint_id, begin_lsn);

        Ok(checkpoint)
    }

    /// Lazy flush for fuzzy checkpoint
    async fn start_lazy_flush(&self, dirty_pages: HashMap<PageId, DirtyPageEntry>) {
        let buffer_pool = self.buffer_pool.clone();
        let batch_size = self.config.flush_batch_size;
        let delay = self.config.flush_delay;

        tokio::spawn(async move {
            let pages: Vec<_> = dirty_pages.keys().copied().collect();

            for chunk in pages.chunks(batch_size) {
                for page_id in chunk {
                    if let Err(e) = buffer_pool.flush_page(*page_id).await {
                        tracing::warn!("Failed to flush page {:?}: {}", page_id, e);
                    }
                }
                tokio::time::sleep(delay).await;
            }

            tracing::debug!("Lazy flush completed for {} pages", pages.len());
        });
    }

    /// Create an incremental checkpoint
    async fn create_incremental_checkpoint(&self) -> Result<Checkpoint, CheckpointError> {
        // Similar to fuzzy but only records pages changed since last checkpoint
        let last = self.last_checkpoint.read().clone();
        let last_lsn = last.map(|c| c.lsn).unwrap_or(LSN::INVALID);

        // Get pages dirtied since last checkpoint
        let dirty_pages = self.buffer_pool.get_pages_dirtied_since(last_lsn).await;

        // Rest similar to fuzzy checkpoint
        self.create_fuzzy_checkpoint().await
    }

    /// Create a clean shutdown checkpoint
    pub async fn create_clean_shutdown_checkpoint(&self) -> Result<Checkpoint, CheckpointError> {
        let checkpoint_id = CheckpointId(
            self.next_checkpoint_id.fetch_add(1, Ordering::SeqCst)
        );

        tracing::info!("Creating clean shutdown checkpoint {:?}", checkpoint_id);

        // Ensure no active transactions
        let active_txns = self.txn_manager.get_active_transactions();
        if !active_txns.is_empty() {
            return Err(CheckpointError::ActiveTransactions(active_txns.len()));
        }

        // Flush all dirty pages
        self.buffer_pool.flush_all().await?;

        // Write checkpoint
        let begin_lsn = self.wal_writer.write_record(&WalRecord {
            lsn: LSN::INVALID,
            record_type: WalRecordType::CheckpointBegin {
                active_transactions: Vec::new(),
            },
            checksum: 0,
        }).await?;

        self.wal_writer.write_record(&WalRecord {
            lsn: LSN::INVALID,
            record_type: WalRecordType::CheckpointEnd {
                transaction_table: HashMap::new(),
                dirty_page_table: HashMap::new(),
            },
            checksum: 0,
        }).await?;

        self.wal_writer.sync().await?;

        let checkpoint = Checkpoint {
            id: checkpoint_id,
            lsn: begin_lsn,
            checkpoint_type: CheckpointType::CleanShutdown,
            active_transactions: HashMap::new(),
            dirty_pages: HashMap::new(),
            timestamp: SystemTime::now(),
            is_clean_shutdown: true,
        };

        *self.last_checkpoint.write() = Some(checkpoint.clone());

        // Write clean shutdown marker
        self.write_clean_shutdown_marker(begin_lsn).await?;

        tracing::info!("Clean shutdown checkpoint completed");

        Ok(checkpoint)
    }

    /// Write marker file for clean shutdown
    async fn write_clean_shutdown_marker(&self, lsn: LSN) -> Result<(), CheckpointError> {
        // Write LSN to marker file
        // This file is deleted on startup after recovery
        Ok(())
    }

    /// Get last checkpoint
    pub async fn get_last_checkpoint(&self) -> Result<Option<Checkpoint>, CheckpointError> {
        Ok(self.last_checkpoint.read().clone())
    }

    /// Force a checkpoint due to resource pressure
    pub async fn force_checkpoint(&self, reason: ForceReason) -> Result<Checkpoint, CheckpointError> {
        tracing::info!("Forcing checkpoint due to {:?}", reason);
        self.create_checkpoint().await
    }

    /// Shutdown the checkpoint service
    pub fn shutdown(&self) {
        self.shutdown.notify_one();
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ForceReason {
    WalSizeExceeded,
    DirtyPagesExceeded,
    ManualRequest,
    PreShutdown,
}

#[derive(Debug, thiserror::Error)]
pub enum CheckpointError {
    #[error("Checkpoint already in progress")]
    AlreadyInProgress,

    #[error("Active transactions present: {0}")]
    ActiveTransactions(usize),

    #[error("WAL error: {0}")]
    WalError(#[from] RecoveryError),

    #[error("IO error: {0}")]
    IoError(#[from] std::io::Error),
}
```

### Checkpoint Trigger Logic

```rust
impl CheckpointManager {
    /// Check if checkpoint should be triggered
    pub async fn should_checkpoint(&self) -> Option<ForceReason> {
        // Check WAL size
        if let Ok(wal_size) = self.wal_writer.current_size().await {
            if wal_size > self.config.max_wal_size {
                return Some(ForceReason::WalSizeExceeded);
            }
        }

        // Check dirty page count
        if let Ok(dirty_count) = self.buffer_pool.dirty_page_count().await {
            if dirty_count > self.config.max_dirty_pages {
                return Some(ForceReason::DirtyPagesExceeded);
            }
        }

        None
    }
}
```

## Acceptance Criteria
- [ ] `CheckpointManager` creates periodic checkpoints
- [ ] Sharp checkpoint flushes all dirty pages synchronously
- [ ] Fuzzy checkpoint records dirty pages, flushes lazily
- [ ] Clean shutdown checkpoint marks database as cleanly stopped
- [ ] Checkpoint prevents concurrent execution
- [ ] Background service runs at configured interval
- [ ] Force checkpoint on WAL size or dirty page thresholds
- [ ] Checkpoint records stored in WAL
- [ ] Lazy flush for fuzzy checkpoints
- [ ] Integration with recovery manager
- [ ] Unit tests for checkpoint scenarios

## Dependencies
- TICKET-18-001: ARIES Recovery - Analysis Phase
- TICKET-18-004: Crash Recovery Integration

## Blocked By
- TICKET-18-004

## Notes
- Fuzzy checkpoints have lower impact on throughput
- Sharp checkpoints provide faster recovery
- Clean shutdown prevents unnecessary recovery
- Checkpoint interval trades recovery time vs performance
