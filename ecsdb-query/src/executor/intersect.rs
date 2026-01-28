//! Intersect executor for ECSdb.
//!
//! This module provides executors that compute the intersection of results from
//! multiple input executors, producing only entities that appear in all inputs.
//!
//! # Intersection Strategies
//!
//! - [`HashProbe`](IntersectionStrategy::HashProbe) - Build hash set from smallest input, probe others
//! - [`SortedMerge`](IntersectionStrategy::SortedMerge) - Merge sorted inputs keeping common elements
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::executor::{IntersectBuilder, VecExecutor};
//!
//! let input1 = Box::new(VecExecutor::new(vec![id1, id2, id3], 100));
//! let input2 = Box::new(VecExecutor::new(vec![id2, id3, id4], 100));
//!
//! let mut intersect = IntersectBuilder::new()
//!     .add_input(input1)
//!     .add_input(input2)
//!     .build()?;
//!
//! // Results: id2, id3 (only common elements)
//! while let Some(batch) = intersect.next_batch()? {
//!     println!("Got {} entities", batch.len());
//! }
//! ```

use std::collections::HashSet;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::plan_executor::{EntityBatch, PlanExecutor};
use super::query::{NodeExecutionStats, QueryError, QueryResult};
use super::vectorized::DEFAULT_BATCH_SIZE;

/// Intersection strategy for intersect operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IntersectionStrategy {
    /// Build hash set from smallest input, probe with others.
    #[default]
    HashProbe,

    /// Merge sorted inputs (requires sorted inputs).
    SortedMerge,
}

/// Statistics collected during intersect execution.
#[derive(Debug, Clone, Default)]
pub struct IntersectStats {
    /// Total entities received from each input.
    pub total_from_inputs: Vec<usize>,
    /// Number of entities in the intersection.
    pub entities_matched: usize,
    /// Whether execution terminated early (empty intersection).
    pub early_terminated: bool,
    /// Number of batches produced.
    pub batches_produced: usize,
    /// Total execution time.
    pub execution_time: Duration,
}

impl IntersectStats {
    /// Create new stats for given number of inputs.
    pub fn new(input_count: usize) -> Self {
        Self {
            total_from_inputs: vec![0; input_count],
            ..Default::default()
        }
    }

    /// Get total entities processed across all inputs.
    pub fn total_processed(&self) -> usize {
        self.total_from_inputs.iter().sum()
    }

    /// Get selectivity (matched / total from first input).
    pub fn selectivity(&self) -> f64 {
        if self.total_from_inputs.is_empty() || self.total_from_inputs[0] == 0 {
            0.0
        } else {
            self.entities_matched as f64 / self.total_from_inputs[0] as f64
        }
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

    /// Check if exhausted.
    fn is_exhausted(&self) -> bool {
        self.exhausted
    }

    /// Get estimated cardinality from inner executor.
    fn estimated_cardinality(&self) -> Option<usize> {
        self.executor.estimated_cardinality()
    }
}

/// Executor that produces the intersection of two input executors using HashSet.
///
/// This executor builds a hash set from the first input, then probes it with
/// the second input, producing only entities that appear in both.
pub struct IntersectExecutor {
    /// Input executors.
    inputs: Vec<Box<dyn PlanExecutor>>,

    /// Hash set built from first input.
    build_set: Option<HashSet<Uuid>>,

    /// Whether build phase is complete.
    build_complete: bool,

    /// Current probe batch being processed.
    current_probe_batch: Option<EntityBatch>,

    /// Index in current probe batch.
    probe_batch_index: usize,

    /// Output buffer.
    output_buffer: Vec<Uuid>,

    /// Batch size.
    batch_size: usize,

    /// Statistics.
    stats: IntersectStats,

    /// Start time for stats tracking.
    start_time: Instant,
}

impl IntersectExecutor {
    /// Create a new intersect executor with two inputs.
    pub fn new(inputs: Vec<Box<dyn PlanExecutor>>) -> Self {
        let input_count = inputs.len();
        Self {
            inputs,
            build_set: None,
            build_complete: false,
            current_probe_batch: None,
            probe_batch_index: 0,
            output_buffer: Vec::new(),
            batch_size: DEFAULT_BATCH_SIZE,
            stats: IntersectStats::new(input_count),
            start_time: Instant::now(),
        }
    }

    /// Create an intersection of two executors.
    pub fn pair(left: Box<dyn PlanExecutor>, right: Box<dyn PlanExecutor>) -> Self {
        Self::new(vec![left, right])
    }

