# TICKET-18-006: Compaction - Leveled Strategy

## Summary
Implement leveled compaction strategy with level size ratios and sorted runs. Leveled compaction provides predictable read performance and space amplification at the cost of higher write amplification.

## Priority
High

## Estimated Effort
8 story points

## Technical Details

### Leveled Compaction Concept

In leveled compaction:
- Level 0: Unsorted files from memtable flushes
- Level 1+: Sorted runs with no overlapping key ranges
- Each level is ~10x larger than the previous
- Compaction merges files from level N into level N+1

### Data Structures

```rust
use std::collections::BTreeMap;
use std::path::PathBuf;

/// SSTable file metadata
#[derive(Debug, Clone)]
pub struct SSTableInfo {
    /// Unique file identifier
    pub id: SSTableId,

    /// Level in the LSM tree
    pub level: u32,

    /// Minimum key in this table
    pub min_key: Vec<u8>,

    /// Maximum key in this table
    pub max_key: Vec<u8>,

    /// File size in bytes
    pub size_bytes: u64,

    /// Number of entries
    pub entry_count: u64,

    /// Creation timestamp
    pub created_at: u64,

    /// File path
    pub path: PathBuf,

    /// Bloom filter for this table
    pub bloom_filter: Option<BloomFilter>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SSTableId(pub u64);

/// Level in the LSM tree
#[derive(Debug)]
pub struct Level {
    /// Level number (0 = L0)
    pub level_num: u32,

    /// SSTables in this level
    pub tables: Vec<SSTableInfo>,

    /// Total size of this level
    pub total_size: u64,

    /// Maximum size for this level
    pub max_size: u64,
}

impl Level {
    pub fn is_full(&self) -> bool {
        self.total_size >= self.max_size
    }

    /// Get tables that overlap with a key range
    pub fn get_overlapping(&self, min_key: &[u8], max_key: &[u8]) -> Vec<&SSTableInfo> {
        self.tables.iter()
            .filter(|t| key_ranges_overlap(min_key, max_key, &t.min_key, &t.max_key))
            .collect()
    }
}

/// Check if two key ranges overlap
fn key_ranges_overlap(a_min: &[u8], a_max: &[u8], b_min: &[u8], b_max: &[u8]) -> bool {
    !(a_max < b_min || b_max < a_min)
}
```

### Leveled Compaction Manager

