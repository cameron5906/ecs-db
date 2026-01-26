# TICKET-10-011: Streaming Result Assembly

## Overview

Implement the streaming result assembly system that projects entity data, handles component loading, and manages backpressure for efficient result delivery. This enables clients to consume query results incrementally without loading all data into memory.

## Goals

- Stream query results with configurable batch sizes
- Project only requested component fields
- Implement backpressure for flow control
- Support pause/resume functionality
- Minimize memory allocation during streaming

## Technical Design

### Result Stream Interface

```rust
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Configuration for streaming results
#[derive(Debug, Clone)]
pub struct StreamConfig {
    /// Maximum entities to buffer
    pub buffer_size: usize,

    /// Target batch size for delivery
    pub batch_size: usize,

    /// Whether to prefetch components
    pub prefetch_components: bool,

    /// Fields to project (None = all)
    pub projection: Option<Projection>,

    /// Timeout for waiting on more results
    pub read_timeout: Option<Duration>,

    /// Enable backpressure signals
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

/// Projection specification
#[derive(Debug, Clone)]
pub struct Projection {
    /// Components and fields to include
    pub fields: Vec<ProjectedField>,

    /// Whether to include entity metadata
    pub include_metadata: bool,
}

#[derive(Debug, Clone)]
pub struct ProjectedField {
    /// Component type
    pub component_type: ComponentTypeId,

    /// Field paths to include (empty = all fields)
    pub field_paths: Vec<FieldPath>,

    /// Output alias
    pub alias: Option<String>,
}

/// Assembled result entity
#[derive(Debug, Clone)]
pub struct ProjectedEntity {
    /// Entity ID
    pub entity_id: EntityId,

    /// Projected component data
    pub data: HashMap<String, Value>,

    /// Optional metadata
    pub metadata: Option<EntityMetadata>,
}
```

### Result Stream Implementation

