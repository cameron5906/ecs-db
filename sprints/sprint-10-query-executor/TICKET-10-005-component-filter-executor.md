# TICKET-10-005: ComponentFilter Executor

## Overview

Implement the `ComponentFilterExecutor` that performs bitmap index lookups and predicate evaluation on component data. This executor leverages existing indexes for efficient filtering and falls back to sequential scan when indexes are unavailable.

## Goals

- Integrate with bitmap indexes for fast entity lookup
- Implement predicate evaluation on component values
- Support multiple filter conditions (AND, OR, NOT)
- Optimize filter ordering based on selectivity
- Handle sparse and dense component storage

## Technical Design

### ComponentFilterExecutor Structure

```rust
use std::sync::Arc;

/// Executor that filters entities based on component predicates
pub struct ComponentFilterExecutor {
    /// Source executor providing candidate entities
    source: Box<dyn PlanExecutor>,

    /// Predicate to evaluate
    predicate: ComponentPredicate,

    /// Index manager for bitmap lookups
    index_manager: Arc<IndexManager>,

    /// Component storage for value access
    component_storage: Arc<ComponentStorage>,

    /// Snapshot version for reads
    snapshot_version: u64,

    /// Whether index was used
    used_index: bool,

    /// Statistics
    stats: FilterStats,
}

#[derive(Debug, Clone)]
pub enum ComponentPredicate {
    /// Entity has a specific component type
    HasComponent(ComponentTypeId),

    /// Entity does not have a component type
    NotHasComponent(ComponentTypeId),

    /// Component value matches condition
    ValueCondition {
        component_type: ComponentTypeId,
        field_path: FieldPath,
        condition: ValueCondition,
    },

    /// Logical AND of predicates
    And(Vec<ComponentPredicate>),

    /// Logical OR of predicates
    Or(Vec<ComponentPredicate>),

    /// Logical NOT of predicate
    Not(Box<ComponentPredicate>),
}

#[derive(Debug, Clone)]
pub enum ValueCondition {
    Eq(Value),
    Ne(Value),
    Lt(Value),
    Le(Value),
    Gt(Value),
    Ge(Value),
    In(Vec<Value>),
    NotIn(Vec<Value>),
    Between(Value, Value),
    Like(String),
    IsNull,
    IsNotNull,
}

#[derive(Debug, Clone)]
pub struct FieldPath {
    pub segments: Vec<String>,
}

impl FieldPath {
    pub fn new(path: &str) -> Self {
        Self {
            segments: path.split('.').map(String::from).collect(),
        }
    }

    pub fn single(name: &str) -> Self {
        Self {
            segments: vec![name.to_string()],
        }
    }
}

#[derive(Debug, Default)]
struct FilterStats {
    entities_evaluated: usize,
    entities_passed: usize,
    index_lookups: usize,
    value_evaluations: usize,
    execution_time: Duration,
}
```

### Index-Based Filtering

