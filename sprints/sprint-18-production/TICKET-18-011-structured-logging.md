# TICKET-18-011: Structured Logging

## Summary
Implement structured logging with tracing integration. This enables efficient log analysis and distributed tracing across the system.

## Priority
High

## Estimated Effort
3 story points

## Technical Details

### Tracing Setup

```rust
use tracing::{Level, Subscriber};
use tracing_subscriber::{
    fmt::{self, format::FmtSpan},
    layer::SubscriberExt,
    util::SubscriberInitExt,
    EnvFilter, Layer,
};
use std::io;

/// Logging configuration
#[derive(Debug, Clone)]
pub struct LoggingConfig {
    /// Log level (trace, debug, info, warn, error)
    pub level: Level,

    /// Output format
    pub format: LogFormat,

    /// Include timestamps
    pub include_timestamps: bool,

    /// Include source location
    pub include_source_location: bool,

    /// Include span events
    pub include_span_events: bool,

    /// Log file path (if file output)
    pub file_path: Option<PathBuf>,

    /// Enable ANSI colors (for console)
    pub ansi_colors: bool,

    /// Filter string for fine-grained control
    pub filter: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    /// Human-readable format
    Pretty,

    /// Compact single-line format
    Compact,

    /// JSON format for log aggregation
    Json,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: Level::INFO,
            format: LogFormat::Pretty,
            include_timestamps: true,
            include_source_location: false,
            include_span_events: true,
            file_path: None,
            ansi_colors: true,
            filter: None,
        }
    }
}

/// Initialize logging system
pub fn init_logging(config: LoggingConfig) -> Result<(), LoggingError> {
    let env_filter = if let Some(filter) = &config.filter {
        EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| EnvFilter::new(filter))
    } else {
        EnvFilter::from_default_env()
            .add_directive(config.level.into())
    };

    let subscriber = tracing_subscriber::registry().with(env_filter);

    match config.format {
        LogFormat::Pretty => {
            let layer = fmt::layer()
                .pretty()
                .with_ansi(config.ansi_colors)
                .with_target(true)
                .with_thread_ids(true)
                .with_span_events(if config.include_span_events {
                    FmtSpan::ENTER | FmtSpan::EXIT
                } else {
                    FmtSpan::NONE
                });

            subscriber.with(layer).init();
        }

        LogFormat::Compact => {
            let layer = fmt::layer()
                .compact()
                .with_ansi(config.ansi_colors)
                .with_target(true);

            subscriber.with(layer).init();
        }

        LogFormat::Json => {
            let layer = fmt::layer()
                .json()
                .with_current_span(true)
                .with_span_list(true);

            subscriber.with(layer).init();
        }
    }

    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum LoggingError {
    #[error("Failed to initialize logging: {0}")]
    InitError(String),

    #[error("Invalid filter: {0}")]
    InvalidFilter(String),
}
```

### Structured Log Macros

```rust
/// Structured logging context
#[derive(Debug, Clone)]
pub struct LogContext {
    pub request_id: Option<String>,
    pub transaction_id: Option<TransactionId>,
    pub partition_id: Option<PartitionId>,
    pub user_id: Option<String>,
}

impl LogContext {
    pub fn new() -> Self {
        Self {
            request_id: None,
            transaction_id: None,
            partition_id: None,
            user_id: None,
        }
    }

    pub fn with_request_id(mut self, id: impl Into<String>) -> Self {
        self.request_id = Some(id.into());
        self
    }

    pub fn with_transaction(mut self, txn_id: TransactionId) -> Self {
        self.transaction_id = Some(txn_id);
        self
    }

    pub fn with_partition(mut self, partition_id: PartitionId) -> Self {
        self.partition_id = Some(partition_id);
        self
    }
}

/// Create a span with context
#[macro_export]
macro_rules! log_span {
    ($level:expr, $name:expr, $ctx:expr) => {
        {
            let span = tracing::span!($level, $name);
            if let Some(req_id) = &$ctx.request_id {
                span.record("request_id", req_id.as_str());
            }
            if let Some(txn_id) = $ctx.transaction_id {
                span.record("transaction_id", txn_id.0);
            }
            if let Some(partition_id) = $ctx.partition_id {
                span.record("partition_id", partition_id.0);
            }
            span
        }
    };
}
```

