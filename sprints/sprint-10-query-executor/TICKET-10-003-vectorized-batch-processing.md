# TICKET-10-003: Vectorized Batch Processing

## Overview

Implement vectorized batch processing that operates on columns of data rather than individual rows. This enables SIMD optimizations, better cache utilization, and significantly improved throughput for analytical queries. The default batch size is 1000 entities.

## Goals

- Implement column-oriented batch representation
- Enable SIMD-accelerated operations on batches
- Optimize memory layout for cache efficiency
- Support predicate evaluation on column batches
- Minimize data movement and copying

## Technical Design

### Column Batch Structure

```rust
use std::sync::Arc;

/// Default batch size optimized for L2 cache
pub const DEFAULT_BATCH_SIZE: usize = 1000;

/// A column-oriented batch of entity data
#[derive(Debug, Clone)]
pub struct ColumnBatch {
    /// Entity IDs for this batch (always present)
    pub entity_ids: EntityIdColumn,

    /// Component columns (keyed by component type)
    pub columns: HashMap<ComponentTypeId, TypedColumn>,

    /// Selection vector (indices of active rows)
    pub selection: Option<SelectionVector>,

    /// Batch capacity
    pub capacity: usize,

    /// Number of active rows
    pub len: usize,
}

impl ColumnBatch {
    pub fn new(capacity: usize) -> Self {
        Self {
            entity_ids: EntityIdColumn::with_capacity(capacity),
            columns: HashMap::new(),
            selection: None,
            capacity,
            len: 0,
        }
    }

    pub fn with_entities(entity_ids: Vec<EntityId>) -> Self {
        let len = entity_ids.len();
        let capacity = len;

        Self {
            entity_ids: EntityIdColumn::from_vec(entity_ids),
            columns: HashMap::new(),
            selection: None,
            capacity,
            len,
        }
    }

    /// Add a component column to the batch
    pub fn add_column(&mut self, type_id: ComponentTypeId, column: TypedColumn) {
        assert_eq!(column.len(), self.len);
        self.columns.insert(type_id, column);
    }

    /// Get an iterator over active entity IDs
    pub fn entity_iter(&self) -> impl Iterator<Item = EntityId> + '_ {
        match &self.selection {
            Some(sel) => Box::new(sel.iter().map(|i| self.entity_ids.get(*i)))
                as Box<dyn Iterator<Item = EntityId>>,
            None => Box::new((0..self.len).map(|i| self.entity_ids.get(i))),
        }
    }

    /// Apply a selection filter
    pub fn apply_selection(&mut self, selection: SelectionVector) {
        self.selection = Some(selection);
    }

    /// Materialize selection into a new compact batch
    pub fn compact(&self) -> Self {
        match &self.selection {
            None => self.clone(),
            Some(sel) => {
                let mut new_batch = ColumnBatch::new(sel.len());

                for &idx in sel.iter() {
                    new_batch.entity_ids.push(self.entity_ids.get(idx));
                }

                for (type_id, column) in &self.columns {
                    let new_column = column.select(sel);
                    new_batch.columns.insert(*type_id, new_column);
                }

                new_batch.len = sel.len();
                new_batch
            }
        }
    }
}

/// Column of entity IDs with SIMD-friendly layout
#[derive(Debug, Clone)]
pub struct EntityIdColumn {
    data: Vec<u64>,
}

impl EntityIdColumn {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
        }
    }

    pub fn from_vec(ids: Vec<EntityId>) -> Self {
        Self {
            data: ids.into_iter().map(|id| id.0).collect(),
        }
    }

    pub fn push(&mut self, id: EntityId) {
        self.data.push(id.0);
    }

    pub fn get(&self, index: usize) -> EntityId {
        EntityId(self.data[index])
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn as_slice(&self) -> &[u64] {
        &self.data
    }
}

/// Selection vector for filtering
#[derive(Debug, Clone)]
pub struct SelectionVector {
    indices: Vec<u32>,
}

impl SelectionVector {
    pub fn new() -> Self {
        Self { indices: Vec::new() }
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            indices: Vec::with_capacity(capacity),
        }
    }

    pub fn from_bitmap(bitmap: &BitVec) -> Self {
        let indices: Vec<u32> = bitmap
            .iter()
            .enumerate()
            .filter_map(|(i, b)| if b { Some(i as u32) } else { None })
            .collect();
        Self { indices }
    }

    pub fn push(&mut self, index: u32) {
        self.indices.push(index);
    }

    pub fn len(&self) -> usize {
        self.indices.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &u32> {
        self.indices.iter()
    }

    /// Intersect with another selection
    pub fn intersect(&self, other: &SelectionVector) -> SelectionVector {
        let set: HashSet<u32> = other.indices.iter().copied().collect();
        let indices: Vec<u32> = self
            .indices
            .iter()
            .filter(|i| set.contains(i))
            .copied()
            .collect();
        SelectionVector { indices }
    }

    /// Union with another selection
    pub fn union(&self, other: &SelectionVector) -> SelectionVector {
        let mut set: BTreeSet<u32> = self.indices.iter().copied().collect();
        set.extend(other.indices.iter());
        SelectionVector {
            indices: set.into_iter().collect(),
        }
    }
}
```