    /// Set the batch size.
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size;
        self
    }

    /// Get the number of input executors.
    pub fn input_count(&self) -> usize {
        self.inputs.len()
    }

    /// Get intersect statistics.
    pub fn intersect_stats(&self) -> &IntersectStats {
        &self.stats
    }

    /// Check if early termination occurred.
    pub fn early_terminated(&self) -> bool {
        self.stats.early_terminated
    }

    /// Build hash set from first input.
    fn build_hash_set(&mut self) -> QueryResult<()> {
        if self.inputs.is_empty() {
            self.build_set = Some(HashSet::new());
            self.build_complete = true;
            return Ok(());
        }

        let mut set = HashSet::new();

        while let Some(batch) = self.inputs[0].next_batch()? {
            self.stats.total_from_inputs[0] += batch.len();
            set.extend(batch.entity_ids);
        }

        self.build_set = Some(set);
        self.build_complete = true;
        Ok(())
    }

    /// Probe hash set with remaining inputs.
    fn probe_next(&mut self) -> QueryResult<Option<EntityBatch>> {
        let build_set = match &self.build_set {
            Some(set) => set,
            None => return Ok(None),
        };

        if build_set.is_empty() {
            self.stats.early_terminated = true;
            return Ok(None);
        }

        self.output_buffer.clear();

        // For two inputs, probe the second against the first
        if self.inputs.len() >= 2 {
            while self.output_buffer.len() < self.batch_size {
                // Get next batch from probe input if needed
                if self.current_probe_batch.is_none() ||
                   self.probe_batch_index >= self.current_probe_batch.as_ref().map(|b| b.len()).unwrap_or(0)
                {
                    match self.inputs[1].next_batch()? {
                        Some(batch) => {
                            self.stats.total_from_inputs[1] += batch.len();
                            self.current_probe_batch = Some(batch);
                            self.probe_batch_index = 0;
                        }
                        None => break,
                    }
                }

                // Process current batch
                if let Some(ref batch) = self.current_probe_batch {
                    while self.probe_batch_index < batch.len() && self.output_buffer.len() < self.batch_size {
                        let id = batch.entity_ids[self.probe_batch_index];
                        self.probe_batch_index += 1;

                        if build_set.contains(&id) {
                            self.output_buffer.push(id);
                            self.stats.entities_matched += 1;
                        }
                    }
                }
            }
        }

        if self.output_buffer.is_empty() {
            Ok(None)
        } else {
            self.stats.batches_produced += 1;
            Ok(Some(EntityBatch::new(self.output_buffer.clone())))
        }
    }
}

impl PlanExecutor for IntersectExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        // Build phase
        if !self.build_complete {
            self.build_hash_set()?;
        }

        // Probe phase
        let result = self.probe_next();
        self.stats.execution_time = self.start_time.elapsed();
        result
    }

    fn reset(&mut self) -> QueryResult<()> {
        for input in &mut self.inputs {
            input.reset()?;
        }
        self.build_set = None;
        self.build_complete = false;
        self.current_probe_batch = None;
        self.probe_batch_index = 0;
        self.output_buffer.clear();
        self.stats = IntersectStats::new(self.inputs.len());
        self.start_time = Instant::now();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "Intersect(HashProbe)".to_string(),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.total_processed(),
            rows_output: self.stats.entities_matched,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        // Intersection is bounded by smallest input
        self.inputs
            .iter()
            .filter_map(|i| i.estimated_cardinality())
            .min()
    }
}

/// Intersection executor using sorted merge.
///
/// This executor performs a k-way merge on sorted input streams, keeping only
/// entities that appear in all inputs. Requires all inputs to produce sorted output.
pub struct SortedMergeIntersectExecutor {
    /// Input executors (must produce sorted output).
    inputs: Vec<PeekableExecutor>,

    /// Output buffer.
    output_buffer: Vec<Uuid>,

    /// Batch size.
    batch_size: usize,

    /// Statistics.
    stats: IntersectStats,

    /// Start time for stats tracking.
    start_time: Instant,
}

impl SortedMergeIntersectExecutor {
    /// Create a new sorted merge intersect executor.
    pub fn new(inputs: Vec<Box<dyn PlanExecutor>>, batch_size: usize) -> Self {
        let input_count = inputs.len();
        Self {
            inputs: inputs.into_iter().map(PeekableExecutor::new).collect(),
            output_buffer: Vec::with_capacity(batch_size),
            batch_size,
            stats: IntersectStats::new(input_count),
            start_time: Instant::now(),
        }
    }