### Component-Specific Logging

```rust
/// Query execution logging
pub mod query_logging {
    use super::*;
    use tracing::{info, debug, warn, instrument};

    #[instrument(
        name = "execute_query",
        skip(query, executor),
        fields(
            query_type = %query.query_type(),
            partition_count = %partitions.len(),
        )
    )]
    pub async fn log_query_execution<F, T>(
        query: &Query,
        partitions: &[PartitionId],
        executor: F,
    ) -> Result<T, QueryError>
    where
        F: Future<Output = Result<T, QueryError>>,
    {
        let start = std::time::Instant::now();

        let result = executor.await;

        let duration = start.elapsed();

        match &result {
            Ok(_) => {
                info!(
                    duration_ms = duration.as_millis() as u64,
                    "Query executed successfully"
                );
            }
            Err(e) => {
                warn!(
                    duration_ms = duration.as_millis() as u64,
                    error = %e,
                    "Query execution failed"
                );
            }
        }

        result
    }
}

/// Transaction logging
pub mod transaction_logging {
    use super::*;
    use tracing::{info, warn, error, instrument};

    #[instrument(
        name = "transaction",
        skip(coordinator),
        fields(txn_id = %txn_id.0)
    )]
    pub async fn log_transaction<F, T>(
        txn_id: TransactionId,
        coordinator: &TransactionCoordinator,
        operation: F,
    ) -> Result<T, TransactionError>
    where
        F: Future<Output = Result<T, TransactionError>>,
    {
        info!("Transaction started");

        let start = std::time::Instant::now();
        let result = operation.await;
        let duration = start.elapsed();

        match &result {
            Ok(_) => {
                info!(
                    duration_ms = duration.as_millis() as u64,
                    "Transaction committed"
                );
            }
            Err(TransactionError::CommitConflict(reason)) => {
                warn!(
                    duration_ms = duration.as_millis() as u64,
                    conflict_reason = %reason,
                    "Transaction aborted due to conflict"
                );
            }
            Err(e) => {
                error!(
                    duration_ms = duration.as_millis() as u64,
                    error = %e,
                    "Transaction failed"
                );
            }
        }

        result
    }
}

/// Compaction logging
pub mod compaction_logging {
    use super::*;
    use tracing::{info, debug, instrument, Span};

    #[instrument(
        name = "compaction",
        skip(task),
        fields(
            input_level = %task.input_level(),
            output_level = %task.output_level(),
            input_files = %task.input_file_count(),
        )
    )]
    pub fn log_compaction_start(task: &CompactionTask) -> Span {
        info!("Compaction started");
        Span::current()
    }

    pub fn log_compaction_complete(
        span: Span,
        result: &CompactionResult,
    ) {
        span.in_scope(|| {
            info!(
                duration_ms = result.duration.as_millis() as u64,
                bytes_read = result.bytes_read,
                bytes_written = result.bytes_written,
                files_created = result.files_created,
                files_deleted = result.files_deleted,
                "Compaction completed"
            );
        });
    }
}

/// Recovery logging
pub mod recovery_logging {
    use super::*;
    use tracing::{info, warn, error, instrument};

    #[instrument(name = "recovery")]
    pub fn log_recovery_start() {
        info!("Starting crash recovery");
    }

    pub fn log_analysis_complete(result: &AnalysisResult) {
        info!(
            active_transactions = result.active_transactions.len(),
            dirty_pages = result.dirty_page_table.len(),
            redo_lsn = ?result.redo_lsn,
            "Analysis phase complete"
        );
    }

    pub fn log_redo_complete(stats: &RedoStats) {
        info!(
            records_processed = stats.records_processed,
            records_redone = stats.records_redone,
            records_skipped = stats.records_skipped,
            "Redo phase complete"
        );
    }

    pub fn log_undo_complete(stats: &UndoStats) {
        info!(
            transactions_undone = stats.transactions_undone,
            operations_undone = stats.operations_undone,
            clrs_written = stats.clrs_written,
            "Undo phase complete"
        );
    }

    pub fn log_recovery_complete(duration: std::time::Duration) {
        info!(
            duration_ms = duration.as_millis() as u64,
            "Crash recovery completed"
        );
    }
}
```