### Typed Column Implementation

```rust
/// Type-erased column wrapper
#[derive(Debug, Clone)]
pub enum TypedColumn {
    Bool(BoolColumn),
    Int32(Int32Column),
    Int64(Int64Column),
    Float32(Float32Column),
    Float64(Float64Column),
    String(StringColumn),
    Binary(BinaryColumn),
    Nullable(Box<NullableColumn>),
}

impl TypedColumn {
    pub fn len(&self) -> usize {
        match self {
            TypedColumn::Bool(c) => c.len(),
            TypedColumn::Int32(c) => c.len(),
            TypedColumn::Int64(c) => c.len(),
            TypedColumn::Float32(c) => c.len(),
            TypedColumn::Float64(c) => c.len(),
            TypedColumn::String(c) => c.len(),
            TypedColumn::Binary(c) => c.len(),
            TypedColumn::Nullable(c) => c.len(),
        }
    }

    pub fn select(&self, selection: &SelectionVector) -> TypedColumn {
        match self {
            TypedColumn::Bool(c) => TypedColumn::Bool(c.select(selection)),
            TypedColumn::Int32(c) => TypedColumn::Int32(c.select(selection)),
            TypedColumn::Int64(c) => TypedColumn::Int64(c.select(selection)),
            TypedColumn::Float32(c) => TypedColumn::Float32(c.select(selection)),
            TypedColumn::Float64(c) => TypedColumn::Float64(c.select(selection)),
            TypedColumn::String(c) => TypedColumn::String(c.select(selection)),
            TypedColumn::Binary(c) => TypedColumn::Binary(c.select(selection)),
            TypedColumn::Nullable(c) => TypedColumn::Nullable(Box::new(c.select(selection))),
        }
    }
}

/// SIMD-optimized i64 column
#[derive(Debug, Clone)]
pub struct Int64Column {
    data: Vec<i64>,
}

impl Int64Column {
    pub fn new() -> Self {
        Self { data: Vec::new() }
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
        }
    }

    pub fn from_vec(data: Vec<i64>) -> Self {
        Self { data }
    }

    pub fn push(&mut self, value: i64) {
        self.data.push(value);
    }

    pub fn get(&self, index: usize) -> i64 {
        self.data[index]
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn as_slice(&self) -> &[i64] {
        &self.data
    }

    pub fn select(&self, selection: &SelectionVector) -> Self {
        let data: Vec<i64> = selection
            .iter()
            .map(|&i| self.data[i as usize])
            .collect();
        Self { data }
    }

    /// SIMD-accelerated comparison
    #[cfg(target_arch = "x86_64")]
    pub fn compare_scalar_eq(&self, scalar: i64) -> BitVec {
        use std::arch::x86_64::*;

        let mut result = BitVec::with_capacity(self.len());
        let chunks = self.data.chunks_exact(4);
        let remainder = chunks.remainder();

        unsafe {
            let scalar_vec = _mm256_set1_epi64x(scalar);

            for chunk in chunks {
                let data_vec = _mm256_loadu_si256(chunk.as_ptr() as *const __m256i);
                let cmp = _mm256_cmpeq_epi64(data_vec, scalar_vec);
                let mask = _mm256_movemask_pd(_mm256_castsi256_pd(cmp));

                for i in 0..4 {
                    result.push((mask & (1 << i)) != 0);
                }
            }
        }

        for &val in remainder {
            result.push(val == scalar);
        }

        result
    }

    /// SIMD-accelerated comparison (less than)
    #[cfg(target_arch = "x86_64")]
    pub fn compare_scalar_lt(&self, scalar: i64) -> BitVec {
        use std::arch::x86_64::*;

        let mut result = BitVec::with_capacity(self.len());
        let chunks = self.data.chunks_exact(4);
        let remainder = chunks.remainder();

        unsafe {
            let scalar_vec = _mm256_set1_epi64x(scalar);

            for chunk in chunks {
                let data_vec = _mm256_loadu_si256(chunk.as_ptr() as *const __m256i);
                let cmp = _mm256_cmpgt_epi64(scalar_vec, data_vec);
                let mask = _mm256_movemask_pd(_mm256_castsi256_pd(cmp));

                for i in 0..4 {
                    result.push((mask & (1 << i)) != 0);
                }
            }
        }

        for &val in remainder {
            result.push(val < scalar);
        }

        result
    }

    /// Fallback comparison for non-x86
    #[cfg(not(target_arch = "x86_64"))]
    pub fn compare_scalar_eq(&self, scalar: i64) -> BitVec {
        self.data.iter().map(|&v| v == scalar).collect()
    }

    #[cfg(not(target_arch = "x86_64"))]
    pub fn compare_scalar_lt(&self, scalar: i64) -> BitVec {
        self.data.iter().map(|&v| v < scalar).collect()
    }

    /// SIMD sum aggregation
    #[cfg(target_arch = "x86_64")]
    pub fn sum(&self) -> i64 {
        use std::arch::x86_64::*;

        let chunks = self.data.chunks_exact(4);
        let remainder = chunks.remainder();

        let mut sum = 0i64;

        unsafe {
            let mut acc = _mm256_setzero_si256();

            for chunk in chunks {
                let data_vec = _mm256_loadu_si256(chunk.as_ptr() as *const __m256i);
                acc = _mm256_add_epi64(acc, data_vec);
            }

            // Horizontal sum
            let arr: [i64; 4] = std::mem::transmute(acc);
            sum = arr[0] + arr[1] + arr[2] + arr[3];
        }

        sum + remainder.iter().sum::<i64>()
    }

    #[cfg(not(target_arch = "x86_64"))]
    pub fn sum(&self) -> i64 {
        self.data.iter().sum()
    }
}
```

