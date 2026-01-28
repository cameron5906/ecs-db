//! Lazy evaluation engine for query execution.
//!
//! This module provides lazy evaluation infrastructure that produces
//! results on-demand without loading everything into memory. It includes
//! buffered iteration for backpressure support and batch-based iteration.
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::executor::{LazyExecutionEngine, VecExecutor};
//!
//! let engine = LazyExecutionEngine::new(100, 1024 * 1024);
//! let executor = Box::new(VecExecutor::new(ids, 100));
//!
//! // Lazy iteration - only loads batches as needed
//! let mut iter = engine.execute_lazy(executor);
//! for result in iter {
//!     let entity_id = result?;
//!     println!("Entity: {}", entity_id);
//! }
//! ```

use std::collections::VecDeque;
use std::time::Instant;

use uuid::Uuid;

use super::plan_executor::{EntityBatch, PlanExecutor};
use super::query::{ExecutionStats, QueryResult};

/// Manages lazy evaluation of executor pipelines.
///
/// The engine controls batch sizes and memory budgets for query execution,
/// enabling efficient streaming of large result sets.
pub struct LazyExecutionEngine {
    /// Maximum batch size for processing.
    batch_size: usize,

    /// Memory budget for buffering (in bytes).
    memory_budget: usize,
}

impl LazyExecutionEngine {
    /// Create a new lazy execution engine.
    ///
    /// # Arguments
    /// * `batch_size` - Maximum number of entities per batch
    /// * `memory_budget` - Maximum memory to use for buffering (bytes)
    pub fn new(batch_size: usize, memory_budget: usize) -> Self {
        Self {
            batch_size,
            memory_budget,
        }
    }

    /// Create with default settings.
    pub fn default_settings() -> Self {
        Self::new(1000, 64 * 1024 * 1024) // 1000 batch size, 64MB budget
    }

    /// Get the batch size.
    pub fn batch_size(&self) -> usize {
        self.batch_size
    }

    /// Get the memory budget.
    pub fn memory_budget(&self) -> usize {
        self.memory_budget
    }

    /// Execute a plan lazily, returning an iterator.
    ///
    /// The returned iterator produces entity IDs one at a time,
    /// fetching new batches from the executor as needed.
    pub fn execute_lazy<'a>(
        &self,
        executor: Box<dyn PlanExecutor + 'a>,
    ) -> LazyResultIterator<'a> {
        LazyResultIterator::new(executor, self.batch_size)
    }

    /// Execute with memory-bounded buffering.
    ///
    /// The buffered iterator pre-fetches batches up to a capacity limit,
    /// providing backpressure support for producer-consumer patterns.
    pub fn execute_buffered<'a>(
        &self,
        executor: Box<dyn PlanExecutor + 'a>,
        buffer_capacity: usize,
    ) -> BufferedResultIterator<'a> {
        BufferedResultIterator::new(executor, buffer_capacity, self.batch_size)
    }

    /// Execute and collect all results.
    ///
    /// This loads all results into memory - use sparingly for large result sets.
    pub fn execute_collect(
        &self,
        mut executor: Box<dyn PlanExecutor>,
    ) -> QueryResult<Vec<Uuid>> {
        let mut results = Vec::new();

        while let Some(batch) = executor.next_batch()? {
            results.extend(batch.entity_ids);
        }

        Ok(results)
    }

    /// Execute and count results.
    pub fn execute_count(&self, mut executor: Box<dyn PlanExecutor>) -> QueryResult<usize> {
        let mut count = 0;

        while let Some(batch) = executor.next_batch()? {
            count += batch.len();
        }

        Ok(count)
    }

    /// Execute and check if any results exist.
    pub fn execute_exists(&self, mut executor: Box<dyn PlanExecutor>) -> QueryResult<bool> {
        match executor.next_batch()? {
            Some(batch) => Ok(!batch.is_empty()),
            None => Ok(false),
        }
    }
}

impl Default for LazyExecutionEngine {
    fn default() -> Self {
        Self::default_settings()
    }
}

/// Iterator over lazy query results.
///
/// Produces entity IDs one at a time, fetching new batches
/// from the underlying executor as needed.
pub struct LazyResultIterator<'a> {
    executor: Box<dyn PlanExecutor + 'a>,
    batch_size: usize,
    current_batch: Option<EntityBatch>,
    batch_index: usize,
    total_produced: usize,
    exhausted: bool,
    start_time: Instant,
}