```rust
/// Streaming result iterator with backpressure
pub struct ResultStream {
    /// Source executor
    executor: Box<dyn PlanExecutor>,

    /// Component storage
    component_storage: Arc<ComponentStorage>,

    /// Stream configuration
    config: StreamConfig,

    /// Snapshot version
    snapshot_version: u64,

    /// Result buffer
    buffer: VecDeque<ProjectedEntity>,

    /// Backpressure state
    backpressure: BackpressureState,

    /// Stream state
    state: StreamState,

    /// Statistics
    stats: StreamStats,
}

#[derive(Debug)]
struct BackpressureState {
    /// High water mark for buffer
    high_water: usize,

    /// Low water mark for buffer
    low_water: usize,

    /// Current pressure level (0-100)
    pressure: AtomicUsize,

    /// Whether producer should pause
    paused: AtomicBool,
}

impl BackpressureState {
    fn new(buffer_size: usize) -> Self {
        Self {
            high_water: buffer_size * 80 / 100, // 80% fill
            low_water: buffer_size * 20 / 100,  // 20% fill
            pressure: AtomicUsize::new(0),
            paused: AtomicBool::new(false),
        }
    }

    fn update(&self, buffer_len: usize, buffer_capacity: usize) {
        let pressure = (buffer_len * 100) / buffer_capacity.max(1);
        self.pressure.store(pressure, Ordering::Relaxed);

        if buffer_len >= self.high_water {
            self.paused.store(true, Ordering::Release);
        } else if buffer_len <= self.low_water {
            self.paused.store(false, Ordering::Release);
        }
    }

    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    fn pressure(&self) -> usize {
        self.pressure.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamState {
    /// Stream not started
    Initial,

    /// Actively streaming
    Active,

    /// Paused by backpressure
    Paused,

    /// Source exhausted, draining buffer
    Draining,

    /// Stream complete
    Complete,

    /// Stream cancelled
    Cancelled,
}

#[derive(Debug, Default)]
struct StreamStats {
    entities_produced: usize,
    entities_delivered: usize,
    batches_produced: usize,
    batches_delivered: usize,
    backpressure_events: usize,
    total_pause_time: Duration,
    execution_time: Duration,
}

impl ResultStream {
    pub fn new(
        executor: Box<dyn PlanExecutor>,
        component_storage: Arc<ComponentStorage>,
        config: StreamConfig,
    ) -> Self {
        let backpressure = BackpressureState::new(config.buffer_size);

        Self {
            executor,
            component_storage,
            config,
            snapshot_version: 0,
            buffer: VecDeque::with_capacity(config.buffer_size),
            backpressure,
            state: StreamState::Initial,
            stats: StreamStats::default(),
        }
    }

    pub fn with_snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }

    /// Get next batch of results (blocking)
    pub fn next(&mut self) -> Result<Option<Vec<ProjectedEntity>>, QueryError> {
        let start = Instant::now();

        match self.state {
            StreamState::Initial => {
                self.state = StreamState::Active;
            }
            StreamState::Complete | StreamState::Cancelled => {
                return Ok(None);
            }
            _ => {}
        }

        // Fill buffer if below low water mark
        self.fill_buffer()?;

        // Check if we have results
        if self.buffer.is_empty() {
            self.state = StreamState::Complete;
            self.stats.execution_time += start.elapsed();
            return Ok(None);
        }

        // Drain batch from buffer
        let batch_size = self.config.batch_size.min(self.buffer.len());
        let batch: Vec<ProjectedEntity> = self.buffer.drain(..batch_size).collect();

        self.stats.entities_delivered += batch.len();
        self.stats.batches_delivered += 1;

        // Update backpressure
        self.backpressure.update(self.buffer.len(), self.config.buffer_size);

        self.stats.execution_time += start.elapsed();
        Ok(Some(batch))
    }

    /// Try to get next batch (non-blocking)
    pub fn try_next(&mut self) -> Result<Option<Vec<ProjectedEntity>>, QueryError> {
        // Only return if buffer has at least batch_size items
        if self.buffer.len() >= self.config.batch_size {
            self.next()
        } else {
            Ok(None)
        }
    }

    /// Fill buffer up to high water mark
    fn fill_buffer(&mut self) -> Result<(), QueryError> {
        while self.buffer.len() < self.backpressure.high_water {
            match self.state {
                StreamState::Draining | StreamState::Complete | StreamState::Cancelled => {
                    break;
                }
                _ => {}
            }

            match self.executor.next_batch()? {
                Some(batch) => {
                    self.stats.batches_produced += 1;

                    for entity_id in batch.entity_ids {
                        let projected = self.project_entity(entity_id)?;
                        self.buffer.push_back(projected);
                        self.stats.entities_produced += 1;
                    }
                }
                None => {
                    self.state = StreamState::Draining;
                    break;
                }
            }
        }

        Ok(())
    }

    /// Project entity data according to configuration
    fn project_entity(&self, entity_id: EntityId) -> Result<ProjectedEntity, QueryError> {
        let mut data = HashMap::new();

        match &self.config.projection {
            Some(projection) => {
                for field in &projection.fields {
                    let component = self.component_storage.get_component(
                        entity_id,
                        field.component_type,
                        self.snapshot_version,
                    )?;

                    if let Some(comp) = component {
                        let alias = field.alias.clone()
                            .unwrap_or_else(|| format!("{:?}", field.component_type));

                        if field.field_paths.is_empty() {
                            // Include all fields
                            data.insert(alias, comp.to_value()?);
                        } else {
                            // Include specific fields
                            let mut field_data = HashMap::new();
                            for path in &field.field_paths {
                                let value = comp.get_field_value(&path.segments)?;
                                field_data.insert(path.to_string(), value);
                            }
                            data.insert(alias, Value::Map(field_data));
                        }
                    }
                }
            }
            None => {
                // Load all components
                let component_types = self.component_storage.get_entity_components(
                    entity_id,
                    self.snapshot_version,
                )?;

                for type_id in component_types {
                    if let Some(comp) = self.component_storage.get_component(
                        entity_id,
                        type_id,
                        self.snapshot_version,
                    )? {
                        data.insert(format!("{:?}", type_id), comp.to_value()?);
                    }
                }
            }
        }

        let metadata = if self.config.projection.as_ref().map_or(true, |p| p.include_metadata) {
            Some(self.component_storage.get_entity_metadata(
                entity_id,
                self.snapshot_version,
            )?)
        } else {
            None
        };

        Ok(ProjectedEntity {
            entity_id,
            data,
            metadata,
        })
    }

    /// Cancel the stream
    pub fn cancel(&mut self) {
        self.state = StreamState::Cancelled;
    }

    /// Pause the stream
    pub fn pause(&mut self) {
        if self.state == StreamState::Active {
            self.state = StreamState::Paused;
        }
    }

    /// Resume the stream
    pub fn resume(&mut self) {
        if self.state == StreamState::Paused {
            self.state = StreamState::Active;
        }
    }

    /// Check if stream is complete
    pub fn is_complete(&self) -> bool {
        self.state == StreamState::Complete
    }

    /// Get backpressure level (0-100)
    pub fn backpressure_level(&self) -> usize {
        self.backpressure.pressure()
    }

    /// Get stream statistics
    pub fn stats(&self) -> &StreamStats {
        &self.stats
    }
}
```

