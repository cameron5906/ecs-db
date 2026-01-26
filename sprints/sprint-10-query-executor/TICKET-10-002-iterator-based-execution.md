# TICKET-10-002: Iterator-Based Execution Model

## Overview

Implement the `PlanExecutor` trait that provides an iterator-based execution model for query plans. This enables lazy evaluation where results are produced on-demand, reducing memory usage and enabling efficient streaming of large result sets.

## Goals

- Define `PlanExecutor` trait for lazy evaluation of query nodes
- Implement batched iteration for efficient processing
- Support pull-based execution with backpressure
- Enable composable executor pipelines
- Minimize memory allocation during iteration

## Technical Design

### Core PlanExecutor Trait

```rust
use std::sync::Arc;

/// Result of a single execution step
pub type ExecutorResult<T> = Result<T, QueryError>;

/// A batch of entity IDs produced by an executor
#[derive(Debug, Clone)]
pub struct EntityBatch {
    /// Entity IDs in this batch
    pub entity_ids: Vec<EntityId>,

    /// Optional preloaded component data
    pub components: Option<BatchComponents>,

    /// Batch sequence number for ordering
    pub sequence: u64,
}

impl EntityBatch {
    pub fn new(entity_ids: Vec<EntityId>) -> Self {
        Self {
            entity_ids,
            components: None,
            sequence: 0,
        }
    }

    pub fn with_components(entity_ids: Vec<EntityId>, components: BatchComponents) -> Self {
        Self {
            entity_ids,
            components: Some(components),
            sequence: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entity_ids.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entity_ids.len()
    }
}

/// Column-oriented component storage for a batch
#[derive(Debug, Clone)]
pub struct BatchComponents {
    /// Map of component type to column data
    pub columns: HashMap<ComponentTypeId, ComponentColumn>,
}

#[derive(Debug, Clone)]
pub struct ComponentColumn {
    /// Raw component data (serialized or typed)
    pub data: Vec<Arc<dyn Component>>,

    /// Null bitmap for sparse components
    pub null_bitmap: Option<BitVec>,
}

/// Core trait for all query executors
pub trait PlanExecutor: Send + Sync {
    /// Get the next batch of entity IDs
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>>;

    /// Reset the executor to the beginning
    fn reset(&mut self) -> ExecutorResult<()>;

    /// Get execution statistics for this node
    fn stats(&self) -> NodeExecutionStats;

    /// Get estimated cardinality of results
    fn estimated_cardinality(&self) -> Option<usize>;

    /// Check if executor supports seeking
    fn supports_seek(&self) -> bool {
        false
    }

    /// Seek to a specific entity ID (if supported)
    fn seek(&mut self, _entity_id: EntityId) -> ExecutorResult<()> {
        Err(QueryError::Internal("Seek not supported".into()))
    }
}

/// Extension trait for composing executors
pub trait PlanExecutorExt: PlanExecutor {
    /// Collect all results into a vector
    fn collect_all(&mut self) -> ExecutorResult<Vec<EntityId>> {
        let mut results = Vec::new();
        while let Some(batch) = self.next_batch()? {
            results.extend(batch.entity_ids);
        }
        Ok(results)
    }

    /// Take only the first n results
    fn take(self, n: usize) -> TakeExecutor<Self>
    where
        Self: Sized,
    {
        TakeExecutor::new(self, n)
    }

    /// Skip the first n results
    fn skip(self, n: usize) -> SkipExecutor<Self>
    where
        Self: Sized,
    {
        SkipExecutor::new(self, n)
    }

    /// Filter results with a predicate
    fn filter<F>(self, predicate: F) -> FilterExecutor<Self, F>
    where
        Self: Sized,
        F: FnMut(&EntityId) -> bool,
    {
        FilterExecutor::new(self, predicate)
    }

    /// Map results to a different type
    fn map_batch<F, T>(self, mapper: F) -> MapBatchExecutor<Self, F>
    where
        Self: Sized,
        F: FnMut(EntityBatch) -> T,
    {
        MapBatchExecutor::new(self, mapper)
    }
}

impl<T: PlanExecutor> PlanExecutorExt for T {}
```

