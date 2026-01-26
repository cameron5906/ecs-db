# TICKET-18-002: ARIES Recovery - Redo Phase

## Summary
Implement the Redo phase of ARIES recovery. This phase replays all changes from the WAL to restore the database to its state at the time of the crash, ensuring idempotent application.

## Priority
Critical

## Estimated Effort
5 story points

## Technical Details

### Redo Phase Concept

The redo phase:
1. Starts from the minimum recovery LSN in the dirty page table
2. Replays ALL logged changes (both committed and uncommitted)
3. Uses page LSN to determine if redo is needed (idempotency)
4. Restores database to exact crash-time state

### Page LSN Tracking

```rust
/// Page header with LSN for recovery
#[derive(Debug, Clone)]
pub struct PageHeader {
    /// LSN of last update applied to this page
    pub page_lsn: LSN,

    /// Page checksum
    pub checksum: u32,

    /// Page type
    pub page_type: PageType,

    /// Free space offset
    pub free_space_offset: u16,
}

impl PageHeader {
    pub const SIZE: usize = 24;

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, RecoveryError> {
        if bytes.len() < Self::SIZE {
            return Err(RecoveryError::CorruptedPage("Header too small".into()));
        }

        Ok(Self {
            page_lsn: LSN(u64::from_le_bytes(bytes[0..8].try_into().unwrap())),
            checksum: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            page_type: PageType::from_u8(bytes[12]),
            free_space_offset: u16::from_le_bytes(bytes[14..16].try_into().unwrap()),
        })
    }

    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut bytes = [0u8; Self::SIZE];
        bytes[0..8].copy_from_slice(&self.page_lsn.0.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.checksum.to_le_bytes());
        bytes[12] = self.page_type.to_u8();
        bytes[14..16].copy_from_slice(&self.free_space_offset.to_le_bytes());
        bytes
    }
}

#[derive(Debug, Clone, Copy)]
pub enum PageType {
    Data,
    Index,
    Overflow,
    Free,
}
```

### Redo Phase Implementation