```rust
impl ComponentFilterExecutor {
    pub fn new(
        source: Box<dyn PlanExecutor>,
        predicate: ComponentPredicate,
        index_manager: Arc<IndexManager>,
        component_storage: Arc<ComponentStorage>,
    ) -> Self {
        Self {
            source,
            predicate,
            index_manager,
            component_storage,
            snapshot_version: 0,
            used_index: false,
            stats: FilterStats::default(),
        }
    }

    pub fn with_snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }

    /// Try to use bitmap index for filtering
    fn try_index_lookup(&mut self, predicate: &ComponentPredicate) -> Option<RoaringBitmap> {
        match predicate {
            ComponentPredicate::HasComponent(type_id) => {
                self.stats.index_lookups += 1;
                self.index_manager
                    .get_component_bitmap(*type_id, self.snapshot_version)
                    .ok()
            }

            ComponentPredicate::ValueCondition { component_type, field_path, condition } => {
                self.try_value_index_lookup(*component_type, field_path, condition)
            }

            ComponentPredicate::And(predicates) => {
                let bitmaps: Option<Vec<RoaringBitmap>> = predicates
                    .iter()
                    .map(|p| self.try_index_lookup(p))
                    .collect();

                bitmaps.map(|bms| {
                    bms.into_iter()
                        .reduce(|a, b| a & b)
                        .unwrap_or_default()
                })
            }

            ComponentPredicate::Or(predicates) => {
                let bitmaps: Option<Vec<RoaringBitmap>> = predicates
                    .iter()
                    .map(|p| self.try_index_lookup(p))
                    .collect();

                bitmaps.map(|bms| {
                    bms.into_iter()
                        .reduce(|a, b| a | b)
                        .unwrap_or_default()
                })
            }

            ComponentPredicate::Not(inner) => {
                // NOT requires knowing the universe
                None
            }

            ComponentPredicate::NotHasComponent(_) => None,
        }
    }

    fn try_value_index_lookup(
        &mut self,
        component_type: ComponentTypeId,
        field_path: &FieldPath,
        condition: &ValueCondition,
    ) -> Option<RoaringBitmap> {
        // Check if we have an index for this field
        let index = self.index_manager
            .get_field_index(component_type, field_path)?;

        self.stats.index_lookups += 1;

        match condition {
            ValueCondition::Eq(value) => {
                index.lookup_exact(value, self.snapshot_version).ok()
            }

            ValueCondition::In(values) => {
                let bitmaps: Vec<RoaringBitmap> = values
                    .iter()
                    .filter_map(|v| index.lookup_exact(v, self.snapshot_version).ok())
                    .collect();

                Some(bitmaps.into_iter().reduce(|a, b| a | b).unwrap_or_default())
            }

            ValueCondition::Between(low, high) => {
                index.lookup_range(low, high, self.snapshot_version).ok()
            }

            ValueCondition::Lt(value) => {
                index.lookup_less_than(value, self.snapshot_version).ok()
            }

            ValueCondition::Gt(value) => {
                index.lookup_greater_than(value, self.snapshot_version).ok()
            }

            _ => None,
        }
    }
}
```

### Predicate Evaluation

```rust
impl ComponentFilterExecutor {
    /// Evaluate predicate on a single entity
    fn evaluate_predicate(&self, entity_id: EntityId, predicate: &ComponentPredicate) -> Result<bool, QueryError> {
        match predicate {
            ComponentPredicate::HasComponent(type_id) => {
                self.component_storage.has_component(entity_id, *type_id, self.snapshot_version)
            }

            ComponentPredicate::NotHasComponent(type_id) => {
                self.component_storage.has_component(entity_id, *type_id, self.snapshot_version)
                    .map(|has| !has)
            }

            ComponentPredicate::ValueCondition { component_type, field_path, condition } => {
                let component = self.component_storage.get_component(
                    entity_id,
                    *component_type,
                    self.snapshot_version,
                )?;

                match component {
                    Some(comp) => self.evaluate_value_condition(&comp, field_path, condition),
                    None => Ok(false),
                }
            }

            ComponentPredicate::And(predicates) => {
                for pred in predicates {
                    if !self.evaluate_predicate(entity_id, pred)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }

            ComponentPredicate::Or(predicates) => {
                for pred in predicates {
                    if self.evaluate_predicate(entity_id, pred)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }

            ComponentPredicate::Not(inner) => {
                self.evaluate_predicate(entity_id, inner).map(|r| !r)
            }
        }
    }

    fn evaluate_value_condition(
        &self,
        component: &dyn Component,
        field_path: &FieldPath,
        condition: &ValueCondition,
    ) -> Result<bool, QueryError> {
        let value = component.get_field_value(&field_path.segments)?;

        match condition {
            ValueCondition::Eq(expected) => Ok(value == *expected),
            ValueCondition::Ne(expected) => Ok(value != *expected),
            ValueCondition::Lt(expected) => Ok(value < *expected),
            ValueCondition::Le(expected) => Ok(value <= *expected),
            ValueCondition::Gt(expected) => Ok(value > *expected),
            ValueCondition::Ge(expected) => Ok(value >= *expected),

            ValueCondition::In(values) => Ok(values.contains(&value)),
            ValueCondition::NotIn(values) => Ok(!values.contains(&value)),

            ValueCondition::Between(low, high) => {
                Ok(value >= *low && value <= *high)
            }

            ValueCondition::Like(pattern) => {
                match value {
                    Value::String(s) => Ok(self.matches_like_pattern(&s, pattern)),
                    _ => Ok(false),
                }
            }

            ValueCondition::IsNull => Ok(value == Value::Null),
            ValueCondition::IsNotNull => Ok(value != Value::Null),
        }
    }

    fn matches_like_pattern(&self, value: &str, pattern: &str) -> bool {
        let regex_pattern = pattern
            .replace('%', ".*")
            .replace('_', ".");

        regex::Regex::new(&format!("^{}$", regex_pattern))
            .map(|re| re.is_match(value))
            .unwrap_or(false)
    }
}
```

