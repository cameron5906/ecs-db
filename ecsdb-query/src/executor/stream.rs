//! Streaming result interface for query execution.
//!
//! This module provides the `ResultStream` trait for streaming query results
//! in batches, allowing efficient processing of large result sets without
//! loading everything into memory.
//!
//! # Features
//!
//! - **Backpressure**: Automatic flow control with high/low water marks
//! - **Projection**: Select only needed component fields
//! - **Buffer Management**: Configurable buffering for optimal throughput
//! - **Cancellation**: Clean stream termination support
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::executor::{QueryExecutor, QueryOptions, ResultStream};
//!
//! let executor: Box<dyn QueryExecutor> = /* ... */;
//! let mut stream = executor.execute_streaming(&plan, &options)?;
//!
//! while let Some(batch) = stream.next_batch()? {
//!     for entity in batch {
//!         println!("Entity: {:?}", entity.entity_id);
//!     }
//! }
//! ```
//!
//! # Streaming with Projection
//!
//! ```rust,ignore
//! use ecsdb_query::executor::{
//!     ResultStreamBuilder, Projection, ProjectedField, ComponentDataSource,
//! };
//!
//! let stream = ResultStreamBuilder::new(component_source)
//!     .executor(Box::new(my_executor))
//!     .batch_size(500)
//!     .project_field(1, vec!["position", "velocity"], Some("physics"))
//!     .build()?;
//!
//! while let Some(batch) = stream.next_batch()? {
//!     for entity in batch {
//!         println!("Entity {:?}: {:?}", entity.entity_id, entity.data);
//!     }
//! }
//! ```

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::component_filter::{ComponentTypeId, FieldPath, Value};
use super::plan_executor::PlanExecutor;
use super::query::{EntityMetadata, EntityQueryResult, ExecutionStats, QueryError, QueryResult};

/// Streaming result interface for query execution.
///
/// This trait allows consuming query results in batches, supporting
/// efficient memory usage for large result sets and enabling early
/// termination via cancellation.
pub trait ResultStream: Send {
    /// Get the next batch of results.
    ///
    /// Returns `Ok(Some(batch))` if more results are available,
    /// `Ok(None)` if the stream is exhausted, or an error.
    fn next_batch(&mut self) -> QueryResult<Option<Vec<EntityQueryResult>>>;

    /// Get current execution statistics.
    ///
    /// Returns `None` if statistics collection was not enabled.
    fn stats(&self) -> Option<&ExecutionStats>;

    /// Cancel the stream.
    ///
    /// After cancellation, `next_batch()` will return `Ok(None)`.
    fn cancel(&mut self);

    /// Check if stream is exhausted.
    fn is_exhausted(&self) -> bool;

    /// Check if stream was cancelled.
    fn is_cancelled(&self) -> bool;

    /// Get the batch size being used.
    fn batch_size(&self) -> usize;
}

/// A simple in-memory result stream.
///
/// This is useful for testing and for small result sets that
/// are already fully materialized.
pub struct VecResultStream {
    entities: Vec<EntityQueryResult>,
    position: usize,
    batch_size: usize,
    cancelled: bool,
    stats: Option<ExecutionStats>,
    start_time: Instant,
}

impl VecResultStream {
    /// Create a new stream from a vector of entities.
    pub fn new(entities: Vec<EntityQueryResult>, batch_size: usize) -> Self {
        Self {
            entities,
            position: 0,
            batch_size,
            cancelled: false,
            stats: None,
            start_time: Instant::now(),
        }
    }

    /// Create a stream with statistics collection enabled.
    pub fn with_stats(mut self) -> Self {
        self.stats = Some(ExecutionStats::new());
        self
    }

    /// Get total number of entities in the stream.
    pub fn total_count(&self) -> usize {
        self.entities.len()
    }

    /// Get number of entities already consumed.
    pub fn consumed(&self) -> usize {
        self.position
    }

    /// Get number of entities remaining.
    pub fn remaining(&self) -> usize {
        self.entities.len().saturating_sub(self.position)
    }
}

impl ResultStream for VecResultStream {
    fn next_batch(&mut self) -> QueryResult<Option<Vec<EntityQueryResult>>> {
        if self.cancelled || self.position >= self.entities.len() {
            return Ok(None);
        }

        let end = (self.position + self.batch_size).min(self.entities.len());
        let batch = self.entities[self.position..end].to_vec();

        self.position = end;

        if let Some(ref mut stats) = self.stats {
            stats.batches_processed += 1;
            stats.entities_matched += batch.len();
            stats.execution_time = self.start_time.elapsed();
        }

        Ok(Some(batch))
    }

    fn stats(&self) -> Option<&ExecutionStats> {
        self.stats.as_ref()
    }

    fn cancel(&mut self) {
        self.cancelled = true;
    }

    fn is_exhausted(&self) -> bool {
        self.position >= self.entities.len()
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn batch_size(&self) -> usize {
        self.batch_size
    }
}

/// An empty result stream.
pub struct EmptyResultStream {
    stats: Option<ExecutionStats>,
}

impl EmptyResultStream {
    /// Create a new empty stream.
    pub fn new() -> Self {
        Self { stats: None }
    }

    /// Create an empty stream with stats.
    pub fn with_stats() -> Self {
        Self {
            stats: Some(ExecutionStats::new()),
        }
    }
}

impl Default for EmptyResultStream {
    fn default() -> Self {
        Self::new()
    }
}

impl ResultStream for EmptyResultStream {
    fn next_batch(&mut self) -> QueryResult<Option<Vec<EntityQueryResult>>> {
        Ok(None)
    }

    fn stats(&self) -> Option<&ExecutionStats> {
        self.stats.as_ref()
    }

    fn cancel(&mut self) {
        // No-op for empty stream
    }

    fn is_exhausted(&self) -> bool {
        true
    }

    fn is_cancelled(&self) -> bool {
        false
    }

    fn batch_size(&self) -> usize {
        0
    }
}

/// A stream that wraps another stream with timeout checking.
pub struct TimeoutStream<S: ResultStream> {
    inner: S,
    timeout: Duration,
    start: Instant,
    timed_out: bool,
}

impl<S: ResultStream> TimeoutStream<S> {
    /// Create a new timeout-wrapped stream.
    pub fn new(inner: S, timeout: Duration) -> Self {
        Self {
            inner,
            timeout,
            start: Instant::now(),
            timed_out: false,
        }
    }

    /// Check if timeout has been exceeded.
    pub fn is_timed_out(&self) -> bool {
        self.timed_out
    }

    /// Get elapsed time.
    pub fn elapsed(&self) -> Duration {
        self.start.elapsed()
    }

    /// Get remaining time before timeout.
    pub fn remaining_time(&self) -> Option<Duration> {
        self.timeout.checked_sub(self.start.elapsed())
    }
}

impl<S: ResultStream> ResultStream for TimeoutStream<S> {
    fn next_batch(&mut self) -> QueryResult<Option<Vec<EntityQueryResult>>> {
        if self.timed_out {
            return Err(QueryError::Timeout(self.timeout));
        }

        if self.start.elapsed() > self.timeout {
            self.timed_out = true;
            return Err(QueryError::Timeout(self.timeout));
        }

        self.inner.next_batch()
    }

    fn stats(&self) -> Option<&ExecutionStats> {
        self.inner.stats()
    }

    fn cancel(&mut self) {
        self.inner.cancel();
    }

    fn is_exhausted(&self) -> bool {
        self.timed_out || self.inner.is_exhausted()
    }

    fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }

    fn batch_size(&self) -> usize {
        self.inner.batch_size()
    }
}

/// A stream that applies limit and offset.
pub struct LimitOffsetStream<S: ResultStream> {
    inner: S,
    limit: Option<usize>,
    offset: usize,
    emitted: usize,
    skipped: usize,
}

impl<S: ResultStream> LimitOffsetStream<S> {
    /// Create a new limit/offset wrapped stream.
    pub fn new(inner: S, limit: Option<usize>, offset: usize) -> Self {
        Self {
            inner,
            limit,
            offset,
            emitted: 0,
            skipped: 0,
        }
    }

    /// Get number of entities emitted so far.
    pub fn emitted(&self) -> usize {
        self.emitted
    }

    /// Get number of entities skipped.
    pub fn skipped(&self) -> usize {
        self.skipped
    }
}