```rust
/// ARIES Redo Phase
pub struct RedoPhase {
    /// WAL reader
    wal_reader: Arc<dyn WalReader>,

    /// Buffer pool for page access
    buffer_pool: Arc<BufferPool>,

    /// Analysis result
    analysis: AnalysisResult,

    /// Statistics
    stats: RedoStats,
}

#[derive(Debug, Default)]
pub struct RedoStats {
    pub records_processed: u64,
    pub records_redone: u64,
    pub records_skipped: u64,
    pub pages_touched: u64,
}

impl RedoPhase {
    pub fn new(
        wal_reader: Arc<dyn WalReader>,
        buffer_pool: Arc<BufferPool>,
        analysis: AnalysisResult,
    ) -> Self {
        Self {
            wal_reader,
            buffer_pool,
            analysis,
            stats: RedoStats::default(),
        }
    }

    /// Run the redo phase
    pub async fn redo(&mut self) -> Result<RedoStats, RecoveryError> {
        tracing::info!("Starting redo phase from LSN {:?}", self.analysis.redo_lsn);

        let mut current_lsn = self.analysis.redo_lsn;

        while current_lsn <= self.analysis.end_of_log_lsn {
            if let Some(record) = self.wal_reader.read_record(current_lsn)? {
                self.process_record(&record).await?;
                current_lsn = record.lsn.next();
            } else {
                break;
            }
        }

        tracing::info!(
            "Redo complete: {} processed, {} redone, {} skipped",
            self.stats.records_processed,
            self.stats.records_redone,
            self.stats.records_skipped
        );

        Ok(self.stats.clone())
    }

    /// Process a single record for redo
    async fn process_record(&mut self, record: &WalRecord) -> Result<(), RecoveryError> {
        self.stats.records_processed += 1;

        match &record.record_type {
            WalRecordType::Update { page_id, after_image, .. } => {
                self.redo_update(record.lsn, *page_id, after_image).await?;
            }

            WalRecordType::CLR { page_id, compensation, .. } => {
                self.redo_clr(record.lsn, *page_id, compensation).await?;
            }

            // Other record types don't require redo
            WalRecordType::Begin { .. } |
            WalRecordType::Commit { .. } |
            WalRecordType::Abort { .. } |
            WalRecordType::End { .. } |
            WalRecordType::CheckpointBegin { .. } |
            WalRecordType::CheckpointEnd { .. } => {
                self.stats.records_skipped += 1;
            }
        }

        Ok(())
    }

    /// Redo an update operation
    async fn redo_update(
        &mut self,
        lsn: LSN,
        page_id: PageId,
        after_image: &[u8],
    ) -> Result<(), RecoveryError> {
        // Check if page is in dirty page table
        if !self.should_redo(lsn, page_id)? {
            self.stats.records_skipped += 1;
            return Ok(());
        }

        // Get page from buffer pool
        let page = self.buffer_pool.get_page(page_id).await?;
        let mut page_guard = page.write().await;

        // Check page LSN for idempotency
        let page_header = PageHeader::from_bytes(page_guard.data())?;

        if page_header.page_lsn >= lsn {
            // Already applied, skip
            self.stats.records_skipped += 1;
            return Ok(());
        }

        // Apply the after image
        self.apply_after_image(&mut page_guard, after_image)?;

        // Update page LSN
        self.update_page_lsn(&mut page_guard, lsn)?;

        // Mark page as dirty
        page_guard.set_dirty(true);

        self.stats.records_redone += 1;
        self.stats.pages_touched += 1;

        Ok(())
    }

    /// Redo a compensation log record
    async fn redo_clr(
        &mut self,
        lsn: LSN,
        page_id: PageId,
        compensation: &[u8],
    ) -> Result<(), RecoveryError> {
        // CLR redo is similar to update redo
        if !self.should_redo(lsn, page_id)? {
            self.stats.records_skipped += 1;
            return Ok(());
        }

        let page = self.buffer_pool.get_page(page_id).await?;
        let mut page_guard = page.write().await;

        let page_header = PageHeader::from_bytes(page_guard.data())?;

        if page_header.page_lsn >= lsn {
            self.stats.records_skipped += 1;
            return Ok(());
        }

        // Apply compensation
        self.apply_compensation(&mut page_guard, compensation)?;

        // Update page LSN
        self.update_page_lsn(&mut page_guard, lsn)?;

        page_guard.set_dirty(true);

        self.stats.records_redone += 1;
        self.stats.pages_touched += 1;

        Ok(())
    }

    /// Determine if a record should be redone
    fn should_redo(&self, lsn: LSN, page_id: PageId) -> Result<bool, RecoveryError> {
        // Check if page is in dirty page table
        match self.analysis.dirty_page_table.get(&page_id) {
            Some(entry) => {
                // Only redo if LSN >= recovery LSN for this page
                Ok(lsn >= entry.recovery_lsn)
            }
            None => {
                // Page not in dirty page table, no redo needed
                Ok(false)
            }
        }
    }

    /// Apply after image to page
    fn apply_after_image(
        &self,
        page: &mut PageGuard,
        after_image: &[u8],
    ) -> Result<(), RecoveryError> {
        // The after image contains the changes to apply
        // Format depends on update type (full page, partial, etc.)
        let data = page.data_mut();

        // For simplicity, assume after_image is (offset, data)
        if after_image.len() < 4 {
            return Err(RecoveryError::CorruptedWal("Invalid after image".into()));
        }

        let offset = u32::from_le_bytes(after_image[0..4].try_into().unwrap()) as usize;
        let update_data = &after_image[4..];

        if offset + update_data.len() > data.len() {
            return Err(RecoveryError::CorruptedWal("After image exceeds page size".into()));
        }

        data[offset..offset + update_data.len()].copy_from_slice(update_data);

        Ok(())
    }

    /// Apply compensation to page (undo operation result)
    fn apply_compensation(
        &self,
        page: &mut PageGuard,
        compensation: &[u8],
    ) -> Result<(), RecoveryError> {
        // Similar to after image application
        self.apply_after_image(page, compensation)
    }

    /// Update the page LSN
    fn update_page_lsn(&self, page: &mut PageGuard, lsn: LSN) -> Result<(), RecoveryError> {
        let data = page.data_mut();
        data[0..8].copy_from_slice(&lsn.0.to_le_bytes());
        Ok(())
    }
}
```

### Parallel Redo Optimization

