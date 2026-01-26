# TICKET-18-008: Hybrid Compaction

## Summary
Implement hybrid compaction strategy that uses tiered compaction for L0-L2 and leveled compaction for L3+. This achieves the best of both worlds: good write performance with bounded space amplification and targeting <10x write amplification.

## Priority
High

## Estimated Effort
5 story points

## Technical Details

### Hybrid Strategy Concept

The hybrid approach:
- L0-L2: Tiered compaction (better write throughput)
- L3+: Leveled compaction (bounded space amplification)
- Transition point optimized for workload characteristics
- Target: <10x write amplification overall

### Configuration

```rust
/// Configuration for hybrid compaction
#[derive(Debug, Clone)]
pub struct HybridCompactionConfig {
    /// Level at which to switch from tiered to leveled
    pub transition_level: u32,

    /// Tiered compaction config for L0-L2
    pub tiered_config: TieredCompactionConfig,

    /// Leveled compaction config for L3+
    pub leveled_config: LeveledCompactionConfig,

    /// Target write amplification
    pub target_write_amp: f64,

    /// Enable adaptive transition
    pub adaptive_transition: bool,

    /// Minimum data age before leveled compaction (seconds)
    pub leveled_min_age: u64,
}

impl Default for HybridCompactionConfig {
    fn default() -> Self {
        Self {
            transition_level: 2, // L0-L2 tiered, L3+ leveled
            tiered_config: TieredCompactionConfig::default(),
            leveled_config: LeveledCompactionConfig::default(),
            target_write_amp: 10.0,
            adaptive_transition: true,
            leveled_min_age: 3600, // 1 hour
        }
    }
}
```

### Hybrid Compaction Manager