### Batch Filtering

```rust
impl ComponentFilterExecutor {
    /// Filter a batch of entities using vectorized evaluation
    fn filter_batch(&mut self, batch: &EntityBatch) -> Result<EntityBatch, QueryError> {
        // Try bitmap index first
        if let Some(index_result) = self.try_index_lookup(&self.predicate) {
            self.used_index = true;

            let filtered: Vec<EntityId> = batch
                .entity_ids
                .iter()
                .filter(|id| index_result.contains(id.0 as u32))
                .copied()
                .collect();

            self.stats.entities_evaluated += batch.len();
            self.stats.entities_passed += filtered.len();

            return Ok(EntityBatch::new(filtered));
        }

        // Fall back to sequential evaluation
        self.filter_batch_sequential(batch)
    }

    fn filter_batch_sequential(&mut self, batch: &EntityBatch) -> Result<EntityBatch, QueryError> {
        let mut passed = Vec::with_capacity(batch.len());

        for &entity_id in &batch.entity_ids {
            self.stats.entities_evaluated += 1;
            self.stats.value_evaluations += 1;

            if self.evaluate_predicate(entity_id, &self.predicate)? {
                passed.push(entity_id);
                self.stats.entities_passed += 1;
            }
        }

        Ok(EntityBatch::new(passed))
    }
}

impl PlanExecutor for ComponentFilterExecutor {
    fn next_batch(&mut self) -> ExecutorResult<Option<EntityBatch>> {
        let start = Instant::now();

        loop {
            match self.source.next_batch()? {
                Some(batch) => {
                    let filtered = self.filter_batch(&batch)?;

                    if !filtered.is_empty() {
                        self.stats.execution_time += start.elapsed();
                        return Ok(Some(filtered));
                    }
                    // Continue to next batch if all filtered out
                }
                None => {
                    self.stats.execution_time += start.elapsed();
                    return Ok(None);
                }
            }
        }
    }

    fn reset(&mut self) -> ExecutorResult<()> {
        self.source.reset()?;
        self.stats = FilterStats::default();
        self.used_index = false;
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: format!("ComponentFilter(indexed={})", self.used_index),
            execution_time: self.stats.execution_time,
            rows_processed: self.stats.entities_evaluated,
            rows_output: self.stats.entities_passed,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        // Estimate based on predicate selectivity
        self.source.estimated_cardinality().map(|c| {
            let selectivity = self.estimate_selectivity(&self.predicate);
            (c as f64 * selectivity) as usize
        })
    }
}
```

### Selectivity Estimation

