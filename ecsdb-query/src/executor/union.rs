//! Union executor for ECSdb.
//!
//! This module provides executors that merge results from multiple input executors,
//! producing the union of all matched entities with proper deduplication.
//!
//! # Deduplication Strategies
//!
//! - [`HashSet`](DeduplicationStrategy::HashSet) - Fast but memory-intensive
//! - [`SortedMerge`](DeduplicationStrategy::SortedMerge) - Memory-efficient for sorted inputs
//! - [`None`](DeduplicationStrategy::None) - No dedup for guaranteed disjoint inputs
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::executor::{UnionBuilder, VecExecutor};
//!
//! let input1 = Box::new(VecExecutor::new(vec![id1, id2, id3], 100));
//! let input2 = Box::new(VecExecutor::new(vec![id2, id3, id4], 100));
//!
//! let mut union = UnionBuilder::new()
//!     .add_input(input1)
//!     .add_input(input2)
//!     .build();
//!
//! // Results: id1, id2, id3, id4 (deduplicated)
//! while let Some(batch) = union.next_batch()? {
//!     println!("Got {} entities", batch.len());
//! }
//! ```

use std::collections::HashSet;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::plan_executor::{EntityBatch, PlanExecutor};
use super::query::{NodeExecutionStats, QueryError, QueryResult};
use super::vectorized::DEFAULT_BATCH_SIZE;

/// Deduplication strategy for union operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeduplicationStrategy {
    /// Use HashSet for deduplication (memory intensive but fast).
    #[default]
    HashSet,

    /// Use sorted merge (requires sorted inputs).
    SortedMerge,

    /// No deduplication (when inputs are guaranteed disjoint).
    None,
}

/// Statistics collected during union execution.
#[derive(Debug, Clone, Default)]
pub struct UnionStats {
    /// Total entities received from all inputs.
    pub total_from_inputs: usize,
    /// Number of duplicate entities removed.
    pub duplicates_removed: usize,
    /// Number of batches produced.
    pub batches_produced: usize,
    /// Total execution time.
    pub execution_time: Duration,
}

impl UnionStats {
    /// Create new empty stats.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get the deduplication ratio (duplicates / total).
    pub fn dedup_ratio(&self) -> f64 {
        if self.total_from_inputs == 0 {
            0.0
        } else {
            self.duplicates_removed as f64 / self.total_from_inputs as f64
        }
    }

    /// Get the output count.
    pub fn output_count(&self) -> usize {
        self.total_from_inputs.saturating_sub(self.duplicates_removed)
    }
}

/// Executor that produces the union of multiple input executors using HashSet deduplication.
///
/// This executor iterates through inputs sequentially, deduplicating entity IDs
/// using a HashSet. Best for moderate result sizes where memory is not a concern.
pub struct UnionExecutor {
    /// Input executors.
    inputs: Vec<Box<dyn PlanExecutor>>,

    /// Current input index.
    current_input: usize,

    /// Seen entity IDs for deduplication.
    seen_ids: HashSet<Uuid>,

    /// Statistics.
    stats: UnionStats,

    /// Start time for stats tracking.
    start_time: Instant,
}

impl UnionExecutor {
    /// Create a new union executor with multiple inputs.
    pub fn new(inputs: Vec<Box<dyn PlanExecutor>>) -> Self {
        Self {
            inputs,
            current_input: 0,
            seen_ids: HashSet::new(),
            stats: UnionStats::default(),
            start_time: Instant::now(),
        }
    }

    /// Create a union of two executors.
    pub fn pair(left: Box<dyn PlanExecutor>, right: Box<dyn PlanExecutor>) -> Self {
        Self::new(vec![left, right])
    }

    /// Get the number of input executors.
    pub fn input_count(&self) -> usize {
        self.inputs.len()
    }

    /// Get union statistics.
    pub fn union_stats(&self) -> &UnionStats {
        &self.stats
    }
}

