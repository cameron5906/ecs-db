//! Plan executor trait and batch types.
//!
//! This module defines the core `PlanExecutor` trait for lazy, batched
//! evaluation of query plans. Results are produced on-demand, enabling
//! efficient streaming of large result sets without loading everything
//! into memory.
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::executor::{PlanExecutor, PlanExecutorExt, EntityBatch};
//!
//! let mut executor: Box<dyn PlanExecutor> = /* ... */;
//!
//! // Process batches one at a time
//! while let Some(batch) = executor.next_batch()? {
//!     println!("Got {} entities", batch.len());
//! }
//!
//! // Or collect all results
//! let all_ids = executor.collect_all()?;
//! ```

use std::collections::HashMap;
use std::time::Instant;

use uuid::Uuid;

use super::query::{NodeExecutionStats, QueryError, QueryResult};

/// A batch of entity IDs produced by an executor.
///
/// Batches are the unit of work in the executor pipeline. Each batch
/// contains a vector of entity IDs and optionally preloaded component data.
#[derive(Debug, Clone)]
pub struct EntityBatch {
    /// Entity IDs in this batch.
    pub entity_ids: Vec<Uuid>,

    /// Optional preloaded component data.
    pub components: Option<BatchComponents>,

    /// Batch sequence number for ordering.
    pub sequence: u64,
}

impl EntityBatch {
    /// Create a new batch with just entity IDs.
    pub fn new(entity_ids: Vec<Uuid>) -> Self {
        Self {
            entity_ids,
            components: None,
            sequence: 0,
        }
    }

    /// Create a batch with preloaded component data.
    pub fn with_components(entity_ids: Vec<Uuid>, components: BatchComponents) -> Self {
        Self {
            entity_ids,
            components: Some(components),
            sequence: 0,
        }
    }

    /// Create an empty batch.
    pub fn empty() -> Self {
        Self::new(Vec::new())
    }

    /// Set the sequence number.
    pub fn with_sequence(mut self, sequence: u64) -> Self {
        self.sequence = sequence;
        self
    }

    /// Check if the batch is empty.
    pub fn is_empty(&self) -> bool {
        self.entity_ids.is_empty()
    }

    /// Get the number of entities in the batch.
    pub fn len(&self) -> usize {
        self.entity_ids.len()
    }

    /// Get an iterator over entity IDs.
    pub fn iter(&self) -> impl Iterator<Item = &Uuid> {
        self.entity_ids.iter()
    }

    /// Check if component data is loaded.
    pub fn has_components(&self) -> bool {
        self.components.is_some()
    }

    /// Get component data for a specific entity.
    pub fn get_component(&self, entity_id: &Uuid, component: &str) -> Option<&serde_json::Value> {
        let components = self.components.as_ref()?;
        let column = components.columns.get(component)?;
        let index = self.entity_ids.iter().position(|id| id == entity_id)?;
        column.get(index)
    }

    /// Merge another batch into this one.
    pub fn merge(&mut self, other: EntityBatch) {
        self.entity_ids.extend(other.entity_ids);
        // Component merging would be more complex - skip for now
    }

    /// Split the batch at the given index.
    pub fn split_at(self, mid: usize) -> (EntityBatch, EntityBatch) {
        let (left, right) = self.entity_ids.split_at(mid.min(self.entity_ids.len()));
        (
            EntityBatch::new(left.to_vec()).with_sequence(self.sequence),
            EntityBatch::new(right.to_vec()).with_sequence(self.sequence + 1),
        )
    }

    /// Truncate the batch to the given length.
    pub fn truncate(&mut self, len: usize) {
        self.entity_ids.truncate(len);
    }

    /// Filter entities keeping only those that match the predicate.
    pub fn filter<F>(&self, mut predicate: F) -> EntityBatch
    where
        F: FnMut(&Uuid) -> bool,
    {
        let filtered: Vec<Uuid> = self
            .entity_ids
            .iter()
            .filter(|id| predicate(id))
            .copied()
            .collect();
        EntityBatch::new(filtered).with_sequence(self.sequence)
    }
}

