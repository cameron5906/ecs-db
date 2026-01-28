# TICKET-10-007: Intersect Executor

## Overview

Implement the `IntersectExecutor` that computes the intersection of results from multiple input executors, producing only entities that appear in all inputs. This is essential for AND queries and enables early termination optimization when any input is exhausted.

## Goals

- Compute set intersection across multiple inputs
- Implement early termination when any input exhausted
- Support both hash-based and sorted merge strategies
- Optimize for inputs with vastly different cardinalities
- Minimize memory usage through streaming where possible

## Technical Design

### IntersectExecutor Structure

```rust
use std::collections::HashSet;
use std::sync::Arc;

/// Executor that produces the intersection of multiple input executors
pub struct IntersectExecutor {
    /// Input executors
    inputs: Vec<Box<dyn PlanExecutor>>,

    /// Intersection strategy
    strategy: IntersectionStrategy,

    /// Batch size for output
    batch_size: usize,

    /// Statistics
    stats: IntersectStats,
}

#[derive(Debug, Clone, Copy)]
pub enum IntersectionStrategy {
    /// Build hash set from smallest input, probe with others
    HashProbe,

    /// Merge sorted inputs
    SortedMerge,

    /// Use bitmap intersection (when bitmap indexes available)
    BitmapIntersection,
}

#[derive(Debug, Default)]
struct IntersectStats {
    total_from_inputs: Vec<usize>,
    entities_matched: usize,
    early_terminated: bool,
    batches_produced: usize,
    execution_time: Duration,
}

impl IntersectExecutor {
    pub fn new(inputs: Vec<Box<dyn PlanExecutor>>) -> Self {
        let input_count = inputs.len();
        Self {
            inputs,
            strategy: IntersectionStrategy::HashProbe,
            batch_size: DEFAULT_BATCH_SIZE,
            stats: IntersectStats {
                total_from_inputs: vec![0; input_count],
                ..Default::default()
            },
        }
    }

    pub fn with_strategy(mut self, strategy: IntersectionStrategy) -> Self {
        self.strategy = strategy;
        self
    }

    pub fn with_sorted_inputs(mut self) -> Self {
        self.strategy = IntersectionStrategy::SortedMerge;
        self
    }
}
```

### Hash Probe Intersection

```rust
/// Intersection using hash set build and probe
pub struct HashProbeIntersectExecutor {
    /// Input executors (first is build, rest are probes)
    inputs: Vec<Box<dyn PlanExecutor>>,

    /// Hash set built from smallest input
    build_set: Option<HashSet<EntityId>>,

    /// Index of the build input
    build_input_index: usize,

    /// Current probe input index
    probe_input_index: usize,

    /// Batch size
    batch_size: usize,

    /// Whether build phase is complete
    build_complete: bool,

    /// Statistics
    stats: IntersectStats,
}

impl HashProbeIntersectExecutor {
    pub fn new(inputs: Vec<Box<dyn PlanExecutor>>) -> Self {
        // Find input with smallest estimated cardinality
        let build_input_index = inputs
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| e.estimated_cardinality().unwrap_or(usize::MAX))
            .map(|(i, _)| i)
            .unwrap_or(0);

        let input_count = inputs.len();

        Self {
            inputs,
            build_set: None,
            build_input_index,
            probe_input_index: 0,
            batch_size: DEFAULT_BATCH_SIZE,
            build_complete: false,
            stats: IntersectStats {
                total_from_inputs: vec![0; input_count],
                ..Default::default()
            },
        }
    }

    /// Build hash set from the smallest input
    fn build_hash_set(&mut self) -> ExecutorResult<()> {
        let mut set = HashSet::new();

        while let Some(batch) = self.inputs[self.build_input_index].next_batch()? {
            self.stats.total_from_inputs[self.build_input_index] += batch.len();
            set.extend(batch.entity_ids);
        }

        self.build_set = Some(set);
        self.build_complete = true;

        // Skip build input during probe phase
        if self.probe_input_index == self.build_input_index {
            self.probe_input_index += 1;
        }

        Ok(())
    }

    /// Probe remaining inputs against the hash set
    fn probe_next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        let build_set = self.build_set.as_ref().unwrap();

        if build_set.is_empty() {
            self.stats.early_terminated = true;
            return Ok(None);
        }

        while self.probe_input_index < self.inputs.len() {
            // Skip build input
            if self.probe_input_index == self.build_input_index {
                self.probe_input_index += 1;
                continue;
            }

            match self.inputs[self.probe_input_index].next_batch()? {
                Some(batch) => {
                    self.stats.total_from_inputs[self.probe_input_index] += batch.len();

                    let matched: Vec<EntityId> = batch
                        .entity_ids
                        .into_iter()
                        .filter(|id| build_set.contains(id))
                        .collect();

                    if !matched.is_empty() {
                        return Ok(Some(EntityBatch::new(matched)));
                    }
                }
                None => {
                    self.probe_input_index += 1;
                }
            }
        }

        Ok(None)
    }
}

impl PlanExecutor for HashProbeIntersectExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        let start = Instant::now();

        // Build phase
        if !self.build_complete {
            self.build_hash_set()?;
        }

        // Probe phase
        let result = self.probe_next_batch();

        self.stats.execution_time += start.elapsed();
        result
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        for input in &mut self.inputs {
            input.reset()?;
        }
        self.build_set = None;
        self.build_complete = false;
        self.probe_input_index = 0;
        self.stats = IntersectStats {
            total_from_inputs: vec![0; self.inputs.len()],
            ..Default::default()
        };
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "HashProbeIntersect".to_string(),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.total_from_inputs.iter().sum(),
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
```