impl PlanExecutor for UnionExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        while self.current_input < self.inputs.len() {
            match self.inputs[self.current_input].next_batch()? {
                Some(batch) => {
                    self.stats.total_from_inputs += batch.len();

                    let deduped: Vec<Uuid> = batch
                        .entity_ids
                        .into_iter()
                        .filter(|id| self.seen_ids.insert(*id))
                        .collect();

                    self.stats.duplicates_removed +=
                        self.stats.total_from_inputs - self.seen_ids.len() -
                        (self.stats.duplicates_removed);

                    if !deduped.is_empty() {
                        self.stats.batches_produced += 1;
                        self.stats.execution_time = self.start_time.elapsed();
                        return Ok(Some(EntityBatch::new(deduped)));
                    }
                }
                None => {
                    self.current_input += 1;
                }
            }
        }

        self.stats.execution_time = self.start_time.elapsed();
        Ok(None)
    }

    fn reset(&mut self) -> QueryResult<()> {
        for input in &mut self.inputs {
            input.reset()?;
        }
        self.current_input = 0;
        self.seen_ids.clear();
        self.stats = UnionStats::default();
        self.start_time = Instant::now();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "Union(HashSet)".to_string(),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.total_from_inputs,
            rows_output: self.stats.output_count(),
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.inputs
            .iter()
            .map(|i| i.estimated_cardinality())
            .try_fold(0, |acc, c| c.map(|c| acc + c))
    }
}

/// Wrapper that allows peeking at the next entity from an executor.
struct PeekableExecutor {
    executor: Box<dyn PlanExecutor>,
    current_batch: Option<EntityBatch>,
    batch_index: usize,
    exhausted: bool,
}

impl PeekableExecutor {
    fn new(executor: Box<dyn PlanExecutor>) -> Self {
        Self {
            executor,
            current_batch: None,
            batch_index: 0,
            exhausted: false,
        }
    }

    /// Peek at the next entity ID without consuming it.
    fn peek(&mut self) -> QueryResult<Option<Uuid>> {
        if self.exhausted {
            return Ok(None);
        }

        // Load batch if needed
        if self.current_batch.is_none()
            || self.batch_index >= self.current_batch.as_ref().map(|b| b.len()).unwrap_or(0)
        {
            match self.executor.next_batch()? {
                Some(batch) => {
                    self.current_batch = Some(batch);
                    self.batch_index = 0;
                }
                None => {
                    self.exhausted = true;
                    return Ok(None);
                }
            }
        }

        Ok(self.current_batch.as_ref().map(|b| b.entity_ids[self.batch_index]))
    }

    /// Advance past the current entity.
    fn advance(&mut self) {
        self.batch_index += 1;
    }

    /// Reset the peekable executor.
    fn reset(&mut self) -> QueryResult<()> {
        self.executor.reset()?;
        self.current_batch = None;
        self.batch_index = 0;
        self.exhausted = false;
        Ok(())
    }

    /// Get estimated cardinality from inner executor.
    fn estimated_cardinality(&self) -> Option<usize> {
        self.executor.estimated_cardinality()
    }
}

/// Union executor using sorted merge for deduplication.
///
/// This executor performs a k-way merge on sorted input streams, deduplicating
/// by comparing adjacent values. Requires all inputs to produce sorted output.
/// More memory-efficient than HashSet for large result sets.
pub struct SortedMergeUnionExecutor {
    /// Input executors (must produce sorted output).
    inputs: Vec<PeekableExecutor>,

    /// Last emitted entity ID (for deduplication).
    last_emitted: Option<Uuid>,

    /// Batch buffer.
    batch_buffer: Vec<Uuid>,

    /// Target batch size.
    batch_size: usize,

    /// Statistics.
    stats: UnionStats,

    /// Start time for stats tracking.
    start_time: Instant,
}

