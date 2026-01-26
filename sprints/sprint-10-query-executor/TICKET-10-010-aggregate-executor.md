# TICKET-10-010: Aggregate Executor

## Overview

Implement the `AggregateExecutor` that performs aggregation operations including GROUP BY, COUNT, SUM, MIN, MAX, and AVG. This executor supports both streaming aggregation for simple counts and hash-based aggregation for grouped results.

## Goals

- Implement all standard aggregate functions
- Support GROUP BY with multiple keys
- Enable streaming aggregation for count/exists
- Optimize memory usage for large cardinality groups
- Support HAVING clause filtering

## Technical Design

### Aggregate Function Types

```rust
use std::sync::Arc;
use std::collections::HashMap;

/// Supported aggregate functions
#[derive(Debug, Clone)]
pub enum AggregateFunction {
    /// Count of entities
    Count,

    /// Count of distinct values
    CountDistinct(FieldPath),

    /// Sum of numeric field
    Sum(FieldPath),

    /// Minimum value
    Min(FieldPath),

    /// Maximum value
    Max(FieldPath),

    /// Average value
    Avg(FieldPath),

    /// First value in group
    First(FieldPath),

    /// Last value in group
    Last(FieldPath),

    /// Collect values into array
    Collect(FieldPath),

    /// Standard deviation
    StdDev(FieldPath),

    /// Variance
    Variance(FieldPath),
}

/// Aggregate query specification
#[derive(Debug, Clone)]
pub struct AggregateSpec {
    /// Fields to group by (empty = aggregate all)
    pub group_by: Vec<GroupKey>,

    /// Aggregate functions to compute
    pub aggregates: Vec<NamedAggregate>,

    /// HAVING clause filter
    pub having: Option<HavingPredicate>,

    /// Order results by aggregate
    pub order_by: Option<AggregateOrdering>,

    /// Limit number of groups
    pub limit: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct GroupKey {
    /// Component type containing the field
    pub component_type: ComponentTypeId,

    /// Field path within component
    pub field_path: FieldPath,

    /// Optional alias
    pub alias: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NamedAggregate {
    /// The aggregate function
    pub function: AggregateFunction,

    /// Output alias
    pub alias: String,
}

#[derive(Debug, Clone)]
pub enum HavingPredicate {
    /// Aggregate value comparison
    Comparison {
        aggregate_alias: String,
        op: ComparisonOp,
        value: Value,
    },

    /// Logical AND
    And(Box<HavingPredicate>, Box<HavingPredicate>),

    /// Logical OR
    Or(Box<HavingPredicate>, Box<HavingPredicate>),
}

#[derive(Debug, Clone)]
pub struct AggregateOrdering {
    pub aggregate_alias: String,
    pub descending: bool,
}
```

### Aggregate Accumulator

