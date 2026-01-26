# TICKET-18-004: Crash Recovery Integration

## Summary
Integrate ARIES recovery phases into the database startup process with a `RecoveryManager` component. This ensures the database automatically recovers to a consistent state after any crash.

## Priority
Critical

## Estimated Effort
5 story points

## Technical Details

### Recovery Manager

```rust
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Manages crash recovery for the database
pub struct RecoveryManager {
    /// WAL reader
    wal_reader: Arc<dyn WalReader>,

    /// WAL writer
    wal_writer: Arc<dyn WalWriter>,

    /// Buffer pool
    buffer_pool: Arc<BufferPool>,

    /// Checkpoint manager
    checkpoint_manager: Arc<CheckpointManager>,

    /// Configuration
    config: RecoveryConfig,

    /// Recovery state
    state: RecoveryState,
}

#[derive(Debug, Clone)]
pub struct RecoveryConfig {
    /// Enable recovery on startup
    pub enabled: bool,

    /// Skip undo phase (faster but may leave uncommitted data)
    pub skip_undo: bool,

    /// Enable parallel redo
    pub parallel_redo: bool,

    /// Number of redo workers
    pub redo_workers: usize,

    /// Maximum recovery time before warning
    pub max_recovery_time: Duration,

    /// Checkpoint after recovery
    pub checkpoint_after_recovery: bool,
}

impl Default for RecoveryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            skip_undo: false,
            parallel_redo: true,
            redo_workers: num_cpus::get(),
            max_recovery_time: Duration::from_secs(300), // 5 minutes
            checkpoint_after_recovery: true,
        }
    }
}

#[derive(Debug, Clone)]
pub enum RecoveryState {
    NotStarted,
    AnalysisInProgress,
    RedoInProgress { progress: f64 },
    UndoInProgress { progress: f64 },
    Completed { duration: Duration },
    Failed { error: String },
}

/// Result of recovery process
#[derive(Debug)]
pub struct RecoveryResult {
    /// Whether recovery was needed
    pub recovery_needed: bool,

    /// Analysis statistics
    pub analysis_stats: Option<AnalysisResult>,

    /// Redo statistics
    pub redo_stats: Option<RedoStats>,

    /// Undo statistics
    pub undo_stats: Option<UndoStats>,

    /// Total recovery time
    pub total_duration: Duration,

    /// Was recovery successful
    pub success: bool,

    /// Error message if failed
    pub error: Option<String>,
}

impl RecoveryManager {
    pub fn new(
        wal_reader: Arc<dyn WalReader>,
        wal_writer: Arc<dyn WalWriter>,
        buffer_pool: Arc<BufferPool>,
        checkpoint_manager: Arc<CheckpointManager>,
        config: RecoveryConfig,
    ) -> Self {
        Self {
            wal_reader,
            wal_writer,
            buffer_pool,
            checkpoint_manager,
            config,
            state: RecoveryState::NotStarted,
        }
    }

    /// Run full recovery process
    pub async fn recover(&mut self) -> Result<RecoveryResult, RecoveryError> {
        let start_time = Instant::now();

        tracing::info!("Starting crash recovery");

        // Check if recovery is needed
        if !self.needs_recovery().await? {
            tracing::info!("No recovery needed - clean shutdown detected");
            return Ok(RecoveryResult {
                recovery_needed: false,
                analysis_stats: None,
                redo_stats: None,
                undo_stats: None,
                total_duration: start_time.elapsed(),
                success: true,
                error: None,
            });
        }

        // Phase 1: Analysis
        self.state = RecoveryState::AnalysisInProgress;
        let analysis_result = self.run_analysis().await?;

        // Phase 2: Redo
        self.state = RecoveryState::RedoInProgress { progress: 0.0 };
        let redo_stats = self.run_redo(&analysis_result).await?;

        // Flush all pages after redo
        self.buffer_pool.flush_all().await?;

        // Phase 3: Undo (unless skipped)
        let undo_stats = if !self.config.skip_undo && !analysis_result.active_transactions.is_empty() {
            self.state = RecoveryState::UndoInProgress { progress: 0.0 };
            Some(self.run_undo(analysis_result.clone()).await?)
        } else {
            if self.config.skip_undo && !analysis_result.active_transactions.is_empty() {
                tracing::warn!(
                    "Skipping undo phase - {} uncommitted transactions remain",
                    analysis_result.active_transactions.len()
                );
            }
            None
        };

        // Flush again after undo
        self.buffer_pool.flush_all().await?;

        // Checkpoint to prevent re-doing recovery on next startup
        if self.config.checkpoint_after_recovery {
            self.checkpoint_manager.create_checkpoint().await?;
        }

        // Mark recovery complete
        let duration = start_time.elapsed();
        self.state = RecoveryState::Completed { duration };

        if duration > self.config.max_recovery_time {
            tracing::warn!(
                "Recovery took {:?}, exceeding threshold of {:?}",
                duration,
                self.config.max_recovery_time
            );
        }

        tracing::info!("Crash recovery completed in {:?}", duration);

        Ok(RecoveryResult {
            recovery_needed: true,
            analysis_stats: Some(analysis_result),
            redo_stats: Some(redo_stats),
            undo_stats,
            total_duration: duration,
            success: true,
            error: None,
        })
    }

    /// Check if recovery is needed
    async fn needs_recovery(&self) -> Result<bool, RecoveryError> {
        // Check for clean shutdown marker
        let last_checkpoint = self.checkpoint_manager.get_last_checkpoint().await?;
        let wal_end = self.wal_reader.last_lsn()?;

        if let Some(cp) = last_checkpoint {
            if cp.is_clean_shutdown && cp.lsn >= wal_end {
                return Ok(false);
            }
        }

        Ok(true)
    }

    /// Run analysis phase
    async fn run_analysis(&self) -> Result<AnalysisResult, RecoveryError> {
        let checkpoint_lsn = self.checkpoint_manager
            .get_last_checkpoint()
            .await?
            .map(|cp| cp.lsn);

        let mut analysis = AnalysisPhase::new(self.wal_reader.clone());
        analysis.analyze(checkpoint_lsn)
    }

    /// Run redo phase
    async fn run_redo(&self, analysis: &AnalysisResult) -> Result<RedoStats, RecoveryError> {
        if self.config.parallel_redo {
            let base = RedoPhase::new(
                self.wal_reader.clone(),
                self.buffer_pool.clone(),
                analysis.clone(),
            );
            let mut parallel = ParallelRedoPhase::new(base, self.config.redo_workers);
            parallel.redo_parallel().await
        } else {
            let mut redo = RedoPhase::new(
                self.wal_reader.clone(),
                self.buffer_pool.clone(),
                analysis.clone(),
            );
            redo.redo().await
        }
    }

    /// Run undo phase
    async fn run_undo(&self, analysis: AnalysisResult) -> Result<UndoStats, RecoveryError> {
        let mut undo = UndoPhase::new(
            self.wal_reader.clone(),
            self.wal_writer.clone(),
            self.buffer_pool.clone(),
            analysis,
        );
        undo.undo().await
    }

    /// Get current recovery state
    pub fn state(&self) -> &RecoveryState {
        &self.state
    }
}
```