impl<'a> LazyResultIterator<'a> {
    /// Create a new lazy result iterator.
    pub fn new(executor: Box<dyn PlanExecutor + 'a>, batch_size: usize) -> Self {
        Self {
            executor,
            batch_size,
            current_batch: None,
            batch_index: 0,
            total_produced: 0,
            exhausted: false,
            start_time: Instant::now(),
        }
    }

    /// Get the batch size.
    pub fn batch_size(&self) -> usize {
        self.batch_size
    }

    /// Get total entities produced so far.
    pub fn produced(&self) -> usize {
        self.total_produced
    }

    /// Check if iterator is exhausted.
    pub fn is_exhausted(&self) -> bool {
        self.exhausted
    }

    /// Get elapsed time since iteration started.
    pub fn elapsed(&self) -> std::time::Duration {
        self.start_time.elapsed()
    }

    /// Get execution statistics.
    pub fn stats(&self) -> ExecutionStats {
        let mut stats = ExecutionStats::new();
        stats.entities_matched = self.total_produced;
        stats.execution_time = self.start_time.elapsed();
        stats
    }

    /// Collect remaining results into a vector.
    pub fn collect_remaining(mut self) -> QueryResult<Vec<Uuid>> {
        let mut results = Vec::new();

        // Drain current batch first
        if let Some(batch) = self.current_batch.take() {
            results.extend(batch.entity_ids.into_iter().skip(self.batch_index));
        }

        // Get remaining batches
        while let Some(batch) = self.executor.next_batch()? {
            results.extend(batch.entity_ids);
        }

        Ok(results)
    }
}

impl<'a> Iterator for LazyResultIterator<'a> {
    type Item = QueryResult<Uuid>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.exhausted {
            return None;
        }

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
                Ok(None) => {
                    self.exhausted = true;
                    return None;
                }
                Err(e) => {
                    self.exhausted = true;
                    return Some(Err(e));
                }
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

/// Buffered iterator with backpressure support.
///
/// Pre-fetches batches into a buffer, providing smoother throughput
/// and backpressure handling for producer-consumer patterns.
pub struct BufferedResultIterator<'a> {
    executor: Box<dyn PlanExecutor + 'a>,
    buffer: VecDeque<EntityBatch>,
    buffer_capacity: usize,
    batch_size: usize,
    exhausted: bool,
    total_produced: usize,
    start_time: Instant,
}

impl<'a> BufferedResultIterator<'a> {
    /// Create a new buffered result iterator.
    pub fn new(
        executor: Box<dyn PlanExecutor + 'a>,
        buffer_capacity: usize,
        batch_size: usize,
    ) -> Self {
        Self {
            executor,
            buffer: VecDeque::with_capacity(buffer_capacity),
            buffer_capacity,
            batch_size,
            exhausted: false,
            total_produced: 0,
            start_time: Instant::now(),
        }
    }

    /// Get current buffer size.
    pub fn buffer_size(&self) -> usize {
        self.buffer.len()
    }

    /// Get buffer capacity.
    pub fn buffer_capacity(&self) -> usize {
        self.buffer_capacity
    }

    /// Get batch size.
    pub fn batch_size(&self) -> usize {
        self.batch_size
    }

    /// Get buffer utilization (0.0 to 1.0).
    pub fn buffer_utilization(&self) -> f64 {
        if self.buffer_capacity == 0 {
            0.0
        } else {
            self.buffer.len() as f64 / self.buffer_capacity as f64
        }
    }

    /// Check if more batches are available.
    pub fn has_more(&self) -> bool {
        !self.buffer.is_empty() || !self.exhausted
    }

    /// Check if buffer is full.
    pub fn is_buffer_full(&self) -> bool {
        self.buffer.len() >= self.buffer_capacity
    }

    /// Check if source is exhausted.
    pub fn is_source_exhausted(&self) -> bool {
        self.exhausted
    }

    /// Get total entities produced.
    pub fn produced(&self) -> usize {
        self.total_produced
    }

    /// Fill buffer up to capacity.
    fn fill_buffer(&mut self) -> QueryResult<()> {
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

    /// Get next batch from buffer.
    pub fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        self.fill_buffer()?;

        match self.buffer.pop_front() {
            Some(batch) => {
                self.total_produced += batch.len();
                Ok(Some(batch))
            }
            None => Ok(None),
        }
    }

    /// Peek at the next batch without removing it.
    pub fn peek_batch(&mut self) -> QueryResult<Option<&EntityBatch>> {
        self.fill_buffer()?;
        Ok(self.buffer.front())
    }

    /// Get execution statistics.
    pub fn stats(&self) -> ExecutionStats {
        let mut stats = ExecutionStats::new();
        stats.entities_matched = self.total_produced;
        stats.execution_time = self.start_time.elapsed();
        stats
    }