```rust
/// Accumulator for computing aggregate values
pub trait Accumulator: Send + Sync {
    /// Add a value to the accumulator
    fn accumulate(&mut self, value: &Value) -> Result<(), QueryError>;

    /// Get the current aggregate value
    fn value(&self) -> Value;

    /// Reset the accumulator
    fn reset(&mut self);

    /// Merge with another accumulator (for parallel aggregation)
    fn merge(&mut self, other: &dyn Accumulator) -> Result<(), QueryError>;

    /// Clone as boxed trait object
    fn clone_box(&self) -> Box<dyn Accumulator>;
}

/// Count accumulator
#[derive(Debug, Clone, Default)]
pub struct CountAccumulator {
    count: u64,
}

impl Accumulator for CountAccumulator {
    fn accumulate(&mut self, _value: &Value) -> Result<(), QueryError> {
        self.count += 1;
        Ok(())
    }

    fn value(&self) -> Value {
        Value::Int64(self.count as i64)
    }

    fn reset(&mut self) {
        self.count = 0;
    }

    fn merge(&mut self, other: &dyn Accumulator) -> Result<(), QueryError> {
        if let Value::Int64(n) = other.value() {
            self.count += n as u64;
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }
}

/// Sum accumulator for numeric types
#[derive(Debug, Clone)]
pub struct SumAccumulator {
    sum: f64,
    field_path: FieldPath,
}

impl SumAccumulator {
    pub fn new(field_path: FieldPath) -> Self {
        Self { sum: 0.0, field_path }
    }
}

impl Accumulator for SumAccumulator {
    fn accumulate(&mut self, value: &Value) -> Result<(), QueryError> {
        match value {
            Value::Int64(n) => self.sum += *n as f64,
            Value::Float64(f) => self.sum += f,
            Value::Int32(n) => self.sum += *n as f64,
            Value::Float32(f) => self.sum += *f as f64,
            _ => {}
        }
        Ok(())
    }

    fn value(&self) -> Value {
        Value::Float64(self.sum)
    }

    fn reset(&mut self) {
        self.sum = 0.0;
    }

    fn merge(&mut self, other: &dyn Accumulator) -> Result<(), QueryError> {
        if let Value::Float64(n) = other.value() {
            self.sum += n;
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }
}

/// Min accumulator
#[derive(Debug, Clone)]
pub struct MinAccumulator {
    min: Option<Value>,
    field_path: FieldPath,
}

impl MinAccumulator {
    pub fn new(field_path: FieldPath) -> Self {
        Self { min: None, field_path }
    }
}

impl Accumulator for MinAccumulator {
    fn accumulate(&mut self, value: &Value) -> Result<(), QueryError> {
        if value != &Value::Null {
            self.min = Some(match &self.min {
                None => value.clone(),
                Some(current) if value < current => value.clone(),
                Some(current) => current.clone(),
            });
        }
        Ok(())
    }

    fn value(&self) -> Value {
        self.min.clone().unwrap_or(Value::Null)
    }

    fn reset(&mut self) {
        self.min = None;
    }

    fn merge(&mut self, other: &dyn Accumulator) -> Result<(), QueryError> {
        let other_value = other.value();
        if other_value != Value::Null {
            self.accumulate(&other_value)?;
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }
}

/// Max accumulator
#[derive(Debug, Clone)]
pub struct MaxAccumulator {
    max: Option<Value>,
    field_path: FieldPath,
}

impl MaxAccumulator {
    pub fn new(field_path: FieldPath) -> Self {
        Self { max: None, field_path }
    }
}

impl Accumulator for MaxAccumulator {
    fn accumulate(&mut self, value: &Value) -> Result<(), QueryError> {
        if value != &Value::Null {
            self.max = Some(match &self.max {
                None => value.clone(),
                Some(current) if value > current => value.clone(),
                Some(current) => current.clone(),
            });
        }
        Ok(())
    }

    fn value(&self) -> Value {
        self.max.clone().unwrap_or(Value::Null)
    }

    fn reset(&mut self) {
        self.max = None;
    }

    fn merge(&mut self, other: &dyn Accumulator) -> Result<(), QueryError> {
        let other_value = other.value();
        if other_value != Value::Null {
            self.accumulate(&other_value)?;
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }
}

/// Average accumulator (tracks sum and count)
#[derive(Debug, Clone)]
pub struct AvgAccumulator {
    sum: f64,
    count: u64,
    field_path: FieldPath,
}

impl AvgAccumulator {
    pub fn new(field_path: FieldPath) -> Self {
        Self { sum: 0.0, count: 0, field_path }
    }
}

impl Accumulator for AvgAccumulator {
    fn accumulate(&mut self, value: &Value) -> Result<(), QueryError> {
        match value {
            Value::Int64(n) => {
                self.sum += *n as f64;
                self.count += 1;
            }
            Value::Float64(f) => {
                self.sum += f;
                self.count += 1;
            }
            _ => {}
        }
        Ok(())
    }

    fn value(&self) -> Value {
        if self.count == 0 {
            Value::Null
        } else {
            Value::Float64(self.sum / self.count as f64)
        }
    }

    fn reset(&mut self) {
        self.sum = 0.0;
        self.count = 0;
    }

    fn merge(&mut self, other: &dyn Accumulator) -> Result<(), QueryError> {
        if let Some(avg_acc) = (other as &dyn std::any::Any).downcast_ref::<AvgAccumulator>() {
            self.sum += avg_acc.sum;
            self.count += avg_acc.count;
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }
}

/// Count distinct accumulator
#[derive(Debug, Clone)]
pub struct CountDistinctAccumulator {
    seen: HashSet<Value>,
    field_path: FieldPath,
}

impl CountDistinctAccumulator {
    pub fn new(field_path: FieldPath) -> Self {
        Self {
            seen: HashSet::new(),
            field_path,
        }
    }
}

impl Accumulator for CountDistinctAccumulator {
    fn accumulate(&mut self, value: &Value) -> Result<(), QueryError> {
        if value != &Value::Null {
            self.seen.insert(value.clone());
        }
        Ok(())
    }

    fn value(&self) -> Value {
        Value::Int64(self.seen.len() as i64)
    }

    fn reset(&mut self) {
        self.seen.clear();
    }

    fn merge(&mut self, other: &dyn Accumulator) -> Result<(), QueryError> {
        if let Some(cd_acc) = (other as &dyn std::any::Any).downcast_ref::<CountDistinctAccumulator>() {
            self.seen.extend(cd_acc.seen.iter().cloned());
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }
}
```