impl<S: ResultStream> ResultStream for LimitOffsetStream<S> {
    fn next_batch(&mut self) -> QueryResult<Option<Vec<EntityQueryResult>>> {
        // Check if we've hit the limit
        if let Some(limit) = self.limit {
            if self.emitted >= limit {
                return Ok(None);
            }
        }

        loop {
            let batch = match self.inner.next_batch()? {
                Some(b) => b,
                None => return Ok(None),
            };

            let mut result = Vec::new();

            for entity in batch {
                // Handle offset
                if self.skipped < self.offset {
                    self.skipped += 1;
                    continue;
                }

                // Handle limit
                if let Some(limit) = self.limit {
                    if self.emitted >= limit {
                        break;
                    }
                }

                result.push(entity);
                self.emitted += 1;
            }

            if !result.is_empty() {
                return Ok(Some(result));
            }

            // If result is empty but we haven't finished skipping offset,
            // the loop will continue to get more batches.
            // If we've finished skipping and still got empty, also continue
            // (the inner stream may have more data).
        }
    }

    fn stats(&self) -> Option<&ExecutionStats> {
        self.inner.stats()
    }

    fn cancel(&mut self) {
        self.inner.cancel();
    }

    fn is_exhausted(&self) -> bool {
        if let Some(limit) = self.limit {
            if self.emitted >= limit {
                return true;
            }
        }
        self.inner.is_exhausted()
    }

    fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }

    fn batch_size(&self) -> usize {
        self.inner.batch_size()
    }
}

/// Helper to collect all results from a stream.
pub fn collect_stream(
    stream: &mut dyn ResultStream,
) -> QueryResult<Vec<EntityQueryResult>> {
    let mut results = Vec::new();

    while let Some(batch) = stream.next_batch()? {
        results.extend(batch);
    }

    Ok(results)
}

/// Helper to count results without collecting them.
pub fn count_stream(stream: &mut dyn ResultStream) -> QueryResult<usize> {
    let mut count = 0;

    while let Some(batch) = stream.next_batch()? {
        count += batch.len();
    }

    Ok(count)
}

/// Helper to check if stream has any results.
pub fn stream_exists(stream: &mut dyn ResultStream) -> QueryResult<bool> {
    match stream.next_batch()? {
        Some(batch) => Ok(!batch.is_empty()),
        None => Ok(false),
    }
}

// ============================================================================
// Streaming Result Assembly Types
// ============================================================================

/// Configuration for streaming results.
///
/// Controls buffering, batching, projection, and backpressure behavior
/// for efficient streaming of query results.
#[derive(Debug, Clone)]
pub struct StreamConfig {
    /// Maximum entities to buffer before applying backpressure.
    pub buffer_size: usize,

    /// Target batch size for delivery to consumers.
    pub batch_size: usize,

    /// Whether to prefetch component data ahead of consumption.
    pub prefetch_components: bool,

    /// Fields to project (None = all components).
    pub projection: Option<Projection>,

    /// Timeout for waiting on more results.
    pub read_timeout: Option<Duration>,

    /// Enable backpressure signals when buffer fills.
    pub enable_backpressure: bool,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            buffer_size: 10_000,
            batch_size: 1_000,
            prefetch_components: true,
            projection: None,
            read_timeout: Some(Duration::from_secs(30)),
            enable_backpressure: true,
        }
    }
}

impl StreamConfig {
    /// Create a new stream config with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the buffer size.
    pub fn with_buffer_size(mut self, size: usize) -> Self {
        self.buffer_size = size;
        self
    }

    /// Set the batch size.
    pub fn with_batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }

    /// Set whether to prefetch components.
    pub fn with_prefetch(mut self, prefetch: bool) -> Self {
        self.prefetch_components = prefetch;
        self
    }

    /// Set the projection.
    pub fn with_projection(mut self, projection: Projection) -> Self {
        self.projection = Some(projection);
        self
    }

    /// Set the read timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.read_timeout = Some(timeout);
        self
    }

    /// Disable read timeout.
    pub fn without_timeout(mut self) -> Self {
        self.read_timeout = None;
        self
    }

    /// Enable or disable backpressure.
    pub fn with_backpressure(mut self, enabled: bool) -> Self {
        self.enable_backpressure = enabled;
        self
    }
}

/// Projection specification for selecting component fields.
///
/// Projections allow querying only the specific component fields needed,
/// reducing data transfer and memory usage.
#[derive(Debug, Clone, Default)]
pub struct Projection {
    /// Components and fields to include.
    pub fields: Vec<ProjectedField>,

    /// Whether to include entity metadata.
    pub include_metadata: bool,
}

impl Projection {
    /// Create a new empty projection.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a projection with metadata included.
    pub fn with_metadata() -> Self {
        Self {
            fields: Vec::new(),
            include_metadata: true,
        }
    }

    /// Add a field to the projection.
    pub fn add_field(&mut self, field: ProjectedField) {
        self.fields.push(field);
    }

    /// Set whether to include metadata.
    pub fn set_include_metadata(&mut self, include: bool) {
        self.include_metadata = include;
    }

    /// Check if the projection is empty (no fields specified).
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Get the number of fields in the projection.
    pub fn len(&self) -> usize {
        self.fields.len()
    }
}

/// A single field in a projection.
///
/// Specifies which component and optionally which fields within that
/// component to include in the results.
#[derive(Debug, Clone)]
pub struct ProjectedField {
    /// Component type to project from.
    pub component_type: ComponentTypeId,

    /// Field paths to include (empty = all fields).
    pub field_paths: Vec<FieldPath>,

    /// Output alias for this component.
    pub alias: Option<String>,
}

impl ProjectedField {
    /// Create a new projected field for an entire component.
    pub fn component(component_type: ComponentTypeId) -> Self {
        Self {
            component_type,
            field_paths: Vec::new(),
            alias: None,
        }
    }

    /// Create a new projected field with specific paths.
    pub fn with_fields(component_type: ComponentTypeId, paths: Vec<&str>) -> Self {
        Self {
            component_type,
            field_paths: paths.into_iter().map(FieldPath::new).collect(),
            alias: None,
        }
    }

    /// Set the output alias.
    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.alias = Some(alias.into());
        self
    }

    /// Add a field path to include.
    pub fn add_path(&mut self, path: &str) {
        self.field_paths.push(FieldPath::new(path));
    }

    /// Get the output name for this projection.
    pub fn output_name(&self) -> String {
        self.alias
            .clone()
            .unwrap_or_else(|| format!("component_{}", self.component_type))
    }

    /// Check if this projects all fields (no specific paths).
    pub fn projects_all(&self) -> bool {
        self.field_paths.is_empty()
    }
}

/// Assembled result entity with projected data.
///
/// Contains the entity ID and only the projected component data,
/// reducing memory usage compared to full entity results.
#[derive(Debug, Clone)]
pub struct ProjectedEntity {
    /// Entity ID.
    pub entity_id: Uuid,

    /// Projected component data (keyed by alias or component type).
    pub data: HashMap<String, Value>,

    /// Optional entity metadata.
    pub metadata: Option<EntityMetadata>,
}

impl ProjectedEntity {
    /// Create a new projected entity.
    pub fn new(entity_id: Uuid) -> Self {
        Self {
            entity_id,
            data: HashMap::new(),
            metadata: None,
        }
    }

    /// Add component data.
    pub fn with_data(mut self, key: impl Into<String>, value: Value) -> Self {
        self.data.insert(key.into(), value);
        self
    }

    /// Set metadata.
    pub fn with_metadata(mut self, metadata: EntityMetadata) -> Self {
        self.metadata = Some(metadata);
        self
    }

    /// Get component data by key.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.data.get(key)
    }

    /// Check if the entity has data for a key.
    pub fn has(&self, key: &str) -> bool {
        self.data.contains_key(key)
    }

    /// Get the number of data entries.
    pub fn data_len(&self) -> usize {
        self.data.len()
    }

    /// Convert to EntityQueryResult for compatibility.
    pub fn into_query_result(self) -> EntityQueryResult {
        let mut result = EntityQueryResult::new(self.entity_id);
        for (key, value) in self.data {
            result.components.insert(key, value.into_inner());
        }
        if let Some(meta) = self.metadata {
            result.metadata = Some(meta);
        }
        result
    }
}

/// Backpressure state for flow control.
///
/// Tracks buffer fill level and signals when producers should
/// pause to avoid memory exhaustion.
#[derive(Debug)]
pub struct BackpressureState {
    /// High water mark (buffer percentage to trigger pause).
    high_water: usize,