impl Default for EntityBatch {
    fn default() -> Self {
        Self::empty()
    }
}

impl IntoIterator for EntityBatch {
    type Item = Uuid;
    type IntoIter = std::vec::IntoIter<Uuid>;

    fn into_iter(self) -> Self::IntoIter {
        self.entity_ids.into_iter()
    }
}

impl<'a> IntoIterator for &'a EntityBatch {
    type Item = &'a Uuid;
    type IntoIter = std::slice::Iter<'a, Uuid>;

    fn into_iter(self) -> Self::IntoIter {
        self.entity_ids.iter()
    }
}

/// Column-oriented component storage for a batch.
///
/// Each component type is stored as a column, enabling efficient
/// vectorized operations on component data.
#[derive(Debug, Clone, Default)]
pub struct BatchComponents {
    /// Map of component type name to column data.
    pub columns: HashMap<String, ComponentColumn>,
}

impl BatchComponents {
    /// Create empty batch components.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a column for a component type.
    pub fn with_column(mut self, name: impl Into<String>, column: ComponentColumn) -> Self {
        self.columns.insert(name.into(), column);
        self
    }

    /// Get a column by component name.
    pub fn get_column(&self, name: &str) -> Option<&ComponentColumn> {
        self.columns.get(name)
    }

    /// Get mutable column by component name.
    pub fn get_column_mut(&mut self, name: &str) -> Option<&mut ComponentColumn> {
        self.columns.get_mut(name)
    }

    /// Check if a component column exists.
    pub fn has_column(&self, name: &str) -> bool {
        self.columns.contains_key(name)
    }

    /// Get number of columns.
    pub fn column_count(&self) -> usize {
        self.columns.len()
    }
}

/// A column of component data.
///
/// Stores component values for all entities in a batch, with support
/// for sparse/nullable components via Option values.
#[derive(Debug, Clone, Default)]
pub struct ComponentColumn {
    /// Component values (None for entities without this component).
    pub data: Vec<Option<serde_json::Value>>,
}

impl ComponentColumn {
    /// Create a new column with the given data.
    pub fn new(data: Vec<Option<serde_json::Value>>) -> Self {
        Self { data }
    }

    /// Create a column with all non-null values.
    pub fn from_values(values: Vec<serde_json::Value>) -> Self {
        Self {
            data: values.into_iter().map(Some).collect(),
        }
    }

    /// Create an empty column with the given capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
        }
    }

    /// Get value at index.
    pub fn get(&self, index: usize) -> Option<&serde_json::Value> {
        self.data.get(index).and_then(|v| v.as_ref())
    }

    /// Push a value to the column.
    pub fn push(&mut self, value: Option<serde_json::Value>) {
        self.data.push(value);
    }

    /// Get number of values.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Check if column is empty.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Count non-null values.
    pub fn non_null_count(&self) -> usize {
        self.data.iter().filter(|v| v.is_some()).count()
    }

    /// Get null ratio.
    pub fn null_ratio(&self) -> f64 {
        if self.data.is_empty() {
            0.0
        } else {
            1.0 - (self.non_null_count() as f64 / self.data.len() as f64)
        }
    }
}

/// Core trait for all query plan executors.
///
/// Executors produce batches of entity IDs through lazy evaluation.
/// They support reset for re-execution and provide statistics for
/// query profiling.
pub trait PlanExecutor: Send + Sync {
    /// Get the next batch of entity IDs.
    ///
    /// Returns `Ok(Some(batch))` if more results are available,
    /// `Ok(None)` if exhausted, or an error.
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>>;

    /// Reset the executor to the beginning.
    ///
    /// After reset, `next_batch()` will return results from the start.
    fn reset(&mut self) -> QueryResult<()>;

    /// Get execution statistics for this node.
    fn stats(&self) -> NodeExecutionStats;

    /// Get estimated cardinality of results.
    ///
    /// Returns `None` if cardinality cannot be estimated.
    fn estimated_cardinality(&self) -> Option<usize>;