```rust
/// Hybrid compaction strategy combining tiered and leveled
pub struct HybridCompaction {
    /// Tiered compaction for lower levels
    tiered: TieredCompaction,

    /// Leveled compaction for upper levels
    leveled: LeveledCompaction,

    /// Configuration
    config: HybridCompactionConfig,

    /// Current transition level
    transition_level: u32,

    /// Statistics
    stats: HybridCompactionStats,
}

#[derive(Debug, Default, Clone)]
pub struct HybridCompactionStats {
    /// Overall statistics
    pub total_compactions: u64,
    pub bytes_read: u64,
    pub bytes_written: u64,

    /// Tiered phase statistics
    pub tiered_compactions: u64,
    pub tiered_bytes_written: u64,

    /// Leveled phase statistics
    pub leveled_compactions: u64,
    pub leveled_bytes_written: u64,

    /// Write amplification
    pub current_write_amp: f64,
    pub peak_write_amp: f64,
}

impl HybridCompaction {
    pub fn new(
        config: HybridCompactionConfig,
        file_manager: Arc<SSTableFileManager>,
    ) -> Self {
        let tiered = TieredCompaction::new(
            config.tiered_config.clone(),
            file_manager.clone(),
        );

        let leveled = LeveledCompaction::new(
            config.leveled_config.clone(),
            file_manager,
        );

        Self {
            tiered,
            leveled,
            transition_level: config.transition_level,
            config,
            stats: HybridCompactionStats::default(),
        }
    }

    /// Add a new SSTable file from memtable flush
    pub fn add_file(&mut self, file: SSTableInfo) {
        // New files always go to tiered (L0)
        self.tiered.add_file(file);
    }

    /// Check if any compaction is needed
    pub fn needs_compaction(&self) -> Option<HybridCompactionTask> {
        // Check tiered first (higher priority for fresh data)
        if let Some(task) = self.tiered.needs_compaction() {
            // Check if this would produce a file for leveled
            let output_size = self.tiered.estimate_output_size(&task.input_files);
            let target_tier = self.calculate_target_tier(output_size);

            if target_tier >= self.transition_level {
                return Some(HybridCompactionTask::Transition {
                    tiered_task: task,
                    target_level: target_tier,
                });
            }

            return Some(HybridCompactionTask::Tiered(task));
        }

        // Check leveled
        if let Some(task) = self.leveled.needs_compaction() {
            return Some(HybridCompactionTask::Leveled(task));
        }

        None
    }

    /// Calculate which tier/level a file of given size belongs to
    fn calculate_target_tier(&self, size: u64) -> u32 {
        let mut tier = 0u32;
        let mut tier_size = self.config.tiered_config.min_file_size;

        while tier_size < size && tier < self.config.tiered_config.max_tiers {
            tier += 1;
            tier_size = (tier_size as f64 * self.config.tiered_config.size_ratio) as u64;
        }

        tier
    }

    /// Execute a compaction task
    pub async fn execute_compaction(
        &mut self,
        task: HybridCompactionTask,
    ) -> Result<CompactionResult, CompactionError> {
        match task {
            HybridCompactionTask::Tiered(tiered_task) => {
                let result = self.tiered.execute_compaction(tiered_task).await?;
                self.stats.tiered_compactions += 1;
                self.stats.tiered_bytes_written += result.bytes_written;
                self.update_stats(&result);
                Ok(result)
            }

            HybridCompactionTask::Leveled(leveled_task) => {
                let result = self.leveled.execute_compaction(leveled_task).await?;
                self.stats.leveled_compactions += 1;
                self.stats.leveled_bytes_written += result.bytes_written;
                self.update_stats(&result);
                Ok(result)
            }

            HybridCompactionTask::Transition { tiered_task, target_level } => {
                self.execute_transition(tiered_task, target_level).await
            }
        }
    }

    /// Execute transition from tiered to leveled
    async fn execute_transition(
        &mut self,
        tiered_task: TieredCompactionTask,
        target_level: u32,
    ) -> Result<CompactionResult, CompactionError> {
        tracing::info!(
            "Executing tiered->leveled transition, {} files to L{}",
            tiered_task.input_files.len(),
            target_level
        );

        let start_time = std::time::Instant::now();
        let bytes_read: u64 = tiered_task.input_files.iter().map(|f| f.size_bytes).sum();

        // Merge tiered files
        let merge_iter = self.tiered.create_merge_iterator(&tiered_task.input_files).await?;

        // Write to leveled output files
        let output_files = self.leveled.write_output_files(
            merge_iter,
            target_level,
        ).await?;

        let bytes_written: u64 = output_files.iter().map(|f| f.size_bytes).sum();

        // Update tiered (remove input files)
        self.tiered.update_after_compaction(&tiered_task, SSTableInfo::default())?;

        // Update leveled (add output files)
        for file in &output_files {
            self.leveled.add_file_to_level(file.clone(), target_level)?;
        }

        // Delete old files
        for file in &tiered_task.input_files {
            self.tiered.file_manager.delete_sstable(&file.path).await?;
        }

        let result = CompactionResult {
            duration: start_time.elapsed(),
            bytes_read,
            bytes_written,
            files_created: output_files.len(),
            files_deleted: tiered_task.input_files.len(),
        };

        self.stats.tiered_compactions += 1;
        self.update_stats(&result);

        Ok(result)
    }

    /// Update statistics after compaction
    fn update_stats(&mut self, result: &CompactionResult) {
        self.stats.total_compactions += 1;
        self.stats.bytes_read += result.bytes_read;
        self.stats.bytes_written += result.bytes_written;

        // Calculate write amplification
        if self.stats.bytes_read > 0 {
            self.stats.current_write_amp =
                self.stats.bytes_written as f64 / self.stats.bytes_read as f64;

            if self.stats.current_write_amp > self.stats.peak_write_amp {
                self.stats.peak_write_amp = self.stats.current_write_amp;
            }
        }

        // Adaptive transition adjustment
        if self.config.adaptive_transition {
            self.maybe_adjust_transition();
        }
    }

    /// Adaptively adjust the transition level based on write amplification
    fn maybe_adjust_transition(&mut self) {
        let current_amp = self.stats.current_write_amp;
        let target = self.config.target_write_amp;

        if current_amp > target * 1.2 {
            // Write amp too high - move more to tiered
            if self.transition_level < self.config.tiered_config.max_tiers {
                tracing::info!(
                    "Increasing transition level to {} (write amp: {:.1})",
                    self.transition_level + 1,
                    current_amp
                );
                self.transition_level += 1;
            }
        } else if current_amp < target * 0.5 && self.transition_level > 1 {
            // Write amp low - can use more leveled
            tracing::info!(
                "Decreasing transition level to {} (write amp: {:.1})",
                self.transition_level - 1,
                current_amp
            );
            self.transition_level -= 1;
        }
    }

    /// Get overall write amplification
    pub fn write_amplification(&self) -> f64 {
        self.stats.current_write_amp
    }

    /// Get statistics
    pub fn stats(&self) -> &HybridCompactionStats {
        &self.stats
    }
}

/// Task for hybrid compaction
#[derive(Debug)]
pub enum HybridCompactionTask {
    /// Tiered compaction within L0-L2
    Tiered(TieredCompactionTask),

    /// Leveled compaction within L3+
    Leveled(CompactionTask),

    /// Transition from tiered to leveled
    Transition {
        tiered_task: TieredCompactionTask,
        target_level: u32,
    },
}
```