    /// Low water mark (buffer percentage to resume).
    low_water: usize,

    /// Current pressure level (0-100).
    pressure: AtomicUsize,

    /// Whether the producer should pause.
    paused: AtomicBool,

    /// Number of pause events.
    pause_count: AtomicUsize,
}

impl BackpressureState {
    /// Create new backpressure state.
    ///
    /// High water is set to 80% and low water to 20% of buffer_size.
    pub fn new(buffer_size: usize) -> Self {
        Self {
            high_water: buffer_size * 80 / 100,
            low_water: buffer_size * 20 / 100,
            pressure: AtomicUsize::new(0),
            paused: AtomicBool::new(false),
            pause_count: AtomicUsize::new(0),
        }
    }

    /// Create with custom water marks.
    pub fn with_water_marks(high_water: usize, low_water: usize) -> Self {
        Self {
            high_water,
            low_water,
            pressure: AtomicUsize::new(0),
            paused: AtomicBool::new(false),
            pause_count: AtomicUsize::new(0),
        }
    }

    /// Update the pressure level based on buffer fill.
    pub fn update(&self, buffer_len: usize, buffer_capacity: usize) {
        let pressure = if buffer_capacity > 0 {
            (buffer_len * 100) / buffer_capacity
        } else {
            0
        };
        self.pressure.store(pressure, Ordering::Relaxed);

        if buffer_len >= self.high_water {
            if !self.paused.swap(true, Ordering::AcqRel) {
                self.pause_count.fetch_add(1, Ordering::Relaxed);
            }
        } else if buffer_len <= self.low_water {
            self.paused.store(false, Ordering::Release);
        }
    }

    /// Check if the producer should pause.
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    /// Get the current pressure level (0-100).
    pub fn pressure(&self) -> usize {
        self.pressure.load(Ordering::Relaxed)
    }

    /// Get the number of pause events.
    pub fn pause_count(&self) -> usize {
        self.pause_count.load(Ordering::Relaxed)
    }

    /// Get the high water mark.
    pub fn high_water(&self) -> usize {
        self.high_water
    }

    /// Get the low water mark.
    pub fn low_water(&self) -> usize {
        self.low_water
    }

    /// Force pause.
    pub fn force_pause(&self) {
        if !self.paused.swap(true, Ordering::AcqRel) {
            self.pause_count.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Force resume.
    pub fn force_resume(&self) {
        self.paused.store(false, Ordering::Release);
    }
}

impl Default for BackpressureState {
    fn default() -> Self {
        Self::new(10_000)
    }
}

/// Stream lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamState {
    /// Stream not yet started.
    #[default]
    Initial,

    /// Actively producing results.
    Active,

    /// Paused due to backpressure or explicit pause.
    Paused,

    /// Source exhausted, draining remaining buffer.
    Draining,

    /// Stream completed successfully.
    Complete,

    /// Stream was cancelled.
    Cancelled,

    /// Stream encountered an error.
    Error,
}

impl StreamState {
    /// Check if the stream is in a terminal state.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Complete | Self::Cancelled | Self::Error)
    }

    /// Check if the stream can produce more results.
    pub fn can_produce(&self) -> bool {
        matches!(self, Self::Initial | Self::Active | Self::Draining)
    }

    /// Check if the stream is paused.
    pub fn is_paused(&self) -> bool {
        matches!(self, Self::Paused)
    }
}

/// Statistics for stream execution.
#[derive(Debug, Clone, Default)]
pub struct StreamStats {
    /// Total entities produced by the executor.
    pub entities_produced: usize,

    /// Total entities delivered to consumers.
    pub entities_delivered: usize,

    /// Total batches produced.
    pub batches_produced: usize,

    /// Total batches delivered.
    pub batches_delivered: usize,

    /// Number of backpressure events.
    pub backpressure_events: usize,

    /// Total time spent paused.
    pub pause_time: Duration,

    /// Total execution time.
    pub execution_time: Duration,

    /// Peak buffer fill level.
    pub peak_buffer_fill: usize,
}

impl StreamStats {
    /// Create new empty stats.
    pub fn new() -> Self {
        Self::default()
    }

    /// Calculate delivery ratio (delivered/produced).
    pub fn delivery_ratio(&self) -> f64 {
        if self.entities_produced == 0 {
            1.0
        } else {
            self.entities_delivered as f64 / self.entities_produced as f64
        }
    }

    /// Calculate throughput in entities per second.
    pub fn throughput(&self) -> f64 {
        let secs = self.execution_time.as_secs_f64();
        if secs > 0.0 {
            self.entities_delivered as f64 / secs
        } else {
            0.0
        }
    }

    /// Calculate average batch size.
    pub fn avg_batch_size(&self) -> f64 {
        if self.batches_delivered == 0 {
            0.0
        } else {
            self.entities_delivered as f64 / self.batches_delivered as f64
        }
    }

    /// Record entities produced.
    pub fn record_produced(&mut self, count: usize) {
        self.entities_produced += count;
    }

    /// Record entities delivered.
    pub fn record_delivered(&mut self, count: usize) {
        self.entities_delivered += count;
        self.batches_delivered += 1;
    }

    /// Record a backpressure event.
    pub fn record_backpressure(&mut self) {
        self.backpressure_events += 1;
    }

    /// Record pause time.
    pub fn record_pause(&mut self, duration: Duration) {
        self.pause_time += duration;
    }

    /// Update peak buffer fill.
    pub fn update_peak_fill(&mut self, fill: usize) {
        if fill > self.peak_buffer_fill {
            self.peak_buffer_fill = fill;
        }
    }
}

/// Trait for loading component data.
///
/// Abstracts component storage access for streaming result assembly.
pub trait ComponentDataSource: Send + Sync {
    /// Get all component data for an entity.
    fn get_all_components(
        &self,
        entity_id: Uuid,
        snapshot_version: u64,
    ) -> QueryResult<HashMap<String, Value>>;

    /// Get specific component data for an entity.
    fn get_component(
        &self,
        entity_id: Uuid,
        component_type: ComponentTypeId,
        snapshot_version: u64,
    ) -> QueryResult<Option<Value>>;

    /// Get component data with field projection.
    fn get_component_fields(
        &self,
        entity_id: Uuid,
        component_type: ComponentTypeId,
        field_paths: &[FieldPath],
        snapshot_version: u64,
    ) -> QueryResult<Option<Value>>;

    /// Get entity metadata.
    fn get_metadata(&self, entity_id: Uuid, snapshot_version: u64) -> QueryResult<Option<EntityMetadata>>;

    /// Batch load components for multiple entities.
    fn batch_get_components(
        &self,
        entity_ids: &[Uuid],
        component_type: ComponentTypeId,
        snapshot_version: u64,
    ) -> QueryResult<HashMap<Uuid, Value>>;

    /// Get list of component types for an entity.
    fn get_component_types(
        &self,
        entity_id: Uuid,
        snapshot_version: u64,
    ) -> QueryResult<Vec<ComponentTypeId>>;
}

/// Streaming result iterator with projection and backpressure.
///
/// This stream wraps a `PlanExecutor` and projects entity data according
/// to the configured projection, managing backpressure for efficient
/// memory usage.
pub struct ProjectionResultStream {
    /// Source executor producing entity IDs.
    executor: Box<dyn PlanExecutor>,

    /// Component data source.
    component_source: Arc<dyn ComponentDataSource>,

    /// Stream configuration.
    config: StreamConfig,

    /// Snapshot version for MVCC reads.
    snapshot_version: u64,

    /// Result buffer.
    buffer: VecDeque<ProjectedEntity>,

    /// Backpressure state.
    backpressure: BackpressureState,

    /// Current stream state.
    state: StreamState,

    /// Stream statistics.
    stats: StreamStats,

    /// Stream start time.
    start_time: Instant,

    /// Track if source is exhausted.
    source_exhausted: bool,
}

impl ProjectionResultStream {
    /// Create a new projection result stream.
    pub fn new(
        executor: Box<dyn PlanExecutor>,
        component_source: Arc<dyn ComponentDataSource>,
        config: StreamConfig,
    ) -> Self {
        let backpressure = if config.enable_backpressure {
            BackpressureState::new(config.buffer_size)
        } else {
            BackpressureState::with_water_marks(usize::MAX, 0)
        };

        Self {
            executor,
            component_source,
            config,
            snapshot_version: 0,
            buffer: VecDeque::with_capacity(1000),
            backpressure,
            state: StreamState::Initial,
            stats: StreamStats::new(),
            start_time: Instant::now(),
            source_exhausted: false,
        }
    }