### Server Startup Integration

```rust
/// Database server with recovery integration
pub struct DatabaseServer {
    config: ServerConfig,
    recovery_manager: RecoveryManager,
    storage: Arc<Storage>,
    query_executor: Arc<QueryExecutor>,
    state: ServerState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerState {
    Starting,
    Recovering,
    Ready,
    ShuttingDown,
    Stopped,
}

impl DatabaseServer {
    /// Start the database server
    pub async fn start(&mut self) -> Result<(), ServerError> {
        self.state = ServerState::Starting;

        // Initialize storage
        self.storage.initialize().await?;

        // Run crash recovery
        self.state = ServerState::Recovering;
        let recovery_result = self.recovery_manager.recover().await?;

        if !recovery_result.success {
            return Err(ServerError::RecoveryFailed(
                recovery_result.error.unwrap_or_default()
            ));
        }

        // Log recovery statistics
        if recovery_result.recovery_needed {
            tracing::info!(
                "Recovery completed: {:?} duration, {} redo ops, {} undo ops",
                recovery_result.total_duration,
                recovery_result.redo_stats.as_ref().map(|s| s.records_redone).unwrap_or(0),
                recovery_result.undo_stats.as_ref().map(|s| s.operations_undone).unwrap_or(0)
            );
        }

        // Start background services
        self.start_background_services().await?;

        self.state = ServerState::Ready;
        tracing::info!("Database server ready");

        Ok(())
    }

    /// Graceful shutdown with clean marker
    pub async fn shutdown(&mut self) -> Result<(), ServerError> {
        self.state = ServerState::ShuttingDown;

        // Stop accepting new requests
        self.stop_accepting_requests().await?;

        // Wait for active transactions to complete (with timeout)
        self.wait_for_transactions(Duration::from_secs(30)).await?;

        // Flush all data
        self.storage.flush_all().await?;

        // Create clean shutdown checkpoint
        self.recovery_manager.checkpoint_manager
            .create_clean_shutdown_checkpoint()
            .await?;

        self.state = ServerState::Stopped;
        tracing::info!("Database server stopped cleanly");

        Ok(())
    }

    async fn start_background_services(&self) -> Result<(), ServerError> {
        // Start checkpoint service
        // Start compaction service
        // Start metrics collection
        Ok(())
    }

    async fn stop_accepting_requests(&self) -> Result<(), ServerError> {
        Ok(())
    }

    async fn wait_for_transactions(&self, timeout: Duration) -> Result<(), ServerError> {
        Ok(())
    }
}
```