### Aggregate Result

```rust
/// Result of an aggregate query
#[derive(Debug, Clone)]
pub struct AggregateResult {
    /// Group key values (empty for ungrouped)
    pub group_values: Vec<Value>,

    /// Aggregate values (in same order as spec)
    pub aggregate_values: Vec<Value>,

    /// Number of entities in this group
    pub group_size: usize,
}

impl AggregateResult {
    pub fn get_aggregate(&self, alias: &str, spec: &AggregateSpec) -> Option<&Value> {
        spec.aggregates
            .iter()
            .position(|a| a.alias == alias)
            .map(|i| &self.aggregate_values[i])
    }
}
```

### Aggregate Executor

```rust
/// Executor for aggregate queries
pub struct AggregateExecutor {
    /// Source executor
    source: Box<dyn PlanExecutor>,

    /// Component storage for field access
    component_storage: Arc<ComponentStorage>,

    /// Aggregate specification
    spec: AggregateSpec,

    /// Group hash table
    groups: HashMap<Vec<Value>, GroupAccumulators>,

    /// Whether aggregation is complete
    aggregation_complete: bool,

    /// Result iterator
    result_iter: Option<std::vec::IntoIter<AggregateResult>>,

    /// Snapshot version
    snapshot_version: u64,

    /// Statistics
    stats: AggregateStats,
}

struct GroupAccumulators {
    accumulators: Vec<Box<dyn Accumulator>>,
    count: usize,
}

#[derive(Debug, Default)]
struct AggregateStats {
    entities_processed: usize,
    groups_created: usize,
    groups_output: usize,
    execution_time: Duration,
}

impl AggregateExecutor {
    pub fn new(
        source: Box<dyn PlanExecutor>,
        component_storage: Arc<ComponentStorage>,
        spec: AggregateSpec,
    ) -> Self {
        Self {
            source,
            component_storage,
            spec,
            groups: HashMap::new(),
            aggregation_complete: false,
            result_iter: None,
            snapshot_version: 0,
            stats: AggregateStats::default(),
        }
    }

    pub fn with_snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }

    /// Create accumulators for a new group
    fn create_accumulators(&self) -> Vec<Box<dyn Accumulator>> {
        self.spec.aggregates
            .iter()
            .map(|agg| self.create_accumulator(&agg.function))
            .collect()
    }

    fn create_accumulator(&self, func: &AggregateFunction) -> Box<dyn Accumulator> {
        match func {
            AggregateFunction::Count => Box::new(CountAccumulator::default()),
            AggregateFunction::CountDistinct(path) => {
                Box::new(CountDistinctAccumulator::new(path.clone()))
            }
            AggregateFunction::Sum(path) => Box::new(SumAccumulator::new(path.clone())),
            AggregateFunction::Min(path) => Box::new(MinAccumulator::new(path.clone())),
            AggregateFunction::Max(path) => Box::new(MaxAccumulator::new(path.clone())),
            AggregateFunction::Avg(path) => Box::new(AvgAccumulator::new(path.clone())),
            _ => Box::new(CountAccumulator::default()),
        }
    }

    /// Extract group key from entity
    fn extract_group_key(&self, entity_id: EntityId) -> Result<Vec<Value>, QueryError> {
        if self.spec.group_by.is_empty() {
            return Ok(vec![]); // Single group for ungrouped aggregation
        }

        let mut key = Vec::with_capacity(self.spec.group_by.len());

        for group_key in &self.spec.group_by {
            let component = self.component_storage.get_component(
                entity_id,
                group_key.component_type,
                self.snapshot_version,
            )?;

            let value = match component {
                Some(c) => c.get_field_value(&group_key.field_path.segments)?,
                None => Value::Null,
            };

            key.push(value);
        }

        Ok(key)
    }

    /// Extract field values for aggregation
    fn extract_aggregate_values(
        &self,
        entity_id: EntityId,
    ) -> Result<Vec<Option<Value>>, QueryError> {
        let mut values = Vec::with_capacity(self.spec.aggregates.len());

        for agg in &self.spec.aggregates {
            let value = match &agg.function {
                AggregateFunction::Count => Some(Value::Int64(1)),
                AggregateFunction::Sum(path)
                | AggregateFunction::Min(path)
                | AggregateFunction::Max(path)
                | AggregateFunction::Avg(path)
                | AggregateFunction::CountDistinct(path) => {
                    self.extract_field_value(entity_id, path)?
                }
                _ => Some(Value::Null),
            };
            values.push(value);
        }

        Ok(values)
    }

    fn extract_field_value(
        &self,
        entity_id: EntityId,
        path: &FieldPath,
    ) -> Result<Option<Value>, QueryError> {
        // Need component type from path
        // For simplicity, assume first segment is component type
        // In practice, this would be resolved during query planning
        Ok(Some(Value::Null))
    }

    /// Run aggregation over all source data
    fn aggregate(&mut self) -> Result<(), QueryError> {
        while let Some(batch) = self.source.next_batch()? {
            for entity_id in batch.entity_ids {
                self.stats.entities_processed += 1;

                let group_key = self.extract_group_key(entity_id)?;
                let agg_values = self.extract_aggregate_values(entity_id)?;

                let group = self.groups.entry(group_key).or_insert_with(|| {
                    self.stats.groups_created += 1;
                    GroupAccumulators {
                        accumulators: self.create_accumulators(),
                        count: 0,
                    }
                });

                group.count += 1;

                for (i, value) in agg_values.into_iter().enumerate() {
                    if let Some(v) = value {
                        group.accumulators[i].accumulate(&v)?;
                    }
                }
            }
        }

        self.aggregation_complete = true;
        Ok(())
    }

    /// Build results from accumulated groups
    fn build_results(&mut self) -> Vec<AggregateResult> {
        let mut results: Vec<AggregateResult> = self.groups
            .drain()
            .map(|(group_values, group)| {
                let aggregate_values = group.accumulators
                    .iter()
                    .map(|acc| acc.value())
                    .collect();

                AggregateResult {
                    group_values,
                    aggregate_values,
                    group_size: group.count,
                }
            })
            .collect();

        // Apply HAVING filter
        if let Some(having) = &self.spec.having {
            results.retain(|r| self.evaluate_having(r, having));
        }

        // Apply ordering
        if let Some(ordering) = &self.spec.order_by {
            if let Some(idx) = self.spec.aggregates.iter().position(|a| a.alias == ordering.aggregate_alias) {
                results.sort_by(|a, b| {
                    let cmp = a.aggregate_values[idx].partial_cmp(&b.aggregate_values[idx])
                        .unwrap_or(std::cmp::Ordering::Equal);
                    if ordering.descending { cmp.reverse() } else { cmp }
                });
            }
        }

        // Apply limit
        if let Some(limit) = self.spec.limit {
            results.truncate(limit);
        }

        self.stats.groups_output = results.len();
        results
    }

    fn evaluate_having(&self, result: &AggregateResult, having: &HavingPredicate) -> bool {
        match having {
            HavingPredicate::Comparison { aggregate_alias, op, value } => {
                if let Some(agg_value) = result.get_aggregate(aggregate_alias, &self.spec) {
                    match op {
                        ComparisonOp::Eq => agg_value == value,
                        ComparisonOp::Ne => agg_value != value,
                        ComparisonOp::Lt => agg_value < value,
                        ComparisonOp::Le => agg_value <= value,
                        ComparisonOp::Gt => agg_value > value,
                        ComparisonOp::Ge => agg_value >= value,
                    }
                } else {
                    false
                }
            }
            HavingPredicate::And(left, right) => {
                self.evaluate_having(result, left) && self.evaluate_having(result, right)
            }
            HavingPredicate::Or(left, right) => {
                self.evaluate_having(result, left) || self.evaluate_having(result, right)
            }
        }
    }
}

impl PlanExecutor for AggregateExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        let start = Instant::now();

        // Aggregate all data on first call
        if !self.aggregation_complete {
            self.aggregate()?;
            let results = self.build_results();
            self.result_iter = Some(results.into_iter());
        }

        // Note: AggregateExecutor doesn't return EntityBatch directly
        // It returns aggregate results. The actual implementation would
        // need a different return type or conversion layer.

        self.stats.execution_time += start.elapsed();

        // For compatibility, return empty when done
        Ok(None)
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.source.reset()?;
        self.groups.clear();
        self.aggregation_complete = false;
        self.result_iter = None;
        self.stats = AggregateStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "Aggregate".to_string(),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.entities_processed,
            rows_output: self.stats.groups_output,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        if self.spec.group_by.is_empty() {
            Some(1) // Single aggregate result
        } else {
            None // Cannot estimate distinct groups
        }
    }
}
```