    /// Check if executor supports seeking.
    fn supports_seek(&self) -> bool {
        false
    }

    /// Seek to a specific entity ID (if supported).
    ///
    /// After seeking, `next_batch()` will return results starting
    /// from the given entity ID.
    fn seek(&mut self, _entity_id: Uuid) -> QueryResult<()> {
        Err(QueryError::Internal("Seek not supported".into()))
    }
}

/// Extension trait for composing executors.
///
/// Provides convenient methods for building executor pipelines.
pub trait PlanExecutorExt: PlanExecutor + Sized {
    /// Collect all results into a vector.
    fn collect_all(&mut self) -> QueryResult<Vec<Uuid>> {
        let mut results = Vec::new();
        while let Some(batch) = self.next_batch()? {
            results.extend(batch.entity_ids);
        }
        Ok(results)
    }

    /// Take only the first n results.
    fn take(self, n: usize) -> TakeExecutor<Self> {
        TakeExecutor::new(self, n)
    }

    /// Skip the first n results.
    fn skip(self, n: usize) -> SkipExecutor<Self> {
        SkipExecutor::new(self, n)
    }

    /// Filter results with a predicate.
    fn filter<F>(self, predicate: F) -> FilterExecutor<Self, F>
    where
        F: FnMut(&Uuid) -> bool + Send + Sync,
    {
        FilterExecutor::new(self, predicate)
    }

    /// Chain another executor after this one.
    fn chain<E: PlanExecutor>(self, other: E) -> ChainExecutor<Self, E> {
        ChainExecutor::new(self, other)
    }

    /// Count results without collecting them.
    fn count(&mut self) -> QueryResult<usize> {
        let mut count = 0;
        while let Some(batch) = self.next_batch()? {
            count += batch.len();
        }
        Ok(count)
    }

    /// Check if any results exist.
    fn any(&mut self) -> QueryResult<bool> {
        match self.next_batch()? {
            Some(batch) => Ok(!batch.is_empty()),
            None => Ok(false),
        }
    }
}

impl<T: PlanExecutor + Sized> PlanExecutorExt for T {}

/// Limits the number of results.
pub struct TakeExecutor<E: PlanExecutor> {
    inner: E,
    limit: usize,
    taken: usize,
    start_time: Instant,
}

impl<E: PlanExecutor> TakeExecutor<E> {
    /// Create a new take executor.
    pub fn new(inner: E, limit: usize) -> Self {
        Self {
            inner,
            limit,
            taken: 0,
            start_time: Instant::now(),
        }
    }

    /// Get the limit.
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Get number taken so far.
    pub fn taken(&self) -> usize {
        self.taken
    }

    /// Get remaining capacity.
    pub fn remaining(&self) -> usize {
        self.limit.saturating_sub(self.taken)
    }
}

impl<E: PlanExecutor> PlanExecutor for TakeExecutor<E> {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        if self.taken >= self.limit {
            return Ok(None);
        }

        match self.inner.next_batch()? {
            Some(mut batch) => {
                let remaining = self.limit - self.taken;
                if batch.len() > remaining {
                    batch.truncate(remaining);
                }
                self.taken += batch.len();
                Ok(Some(batch))
            }
            None => Ok(None),
        }
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.taken = 0;
        self.start_time = Instant::now();
        self.inner.reset()
    }

    fn stats(&self) -> NodeExecutionStats {
        let mut stats = self.inner.stats();
        stats.node_type = "Take".to_string();
        stats.execution_time = self.start_time.elapsed();
        stats.rows_output = self.taken;
        stats
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.inner
            .estimated_cardinality()
            .map(|c| c.min(self.limit))
    }
}

/// Skips the first n results.
pub struct SkipExecutor<E: PlanExecutor> {
    inner: E,
    skip: usize,
    skipped: usize,
    output: usize,
    start_time: Instant,
}

impl<E: PlanExecutor> SkipExecutor<E> {
    /// Create a new skip executor.
    pub fn new(inner: E, skip: usize) -> Self {
        Self {
            inner,
            skip,
            skipped: 0,
            output: 0,
            start_time: Instant::now(),
        }
    }