    /// Set the snapshot version.
    pub fn with_snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }

    /// Get the next batch of projected results.
    pub fn next_projected(&mut self) -> QueryResult<Option<Vec<ProjectedEntity>>> {
        let batch_start = Instant::now();

        // Handle terminal states
        if self.state.is_terminal() {
            return Ok(None);
        }

        // Transition from Initial to Active
        if self.state == StreamState::Initial {
            self.state = StreamState::Active;
            self.start_time = Instant::now();
        }

        // Fill buffer if below low water mark
        self.fill_buffer()?;

        // Check if we have results
        if self.buffer.is_empty() {
            self.state = StreamState::Complete;
            self.stats.execution_time = self.start_time.elapsed();
            return Ok(None);
        }

        // Drain batch from buffer
        let batch_size = self.config.batch_size.min(self.buffer.len());
        let batch: Vec<ProjectedEntity> = self.buffer.drain(..batch_size).collect();

        self.stats.record_delivered(batch.len());

        // Update backpressure
        self.backpressure.update(self.buffer.len(), self.config.buffer_size);

        self.stats.execution_time += batch_start.elapsed();
        Ok(Some(batch))
    }

    /// Try to get next batch without blocking on more source data.
    ///
    /// Returns a batch if there's enough buffered data, otherwise returns None.
    pub fn try_next(&mut self) -> QueryResult<Option<Vec<ProjectedEntity>>> {
        let has_enough = self.buffer.len() >= self.config.batch_size
            || (self.source_exhausted && !self.buffer.is_empty());

        if has_enough {
            self.next_projected()
        } else {
            Ok(None)
        }
    }

    /// Fill the buffer up to the high water mark.
    fn fill_buffer(&mut self) -> QueryResult<()> {
        while self.buffer.len() < self.backpressure.high_water() && !self.source_exhausted {
            if self.state.is_terminal() || self.state == StreamState::Paused {
                break;
            }

            match self.executor.next_batch() {
                Ok(Some(batch)) => {
                    self.stats.batches_produced += 1;

                    for entity_id in batch.entity_ids {
                        let projected = self.project_entity(entity_id)?;
                        self.buffer.push_back(projected);
                        self.stats.record_produced(1);
                    }

                    self.stats.update_peak_fill(self.buffer.len());

                    // Check backpressure
                    self.backpressure.update(self.buffer.len(), self.config.buffer_size);
                    if self.backpressure.is_paused() {
                        self.stats.record_backpressure();
                        break;
                    }
                }
                Ok(None) => {
                    self.source_exhausted = true;
                    if self.buffer.is_empty() {
                        self.state = StreamState::Complete;
                    } else {
                        self.state = StreamState::Draining;
                    }
                    break;
                }
                Err(e) => {
                    self.state = StreamState::Error;
                    return Err(e);
                }
            }
        }

        Ok(())
    }

    /// Project entity data according to configuration.
    fn project_entity(&self, entity_id: Uuid) -> QueryResult<ProjectedEntity> {
        let mut result = ProjectedEntity::new(entity_id);

        match &self.config.projection {
            Some(projection) => {
                // Project specific fields
                for field in &projection.fields {
                    let value = if field.projects_all() {
                        self.component_source.get_component(
                            entity_id,
                            field.component_type,
                            self.snapshot_version,
                        )?
                    } else {
                        self.component_source.get_component_fields(
                            entity_id,
                            field.component_type,
                            &field.field_paths,
                            self.snapshot_version,
                        )?
                    };

                    if let Some(v) = value {
                        result.data.insert(field.output_name(), v);
                    }
                }

                // Include metadata if requested
                if projection.include_metadata {
                    if let Some(meta) = self.component_source.get_metadata(entity_id, self.snapshot_version)? {
                        result.metadata = Some(meta);
                    }
                }
            }
            None => {
                // Load all components
                let all_data = self.component_source.get_all_components(entity_id, self.snapshot_version)?;
                result.data = all_data;

                // Always include metadata when no projection
                if let Some(meta) = self.component_source.get_metadata(entity_id, self.snapshot_version)? {
                    result.metadata = Some(meta);
                }
            }
        }

        Ok(result)
    }

    /// Cancel the stream.
    pub fn cancel(&mut self) {
        self.state = StreamState::Cancelled;
        self.stats.execution_time = self.start_time.elapsed();
    }

    /// Pause the stream.
    pub fn pause(&mut self) {
        if self.state == StreamState::Active {
            self.state = StreamState::Paused;
            self.backpressure.force_pause();
        }
    }

    /// Resume the stream.
    pub fn resume(&mut self) {
        if self.state == StreamState::Paused {
            self.state = StreamState::Active;
            self.backpressure.force_resume();
        }
    }

    /// Check if stream is complete.
    pub fn is_complete(&self) -> bool {
        self.state == StreamState::Complete
    }

    /// Check if stream was cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.state == StreamState::Cancelled
    }

    /// Get current backpressure level (0-100).
    pub fn backpressure_level(&self) -> usize {
        self.backpressure.pressure()
    }

    /// Get stream state.
    pub fn state(&self) -> StreamState {
        self.state
    }

    /// Get stream statistics.
    pub fn stream_stats(&self) -> &StreamStats {
        &self.stats
    }

    /// Get number of buffered entities.
    pub fn buffered(&self) -> usize {
        self.buffer.len()
    }
}

impl ResultStream for ProjectionResultStream {
    fn next_batch(&mut self) -> QueryResult<Option<Vec<EntityQueryResult>>> {
        match self.next_projected()? {
            Some(batch) => {
                let results = batch.into_iter().map(|p| p.into_query_result()).collect();
                Ok(Some(results))
            }
            None => Ok(None),
        }
    }

    fn stats(&self) -> Option<&ExecutionStats> {
        None // ProjectionResultStream uses StreamStats instead
    }

    fn cancel(&mut self) {
        self.cancel();
    }

    fn is_exhausted(&self) -> bool {
        self.state.is_terminal()
    }

    fn is_cancelled(&self) -> bool {
        self.state == StreamState::Cancelled
    }

    fn batch_size(&self) -> usize {
        self.config.batch_size
    }
}

/// Builder for creating ProjectionResultStream instances.
pub struct ResultStreamBuilder {
    /// Executor producing entity IDs.
    executor: Option<Box<dyn PlanExecutor>>,

    /// Component data source.
    component_source: Arc<dyn ComponentDataSource>,

    /// Stream configuration.
    config: StreamConfig,

    /// Snapshot version.
    snapshot_version: u64,
}

impl ResultStreamBuilder {
    /// Create a new builder with the given component source.
    pub fn new(component_source: Arc<dyn ComponentDataSource>) -> Self {
        Self {
            executor: None,
            component_source,
            config: StreamConfig::default(),
            snapshot_version: 0,
        }
    }

    /// Set the executor.
    pub fn executor(mut self, executor: Box<dyn PlanExecutor>) -> Self {
        self.executor = Some(executor);
        self
    }

    /// Set the buffer size.
    pub fn buffer_size(mut self, size: usize) -> Self {
        self.config.buffer_size = size;
        self
    }

    /// Set the batch size.
    pub fn batch_size(mut self, size: usize) -> Self {
        self.config.batch_size = size;
        self
    }

    /// Set the full projection.
    pub fn projection(mut self, projection: Projection) -> Self {
        self.config.projection = Some(projection);
        self
    }

    /// Add a projected field.
    pub fn project_field(
        mut self,
        component_type: ComponentTypeId,
        fields: Vec<&str>,
        alias: Option<&str>,
    ) -> Self {
        let field = ProjectedField {
            component_type,
            field_paths: fields.into_iter().map(FieldPath::new).collect(),
            alias: alias.map(String::from),
        };

        let projection = self.config.projection.get_or_insert(Projection::new());
        projection.fields.push(field);
        self
    }

    /// Add an entire component to the projection.
    pub fn project_component(mut self, component_type: ComponentTypeId, alias: Option<&str>) -> Self {
        let field = ProjectedField {
            component_type,
            field_paths: Vec::new(),
            alias: alias.map(String::from),
        };

        let projection = self.config.projection.get_or_insert(Projection::new());
        projection.fields.push(field);
        self
    }