```rust
/// Parallel redo for improved recovery performance
pub struct ParallelRedoPhase {
    /// Number of worker threads
    num_workers: usize,

    /// Per-page redo queues
    page_queues: HashMap<PageId, Vec<WalRecord>>,

    /// Base redo phase
    base: RedoPhase,
}

impl ParallelRedoPhase {
    pub fn new(base: RedoPhase, num_workers: usize) -> Self {
        Self {
            num_workers,
            page_queues: HashMap::new(),
            base,
        }
    }

    /// Partition records by page for parallel execution
    pub fn partition_records(&mut self) -> Result<(), RecoveryError> {
        let mut current_lsn = self.base.analysis.redo_lsn;

        while current_lsn <= self.base.analysis.end_of_log_lsn {
            if let Some(record) = self.base.wal_reader.read_record(current_lsn)? {
                if let Some(page_id) = self.get_page_id(&record) {
                    self.page_queues
                        .entry(page_id)
                        .or_default()
                        .push(record.clone());
                }
                current_lsn = record.lsn.next();
            } else {
                break;
            }
        }

        Ok(())
    }

    /// Get page ID from record if applicable
    fn get_page_id(&self, record: &WalRecord) -> Option<PageId> {
        match &record.record_type {
            WalRecordType::Update { page_id, .. } => Some(*page_id),
            WalRecordType::CLR { page_id, .. } => Some(*page_id),
            _ => None,
        }
    }

    /// Run parallel redo
    pub async fn redo_parallel(&mut self) -> Result<RedoStats, RecoveryError> {
        self.partition_records()?;

        // Process each page's records in parallel
        // Records for the same page must be processed in order
        let mut handles = Vec::new();

        for (page_id, records) in self.page_queues.drain() {
            let buffer_pool = self.base.buffer_pool.clone();
            let analysis = self.base.analysis.clone();

            handles.push(tokio::spawn(async move {
                let mut stats = RedoStats::default();

                for record in records {
                    // Process record for this page
                    // (simplified - actual implementation would share more logic)
                    stats.records_processed += 1;
                }

                stats
            }));
        }

        // Collect results
        let mut total_stats = RedoStats::default();
        for handle in handles {
            let stats = handle.await.map_err(|e| RecoveryError::CorruptedWal(e.to_string()))?;
            total_stats.records_processed += stats.records_processed;
            total_stats.records_redone += stats.records_redone;
            total_stats.records_skipped += stats.records_skipped;
        }

        Ok(total_stats)
    }
}
```

### Buffer Pool Integration

```rust
/// Buffer pool interface for recovery
#[async_trait]
pub trait BufferPool: Send + Sync {
    /// Get a page, loading from disk if necessary
    async fn get_page(&self, page_id: PageId) -> Result<Arc<RwLock<Page>>, RecoveryError>;

    /// Flush dirty pages to disk
    async fn flush_all(&self) -> Result<(), RecoveryError>;

    /// Checkpoint buffer pool
    async fn checkpoint(&self) -> Result<(), RecoveryError>;
}

/// Page in buffer pool
pub struct Page {
    data: Vec<u8>,
    dirty: bool,
}

impl Page {
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn data_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }

    pub fn set_dirty(&mut self, dirty: bool) {
        self.dirty = dirty;
    }
}
```

## Acceptance Criteria
- [ ] `RedoPhase` processes all records from redo LSN to end of log
- [ ] Page LSN check ensures idempotent redo
- [ ] Update and CLR records properly applied to pages
- [ ] Dirty page table used to skip unnecessary redo
- [ ] Page LSN updated after each redo operation
- [ ] `RedoStats` tracks processed, redone, and skipped records
- [ ] Parallel redo optimization for multi-core systems
- [ ] Buffer pool integration for page access
- [ ] Error handling for corrupted pages/records
- [ ] Unit tests for redo scenarios

## Dependencies
- TICKET-18-001: ARIES Recovery - Analysis Phase
- Existing buffer pool implementation

## Blocked By
- TICKET-18-001

## Notes
- Redo is "history repeating" - all changes are replayed
- Page LSN provides idempotency for crash during redo
- Parallel redo can significantly speed up recovery
- Pages must be flushed after redo before undo begins