### Batch Iterator Wrapper

```rust
/// Wraps a PlanExecutor to provide batch iteration
pub struct BatchedExecutor<E: PlanExecutor> {
    executor: E,
    batch_size: usize,
    current_batch: Option<EntityBatch>,
    exhausted: bool,
    batches_produced: usize,
}

impl<E: PlanExecutor> BatchedExecutor<E> {
    pub fn new(executor: E, batch_size: usize) -> Self {
        Self {
            executor,
            batch_size,
            current_batch: None,
            exhausted: false,
            batches_produced: 0,
        }
    }

    pub fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        if self.exhausted {
            return Ok(None);
        }

        match self.executor.next_batch()? {
            Some(batch) => {
                self.batches_produced += 1;
                Ok(Some(batch))
            }
            None => {
                self.exhausted = true;
                Ok(None)
            }
        }
    }

    pub fn batches_produced(&self) -> usize {
        self.batches_produced
    }

    pub fn is_exhausted(&self) -> bool {
        self.exhausted
    }
}
```

### Executor Adapters

```rust
/// Limits the number of results
pub struct TakeExecutor<E: PlanExecutor> {
    inner: E,
    limit: usize,
    taken: usize,
}

impl<E: PlanExecutor> TakeExecutor<E> {
    pub fn new(inner: E, limit: usize) -> Self {
        Self {
            inner,
            limit,
            taken: 0,
        }
    }
}

impl<E: PlanExecutor> PlanExecutor for TakeExecutor<E> {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        if self.taken >= self.limit {
            return Ok(None);
        }

        match self.inner.next_batch()? {
            Some(mut batch) => {
                let remaining = self.limit - self.taken;
                if batch.len() > remaining {
                    batch.entity_ids.truncate(remaining);
                }
                self.taken += batch.len();
                Ok(Some(batch))
            }
            None => Ok(None),
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.taken = 0;
        self.inner.reset()
    }

    fn stats(&self) -> NodeExecutionStats {
        self.inner.stats()
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.inner
            .estimated_cardinality()
            .map(|c| c.min(self.limit))
    }
}

/// Skips the first n results
pub struct SkipExecutor<E: PlanExecutor> {
    inner: E,
    skip: usize,
    skipped: usize,
}

impl<E: PlanExecutor> SkipExecutor<E> {
    pub fn new(inner: E, skip: usize) -> Self {
        Self {
            inner,
            skip,
            skipped: 0,
        }
    }
}

impl<E: PlanExecutor> PlanExecutor for SkipExecutor<E> {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        // Skip batches until we've skipped enough
        while self.skipped < self.skip {
            match self.inner.next_batch()? {
                Some(batch) => {
                    let to_skip = (self.skip - self.skipped).min(batch.len());
                    self.skipped += to_skip;

                    if to_skip < batch.len() {
                        // Return remainder of batch
                        let remaining = batch.entity_ids[to_skip..].to_vec();
                        return Ok(Some(EntityBatch::new(remaining)));
                    }
                }
                None => return Ok(None),
            }
        }

        self.inner.next_batch()
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.skipped = 0;
        self.inner.reset()
    }

    fn stats(&self) -> NodeExecutionStats {
        self.inner.stats()
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.inner
            .estimated_cardinality()
            .map(|c| c.saturating_sub(self.skip))
    }
}

/// Filters results with a predicate
pub struct FilterExecutor<E: PlanExecutor, F: FnMut(&EntityId) -> bool> {
    inner: E,
    predicate: F,
    filtered_count: usize,
}

impl<E: PlanExecutor, F: FnMut(&EntityId) -> bool> FilterExecutor<E, F> {
    pub fn new(inner: E, predicate: F) -> Self {
        Self {
            inner,
            predicate,
            filtered_count: 0,
        }
    }
}

impl<E: PlanExecutor, F: FnMut(&EntityId) -> bool + Send + Sync> PlanExecutor for FilterExecutor<E, F> {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        loop {
            match self.inner.next_batch()? {
                Some(batch) => {
                    let filtered: Vec<_> = batch
                        .entity_ids
                        .into_iter()
                        .filter(|id| (self.predicate)(id))
                        .collect();

                    self.filtered_count += batch.len() - filtered.len();

                    if !filtered.is_empty() {
                        return Ok(Some(EntityBatch::new(filtered)));
                    }
                    // Continue to next batch if all were filtered
                }
                None => return Ok(None),
            }
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.filtered_count = 0;
        self.inner.reset()
    }

    fn stats(&self) -> NodeExecutionStats {
        let mut stats = self.inner.stats();
        stats.rows_output = stats.rows_processed - self.filtered_count;
        stats
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        None // Cannot estimate without knowing predicate selectivity
    }
}
```