### Log Sampling

```rust
use rand::Rng;

/// Sampled logging for high-frequency events
pub struct SampledLogger {
    sample_rate: f64,
    rng: parking_lot::Mutex<rand::rngs::SmallRng>,
}

impl SampledLogger {
    pub fn new(sample_rate: f64) -> Self {
        use rand::SeedableRng;
        Self {
            sample_rate,
            rng: parking_lot::Mutex::new(rand::rngs::SmallRng::from_entropy()),
        }
    }

    pub fn should_log(&self) -> bool {
        self.rng.lock().gen::<f64>() < self.sample_rate
    }

    #[inline]
    pub fn maybe_log<F>(&self, f: F)
    where
        F: FnOnce(),
    {
        if self.should_log() {
            f();
        }
    }
}

/// Global sampled logger for cache operations
lazy_static::lazy_static! {
    pub static ref CACHE_LOGGER: SampledLogger = SampledLogger::new(0.01); // 1% sampling
}

/// Usage:
/// CACHE_LOGGER.maybe_log(|| {
///     tracing::debug!(key = %key, hit = true, "Cache access");
/// });
```

### Log Rotation

```rust
use tracing_appender::{non_blocking, rolling};

/// Initialize logging with file rotation
pub fn init_logging_with_rotation(config: LoggingConfig) -> Result<LoggingGuard, LoggingError> {
    let file_appender = if let Some(path) = &config.file_path {
        let directory = path.parent().unwrap_or(Path::new("."));
        let filename = path.file_name().unwrap_or_default().to_str().unwrap_or("ecsdb.log");

        Some(rolling::daily(directory, filename))
    } else {
        None
    };

    let (non_blocking, guard) = if let Some(appender) = file_appender {
        let (nb, g) = non_blocking(appender);
        (Some(nb), Some(g))
    } else {
        (None, None)
    };

    let env_filter = EnvFilter::from_default_env()
        .add_directive(config.level.into());

    let subscriber = tracing_subscriber::registry().with(env_filter);

    if let Some(file_writer) = non_blocking {
        let file_layer = fmt::layer()
            .json()
            .with_writer(file_writer);

        let console_layer = fmt::layer()
            .pretty()
            .with_ansi(config.ansi_colors);

        subscriber
            .with(file_layer)
            .with(console_layer)
            .init();
    } else {
        let console_layer = fmt::layer()
            .pretty()
            .with_ansi(config.ansi_colors);

        subscriber.with(console_layer).init();
    }

    Ok(LoggingGuard { _guard: guard })
}

/// Guard that flushes logs on drop
pub struct LoggingGuard {
    _guard: Option<tracing_appender::non_blocking::WorkerGuard>,
}
```

## Acceptance Criteria
- [ ] Configurable log levels (trace, debug, info, warn, error)
- [ ] Multiple output formats (pretty, compact, JSON)
- [ ] Structured fields in log events
- [ ] Span-based context propagation
- [ ] Component-specific logging modules
- [ ] Log sampling for high-frequency events
- [ ] File rotation support
- [ ] Environment-based filter configuration
- [ ] Integration with tracing crate
- [ ] Performance benchmarks for logging overhead

## Dependencies
- tracing crate
- tracing-subscriber crate
- tracing-appender for file output

## Blocked By
- None

## Notes
- Structured logging enables log analysis tools
- Spans provide context for distributed operations
- JSON format integrates with log aggregation systems
- Sampling prevents log volume explosion
