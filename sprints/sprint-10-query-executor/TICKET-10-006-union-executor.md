# TICKET-10-006: Union Executor

## Overview

Implement the `UnionExecutor` that merges results from multiple input executors, producing the union of all matched entities with proper deduplication. This is essential for OR queries and combining results from multiple index lookups.

## Goals

- Merge multiple iterator streams into a single stream
- Implement efficient deduplication of entity IDs
- Support both sorted and unsorted merge strategies
- Minimize memory usage for large result sets
- Maintain statistics across all input executors

## Technical Design

### UnionExecutor Structure

```rust
use std::collections::HashSet;
use std::sync::Arc;

/// Executor that produces the union of multiple input executors
pub struct UnionExecutor {
    /// Input executors
    inputs: Vec<Box<dyn PlanExecutor>>,

    /// Current input index
    current_input: usize,

    /// Seen entity IDs for deduplication
    seen_ids: HashSet<EntityId>,

    /// Whether inputs are sorted (enables merge join)
    sorted_inputs: bool,

    /// Deduplication strategy
    dedup_strategy: DeduplicationStrategy,

    /// Statistics
    stats: UnionStats,
}

#[derive(Debug, Clone, Copy)]
pub enum DeduplicationStrategy {
    /// Use HashSet for deduplication (memory intensive but fast)
    HashSet,

    /// Use sorted merge (requires sorted inputs)
    SortedMerge,

    /// Use bloom filter for probabilistic dedup (memory efficient)
    BloomFilter { expected_elements: usize, fp_rate: f64 },

    /// No deduplication (when inputs are guaranteed disjoint)
    None,
}

#[derive(Debug, Default)]
struct UnionStats {
    total_from_inputs: usize,
    duplicates_removed: usize,
    batches_produced: usize,
    execution_time: Duration,
}

impl UnionExecutor {
    pub fn new(inputs: Vec<Box<dyn PlanExecutor>>) -> Self {
        Self {
            inputs,
            current_input: 0,
            seen_ids: HashSet::new(),
            sorted_inputs: false,
            dedup_strategy: DeduplicationStrategy::HashSet,
            stats: UnionStats::default(),
        }
    }

    pub fn with_sorted_inputs(mut self) -> Self {
        self.sorted_inputs = true;
        self.dedup_strategy = DeduplicationStrategy::SortedMerge;
        self
    }

    pub fn with_dedup_strategy(mut self, strategy: DeduplicationStrategy) -> Self {
        self.dedup_strategy = strategy;
        self
    }

    pub fn with_disjoint_inputs(mut self) -> Self {
        self.dedup_strategy = DeduplicationStrategy::None;
        self
    }
}
```

### HashSet-Based Deduplication

```rust
impl UnionExecutor {
    /// Get next batch using HashSet deduplication
    fn next_batch_hashset(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        while self.current_input < self.inputs.len() {
            match self.inputs[self.current_input].next_batch()? {
                Some(batch) => {
                    self.stats.total_from_inputs += batch.len();

                    let deduped: Vec<EntityId> = batch
                        .entity_ids
                        .into_iter()
                        .filter(|id| self.seen_ids.insert(*id))
                        .collect();

                    self.stats.duplicates_removed += batch.len() - deduped.len();

                    if !deduped.is_empty() {
                        self.stats.batches_produced += 1;
                        return Ok(Some(EntityBatch::new(deduped)));
                    }
                }
                None => {
                    self.current_input += 1;
                }
            }
        }

        Ok(None)
    }
}
```

### Sorted Merge Union