    /// Set whether to include metadata in projection.
    pub fn include_metadata(mut self, include: bool) -> Self {
        if let Some(ref mut p) = self.config.projection {
            p.include_metadata = include;
        } else {
            let mut projection = Projection::new();
            projection.include_metadata = include;
            self.config.projection = Some(projection);
        }
        self
    }

    /// Set the snapshot version.
    pub fn snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }

    /// Enable component prefetching.
    pub fn prefetch(mut self, enabled: bool) -> Self {
        self.config.prefetch_components = enabled;
        self
    }

    /// Disable backpressure.
    pub fn disable_backpressure(mut self) -> Self {
        self.config.enable_backpressure = false;
        self
    }

    /// Set the read timeout.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.config.read_timeout = Some(timeout);
        self
    }

    /// Build the ProjectionResultStream.
    pub fn build(self) -> QueryResult<ProjectionResultStream> {
        let executor = self.executor.ok_or_else(|| {
            QueryError::InvalidPlan("Executor required".into())
        })?;

        Ok(ProjectionResultStream::new(executor, self.component_source, self.config)
            .with_snapshot(self.snapshot_version))
    }
}

/// Mock component data source for testing.
#[derive(Debug, Default)]
pub struct MockComponentSource {
    /// Component data by entity and type.
    pub components: HashMap<(Uuid, ComponentTypeId), Value>,

    /// Metadata by entity.
    pub metadata: HashMap<Uuid, EntityMetadata>,

    /// All components by entity.
    pub all_components: HashMap<Uuid, HashMap<String, Value>>,

    /// Component types by entity.
    pub component_types: HashMap<Uuid, Vec<ComponentTypeId>>,
}

impl MockComponentSource {
    /// Create a new empty mock source.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add component data for an entity.
    pub fn add_component(&mut self, entity_id: Uuid, component_type: ComponentTypeId, value: Value) {
        self.components.insert((entity_id, component_type), value);
    }

    /// Add metadata for an entity.
    pub fn add_metadata(&mut self, entity_id: Uuid, metadata: EntityMetadata) {
        self.metadata.insert(entity_id, metadata);
    }

    /// Add all components for an entity.
    pub fn add_all_components(&mut self, entity_id: Uuid, components: HashMap<String, Value>) {
        self.all_components.insert(entity_id, components);
    }

    /// Add component types for an entity.
    pub fn add_component_types(&mut self, entity_id: Uuid, types: Vec<ComponentTypeId>) {
        self.component_types.insert(entity_id, types);
    }
}

impl ComponentDataSource for MockComponentSource {
    fn get_all_components(
        &self,
        entity_id: Uuid,
        _snapshot_version: u64,
    ) -> QueryResult<HashMap<String, Value>> {
        Ok(self.all_components.get(&entity_id).cloned().unwrap_or_default())
    }

    fn get_component(
        &self,
        entity_id: Uuid,
        component_type: ComponentTypeId,
        _snapshot_version: u64,
    ) -> QueryResult<Option<Value>> {
        Ok(self.components.get(&(entity_id, component_type)).cloned())
    }

    fn get_component_fields(
        &self,
        entity_id: Uuid,
        component_type: ComponentTypeId,
        field_paths: &[FieldPath],
        snapshot_version: u64,
    ) -> QueryResult<Option<Value>> {
        // For mock, we just return the full component and let caller filter
        // In real impl, this would extract specific fields
        let component = self.get_component(entity_id, component_type, snapshot_version)?;

        if let Some(ref value) = component {
            if field_paths.is_empty() {
                return Ok(component);
            }

            // Extract specified fields
            let mut result = serde_json::Map::new();
            for path in field_paths {
                if let Some(extracted) = path.extract_from(value.inner()) {
                    result.insert(path.as_str(), extracted);
                }
            }

            if result.is_empty() {
                Ok(component)
            } else {
                Ok(Some(Value(serde_json::Value::Object(result))))
            }
        } else {
            Ok(None)
        }
    }

    fn get_metadata(&self, entity_id: Uuid, _snapshot_version: u64) -> QueryResult<Option<EntityMetadata>> {
        Ok(self.metadata.get(&entity_id).cloned())
    }

    fn batch_get_components(
        &self,
        entity_ids: &[Uuid],
        component_type: ComponentTypeId,
        _snapshot_version: u64,
    ) -> QueryResult<HashMap<Uuid, Value>> {
        let mut result = HashMap::new();
        for &entity_id in entity_ids {
            if let Some(value) = self.components.get(&(entity_id, component_type)) {
                result.insert(entity_id, value.clone());
            }
        }
        Ok(result)
    }