### Async Result Stream

```rust
use tokio::sync::mpsc;

/// Async streaming result iterator
pub struct AsyncResultStream {
    /// Receiver for results
    receiver: mpsc::Receiver<Result<Vec<ProjectedEntity>, QueryError>>,

    /// Control channel
    control_tx: mpsc::Sender<StreamControl>,

    /// Stream state
    complete: AtomicBool,

    /// Statistics
    stats: StreamStats,
}

enum StreamControl {
    Pause,
    Resume,
    Cancel,
}

impl AsyncResultStream {
    pub fn spawn(
        executor: Box<dyn PlanExecutor + Send>,
        component_storage: Arc<ComponentStorage>,
        config: StreamConfig,
    ) -> Self {
        let (result_tx, result_rx) = mpsc::channel(config.buffer_size / config.batch_size);
        let (control_tx, mut control_rx) = mpsc::channel(16);

        let complete = AtomicBool::new(false);
        let complete_clone = complete.clone();

        tokio::spawn(async move {
            let mut stream = ResultStream::new(executor, component_storage, config);
            let mut paused = false;

            loop {
                // Check for control messages
                match control_rx.try_recv() {
                    Ok(StreamControl::Pause) => paused = true,
                    Ok(StreamControl::Resume) => paused = false,
                    Ok(StreamControl::Cancel) => break,
                    Err(_) => {}
                }

                if paused {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                }

                match stream.next() {
                    Ok(Some(batch)) => {
                        if result_tx.send(Ok(batch)).await.is_err() {
                            break;
                        }
                    }
                    Ok(None) => {
                        complete_clone.store(true, Ordering::Release);
                        break;
                    }
                    Err(e) => {
                        let _ = result_tx.send(Err(e)).await;
                        break;
                    }
                }
            }
        });

        Self {
            receiver: result_rx,
            control_tx,
            complete,
            stats: StreamStats::default(),
        }
    }

    /// Get next batch asynchronously
    pub async fn next(&mut self) -> Option<Result<Vec<ProjectedEntity>, QueryError>> {
        self.receiver.recv().await
    }

    /// Pause the stream
    pub async fn pause(&self) {
        let _ = self.control_tx.send(StreamControl::Pause).await;
    }

    /// Resume the stream
    pub async fn resume(&self) {
        let _ = self.control_tx.send(StreamControl::Resume).await;
    }

    /// Cancel the stream
    pub async fn cancel(&self) {
        let _ = self.control_tx.send(StreamControl::Cancel).await;
    }

    /// Check if complete
    pub fn is_complete(&self) -> bool {
        self.complete.load(Ordering::Acquire)
    }
}
```

### Component Prefetcher

```rust
/// Prefetches components for upcoming entities
pub struct ComponentPrefetcher {
    /// Component storage
    storage: Arc<ComponentStorage>,

    /// Prefetch cache
    cache: LruCache<(EntityId, ComponentTypeId), Arc<dyn Component>>,

    /// Prefetch lookahead
    lookahead: usize,

    /// Components to prefetch
    component_types: Vec<ComponentTypeId>,

    /// Snapshot version
    snapshot_version: u64,
}

impl ComponentPrefetcher {
    pub fn new(
        storage: Arc<ComponentStorage>,
        component_types: Vec<ComponentTypeId>,
        cache_size: usize,
        lookahead: usize,
    ) -> Self {
        Self {
            storage,
            cache: LruCache::new(cache_size),
            lookahead,
            component_types,
            snapshot_version: 0,
        }
    }

    /// Prefetch components for upcoming entities
    pub fn prefetch(&mut self, entity_ids: &[EntityId]) -> Result<(), QueryError> {
        let ids_to_fetch: Vec<EntityId> = entity_ids
            .iter()
            .take(self.lookahead)
            .filter(|&&id| {
                !self.component_types.iter().all(|&t| {
                    self.cache.contains(&(id, t))
                })
            })
            .copied()
            .collect();

        for entity_id in ids_to_fetch {
            for &type_id in &self.component_types {
                if !self.cache.contains(&(entity_id, type_id)) {
                    if let Some(comp) = self.storage.get_component(
                        entity_id,
                        type_id,
                        self.snapshot_version,
                    )? {
                        self.cache.put((entity_id, type_id), comp);
                    }
                }
            }
        }

        Ok(())
    }

    /// Get prefetched component
    pub fn get(&mut self, entity_id: EntityId, type_id: ComponentTypeId) -> Option<Arc<dyn Component>> {
        self.cache.get(&(entity_id, type_id)).cloned()
    }

    /// Get or load component
    pub fn get_or_load(
        &mut self,
        entity_id: EntityId,
        type_id: ComponentTypeId,
    ) -> Result<Option<Arc<dyn Component>>, QueryError> {
        if let Some(comp) = self.cache.get(&(entity_id, type_id)) {
            return Ok(Some(comp.clone()));
        }

        let comp = self.storage.get_component(
            entity_id,
            type_id,
            self.snapshot_version,
        )?;

        if let Some(ref c) = comp {
            self.cache.put((entity_id, type_id), c.clone());
        }

        Ok(comp)
    }
}
```