```rust
/// Configuration for leveled compaction
#[derive(Debug, Clone)]
pub struct LeveledCompactionConfig {
    /// Size of L0 (number of files before triggering compaction)
    pub l0_compaction_trigger: usize,

    /// Target size of L1 in bytes
    pub l1_max_size: u64,

    /// Level size ratio (each level is ratio times larger)
    pub level_ratio: f64,

    /// Maximum number of levels
    pub max_levels: u32,

    /// Target file size
    pub target_file_size: u64,

    /// Maximum bytes compacted per round
    pub max_compaction_bytes: u64,
}

impl Default for LeveledCompactionConfig {
    fn default() -> Self {
        Self {
            l0_compaction_trigger: 4,
            l1_max_size: 64 * 1024 * 1024, // 64 MB
            level_ratio: 10.0,
            max_levels: 7,
            target_file_size: 64 * 1024 * 1024, // 64 MB
            max_compaction_bytes: 512 * 1024 * 1024, // 512 MB
        }
    }
}

/// Leveled compaction strategy
pub struct LeveledCompaction {
    /// Levels in the LSM tree
    levels: Vec<Level>,

    /// Configuration
    config: LeveledCompactionConfig,

    /// File manager for creating/deleting SSTables
    file_manager: Arc<SSTableFileManager>,

    /// Statistics
    stats: CompactionStats,
}

#[derive(Debug, Default, Clone)]
pub struct CompactionStats {
    pub compactions_completed: u64,
    pub bytes_read: u64,
    pub bytes_written: u64,
    pub files_created: u64,
    pub files_deleted: u64,
    pub write_amplification: f64,
}

impl LeveledCompaction {
    pub fn new(config: LeveledCompactionConfig, file_manager: Arc<SSTableFileManager>) -> Self {
        let mut levels = Vec::with_capacity(config.max_levels as usize);

        // Initialize levels with size limits
        for i in 0..config.max_levels {
            let max_size = if i == 0 {
                // L0 uses file count, not size
                u64::MAX
            } else {
                (config.l1_max_size as f64 * config.level_ratio.powi((i - 1) as i32)) as u64
            };

            levels.push(Level {
                level_num: i,
                tables: Vec::new(),
                total_size: 0,
                max_size,
            });
        }

        Self {
            levels,
            config,
            file_manager,
            stats: CompactionStats::default(),
        }
    }

    /// Check if compaction is needed
    pub fn needs_compaction(&self) -> Option<CompactionTask> {
        // Check L0 first
        if self.levels[0].tables.len() >= self.config.l0_compaction_trigger {
            return Some(self.pick_l0_compaction());
        }

        // Check other levels
        for level in 1..self.levels.len() {
            if self.levels[level].is_full() {
                return Some(self.pick_level_compaction(level as u32));
            }
        }

        None
    }

    /// Pick files for L0 compaction
    fn pick_l0_compaction(&self) -> CompactionTask {
        // All L0 files must be compacted together (they may overlap)
        let l0_files: Vec<_> = self.levels[0].tables.iter().cloned().collect();

        // Find overlapping files in L1
        let (min_key, max_key) = self.get_key_range(&l0_files);
        let l1_overlapping = self.levels[1].get_overlapping(&min_key, &max_key);

        CompactionTask {
            input_level: 0,
            output_level: 1,
            input_files: l0_files,
            output_files_target: l1_overlapping.into_iter().cloned().collect(),
        }
    }

    /// Pick files for level N compaction
    fn pick_level_compaction(&self, level: u32) -> CompactionTask {
        let level_idx = level as usize;

        // Pick the oldest file in this level
        let oldest = self.levels[level_idx]
            .tables
            .iter()
            .min_by_key(|t| t.created_at)
            .cloned()
            .expect("Level should have files if full");

        // Find overlapping files in next level
        let next_level = level + 1;
        let overlapping = if (next_level as usize) < self.levels.len() {
            self.levels[next_level as usize]
                .get_overlapping(&oldest.min_key, &oldest.max_key)
                .into_iter()
                .cloned()
                .collect()
        } else {
            Vec::new()
        };

        CompactionTask {
            input_level: level,
            output_level: next_level,
            input_files: vec![oldest],
            output_files_target: overlapping,
        }
    }

    /// Get the key range spanning all files
    fn get_key_range(&self, files: &[SSTableInfo]) -> (Vec<u8>, Vec<u8>) {
        let min = files.iter().map(|f| &f.min_key).min().cloned().unwrap_or_default();
        let max = files.iter().map(|f| &f.max_key).max().cloned().unwrap_or_default();
        (min, max)
    }

    /// Execute a compaction task
    pub async fn execute_compaction(&mut self, task: CompactionTask) -> Result<CompactionResult, CompactionError> {
        tracing::info!(
            "Executing compaction L{} -> L{}, {} + {} files",
            task.input_level,
            task.output_level,
            task.input_files.len(),
            task.output_files_target.len()
        );

        let start_time = std::time::Instant::now();

        // Open all input files
        let mut input_files: Vec<_> = task.input_files.iter()
            .chain(task.output_files_target.iter())
            .collect();

        // Create merge iterator
        let merge_iter = self.create_merge_iterator(&input_files).await?;

        // Write output files
        let output_files = self.write_output_files(merge_iter, task.output_level).await?;

        // Calculate statistics
        let bytes_read: u64 = input_files.iter().map(|f| f.size_bytes).sum();
        let bytes_written: u64 = output_files.iter().map(|f| f.size_bytes).sum();

        // Update levels atomically
        self.update_levels(&task, &output_files)?;

        // Delete old files
        for file in task.input_files.iter().chain(task.output_files_target.iter()) {
            self.file_manager.delete_sstable(&file.path).await?;
        }

        // Update statistics
        self.stats.compactions_completed += 1;
        self.stats.bytes_read += bytes_read;
        self.stats.bytes_written += bytes_written;
        self.stats.files_created += output_files.len() as u64;
        self.stats.files_deleted += (task.input_files.len() + task.output_files_target.len()) as u64;
        self.stats.write_amplification = self.stats.bytes_written as f64 / self.stats.bytes_read as f64;

        Ok(CompactionResult {
            duration: start_time.elapsed(),
            bytes_read,
            bytes_written,
            files_created: output_files.len(),
            files_deleted: task.input_files.len() + task.output_files_target.len(),
        })
    }

    /// Create merge iterator over input files
    async fn create_merge_iterator(
        &self,
        files: &[&SSTableInfo],
    ) -> Result<impl Iterator<Item = (Vec<u8>, Vec<u8>)>, CompactionError> {
        // Open all files and create iterators
        let mut iterators = Vec::new();
        for file in files {
            let reader = self.file_manager.open_sstable(&file.path).await?;
            iterators.push(reader.iter());
        }

        // Create heap-based merge iterator
        Ok(MergeIterator::new(iterators))
    }

    /// Write output files from merged iterator
    async fn write_output_files(
        &self,
        iter: impl Iterator<Item = (Vec<u8>, Vec<u8>)>,
        level: u32,
    ) -> Result<Vec<SSTableInfo>, CompactionError> {
        let mut output_files = Vec::new();
        let mut current_writer: Option<SSTableWriter> = None;
        let mut current_size = 0u64;

        for (key, value) in iter {
            // Check if we need a new file
            if current_writer.is_none() || current_size >= self.config.target_file_size {
                // Finish current file
                if let Some(writer) = current_writer.take() {
                    output_files.push(writer.finish().await?);
                }

                // Start new file
                let path = self.file_manager.new_sstable_path(level).await?;
                current_writer = Some(SSTableWriter::new(&path, level).await?);
                current_size = 0;
            }

            // Write entry
            let writer = current_writer.as_mut().unwrap();
            let entry_size = writer.write(&key, &value).await?;
            current_size += entry_size;
        }

        // Finish last file
        if let Some(writer) = current_writer.take() {
            output_files.push(writer.finish().await?);
        }

        Ok(output_files)
    }

    /// Update level metadata after compaction
    fn update_levels(&mut self, task: &CompactionTask, new_files: &[SSTableInfo]) -> Result<(), CompactionError> {
        // Remove input files from their levels
        for file in &task.input_files {
            let level = &mut self.levels[task.input_level as usize];
            level.tables.retain(|t| t.id != file.id);
            level.total_size -= file.size_bytes;
        }

        for file in &task.output_files_target {
            let level = &mut self.levels[task.output_level as usize];
            level.tables.retain(|t| t.id != file.id);
            level.total_size -= file.size_bytes;
        }

        // Add new files to output level
        let output_level = &mut self.levels[task.output_level as usize];
        for file in new_files {
            output_level.total_size += file.size_bytes;
            output_level.tables.push(file.clone());
        }

        // Keep tables sorted by min_key
        output_level.tables.sort_by(|a, b| a.min_key.cmp(&b.min_key));

        Ok(())
    }
}

/// Task describing a compaction operation
#[derive(Debug, Clone)]
pub struct CompactionTask {
    pub input_level: u32,
    pub output_level: u32,
    pub input_files: Vec<SSTableInfo>,
    pub output_files_target: Vec<SSTableInfo>,
}

/// Result of a compaction operation
#[derive(Debug)]
pub struct CompactionResult {
    pub duration: std::time::Duration,
    pub bytes_read: u64,
    pub bytes_written: u64,
    pub files_created: usize,
    pub files_deleted: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum CompactionError {
    #[error("IO error: {0}")]
    IoError(#[from] std::io::Error),

    #[error("Corrupted SSTable: {0}")]
    CorruptedSSTable(String),

    #[error("Level overflow: {0}")]
    LevelOverflow(u32),
}
```