### Streaming Count Executor

```rust
/// Optimized executor for simple COUNT queries
pub struct CountExecutor {
    source: Box<dyn PlanExecutor>,
    count: Option<usize>,
    stats: AggregateStats,
}

impl CountExecutor {
    pub fn new(source: Box<dyn PlanExecutor>) -> Self {
        Self {
            source,
            count: None,
            stats: AggregateStats::default(),
        }
    }

    pub fn get_count(&mut self) -> Result<usize, QueryError> {
        if let Some(c) = self.count {
            return Ok(c);
        }

        let mut count = 0;
        while let Some(batch) = self.source.next_batch()? {
            count += batch.len();
            self.stats.entities_processed += batch.len();
        }

        self.count = Some(count);
        Ok(count)
    }
}

impl PlanExecutor for CountExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        // Count executor doesn't produce batches
        Ok(None)
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.source.reset()?;
        self.count = None;
        self.stats = AggregateStats::default();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "Count".to_string(),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.entities_processed,
            rows_output: 1,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        Some(1)
    }
}
```

### Builder

```rust
pub struct AggregateBuilder {
    source: Option<Box<dyn PlanExecutor>>,
    component_storage: Arc<ComponentStorage>,
    group_by: Vec<GroupKey>,
    aggregates: Vec<NamedAggregate>,
    having: Option<HavingPredicate>,
    order_by: Option<AggregateOrdering>,
    limit: Option<usize>,
    snapshot_version: u64,
}

impl AggregateBuilder {
    pub fn new(component_storage: Arc<ComponentStorage>) -> Self {
        Self {
            source: None,
            component_storage,
            group_by: Vec::new(),
            aggregates: Vec::new(),
            having: None,
            order_by: None,
            limit: None,
            snapshot_version: 0,
        }
    }

    pub fn source(mut self, source: Box<dyn PlanExecutor>) -> Self {
        self.source = Some(source);
        self
    }

    pub fn group_by(
        mut self,
        component_type: ComponentTypeId,
        field: &str,
        alias: Option<&str>,
    ) -> Self {
        self.group_by.push(GroupKey {
            component_type,
            field_path: FieldPath::new(field),
            alias: alias.map(String::from),
        });
        self
    }

    pub fn count(mut self, alias: &str) -> Self {
        self.aggregates.push(NamedAggregate {
            function: AggregateFunction::Count,
            alias: alias.to_string(),
        });
        self
    }

    pub fn sum(mut self, field: &str, alias: &str) -> Self {
        self.aggregates.push(NamedAggregate {
            function: AggregateFunction::Sum(FieldPath::new(field)),
            alias: alias.to_string(),
        });
        self
    }

    pub fn min(mut self, field: &str, alias: &str) -> Self {
        self.aggregates.push(NamedAggregate {
            function: AggregateFunction::Min(FieldPath::new(field)),
            alias: alias.to_string(),
        });
        self
    }

    pub fn max(mut self, field: &str, alias: &str) -> Self {
        self.aggregates.push(NamedAggregate {
            function: AggregateFunction::Max(FieldPath::new(field)),
            alias: alias.to_string(),
        });
        self
    }

    pub fn avg(mut self, field: &str, alias: &str) -> Self {
        self.aggregates.push(NamedAggregate {
            function: AggregateFunction::Avg(FieldPath::new(field)),
            alias: alias.to_string(),
        });
        self
    }

    pub fn having(mut self, predicate: HavingPredicate) -> Self {
        self.having = Some(predicate);
        self
    }

    pub fn order_by(mut self, alias: &str, descending: bool) -> Self {
        self.order_by = Some(AggregateOrdering {
            aggregate_alias: alias.to_string(),
            descending,
        });
        self
    }

    pub fn limit(mut self, n: usize) -> Self {
        self.limit = Some(n);
        self
    }

    pub fn build(self) -> Result<AggregateExecutor, QueryError> {
        let source = self.source.ok_or_else(|| {
            QueryError::InvalidPlan("Source executor required".into())
        })?;

        let spec = AggregateSpec {
            group_by: self.group_by,
            aggregates: self.aggregates,
            having: self.having,
            order_by: self.order_by,
            limit: self.limit,
        };

        Ok(AggregateExecutor::new(source, self.component_storage, spec)
            .with_snapshot(self.snapshot_version))
    }
}
```

## Implementation Tasks

1. **Accumulator Framework** (3 hours)
   - Define Accumulator trait
   - Implement all standard accumulators
   - Add merge support for parallel execution

2. **AggregateExecutor** (3 hours)
   - Implement hash-based grouping
   - Add group key extraction
   - Implement value extraction

3. **HAVING and Ordering** (2 hours)
   - Implement HAVING filter
   - Add result ordering
   - Add limit support

4. **Streaming Count** (1 hour)
   - Implement optimized count
   - Add early termination support

5. **Builder Pattern** (1 hour)
   - Implement fluent builder
   - Add convenience methods

6. **Testing** (2 hours)
   - Test all aggregate functions
   - Test GROUP BY scenarios
   - Performance benchmarks

## Acceptance Criteria

- [ ] All aggregate functions work correctly
- [ ] GROUP BY produces correct groups
- [ ] HAVING filters results correctly
- [ ] Ordering works on aggregate values
- [ ] Streaming count is optimized
- [ ] All tests pass with >90% coverage

## Dependencies

- TICKET-10-002: Iterator-Based Execution Model

## Estimated Effort

**Total: 12 hours**

## Labels

`sprint-10` `query-executor` `aggregate` `group-by` `analytics`