impl SortedMergeUnionExecutor {
    /// Create a new sorted merge union executor.
    pub fn new(inputs: Vec<Box<dyn PlanExecutor>>, batch_size: usize) -> Self {
        Self {
            inputs: inputs.into_iter().map(PeekableExecutor::new).collect(),
            last_emitted: None,
            batch_buffer: Vec::with_capacity(batch_size),
            batch_size,
            stats: UnionStats::default(),
            start_time: Instant::now(),
        }
    }

    /// Create with default batch size.
    pub fn with_default_batch_size(inputs: Vec<Box<dyn PlanExecutor>>) -> Self {
        Self::new(inputs, DEFAULT_BATCH_SIZE)
    }

    /// Get union statistics.
    pub fn union_stats(&self) -> &UnionStats {
        &self.stats
    }

    /// Find the minimum entity ID across all inputs.
    fn find_minimum(&mut self) -> QueryResult<Option<Uuid>> {
        let mut min_id: Option<Uuid> = None;

        for input in &mut self.inputs {
            if let Some(id) = input.peek()? {
                min_id = Some(match min_id {
                    Some(current_min) if id < current_min => id,
                    Some(current_min) => current_min,
                    None => id,
                });
            }
        }

        Ok(min_id)
    }

    /// Advance all inputs that have the minimum value.
    fn advance_minimum(&mut self, min_id: Uuid) -> QueryResult<usize> {
        let mut count = 0;
        for input in &mut self.inputs {
            if let Some(id) = input.peek()? {
                if id == min_id {
                    input.advance();
                    count += 1;
                }
            }
        }
        Ok(count)
    }
}

impl PlanExecutor for SortedMergeUnionExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        self.batch_buffer.clear();

        while self.batch_buffer.len() < self.batch_size {
            match self.find_minimum()? {
                Some(min_id) => {
                    // Count how many inputs have this value
                    let count = self.advance_minimum(min_id)?;
                    self.stats.total_from_inputs += count;

                    // Dedup against last emitted
                    if self.last_emitted != Some(min_id) {
                        self.batch_buffer.push(min_id);
                        self.last_emitted = Some(min_id);
                    } else {
                        self.stats.duplicates_removed += 1;
                    }

                    // Count duplicates within same batch from different inputs
                    if count > 1 {
                        self.stats.duplicates_removed += count - 1;
                    }
                }
                None => break, // All inputs exhausted
            }
        }

        self.stats.execution_time = self.start_time.elapsed();

        if self.batch_buffer.is_empty() {
            Ok(None)
        } else {
            self.stats.batches_produced += 1;
            Ok(Some(EntityBatch::new(self.batch_buffer.clone())))
        }
    }

    fn reset(&mut self) -> QueryResult<()> {
        for input in &mut self.inputs {
            input.reset()?;
        }
        self.last_emitted = None;
        self.batch_buffer.clear();
        self.stats = UnionStats::default();
        self.start_time = Instant::now();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "Union(SortedMerge)".to_string(),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.total_from_inputs,
            rows_output: self.stats.output_count(),
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.inputs
            .iter()
            .map(|i| i.estimated_cardinality())
            .try_fold(0, |acc, c| c.map(|c| acc + c))
    }
}

/// Simple concatenation executor for guaranteed disjoint inputs.
///
/// This executor simply concatenates results from all inputs without any
/// deduplication. Use only when inputs are guaranteed to produce disjoint
/// entity sets (e.g., partitioned data).
pub struct DisjointUnionExecutor {
    /// Input executors.
    inputs: Vec<Box<dyn PlanExecutor>>,

    /// Current input index.
    current_input: usize,

    /// Statistics.
    stats: UnionStats,

    /// Start time for stats tracking.
    start_time: Instant,
}

impl DisjointUnionExecutor {
    /// Create a new disjoint union executor.
    pub fn new(inputs: Vec<Box<dyn PlanExecutor>>) -> Self {
        Self {
            inputs,
            current_input: 0,
            stats: UnionStats::default(),
            start_time: Instant::now(),
        }
    }

