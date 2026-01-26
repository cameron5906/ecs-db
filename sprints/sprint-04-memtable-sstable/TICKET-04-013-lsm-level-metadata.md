# TICKET-04-013: LSM Level Metadata

## Metadata
- **Sprint:** 04
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-04-004, TICKET-04-008
- **Blocks:** Sprint 18 Compaction (TICKET-18-006, TICKET-18-007, TICKET-18-008)

## Description

Implement the LSM level metadata structure that tracks which SSTable files belong to which level, their key ranges, sequence numbers, and other metadata needed for compaction decisions. This is the "manifest" or "version" structure that maintains the logical organization of SSTables into levels.

Without this structure, compaction cannot know which files to merge, and reads cannot efficiently query the correct set of files for a given key range.

## Acceptance Criteria

- [ ] Level metadata tracks all SSTables per level
- [ ] Key range (min/max) tracked per SSTable
- [ ] Sequence number ranges tracked for MVCC
- [ ] File size and entry count tracked for compaction decisions
- [ ] Persistence to manifest file for crash recovery
- [ ] Atomic version updates (using write-ahead manifest log)
- [ ] Support for querying files that overlap a key range
- [ ] Level configuration (size ratios, file counts)

## Technical Details

### File Location
`ecsdb-storage/src/lsm/levels.rs`

### Data Structures