### Vectorized Predicate Evaluation

```rust
/// Evaluates predicates on column batches
pub struct VectorizedPredicateEvaluator {
    batch_size: usize,
}

impl VectorizedPredicateEvaluator {
    pub fn new(batch_size: usize) -> Self {
        Self { batch_size }
    }

    /// Evaluate a predicate on a column batch
    pub fn evaluate(
        &self,
        batch: &ColumnBatch,
        predicate: &Predicate,
    ) -> Result<SelectionVector, QueryError> {
        match predicate {
            Predicate::Comparison { column, op, value } => {
                self.evaluate_comparison(batch, column, op, value)
            }
            Predicate::And(left, right) => {
                let left_sel = self.evaluate(batch, left)?;
                let right_sel = self.evaluate(batch, right)?;
                Ok(left_sel.intersect(&right_sel))
            }
            Predicate::Or(left, right) => {
                let left_sel = self.evaluate(batch, left)?;
                let right_sel = self.evaluate(batch, right)?;
                Ok(left_sel.union(&right_sel))
            }
            Predicate::Not(inner) => {
                let inner_sel = self.evaluate(batch, inner)?;
                self.invert_selection(batch.len, &inner_sel)
            }
            Predicate::In { column, values } => {
                self.evaluate_in(batch, column, values)
            }
            Predicate::IsNull(column) => {
                self.evaluate_is_null(batch, column)
            }
            Predicate::Between { column, low, high } => {
                self.evaluate_between(batch, column, low, high)
            }
        }
    }

    fn evaluate_comparison(
        &self,
        batch: &ColumnBatch,
        column: &ComponentTypeId,
        op: &ComparisonOp,
        value: &Value,
    ) -> Result<SelectionVector, QueryError> {
        let col = batch
            .columns
            .get(column)
            .ok_or_else(|| QueryError::ComponentNotFound(*column))?;

        let bitmap = match (col, value) {
            (TypedColumn::Int64(c), Value::Int64(v)) => match op {
                ComparisonOp::Eq => c.compare_scalar_eq(*v),
                ComparisonOp::Lt => c.compare_scalar_lt(*v),
                ComparisonOp::Gt => c.compare_scalar_gt(*v),
                ComparisonOp::Le => c.compare_scalar_le(*v),
                ComparisonOp::Ge => c.compare_scalar_ge(*v),
                ComparisonOp::Ne => c.compare_scalar_ne(*v),
            },
            (TypedColumn::Float64(c), Value::Float64(v)) => match op {
                ComparisonOp::Eq => c.compare_scalar_eq(*v),
                ComparisonOp::Lt => c.compare_scalar_lt(*v),
                _ => unimplemented!(),
            },
            (TypedColumn::String(c), Value::String(v)) => match op {
                ComparisonOp::Eq => c.compare_scalar_eq(v),
                _ => unimplemented!(),
            },
            _ => return Err(QueryError::Internal("Type mismatch".into())),
        };

        Ok(SelectionVector::from_bitmap(&bitmap))
    }

    fn evaluate_in(
        &self,
        batch: &ColumnBatch,
        column: &ComponentTypeId,
        values: &[Value],
    ) -> Result<SelectionVector, QueryError> {
        let col = batch
            .columns
            .get(column)
            .ok_or_else(|| QueryError::ComponentNotFound(*column))?;

        match col {
            TypedColumn::Int64(c) => {
                let value_set: HashSet<i64> = values
                    .iter()
                    .filter_map(|v| match v {
                        Value::Int64(i) => Some(*i),
                        _ => None,
                    })
                    .collect();

                let bitmap: BitVec = c
                    .as_slice()
                    .iter()
                    .map(|v| value_set.contains(v))
                    .collect();

                Ok(SelectionVector::from_bitmap(&bitmap))
            }
            _ => unimplemented!(),
        }
    }

    fn invert_selection(
        &self,
        total_len: usize,
        selection: &SelectionVector,
    ) -> Result<SelectionVector, QueryError> {
        let selected: HashSet<u32> = selection.iter().copied().collect();
        let indices: Vec<u32> = (0..total_len as u32)
            .filter(|i| !selected.contains(i))
            .collect();
        Ok(SelectionVector { indices })
    }
}
```