    /// Create with default batch size.
    pub fn with_default_batch_size(inputs: Vec<Box<dyn PlanExecutor>>) -> Self {
        Self::new(inputs, DEFAULT_BATCH_SIZE)
    }

    /// Get intersect statistics.
    pub fn intersect_stats(&self) -> &IntersectStats {
        &self.stats
    }

    /// Find the maximum current value across all inputs.
    /// Returns None if any input is exhausted.
    fn find_max_current(&mut self) -> QueryResult<Option<Uuid>> {
        let mut max_id: Option<Uuid> = None;

        for input in self.inputs.iter_mut() {
            match input.peek()? {
                Some(id) => {
                    max_id = Some(match max_id {
                        Some(current_max) if id > current_max => id,
                        Some(current_max) => current_max,
                        None => id,
                    });
                }
                None => {
                    // One input exhausted = no more matches possible
                    self.stats.early_terminated = true;
                    return Ok(None);
                }
            }
        }

        Ok(max_id)
    }

    /// Check if all inputs have the same current value.
    fn all_equal(&mut self, target: Uuid) -> QueryResult<bool> {
        for input in &mut self.inputs {
            match input.peek()? {
                Some(id) if id == target => continue,
                _ => return Ok(false),
            }
        }
        Ok(true)
    }