### Merge Iterator

```rust
use std::collections::BinaryHeap;
use std::cmp::Ordering;

/// Entry in the merge heap
struct MergeEntry<I> {
    key: Vec<u8>,
    value: Vec<u8>,
    iterator_idx: usize,
    iterator: I,
}

impl<I> Ord for MergeEntry<I> {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap by key, then by iterator index (older iterators first)
        other.key.cmp(&self.key)
            .then_with(|| other.iterator_idx.cmp(&self.iterator_idx))
    }
}

impl<I> PartialOrd for MergeEntry<I> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<I> PartialEq for MergeEntry<I> {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.iterator_idx == other.iterator_idx
    }
}

impl<I> Eq for MergeEntry<I> {}

/// Merge iterator over multiple sorted iterators
pub struct MergeIterator<I: Iterator<Item = (Vec<u8>, Vec<u8>)>> {
    heap: BinaryHeap<MergeEntry<I>>,
    last_key: Option<Vec<u8>>,
}

impl<I: Iterator<Item = (Vec<u8>, Vec<u8>)>> MergeIterator<I> {
    pub fn new(iterators: Vec<I>) -> Self {
        let mut heap = BinaryHeap::new();

        for (idx, mut iter) in iterators.into_iter().enumerate() {
            if let Some((key, value)) = iter.next() {
                heap.push(MergeEntry {
                    key,
                    value,
                    iterator_idx: idx,
                    iterator: iter,
                });
            }
        }

        Self { heap, last_key: None }
    }
}

impl<I: Iterator<Item = (Vec<u8>, Vec<u8>)>> Iterator for MergeIterator<I> {
    type Item = (Vec<u8>, Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        while let Some(mut entry) = self.heap.pop() {
            // Skip duplicates (keep the first one, which is from the newer file)
            let skip = self.last_key.as_ref().map(|k| k == &entry.key).unwrap_or(false);

            // Re-add iterator with next entry
            if let Some((next_key, next_value)) = entry.iterator.next() {
                self.heap.push(MergeEntry {
                    key: next_key,
                    value: next_value,
                    iterator_idx: entry.iterator_idx,
                    iterator: entry.iterator,
                });
            }

            if !skip {
                self.last_key = Some(entry.key.clone());
                return Some((entry.key, entry.value));
            }
        }

        None
    }
}
```

## Acceptance Criteria
- [ ] `LeveledCompaction` manages levels with size ratios
- [ ] L0 compaction triggered by file count
- [ ] L1+ compaction triggered by size
- [ ] Compaction selects files with overlapping key ranges
- [ ] `MergeIterator` correctly merges sorted inputs
- [ ] Duplicate keys resolved (newest wins)
- [ ] Output files respect target size
- [ ] Level metadata updated atomically
- [ ] Old files deleted after compaction
- [ ] Statistics track write amplification
- [ ] Unit tests for compaction scenarios

## Dependencies
- Existing SSTable implementation

## Blocked By
- None

## Notes
- Leveled compaction has ~10x write amplification
- Provides consistent read latency
- Level ratio of 10 is standard
- L0 is special case (files may overlap)