```rust
/// Union executor using sorted merge for deduplication
pub struct SortedMergeUnionExecutor {
    /// Input executors (must produce sorted output)
    inputs: Vec<PeekableExecutor>,

    /// Last emitted entity ID (for deduplication)
    last_emitted: Option<EntityId>,

    /// Batch buffer
    batch_buffer: Vec<EntityId>,

    /// Target batch size
    batch_size: usize,

    /// Statistics
    stats: UnionStats,
}

/// Wrapper that allows peeking at the next entity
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

    fn peek(&mut self) -> ExecutorResult<Option<EntityId>> {
        if self.exhausted {
            return Ok(None);
        }

        // Load batch if needed
        if self.current_batch.is_none() || self.batch_index >= self.current_batch.as_ref().map(|b| b.len()).unwrap_or(0) {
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

    fn advance(&mut self) {
        self.batch_index += 1;
    }
}

impl SortedMergeUnionExecutor {
    pub fn new(inputs: Vec<Box<dyn PlanExecutor>>, batch_size: usize) -> Self {
        Self {
            inputs: inputs.into_iter().map(PeekableExecutor::new).collect(),
            last_emitted: None,
            batch_buffer: Vec::with_capacity(batch_size),
            batch_size,
            stats: UnionStats::default(),
        }
    }

    /// Find the minimum entity ID across all inputs
    fn find_minimum(&mut self) -> ExecutorResult<Option<EntityId>> {
        let mut min_id: Option<EntityId> = None;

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

    /// Advance all inputs that have the minimum value
    fn advance_minimum(&mut self, min_id: EntityId) -> ExecutorResult<()> {
        for input in &mut self.inputs {
            if let Some(id) = input.peek()? {
                if id == min_id {
                    input.advance();
                }
            }
        }
        Ok(())
    }
}

impl PlanExecutor for SortedMergeUnionExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        self.batch_buffer.clear();

        while self.batch_buffer.len() < self.batch_size {
            match self.find_minimum()? {
                Some(min_id) => {
                    self.stats.total_from_inputs += 1;

                    // Advance all inputs with this value
                    self.advance_minimum(min_id)?;

                    // Dedup against last emitted
                    if self.last_emitted != Some(min_id) {
                        self.batch_buffer.push(min_id);
                        self.last_emitted = Some(min_id);
                    } else {
                        self.stats.duplicates_removed += 1;
                    }
                }
                None => break, // All inputs exhausted
            }
        }

        if self.batch_buffer.is_empty() {
            Ok(None)
        } else {
            self.stats.batches_produced += 1;
            Ok(Some(EntityBatch::new(self.batch_buffer.clone())))
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        for input in &mut self.inputs {
            input.executor.reset()?;
            input.current_batch = None;
            input.batch_index = 0;
            input.exhausted = false;
        }
        self.last_emitted = None;
        self.batch_buffer.clear();
        self.stats = UnionStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "SortedMergeUnion".to_string(),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.total_from_inputs,
            rows_output: self.stats.total_from_inputs - self.stats.duplicates_removed,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        // Sum of all input cardinalities (upper bound)
        self.inputs
            .iter()
            .map(|i| i.executor.estimated_cardinality())
            .try_fold(0, |acc, c| c.map(|c| acc + c))
    }
}
```

### Bloom Filter Deduplication

```rust
use probabilistic_collections::bloom::BloomFilter;

/// Union executor using bloom filter for memory-efficient deduplication
pub struct BloomFilterUnionExecutor {
    /// Input executors
    inputs: Vec<Box<dyn PlanExecutor>>,

    /// Current input index
    current_input: usize,

    /// Bloom filter for seen IDs
    bloom: BloomFilter<EntityId>,

    /// Batch size
    batch_size: usize,

    /// Statistics
    stats: UnionStats,
}

impl BloomFilterUnionExecutor {
    pub fn new(
        inputs: Vec<Box<dyn PlanExecutor>>,
        expected_elements: usize,
        fp_rate: f64,
        batch_size: usize,
    ) -> Self {
        Self {
            inputs,
            current_input: 0,
            bloom: BloomFilter::with_fp_rate(expected_elements, fp_rate),
            batch_size,
            stats: UnionStats::default(),
        }
    }
}

impl PlanExecutor for BloomFilterUnionExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        let mut result = Vec::with_capacity(self.batch_size);

        while result.len() < self.batch_size && self.current_input < self.inputs.len() {
            match self.inputs[self.current_input].next_batch()? {
                Some(batch) => {
                    for id in batch.entity_ids {
                        self.stats.total_from_inputs += 1;

                        // Bloom filter may have false positives
                        if !self.bloom.contains(&id) {
                            self.bloom.insert(&id);
                            result.push(id);
                        } else {
                            self.stats.duplicates_removed += 1;
                        }

                        if result.len() >= self.batch_size {
                            break;
                        }
                    }
                }
                None => {
                    self.current_input += 1;
                }
            }
        }

        if result.is_empty() {
            Ok(None)
        } else {
            self.stats.batches_produced += 1;
            Ok(Some(EntityBatch::new(result)))
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        for input in &mut self.inputs {
            input.reset()?;
        }
        self.current_input = 0;
        self.bloom.clear();
        self.stats = UnionStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "BloomFilterUnion".to_string(),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.total_from_inputs,
            rows_output: self.stats.total_from_inputs - self.stats.duplicates_removed,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.inputs
            .iter()
            .map(|i| i.estimated_cardinality())
            .try_fold(0, |acc, c| c.map(|c| acc + c))
    }
}
```

### Disjoint Union (No Dedup)

```rust
/// Simple concatenation when inputs are guaranteed disjoint
pub struct DisjointUnionExecutor {
    inputs: Vec<Box<dyn PlanExecutor>>,
    current_input: usize,
    stats: UnionStats,
}

impl DisjointUnionExecutor {
    pub fn new(inputs: Vec<Box<dyn PlanExecutor>>) -> Self {
        Self {
            inputs,
            current_input: 0,
            stats: UnionStats::default(),
        }
    }
}

impl PlanExecutor for DisjointUnionExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        while self.current_input < self.inputs.len() {
            match self.inputs[self.current_input].next_batch()? {
                Some(batch) => {
                    self.stats.total_from_inputs += batch.len();
                    self.stats.batches_produced += 1;
                    return Ok(Some(batch));
                }
                None => {
                    self.current_input += 1;
                }
            }
        }
        Ok(None)
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        for input in &mut self.inputs {
            input.reset()?;
        }
        self.current_input = 0;
        self.stats = UnionStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "DisjointUnion".to_string(),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.total_from_inputs,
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
```