    /// Advance all inputs with value less than target.
    fn advance_to(&mut self, target: Uuid) -> QueryResult<()> {
        for (i, input) in self.inputs.iter_mut().enumerate() {
            while let Some(id) = input.peek()? {
                if id < target {
                    self.stats.total_from_inputs[i] += 1;
                    input.advance();
                } else {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Advance all inputs past the current matching value.
    fn advance_all(&mut self, value: Uuid) -> QueryResult<()> {
        for (i, input) in self.inputs.iter_mut().enumerate() {
            if let Some(id) = input.peek()? {
                if id == value {
                    self.stats.total_from_inputs[i] += 1;
                    input.advance();
                }
            }
        }
        Ok(())
    }
}

impl PlanExecutor for SortedMergeIntersectExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        self.output_buffer.clear();

        // Handle empty inputs
        if self.inputs.is_empty() {
            return Ok(None);
        }

        // Single input = just pass through
        if self.inputs.len() == 1 {
            match self.inputs[0].peek()? {
                Some(_) => {
                    while self.output_buffer.len() < self.batch_size {
                        match self.inputs[0].peek()? {
                            Some(id) => {
                                self.output_buffer.push(id);
                                self.stats.total_from_inputs[0] += 1;
                                self.stats.entities_matched += 1;
                                self.inputs[0].advance();
                            }
                            None => break,
                        }
                    }
                }
                None => return Ok(None),
            }
        } else {
            while self.output_buffer.len() < self.batch_size {
                // Find maximum value across all inputs
                let max_id = match self.find_max_current()? {
                    Some(id) => id,
                    None => break, // One input exhausted
                };

                // Advance all inputs to at least max_id
                self.advance_to(max_id)?;

                // Check if any input was exhausted during advance
                let any_exhausted = self.inputs.iter().any(|i| i.is_exhausted());
                if any_exhausted {
                    self.stats.early_terminated = true;
                    break;
                }

                // Check if all inputs now have max_id
                if self.all_equal(max_id)? {
                    self.output_buffer.push(max_id);
                    self.stats.entities_matched += 1;
                    self.advance_all(max_id)?;
                }
            }
        }

        self.stats.execution_time = self.start_time.elapsed();

        if self.output_buffer.is_empty() {
            Ok(None)
        } else {
            self.stats.batches_produced += 1;
            Ok(Some(EntityBatch::new(self.output_buffer.clone())))
        }
    }

    fn reset(&mut self) -> QueryResult<()> {
        for input in &mut self.inputs {
            input.reset()?;
        }
        self.output_buffer.clear();
        self.stats = IntersectStats::new(self.inputs.len());
        self.start_time = Instant::now();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "Intersect(SortedMerge)".to_string(),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.total_processed(),
            rows_output: self.stats.entities_matched,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.inputs
            .iter()
            .filter_map(|i| i.estimated_cardinality())
            .min()
    }
}

/// Multi-way intersection executor for more than two inputs.
///
/// This executor sorts inputs by estimated cardinality, then iteratively
/// intersects each input with the working set. Early termination occurs
/// if the working set becomes empty.
pub struct MultiWayIntersectExecutor {
    /// Executors sorted by estimated cardinality.
    sorted_inputs: Vec<Box<dyn PlanExecutor>>,

    /// Current working set (intersection so far).
    working_set: HashSet<Uuid>,

    /// Current input being processed.
    current_input: usize,

    /// Whether intersection is computed.
    computed: bool,

    /// Batch size.
    batch_size: usize,

    /// Result iterator.
    result_iter: Option<std::vec::IntoIter<Uuid>>,

    /// Statistics.
    stats: IntersectStats,

    /// Start time for stats tracking.
    start_time: Instant,
}

impl MultiWayIntersectExecutor {
    /// Create a new multi-way intersect executor.
    pub fn new(mut inputs: Vec<Box<dyn PlanExecutor>>) -> Self {
        // Sort by estimated cardinality (smallest first)
        inputs.sort_by_key(|e| e.estimated_cardinality().unwrap_or(usize::MAX));

        let input_count = inputs.len();

        Self {
            sorted_inputs: inputs,
            working_set: HashSet::new(),
            current_input: 0,
            computed: false,
            batch_size: DEFAULT_BATCH_SIZE,
            result_iter: None,
            stats: IntersectStats::new(input_count),
            start_time: Instant::now(),
        }
    }

    /// Set the batch size.
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size;
        self
    }

    /// Get intersect statistics.
    pub fn intersect_stats(&self) -> &IntersectStats {
        &self.stats
    }

    /// Build initial set from first (smallest) input.
    fn initialize(&mut self) -> QueryResult<()> {
        if self.sorted_inputs.is_empty() {
            return Ok(());
        }

        while let Some(batch) = self.sorted_inputs[0].next_batch()? {
            self.stats.total_from_inputs[0] += batch.len();
            self.working_set.extend(batch.entity_ids);
        }

        self.current_input = 1;
        Ok(())
    }

    /// Intersect working set with next input.
    fn intersect_next(&mut self) -> QueryResult<bool> {
        if self.current_input >= self.sorted_inputs.len() {
            return Ok(true); // All inputs processed
        }

        if self.working_set.is_empty() {
            self.stats.early_terminated = true;
            return Ok(true); // Early termination
        }

        let mut new_working_set = HashSet::new();

        while let Some(batch) = self.sorted_inputs[self.current_input].next_batch()? {
            self.stats.total_from_inputs[self.current_input] += batch.len();

            for id in batch.entity_ids {
                if self.working_set.contains(&id) {
                    new_working_set.insert(id);
                }
            }
        }

        self.working_set = new_working_set;
        self.current_input += 1;

        // Early termination check
        if self.working_set.is_empty() {
            self.stats.early_terminated = true;
            return Ok(true);
        }

        Ok(self.current_input >= self.sorted_inputs.len())
    }

    /// Compute full intersection.
    fn compute_intersection(&mut self) -> QueryResult<()> {
        self.initialize()?;

        while !self.intersect_next()? {}

        self.stats.entities_matched = self.working_set.len();
        let result: Vec<Uuid> = self.working_set.drain().collect();
        self.result_iter = Some(result.into_iter());
        self.computed = true;
        Ok(())
    }
}

impl PlanExecutor for MultiWayIntersectExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        // Compute intersection on first call
        if !self.computed {
            self.compute_intersection()?;
        }

        self.stats.execution_time = self.start_time.elapsed();

        let iter = match self.result_iter.as_mut() {
            Some(iter) => iter,
            None => return Ok(None),
        };

        let batch: Vec<Uuid> = iter.take(self.batch_size).collect();

        if batch.is_empty() {
            Ok(None)
        } else {
            self.stats.batches_produced += 1;
            Ok(Some(EntityBatch::new(batch)))
        }
    }

    fn reset(&mut self) -> QueryResult<()> {
        for input in &mut self.sorted_inputs {
            input.reset()?;
        }
        self.working_set.clear();
        self.current_input = 0;
        self.computed = false;
        self.result_iter = None;
        self.stats = IntersectStats::new(self.sorted_inputs.len());
        self.start_time = Instant::now();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "Intersect(MultiWay)".to_string(),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.total_processed(),
            rows_output: self.stats.entities_matched,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.sorted_inputs
            .iter()
            .filter_map(|i| i.estimated_cardinality())
            .min()
    }
}

