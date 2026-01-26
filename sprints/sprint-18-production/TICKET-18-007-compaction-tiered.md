# TICKET-18-007: Compaction - Tiered Strategy

## Summary
Implement tiered (size-tiered) compaction strategy for L0-L2. Tiered compaction provides better write throughput at the cost of higher space amplification.

## Priority
High

## Estimated Effort
5 story points

## Technical Details

### Tiered Compaction Concept

In tiered (size-tiered) compaction:
- Files are grouped by size into tiers
- When a tier has enough files, they are merged into a larger file
- Better write amplification than leveled
- Higher space amplification and read amplification

### Configuration

```rust
/// Configuration for tiered compaction
#[derive(Debug, Clone)]
pub struct TieredCompactionConfig {
    /// Minimum number of files in a tier before compaction
    pub min_files_per_tier: usize,

    /// Maximum number of files in a tier
    pub max_files_per_tier: usize,

    /// Size ratio between tiers
    pub size_ratio: f64,

    /// Minimum file size to start new tier
    pub min_file_size: u64,

    /// Maximum file size
    pub max_file_size: u64,

    /// Number of tiers before switching to leveled
    pub max_tiers: u32,
}

impl Default for TieredCompactionConfig {
    fn default() -> Self {
        Self {
            min_files_per_tier: 4,
            max_files_per_tier: 8,
            size_ratio: 4.0,
            min_file_size: 4 * 1024 * 1024, // 4 MB
            max_file_size: 256 * 1024 * 1024, // 256 MB
            max_tiers: 3, // L0, L1, L2
        }
    }
}
```

### Tier Structure

```rust
/// A tier in tiered compaction
#[derive(Debug)]
pub struct Tier {
    /// Tier number
    pub tier_num: u32,

    /// Minimum file size for this tier
    pub min_size: u64,

    /// Maximum file size for this tier
    pub max_size: u64,

    /// Files in this tier
    pub files: Vec<SSTableInfo>,
}

impl Tier {
    pub fn new(tier_num: u32, min_size: u64, size_ratio: f64) -> Self {
        let max_size = (min_size as f64 * size_ratio) as u64;
        Self {
            tier_num,
            min_size,
            max_size,
            files: Vec::new(),
        }
    }

    /// Check if a file belongs in this tier
    pub fn accepts(&self, size: u64) -> bool {
        size >= self.min_size && size < self.max_size
    }

    /// Get total size of files in this tier
    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|f| f.size_bytes).sum()
    }

    /// Check if tier needs compaction
    pub fn needs_compaction(&self, min_files: usize) -> bool {
        self.files.len() >= min_files
    }
}
```

### Tiered Compaction Manager

```rust
/// Tiered compaction strategy
pub struct TieredCompaction {
    /// Tiers in the LSM tree
    tiers: Vec<Tier>,

    /// Configuration
    config: TieredCompactionConfig,

    /// File manager
    file_manager: Arc<SSTableFileManager>,

    /// Statistics
    stats: CompactionStats,
}

impl TieredCompaction {
    pub fn new(config: TieredCompactionConfig, file_manager: Arc<SSTableFileManager>) -> Self {
        let mut tiers = Vec::new();
        let mut min_size = config.min_file_size;

        for i in 0..config.max_tiers {
            tiers.push(Tier::new(i, min_size, config.size_ratio));
            min_size = (min_size as f64 * config.size_ratio) as u64;
        }

        Self {
            tiers,
            config,
            file_manager,
            stats: CompactionStats::default(),
        }
    }

    /// Add a new SSTable file
    pub fn add_file(&mut self, file: SSTableInfo) {
        // Find the appropriate tier
        for tier in &mut self.tiers {
            if tier.accepts(file.size_bytes) {
                tier.files.push(file);
                return;
            }
        }

        // File is larger than any tier - add to last tier
        if let Some(tier) = self.tiers.last_mut() {
            tier.files.push(file);
        }
    }

    /// Check if any tier needs compaction
    pub fn needs_compaction(&self) -> Option<TieredCompactionTask> {
        for tier in &self.tiers {
            if tier.needs_compaction(self.config.min_files_per_tier) {
                return Some(self.create_compaction_task(tier));
            }
        }
        None
    }

    /// Create a compaction task for a tier
    fn create_compaction_task(&self, tier: &Tier) -> TieredCompactionTask {
        // Select files to compact
        // Strategy: select oldest files up to max_files_per_tier
        let mut files: Vec<_> = tier.files.iter().cloned().collect();
        files.sort_by_key(|f| f.created_at);

        let selected: Vec<_> = files.into_iter()
            .take(self.config.max_files_per_tier)
            .collect();

        TieredCompactionTask {
            tier_num: tier.tier_num,
            input_files: selected,
        }
    }

    /// Execute a tiered compaction
    pub async fn execute_compaction(
        &mut self,
        task: TieredCompactionTask,
    ) -> Result<CompactionResult, CompactionError> {
        tracing::info!(
            "Executing tiered compaction for tier {}, {} files",
            task.tier_num,
            task.input_files.len()
        );

        let start_time = std::time::Instant::now();
        let bytes_read: u64 = task.input_files.iter().map(|f| f.size_bytes).sum();

        // Create merge iterator
        let merge_iter = self.create_merge_iterator(&task.input_files).await?;

        // Write single output file
        let output_file = self.write_output_file(merge_iter).await?;
        let bytes_written = output_file.size_bytes;

        // Update tiers
        self.update_after_compaction(&task, output_file.clone())?;

        // Delete old files
        for file in &task.input_files {
            self.file_manager.delete_sstable(&file.path).await?;
        }

        // Update stats
        self.stats.compactions_completed += 1;
        self.stats.bytes_read += bytes_read;
        self.stats.bytes_written += bytes_written;
        self.stats.files_created += 1;
        self.stats.files_deleted += task.input_files.len() as u64;

        Ok(CompactionResult {
            duration: start_time.elapsed(),
            bytes_read,
            bytes_written,
            files_created: 1,
            files_deleted: task.input_files.len(),
        })
    }

    /// Create merge iterator over input files
    async fn create_merge_iterator(
        &self,
        files: &[SSTableInfo],
    ) -> Result<impl Iterator<Item = (Vec<u8>, Vec<u8>)>, CompactionError> {
        let mut iterators = Vec::new();
        for file in files {
            let reader = self.file_manager.open_sstable(&file.path).await?;
            iterators.push(reader.iter());
        }
        Ok(MergeIterator::new(iterators))
    }

    /// Write merged output to a single file
    async fn write_output_file(
        &self,
        iter: impl Iterator<Item = (Vec<u8>, Vec<u8>)>,
    ) -> Result<SSTableInfo, CompactionError> {
        let path = self.file_manager.new_sstable_path(0).await?;
        let mut writer = SSTableWriter::new(&path, 0).await?;

        for (key, value) in iter {
            writer.write(&key, &value).await?;
        }

        writer.finish().await
    }

    /// Update tiers after compaction
    fn update_after_compaction(
        &mut self,
        task: &TieredCompactionTask,
        new_file: SSTableInfo,
    ) -> Result<(), CompactionError> {
        // Remove compacted files from their tier
        let tier = &mut self.tiers[task.tier_num as usize];
        tier.files.retain(|f| !task.input_files.iter().any(|i| i.id == f.id));

        // Add new file to appropriate tier
        self.add_file(new_file);

        Ok(())
    }

    /// Get write amplification factor
    pub fn write_amplification(&self) -> f64 {
        if self.stats.bytes_read == 0 {
            return 1.0;
        }
        self.stats.bytes_written as f64 / self.stats.bytes_read as f64
    }

    /// Get space amplification factor
    pub fn space_amplification(&self) -> f64 {
        let total_size: u64 = self.tiers.iter().map(|t| t.total_size()).sum();
        let live_size = self.estimate_live_data_size();

        if live_size == 0 {
            return 1.0;
        }

        total_size as f64 / live_size as f64
    }

    /// Estimate live data size (excluding duplicates/deletes)
    fn estimate_live_data_size(&self) -> u64 {
        // Approximate: use largest tier size as estimate
        self.tiers.iter()
            .map(|t| t.total_size())
            .max()
            .unwrap_or(0)
    }
}

/// Task for tiered compaction
#[derive(Debug)]
pub struct TieredCompactionTask {
    pub tier_num: u32,
    pub input_files: Vec<SSTableInfo>,
}
```