### Union PlanExecutor Implementation

```rust
impl PlanExecutor for UnionExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        let start = Instant::now();

        let result = match self.dedup_strategy {
            DeduplicationStrategy::HashSet => self.next_batch_hashset(),
            DeduplicationStrategy::SortedMerge => {
                panic!("Use SortedMergeUnionExecutor for sorted merge")
            }
            DeduplicationStrategy::BloomFilter { .. } => {
                panic!("Use BloomFilterUnionExecutor for bloom filter")
            }
            DeduplicationStrategy::None => self.next_batch_no_dedup(),
        };

        self.stats.execution_time += start.elapsed();
        result
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        for input in &mut self.inputs {
            input.reset()?;
        }
        self.current_input = 0;
        self.seen_ids.clear();
        self.stats = UnionStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: format!("Union({:?})", self.dedup_strategy),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.total_from_inputs,
            rows_output: self.stats.total_from_inputs - self.stats.duplicates_removed,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.inputs
            .iter()
            .map(|i| i.estimated_cardinality())
            .try_fold(0, |acc, c| c.map(|c| acc + c))
    }
}

impl UnionExecutor {
    fn next_batch_no_dedup(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        while self.current_input < self.inputs.len() {
            match self.inputs[self.current_input].next_batch()? {
                Some(batch) => {
                    self.stats.total_from_inputs += batch.len();
                    self.stats.batches_produced += 1;
                    return Ok(Some(batch));
                }
                None => {
                    self.current_input += 1;
                }
            }
        }
        Ok(None)
    }
}
```

### Builder

```rust
pub struct UnionBuilder {
    inputs: Vec<Box<dyn PlanExecutor>>,
    strategy: DeduplicationStrategy,
    batch_size: usize,
}

impl UnionBuilder {
    pub fn new() -> Self {
        Self {
            inputs: Vec::new(),
            strategy: DeduplicationStrategy::HashSet,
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

    pub fn sorted_merge(mut self) -> Self {
        self.strategy = DeduplicationStrategy::SortedMerge;
        self
    }

    pub fn bloom_filter(mut self, expected: usize, fp_rate: f64) -> Self {
        self.strategy = DeduplicationStrategy::BloomFilter {
            expected_elements: expected,
            fp_rate,
        };
        self
    }

    pub fn disjoint(mut self) -> Self {
        self.strategy = DeduplicationStrategy::None;
        self
    }

    pub fn batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }

    pub fn build(self) -> Box<dyn PlanExecutor> {
        match self.strategy {
            DeduplicationStrategy::HashSet => {
                Box::new(UnionExecutor::new(self.inputs))
            }
            DeduplicationStrategy::SortedMerge => {
                Box::new(SortedMergeUnionExecutor::new(self.inputs, self.batch_size))
            }
            DeduplicationStrategy::BloomFilter { expected_elements, fp_rate } => {
                Box::new(BloomFilterUnionExecutor::new(
                    self.inputs,
                    expected_elements,
                    fp_rate,
                    self.batch_size,
                ))
            }
            DeduplicationStrategy::None => {
                Box::new(DisjointUnionExecutor::new(self.inputs))
            }
        }
    }
}
```

## Implementation Tasks

1. **Basic UnionExecutor** (2 hours)
   - Implement HashSet-based deduplication
   - Handle multiple inputs
   - Track statistics

2. **SortedMergeUnionExecutor** (3 hours)
   - Implement peekable executor wrapper
   - Implement merge logic
   - Handle duplicates across inputs

3. **BloomFilterUnionExecutor** (2 hours)
   - Integrate bloom filter library
   - Handle false positives
   - Configure FP rate

4. **DisjointUnionExecutor** (1 hour)
   - Simple concatenation
   - Optimize for known disjoint inputs

5. **Builder Pattern** (1 hour)
   - Implement fluent builder
   - Auto-select strategy based on hints

6. **Testing** (2 hours)
   - Test all deduplication strategies
   - Test edge cases (empty inputs, single input)
   - Performance benchmarks

## Acceptance Criteria

- [x] Union correctly merges multiple inputs
- [x] HashSet deduplication removes all duplicates
- [x] Sorted merge works with pre-sorted inputs
- [ ] Bloom filter provides memory-efficient dedup (deferred - requires external crate)
- [x] Disjoint union is optimized (no dedup overhead)
- [x] All tests pass with >90% coverage

## Dependencies

- TICKET-10-002: Iterator-Based Execution Model

## Estimated Effort

**Total: 11 hours**

## Labels

`sprint-10` `query-executor` `union` `deduplication` `merge`