/// Builder for constructing intersect executors with different strategies.
pub struct IntersectBuilder {
    inputs: Vec<Box<dyn PlanExecutor>>,
    strategy: IntersectionStrategy,
    batch_size: usize,
}

impl IntersectBuilder {
    /// Create a new intersect builder.
    pub fn new() -> Self {
        Self {
            inputs: Vec::new(),
            strategy: IntersectionStrategy::HashProbe,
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

    /// Use hash probe strategy (default).
    pub fn hash_probe(mut self) -> Self {
        self.strategy = IntersectionStrategy::HashProbe;
        self
    }

    /// Use sorted merge strategy.
    ///
    /// Requires all inputs to produce sorted output.
    pub fn sorted_merge(mut self) -> Self {
        self.strategy = IntersectionStrategy::SortedMerge;
        self
    }

    /// Set the batch size.
    pub fn batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }

    /// Get the current intersection strategy.
    pub fn strategy(&self) -> IntersectionStrategy {
        self.strategy
    }

    /// Build the intersect executor.
    pub fn build(self) -> QueryResult<Box<dyn PlanExecutor>> {
        if self.inputs.is_empty() {
            return Err(QueryError::InvalidPlan("Intersect requires at least one input".into()));
        }

        Ok(match self.strategy {
            IntersectionStrategy::HashProbe => {
                if self.inputs.len() > 2 {
                    Box::new(MultiWayIntersectExecutor::new(self.inputs).with_batch_size(self.batch_size))
                } else {
                    Box::new(IntersectExecutor::new(self.inputs).with_batch_size(self.batch_size))
                }
            }
            IntersectionStrategy::SortedMerge => {
                Box::new(SortedMergeIntersectExecutor::new(self.inputs, self.batch_size))
            }
        })
    }
}

impl Default for IntersectBuilder {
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
    // IntersectStats tests
    // ========================================================================

    #[test]
    fn test_intersect_stats_default() {
        let stats = IntersectStats::new(2);
        assert_eq!(stats.total_from_inputs.len(), 2);
        assert_eq!(stats.entities_matched, 0);
        assert!(!stats.early_terminated);
        assert_eq!(stats.total_processed(), 0);
    }

    #[test]
    fn test_intersect_stats_selectivity() {
        let mut stats = IntersectStats::new(2);
        stats.total_from_inputs[0] = 100;
        stats.total_from_inputs[1] = 50;
        stats.entities_matched = 25;
        assert!((stats.selectivity() - 0.25).abs() < 0.001);
    }

    #[test]
    fn test_intersect_stats_total_processed() {
        let mut stats = IntersectStats::new(3);
        stats.total_from_inputs[0] = 10;
        stats.total_from_inputs[1] = 20;
        stats.total_from_inputs[2] = 30;
        assert_eq!(stats.total_processed(), 60);
    }

    // ========================================================================
    // IntersectExecutor tests
    // ========================================================================

    #[test]
    fn test_intersect_executor_empty_inputs() {
        let mut executor = IntersectExecutor::new(vec![]);
        assert!(executor.next_batch().unwrap().is_none());
    }

    #[test]
    fn test_intersect_executor_single_input() {
        let ids = make_ids(0, 10);
        let input = Box::new(VecExecutor::new(ids.clone(), 5));
        let mut executor = IntersectExecutor::new(vec![input]);

        // With single input, intersection is empty (no second input to probe)
        let results = executor.collect_all().unwrap();
        assert!(results.is_empty());
    }