    /// Get the skip count.
    pub fn skip_count(&self) -> usize {
        self.skip
    }

    /// Get number skipped so far.
    pub fn skipped(&self) -> usize {
        self.skipped
    }
}

impl<E: PlanExecutor> PlanExecutor for SkipExecutor<E> {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        // Skip batches until we've skipped enough
        while self.skipped < self.skip {
            match self.inner.next_batch()? {
                Some(batch) => {
                    let to_skip = (self.skip - self.skipped).min(batch.len());
                    self.skipped += to_skip;

                    if to_skip < batch.len() {
                        // Return remainder of batch
                        let remaining = batch.entity_ids[to_skip..].to_vec();
                        self.output += remaining.len();
                        return Ok(Some(EntityBatch::new(remaining)));
                    }
                }
                None => return Ok(None),
            }
        }

        match self.inner.next_batch()? {
            Some(batch) => {
                self.output += batch.len();
                Ok(Some(batch))
            }
            None => Ok(None),
        }
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.skipped = 0;
        self.output = 0;
        self.start_time = Instant::now();
        self.inner.reset()
    }

    fn stats(&self) -> NodeExecutionStats {
        let mut stats = self.inner.stats();
        stats.node_type = "Skip".to_string();
        stats.execution_time = self.start_time.elapsed();
        stats.rows_output = self.output;
        stats
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.inner
            .estimated_cardinality()
            .map(|c| c.saturating_sub(self.skip))
    }
}

/// Filters results with a predicate.
pub struct FilterExecutor<E: PlanExecutor, F: FnMut(&Uuid) -> bool + Send + Sync> {
    inner: E,
    predicate: F,
    input_count: usize,
    output_count: usize,
    start_time: Instant,
}

impl<E: PlanExecutor, F: FnMut(&Uuid) -> bool + Send + Sync> FilterExecutor<E, F> {
    /// Create a new filter executor.
    pub fn new(inner: E, predicate: F) -> Self {
        Self {
            inner,
            predicate,
            input_count: 0,
            output_count: 0,
            start_time: Instant::now(),
        }
    }

    /// Get number of entities filtered out.
    pub fn filtered_count(&self) -> usize {
        self.input_count.saturating_sub(self.output_count)
    }

    /// Get selectivity (output/input ratio).
    pub fn selectivity(&self) -> f64 {
        if self.input_count == 0 {
            1.0
        } else {
            self.output_count as f64 / self.input_count as f64
        }
    }
}

impl<E: PlanExecutor, F: FnMut(&Uuid) -> bool + Send + Sync> PlanExecutor for FilterExecutor<E, F> {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        loop {
            match self.inner.next_batch()? {
                Some(batch) => {
                    self.input_count += batch.len();

                    let filtered: Vec<Uuid> = batch
                        .entity_ids
                        .into_iter()
                        .filter(|id| (self.predicate)(id))
                        .collect();

                    self.output_count += filtered.len();

                    if !filtered.is_empty() {
                        return Ok(Some(EntityBatch::new(filtered)));
                    }
                    // Continue to next batch if all were filtered
                }
                None => return Ok(None),
            }
        }
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.input_count = 0;
        self.output_count = 0;
        self.start_time = Instant::now();
        self.inner.reset()
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "Filter".to_string(),
            execution_time: self.start_time.elapsed(),
            rows_input: self.input_count,
            rows_output: self.output_count,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        None // Cannot estimate without knowing predicate selectivity
    }
}

/// Chains two executors together.
pub struct ChainExecutor<E1: PlanExecutor, E2: PlanExecutor> {
    first: E1,
    second: E2,
    first_exhausted: bool,
    output_count: usize,
    start_time: Instant,
}

impl<E1: PlanExecutor, E2: PlanExecutor> ChainExecutor<E1, E2> {
    /// Create a new chain executor.
    pub fn new(first: E1, second: E2) -> Self {
        Self {
            first,
            second,
            first_exhausted: false,
            output_count: 0,
            start_time: Instant::now(),
        }
    }
}