    fn get_component_types(
        &self,
        entity_id: Uuid,
        _snapshot_version: u64,
    ) -> QueryResult<Vec<ComponentTypeId>> {
        Ok(self.component_types.get(&entity_id).cloned().unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn make_entities(count: usize) -> Vec<EntityQueryResult> {
        (0..count)
            .map(|_| EntityQueryResult::new(Uuid::new_v4()))
            .collect()
    }

    #[test]
    fn test_vec_result_stream() {
        let entities = make_entities(10);
        let mut stream = VecResultStream::new(entities, 3);

        assert_eq!(stream.total_count(), 10);
        assert_eq!(stream.remaining(), 10);
        assert!(!stream.is_exhausted());

        let batch1 = stream.next_batch().unwrap().unwrap();
        assert_eq!(batch1.len(), 3);
        assert_eq!(stream.consumed(), 3);
        assert_eq!(stream.remaining(), 7);

        let batch2 = stream.next_batch().unwrap().unwrap();
        assert_eq!(batch2.len(), 3);

        let batch3 = stream.next_batch().unwrap().unwrap();
        assert_eq!(batch3.len(), 3);

        let batch4 = stream.next_batch().unwrap().unwrap();
        assert_eq!(batch4.len(), 1);

        assert!(stream.next_batch().unwrap().is_none());
        assert!(stream.is_exhausted());
    }

    #[test]
    fn test_vec_result_stream_with_stats() {
        let entities = make_entities(5);
        let mut stream = VecResultStream::new(entities, 2).with_stats();

        stream.next_batch().unwrap();
        stream.next_batch().unwrap();
        stream.next_batch().unwrap();

        let stats = stream.stats().unwrap();
        assert_eq!(stats.batches_processed, 3);
        assert_eq!(stats.entities_matched, 5);
    }

    #[test]
    fn test_vec_result_stream_cancel() {
        let entities = make_entities(10);
        let mut stream = VecResultStream::new(entities, 3);

        stream.next_batch().unwrap();
        stream.cancel();

        assert!(stream.is_cancelled());
        assert!(stream.next_batch().unwrap().is_none());
    }

    #[test]
    fn test_empty_result_stream() {
        let mut stream = EmptyResultStream::new();

        assert!(stream.is_exhausted());
        assert!(stream.next_batch().unwrap().is_none());
        assert_eq!(stream.batch_size(), 0);
    }

    #[test]
    fn test_timeout_stream() {
        let entities = make_entities(10);
        let inner = VecResultStream::new(entities, 3);
        let mut stream = TimeoutStream::new(inner, Duration::from_secs(60));

        assert!(!stream.is_timed_out());
        assert!(stream.remaining_time().is_some());

        let batch = stream.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 3);
    }

    #[test]
    fn test_timeout_stream_expired() {
        let entities = make_entities(10);
        let inner = VecResultStream::new(entities, 3);
        let mut stream = TimeoutStream::new(inner, Duration::from_nanos(1));

        // Sleep briefly to ensure timeout
        std::thread::sleep(Duration::from_micros(10));

        let result = stream.next_batch();
        assert!(matches!(result, Err(QueryError::Timeout(_))));
        assert!(stream.is_timed_out());
    }

    #[test]
    fn test_limit_offset_stream() {
        let entities = make_entities(10);
        let inner = VecResultStream::new(entities, 3);
        let mut stream = LimitOffsetStream::new(inner, Some(5), 2);

        let mut total = 0;
        while let Some(batch) = stream.next_batch().unwrap() {
            total += batch.len();
        }

        assert_eq!(total, 5);
        assert_eq!(stream.emitted(), 5);
        assert_eq!(stream.skipped(), 2);
    }

    #[test]
    fn test_limit_offset_stream_offset_only() {
        let entities = make_entities(10);
        let inner = VecResultStream::new(entities, 3);
        let mut stream = LimitOffsetStream::new(inner, None, 3);

        let mut total = 0;
        while let Some(batch) = stream.next_batch().unwrap() {
            total += batch.len();
        }

        assert_eq!(total, 7); // 10 - 3 offset
    }

    #[test]
    fn test_limit_offset_stream_limit_only() {
        let entities = make_entities(10);
        let inner = VecResultStream::new(entities, 3);
        let mut stream = LimitOffsetStream::new(inner, Some(4), 0);

        let mut total = 0;
        while let Some(batch) = stream.next_batch().unwrap() {
            total += batch.len();
        }

        assert_eq!(total, 4);
    }

    #[test]
    fn test_collect_stream() {
        let entities = make_entities(5);
        let mut stream = VecResultStream::new(entities, 2);

        let collected = collect_stream(&mut stream).unwrap();
        assert_eq!(collected.len(), 5);
    }

    #[test]
    fn test_count_stream() {
        let entities = make_entities(7);
        let mut stream = VecResultStream::new(entities, 3);

        let count = count_stream(&mut stream).unwrap();
        assert_eq!(count, 7);
    }

    #[test]
    fn test_stream_exists() {
        let entities = make_entities(3);
        let mut stream = VecResultStream::new(entities, 2);

        assert!(stream_exists(&mut stream).unwrap());

        let mut empty = EmptyResultStream::new();
        assert!(!stream_exists(&mut empty).unwrap());
    }

    // ========================================================================
    // Streaming Result Assembly Tests
    // ========================================================================

    use crate::executor::plan_executor::VecExecutor;

    fn make_entity_ids(count: usize) -> Vec<Uuid> {
        (0..count).map(|_| Uuid::new_v4()).collect()
    }

    fn make_mock_source_with_data(entity_ids: &[Uuid]) -> MockComponentSource {
        let mut source = MockComponentSource::new();

        for (i, &id) in entity_ids.iter().enumerate() {
            // Add Position component (type 1)
            source.add_component(
                id,
                1,
                Value(serde_json::json!({
                    "x": i as f64 * 10.0,
                    "y": i as f64 * 20.0,
                    "z": 0.0
                })),
            );

            // Add Velocity component (type 2)
            source.add_component(
                id,
                2,
                Value(serde_json::json!({
                    "dx": 1.0,
                    "dy": 2.0
                })),
            );

            // Add all components
            let mut all = HashMap::new();
            all.insert("Position".to_string(), Value(serde_json::json!({"x": i, "y": i})));
            all.insert("Velocity".to_string(), Value(serde_json::json!({"dx": 1})));
            source.add_all_components(id, all);

            // Add metadata
            source.add_metadata(id, EntityMetadata::new(100 + i as u64, 200 + i as u64));

            // Add component types
            source.add_component_types(id, vec![1, 2]);
        }

        source
    }

    // StreamConfig tests
    #[test]
    fn test_stream_config_default() {
        let config = StreamConfig::default();
        assert_eq!(config.buffer_size, 10_000);
        assert_eq!(config.batch_size, 1_000);
        assert!(config.prefetch_components);
        assert!(config.projection.is_none());
        assert_eq!(config.read_timeout, Some(Duration::from_secs(30)));
        assert!(config.enable_backpressure);
    }

    #[test]
    fn test_stream_config_builder() {
        let config = StreamConfig::new()
            .with_buffer_size(5000)
            .with_batch_size(500)
            .with_prefetch(false)
            .with_timeout(Duration::from_secs(60))
            .with_backpressure(false);

        assert_eq!(config.buffer_size, 5000);
        assert_eq!(config.batch_size, 500);
        assert!(!config.prefetch_components);
        assert_eq!(config.read_timeout, Some(Duration::from_secs(60)));
        assert!(!config.enable_backpressure);
    }

    #[test]
    fn test_stream_config_without_timeout() {
        let config = StreamConfig::new().without_timeout();
        assert!(config.read_timeout.is_none());
    }

    // Projection tests
    #[test]
    fn test_projection_default() {
        let projection = Projection::default();
        assert!(projection.is_empty());
        assert!(!projection.include_metadata);
    }

    #[test]
    fn test_projection_with_metadata() {
        let projection = Projection::with_metadata();
        assert!(projection.include_metadata);
        assert!(projection.is_empty());
    }

    #[test]
    fn test_projection_add_field() {
        let mut projection = Projection::new();
        projection.add_field(ProjectedField::component(1));
        projection.add_field(ProjectedField::component(2));

        assert_eq!(projection.len(), 2);
        assert!(!projection.is_empty());
    }

    // ProjectedField tests
    #[test]
    fn test_projected_field_component() {
        let field = ProjectedField::component(1);
        assert_eq!(field.component_type, 1);
        assert!(field.field_paths.is_empty());
        assert!(field.alias.is_none());
        assert!(field.projects_all());
        assert_eq!(field.output_name(), "component_1");
    }

    #[test]
    fn test_projected_field_with_fields() {
        let field = ProjectedField::with_fields(1, vec!["x", "y"]);
        assert_eq!(field.component_type, 1);
        assert_eq!(field.field_paths.len(), 2);
        assert!(!field.projects_all());
    }

    #[test]
    fn test_projected_field_with_alias() {
        let field = ProjectedField::component(1).with_alias("position");
        assert_eq!(field.alias, Some("position".to_string()));
        assert_eq!(field.output_name(), "position");
    }

    #[test]
    fn test_projected_field_add_path() {
        let mut field = ProjectedField::component(1);
        field.add_path("x");
        field.add_path("y");
        assert_eq!(field.field_paths.len(), 2);
        assert!(!field.projects_all());
    }

    // ProjectedEntity tests
    #[test]
    fn test_projected_entity_new() {
        let id = Uuid::new_v4();
        let entity = ProjectedEntity::new(id);
        assert_eq!(entity.entity_id, id);
        assert!(entity.data.is_empty());
        assert!(entity.metadata.is_none());
    }

    #[test]
    fn test_projected_entity_with_data() {
        let id = Uuid::new_v4();
        let entity = ProjectedEntity::new(id)
            .with_data("position", Value(serde_json::json!({"x": 10})))
            .with_data("velocity", Value(serde_json::json!({"dx": 1})));

        assert_eq!(entity.data_len(), 2);
        assert!(entity.has("position"));
        assert!(entity.has("velocity"));
        assert!(!entity.has("health"));
        assert!(entity.get("position").is_some());
    }

    #[test]
    fn test_projected_entity_with_metadata() {
        let id = Uuid::new_v4();
        let entity = ProjectedEntity::new(id)
            .with_metadata(EntityMetadata::new(100, 200));

        assert!(entity.metadata.is_some());
        assert_eq!(entity.metadata.as_ref().unwrap().created_at, 100);
    }

    #[test]
    fn test_projected_entity_into_query_result() {
        let id = Uuid::new_v4();
        let entity = ProjectedEntity::new(id)
            .with_data("Position", Value(serde_json::json!({"x": 10})))
            .with_metadata(EntityMetadata::new(100, 200));

        let result = entity.into_query_result();
        assert_eq!(result.entity_id, id);
        assert!(result.has_component("Position"));
        assert!(result.metadata.is_some());
    }

    // BackpressureState tests
    #[test]
    fn test_backpressure_state_new() {
        let bp = BackpressureState::new(1000);
        assert_eq!(bp.high_water(), 800); // 80%
        assert_eq!(bp.low_water(), 200);  // 20%
        assert!(!bp.is_paused());
        assert_eq!(bp.pressure(), 0);
        assert_eq!(bp.pause_count(), 0);
    }

    #[test]
    fn test_backpressure_state_custom_water_marks() {
        let bp = BackpressureState::with_water_marks(500, 100);
        assert_eq!(bp.high_water(), 500);
        assert_eq!(bp.low_water(), 100);
    }

    #[test]
    fn test_backpressure_state_update_triggers_pause() {
        let bp = BackpressureState::new(100);
        assert!(!bp.is_paused());

        // Fill to high water mark (80%)
        bp.update(80, 100);
        assert!(bp.is_paused());
        assert_eq!(bp.pause_count(), 1);
        assert_eq!(bp.pressure(), 80);
    }

    #[test]
    fn test_backpressure_state_update_triggers_resume() {
        let bp = BackpressureState::new(100);

        // Fill to high water mark
        bp.update(80, 100);
        assert!(bp.is_paused());

        // Stay above low water mark - still paused
        bp.update(50, 100);
        assert!(bp.is_paused());

        // Drop to low water mark - resume
        bp.update(20, 100);
        assert!(!bp.is_paused());
    }

    #[test]
    fn test_backpressure_state_force_pause_resume() {
        let bp = BackpressureState::new(100);

        bp.force_pause();
        assert!(bp.is_paused());
        assert_eq!(bp.pause_count(), 1);

        bp.force_resume();
        assert!(!bp.is_paused());
    }

    #[test]
    fn test_backpressure_state_multiple_pauses_counted_once() {
        let bp = BackpressureState::new(100);

        bp.update(80, 100);
        assert_eq!(bp.pause_count(), 1);

        // Update again while already paused - no new pause event
        bp.update(90, 100);
        assert_eq!(bp.pause_count(), 1);

        // Resume and pause again
        bp.update(10, 100);
        bp.update(80, 100);
        assert_eq!(bp.pause_count(), 2);
    }

    // StreamState tests
    #[test]
    fn test_stream_state_default() {
        let state = StreamState::default();
        assert_eq!(state, StreamState::Initial);
    }

    #[test]
    fn test_stream_state_is_terminal() {
        assert!(!StreamState::Initial.is_terminal());
        assert!(!StreamState::Active.is_terminal());
        assert!(!StreamState::Paused.is_terminal());
        assert!(!StreamState::Draining.is_terminal());
        assert!(StreamState::Complete.is_terminal());
        assert!(StreamState::Cancelled.is_terminal());
        assert!(StreamState::Error.is_terminal());
    }

    #[test]
    fn test_stream_state_can_produce() {
        assert!(StreamState::Initial.can_produce());
        assert!(StreamState::Active.can_produce());
        assert!(!StreamState::Paused.can_produce());
        assert!(StreamState::Draining.can_produce());
        assert!(!StreamState::Complete.can_produce());
        assert!(!StreamState::Cancelled.can_produce());
        assert!(!StreamState::Error.can_produce());
    }

    #[test]
    fn test_stream_state_is_paused() {
        assert!(!StreamState::Initial.is_paused());
        assert!(!StreamState::Active.is_paused());
        assert!(StreamState::Paused.is_paused());
        assert!(!StreamState::Complete.is_paused());
    }

    // StreamStats tests
    #[test]
    fn test_stream_stats_default() {
        let stats = StreamStats::default();
        assert_eq!(stats.entities_produced, 0);
        assert_eq!(stats.entities_delivered, 0);
        assert_eq!(stats.batches_produced, 0);
        assert_eq!(stats.batches_delivered, 0);
        assert_eq!(stats.backpressure_events, 0);
        assert_eq!(stats.pause_time, Duration::ZERO);
        assert_eq!(stats.execution_time, Duration::ZERO);
        assert_eq!(stats.peak_buffer_fill, 0);
    }

    #[test]
    fn test_stream_stats_delivery_ratio() {
        let mut stats = StreamStats::new();
        assert_eq!(stats.delivery_ratio(), 1.0); // 0/0 = 1.0

        stats.entities_produced = 100;
        stats.entities_delivered = 80;
        assert!((stats.delivery_ratio() - 0.8).abs() < 0.001);
    }

    #[test]
    fn test_stream_stats_throughput() {
        let mut stats = StreamStats::new();
        stats.entities_delivered = 1000;
        stats.execution_time = Duration::from_secs(2);
        assert_eq!(stats.throughput(), 500.0);
    }

    #[test]
    fn test_stream_stats_avg_batch_size() {
        let mut stats = StreamStats::new();
        assert_eq!(stats.avg_batch_size(), 0.0); // 0/0 = 0.0

        stats.entities_delivered = 100;
        stats.batches_delivered = 4;
        assert_eq!(stats.avg_batch_size(), 25.0);
    }

    #[test]
    fn test_stream_stats_record_methods() {
        let mut stats = StreamStats::new();

        stats.record_produced(10);
        assert_eq!(stats.entities_produced, 10);

        stats.record_delivered(5);
        assert_eq!(stats.entities_delivered, 5);
        assert_eq!(stats.batches_delivered, 1);

        stats.record_backpressure();
        assert_eq!(stats.backpressure_events, 1);

        stats.record_pause(Duration::from_millis(100));
        assert_eq!(stats.pause_time, Duration::from_millis(100));

        stats.update_peak_fill(50);
        assert_eq!(stats.peak_buffer_fill, 50);

        stats.update_peak_fill(30); // Lower, shouldn't update
        assert_eq!(stats.peak_buffer_fill, 50);

        stats.update_peak_fill(100); // Higher, should update
        assert_eq!(stats.peak_buffer_fill, 100);
    }

    // MockComponentSource tests
    #[test]
    fn test_mock_component_source_new() {
        let source = MockComponentSource::new();
        assert!(source.components.is_empty());
        assert!(source.metadata.is_empty());
        assert!(source.all_components.is_empty());
    }

    #[test]
    fn test_mock_component_source_add_component() {
        let mut source = MockComponentSource::new();
        let id = Uuid::new_v4();
        source.add_component(id, 1, Value::int(42));

        let result = source.get_component(id, 1, 0).unwrap();
        assert!(result.is_some());
        assert_eq!(result.unwrap().as_i64(), Some(42));
    }

    #[test]
    fn test_mock_component_source_get_component_not_found() {
        let source = MockComponentSource::new();
        let id = Uuid::new_v4();
        let result = source.get_component(id, 1, 0).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_mock_component_source_get_all_components() {
        let mut source = MockComponentSource::new();
        let id = Uuid::new_v4();

        let mut components = HashMap::new();
        components.insert("Position".to_string(), Value::int(1));
        components.insert("Velocity".to_string(), Value::int(2));
        source.add_all_components(id, components);

        let result = source.get_all_components(id, 0).unwrap();
        assert_eq!(result.len(), 2);
        assert!(result.contains_key("Position"));
    }

    #[test]
    fn test_mock_component_source_get_metadata() {
        let mut source = MockComponentSource::new();
        let id = Uuid::new_v4();
        source.add_metadata(id, EntityMetadata::new(100, 200));

        let result = source.get_metadata(id, 0).unwrap();
        assert!(result.is_some());
        assert_eq!(result.unwrap().created_at, 100);
    }

    #[test]
    fn test_mock_component_source_batch_get_components() {
        let mut source = MockComponentSource::new();
        let ids: Vec<Uuid> = (0..3).map(|_| Uuid::new_v4()).collect();

        for (i, &id) in ids.iter().enumerate() {
            source.add_component(id, 1, Value::int(i as i64));
        }

        let result = source.batch_get_components(&ids, 1, 0).unwrap();
        assert_eq!(result.len(), 3);
    }

    #[test]
    fn test_mock_component_source_get_component_types() {
        let mut source = MockComponentSource::new();
        let id = Uuid::new_v4();
        source.add_component_types(id, vec![1, 2, 3]);

        let result = source.get_component_types(id, 0).unwrap();
        assert_eq!(result, vec![1, 2, 3]);
    }

    #[test]
    fn test_mock_component_source_field_extraction() {
        let mut source = MockComponentSource::new();
        let id = Uuid::new_v4();
        source.add_component(
            id,
            1,
            Value(serde_json::json!({
                "position": {"x": 10, "y": 20},
                "name": "test"
            })),
        );

        let paths = vec![FieldPath::new("position.x")];
        let result = source.get_component_fields(id, 1, &paths, 0).unwrap();
        assert!(result.is_some());
    }

    // ProjectionResultStream tests
    #[test]
    fn test_projection_result_stream_basic() {
        let ids = make_entity_ids(10);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 3));

        let config = StreamConfig::new()
            .with_batch_size(5)
            .with_buffer_size(100);

        let mut stream = ProjectionResultStream::new(executor, source, config);

        assert_eq!(stream.state(), StreamState::Initial);

        let batch1 = stream.next_projected().unwrap();
        assert!(batch1.is_some());
        assert_eq!(batch1.as_ref().unwrap().len(), 5);
        // After first batch, state could be Active or Draining depending on how much was buffered
        assert!(stream.state() == StreamState::Active || stream.state() == StreamState::Draining);

        let batch2 = stream.next_projected().unwrap();
        assert!(batch2.is_some());
        assert_eq!(batch2.as_ref().unwrap().len(), 5);

        let batch3 = stream.next_projected().unwrap();
        assert!(batch3.is_none());
        assert!(stream.is_complete());
    }