### Lazy Evaluation Engine

```rust
/// Manages lazy evaluation of executor pipelines
pub struct LazyExecutionEngine {
    /// Maximum batch size for processing
    batch_size: usize,

    /// Memory budget for buffering
    memory_budget: usize,

    /// Statistics collector
    stats_collector: StatsCollector,
}

impl LazyExecutionEngine {
    pub fn new(batch_size: usize, memory_budget: usize) -> Self {
        Self {
            batch_size,
            memory_budget,
            stats_collector: StatsCollector::new(),
        }
    }

    /// Execute a plan lazily, returning an iterator
    pub fn execute_lazy<'a>(
        &'a self,
        executor: Box<dyn PlanExecutor + 'a>,
    ) -> LazyResultIterator<'a> {
        LazyResultIterator {
            executor,
            batch_size: self.batch_size,
            current_batch: None,
            batch_index: 0,
            total_produced: 0,
        }
    }

    /// Execute with memory-bounded buffering
    pub fn execute_buffered(
        &self,
        mut executor: Box<dyn PlanExecutor>,
        buffer_size: usize,
    ) -> BufferedResultIterator {
        BufferedResultIterator::new(executor, buffer_size, self.batch_size)
    }
}

/// Iterator over lazy query results
pub struct LazyResultIterator<'a> {
    executor: Box<dyn PlanExecutor + 'a>,
    batch_size: usize,
    current_batch: Option<EntityBatch>,
    batch_index: usize,
    total_produced: usize,
}

impl<'a> Iterator for LazyResultIterator<'a> {
    type Item = ExecutorResult<EntityId>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            // Try to get from current batch
            if let Some(ref batch) = self.current_batch {
                if self.batch_index < batch.len() {
                    let entity_id = batch.entity_ids[self.batch_index];
                    self.batch_index += 1;
                    self.total_produced += 1;
                    return Some(Ok(entity_id));
                }
            }

            // Need new batch
            match self.executor.next_batch() {
                Ok(Some(batch)) => {
                    self.current_batch = Some(batch);
                    self.batch_index = 0;
                }
                Ok(None) => return None,
                Err(e) => return Some(Err(e)),
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self.executor.estimated_cardinality() {
            Some(est) => {
                let remaining = est.saturating_sub(self.total_produced);
                (0, Some(remaining))
            }
            None => (0, None),
        }
    }
}

/// Buffered iterator with backpressure support
pub struct BufferedResultIterator {
    executor: Box<dyn PlanExecutor>,
    buffer: VecDeque<EntityBatch>,
    buffer_capacity: usize,
    batch_size: usize,
    exhausted: bool,
}

impl BufferedResultIterator {
    pub fn new(
        executor: Box<dyn PlanExecutor>,
        buffer_capacity: usize,
        batch_size: usize,
    ) -> Self {
        Self {
            executor,
            buffer: VecDeque::with_capacity(buffer_capacity),
            buffer_capacity,
            batch_size,
            exhausted: false,
        }
    }

    /// Fill buffer up to capacity
    fn fill_buffer(&mut self) -> ExecutorResult<()> {
        while self.buffer.len() < self.buffer_capacity && !self.exhausted {
            match self.executor.next_batch()? {
                Some(batch) => self.buffer.push_back(batch),
                None => {
                    self.exhausted = true;
                    break;
                }
            }
        }
        Ok(())
    }

    /// Get next batch from buffer
    pub fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        self.fill_buffer()?;
        Ok(self.buffer.pop_front())
    }

    /// Check if more batches are available
    pub fn has_more(&self) -> bool {
        !self.buffer.is_empty() || !self.exhausted
    }

    /// Get current buffer utilization
    pub fn buffer_utilization(&self) -> f32 {
        self.buffer.len() as f32 / self.buffer_capacity as f32
    }
}
```