    /// Drain all buffered results.
    pub fn drain(&mut self) -> impl Iterator<Item = EntityBatch> + '_ {
        self.buffer.drain(..)
    }
}

/// Batched iterator that yields batches directly.
///
/// Unlike LazyResultIterator which yields individual entities,
/// this yields whole batches for bulk processing.
pub struct BatchIterator<'a> {
    executor: Box<dyn PlanExecutor + 'a>,
    batches_produced: usize,
    total_entities: usize,
    exhausted: bool,
    start_time: Instant,
}

impl<'a> BatchIterator<'a> {
    /// Create a new batch iterator.
    pub fn new(executor: Box<dyn PlanExecutor + 'a>) -> Self {
        Self {
            executor,
            batches_produced: 0,
            total_entities: 0,
            exhausted: false,
            start_time: Instant::now(),
        }
    }

    /// Get number of batches produced.
    pub fn batches_produced(&self) -> usize {
        self.batches_produced
    }

    /// Get total entities produced.
    pub fn total_entities(&self) -> usize {
        self.total_entities
    }

    /// Check if exhausted.
    pub fn is_exhausted(&self) -> bool {
        self.exhausted
    }

    /// Get next batch.
    pub fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        if self.exhausted {
            return Ok(None);
        }

        match self.executor.next_batch()? {
            Some(batch) => {
                self.batches_produced += 1;
                self.total_entities += batch.len();
                Ok(Some(batch))
            }
            None => {
                self.exhausted = true;
                Ok(None)
            }
        }
    }

    /// Get execution statistics.
    pub fn stats(&self) -> ExecutionStats {
        let mut stats = ExecutionStats::new();
        stats.batches_processed = self.batches_produced;
        stats.entities_matched = self.total_entities;
        stats.execution_time = self.start_time.elapsed();
        stats
    }
}

impl<'a> Iterator for BatchIterator<'a> {
    type Item = QueryResult<EntityBatch>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.exhausted {
            return None;
        }