impl<E1: PlanExecutor, E2: PlanExecutor> PlanExecutor for ChainExecutor<E1, E2> {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        if !self.first_exhausted {
            match self.first.next_batch()? {
                Some(batch) => {
                    self.output_count += batch.len();
                    return Ok(Some(batch));
                }
                None => {
                    self.first_exhausted = true;
                }
            }
        }

        match self.second.next_batch()? {
            Some(batch) => {
                self.output_count += batch.len();
                Ok(Some(batch))
            }
            None => Ok(None),
        }
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.first_exhausted = false;
        self.output_count = 0;
        self.start_time = Instant::now();
        self.first.reset()?;
        self.second.reset()
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "Chain".to_string(),
            execution_time: self.start_time.elapsed(),
            rows_input: self.output_count,
            rows_output: self.output_count,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        match (
            self.first.estimated_cardinality(),
            self.second.estimated_cardinality(),
        ) {
            (Some(a), Some(b)) => Some(a + b),
            _ => None,
        }
    }
}

/// A simple executor that yields from a vector.
///
/// Useful for testing and as a leaf node in executor trees.
pub struct VecExecutor {
    entities: Vec<Uuid>,
    position: usize,
    batch_size: usize,
    batches_produced: usize,
    start_time: Instant,
}

impl VecExecutor {
    /// Create a new vec executor.
    pub fn new(entities: Vec<Uuid>, batch_size: usize) -> Self {
        Self {
            entities,
            position: 0,
            batch_size,
            batches_produced: 0,
            start_time: Instant::now(),
        }
    }

    /// Create from a single entity.
    pub fn single(entity: Uuid) -> Self {
        Self::new(vec![entity], 1)
    }

    /// Create an empty executor.
    pub fn empty() -> Self {
        Self::new(Vec::new(), 1)
    }

    /// Get total count.
    pub fn total_count(&self) -> usize {
        self.entities.len()
    }

    /// Get remaining count.
    pub fn remaining(&self) -> usize {
        self.entities.len().saturating_sub(self.position)
    }
}

impl PlanExecutor for VecExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        if self.position >= self.entities.len() {
            return Ok(None);
        }

        let end = (self.position + self.batch_size).min(self.entities.len());
        let batch = self.entities[self.position..end].to_vec();
        self.position = end;
        self.batches_produced += 1;

        Ok(Some(
            EntityBatch::new(batch).with_sequence(self.batches_produced as u64 - 1),
        ))
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.position = 0;
        self.batches_produced = 0;
        self.start_time = Instant::now();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "Vec".to_string(),
            execution_time: self.start_time.elapsed(),
            rows_input: self.entities.len(),
            rows_output: self.position,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        Some(self.entities.len())
    }
}

/// An executor that yields nothing.
pub struct EmptyExecutor {
    start_time: Instant,
}

impl EmptyExecutor {
    /// Create a new empty executor.
    pub fn new() -> Self {
        Self {
            start_time: Instant::now(),
        }
    }
}