```rust
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use parking_lot::RwLock;

/// Metadata for a single SSTable file
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SSTableMeta {
    /// Unique file identifier
    pub file_id: u64,
    /// Path to the SSTable file
    pub path: PathBuf,
    /// Level this SSTable belongs to
    pub level: u32,
    /// Smallest key in this SSTable
    pub min_key: Vec<u8>,
    /// Largest key in this SSTable
    pub max_key: Vec<u8>,
    /// Minimum sequence number
    pub min_sequence: u64,
    /// Maximum sequence number
    pub max_sequence: u64,
    /// File size in bytes
    pub file_size: u64,
    /// Number of entries in this SSTable
    pub entry_count: u64,
    /// Creation timestamp (Unix millis)
    pub created_at: u64,
    /// Whether this file has been marked for deletion
    pub pending_delete: bool,
}

impl SSTableMeta {
    /// Check if this SSTable might contain the given key
    pub fn may_contain_key(&self, key: &[u8]) -> bool {
        key >= self.min_key.as_slice() && key <= self.max_key.as_slice()
    }

    /// Check if this SSTable's key range overlaps with the given range
    pub fn overlaps_range(&self, min: &[u8], max: &[u8]) -> bool {
        self.min_key.as_slice() <= max && self.max_key.as_slice() >= min
    }

    /// Check if this SSTable overlaps with another
    pub fn overlaps(&self, other: &SSTableMeta) -> bool {
        self.overlaps_range(&other.min_key, &other.max_key)
    }
}

/// Metadata for a single level in the LSM tree
#[derive(Debug, Clone)]
pub struct LevelMeta {
    /// Level number (0 = freshest data from flush)
    pub level: u32,
    /// SSTables in this level, ordered by min_key for levels > 0
    pub sstables: Vec<SSTableMeta>,
    /// Total size of all files in this level
    pub total_size: u64,
    /// Total entry count across all files
    pub total_entries: u64,
}

impl LevelMeta {
    pub fn new(level: u32) -> Self {
        Self {
            level,
            sstables: Vec::new(),
            total_size: 0,
            total_entries: 0,
        }
    }

    /// Add an SSTable to this level
    pub fn add_sstable(&mut self, meta: SSTableMeta) {
        self.total_size += meta.file_size;
        self.total_entries += meta.entry_count;
        self.sstables.push(meta);

        // L0 is unsorted (flush order), other levels sorted by key
        if self.level > 0 {
            self.sstables.sort_by(|a, b| a.min_key.cmp(&b.min_key));
        }
    }

    /// Remove an SSTable from this level by file ID
    pub fn remove_sstable(&mut self, file_id: u64) -> Option<SSTableMeta> {
        if let Some(pos) = self.sstables.iter().position(|s| s.file_id == file_id) {
            let meta = self.sstables.remove(pos);
            self.total_size -= meta.file_size;
            self.total_entries -= meta.entry_count;
            Some(meta)
        } else {
            None
        }
    }

    /// Find SSTables that might contain the given key
    pub fn find_sstables_for_key(&self, key: &[u8]) -> Vec<&SSTableMeta> {
        if self.level == 0 {
            // L0: Check all files (they can overlap)
            self.sstables.iter()
                .filter(|s| s.may_contain_key(key))
                .collect()
        } else {
            // L1+: Files are sorted and non-overlapping, binary search
            self.sstables.iter()
                .filter(|s| s.may_contain_key(key))
                .collect()
        }
    }

    /// Find SSTables that overlap with the given key range
    pub fn find_overlapping(&self, min: &[u8], max: &[u8]) -> Vec<&SSTableMeta> {
        self.sstables.iter()
            .filter(|s| s.overlaps_range(min, max))
            .collect()
    }

    /// Number of files in this level
    pub fn file_count(&self) -> usize {
        self.sstables.len()
    }
}

/// Configuration for LSM levels
#[derive(Debug, Clone)]
pub struct LevelConfig {
    /// Maximum number of levels
    pub max_levels: u32,
    /// Maximum number of L0 files before triggering compaction
    pub l0_compaction_trigger: usize,
    /// Target file size for L1+ (bytes)
    pub target_file_size: u64,
    /// Size multiplier between levels (e.g., 10 means L1 is 10x L0)
    pub level_size_multiplier: f64,
    /// Maximum size for L1 (bytes)
    pub l1_max_size: u64,
}

impl Default for LevelConfig {
    fn default() -> Self {
        Self {
            max_levels: 7,
            l0_compaction_trigger: 4,
            target_file_size: 64 * 1024 * 1024, // 64MB
            level_size_multiplier: 10.0,
            l1_max_size: 256 * 1024 * 1024, // 256MB
        }
    }
}

impl LevelConfig {
    /// Calculate the maximum size for a given level
    pub fn max_size_for_level(&self, level: u32) -> u64 {
        if level == 0 {
            // L0 is controlled by file count, not size
            u64::MAX
        } else if level == 1 {
            self.l1_max_size
        } else {
            let multiplier = self.level_size_multiplier.powi((level - 1) as i32);
            (self.l1_max_size as f64 * multiplier) as u64
        }
    }
}

/// Version represents a consistent snapshot of the LSM tree structure
#[derive(Debug, Clone)]
pub struct Version {
    /// Version number
    pub version_number: u64,
    /// Levels in this version
    pub levels: Vec<LevelMeta>,
    /// Timestamp of this version
    pub created_at: u64,
}

impl Version {
    /// Create an empty version
    pub fn new(version_number: u64, num_levels: u32) -> Self {
        let levels = (0..num_levels)
            .map(|l| LevelMeta::new(l))
            .collect();

        Self {
            version_number,
            levels,
            created_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
        }
    }

    /// Find all SSTables that might contain the given key
    pub fn find_sstables_for_key(&self, key: &[u8]) -> Vec<&SSTableMeta> {
        let mut result = Vec::new();
        for level in &self.levels {
            result.extend(level.find_sstables_for_key(key));
        }
        result
    }

    /// Get a specific level
    pub fn get_level(&self, level: u32) -> Option<&LevelMeta> {
        self.levels.get(level as usize)
    }

    /// Get a mutable reference to a specific level
    pub fn get_level_mut(&mut self, level: u32) -> Option<&mut LevelMeta> {
        self.levels.get_mut(level as usize)
    }
}

/// Edit operation for creating a new version
#[derive(Debug, Clone)]
pub enum VersionEdit {
    /// Add a new SSTable
    AddFile(SSTableMeta),
    /// Remove an SSTable
    RemoveFile { level: u32, file_id: u64 },
    /// Mark file for compaction
    MarkCompacting { level: u32, file_id: u64 },
    /// Update compaction pointer for a level
    SetCompactionPointer { level: u32, key: Vec<u8> },
}

/// Manager for LSM level metadata
pub struct LevelManager {
    /// Configuration
    config: LevelConfig,
    /// Current version
    current: RwLock<Arc<Version>>,
    /// Next file ID
    next_file_id: AtomicU64,
    /// Next version number
    next_version: AtomicU64,
    /// Base directory for manifest
    manifest_dir: PathBuf,
}

impl LevelManager {
    /// Create a new level manager
    pub fn new(config: LevelConfig, manifest_dir: PathBuf) -> Self {
        let version = Arc::new(Version::new(1, config.max_levels));

        Self {
            config,
            current: RwLock::new(version),
            next_file_id: AtomicU64::new(1),
            next_version: AtomicU64::new(2),
            manifest_dir,
        }
    }

    /// Get the current version
    pub fn current(&self) -> Arc<Version> {
        Arc::clone(&self.current.read())
    }

    /// Allocate a new file ID
    pub fn allocate_file_id(&self) -> u64 {
        self.next_file_id.fetch_add(1, Ordering::SeqCst)
    }

    /// Apply a batch of edits atomically
    pub fn apply_edits(&self, edits: Vec<VersionEdit>) -> Result<Arc<Version>, LevelError> {
        let mut current = (*self.current.read()).clone();
        current.version_number = self.next_version.fetch_add(1, Ordering::SeqCst);

        for edit in edits {
            match edit {
                VersionEdit::AddFile(meta) => {
                    if let Some(level) = current.get_level_mut(meta.level) {
                        level.add_sstable(meta);
                    }
                }
                VersionEdit::RemoveFile { level, file_id } => {
                    if let Some(level_meta) = current.get_level_mut(level) {
                        level_meta.remove_sstable(file_id);
                    }
                }
                VersionEdit::MarkCompacting { level: _, file_id: _ } => {
                    // Handled separately for now
                }
                VersionEdit::SetCompactionPointer { level: _, key: _ } => {
                    // Stored separately for now
                }
            }
        }

        let new_version = Arc::new(current);
        *self.current.write() = Arc::clone(&new_version);

        Ok(new_version)
    }

    /// Check if L0 needs compaction
    pub fn needs_l0_compaction(&self) -> bool {
        let version = self.current();
        if let Some(l0) = version.get_level(0) {
            l0.file_count() >= self.config.l0_compaction_trigger
        } else {
            false
        }
    }

    /// Check if a level needs compaction (size-based)
    pub fn level_needs_compaction(&self, level: u32) -> bool {
        if level == 0 {
            return self.needs_l0_compaction();
        }

        let version = self.current();
        if let Some(level_meta) = version.get_level(level) {
            let max_size = self.config.max_size_for_level(level);
            level_meta.total_size > max_size
        } else {
            false
        }
    }

    /// Pick files for compaction from a level
    pub fn pick_compaction(&self, level: u32) -> Option<CompactionTask> {
        let version = self.current();
        let level_meta = version.get_level(level)?;

        if level_meta.sstables.is_empty() {
            return None;
        }

        // For L0, pick all overlapping files
        // For L1+, pick a file and find overlapping in next level
        let input_files: Vec<SSTableMeta> = if level == 0 {
            level_meta.sstables.clone()
        } else {
            // Pick the first file (round-robin could be improved)
            vec![level_meta.sstables[0].clone()]
        };

        // Find overlapping files in the next level
        let next_level = level + 1;
        let output_files = if let Some(next_meta) = version.get_level(next_level) {
            let min_key = input_files.iter()
                .map(|f| f.min_key.as_slice())
                .min()
                .unwrap_or(&[]);
            let max_key = input_files.iter()
                .map(|f| f.max_key.as_slice())
                .max()
                .unwrap_or(&[]);

            next_meta.find_overlapping(min_key, max_key)
                .into_iter()
                .cloned()
                .collect()
        } else {
            Vec::new()
        };

        Some(CompactionTask {
            input_level: level,
            output_level: next_level,
            input_files,
            overlapping_files: output_files,
        })
    }

    /// Get level statistics
    pub fn stats(&self) -> LevelStats {
        let version = self.current();
        let level_stats: Vec<SingleLevelStats> = version.levels.iter()
            .map(|l| SingleLevelStats {
                level: l.level,
                file_count: l.file_count(),
                total_size: l.total_size,
                total_entries: l.total_entries,
            })
            .collect();

        LevelStats {
            version_number: version.version_number,
            levels: level_stats,
        }
    }
}

/// A compaction task specification
#[derive(Debug, Clone)]
pub struct CompactionTask {
    pub input_level: u32,
    pub output_level: u32,
    pub input_files: Vec<SSTableMeta>,
    pub overlapping_files: Vec<SSTableMeta>,
}

impl CompactionTask {
    /// Get all input file IDs
    pub fn all_input_file_ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self.input_files.iter().map(|f| f.file_id).collect();
        ids.extend(self.overlapping_files.iter().map(|f| f.file_id));
        ids
    }
}

/// Statistics for a single level
#[derive(Debug, Clone)]
pub struct SingleLevelStats {
    pub level: u32,
    pub file_count: usize,
    pub total_size: u64,
    pub total_entries: u64,
}

/// Overall level statistics
#[derive(Debug, Clone)]
pub struct LevelStats {
    pub version_number: u64,
    pub levels: Vec<SingleLevelStats>,
}

/// Errors from level operations
#[derive(Debug, thiserror::Error)]
pub enum LevelError {
    #[error("Level {0} does not exist")]
    LevelNotFound(u32),
    #[error("File {0} not found in level {1}")]
    FileNotFound(u64, u32),
    #[error("I/O error: {0}")]
    IoError(#[from] std::io::Error),
    #[error("Manifest corrupted: {0}")]
    ManifestCorrupted(String),
}
```

## Files to Create/Modify

| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/lsm/levels.rs` | Create | Level metadata and management |
| `ecsdb-storage/src/lsm/mod.rs` | Create | LSM module root |
| `ecsdb-storage/src/lib.rs` | Modify | Export lsm module |

## Testing Requirements

- [ ] Unit tests for SSTableMeta key overlap detection
- [ ] Unit tests for LevelMeta add/remove operations
- [ ] Unit tests for Version key lookup
- [ ] Unit tests for LevelManager edit application
- [ ] Unit tests for compaction triggering conditions
- [ ] Unit tests for compaction task generation
- [ ] Integration test with actual SSTable files

## Definition of Done

- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Level metadata correctly tracks all SSTables
- [ ] Compaction decisions based on correct criteria
- [ ] Documentation complete
- [ ] Code reviewed and approved