### Batch Processing Pipeline

```rust
/// Pipeline for processing column batches
pub struct BatchPipeline {
    stages: Vec<Box<dyn BatchStage>>,
    batch_size: usize,
}

pub trait BatchStage: Send + Sync {
    fn process(&self, batch: ColumnBatch) -> Result<ColumnBatch, QueryError>;
    fn name(&self) -> &str;
}

impl BatchPipeline {
    pub fn new(batch_size: usize) -> Self {
        Self {
            stages: Vec::new(),
            batch_size,
        }
    }

    pub fn add_stage<S: BatchStage + 'static>(&mut self, stage: S) {
        self.stages.push(Box::new(stage));
    }

    pub fn process(&self, mut batch: ColumnBatch) -> Result<ColumnBatch, QueryError> {
        for stage in &self.stages {
            batch = stage.process(batch)?;

            if batch.len == 0 {
                break;
            }
        }
        Ok(batch)
    }
}

/// Stage that applies a filter predicate
pub struct FilterStage {
    predicate: Predicate,
    evaluator: VectorizedPredicateEvaluator,
}

impl FilterStage {
    pub fn new(predicate: Predicate, batch_size: usize) -> Self {
        Self {
            predicate,
            evaluator: VectorizedPredicateEvaluator::new(batch_size),
        }
    }
}

impl BatchStage for FilterStage {
    fn process(&self, mut batch: ColumnBatch) -> Result<ColumnBatch, QueryError> {
        let selection = self.evaluator.evaluate(&batch, &self.predicate)?;
        batch.apply_selection(selection);
        Ok(batch.compact())
    }

    fn name(&self) -> &str {
        "Filter"
    }
}

/// Stage that projects specific columns
pub struct ProjectStage {
    columns: Vec<ComponentTypeId>,
}

impl ProjectStage {
    pub fn new(columns: Vec<ComponentTypeId>) -> Self {
        Self { columns }
    }
}

impl BatchStage for ProjectStage {
    fn process(&self, batch: ColumnBatch) -> Result<ColumnBatch, QueryError> {
        let mut new_batch = ColumnBatch::new(batch.capacity);
        new_batch.entity_ids = batch.entity_ids;
        new_batch.len = batch.len;

        for col_id in &self.columns {
            if let Some(column) = batch.columns.get(col_id) {
                new_batch.columns.insert(*col_id, column.clone());
            }
        }

        Ok(new_batch)
    }

    fn name(&self) -> &str {
        "Project"
    }
}
```