### Size Estimation for Tier Selection

```rust
impl TieredCompaction {
    /// Estimate output size for planning
    pub fn estimate_output_size(&self, input_files: &[SSTableInfo]) -> u64 {
        // Sum of input sizes minus estimated duplicates
        let total_input: u64 = input_files.iter().map(|f| f.size_bytes).sum();

        // Assume 10-20% overlap for tiered compaction
        let overlap_factor = 0.85;

        (total_input as f64 * overlap_factor) as u64
    }

    /// Calculate compaction score for prioritization
    pub fn compaction_score(&self, tier: &Tier) -> f64 {
        let file_count = tier.files.len() as f64;
        let trigger = self.config.min_files_per_tier as f64;

        // Score based on how far over the trigger we are
        if file_count < trigger {
            file_count / trigger
        } else {
            1.0 + (file_count - trigger) / trigger
        }
    }

    /// Get compaction priority ordering
    pub fn get_priority_order(&self) -> Vec<u32> {
        let mut scores: Vec<(u32, f64)> = self.tiers.iter()
            .map(|t| (t.tier_num, self.compaction_score(t)))
            .collect();

        scores.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        scores.into_iter().map(|(tier, _)| tier).collect()
    }
}
```

### Integration with Minor Compaction

```rust
/// Minor compaction from memtable to L0
pub struct MinorCompaction {
    tiered: TieredCompaction,
    memtable_size_threshold: usize,
}

impl MinorCompaction {
    /// Flush memtable to new SSTable
    pub async fn flush_memtable(
        &mut self,
        memtable: &MemTable,
    ) -> Result<SSTableInfo, CompactionError> {
        let path = self.tiered.file_manager.new_sstable_path(0).await?;
        let mut writer = SSTableWriter::new(&path, 0).await?;

        for (key, value) in memtable.iter() {
            writer.write(key, value).await?;
        }

        let file = writer.finish().await?;

        // Add to tiered compaction
        self.tiered.add_file(file.clone());

        // Trigger compaction check
        if let Some(task) = self.tiered.needs_compaction() {
            self.tiered.execute_compaction(task).await?;
        }

        Ok(file)
    }
}
```

## Acceptance Criteria
- [ ] `TieredCompaction` groups files by size into tiers
- [ ] Compaction triggered when tier has min_files_per_tier
- [ ] Files merged into single larger output file
- [ ] Output file placed in appropriate tier
- [ ] MergeIterator correctly handles overlapping keys
- [ ] Write amplification tracked and reported
- [ ] Space amplification estimated
- [ ] Compaction scoring for prioritization
- [ ] Integration with memtable flush
- [ ] Old files deleted after compaction
- [ ] Unit tests for tiered compaction scenarios

## Dependencies
- TICKET-18-006: Compaction - Leveled Strategy (shared utilities)
- Existing SSTable implementation

## Blocked By
- None

## Notes
- Tiered has ~4x write amplification vs ~10x for leveled
- Space amplification can be 2-10x
- Better for write-heavy workloads
- Used for L0-L2 in hybrid strategy