    #[test]
    fn test_intersect_executor_complete_overlap() {
        let ids = make_ids(0, 5);

        let input1 = Box::new(VecExecutor::new(ids.clone(), 3));
        let input2 = Box::new(VecExecutor::new(ids.clone(), 3));

        let mut executor = IntersectExecutor::pair(input1, input2);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_intersect_executor_partial_overlap() {
        let ids1 = make_ids(0, 5);  // 0, 1, 2, 3, 4
        let ids2 = make_ids(3, 5);  // 3, 4, 5, 6, 7

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = IntersectExecutor::pair(input1, input2);
        let results = executor.collect_all().unwrap();

        // Intersection is 3, 4
        assert_eq!(results.len(), 2);

        let result_set: HashSet<_> = results.into_iter().collect();
        assert!(result_set.contains(&Uuid::from_u128(3)));
        assert!(result_set.contains(&Uuid::from_u128(4)));
    }

    #[test]
    fn test_intersect_executor_no_overlap() {
        let ids1 = make_ids(0, 5);   // 0, 1, 2, 3, 4
        let ids2 = make_ids(10, 5);  // 10, 11, 12, 13, 14

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = IntersectExecutor::pair(input1, input2);
        let results = executor.collect_all().unwrap();

        assert!(results.is_empty());
    }

    #[test]
    fn test_intersect_executor_first_empty() {
        let ids = make_ids(0, 5);

        let input1 = Box::new(VecExecutor::new(vec![], 3));
        let input2 = Box::new(VecExecutor::new(ids, 3));

        let mut executor = IntersectExecutor::pair(input1, input2);
        let results = executor.collect_all().unwrap();

        assert!(results.is_empty());
        assert!(executor.early_terminated());
    }

    #[test]
    fn test_intersect_executor_second_empty() {
        let ids = make_ids(0, 5);

        let input1 = Box::new(VecExecutor::new(ids, 3));
        let input2 = Box::new(VecExecutor::new(vec![], 3));

        let mut executor = IntersectExecutor::pair(input1, input2);
        let results = executor.collect_all().unwrap();

        assert!(results.is_empty());
    }

    #[test]
    fn test_intersect_executor_reset() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(3, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = IntersectExecutor::pair(input1, input2);

        let count1 = executor.collect_all().unwrap().len();
        executor.reset().unwrap();
        let count2 = executor.collect_all().unwrap().len();

        assert_eq!(count1, count2);
        assert_eq!(count1, 2);
    }

    #[test]
    fn test_intersect_executor_stats() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(3, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 10));
        let input2 = Box::new(VecExecutor::new(ids2, 10));

        let mut executor = IntersectExecutor::pair(input1, input2);
        executor.collect_all().unwrap();

        let stats = executor.stats();
        assert!(stats.node_type.contains("Intersect"));
        assert_eq!(stats.rows_output, 2);
    }

    #[test]
    fn test_intersect_executor_estimated_cardinality() {
        let ids1 = make_ids(0, 10);
        let ids2 = make_ids(0, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 5));
        let input2 = Box::new(VecExecutor::new(ids2, 5));

        let executor = IntersectExecutor::pair(input1, input2);