### Write Amplification Monitoring

```rust
/// Monitor for write amplification
pub struct WriteAmpMonitor {
    /// Window for calculating recent write amp
    window_size: usize,

    /// Recent measurements
    measurements: VecDeque<WriteAmpMeasurement>,
}

#[derive(Debug, Clone)]
struct WriteAmpMeasurement {
    timestamp: std::time::Instant,
    bytes_written: u64,
    bytes_logical: u64,
}

impl WriteAmpMonitor {
    pub fn new(window_size: usize) -> Self {
        Self {
            window_size,
            measurements: VecDeque::with_capacity(window_size),
        }
    }

    pub fn record(&mut self, bytes_written: u64, bytes_logical: u64) {
        if self.measurements.len() >= self.window_size {
            self.measurements.pop_front();
        }

        self.measurements.push_back(WriteAmpMeasurement {
            timestamp: std::time::Instant::now(),
            bytes_written,
            bytes_logical,
        });
    }

    /// Get write amplification over the window
    pub fn write_amp(&self) -> f64 {
        let total_written: u64 = self.measurements.iter().map(|m| m.bytes_written).sum();
        let total_logical: u64 = self.measurements.iter().map(|m| m.bytes_logical).sum();

        if total_logical == 0 {
            return 1.0;
        }

        total_written as f64 / total_logical as f64
    }

    /// Check if write amp is within target
    pub fn is_within_target(&self, target: f64) -> bool {
        self.write_amp() <= target
    }
}
```

### Compaction Scheduler Integration

```rust
impl HybridCompaction {
    /// Get all pending compaction tasks with priority
    pub fn get_pending_tasks(&self) -> Vec<(HybridCompactionTask, u32)> {
        let mut tasks = Vec::new();

        // Tiered tasks (higher priority)
        if let Some(task) = self.tiered.needs_compaction() {
            let priority = match task.tier_num {
                0 => 100, // L0 highest priority
                1 => 80,
                _ => 60,
            };
            tasks.push((HybridCompactionTask::Tiered(task), priority));
        }

        // Leveled tasks (lower priority, larger impact)
        if let Some(task) = self.leveled.needs_compaction() {
            let priority = match task.input_level {
                l if l >= self.transition_level => 50,
                _ => 40,
            };
            tasks.push((HybridCompactionTask::Leveled(task), priority));
        }

        // Sort by priority
        tasks.sort_by_key(|(_, p)| std::cmp::Reverse(*p));

        tasks
    }

    /// Estimate compaction work remaining
    pub fn pending_compaction_bytes(&self) -> u64 {
        let tiered_pending = self.tiered.tiers.iter()
            .filter(|t| t.needs_compaction(self.config.tiered_config.min_files_per_tier))
            .map(|t| t.total_size())
            .sum::<u64>();

        let leveled_pending = self.leveled.levels.iter()
            .filter(|l| l.is_full())
            .map(|l| l.total_size)
            .sum::<u64>();

        tiered_pending + leveled_pending
    }
}
```

## Acceptance Criteria
- [ ] `HybridCompaction` combines tiered and leveled strategies
- [ ] L0-L2 uses tiered compaction
- [ ] L3+ uses leveled compaction
- [ ] Transition from tiered to leveled handled correctly
- [ ] Write amplification stays below 10x target
- [ ] Adaptive transition level adjustment
- [ ] Statistics track both phases separately
- [ ] Priority-based task scheduling
- [ ] Pending compaction bytes estimation
- [ ] Unit tests for hybrid scenarios

## Dependencies
- TICKET-18-006: Compaction - Leveled Strategy
- TICKET-18-007: Compaction - Tiered Strategy

## Blocked By
- TICKET-18-007

## Notes
- Hybrid provides best of both approaches
- Transition level is key tuning parameter
- Adaptive adjustment responds to workload changes
- <10x write amp is achievable with proper tuning