```rust
impl ComponentFilterExecutor {
    /// Estimate predicate selectivity (0.0 to 1.0)
    fn estimate_selectivity(&self, predicate: &ComponentPredicate) -> f64 {
        match predicate {
            ComponentPredicate::HasComponent(type_id) => {
                // Use index statistics if available
                self.index_manager
                    .get_component_cardinality(*type_id)
                    .map(|card| card as f64 / self.total_entities() as f64)
                    .unwrap_or(0.5)
            }

            ComponentPredicate::NotHasComponent(_) => 0.5,

            ComponentPredicate::ValueCondition { condition, .. } => {
                match condition {
                    ValueCondition::Eq(_) => 0.01,     // Highly selective
                    ValueCondition::In(values) => 0.01 * values.len() as f64,
                    ValueCondition::Between(_, _) => 0.25,
                    ValueCondition::Lt(_) | ValueCondition::Gt(_) => 0.33,
                    ValueCondition::Le(_) | ValueCondition::Ge(_) => 0.33,
                    ValueCondition::Like(pattern) => {
                        if pattern.starts_with('%') { 0.5 } else { 0.1 }
                    }
                    ValueCondition::IsNull => 0.05,
                    ValueCondition::IsNotNull => 0.95,
                    _ => 0.5,
                }
            }

            ComponentPredicate::And(predicates) => {
                predicates
                    .iter()
                    .map(|p| self.estimate_selectivity(p))
                    .product()
            }

            ComponentPredicate::Or(predicates) => {
                let selectivities: Vec<f64> = predicates
                    .iter()
                    .map(|p| self.estimate_selectivity(p))
                    .collect();

                // P(A or B) = P(A) + P(B) - P(A and B)
                // Simplified: assume independence
                1.0 - selectivities.iter().map(|s| 1.0 - s).product::<f64>()
            }

            ComponentPredicate::Not(inner) => {
                1.0 - self.estimate_selectivity(inner)
            }
        }
    }

    fn total_entities(&self) -> usize {
        self.index_manager.total_entity_count().unwrap_or(1_000_000)
    }
}
```

### Predicate Optimizer

```rust
/// Optimizes predicate evaluation order
pub struct PredicateOptimizer {
    index_manager: Arc<IndexManager>,
}

impl PredicateOptimizer {
    pub fn new(index_manager: Arc<IndexManager>) -> Self {
        Self { index_manager }
    }

    /// Reorder predicates for optimal evaluation
    pub fn optimize(&self, predicate: ComponentPredicate) -> ComponentPredicate {
        match predicate {
            ComponentPredicate::And(mut predicates) => {
                // Sort by selectivity (most selective first)
                predicates.sort_by(|a, b| {
                    let sel_a = self.estimate_selectivity(a);
                    let sel_b = self.estimate_selectivity(b);
                    sel_a.partial_cmp(&sel_b).unwrap_or(std::cmp::Ordering::Equal)
                });

                // Prioritize indexed predicates
                predicates.sort_by_key(|p| !self.has_index(p));

                ComponentPredicate::And(
                    predicates.into_iter().map(|p| self.optimize(p)).collect()
                )
            }

            ComponentPredicate::Or(predicates) => {
                // Sort by selectivity (least selective first for short-circuit)
                let mut sorted = predicates;
                sorted.sort_by(|a, b| {
                    let sel_a = self.estimate_selectivity(a);
                    let sel_b = self.estimate_selectivity(b);
                    sel_b.partial_cmp(&sel_a).unwrap_or(std::cmp::Ordering::Equal)
                });

                ComponentPredicate::Or(
                    sorted.into_iter().map(|p| self.optimize(p)).collect()
                )
            }

            ComponentPredicate::Not(inner) => {
                ComponentPredicate::Not(Box::new(self.optimize(*inner)))
            }

            other => other,
        }
    }

    fn has_index(&self, predicate: &ComponentPredicate) -> bool {
        match predicate {
            ComponentPredicate::HasComponent(type_id) => {
                self.index_manager.has_component_index(*type_id)
            }
            ComponentPredicate::ValueCondition { component_type, field_path, .. } => {
                self.index_manager.has_field_index(*component_type, field_path)
            }
            _ => false,
        }
    }

    fn estimate_selectivity(&self, predicate: &ComponentPredicate) -> f64 {
        // Reuse logic from ComponentFilterExecutor
        0.5 // Simplified for this example
    }
}
```