        // Bounded by smaller input
        assert_eq!(executor.estimated_cardinality(), Some(5));
    }

    // ========================================================================
    // SortedMergeIntersectExecutor tests
    // ========================================================================

    #[test]
    fn test_sorted_merge_empty_inputs() {
        let mut executor = SortedMergeIntersectExecutor::new(vec![], 100);
        assert!(executor.next_batch().unwrap().is_none());
    }

    #[test]
    fn test_sorted_merge_single_input() {
        let ids = make_ids(0, 10);
        let input = Box::new(VecExecutor::new(ids.clone(), 5));
        let mut executor = SortedMergeIntersectExecutor::new(vec![input], 100);

        let results = executor.collect_all().unwrap();
        assert_eq!(results.len(), 10);
    }

    #[test]
    fn test_sorted_merge_complete_overlap() {
        let ids = make_ids(0, 5);

        let input1 = Box::new(VecExecutor::new(ids.clone(), 3));
        let input2 = Box::new(VecExecutor::new(ids.clone(), 3));

        let mut executor = SortedMergeIntersectExecutor::new(vec![input1, input2], 100);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_sorted_merge_partial_overlap() {
        let ids1 = make_ids(0, 5);  // 0, 1, 2, 3, 4
        let ids2 = make_ids(3, 5);  // 3, 4, 5, 6, 7

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = SortedMergeIntersectExecutor::new(vec![input1, input2], 100);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_sorted_merge_no_overlap() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(10, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = SortedMergeIntersectExecutor::new(vec![input1, input2], 100);
        let results = executor.collect_all().unwrap();

        assert!(results.is_empty());
    }

    #[test]
    fn test_sorted_merge_interleaved() {
        // Even: 0, 2, 4, 6, 8
        let ids1: Vec<Uuid> = (0..5).map(|i| Uuid::from_u128(i * 2)).collect();
        // All: 0, 1, 2, 3, 4, 5, 6, 7, 8, 9
        let ids2: Vec<Uuid> = (0..10).map(|i| Uuid::from_u128(i)).collect();

        let input1 = Box::new(VecExecutor::new(ids1.clone(), 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = SortedMergeIntersectExecutor::new(vec![input1, input2], 100);
        let results = executor.collect_all().unwrap();

        // Intersection is even numbers: 0, 2, 4, 6, 8
        assert_eq!(results.len(), 5);
        assert_eq!(results, ids1);
    }

    #[test]
    fn test_sorted_merge_three_inputs() {
        let ids1 = make_ids(0, 10);  // 0-9
        let ids2 = make_ids(5, 10);  // 5-14
        let ids3 = make_ids(7, 10);  // 7-16

        let input1 = Box::new(VecExecutor::new(ids1, 5));
        let input2 = Box::new(VecExecutor::new(ids2, 5));
        let input3 = Box::new(VecExecutor::new(ids3, 5));

        let mut executor = SortedMergeIntersectExecutor::new(vec![input1, input2, input3], 100);
        let results = executor.collect_all().unwrap();

        // Intersection is 7, 8, 9
        assert_eq!(results.len(), 3);
    }

    #[test]
    fn test_sorted_merge_reset() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(3, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = SortedMergeIntersectExecutor::new(vec![input1, input2], 100);

        let count1 = executor.collect_all().unwrap().len();
        executor.reset().unwrap();
        let count2 = executor.collect_all().unwrap().len();

        assert_eq!(count1, count2);
    }

    #[test]
    fn test_sorted_merge_batch_boundary() {
        let ids1 = make_ids(0, 20);
        let ids2 = make_ids(0, 20);

        let input1 = Box::new(VecExecutor::new(ids1, 5));
        let input2 = Box::new(VecExecutor::new(ids2, 5));

        let mut executor = SortedMergeIntersectExecutor::new(vec![input1, input2], 3);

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

    // ========================================================================
    // MultiWayIntersectExecutor tests
    // ========================================================================

    #[test]
    fn test_multiway_empty_inputs() {
        let mut executor = MultiWayIntersectExecutor::new(vec![]);
        assert!(executor.next_batch().unwrap().is_none());
    }

    #[test]
    fn test_multiway_single_input() {
        let ids = make_ids(0, 5);
        let input = Box::new(VecExecutor::new(ids.clone(), 3));
        let mut executor = MultiWayIntersectExecutor::new(vec![input]);

        let results = executor.collect_all().unwrap();
        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_multiway_two_inputs() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(3, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = MultiWayIntersectExecutor::new(vec![input1, input2]);
        let results = executor.collect_all().unwrap();

        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_multiway_three_inputs() {
        let ids1 = make_ids(0, 10);  // 0-9
        let ids2 = make_ids(5, 10);  // 5-14
        let ids3 = make_ids(7, 10);  // 7-16

        let input1 = Box::new(VecExecutor::new(ids1, 5));
        let input2 = Box::new(VecExecutor::new(ids2, 5));
        let input3 = Box::new(VecExecutor::new(ids3, 5));

        let mut executor = MultiWayIntersectExecutor::new(vec![input1, input2, input3]);
        let results = executor.collect_all().unwrap();

        // Intersection is 7, 8, 9
        assert_eq!(results.len(), 3);
    }

    #[test]
    fn test_multiway_early_termination() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(10, 5);  // No overlap with ids1
        let ids3 = make_ids(0, 100); // Large input, but irrelevant

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));
        let input3 = Box::new(VecExecutor::new(ids3, 10));

        let mut executor = MultiWayIntersectExecutor::new(vec![input1, input2, input3]);
        let results = executor.collect_all().unwrap();

        assert!(results.is_empty());

        let stats = executor.intersect_stats();
        assert!(stats.early_terminated);
    }

    #[test]
    fn test_multiway_reset() {
        let ids1 = make_ids(0, 10);
        let ids2 = make_ids(5, 10);
        let ids3 = make_ids(7, 10);

        let input1 = Box::new(VecExecutor::new(ids1, 5));
        let input2 = Box::new(VecExecutor::new(ids2, 5));
        let input3 = Box::new(VecExecutor::new(ids3, 5));

        let mut executor = MultiWayIntersectExecutor::new(vec![input1, input2, input3]);

        let count1 = executor.collect_all().unwrap().len();
        executor.reset().unwrap();
        let count2 = executor.collect_all().unwrap().len();

        assert_eq!(count1, count2);
        assert_eq!(count1, 3);
    }

    // ========================================================================
    // IntersectBuilder tests
    // ========================================================================

    #[test]
    fn test_builder_default_strategy() {
        let builder = IntersectBuilder::new();
        assert_eq!(builder.strategy(), IntersectionStrategy::HashProbe);
    }

    #[test]
    fn test_builder_no_inputs() {
        let result = IntersectBuilder::new().build();
        assert!(result.is_err());
    }

    #[test]
    fn test_builder_single_input() {
        let ids = make_ids(0, 5);
        let input = Box::new(VecExecutor::new(ids, 3));

        let executor = IntersectBuilder::new()
            .add_input(input)
            .build()
            .unwrap();

        let results = collect_boxed(executor);
        // Single input with hash probe = empty (no second to probe)
        // But builder uses MultiWay for >2, and hash probe for 2
        // With 1 input, it uses IntersectExecutor which returns empty
        assert!(results.is_empty());
    }

    #[test]
    fn test_builder_two_inputs_hash_probe() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(3, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let executor = IntersectBuilder::new()
            .add_input(input1)
            .add_input(input2)
            .hash_probe()
            .build()
            .unwrap();

        let results = collect_boxed(executor);
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_builder_two_inputs_sorted_merge() {
        let ids1 = make_ids(0, 5);
        let ids2 = make_ids(3, 5);

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let executor = IntersectBuilder::new()
            .add_input(input1)
            .add_input(input2)
            .sorted_merge()
            .build()
            .unwrap();

        let results = collect_boxed(executor);
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_builder_three_inputs_uses_multiway() {
        let ids1 = make_ids(0, 10);
        let ids2 = make_ids(5, 10);
        let ids3 = make_ids(7, 10);

        let input1 = Box::new(VecExecutor::new(ids1, 5));
        let input2 = Box::new(VecExecutor::new(ids2, 5));
        let input3 = Box::new(VecExecutor::new(ids3, 5));

        let executor = IntersectBuilder::new()
            .add_input(input1)
            .add_input(input2)
            .add_input(input3)
            .hash_probe()
            .build()
            .unwrap();

        let results = collect_boxed(executor);
        assert_eq!(results.len(), 3);
    }

    #[test]
    fn test_builder_add_inputs() {
        let ids1 = make_ids(0, 10);
        let ids2 = make_ids(5, 10);
        let ids3 = make_ids(7, 10);

        let inputs: Vec<Box<dyn PlanExecutor>> = vec![
            Box::new(VecExecutor::new(ids1, 5)),
            Box::new(VecExecutor::new(ids2, 5)),
            Box::new(VecExecutor::new(ids3, 5)),
        ];

        let executor = IntersectBuilder::new()
            .add_inputs(inputs)
            .build()
            .unwrap();

        let results = collect_boxed(executor);
        assert_eq!(results.len(), 3);
    }

    #[test]
    fn test_builder_batch_size() {
        let ids1 = make_ids(0, 20);
        let ids2 = make_ids(0, 20);

        let input1 = Box::new(VecExecutor::new(ids1, 5));
        let input2 = Box::new(VecExecutor::new(ids2, 5));

        let mut executor = IntersectBuilder::new()
            .add_input(input1)
            .add_input(input2)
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
    fn test_intersect_large_first_small_second() {
        let ids1 = make_ids(0, 1000);
        let ids2 = make_ids(500, 10);  // Only 10 elements

        let input1 = Box::new(VecExecutor::new(ids1, 100));
        let input2 = Box::new(VecExecutor::new(ids2, 10));

        let mut executor = IntersectExecutor::pair(input1, input2);
        let results = executor.collect_all().unwrap();

        // Intersection is 500-509
        assert_eq!(results.len(), 10);
    }

    #[test]
    fn test_intersect_small_first_large_second() {
        let ids1 = make_ids(500, 10);  // Only 10 elements
        let ids2 = make_ids(0, 1000);

        let input1 = Box::new(VecExecutor::new(ids1, 10));
        let input2 = Box::new(VecExecutor::new(ids2, 100));

        let mut executor = IntersectExecutor::pair(input1, input2);
        let results = executor.collect_all().unwrap();

        // Intersection is 500-509
        assert_eq!(results.len(), 10);
    }

    #[test]
    fn test_sorted_merge_early_termination() {
        let ids1 = make_ids(0, 5);   // 0-4
        let ids2 = make_ids(10, 5);  // 10-14, no overlap

        let input1 = Box::new(VecExecutor::new(ids1, 3));
        let input2 = Box::new(VecExecutor::new(ids2, 3));

        let mut executor = SortedMergeIntersectExecutor::new(vec![input1, input2], 100);
        let results = executor.collect_all().unwrap();

        assert!(results.is_empty());

        let stats = executor.intersect_stats();
        assert!(stats.early_terminated);
    }
}