### Sorted Merge Intersection

```rust
/// Intersection using sorted merge (all inputs must be sorted)
pub struct SortedMergeIntersectExecutor {
    /// Input executors producing sorted output
    inputs: Vec<PeekableExecutor>,

    /// Output buffer
    output_buffer: Vec<EntityId>,

    /// Batch size
    batch_size: usize,

    /// Statistics
    stats: IntersectStats,
}

impl SortedMergeIntersectExecutor {
    pub fn new(inputs: Vec<Box<dyn PlanExecutor>>, batch_size: usize) -> Self {
        let input_count = inputs.len();
        Self {
            inputs: inputs.into_iter().map(PeekableExecutor::new).collect(),
            output_buffer: Vec::with_capacity(batch_size),
            batch_size,
            stats: IntersectStats {
                total_from_inputs: vec![0; input_count],
                ..Default::default()
            },
        }
    }

    /// Find the maximum current value across all inputs
    fn find_max_current(&mut self) -> ExecutorResult<Option<EntityId>> {
        let mut max_id: Option<EntityId> = None;

        for input in &mut self.inputs {
            match input.peek()? {
                Some(id) => {
                    max_id = Some(match max_id {
                        Some(current_max) if id > current_max => id,
                        Some(current_max) => current_max,
                        None => id,
                    });
                }
                None => return Ok(None), // One input exhausted = no more matches
            }
        }

        Ok(max_id)
    }

    /// Check if all inputs have the same current value
    fn all_equal(&mut self, target: EntityId) -> ExecutorResult<bool> {
        for input in &mut self.inputs {
            match input.peek()? {
                Some(id) if id == target => continue,
                _ => return Ok(false),
            }
        }
        Ok(true)
    }

    /// Advance all inputs with value less than target
    fn advance_to(&mut self, target: EntityId) -> ExecutorResult<()> {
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

    /// Advance all inputs past the current matching value
    fn advance_all(&mut self, value: EntityId) -> ExecutorResult<()> {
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
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        self.output_buffer.clear();

        while self.output_buffer.len() < self.batch_size {
            // Find maximum value
            let max_id = match self.find_max_current()? {
                Some(id) => id,
                None => {
                    self.stats.early_terminated = true;
                    break;
                }
            };

            // Advance all inputs to at least max_id
            self.advance_to(max_id)?;

            // Check if all inputs now have max_id
            if self.all_equal(max_id)? {
                self.output_buffer.push(max_id);
                self.stats.entities_matched += 1;
                self.advance_all(max_id)?;
            }
        }

        if self.output_buffer.is_empty() {
            Ok(None)
        } else {
            self.stats.batches_produced += 1;
            Ok(Some(EntityBatch::new(self.output_buffer.clone())))
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        for input in &mut self.inputs {
            input.executor.reset()?;
            input.current_batch = None;
            input.batch_index = 0;
            input.exhausted = false;
        }
        self.output_buffer.clear();
        self.stats = IntersectStats {
            total_from_inputs: vec![0; self.inputs.len()],
            ..Default::default()
        };
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "SortedMergeIntersect".to_string(),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.total_from_inputs.iter().sum(),
            rows_output: self.stats.entities_matched,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.inputs
            .iter()
            .filter_map(|i| i.executor.estimated_cardinality())
            .min()
    }
}
```