### Builder

```rust
pub struct ComponentFilterBuilder {
    source: Option<Box<dyn PlanExecutor>>,
    predicates: Vec<ComponentPredicate>,
    index_manager: Arc<IndexManager>,
    component_storage: Arc<ComponentStorage>,
    snapshot_version: u64,
    optimize: bool,
}

impl ComponentFilterBuilder {
    pub fn new(
        index_manager: Arc<IndexManager>,
        component_storage: Arc<ComponentStorage>,
    ) -> Self {
        Self {
            source: None,
            predicates: Vec::new(),
            index_manager,
            component_storage,
            snapshot_version: 0,
            optimize: true,
        }
    }

    pub fn source(mut self, source: Box<dyn PlanExecutor>) -> Self {
        self.source = Some(source);
        self
    }

    pub fn has_component(mut self, type_id: ComponentTypeId) -> Self {
        self.predicates.push(ComponentPredicate::HasComponent(type_id));
        self
    }

    pub fn field_equals(
        mut self,
        component_type: ComponentTypeId,
        field: &str,
        value: Value,
    ) -> Self {
        self.predicates.push(ComponentPredicate::ValueCondition {
            component_type,
            field_path: FieldPath::new(field),
            condition: ValueCondition::Eq(value),
        });
        self
    }

    pub fn snapshot(mut self, version: u64) -> Self {
        self.snapshot_version = version;
        self
    }

    pub fn optimize(mut self, enable: bool) -> Self {
        self.optimize = enable;
        self
    }

    pub fn build(self) -> Result<ComponentFilterExecutor, QueryError> {
        let source = self.source.ok_or_else(|| {
            QueryError::InvalidPlan("Source executor required".into())
        })?;

        let predicate = if self.predicates.len() == 1 {
            self.predicates.into_iter().next().unwrap()
        } else {
            ComponentPredicate::And(self.predicates)
        };

        let predicate = if self.optimize {
            PredicateOptimizer::new(self.index_manager.clone()).optimize(predicate)
        } else {
            predicate
        };

        Ok(ComponentFilterExecutor::new(
            source,
            predicate,
            self.index_manager,
            self.component_storage,
        ).with_snapshot(self.snapshot_version))
    }
}
```

## Implementation Tasks

1. **Core Executor** (3 hours)
   - Implement `ComponentFilterExecutor`
   - Add predicate types
   - Integrate with source executor

2. **Index Integration** (3 hours)
   - Implement bitmap index lookups
   - Add field index support
   - Handle missing indexes

3. **Predicate Evaluation** (3 hours)
   - Implement all value conditions
   - Add LIKE pattern matching
   - Handle nested field paths

4. **Selectivity Estimation** (2 hours)
   - Implement selectivity estimates
   - Add cardinality stats integration
   - Optimize predicate ordering

5. **Builder Pattern** (1 hour)
   - Implement fluent builder
   - Add convenience methods
   - Integrate optimizer

6. **Testing** (2 hours)
   - Unit tests for all predicates
   - Index vs sequential tests
   - Performance benchmarks

## Acceptance Criteria

- [ ] Component presence filtering works
- [ ] Value-based filtering works correctly
- [ ] Bitmap indexes are used when available
- [ ] Predicate optimization improves performance
- [ ] LIKE patterns work correctly
- [ ] All tests pass with >90% coverage

## Dependencies

- TICKET-10-002: Iterator-Based Execution Model
- Sprint 7: Index Manager

## Estimated Effort

**Total: 14 hours**

## Labels

`sprint-10` `query-executor` `filter` `bitmap-index` `predicate`