impl Default for EmptyExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl PlanExecutor for EmptyExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        Ok(None)
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.start_time = Instant::now();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "Empty".to_string(),
            execution_time: self.start_time.elapsed(),
            rows_input: 0,
            rows_output: 0,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_ids(count: usize) -> Vec<Uuid> {
        (0..count).map(|_| Uuid::new_v4()).collect()
    }

    #[test]
    fn test_entity_batch_new() {
        let ids = make_ids(5);
        let batch = EntityBatch::new(ids.clone());

        assert_eq!(batch.len(), 5);
        assert!(!batch.is_empty());
        assert!(!batch.has_components());
        assert_eq!(batch.sequence, 0);
    }

    #[test]
    fn test_entity_batch_empty() {
        let batch = EntityBatch::empty();
        assert!(batch.is_empty());
        assert_eq!(batch.len(), 0);
    }

    #[test]
    fn test_entity_batch_with_sequence() {
        let batch = EntityBatch::new(make_ids(3)).with_sequence(42);
        assert_eq!(batch.sequence, 42);
    }

    #[test]
    fn test_entity_batch_split() {
        let ids = make_ids(10);
        let batch = EntityBatch::new(ids);
        let (left, right) = batch.split_at(3);

        assert_eq!(left.len(), 3);
        assert_eq!(right.len(), 7);
    }

    #[test]
    fn test_entity_batch_truncate() {
        let ids = make_ids(10);
        let mut batch = EntityBatch::new(ids);
        batch.truncate(5);
        assert_eq!(batch.len(), 5);
    }

    #[test]
    fn test_entity_batch_filter() {
        let ids = make_ids(10);
        let first_id = ids[0];
        let batch = EntityBatch::new(ids);

        let filtered = batch.filter(|id| *id == first_id);
        assert_eq!(filtered.len(), 1);
    }

    #[test]
    fn test_entity_batch_iter() {
        let ids = make_ids(5);
        let batch = EntityBatch::new(ids.clone());

        let collected: Vec<_> = batch.iter().copied().collect();
        assert_eq!(collected, ids);
    }

    #[test]
    fn test_entity_batch_into_iter() {
        let ids = make_ids(5);
        let batch = EntityBatch::new(ids.clone());

        let collected: Vec<_> = batch.into_iter().collect();
        assert_eq!(collected, ids);
    }

    #[test]
    fn test_batch_components() {
        let mut column = ComponentColumn::with_capacity(3);
        column.push(Some(serde_json::json!({"x": 1})));
        column.push(None);
        column.push(Some(serde_json::json!({"x": 3})));

        let components = BatchComponents::new().with_column("Position", column);

        assert!(components.has_column("Position"));
        assert!(!components.has_column("Velocity"));
        assert_eq!(components.column_count(), 1);
    }

    #[test]
    fn test_component_column() {
        let column = ComponentColumn::from_values(vec![
            serde_json::json!(1),
            serde_json::json!(2),
            serde_json::json!(3),
        ]);

        assert_eq!(column.len(), 3);
        assert_eq!(column.non_null_count(), 3);
        assert_eq!(column.null_ratio(), 0.0);
        assert_eq!(column.get(1), Some(&serde_json::json!(2)));
    }

    #[test]
    fn test_component_column_nullable() {
        let column = ComponentColumn::new(vec![Some(serde_json::json!(1)), None, None]);

        assert_eq!(column.len(), 3);
        assert_eq!(column.non_null_count(), 1);
        assert!((column.null_ratio() - 0.666).abs() < 0.01);
    }

    #[test]
    fn test_vec_executor() {
        let ids = make_ids(10);
        let mut executor = VecExecutor::new(ids.clone(), 3);

        assert_eq!(executor.total_count(), 10);
        assert_eq!(executor.estimated_cardinality(), Some(10));

        let batch1 = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch1.len(), 3);
        assert_eq!(batch1.sequence, 0);

        let batch2 = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch2.len(), 3);
        assert_eq!(batch2.sequence, 1);

        let batch3 = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch3.len(), 3);

        let batch4 = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch4.len(), 1);

        assert!(executor.next_batch().unwrap().is_none());
    }

    #[test]
    fn test_vec_executor_reset() {
        let ids = make_ids(5);
        let mut executor = VecExecutor::new(ids, 3);

        executor.next_batch().unwrap();
        executor.next_batch().unwrap();
        assert!(executor.remaining() == 0 || executor.remaining() < 3);

        executor.reset().unwrap();
        assert_eq!(executor.remaining(), 5);

        let batch = executor.next_batch().unwrap().unwrap();
        assert_eq!(batch.len(), 3);
    }

    #[test]
    fn test_empty_executor() {
        let mut executor = EmptyExecutor::new();

        assert!(executor.next_batch().unwrap().is_none());
        assert_eq!(executor.estimated_cardinality(), Some(0));
    }

    #[test]
    fn test_take_executor() {
        let ids = make_ids(10);
        let inner = VecExecutor::new(ids, 3);
        let mut executor = inner.take(5);

        assert_eq!(executor.limit(), 5);
        assert_eq!(executor.remaining(), 5);

        let mut total = 0;
        while let Some(batch) = executor.next_batch().unwrap() {
            total += batch.len();
        }

        assert_eq!(total, 5);
        assert_eq!(executor.taken(), 5);
        assert_eq!(executor.remaining(), 0);
    }

    #[test]
    fn test_take_executor_cardinality() {
        let ids = make_ids(10);
        let inner = VecExecutor::new(ids, 3);
        let executor = inner.take(5);

        assert_eq!(executor.estimated_cardinality(), Some(5));
    }

    #[test]
    fn test_skip_executor() {
        let ids = make_ids(10);
        let inner = VecExecutor::new(ids, 3);
        let mut executor = inner.skip(3);

        let mut total = 0;
        while let Some(batch) = executor.next_batch().unwrap() {
            total += batch.len();
        }

        assert_eq!(total, 7);
        assert_eq!(executor.skipped(), 3);
    }

    #[test]
    fn test_skip_executor_cardinality() {
        let ids = make_ids(10);
        let inner = VecExecutor::new(ids, 3);
        let executor = inner.skip(3);

        assert_eq!(executor.estimated_cardinality(), Some(7));
    }

    #[test]
    fn test_filter_executor() {
        let ids = make_ids(10);
        let target = ids[0];
        let inner = VecExecutor::new(ids, 3);
        let mut executor = inner.filter(move |id| *id == target);

        let results = executor.collect_all().unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0], target);
    }

    #[test]
    fn test_filter_executor_all_pass() {
        let ids = make_ids(5);
        let inner = VecExecutor::new(ids, 2);
        let mut executor = inner.filter(|_| true);

        let results = executor.collect_all().unwrap();
        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_filter_executor_none_pass() {
        let ids = make_ids(5);
        let inner = VecExecutor::new(ids, 2);
        let mut executor = inner.filter(|_| false);

        let results = executor.collect_all().unwrap();
        assert!(results.is_empty());
    }

    #[test]
    fn test_chain_executor() {
        let ids1 = make_ids(3);
        let ids2 = make_ids(2);
        let exec1 = VecExecutor::new(ids1.clone(), 2);
        let exec2 = VecExecutor::new(ids2.clone(), 2);
        let mut executor = exec1.chain(exec2);

        let results = executor.collect_all().unwrap();
        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_chain_executor_cardinality() {
        let ids1 = make_ids(3);
        let ids2 = make_ids(2);
        let exec1 = VecExecutor::new(ids1, 2);
        let exec2 = VecExecutor::new(ids2, 2);
        let executor = exec1.chain(exec2);

        assert_eq!(executor.estimated_cardinality(), Some(5));
    }

    #[test]
    fn test_collect_all() {
        let ids = make_ids(7);
        let mut executor = VecExecutor::new(ids.clone(), 3);

        let results = executor.collect_all().unwrap();
        assert_eq!(results, ids);
    }

    #[test]
    fn test_count() {
        let ids = make_ids(10);
        let mut executor = VecExecutor::new(ids, 3);

        let count = executor.count().unwrap();
        assert_eq!(count, 10);
    }

    #[test]
    fn test_any() {
        let ids = make_ids(5);
        let mut executor = VecExecutor::new(ids, 2);
        assert!(executor.any().unwrap());

        let mut empty = EmptyExecutor::new();
        assert!(!empty.any().unwrap());
    }

    #[test]
    fn test_combined_take_skip() {
        let ids = make_ids(20);
        let inner = VecExecutor::new(ids, 5);
        let mut executor = inner.skip(5).take(7);

        let results = executor.collect_all().unwrap();
        assert_eq!(results.len(), 7);
    }

    #[test]
    fn test_node_execution_stats() {
        let ids = make_ids(10);
        let mut executor = VecExecutor::new(ids, 3);

        executor.collect_all().unwrap();

        let stats = executor.stats();
        assert_eq!(stats.node_type, "Vec");
        assert_eq!(stats.rows_input, 10);
        assert_eq!(stats.rows_output, 10);
    }
}