### Multi-Way Intersection

```rust
/// Efficient multi-way intersection with adaptive strategy
pub struct MultiWayIntersectExecutor {
    /// Executors sorted by estimated cardinality
    sorted_inputs: Vec<Box<dyn PlanExecutor>>,

    /// Current working set (intersection so far)
    working_set: HashSet<EntityId>,

    /// Current input being processed
    current_input: usize,

    /// Batch size
    batch_size: usize,

    /// Result iterator
    result_iter: Option<std::vec::IntoIter<EntityId>>,

    /// Statistics
    stats: IntersectStats,
}

impl MultiWayIntersectExecutor {
    pub fn new(mut inputs: Vec<Box<dyn PlanExecutor>>) -> Self {
        // Sort by estimated cardinality (smallest first)
        inputs.sort_by_key(|e| e.estimated_cardinality().unwrap_or(usize::MAX));

        let input_count = inputs.len();

        Self {
            sorted_inputs: inputs,
            working_set: HashSet::new(),
            current_input: 0,
            batch_size: DEFAULT_BATCH_SIZE,
            result_iter: None,
            stats: IntersectStats {
                total_from_inputs: vec![0; input_count],
                ..Default::default()
            },
        }
    }

    /// Build initial set from first (smallest) input
    fn initialize(&mut self) -> ExecutorResult<()> {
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

    /// Intersect working set with next input
    fn intersect_next(&mut self) -> ExecutorResult<bool> {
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

    /// Compute full intersection
    fn compute_intersection(&mut self) -> ExecutorResult<()> {
        self.initialize()?;

        while !self.intersect_next()? {}

        self.stats.entities_matched = self.working_set.len();
        self.result_iter = Some(self.working_set.drain().collect::<Vec<_>>().into_iter());
        Ok(())
    }
}

impl PlanExecutor for MultiWayIntersectExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        // Compute intersection on first call
        if self.result_iter.is_none() {
            self.compute_intersection()?;
        }

        let iter = self.result_iter.as_mut().unwrap();
        let batch: Vec<EntityId> = iter.take(self.batch_size).collect();

        if batch.is_empty() {
            Ok(None)
        } else {
            self.stats.batches_produced += 1;
            Ok(Some(EntityBatch::new(batch)))
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        for input in &mut self.sorted_inputs {
            input.reset()?;
        }
        self.working_set.clear();
        self.current_input = 0;
        self.result_iter = None;
        self.stats = IntersectStats {
            total_from_inputs: vec![0; self.sorted_inputs.len()],
            ..Default::default()
        };
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "MultiWayIntersect".to_string(),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.total_from_inputs.iter().sum(),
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
```

### Bitmap Intersection

```rust
/// Intersection using bitmap operations
pub struct BitmapIntersectExecutor {
    /// Bitmaps from each input (pre-computed)
    bitmaps: Vec<RoaringBitmap>,

    /// Result bitmap
    result: Option<RoaringBitmap>,

    /// Result iterator
    result_iter: Option<roaring::bitmap::IntoIter>,

    /// Batch size
    batch_size: usize,

    /// Statistics
    stats: IntersectStats,
}

impl BitmapIntersectExecutor {
    pub fn from_bitmaps(bitmaps: Vec<RoaringBitmap>, batch_size: usize) -> Self {
        Self {
            bitmaps,
            result: None,
            result_iter: None,
            batch_size,
            stats: IntersectStats::default(),
        }
    }

    fn compute_intersection(&mut self) {
        if self.bitmaps.is_empty() {
            self.result = Some(RoaringBitmap::new());
            return;
        }

        // Sort by cardinality for optimal intersection order
        self.bitmaps.sort_by_key(|b| b.len());

        let mut result = self.bitmaps[0].clone();

        for bitmap in &self.bitmaps[1..] {
            result &= bitmap;

            // Early termination
            if result.is_empty() {
                break;
            }
        }

        self.stats.entities_matched = result.len() as usize;
        self.result = Some(result);
    }
}

impl PlanExecutor for BitmapIntersectExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        // Compute on first call
        if self.result.is_none() {
            self.compute_intersection();
            self.result_iter = Some(self.result.take().unwrap().into_iter());
        }

        let iter = self.result_iter.as_mut().unwrap();
        let batch: Vec<EntityId> = iter
            .take(self.batch_size)
            .map(|id| EntityId(id as u64))
            .collect();

        if batch.is_empty() {
            Ok(None)
        } else {
            self.stats.batches_produced += 1;
            Ok(Some(EntityBatch::new(batch)))
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.result = None;
        self.result_iter = None;
        self.stats = IntersectStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "BitmapIntersect".to_string(),
            execution_time: self.stats.execution_time,
            rows_processed: self.bitmaps.iter().map(|b| b.len() as usize).sum(),
            rows_output: self.stats.entities_matched,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.bitmaps.iter().map(|b| b.len() as usize).min()
    }
}
```