    /// Get the number of input executors.
    pub fn input_count(&self) -> usize {
        self.inputs.len()
    }

    /// Get union statistics.
    pub fn union_stats(&self) -> &UnionStats {
        &self.stats
    }
}

impl PlanExecutor for DisjointUnionExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        while self.current_input < self.inputs.len() {
            match self.inputs[self.current_input].next_batch()? {
                Some(batch) => {
                    self.stats.total_from_inputs += batch.len();
                    self.stats.batches_produced += 1;
                    self.stats.execution_time = self.start_time.elapsed();
                    return Ok(Some(batch));
                }
                None => {
                    self.current_input += 1;
                }
            }
        }

        self.stats.execution_time = self.start_time.elapsed();
        Ok(None)
    }

    fn reset(&mut self) -> QueryResult<()> {
        for input in &mut self.inputs {
            input.reset()?;
        }
        self.current_input = 0;
        self.stats = UnionStats::default();
        self.start_time = Instant::now();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "Union(Disjoint)".to_string(),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.total_from_inputs,
            rows_output: self.stats.total_from_inputs,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.inputs
            .iter()
            .map(|i| i.estimated_cardinality())
            .try_fold(0, |acc, c| c.map(|c| acc + c))
    }
}

/// Builder for constructing union executors with different strategies.
pub struct UnionBuilder {
    inputs: Vec<Box<dyn PlanExecutor>>,
    strategy: DeduplicationStrategy,
    batch_size: usize,
}

impl UnionBuilder {
    /// Create a new union builder.
    pub fn new() -> Self {
        Self {
            inputs: Vec::new(),
            strategy: DeduplicationStrategy::HashSet,
            batch_size: DEFAULT_BATCH_SIZE,
        }
    }

    /// Add an input executor.
    pub fn add_input(mut self, input: Box<dyn PlanExecutor>) -> Self {
        self.inputs.push(input);
        self
    }

    /// Add multiple input executors.
    pub fn add_inputs(mut self, inputs: Vec<Box<dyn PlanExecutor>>) -> Self {
        self.inputs.extend(inputs);
        self
    }

    /// Use HashSet deduplication strategy (default).
    pub fn hashset(mut self) -> Self {
        self.strategy = DeduplicationStrategy::HashSet;
        self
    }

    /// Use sorted merge deduplication strategy.
    ///
    /// Requires all inputs to produce sorted output.
    pub fn sorted_merge(mut self) -> Self {
        self.strategy = DeduplicationStrategy::SortedMerge;
        self
    }

    /// Mark inputs as disjoint (no deduplication needed).
    pub fn disjoint(mut self) -> Self {
        self.strategy = DeduplicationStrategy::None;
        self
    }

    /// Set the batch size for sorted merge.
    pub fn batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }

    /// Get the current deduplication strategy.
    pub fn strategy(&self) -> DeduplicationStrategy {
        self.strategy
    }

    /// Build the union executor.
    pub fn build(self) -> QueryResult<Box<dyn PlanExecutor>> {
        if self.inputs.is_empty() {
            return Err(QueryError::InvalidPlan("Union requires at least one input".into()));
        }

        Ok(match self.strategy {
            DeduplicationStrategy::HashSet => {
                Box::new(UnionExecutor::new(self.inputs))
            }
            DeduplicationStrategy::SortedMerge => {
                Box::new(SortedMergeUnionExecutor::new(self.inputs, self.batch_size))
            }
            DeduplicationStrategy::None => {
                Box::new(DisjointUnionExecutor::new(self.inputs))
            }
        })
    }
}