### Parallel Execution Support

```rust
use std::sync::mpsc;
use std::thread;

/// Executes batches in parallel using a thread pool
pub struct ParallelBatchExecutor {
    executor: Box<dyn PlanExecutor>,
    thread_pool: ThreadPool,
    batch_size: usize,
    prefetch_count: usize,
}

impl ParallelBatchExecutor {
    pub fn new(
        executor: Box<dyn PlanExecutor>,
        thread_count: usize,
        batch_size: usize,
        prefetch_count: usize,
    ) -> Self {
        Self {
            executor,
            thread_pool: ThreadPool::new(thread_count),
            batch_size,
            prefetch_count,
        }
    }

    /// Execute with parallel processing of batches
    pub fn execute_parallel<F, T>(
        &mut self,
        processor: F,
    ) -> ExecutorResult<Vec<T>>
    where
        F: Fn(EntityBatch) -> T + Send + Sync + 'static,
        T: Send + 'static,
    {
        let processor = Arc::new(processor);
        let (tx, rx) = mpsc::channel();
        let mut batch_count = 0;

        while let Some(batch) = self.executor.next_batch()? {
            let processor = Arc::clone(&processor);
            let tx = tx.clone();
            let seq = batch_count;

            self.thread_pool.execute(move || {
                let result = processor(batch);
                let _ = tx.send((seq, result));
            });

            batch_count += 1;
        }

        drop(tx);

        // Collect results in order
        let mut results: Vec<Option<T>> = vec![None; batch_count];
        for (seq, result) in rx {
            results[seq] = Some(result);
        }

        Ok(results.into_iter().flatten().collect())
    }
}
```

## Implementation Tasks

1. **Define Core Traits** (2 hours)
   - Implement `PlanExecutor` trait
   - Implement `EntityBatch` and related types
   - Add documentation

2. **Implement Executor Adapters** (3 hours)
   - Implement `TakeExecutor`
   - Implement `SkipExecutor`
   - Implement `FilterExecutor`
   - Implement `MapBatchExecutor`

3. **Implement Lazy Evaluation** (3 hours)
   - Implement `LazyExecutionEngine`
   - Implement `LazyResultIterator`
   - Implement `BufferedResultIterator`

4. **Implement Parallel Support** (2 hours)
   - Implement `ParallelBatchExecutor`
   - Add thread pool integration
   - Handle result ordering

5. **Testing** (2 hours)
   - Unit tests for all adapters
   - Integration tests for pipelines
   - Memory usage tests

## Acceptance Criteria

- [ ] `PlanExecutor` trait is fully implemented
- [ ] All executor adapters work correctly
- [ ] Lazy evaluation doesn't load all results in memory
- [ ] Parallel execution maintains ordering
- [ ] Memory usage stays within budget
- [ ] All tests pass

## Dependencies

- TICKET-10-001: QueryExecutor Trait

## Estimated Effort

**Total: 12 hours**

## Labels

`sprint-10` `query-executor` `iterator` `lazy-evaluation`