### Recovery Health Checks

```rust
/// Health check for recovery status
pub struct RecoveryHealthCheck {
    recovery_manager: Arc<RecoveryManager>,
}

impl RecoveryHealthCheck {
    pub async fn check(&self) -> HealthStatus {
        match self.recovery_manager.state() {
            RecoveryState::NotStarted => HealthStatus::Unknown,
            RecoveryState::AnalysisInProgress => HealthStatus::Recovering {
                phase: "analysis".to_string(),
                progress: 0.0,
            },
            RecoveryState::RedoInProgress { progress } => HealthStatus::Recovering {
                phase: "redo".to_string(),
                progress: *progress,
            },
            RecoveryState::UndoInProgress { progress } => HealthStatus::Recovering {
                phase: "undo".to_string(),
                progress: *progress,
            },
            RecoveryState::Completed { duration } => HealthStatus::Healthy {
                recovery_time: Some(*duration),
            },
            RecoveryState::Failed { error } => HealthStatus::Unhealthy {
                reason: error.clone(),
            },
        }
    }
}

#[derive(Debug)]
pub enum HealthStatus {
    Unknown,
    Recovering { phase: String, progress: f64 },
    Healthy { recovery_time: Option<Duration> },
    Unhealthy { reason: String },
}
```

### Recovery Metrics

```rust
/// Metrics for recovery monitoring
pub struct RecoveryMetrics {
    /// Last recovery duration
    pub last_recovery_duration: Option<Duration>,

    /// Number of recoveries since start
    pub recovery_count: u64,

    /// Records redone in last recovery
    pub last_redo_records: u64,

    /// Operations undone in last recovery
    pub last_undo_operations: u64,

    /// Time since last successful recovery
    pub time_since_recovery: Duration,
}

impl RecoveryManager {
    pub fn metrics(&self) -> RecoveryMetrics {
        match &self.state {
            RecoveryState::Completed { duration } => RecoveryMetrics {
                last_recovery_duration: Some(*duration),
                recovery_count: 1,
                last_redo_records: 0,
                last_undo_operations: 0,
                time_since_recovery: Duration::ZERO,
            },
            _ => RecoveryMetrics {
                last_recovery_duration: None,
                recovery_count: 0,
                last_redo_records: 0,
                last_undo_operations: 0,
                time_since_recovery: Duration::ZERO,
            },
        }
    }
}
```

## Acceptance Criteria
- [ ] `RecoveryManager` orchestrates all three ARIES phases
- [ ] Recovery runs automatically on server startup
- [ ] Clean shutdown marker prevents unnecessary recovery
- [ ] Parallel redo option for faster recovery
- [ ] Skip undo option for emergency recovery
- [ ] Checkpoint created after successful recovery
- [ ] Server state transitions correctly during recovery
- [ ] Health checks report recovery status
- [ ] Metrics track recovery performance
- [ ] Graceful shutdown creates clean marker
- [ ] Integration tests for crash scenarios

## Dependencies
- TICKET-18-001: ARIES Recovery - Analysis Phase
- TICKET-18-002: ARIES Recovery - Redo Phase
- TICKET-18-003: ARIES Recovery - Undo Phase

## Blocked By
- TICKET-18-003

## Notes
- Recovery must complete before accepting queries
- Clean shutdown marker avoids unnecessary recovery
- Parallel redo can significantly reduce recovery time
- Skip undo should only be used in emergencies