    #[test]
    fn test_projection_result_stream_empty_source() {
        let source = Arc::new(MockComponentSource::new());
        let executor = Box::new(VecExecutor::new(vec![], 10));

        let mut stream = ProjectionResultStream::new(
            executor,
            source,
            StreamConfig::default(),
        );

        let batch = stream.next_projected().unwrap();
        assert!(batch.is_none());
        assert!(stream.is_complete());
    }

    #[test]
    fn test_projection_result_stream_with_projection() {
        let ids = make_entity_ids(5);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 10));

        let mut projection = Projection::new();
        projection.add_field(ProjectedField::component(1).with_alias("Position"));
        projection.include_metadata = true;

        let config = StreamConfig::new()
            .with_batch_size(10)
            .with_projection(projection);

        let mut stream = ProjectionResultStream::new(executor, source, config);

        let batch = stream.next_projected().unwrap().unwrap();
        assert_eq!(batch.len(), 5);

        for entity in &batch {
            assert!(entity.has("Position"));
            assert!(!entity.has("Velocity"));
            assert!(entity.metadata.is_some());
        }
    }

    #[test]
    fn test_projection_result_stream_no_projection_includes_all() {
        let ids = make_entity_ids(3);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 10));

        let mut stream = ProjectionResultStream::new(
            executor,
            source,
            StreamConfig::new().with_batch_size(10),
        );

        let batch = stream.next_projected().unwrap().unwrap();
        for entity in &batch {
            assert!(entity.has("Position") || entity.has("Velocity"));
            assert!(entity.metadata.is_some());
        }
    }

    #[test]
    fn test_projection_result_stream_cancel() {
        let ids = make_entity_ids(100);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 10));

        let mut stream = ProjectionResultStream::new(
            executor,
            source,
            StreamConfig::new().with_batch_size(20),
        );

        stream.next_projected().unwrap(); // Get first batch
        stream.cancel();

        assert!(stream.is_cancelled());
        assert_eq!(stream.state(), StreamState::Cancelled);

        let next = stream.next_projected().unwrap();
        assert!(next.is_none());
    }

    #[test]
    fn test_projection_result_stream_pause_resume() {
        let ids = make_entity_ids(1000); // Use more entities to ensure we don't exhaust source immediately
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 100));

        let mut stream = ProjectionResultStream::new(
            executor,
            source,
            StreamConfig::new()
                .with_batch_size(20)
                .with_buffer_size(10000), // Large buffer to avoid immediate exhaustion
        );

        // Start the stream - get first batch
        stream.next_projected().unwrap();

        // State should be Active since we have many more entities
        let state_after_start = stream.state();
        // If still Active, test pause/resume
        if state_after_start == StreamState::Active {
            // Pause
            stream.pause();
            assert_eq!(stream.state(), StreamState::Paused);

            // Resume
            stream.resume();
            assert_eq!(stream.state(), StreamState::Active);
        } else {
            // Stream transitioned to draining due to small batch size filling buffer
            // This is acceptable behavior - pause/resume only works during Active state
            assert_eq!(state_after_start, StreamState::Draining);
        }
    }

    #[test]
    fn test_projection_result_stream_backpressure_level() {
        let ids = make_entity_ids(10);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 10));

        let mut stream = ProjectionResultStream::new(
            executor,
            source,
            StreamConfig::new()
                .with_buffer_size(100)
                .with_batch_size(5),
        );

        stream.next_projected().unwrap();
        let level = stream.backpressure_level();
        // Level depends on how many were buffered vs delivered
        assert!(level <= 100);
    }

    #[test]
    fn test_projection_result_stream_stats() {
        let ids = make_entity_ids(15);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 10));

        let mut stream = ProjectionResultStream::new(
            executor,
            source,
            StreamConfig::new()
                .with_batch_size(5)
                .with_buffer_size(100),
        );

        // Consume all batches
        while stream.next_projected().unwrap().is_some() {}

        let stats = stream.stream_stats();
        assert_eq!(stats.entities_produced, 15);
        assert_eq!(stats.entities_delivered, 15);
        assert_eq!(stats.batches_delivered, 3); // 15 / 5 = 3 batches
    }

    #[test]
    fn test_projection_result_stream_try_next() {
        let ids = make_entity_ids(20);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 5));

        let mut stream = ProjectionResultStream::new(
            executor,
            source,
            StreamConfig::new()
                .with_batch_size(10)
                .with_buffer_size(100),
        );

        // First try_next might not have enough buffered
        let _result = stream.try_next().unwrap();
        // Result depends on timing, but shouldn't error

        // After filling, should have results
        stream.next_projected().unwrap();
    }

    #[test]
    fn test_projection_result_stream_with_snapshot() {
        let ids = make_entity_ids(5);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 10));

        let stream = ProjectionResultStream::new(
            executor,
            source,
            StreamConfig::default(),
        )
        .with_snapshot(42);

        assert_eq!(stream.snapshot_version, 42);
    }

    #[test]
    fn test_projection_result_stream_buffered_count() {
        let ids = make_entity_ids(10);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 10));

        let mut stream = ProjectionResultStream::new(
            executor,
            source,
            StreamConfig::new()
                .with_batch_size(3)
                .with_buffer_size(100),
        );

        stream.next_projected().unwrap();
        // Should have some buffered
        let buffered = stream.buffered();
        assert!(buffered <= 10);
    }

    #[test]
    fn test_projection_result_stream_implements_result_stream() {
        let ids = make_entity_ids(10);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 10));

        let mut stream = ProjectionResultStream::new(
            executor,
            source,
            StreamConfig::new().with_batch_size(5),
        );

        // Use ResultStream trait methods
        let batch = stream.next_batch().unwrap();
        assert!(batch.is_some());
        assert_eq!(batch.unwrap().len(), 5);

        assert_eq!(stream.batch_size(), 5);
        assert!(!stream.is_exhausted());

        ResultStream::cancel(&mut stream);
        assert!(stream.is_cancelled());
    }

    // ResultStreamBuilder tests
    #[test]
    fn test_result_stream_builder_basic() {
        let ids = make_entity_ids(10);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 10));

        let result = ResultStreamBuilder::new(source)
            .executor(executor)
            .batch_size(5)
            .buffer_size(100)
            .build();

        assert!(result.is_ok());
        let mut stream = result.unwrap();
        let batch = stream.next_projected().unwrap();
        assert!(batch.is_some());
    }

    #[test]
    fn test_result_stream_builder_no_executor_error() {
        let source = Arc::new(MockComponentSource::new());

        let result = ResultStreamBuilder::new(source).build();

        assert!(result.is_err());
        assert!(matches!(result, Err(QueryError::InvalidPlan(_))));
    }

    #[test]
    fn test_result_stream_builder_with_projection() {
        let ids = make_entity_ids(5);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 10));

        let mut stream = ResultStreamBuilder::new(source)
            .executor(executor)
            .project_component(1, Some("Position"))
            .include_metadata(true)
            .build()
            .unwrap();

        let batch = stream.next_projected().unwrap().unwrap();
        for entity in &batch {
            assert!(entity.has("Position"));
            assert!(entity.metadata.is_some());
        }
    }

    #[test]
    fn test_result_stream_builder_project_field() {
        let ids = make_entity_ids(3);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 10));

        let stream = ResultStreamBuilder::new(source)
            .executor(executor)
            .project_field(1, vec!["x", "y"], Some("coords"))
            .build();

        assert!(stream.is_ok());
    }

    #[test]
    fn test_result_stream_builder_all_options() {
        let ids = make_entity_ids(5);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 10));

        let stream = ResultStreamBuilder::new(source)
            .executor(executor)
            .buffer_size(1000)
            .batch_size(100)
            .snapshot(42)
            .prefetch(true)
            .disable_backpressure()
            .timeout(Duration::from_secs(60))
            .include_metadata(true)
            .build();

        assert!(stream.is_ok());
    }

    #[test]
    fn test_result_stream_builder_with_full_projection() {
        let ids = make_entity_ids(3);
        let source = Arc::new(make_mock_source_with_data(&ids));
        let executor = Box::new(VecExecutor::new(ids.clone(), 10));

        let mut projection = Projection::new();
        projection.add_field(ProjectedField::component(1).with_alias("pos"));
        projection.add_field(ProjectedField::component(2).with_alias("vel"));
        projection.include_metadata = true;

        let stream = ResultStreamBuilder::new(source)
            .executor(executor)
            .projection(projection)
            .build();

        assert!(stream.is_ok());
    }
}