### Builder

```rust
pub struct ResultStreamBuilder {
    executor: Option<Box<dyn PlanExecutor>>,
    component_storage: Arc<ComponentStorage>,
    config: StreamConfig,
    snapshot_version: u64,
}

impl ResultStreamBuilder {
    pub fn new(component_storage: Arc<ComponentStorage>) -> Self {
        Self {
            executor: None,
            component_storage,
            config: StreamConfig::default(),
            snapshot_version: 0,
        }
    }

    pub fn executor(mut self, executor: Box<dyn PlanExecutor>) -> Self {
        self.executor = Some(executor);
        self
    }

    pub fn buffer_size(mut self, size: usize) -> Self {
        self.config.buffer_size = size;
        self
    }

    pub fn batch_size(mut self, size: usize) -> Self {
        self.config.batch_size = size;
        self
    }

    pub fn projection(mut self, projection: Projection) -> Self {
        self.config.projection = Some(projection);
        self
    }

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

        let projection = self.config.projection.get_or_insert(Projection {
            fields: Vec::new(),
            include_metadata: true,
        });

        projection.fields.push(field);
        self
    }

    pub fn include_metadata(mut self, include: bool) -> Self {
        if let Some(ref mut p) = self.config.projection {
            p.include_metadata = include;
        }
        self
    }

    pub fn snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }

    pub fn disable_backpressure(mut self) -> Self {
        self.config.enable_backpressure = false;
        self
    }

    pub fn build(self) -> Result<ResultStream, QueryError> {
        let executor = self.executor.ok_or_else(|| {
            QueryError::InvalidPlan("Executor required".into())
        })?;

        Ok(ResultStream::new(executor, self.component_storage, self.config)
            .with_snapshot(self.snapshot_version))
    }

    pub fn build_async(self) -> Result<AsyncResultStream, QueryError>
    where
        dyn PlanExecutor: Send,
    {
        let executor = self.executor.ok_or_else(|| {
            QueryError::InvalidPlan("Executor required".into())
        })?;

        Ok(AsyncResultStream::spawn(
            executor,
            self.component_storage,
            self.config,
        ))
    }
}
```

## Implementation Tasks

1. **ResultStream Core** (3 hours)
   - Implement buffer management
   - Add backpressure logic
   - Handle stream states

2. **Entity Projection** (2 hours)
   - Implement field projection
   - Handle metadata inclusion
   - Support nested fields

3. **AsyncResultStream** (2 hours)
   - Implement async streaming
   - Add control channels
   - Handle cancellation

4. **Component Prefetcher** (2 hours)
   - Implement prefetch logic
   - Add LRU cache
   - Optimize batch loading

5. **Builder Pattern** (1 hour)
   - Implement fluent builder
   - Add convenience methods

6. **Testing** (2 hours)
   - Test streaming behavior
   - Test backpressure
   - Performance benchmarks

## Acceptance Criteria

- [ ] Results stream incrementally
- [ ] Backpressure prevents memory overflow
- [ ] Projection returns only requested fields
- [ ] Async streaming works correctly
- [ ] Prefetching improves performance
- [ ] All tests pass with >90% coverage

## Dependencies

- TICKET-10-002: Iterator-Based Execution Model

## Estimated Effort

**Total: 12 hours**

## Labels

`sprint-10` `query-executor` `streaming` `projection` `backpressure`