        match self.executor.next_batch() {
            Ok(Some(batch)) => {
                self.batches_produced += 1;
                self.total_entities += batch.len();
                Some(Ok(batch))
            }
            Ok(None) => {
                self.exhausted = true;
                None
            }
            Err(e) => {
                self.exhausted = true;
                Some(Err(e))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::plan_executor::{EmptyExecutor, VecExecutor};

    fn make_ids(count: usize) -> Vec<Uuid> {
        (0..count).map(|_| Uuid::new_v4()).collect()
    }

    #[test]
    fn test_lazy_execution_engine() {
        let engine = LazyExecutionEngine::new(100, 1024);
        assert_eq!(engine.batch_size(), 100);
        assert_eq!(engine.memory_budget(), 1024);
    }

    #[test]
    fn test_lazy_execution_engine_default() {
        let engine = LazyExecutionEngine::default_settings();
        assert_eq!(engine.batch_size(), 1000);
    }

    #[test]
    fn test_execute_collect() {
        let ids = make_ids(10);
        let executor = Box::new(VecExecutor::new(ids.clone(), 3));
        let engine = LazyExecutionEngine::default();

        let results = engine.execute_collect(executor).unwrap();
        assert_eq!(results, ids);
    }

    #[test]
    fn test_execute_count() {
        let ids = make_ids(15);
        let executor = Box::new(VecExecutor::new(ids, 5));
        let engine = LazyExecutionEngine::default();

        let count = engine.execute_count(executor).unwrap();
        assert_eq!(count, 15);
    }

    #[test]
    fn test_execute_exists() {
        let ids = make_ids(5);
        let executor = Box::new(VecExecutor::new(ids, 3));
        let engine = LazyExecutionEngine::default();

        assert!(engine.execute_exists(executor).unwrap());

        let empty = Box::new(EmptyExecutor::new());
        assert!(!engine.execute_exists(empty).unwrap());
    }

    #[test]
    fn test_lazy_result_iterator() {
        let ids = make_ids(10);
        let executor = Box::new(VecExecutor::new(ids.clone(), 3));
        let engine = LazyExecutionEngine::default();

        let iter = engine.execute_lazy(executor);

        let results: Result<Vec<_>, _> = iter.collect();
        assert_eq!(results.unwrap(), ids);
    }

    #[test]
    fn test_lazy_result_iterator_produced() {
        let ids = make_ids(10);
        let executor = Box::new(VecExecutor::new(ids, 3));
        let mut iter = LazyResultIterator::new(executor, 3);

        assert_eq!(iter.produced(), 0);

        iter.next();
        iter.next();
        iter.next();

        assert_eq!(iter.produced(), 3);
    }

    #[test]
    fn test_lazy_result_iterator_exhausted() {
        let ids = make_ids(3);
        let executor = Box::new(VecExecutor::new(ids, 2));
        let mut iter = LazyResultIterator::new(executor, 2);

        assert!(!iter.is_exhausted());

        while iter.next().is_some() {}

        assert!(iter.is_exhausted());
    }

    #[test]
    fn test_lazy_result_iterator_collect_remaining() {
        let ids = make_ids(10);
        let executor = Box::new(VecExecutor::new(ids, 3));
        let mut iter = LazyResultIterator::new(executor, 3);

        // Consume a few
        iter.next();
        iter.next();

        // Collect the rest
        let remaining = iter.collect_remaining().unwrap();
        assert_eq!(remaining.len(), 8);
    }

    #[test]
    fn test_lazy_result_iterator_size_hint() {
        let ids = make_ids(10);
        let executor = Box::new(VecExecutor::new(ids, 3));
        let iter = LazyResultIterator::new(executor, 3);

        let (lower, upper) = iter.size_hint();
        assert_eq!(lower, 0);
        assert_eq!(upper, Some(10));
    }

    #[test]
    fn test_buffered_result_iterator() {
        let ids = make_ids(20);
        let executor = Box::new(VecExecutor::new(ids.clone(), 5));
        let engine = LazyExecutionEngine::default();

        let mut iter = engine.execute_buffered(executor, 3);

        assert!(iter.has_more());
        assert_eq!(iter.buffer_capacity(), 3);

        let mut results = Vec::new();
        while let Some(batch) = iter.next_batch().unwrap() {
            results.extend(batch.entity_ids);
        }

        assert_eq!(results, ids);
        assert!(!iter.has_more());
    }

    #[test]
    fn test_buffered_result_iterator_buffer_fill() {
        let ids = make_ids(20);
        let executor = Box::new(VecExecutor::new(ids, 5));
        let mut iter = BufferedResultIterator::new(executor, 3, 5);

        // Peek causes buffer fill
        iter.peek_batch().unwrap();
        assert!(iter.buffer_size() <= 3);
    }

    #[test]
    fn test_buffered_result_iterator_utilization() {
        let ids = make_ids(20);
        let executor = Box::new(VecExecutor::new(ids, 5));
        let mut iter = BufferedResultIterator::new(executor, 4, 5);

        // Fill buffer
        iter.peek_batch().unwrap();

        let util = iter.buffer_utilization();
        assert!(util > 0.0);
        assert!(util <= 1.0);
    }

    #[test]
    fn test_buffered_result_iterator_drain() {
        let ids = make_ids(15);
        let executor = Box::new(VecExecutor::new(ids, 5));
        let mut iter = BufferedResultIterator::new(executor, 3, 5);

        // Fill buffer
        iter.peek_batch().unwrap();

        let drained: Vec<_> = iter.drain().collect();
        assert!(!drained.is_empty());
        assert_eq!(iter.buffer_size(), 0);
    }

    #[test]
    fn test_batch_iterator() {
        let ids = make_ids(10);
        let executor = Box::new(VecExecutor::new(ids, 3));
        let mut iter = BatchIterator::new(executor);

        assert_eq!(iter.batches_produced(), 0);
        assert!(!iter.is_exhausted());

        let mut total = 0;
        while let Some(Ok(batch)) = iter.next() {
            total += batch.len();
        }

        assert_eq!(total, 10);
        assert_eq!(iter.batches_produced(), 4);
        assert!(iter.is_exhausted());
    }

    #[test]
    fn test_batch_iterator_next_batch() {
        let ids = make_ids(10);
        let executor = Box::new(VecExecutor::new(ids, 3));
        let mut iter = BatchIterator::new(executor);

        let batch1 = iter.next_batch().unwrap().unwrap();
        assert_eq!(batch1.len(), 3);

        let batch2 = iter.next_batch().unwrap().unwrap();
        assert_eq!(batch2.len(), 3);
    }

    #[test]
    fn test_batch_iterator_stats() {
        let ids = make_ids(10);
        let executor = Box::new(VecExecutor::new(ids, 5));
        let mut iter = BatchIterator::new(executor);

        iter.next_batch().unwrap();
        iter.next_batch().unwrap();

        let stats = iter.stats();
        assert_eq!(stats.batches_processed, 2);
        assert_eq!(stats.entities_matched, 10);
    }
}