### Builder

```rust
pub struct IntersectBuilder {
    inputs: Vec<Box<dyn PlanExecutor>>,
    strategy: Option<IntersectionStrategy>,
    batch_size: usize,
}

impl IntersectBuilder {
    pub fn new() -> Self {
        Self {
            inputs: Vec::new(),
            strategy: None,
            batch_size: DEFAULT_BATCH_SIZE,
        }
    }

    pub fn add_input(mut self, input: Box<dyn PlanExecutor>) -> Self {
        self.inputs.push(input);
        self
    }

    pub fn add_inputs(mut self, inputs: Vec<Box<dyn PlanExecutor>>) -> Self {
        self.inputs.extend(inputs);
        self
    }

    pub fn hash_probe(mut self) -> Self {
        self.strategy = Some(IntersectionStrategy::HashProbe);
        self
    }

    pub fn sorted_merge(mut self) -> Self {
        self.strategy = Some(IntersectionStrategy::SortedMerge);
        self
    }

    pub fn batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }

    pub fn build(self) -> Box<dyn PlanExecutor> {
        let strategy = self.strategy.unwrap_or_else(|| {
            // Auto-select strategy
            if self.inputs.len() == 2 {
                IntersectionStrategy::HashProbe
            } else {
                IntersectionStrategy::HashProbe
            }
        });

        match strategy {
            IntersectionStrategy::HashProbe => {
                if self.inputs.len() > 2 {
                    Box::new(MultiWayIntersectExecutor::new(self.inputs))
                } else {
                    Box::new(HashProbeIntersectExecutor::new(self.inputs))
                }
            }
            IntersectionStrategy::SortedMerge => {
                Box::new(SortedMergeIntersectExecutor::new(self.inputs, self.batch_size))
            }
            IntersectionStrategy::BitmapIntersection => {
                panic!("Use BitmapIntersectExecutor::from_bitmaps directly")
            }
        }
    }
}
```

## Implementation Tasks

1. **HashProbeIntersectExecutor** (3 hours)
   - Implement build phase
   - Implement probe phase
   - Add early termination

2. **SortedMergeIntersectExecutor** (3 hours)
   - Implement merge logic
   - Handle multiple inputs
   - Optimize advancement

3. **MultiWayIntersectExecutor** (2 hours)
   - Implement iterative intersection
   - Sort inputs by cardinality
   - Add early termination

4. **BitmapIntersectExecutor** (1 hour)
   - Implement bitmap intersection
   - Optimize intersection order

5. **Builder Pattern** (1 hour)
   - Implement fluent builder
   - Auto-select strategy

6. **Testing** (2 hours)
   - Test all intersection strategies
   - Test early termination
   - Performance benchmarks

## Acceptance Criteria

- [x] Intersection correctly produces common entities
- [x] Early termination works when input is exhausted
- [x] Hash probe optimizes for cardinality difference
- [x] Sorted merge works with sorted inputs
- [x] Multi-way intersection handles many inputs efficiently
- [x] All tests pass with >90% coverage

## Dependencies

- TICKET-10-002: Iterator-Based Execution Model

## Estimated Effort

**Total: 12 hours**

## Labels

`sprint-10` `query-executor` `intersect` `set-operations` `early-termination`