impl Default for UnionBuilder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::plan_executor::{PlanExecutorExt, VecExecutor};

    fn make_ids(start: u128, count: usize) -> Vec<Uuid> {
        (start..start + count as u128)
            .map(|i| Uuid::from_u128(i))
            .collect()
    }

    fn collect_boxed(mut executor: Box<dyn PlanExecutor>) -> Vec<Uuid> {
        let mut results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            results.extend(batch.entity_ids);
        }
        results
    }

    // ========================================================================
    // UnionStats tests
    // ========================================================================

    #[test]
    fn test_union_stats_default() {
        let stats = UnionStats::new();
        assert_eq!(stats.total_from_inputs, 0);
        assert_eq!(stats.duplicates_removed, 0);
        assert_eq!(stats.batches_produced, 0);
        assert_eq!(stats.output_count(), 0);
        assert_eq!(stats.dedup_ratio(), 0.0);
    }

    #[test]
    fn test_union_stats_dedup_ratio() {
        let mut stats = UnionStats::new();
        stats.total_from_inputs = 100;
        stats.duplicates_removed = 25;
        assert!((stats.dedup_ratio() - 0.25).abs() < 0.001);
        assert_eq!(stats.output_count(), 75);
    }

    // ========================================================================
    // UnionExecutor tests
    // ========================================================================

    #[test]
    fn test_union_executor_empty_inputs() {
        let mut executor = UnionExecutor::new(vec![]);
        assert!(executor.next_batch().unwrap().is_none());
    }

    #[test]
    fn test_union_executor_single_input() {
        let ids = make_ids(0, 10);
        let input = Box::new(VecExecutor::new(ids.clone(), 5));
        let mut executor = UnionExecutor::new(vec![input]);

        let results = executor.collect_all().unwrap();
        assert_eq!(results.len(), 10);
        assert_eq!(results, ids);
    }

    #[test]
    fn test_union_executor_two_disjoint_inputs() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(5, 5);

        let input1 = Box::new(VecExecutor::new(ids1.clone(), 3));
        let input2 = Box::new(VecExecutor::new(ids2.clone(), 3));

        let mut executor = UnionExecutor::new(vec![input1, input2]);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 10);
    }

    #[test]
    fn test_union_executor_with_duplicates() {
        let ids1 = make_ids(0, 5);  // 0, 1, 2, 3, 4
        let ids2 = make_ids(3, 5);  // 3, 4, 5, 6, 7

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = UnionExecutor::new(vec![input1, input2]);
        let results = executor.collect_all().unwrap();

        // Should have 0-7 = 8 unique values
        assert_eq!(results.len(), 8);

        // Verify all unique
        let unique: HashSet<_> = results.iter().collect();
        assert_eq!(unique.len(), 8);
    }

    #[test]
    fn test_union_executor_all_duplicates() {
        let ids = make_ids(0, 5);

        let input1 = Box::new(VecExecutor::new(ids.clone(), 3));
        let input2 = Box::new(VecExecutor::new(ids.clone(), 3));
        let input3 = Box::new(VecExecutor::new(ids.clone(), 3));

        let mut executor = UnionExecutor::new(vec![input1, input2, input3]);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_union_executor_three_inputs() {
        let ids1 = make_ids(0, 3);   // 0, 1, 2
        let ids2 = make_ids(2, 3);   // 2, 3, 4
        let ids3 = make_ids(4, 3);   // 4, 5, 6

        let input1 = Box::new(VecExecutor::new(ids1, 2));
        let input2 = Box::new(VecExecutor::new(ids2, 2));
        let input3 = Box::new(VecExecutor::new(ids3, 2));

        let mut executor = UnionExecutor::new(vec![input1, input2, input3]);
        let results = executor.collect_all().unwrap();

        // Should have 0-6 = 7 unique values
        assert_eq!(results.len(), 7);
    }

    #[test]
    fn test_union_executor_reset() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(3, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = UnionExecutor::new(vec![input1, input2]);

        let count1 = executor.collect_all().unwrap().len();
        executor.reset().unwrap();
        let count2 = executor.collect_all().unwrap().len();

        assert_eq!(count1, count2);
        assert_eq!(count1, 8);
    }

    #[test]
    fn test_union_executor_stats() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(3, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 10));
        let input2 = Box::new(VecExecutor::new(ids2, 10));

        let mut executor = UnionExecutor::new(vec![input1, input2]);
        executor.collect_all().unwrap();

        let stats = executor.stats();
        assert!(stats.node_type.contains("Union"));
        assert_eq!(stats.rows_input, 10);
        assert_eq!(stats.rows_output, 8);
    }

    #[test]
    fn test_union_executor_estimated_cardinality() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(0, 3);

        let input1 = Box::new(VecExecutor::new(ids1, 5));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let executor = UnionExecutor::new(vec![input1, input2]);

        // Upper bound is sum of cardinalities
        assert_eq!(executor.estimated_cardinality(), Some(8));
    }

    #[test]
    fn test_union_executor_pair() {
        let ids1 = make_ids(0, 3);
        let ids2 = make_ids(2, 3);

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = UnionExecutor::pair(input1, input2);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 5);
        assert_eq!(executor.input_count(), 2);
    }

    // ========================================================================
    // SortedMergeUnionExecutor tests
    // ========================================================================

    #[test]
    fn test_sorted_merge_empty_inputs() {
        let mut executor = SortedMergeUnionExecutor::new(vec![], 100);
        assert!(executor.next_batch().unwrap().is_none());
    }

    #[test]
    fn test_sorted_merge_single_input() {
        let ids = make_ids(0, 10);
        let input = Box::new(VecExecutor::new(ids.clone(), 5));
        let mut executor = SortedMergeUnionExecutor::new(vec![input], 100);

        let results = executor.collect_all().unwrap();
        assert_eq!(results.len(), 10);
    }

    #[test]
    fn test_sorted_merge_two_sorted_inputs() {
        let ids1 = make_ids(0, 5);  // 0, 1, 2, 3, 4
        let ids2 = make_ids(5, 5);  // 5, 6, 7, 8, 9

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = SortedMergeUnionExecutor::new(vec![input1, input2], 100);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 10);

        // Verify sorted
        for i in 1..results.len() {
            assert!(results[i] > results[i-1]);
        }
    }

    #[test]
    fn test_sorted_merge_with_duplicates() {
        let ids1 = make_ids(0, 5);  // 0, 1, 2, 3, 4
        let ids2 = make_ids(3, 5);  // 3, 4, 5, 6, 7

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = SortedMergeUnionExecutor::new(vec![input1, input2], 100);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 8);

        // Verify no duplicates
        let unique: HashSet<_> = results.iter().collect();
        assert_eq!(unique.len(), 8);
    }

    #[test]
    fn test_sorted_merge_interleaved() {
        // Even numbers: 0, 2, 4, 6, 8
        let ids1: Vec<Uuid> = (0..5).map(|i| Uuid::from_u128(i * 2)).collect();
        // Odd numbers: 1, 3, 5, 7, 9
        let ids2: Vec<Uuid> = (0..5).map(|i| Uuid::from_u128(i * 2 + 1)).collect();

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = SortedMergeUnionExecutor::new(vec![input1, input2], 100);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 10);

        // Verify sorted order
        let expected: Vec<Uuid> = (0..10).map(|i| Uuid::from_u128(i)).collect();
        assert_eq!(results, expected);
    }

    #[test]
    fn test_sorted_merge_all_same() {
        let ids = make_ids(0, 5);

        let input1 = Box::new(VecExecutor::new(ids.clone(), 3));
        let input2 = Box::new(VecExecutor::new(ids.clone(), 3));

        let mut executor = SortedMergeUnionExecutor::new(vec![input1, input2], 100);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_sorted_merge_batch_boundary() {
        let ids1 = make_ids(0, 10);
        let ids2 = make_ids(10, 10);

        let input1 = Box::new(VecExecutor::new(ids1, 5));
        let input2 = Box::new(VecExecutor::new(ids2, 5));

        // Small batch size to test batching
        let mut executor = SortedMergeUnionExecutor::new(vec![input1, input2], 3);

        let mut total = 0;
        let mut batches = 0;
        while let Some(batch) = executor.next_batch().unwrap() {
            total += batch.len();
            batches += 1;
            assert!(batch.len() <= 3);
        }

        assert_eq!(total, 20);
        assert!(batches > 1);
    }

    #[test]
    fn test_sorted_merge_reset() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(3, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = SortedMergeUnionExecutor::new(vec![input1, input2], 100);

        let count1 = executor.collect_all().unwrap().len();
        executor.reset().unwrap();
        let count2 = executor.collect_all().unwrap().len();

        assert_eq!(count1, count2);
        assert_eq!(count1, 8);
    }

    #[test]
    fn test_sorted_merge_stats() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(3, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 10));
        let input2 = Box::new(VecExecutor::new(ids2, 10));

        let mut executor = SortedMergeUnionExecutor::new(vec![input1, input2], 100);
        executor.collect_all().unwrap();

        let stats = executor.stats();
        assert!(stats.node_type.contains("SortedMerge"));
        assert_eq!(stats.rows_output, 8);
    }

    // ========================================================================
    // DisjointUnionExecutor tests
    // ========================================================================

    #[test]
    fn test_disjoint_empty_inputs() {
        let mut executor = DisjointUnionExecutor::new(vec![]);
        assert!(executor.next_batch().unwrap().is_none());
    }

    #[test]
    fn test_disjoint_single_input() {
        let ids = make_ids(0, 10);
        let input = Box::new(VecExecutor::new(ids.clone(), 5));
        let mut executor = DisjointUnionExecutor::new(vec![input]);

        let results = executor.collect_all().unwrap();
        assert_eq!(results.len(), 10);
    }

    #[test]
    fn test_disjoint_two_inputs() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(5, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = DisjointUnionExecutor::new(vec![input1, input2]);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 10);
    }

    #[test]
    fn test_disjoint_preserves_duplicates() {
        // Disjoint union does NOT deduplicate
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(3, 5);  // Overlaps with ids1

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = DisjointUnionExecutor::new(vec![input1, input2]);
        let results = executor.collect_all().unwrap();

        // Should have ALL 10 entities, including duplicates
        assert_eq!(results.len(), 10);
    }

    #[test]
    fn test_disjoint_reset() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(5, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = DisjointUnionExecutor::new(vec![input1, input2]);

        let count1 = executor.collect_all().unwrap().len();
        executor.reset().unwrap();
        let count2 = executor.collect_all().unwrap().len();

        assert_eq!(count1, count2);
    }

    #[test]
    fn test_disjoint_stats() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(5, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 10));
        let input2 = Box::new(VecExecutor::new(ids2, 10));

        let mut executor = DisjointUnionExecutor::new(vec![input1, input2]);
        executor.collect_all().unwrap();

        let stats = executor.stats();
        assert!(stats.node_type.contains("Disjoint"));
        assert_eq!(stats.rows_input, 10);
        assert_eq!(stats.rows_output, 10);  // No deduplication
    }

    // ========================================================================
    // UnionBuilder tests
    // ========================================================================

    #[test]
    fn test_builder_default_strategy() {
        let builder = UnionBuilder::new();
        assert_eq!(builder.strategy(), DeduplicationStrategy::HashSet);
    }

    #[test]
    fn test_builder_no_inputs() {
        let result = UnionBuilder::new().build();
        assert!(result.is_err());
    }

    #[test]
    fn test_builder_single_input() {
        let ids = make_ids(0, 5);
        let input = Box::new(VecExecutor::new(ids, 3));

        let executor = UnionBuilder::new()
            .add_input(input)
            .build()
            .unwrap();

        let results = collect_boxed(executor);
        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_builder_hashset_strategy() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(3, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let executor = UnionBuilder::new()
            .add_input(input1)
            .add_input(input2)
            .hashset()
            .build()
            .unwrap();

        let results = collect_boxed(executor);
        assert_eq!(results.len(), 8);
    }

    #[test]
    fn test_builder_sorted_merge_strategy() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(3, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let executor = UnionBuilder::new()
            .add_input(input1)
            .add_input(input2)
            .sorted_merge()
            .build()
            .unwrap();

        let results = collect_boxed(executor);
        assert_eq!(results.len(), 8);
    }

    #[test]
    fn test_builder_disjoint_strategy() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(5, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let executor = UnionBuilder::new()
            .add_input(input1)
            .add_input(input2)
            .disjoint()
            .build()
            .unwrap();

        let results = collect_boxed(executor);
        assert_eq!(results.len(), 10);
    }

    #[test]
    fn test_builder_add_inputs() {
        let ids1 = make_ids(0, 3);
        let ids2 = make_ids(3, 3);
        let ids3 = make_ids(6, 3);

        let inputs: Vec<Box<dyn PlanExecutor>> = vec![
            Box::new(VecExecutor::new(ids1, 3)),
            Box::new(VecExecutor::new(ids2, 3)),
            Box::new(VecExecutor::new(ids3, 3)),
        ];

        let executor = UnionBuilder::new()
            .add_inputs(inputs)
            .build()
            .unwrap();

        let results = collect_boxed(executor);
        assert_eq!(results.len(), 9);
    }

    #[test]
    fn test_builder_batch_size() {
        let ids1 = make_ids(0, 10);
        let ids2 = make_ids(10, 10);

        let input1 = Box::new(VecExecutor::new(ids1, 5));
        let input2 = Box::new(VecExecutor::new(ids2, 5));

        let mut executor = UnionBuilder::new()
            .add_input(input1)
            .add_input(input2)
            .sorted_merge()
            .batch_size(3)
            .build()
            .unwrap();

        let mut batches = 0;
        while executor.next_batch().unwrap().is_some() {
            batches += 1;
        }

        assert!(batches > 1);
    }

    // ========================================================================
    // Edge cases
    // ========================================================================

    #[test]
    fn test_union_with_empty_input() {
        let ids = make_ids(0, 5);

        let input1 = Box::new(VecExecutor::new(ids, 3));
        let input2 = Box::new(VecExecutor::new(vec![], 3));

        let mut executor = UnionExecutor::new(vec![input1, input2]);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_union_all_empty_inputs() {
        let input1 = Box::new(VecExecutor::new(vec![], 3));
        let input2 = Box::new(VecExecutor::new(vec![], 3));

        let mut executor = UnionExecutor::new(vec![input1, input2]);
        let results = executor.collect_all().unwrap();

        assert!(results.is_empty());
    }

    #[test]
    fn test_sorted_merge_with_empty_input() {
        let ids = make_ids(0, 5);

        let input1 = Box::new(VecExecutor::new(ids, 3));
        let input2 = Box::new(VecExecutor::new(vec![], 3));

        let mut executor = SortedMergeUnionExecutor::new(vec![input1, input2], 100);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_disjoint_with_empty_input() {
        let ids = make_ids(0, 5);

        let input1 = Box::new(VecExecutor::new(ids, 3));
        let input2 = Box::new(VecExecutor::new(vec![], 3));

        let mut executor = DisjointUnionExecutor::new(vec![input1, input2]);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_large_union() {
        let ids1 = make_ids(0, 1000);
        let ids2 = make_ids(500, 1000);  // Overlaps 500-999

        let input1 = Box::new(VecExecutor::new(ids1, 100));
        let input2 = Box::new(VecExecutor::new(ids2, 100));

        let mut executor = UnionExecutor::new(vec![input1, input2]);
        let results = executor.collect_all().unwrap();

        // 0-1499 = 1500 unique
        assert_eq!(results.len(), 1500);
    }
}