### Vectorized Executor

```rust
/// Executor that processes in vectorized batches
pub struct VectorizedExecutor {
    source: Box<dyn PlanExecutor>,
    pipeline: BatchPipeline,
    component_loader: Arc<ComponentLoader>,
    batch_size: usize,
}

impl VectorizedExecutor {
    pub fn new(
        source: Box<dyn PlanExecutor>,
        pipeline: BatchPipeline,
        component_loader: Arc<ComponentLoader>,
        batch_size: usize,
    ) -> Self {
        Self {
            source,
            pipeline,
            component_loader,
            batch_size,
        }
    }

    fn load_batch_components(
        &self,
        entity_ids: &[EntityId],
        required_columns: &[ComponentTypeId],
    ) -> Result<HashMap<ComponentTypeId, TypedColumn>, QueryError> {
        let mut columns = HashMap::new();

        for &type_id in required_columns {
            let column = self.component_loader.load_column(entity_ids, type_id)?;
            columns.insert(type_id, column);
        }

        Ok(columns)
    }
}

impl PlanExecutor for VectorizedExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        match self.source.next_batch()? {
            Some(batch) => {
                // Convert to column batch
                let mut col_batch = ColumnBatch::with_entities(batch.entity_ids);

                // Load required component columns
                let required_cols = self.pipeline.required_columns();
                let columns = self.load_batch_components(
                    &col_batch.entity_ids.data.iter().map(|&id| EntityId(id)).collect::<Vec<_>>(),
                    &required_cols,
                )?;

                for (type_id, column) in columns {
                    col_batch.add_column(type_id, column);
                }

                // Process through pipeline
                let result = self.pipeline.process(col_batch)?;

                // Convert back to EntityBatch
                let entity_ids: Vec<EntityId> = result.entity_iter().collect();

                if entity_ids.is_empty() {
                    // Try next source batch
                    self.next_batch()
                } else {
                    Ok(Some(EntityBatch::new(entity_ids)))
                }
            }
            None => Ok(None),
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.source.reset()
    }

    fn stats(&self) -> NodeExecutionStats {
        self.source.stats()
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.source.estimated_cardinality()
    }
}
```

## Implementation Tasks

1. **Column Batch Structure** (3 hours)
   - Implement `ColumnBatch` and related types
   - Implement `SelectionVector`
   - Add memory layout optimizations

2. **Typed Columns** (4 hours)
   - Implement all typed column variants
   - Add SIMD comparisons for numeric types
   - Implement select/filter operations

3. **Predicate Evaluation** (3 hours)
   - Implement `VectorizedPredicateEvaluator`
   - Add all comparison operators
   - Optimize AND/OR evaluation

4. **Batch Pipeline** (2 hours)
   - Implement `BatchPipeline`
   - Add `FilterStage` and `ProjectStage`
   - Add stage composition

5. **Vectorized Executor** (2 hours)
   - Implement `VectorizedExecutor`
   - Integrate with component loader
   - Handle pipeline execution

6. **Testing & Benchmarks** (2 hours)
   - Unit tests for all column types
   - SIMD operation tests
   - Performance benchmarks vs row-based

## Acceptance Criteria

- [ ] Column-oriented batch processing works correctly
- [ ] SIMD operations provide measurable speedup
- [ ] Predicate evaluation is vectorized
- [ ] Memory usage is efficient (no unnecessary copies)
- [ ] Batch size of 1000 is the default
- [ ] All tests pass with >90% coverage

## Dependencies

- TICKET-10-002: Iterator-Based Execution Model

## Estimated Effort

**Total: 16 hours**

## Labels

`sprint-10` `query-executor` `vectorized` `simd` `performance`
