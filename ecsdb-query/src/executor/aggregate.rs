//! Aggregate executor for ECSdb.
//!
//! This module provides the `AggregateExecutor` that performs aggregation
//! operations including GROUP BY, COUNT, SUM, MIN, MAX, and AVG. Supports
//! both streaming aggregation for simple counts and hash-based aggregation
//! for grouped results.
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::executor::{AggregateBuilder, VecExecutor};
//!
//! let source = VecExecutor::new(entity_ids, 100);
//! let executor = AggregateBuilder::new()
//!     .source(Box::new(source))
//!     .count("total")
//!     .build()?;
//! ```

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::component_filter::{ComponentTypeId, FieldPath, Value};
use super::plan_executor::{EntityBatch, PlanExecutor};
use super::query::{NodeExecutionStats, QueryError, QueryResult};

/// Supported aggregate functions.
#[derive(Debug, Clone, PartialEq)]
pub enum AggregateFunction {
    /// Count of entities.
    Count,

    /// Count of distinct values.
    CountDistinct(FieldPath),

    /// Sum of numeric field.
    Sum(FieldPath),

    /// Minimum value.
    Min(FieldPath),

    /// Maximum value.
    Max(FieldPath),

    /// Average value.
    Avg(FieldPath),

    /// First value in group.
    First(FieldPath),

    /// Last value in group.
    Last(FieldPath),

    /// Collect values into array.
    Collect(FieldPath),
}

impl AggregateFunction {
    /// Get the field path this function operates on, if any.
    pub fn field_path(&self) -> Option<&FieldPath> {
        match self {
            AggregateFunction::Count => None,
            AggregateFunction::CountDistinct(p)
            | AggregateFunction::Sum(p)
            | AggregateFunction::Min(p)
            | AggregateFunction::Max(p)
            | AggregateFunction::Avg(p)
            | AggregateFunction::First(p)
            | AggregateFunction::Last(p)
            | AggregateFunction::Collect(p) => Some(p),
        }
    }

    /// Get the function name.
    pub fn name(&self) -> &'static str {
        match self {
            AggregateFunction::Count => "count",
            AggregateFunction::CountDistinct(_) => "count_distinct",
            AggregateFunction::Sum(_) => "sum",
            AggregateFunction::Min(_) => "min",
            AggregateFunction::Max(_) => "max",
            AggregateFunction::Avg(_) => "avg",
            AggregateFunction::First(_) => "first",
            AggregateFunction::Last(_) => "last",
            AggregateFunction::Collect(_) => "collect",
        }
    }
}

/// A group key for GROUP BY operations.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupKey {
    /// Component type containing the field.
    pub component_type: ComponentTypeId,

    /// Field path within component.
    pub field_path: FieldPath,

    /// Optional alias.
    pub alias: Option<String>,
}

impl GroupKey {
    /// Create a new group key.
    pub fn new(component_type: ComponentTypeId, field_path: FieldPath) -> Self {
        Self {
            component_type,
            field_path,
            alias: None,
        }
    }

    /// Create a group key with an alias.
    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.alias = Some(alias.into());
        self
    }
}

/// A named aggregate function.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedAggregate {
    /// The aggregate function.
    pub function: AggregateFunction,

    /// Output alias.
    pub alias: String,
}

impl NamedAggregate {
    /// Create a new named aggregate.
    pub fn new(function: AggregateFunction, alias: impl Into<String>) -> Self {
        Self {
            function,
            alias: alias.into(),
        }
    }
}

/// Comparison operator for HAVING predicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComparisonOp {
    /// Equal.
    Eq,
    /// Not equal.
    Ne,
    /// Less than.
    Lt,
    /// Less than or equal.
    Le,
    /// Greater than.
    Gt,
    /// Greater than or equal.
    Ge,
}

/// A predicate for HAVING clauses.
#[derive(Debug, Clone, PartialEq)]
pub enum HavingPredicate {
    /// Aggregate value comparison.
    Comparison {
        /// Alias of the aggregate to compare.
        aggregate_alias: String,
        /// Comparison operator.
        op: ComparisonOp,
        /// Value to compare against.
        value: Value,
    },

    /// Logical AND.
    And(Box<HavingPredicate>, Box<HavingPredicate>),

    /// Logical OR.
    Or(Box<HavingPredicate>, Box<HavingPredicate>),

    /// Logical NOT.
    Not(Box<HavingPredicate>),
}

impl HavingPredicate {
    /// Create an equality comparison.
    pub fn eq(alias: impl Into<String>, value: Value) -> Self {
        Self::Comparison {
            aggregate_alias: alias.into(),
            op: ComparisonOp::Eq,
            value,
        }
    }

    /// Create a greater-than comparison.
    pub fn gt(alias: impl Into<String>, value: Value) -> Self {
        Self::Comparison {
            aggregate_alias: alias.into(),
            op: ComparisonOp::Gt,
            value,
        }
    }

    /// Create a less-than comparison.
    pub fn lt(alias: impl Into<String>, value: Value) -> Self {
        Self::Comparison {
            aggregate_alias: alias.into(),
            op: ComparisonOp::Lt,
            value,
        }
    }

    /// Create a greater-than-or-equal comparison.
    pub fn ge(alias: impl Into<String>, value: Value) -> Self {
        Self::Comparison {
            aggregate_alias: alias.into(),
            op: ComparisonOp::Ge,
            value,
        }
    }

    /// Create a less-than-or-equal comparison.
    pub fn le(alias: impl Into<String>, value: Value) -> Self {
        Self::Comparison {
            aggregate_alias: alias.into(),
            op: ComparisonOp::Le,
            value,
        }
    }

    /// Combine with AND.
    pub fn and(self, other: HavingPredicate) -> Self {
        Self::And(Box::new(self), Box::new(other))
    }

    /// Combine with OR.
    pub fn or(self, other: HavingPredicate) -> Self {
        Self::Or(Box::new(self), Box::new(other))
    }

    /// Negate the predicate.
    pub fn negate(self) -> Self {
        Self::Not(Box::new(self))
    }
}

/// Ordering specification for aggregate results.
#[derive(Debug, Clone, PartialEq)]
pub struct AggregateOrdering {
    /// Alias of the aggregate to order by.
    pub aggregate_alias: String,
    /// Whether to sort descending.
    pub descending: bool,
}

impl AggregateOrdering {
    /// Create ascending ordering.
    pub fn asc(alias: impl Into<String>) -> Self {
        Self {
            aggregate_alias: alias.into(),
            descending: false,
        }
    }

    /// Create descending ordering.
    pub fn desc(alias: impl Into<String>) -> Self {
        Self {
            aggregate_alias: alias.into(),
            descending: true,
        }
    }
}

/// Aggregate query specification.
#[derive(Debug, Clone, Default)]
pub struct AggregateSpec {
    /// Fields to group by (empty = aggregate all).
    pub group_by: Vec<GroupKey>,

    /// Aggregate functions to compute.
    pub aggregates: Vec<NamedAggregate>,

    /// HAVING clause filter.
    pub having: Option<HavingPredicate>,

    /// Order results by aggregate.
    pub order_by: Option<AggregateOrdering>,

    /// Limit number of groups.
    pub limit: Option<usize>,
}

impl AggregateSpec {
    /// Create a new empty aggregate spec.
    pub fn new() -> Self {
        Self::default()
    }

    /// Check if this is a simple count (no grouping).
    pub fn is_simple_count(&self) -> bool {
        self.group_by.is_empty()
            && self.aggregates.len() == 1
            && matches!(self.aggregates[0].function, AggregateFunction::Count)
            && self.having.is_none()
    }

    /// Get the index of an aggregate by alias.
    pub fn get_aggregate_index(&self, alias: &str) -> Option<usize> {
        self.aggregates.iter().position(|a| a.alias == alias)
    }
}

/// Result of an aggregate query.
#[derive(Debug, Clone, PartialEq)]
pub struct AggregateResult {
    /// Group key values (empty for ungrouped).
    pub group_values: Vec<Value>,

    /// Aggregate values (in same order as spec).
    pub aggregate_values: Vec<Value>,

    /// Number of entities in this group.
    pub group_size: usize,
}

impl AggregateResult {
    /// Create a new aggregate result.
    pub fn new(
        group_values: Vec<Value>,
        aggregate_values: Vec<Value>,
        group_size: usize,
    ) -> Self {
        Self {
            group_values,
            aggregate_values,
            group_size,
        }
    }

    /// Get an aggregate value by alias.
    pub fn get_aggregate(&self, alias: &str, spec: &AggregateSpec) -> Option<&Value> {
        spec.get_aggregate_index(alias)
            .map(|i| &self.aggregate_values[i])
    }

    /// Get a group key value by index.
    pub fn get_group_value(&self, index: usize) -> Option<&Value> {
        self.group_values.get(index)
    }
}

// ============================================================================
// Accumulators
// ============================================================================

/// Accumulator for computing aggregate values.
pub trait Accumulator: Send + Sync {
    /// Add a value to the accumulator.
    fn accumulate(&mut self, value: &Value) -> QueryResult<()>;

    /// Get the current aggregate value.
    fn value(&self) -> Value;

    /// Reset the accumulator.
    fn reset(&mut self);

    /// Merge with another accumulator (for parallel aggregation).
    fn merge(&mut self, other: &dyn Accumulator) -> QueryResult<()>;

    /// Clone as boxed trait object.
    fn clone_box(&self) -> Box<dyn Accumulator>;

    /// Get as Any for downcasting.
    fn as_any(&self) -> &dyn Any;
}

/// Count accumulator.
#[derive(Debug, Clone, Default)]
pub struct CountAccumulator {
    count: u64,
}

impl CountAccumulator {
    /// Create a new count accumulator.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get the current count.
    pub fn count(&self) -> u64 {
        self.count
    }
}

impl Accumulator for CountAccumulator {
    fn accumulate(&mut self, _value: &Value) -> QueryResult<()> {
        self.count += 1;
        Ok(())
    }

    fn value(&self) -> Value {
        Value::int(self.count as i64)
    }

    fn reset(&mut self) {
        self.count = 0;
    }

    fn merge(&mut self, other: &dyn Accumulator) -> QueryResult<()> {
        if let Some(other_count) = other.as_any().downcast_ref::<CountAccumulator>() {
            self.count += other_count.count;
        } else if let Some(n) = other.value().as_i64() {
            self.count += n as u64;
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Sum accumulator for numeric types.
#[derive(Debug, Clone)]
pub struct SumAccumulator {
    sum: f64,
    has_value: bool,
}

impl SumAccumulator {
    /// Create a new sum accumulator.
    pub fn new() -> Self {
        Self {
            sum: 0.0,
            has_value: false,
        }
    }

    /// Get the current sum.
    pub fn sum(&self) -> f64 {
        self.sum
    }
}

impl Default for SumAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl Accumulator for SumAccumulator {
    fn accumulate(&mut self, value: &Value) -> QueryResult<()> {
        if let Some(n) = value.as_f64() {
            self.sum += n;
            self.has_value = true;
        } else if let Some(n) = value.as_i64() {
            self.sum += n as f64;
            self.has_value = true;
        }
        Ok(())
    }

    fn value(&self) -> Value {
        if self.has_value {
            Value::float(self.sum)
        } else {
            Value::null()
        }
    }

    fn reset(&mut self) {
        self.sum = 0.0;
        self.has_value = false;
    }

    fn merge(&mut self, other: &dyn Accumulator) -> QueryResult<()> {
        if let Some(other_sum) = other.as_any().downcast_ref::<SumAccumulator>() {
            if other_sum.has_value {
                self.sum += other_sum.sum;
                self.has_value = true;
            }
        } else if let Some(n) = other.value().as_f64() {
            self.sum += n;
            self.has_value = true;
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Min accumulator.
#[derive(Debug, Clone)]
pub struct MinAccumulator {
    min: Option<serde_json::Value>,
}

impl MinAccumulator {
    /// Create a new min accumulator.
    pub fn new() -> Self {
        Self { min: None }
    }

    /// Get the current minimum.
    pub fn min(&self) -> Option<&serde_json::Value> {
        self.min.as_ref()
    }
}

impl Default for MinAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl Accumulator for MinAccumulator {
    fn accumulate(&mut self, value: &Value) -> QueryResult<()> {
        if value.is_null() {
            return Ok(());
        }

        let inner = value.inner().clone();
        self.min = Some(match &self.min {
            None => inner,
            Some(current) => {
                if compare_json_values(&inner, current) == std::cmp::Ordering::Less {
                    inner
                } else {
                    current.clone()
                }
            }
        });
        Ok(())
    }

    fn value(&self) -> Value {
        match &self.min {
            Some(v) => Value(v.clone()),
            None => Value::null(),
        }
    }

    fn reset(&mut self) {
        self.min = None;
    }

    fn merge(&mut self, other: &dyn Accumulator) -> QueryResult<()> {
        let other_value = other.value();
        if !other_value.is_null() {
            self.accumulate(&other_value)?;
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Max accumulator.
#[derive(Debug, Clone)]
pub struct MaxAccumulator {
    max: Option<serde_json::Value>,
}

impl MaxAccumulator {
    /// Create a new max accumulator.
    pub fn new() -> Self {
        Self { max: None }
    }

    /// Get the current maximum.
    pub fn max(&self) -> Option<&serde_json::Value> {
        self.max.as_ref()
    }
}

impl Default for MaxAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl Accumulator for MaxAccumulator {
    fn accumulate(&mut self, value: &Value) -> QueryResult<()> {
        if value.is_null() {
            return Ok(());
        }

        let inner = value.inner().clone();
        self.max = Some(match &self.max {
            None => inner,
            Some(current) => {
                if compare_json_values(&inner, current) == std::cmp::Ordering::Greater {
                    inner
                } else {
                    current.clone()
                }
            }
        });
        Ok(())
    }

    fn value(&self) -> Value {
        match &self.max {
            Some(v) => Value(v.clone()),
            None => Value::null(),
        }
    }

    fn reset(&mut self) {
        self.max = None;
    }

    fn merge(&mut self, other: &dyn Accumulator) -> QueryResult<()> {
        let other_value = other.value();
        if !other_value.is_null() {
            self.accumulate(&other_value)?;
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Average accumulator (tracks sum and count).
#[derive(Debug, Clone)]
pub struct AvgAccumulator {
    sum: f64,
    count: u64,
}

impl AvgAccumulator {
    /// Create a new average accumulator.
    pub fn new() -> Self {
        Self { sum: 0.0, count: 0 }
    }

    /// Get the current sum.
    pub fn sum(&self) -> f64 {
        self.sum
    }

    /// Get the current count.
    pub fn count(&self) -> u64 {
        self.count
    }
}

impl Default for AvgAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl Accumulator for AvgAccumulator {
    fn accumulate(&mut self, value: &Value) -> QueryResult<()> {
        if let Some(n) = value.as_f64() {
            self.sum += n;
            self.count += 1;
        } else if let Some(n) = value.as_i64() {
            self.sum += n as f64;
            self.count += 1;
        }
        Ok(())
    }

    fn value(&self) -> Value {
        if self.count == 0 {
            Value::null()
        } else {
            Value::float(self.sum / self.count as f64)
        }
    }

    fn reset(&mut self) {
        self.sum = 0.0;
        self.count = 0;
    }

    fn merge(&mut self, other: &dyn Accumulator) -> QueryResult<()> {
        if let Some(other_avg) = other.as_any().downcast_ref::<AvgAccumulator>() {
            self.sum += other_avg.sum;
            self.count += other_avg.count;
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Count distinct accumulator.
#[derive(Debug, Clone)]
pub struct CountDistinctAccumulator {
    seen: HashSet<String>,
}

impl CountDistinctAccumulator {
    /// Create a new count distinct accumulator.
    pub fn new() -> Self {
        Self {
            seen: HashSet::new(),
        }
    }

    /// Get the number of distinct values seen.
    pub fn distinct_count(&self) -> usize {
        self.seen.len()
    }
}

impl Default for CountDistinctAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl Accumulator for CountDistinctAccumulator {
    fn accumulate(&mut self, value: &Value) -> QueryResult<()> {
        if !value.is_null() {
            // Use JSON string as hash key for simplicity
            self.seen.insert(value.inner().to_string());
        }
        Ok(())
    }

    fn value(&self) -> Value {
        Value::int(self.seen.len() as i64)
    }

    fn reset(&mut self) {
        self.seen.clear();
    }

    fn merge(&mut self, other: &dyn Accumulator) -> QueryResult<()> {
        if let Some(other_cd) = other.as_any().downcast_ref::<CountDistinctAccumulator>() {
            self.seen.extend(other_cd.seen.iter().cloned());
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// First value accumulator.
#[derive(Debug, Clone)]
pub struct FirstAccumulator {
    first: Option<serde_json::Value>,
}

impl FirstAccumulator {
    /// Create a new first accumulator.
    pub fn new() -> Self {
        Self { first: None }
    }
}

impl Default for FirstAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl Accumulator for FirstAccumulator {
    fn accumulate(&mut self, value: &Value) -> QueryResult<()> {
        if self.first.is_none() && !value.is_null() {
            self.first = Some(value.inner().clone());
        }
        Ok(())
    }

    fn value(&self) -> Value {
        match &self.first {
            Some(v) => Value(v.clone()),
            None => Value::null(),
        }
    }

    fn reset(&mut self) {
        self.first = None;
    }

    fn merge(&mut self, other: &dyn Accumulator) -> QueryResult<()> {
        if self.first.is_none() {
            let other_value = other.value();
            if !other_value.is_null() {
                self.first = Some(other_value.into_inner());
            }
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Last value accumulator.
#[derive(Debug, Clone)]
pub struct LastAccumulator {
    last: Option<serde_json::Value>,
}

impl LastAccumulator {
    /// Create a new last accumulator.
    pub fn new() -> Self {
        Self { last: None }
    }
}

impl Default for LastAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl Accumulator for LastAccumulator {
    fn accumulate(&mut self, value: &Value) -> QueryResult<()> {
        if !value.is_null() {
            self.last = Some(value.inner().clone());
        }
        Ok(())
    }

    fn value(&self) -> Value {
        match &self.last {
            Some(v) => Value(v.clone()),
            None => Value::null(),
        }
    }

    fn reset(&mut self) {
        self.last = None;
    }

    fn merge(&mut self, other: &dyn Accumulator) -> QueryResult<()> {
        let other_value = other.value();
        if !other_value.is_null() {
            self.last = Some(other_value.into_inner());
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Collect accumulator - gathers all values into an array.
#[derive(Debug, Clone)]
pub struct CollectAccumulator {
    values: Vec<serde_json::Value>,
}

impl CollectAccumulator {
    /// Create a new collect accumulator.
    pub fn new() -> Self {
        Self { values: Vec::new() }
    }

    /// Get collected values.
    pub fn values(&self) -> &[serde_json::Value] {
        &self.values
    }
}

impl Default for CollectAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl Accumulator for CollectAccumulator {
    fn accumulate(&mut self, value: &Value) -> QueryResult<()> {
        if !value.is_null() {
            self.values.push(value.inner().clone());
        }
        Ok(())
    }

    fn value(&self) -> Value {
        Value(serde_json::Value::Array(self.values.clone()))
    }

    fn reset(&mut self) {
        self.values.clear();
    }

    fn merge(&mut self, other: &dyn Accumulator) -> QueryResult<()> {
        if let Some(other_collect) = other.as_any().downcast_ref::<CollectAccumulator>() {
            self.values.extend(other_collect.values.iter().cloned());
        }
        Ok(())
    }

    fn clone_box(&self) -> Box<dyn Accumulator> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ============================================================================
// Helper Functions
// ============================================================================

/// Compare two JSON values for ordering.
fn compare_json_values(a: &serde_json::Value, b: &serde_json::Value) -> std::cmp::Ordering {
    use serde_json::Value as JV;
    use std::cmp::Ordering;

    match (a, b) {
        (JV::Null, JV::Null) => Ordering::Equal,
        (JV::Null, _) => Ordering::Less,
        (_, JV::Null) => Ordering::Greater,
        (JV::Bool(a), JV::Bool(b)) => a.cmp(b),
        (JV::Number(a), JV::Number(b)) => {
            let a_f = a.as_f64().unwrap_or(0.0);
            let b_f = b.as_f64().unwrap_or(0.0);
            a_f.partial_cmp(&b_f).unwrap_or(Ordering::Equal)
        }
        (JV::String(a), JV::String(b)) => a.cmp(b),
        _ => Ordering::Equal,
    }
}

/// Create an accumulator for an aggregate function.
pub fn create_accumulator(func: &AggregateFunction) -> Box<dyn Accumulator> {
    match func {
        AggregateFunction::Count => Box::new(CountAccumulator::new()),
        AggregateFunction::CountDistinct(_) => Box::new(CountDistinctAccumulator::new()),
        AggregateFunction::Sum(_) => Box::new(SumAccumulator::new()),
        AggregateFunction::Min(_) => Box::new(MinAccumulator::new()),
        AggregateFunction::Max(_) => Box::new(MaxAccumulator::new()),
        AggregateFunction::Avg(_) => Box::new(AvgAccumulator::new()),
        AggregateFunction::First(_) => Box::new(FirstAccumulator::new()),
        AggregateFunction::Last(_) => Box::new(LastAccumulator::new()),
        AggregateFunction::Collect(_) => Box::new(CollectAccumulator::new()),
    }
}

// ============================================================================
// Value Extractor
// ============================================================================

/// Trait for extracting field values from entities.
pub trait ValueExtractor: Send + Sync {
    /// Extract a field value from an entity.
    fn extract(&self, entity_id: Uuid, path: &FieldPath) -> QueryResult<Option<Value>>;

    /// Extract group key values from an entity.
    fn extract_group_key(&self, entity_id: Uuid, keys: &[GroupKey]) -> QueryResult<Vec<Value>>;
}

/// Mock value extractor for testing.
#[derive(Default)]
pub struct MockValueExtractor {
    values: HashMap<(Uuid, String), Value>,
}

impl MockValueExtractor {
    /// Create a new mock extractor.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set a value for an entity/path combination.
    pub fn set_value(&mut self, entity_id: Uuid, path: &str, value: Value) {
        self.values.insert((entity_id, path.to_string()), value);
    }
}

impl ValueExtractor for MockValueExtractor {
    fn extract(&self, entity_id: Uuid, path: &FieldPath) -> QueryResult<Option<Value>> {
        Ok(self.values.get(&(entity_id, path.as_str())).cloned())
    }

    fn extract_group_key(&self, entity_id: Uuid, keys: &[GroupKey]) -> QueryResult<Vec<Value>> {
        let mut result = Vec::with_capacity(keys.len());
        for key in keys {
            let value = self
                .values
                .get(&(entity_id, key.field_path.as_str()))
                .cloned()
                .unwrap_or_else(Value::null);
            result.push(value);
        }
        Ok(result)
    }
}

// ============================================================================
// Group Accumulators
// ============================================================================

/// Accumulators for a single group.
struct GroupAccumulators {
    accumulators: Vec<Box<dyn Accumulator>>,
    count: usize,
}

impl GroupAccumulators {
    fn new(spec: &AggregateSpec) -> Self {
        let accumulators = spec
            .aggregates
            .iter()
            .map(|a| create_accumulator(&a.function))
            .collect();
        Self {
            accumulators,
            count: 0,
        }
    }

    fn accumulate(&mut self, values: &[Option<Value>]) -> QueryResult<()> {
        self.count += 1;
        for (i, value) in values.iter().enumerate() {
            if let Some(v) = value {
                self.accumulators[i].accumulate(v)?;
            }
        }
        Ok(())
    }

    fn into_result(self, group_values: Vec<Value>) -> AggregateResult {
        let aggregate_values = self
            .accumulators
            .iter()
            .map(|acc| acc.value())
            .collect();
        AggregateResult::new(group_values, aggregate_values, self.count)
    }
}

// ============================================================================
// Aggregate Stats
// ============================================================================

/// Statistics for aggregate execution.
#[derive(Debug, Clone, Default)]
pub struct AggregateStats {
    /// Number of entities processed.
    pub entities_processed: usize,
    /// Number of groups created.
    pub groups_created: usize,
    /// Number of groups output (after HAVING filter).
    pub groups_output: usize,
    /// Total execution time.
    pub execution_time: Duration,
}

// ============================================================================
// Aggregate Executor
// ============================================================================

/// Executor for aggregate queries.
pub struct AggregateExecutor {
    /// Source executor.
    source: Box<dyn PlanExecutor>,

    /// Value extractor.
    extractor: Arc<dyn ValueExtractor>,

    /// Aggregate specification.
    spec: AggregateSpec,

    /// Group hash table (key = JSON-serialized group values).
    groups: HashMap<String, (Vec<Value>, GroupAccumulators)>,

    /// Whether aggregation is complete.
    aggregation_complete: bool,

    /// Result iterator.
    result_iter: Option<std::vec::IntoIter<AggregateResult>>,

    /// Statistics.
    stats: AggregateStats,

    /// Start time.
    start_time: Instant,
}

impl AggregateExecutor {
    /// Create a new aggregate executor.
    pub fn new(
        source: Box<dyn PlanExecutor>,
        extractor: Arc<dyn ValueExtractor>,
        spec: AggregateSpec,
    ) -> Self {
        Self {
            source,
            extractor,
            spec,
            groups: HashMap::new(),
            aggregation_complete: false,
            result_iter: None,
            stats: AggregateStats::default(),
            start_time: Instant::now(),
        }
    }

    /// Get aggregate results.
    ///
    /// This consumes all input and returns the aggregated results.
    pub fn get_results(&mut self) -> QueryResult<Vec<AggregateResult>> {
        if !self.aggregation_complete {
            self.aggregate()?;
        }
        Ok(self.build_results())
    }

    /// Get the specification.
    pub fn spec(&self) -> &AggregateSpec {
        &self.spec
    }

    /// Get current statistics.
    pub fn aggregate_stats(&self) -> &AggregateStats {
        &self.stats
    }

    /// Run aggregation over all source data.
    fn aggregate(&mut self) -> QueryResult<()> {
        while let Some(batch) = self.source.next_batch()? {
            for entity_id in batch.entity_ids {
                self.stats.entities_processed += 1;

                // Extract group key
                let group_key = self
                    .extractor
                    .extract_group_key(entity_id, &self.spec.group_by)?;

                // Extract aggregate values
                let agg_values = self.extract_aggregate_values(entity_id)?;

                // Hash the group key
                let key_hash = group_key
                    .iter()
                    .map(|v| v.inner().to_string())
                    .collect::<Vec<_>>()
                    .join("|");

                // Get or create group
                let group = self.groups.entry(key_hash).or_insert_with(|| {
                    self.stats.groups_created += 1;
                    (group_key.clone(), GroupAccumulators::new(&self.spec))
                });

                // Accumulate values
                group.1.accumulate(&agg_values)?;
            }
        }

        self.aggregation_complete = true;
        self.stats.execution_time = self.start_time.elapsed();
        Ok(())
    }

    /// Extract aggregate values from an entity.
    fn extract_aggregate_values(&self, entity_id: Uuid) -> QueryResult<Vec<Option<Value>>> {
        let mut values = Vec::with_capacity(self.spec.aggregates.len());

        for agg in &self.spec.aggregates {
            let value = match &agg.function {
                AggregateFunction::Count => Some(Value::int(1)),
                AggregateFunction::Sum(path)
                | AggregateFunction::Min(path)
                | AggregateFunction::Max(path)
                | AggregateFunction::Avg(path)
                | AggregateFunction::CountDistinct(path)
                | AggregateFunction::First(path)
                | AggregateFunction::Last(path)
                | AggregateFunction::Collect(path) => self.extractor.extract(entity_id, path)?,
            };
            values.push(value);
        }

        Ok(values)
    }

    /// Build results from accumulated groups.
    fn build_results(&mut self) -> Vec<AggregateResult> {
        let mut results: Vec<AggregateResult> = self
            .groups
            .drain()
            .map(|(_, (group_values, group))| group.into_result(group_values))
            .collect();

        // Apply HAVING filter
        if let Some(having) = &self.spec.having {
            results.retain(|r| self.evaluate_having(r, having));
        }

        // Apply ordering
        if let Some(ordering) = &self.spec.order_by {
            if let Some(idx) = self.spec.get_aggregate_index(&ordering.aggregate_alias) {
                results.sort_by(|a, b| {
                    let cmp = compare_json_values(
                        a.aggregate_values[idx].inner(),
                        b.aggregate_values[idx].inner(),
                    );
                    if ordering.descending {
                        cmp.reverse()
                    } else {
                        cmp
                    }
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

    /// Evaluate a HAVING predicate.
    fn evaluate_having(&self, result: &AggregateResult, having: &HavingPredicate) -> bool {
        match having {
            HavingPredicate::Comparison {
                aggregate_alias,
                op,
                value,
            } => {
                if let Some(agg_value) = result.get_aggregate(aggregate_alias, &self.spec) {
                    let cmp = compare_json_values(agg_value.inner(), value.inner());
                    match op {
                        ComparisonOp::Eq => cmp == std::cmp::Ordering::Equal,
                        ComparisonOp::Ne => cmp != std::cmp::Ordering::Equal,
                        ComparisonOp::Lt => cmp == std::cmp::Ordering::Less,
                        ComparisonOp::Le => cmp != std::cmp::Ordering::Greater,
                        ComparisonOp::Gt => cmp == std::cmp::Ordering::Greater,
                        ComparisonOp::Ge => cmp != std::cmp::Ordering::Less,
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
            HavingPredicate::Not(inner) => !self.evaluate_having(result, inner),
        }
    }
}

impl PlanExecutor for AggregateExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        // Aggregate executors don't return entity batches in the traditional sense.
        // They produce aggregate results. For compatibility with PlanExecutor,
        // we return None immediately. Use get_results() to get aggregates.
        if !self.aggregation_complete {
            self.aggregate()?;
            let _ = self.build_results();
        }
        Ok(None)
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.source.reset()?;
        self.groups.clear();
        self.aggregation_complete = false;
        self.result_iter = None;
        self.stats = AggregateStats::default();
        self.start_time = Instant::now();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "Aggregate".to_string(),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.entities_processed,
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

// ============================================================================
// Count Executor
// ============================================================================

/// Optimized executor for simple COUNT queries.
pub struct CountExecutor {
    source: Box<dyn PlanExecutor>,
    count: Option<usize>,
    stats: AggregateStats,
    start_time: Instant,
}

impl CountExecutor {
    /// Create a new count executor.
    pub fn new(source: Box<dyn PlanExecutor>) -> Self {
        Self {
            source,
            count: None,
            stats: AggregateStats::default(),
            start_time: Instant::now(),
        }
    }

    /// Get the count, consuming all input if necessary.
    pub fn get_count(&mut self) -> QueryResult<usize> {
        if let Some(c) = self.count {
            return Ok(c);
        }

        let mut count = 0;
        while let Some(batch) = self.source.next_batch()? {
            count += batch.len();
            self.stats.entities_processed += batch.len();
        }

        self.stats.execution_time = self.start_time.elapsed();
        self.stats.groups_output = 1;
        self.count = Some(count);
        Ok(count)
    }

    /// Check if count has been computed.
    pub fn is_computed(&self) -> bool {
        self.count.is_some()
    }
}

impl PlanExecutor for CountExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        // Count executor doesn't produce batches
        if self.count.is_none() {
            self.get_count()?;
        }
        Ok(None)
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.source.reset()?;
        self.count = None;
        self.stats = AggregateStats::default();
        self.start_time = Instant::now();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: "Count".to_string(),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.entities_processed,
            rows_output: 1,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        Some(1)
    }
}

// ============================================================================
// Builder
// ============================================================================

/// Builder for aggregate executors.
pub struct AggregateBuilder {
    source: Option<Box<dyn PlanExecutor>>,
    extractor: Option<Arc<dyn ValueExtractor>>,
    group_by: Vec<GroupKey>,
    aggregates: Vec<NamedAggregate>,
    having: Option<HavingPredicate>,
    order_by: Option<AggregateOrdering>,
    limit: Option<usize>,
}

impl AggregateBuilder {
    /// Create a new builder.
    pub fn new() -> Self {
        Self {
            source: None,
            extractor: None,
            group_by: Vec::new(),
            aggregates: Vec::new(),
            having: None,
            order_by: None,
            limit: None,
        }
    }

    /// Set the source executor.
    pub fn source(mut self, source: Box<dyn PlanExecutor>) -> Self {
        self.source = Some(source);
        self
    }

    /// Set the value extractor.
    pub fn extractor(mut self, extractor: Arc<dyn ValueExtractor>) -> Self {
        self.extractor = Some(extractor);
        self
    }

    /// Add a GROUP BY key.
    pub fn group_by(
        mut self,
        component_type: ComponentTypeId,
        field: &str,
        alias: Option<&str>,
    ) -> Self {
        let mut key = GroupKey::new(component_type, FieldPath::new(field));
        if let Some(a) = alias {
            key = key.with_alias(a);
        }
        self.group_by.push(key);
        self
    }

    /// Add a COUNT aggregate.
    pub fn count(mut self, alias: &str) -> Self {
        self.aggregates.push(NamedAggregate::new(
            AggregateFunction::Count,
            alias,
        ));
        self
    }

    /// Add a COUNT DISTINCT aggregate.
    pub fn count_distinct(mut self, field: &str, alias: &str) -> Self {
        self.aggregates.push(NamedAggregate::new(
            AggregateFunction::CountDistinct(FieldPath::new(field)),
            alias,
        ));
        self
    }

    /// Add a SUM aggregate.
    pub fn sum(mut self, field: &str, alias: &str) -> Self {
        self.aggregates.push(NamedAggregate::new(
            AggregateFunction::Sum(FieldPath::new(field)),
            alias,
        ));
        self
    }

    /// Add a MIN aggregate.
    pub fn min(mut self, field: &str, alias: &str) -> Self {
        self.aggregates.push(NamedAggregate::new(
            AggregateFunction::Min(FieldPath::new(field)),
            alias,
        ));
        self
    }

    /// Add a MAX aggregate.
    pub fn max(mut self, field: &str, alias: &str) -> Self {
        self.aggregates.push(NamedAggregate::new(
            AggregateFunction::Max(FieldPath::new(field)),
            alias,
        ));
        self
    }

    /// Add an AVG aggregate.
    pub fn avg(mut self, field: &str, alias: &str) -> Self {
        self.aggregates.push(NamedAggregate::new(
            AggregateFunction::Avg(FieldPath::new(field)),
            alias,
        ));
        self
    }

    /// Add a FIRST aggregate.
    pub fn first(mut self, field: &str, alias: &str) -> Self {
        self.aggregates.push(NamedAggregate::new(
            AggregateFunction::First(FieldPath::new(field)),
            alias,
        ));
        self
    }

    /// Add a LAST aggregate.
    pub fn last(mut self, field: &str, alias: &str) -> Self {
        self.aggregates.push(NamedAggregate::new(
            AggregateFunction::Last(FieldPath::new(field)),
            alias,
        ));
        self
    }

    /// Add a COLLECT aggregate.
    pub fn collect(mut self, field: &str, alias: &str) -> Self {
        self.aggregates.push(NamedAggregate::new(
            AggregateFunction::Collect(FieldPath::new(field)),
            alias,
        ));
        self
    }

    /// Set the HAVING clause.
    pub fn having(mut self, predicate: HavingPredicate) -> Self {
        self.having = Some(predicate);
        self
    }

    /// Set ascending ordering.
    pub fn order_by_asc(mut self, alias: &str) -> Self {
        self.order_by = Some(AggregateOrdering::asc(alias));
        self
    }

    /// Set descending ordering.
    pub fn order_by_desc(mut self, alias: &str) -> Self {
        self.order_by = Some(AggregateOrdering::desc(alias));
        self
    }

    /// Set the result limit.
    pub fn limit(mut self, n: usize) -> Self {
        self.limit = Some(n);
        self
    }

    /// Build the aggregate executor.
    pub fn build(self) -> QueryResult<AggregateExecutor> {
        let source = self
            .source
            .ok_or_else(|| QueryError::InvalidPlan("Source executor required".into()))?;

        let extractor = self
            .extractor
            .ok_or_else(|| QueryError::InvalidPlan("Value extractor required".into()))?;

        let spec = AggregateSpec {
            group_by: self.group_by,
            aggregates: self.aggregates,
            having: self.having,
            order_by: self.order_by,
            limit: self.limit,
        };

        Ok(AggregateExecutor::new(source, extractor, spec))
    }

    /// Build a simple count executor if applicable.
    pub fn build_count(self) -> QueryResult<CountExecutor> {
        let source = self
            .source
            .ok_or_else(|| QueryError::InvalidPlan("Source executor required".into()))?;

        Ok(CountExecutor::new(source))
    }
}

impl Default for AggregateBuilder {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::plan_executor::VecExecutor;

    fn make_ids(count: usize) -> Vec<Uuid> {
        (0..count).map(|_| Uuid::new_v4()).collect()
    }

    // ========================================================================
    // Accumulator Tests
    // ========================================================================

    #[test]
    fn test_count_accumulator() {
        let mut acc = CountAccumulator::new();

        acc.accumulate(&Value::int(1)).unwrap();
        acc.accumulate(&Value::int(2)).unwrap();
        acc.accumulate(&Value::int(3)).unwrap();

        assert_eq!(acc.count(), 3);
        assert_eq!(acc.value().as_i64(), Some(3));

        acc.reset();
        assert_eq!(acc.count(), 0);
    }

    #[test]
    fn test_count_accumulator_merge() {
        let mut acc1 = CountAccumulator::new();
        let mut acc2 = CountAccumulator::new();

        acc1.accumulate(&Value::int(1)).unwrap();
        acc1.accumulate(&Value::int(2)).unwrap();

        acc2.accumulate(&Value::int(3)).unwrap();
        acc2.accumulate(&Value::int(4)).unwrap();
        acc2.accumulate(&Value::int(5)).unwrap();

        acc1.merge(&acc2).unwrap();
        assert_eq!(acc1.count(), 5);
    }

    #[test]
    fn test_sum_accumulator() {
        let mut acc = SumAccumulator::new();

        acc.accumulate(&Value::int(10)).unwrap();
        acc.accumulate(&Value::int(20)).unwrap();
        acc.accumulate(&Value::float(30.5)).unwrap();

        assert!((acc.sum() - 60.5).abs() < 0.001);
    }

    #[test]
    fn test_sum_accumulator_null() {
        let mut acc = SumAccumulator::new();
        acc.accumulate(&Value::null()).unwrap();

        assert!(acc.value().is_null());
    }

    #[test]
    fn test_min_accumulator() {
        let mut acc = MinAccumulator::new();

        acc.accumulate(&Value::int(5)).unwrap();
        acc.accumulate(&Value::int(2)).unwrap();
        acc.accumulate(&Value::int(8)).unwrap();

        assert_eq!(acc.value().as_i64(), Some(2));
    }

    #[test]
    fn test_min_accumulator_strings() {
        let mut acc = MinAccumulator::new();

        acc.accumulate(&Value::string("banana")).unwrap();
        acc.accumulate(&Value::string("apple")).unwrap();
        acc.accumulate(&Value::string("cherry")).unwrap();

        assert_eq!(acc.value().as_str(), Some("apple"));
    }

    #[test]
    fn test_max_accumulator() {
        let mut acc = MaxAccumulator::new();

        acc.accumulate(&Value::int(5)).unwrap();
        acc.accumulate(&Value::int(2)).unwrap();
        acc.accumulate(&Value::int(8)).unwrap();

        assert_eq!(acc.value().as_i64(), Some(8));
    }

    #[test]
    fn test_avg_accumulator() {
        let mut acc = AvgAccumulator::new();

        acc.accumulate(&Value::int(10)).unwrap();
        acc.accumulate(&Value::int(20)).unwrap();
        acc.accumulate(&Value::int(30)).unwrap();

        assert!((acc.value().as_f64().unwrap() - 20.0).abs() < 0.001);
    }

    #[test]
    fn test_avg_accumulator_empty() {
        let acc = AvgAccumulator::new();
        assert!(acc.value().is_null());
    }

    #[test]
    fn test_avg_accumulator_merge() {
        let mut acc1 = AvgAccumulator::new();
        let mut acc2 = AvgAccumulator::new();

        acc1.accumulate(&Value::int(10)).unwrap();
        acc1.accumulate(&Value::int(20)).unwrap();

        acc2.accumulate(&Value::int(30)).unwrap();
        acc2.accumulate(&Value::int(40)).unwrap();

        acc1.merge(&acc2).unwrap();
        // (10+20+30+40) / 4 = 25
        assert!((acc1.value().as_f64().unwrap() - 25.0).abs() < 0.001);
    }

    #[test]
    fn test_count_distinct_accumulator() {
        let mut acc = CountDistinctAccumulator::new();

        acc.accumulate(&Value::string("a")).unwrap();
        acc.accumulate(&Value::string("b")).unwrap();
        acc.accumulate(&Value::string("a")).unwrap();
        acc.accumulate(&Value::string("c")).unwrap();
        acc.accumulate(&Value::string("b")).unwrap();

        assert_eq!(acc.distinct_count(), 3);
        assert_eq!(acc.value().as_i64(), Some(3));
    }

    #[test]
    fn test_first_accumulator() {
        let mut acc = FirstAccumulator::new();

        acc.accumulate(&Value::int(1)).unwrap();
        acc.accumulate(&Value::int(2)).unwrap();
        acc.accumulate(&Value::int(3)).unwrap();

        assert_eq!(acc.value().as_i64(), Some(1));
    }

    #[test]
    fn test_last_accumulator() {
        let mut acc = LastAccumulator::new();

        acc.accumulate(&Value::int(1)).unwrap();
        acc.accumulate(&Value::int(2)).unwrap();
        acc.accumulate(&Value::int(3)).unwrap();

        assert_eq!(acc.value().as_i64(), Some(3));
    }

    #[test]
    fn test_collect_accumulator() {
        let mut acc = CollectAccumulator::new();

        acc.accumulate(&Value::int(1)).unwrap();
        acc.accumulate(&Value::int(2)).unwrap();
        acc.accumulate(&Value::int(3)).unwrap();

        let result = acc.value();
        let arr = result.inner().as_array().unwrap();
        assert_eq!(arr.len(), 3);
        assert_eq!(arr[0].as_i64(), Some(1));
        assert_eq!(arr[1].as_i64(), Some(2));
        assert_eq!(arr[2].as_i64(), Some(3));
    }

    // ========================================================================
    // Aggregate Types Tests
    // ========================================================================

    #[test]
    fn test_aggregate_function_name() {
        assert_eq!(AggregateFunction::Count.name(), "count");
        assert_eq!(
            AggregateFunction::Sum(FieldPath::new("x")).name(),
            "sum"
        );
    }

    #[test]
    fn test_aggregate_function_field_path() {
        assert!(AggregateFunction::Count.field_path().is_none());
        assert_eq!(
            AggregateFunction::Sum(FieldPath::new("x")).field_path(),
            Some(&FieldPath::new("x"))
        );
    }

    #[test]
    fn test_group_key() {
        let key = GroupKey::new(1, FieldPath::new("status"))
            .with_alias("user_status");

        assert_eq!(key.component_type, 1);
        assert_eq!(key.field_path.as_str(), "status");
        assert_eq!(key.alias, Some("user_status".to_string()));
    }

    #[test]
    fn test_named_aggregate() {
        let agg = NamedAggregate::new(AggregateFunction::Count, "total");

        assert_eq!(agg.alias, "total");
        assert!(matches!(agg.function, AggregateFunction::Count));
    }

    #[test]
    fn test_having_predicate_builders() {
        let p = HavingPredicate::gt("count", Value::int(10))
            .and(HavingPredicate::lt("count", Value::int(100)));

        assert!(matches!(p, HavingPredicate::And(_, _)));
    }

    #[test]
    fn test_aggregate_ordering() {
        let asc = AggregateOrdering::asc("total");
        assert!(!asc.descending);
        assert_eq!(asc.aggregate_alias, "total");

        let desc = AggregateOrdering::desc("total");
        assert!(desc.descending);
    }

    #[test]
    fn test_aggregate_spec_is_simple_count() {
        let spec = AggregateSpec {
            aggregates: vec![NamedAggregate::new(AggregateFunction::Count, "c")],
            ..Default::default()
        };

        assert!(spec.is_simple_count());

        let spec_with_group = AggregateSpec {
            group_by: vec![GroupKey::new(1, FieldPath::new("x"))],
            aggregates: vec![NamedAggregate::new(AggregateFunction::Count, "c")],
            ..Default::default()
        };

        assert!(!spec_with_group.is_simple_count());
    }

    #[test]
    fn test_aggregate_result() {
        let spec = AggregateSpec {
            aggregates: vec![
                NamedAggregate::new(AggregateFunction::Count, "total"),
                NamedAggregate::new(AggregateFunction::Sum(FieldPath::new("x")), "sum_x"),
            ],
            ..Default::default()
        };

        let result = AggregateResult::new(
            vec![Value::string("group1")],
            vec![Value::int(5), Value::float(100.0)],
            5,
        );

        assert_eq!(result.get_aggregate("total", &spec).unwrap().as_i64(), Some(5));
        assert_eq!(result.get_aggregate("sum_x", &spec).unwrap().as_f64(), Some(100.0));
        assert!(result.get_aggregate("unknown", &spec).is_none());
    }

    // ========================================================================
    // Count Executor Tests
    // ========================================================================

    #[test]
    fn test_count_executor() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids, 3));
        let mut executor = CountExecutor::new(source);

        let count = executor.get_count().unwrap();
        assert_eq!(count, 10);
        assert!(executor.is_computed());

        // Second call should return cached value
        let count2 = executor.get_count().unwrap();
        assert_eq!(count2, 10);
    }

    #[test]
    fn test_count_executor_reset() {
        let ids = make_ids(5);
        let source = Box::new(VecExecutor::new(ids, 2));
        let mut executor = CountExecutor::new(source);

        executor.get_count().unwrap();
        executor.reset().unwrap();

        assert!(!executor.is_computed());
        assert_eq!(executor.get_count().unwrap(), 5);
    }

    #[test]
    fn test_count_executor_stats() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids, 3));
        let mut executor = CountExecutor::new(source);

        executor.get_count().unwrap();

        let stats = executor.stats();
        assert_eq!(stats.node_type, "Count");
        assert_eq!(stats.rows_input, 10);
        assert_eq!(stats.rows_output, 1);
    }

    #[test]
    fn test_count_executor_cardinality() {
        let source = Box::new(VecExecutor::new(vec![], 1));
        let executor = CountExecutor::new(source);

        assert_eq!(executor.estimated_cardinality(), Some(1));
    }

    // ========================================================================
    // Aggregate Executor Tests
    // ========================================================================

    #[test]
    fn test_aggregate_executor_simple_count() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids, 3));
        let extractor = Arc::new(MockValueExtractor::new());

        let spec = AggregateSpec {
            aggregates: vec![NamedAggregate::new(AggregateFunction::Count, "total")],
            ..Default::default()
        };

        let mut executor = AggregateExecutor::new(source, extractor, spec);
        let results = executor.get_results().unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].aggregate_values[0].as_i64(), Some(10));
        assert_eq!(results[0].group_size, 10);
    }

    #[test]
    fn test_aggregate_executor_with_grouping() {
        let ids = make_ids(6);
        let mut extractor = MockValueExtractor::new();

        // Set up group values: 3 entities in "A", 3 in "B"
        for (i, id) in ids.iter().enumerate() {
            let group = if i < 3 { "A" } else { "B" };
            extractor.set_value(*id, "status", Value::string(group));
        }

        let source = Box::new(VecExecutor::new(ids, 2));

        let spec = AggregateSpec {
            group_by: vec![GroupKey::new(1, FieldPath::new("status"))],
            aggregates: vec![NamedAggregate::new(AggregateFunction::Count, "count")],
            ..Default::default()
        };

        let mut executor = AggregateExecutor::new(source, Arc::new(extractor), spec);
        let results = executor.get_results().unwrap();

        assert_eq!(results.len(), 2);
        // Each group should have 3 entities
        for result in &results {
            assert_eq!(result.aggregate_values[0].as_i64(), Some(3));
        }
    }

    #[test]
    fn test_aggregate_executor_sum() {
        let ids = make_ids(5);
        let mut extractor = MockValueExtractor::new();

        // Set values: 10, 20, 30, 40, 50
        for (i, id) in ids.iter().enumerate() {
            extractor.set_value(*id, "value", Value::int((i as i64 + 1) * 10));
        }

        let source = Box::new(VecExecutor::new(ids, 2));

        let spec = AggregateSpec {
            aggregates: vec![NamedAggregate::new(
                AggregateFunction::Sum(FieldPath::new("value")),
                "total",
            )],
            ..Default::default()
        };

        let mut executor = AggregateExecutor::new(source, Arc::new(extractor), spec);
        let results = executor.get_results().unwrap();

        assert_eq!(results.len(), 1);
        // 10 + 20 + 30 + 40 + 50 = 150
        assert!((results[0].aggregate_values[0].as_f64().unwrap() - 150.0).abs() < 0.001);
    }

    #[test]
    fn test_aggregate_executor_having() {
        let ids = make_ids(10);
        let mut extractor = MockValueExtractor::new();

        // Create 5 groups with sizes 1, 2, 3, 4, 5
        for (i, id) in ids.iter().enumerate() {
            let group = if i < 1 {
                "A"
            } else if i < 3 {
                "B"
            } else if i < 6 {
                "C"
            } else if i < 10 {
                "D"
            } else {
                "E"
            };
            extractor.set_value(*id, "group", Value::string(group));
        }

        let source = Box::new(VecExecutor::new(ids, 3));

        let spec = AggregateSpec {
            group_by: vec![GroupKey::new(1, FieldPath::new("group"))],
            aggregates: vec![NamedAggregate::new(AggregateFunction::Count, "count")],
            having: Some(HavingPredicate::ge("count", Value::int(3))),
            ..Default::default()
        };

        let mut executor = AggregateExecutor::new(source, Arc::new(extractor), spec);
        let results = executor.get_results().unwrap();

        // Only groups with count >= 3 should pass
        for result in &results {
            assert!(result.aggregate_values[0].as_i64().unwrap() >= 3);
        }
    }

    #[test]
    fn test_aggregate_executor_ordering() {
        let ids = make_ids(6);
        let mut extractor = MockValueExtractor::new();

        // 2 entities in each of 3 groups with different values
        extractor.set_value(ids[0], "group", Value::string("A"));
        extractor.set_value(ids[0], "value", Value::int(100));
        extractor.set_value(ids[1], "group", Value::string("A"));
        extractor.set_value(ids[1], "value", Value::int(100));

        extractor.set_value(ids[2], "group", Value::string("B"));
        extractor.set_value(ids[2], "value", Value::int(50));
        extractor.set_value(ids[3], "group", Value::string("B"));
        extractor.set_value(ids[3], "value", Value::int(50));

        extractor.set_value(ids[4], "group", Value::string("C"));
        extractor.set_value(ids[4], "value", Value::int(75));
        extractor.set_value(ids[5], "group", Value::string("C"));
        extractor.set_value(ids[5], "value", Value::int(75));

        let source = Box::new(VecExecutor::new(ids, 2));

        let spec = AggregateSpec {
            group_by: vec![GroupKey::new(1, FieldPath::new("group"))],
            aggregates: vec![NamedAggregate::new(
                AggregateFunction::Sum(FieldPath::new("value")),
                "total",
            )],
            order_by: Some(AggregateOrdering::desc("total")),
            ..Default::default()
        };

        let mut executor = AggregateExecutor::new(source, Arc::new(extractor), spec);
        let results = executor.get_results().unwrap();

        assert_eq!(results.len(), 3);
        // Should be ordered: A (200) > C (150) > B (100)
        assert!((results[0].aggregate_values[0].as_f64().unwrap() - 200.0).abs() < 0.001);
        assert!((results[1].aggregate_values[0].as_f64().unwrap() - 150.0).abs() < 0.001);
        assert!((results[2].aggregate_values[0].as_f64().unwrap() - 100.0).abs() < 0.001);
    }

    #[test]
    fn test_aggregate_executor_limit() {
        let ids = make_ids(10);
        let mut extractor = MockValueExtractor::new();

        // 10 different groups
        for (i, id) in ids.iter().enumerate() {
            extractor.set_value(*id, "group", Value::int(i as i64));
        }

        let source = Box::new(VecExecutor::new(ids, 3));

        let spec = AggregateSpec {
            group_by: vec![GroupKey::new(1, FieldPath::new("group"))],
            aggregates: vec![NamedAggregate::new(AggregateFunction::Count, "count")],
            limit: Some(5),
            ..Default::default()
        };

        let mut executor = AggregateExecutor::new(source, Arc::new(extractor), spec);
        let results = executor.get_results().unwrap();

        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_aggregate_executor_stats() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids, 3));
        let extractor = Arc::new(MockValueExtractor::new());

        let spec = AggregateSpec {
            aggregates: vec![NamedAggregate::new(AggregateFunction::Count, "total")],
            ..Default::default()
        };

        let mut executor = AggregateExecutor::new(source, extractor, spec);
        executor.get_results().unwrap();

        let stats = executor.stats();
        assert_eq!(stats.node_type, "Aggregate");
        assert_eq!(stats.rows_input, 10);
        assert_eq!(stats.rows_output, 1);
    }

    #[test]
    fn test_aggregate_executor_reset() {
        let ids = make_ids(5);
        let source = Box::new(VecExecutor::new(ids.clone(), 2));
        let extractor = Arc::new(MockValueExtractor::new());

        let spec = AggregateSpec {
            aggregates: vec![NamedAggregate::new(AggregateFunction::Count, "total")],
            ..Default::default()
        };

        let mut executor = AggregateExecutor::new(source, extractor.clone(), spec.clone());
        let results1 = executor.get_results().unwrap();
        assert_eq!(results1[0].aggregate_values[0].as_i64(), Some(5));

        // Reset and add more entities
        executor.reset().unwrap();

        // Note: VecExecutor is internal, so reset will replay same entities
        let results2 = executor.get_results().unwrap();
        assert_eq!(results2[0].aggregate_values[0].as_i64(), Some(5));
    }

    // ========================================================================
    // Builder Tests
    // ========================================================================

    #[test]
    fn test_aggregate_builder_count() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids, 3));
        let extractor = Arc::new(MockValueExtractor::new());

        let mut executor = AggregateBuilder::new()
            .source(source)
            .extractor(extractor)
            .count("total")
            .build()
            .unwrap();

        let results = executor.get_results().unwrap();
        assert_eq!(results[0].aggregate_values[0].as_i64(), Some(10));
    }

    #[test]
    fn test_aggregate_builder_multiple_aggregates() {
        let ids = make_ids(5);
        let mut extractor = MockValueExtractor::new();

        for (i, id) in ids.iter().enumerate() {
            extractor.set_value(*id, "x", Value::int((i as i64 + 1) * 10));
        }

        let source = Box::new(VecExecutor::new(ids, 2));

        let mut executor = AggregateBuilder::new()
            .source(source)
            .extractor(Arc::new(extractor))
            .count("total")
            .sum("x", "sum_x")
            .min("x", "min_x")
            .max("x", "max_x")
            .avg("x", "avg_x")
            .build()
            .unwrap();

        let results = executor.get_results().unwrap();
        assert_eq!(results.len(), 1);

        let spec = executor.spec();
        let r = &results[0];

        assert_eq!(r.get_aggregate("total", spec).unwrap().as_i64(), Some(5));
        assert!((r.get_aggregate("sum_x", spec).unwrap().as_f64().unwrap() - 150.0).abs() < 0.001);
        assert!((r.get_aggregate("min_x", spec).unwrap().as_f64().unwrap() - 10.0).abs() < 0.001);
        assert!((r.get_aggregate("max_x", spec).unwrap().as_f64().unwrap() - 50.0).abs() < 0.001);
        assert!((r.get_aggregate("avg_x", spec).unwrap().as_f64().unwrap() - 30.0).abs() < 0.001);
    }

    #[test]
    fn test_aggregate_builder_with_grouping() {
        let ids = make_ids(4);
        let mut extractor = MockValueExtractor::new();

        extractor.set_value(ids[0], "category", Value::string("A"));
        extractor.set_value(ids[1], "category", Value::string("A"));
        extractor.set_value(ids[2], "category", Value::string("B"));
        extractor.set_value(ids[3], "category", Value::string("B"));

        let source = Box::new(VecExecutor::new(ids, 2));

        let mut executor = AggregateBuilder::new()
            .source(source)
            .extractor(Arc::new(extractor))
            .group_by(1, "category", Some("cat"))
            .count("cnt")
            .build()
            .unwrap();

        let results = executor.get_results().unwrap();
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_aggregate_builder_with_having_and_order() {
        let ids = make_ids(6);
        let mut extractor = MockValueExtractor::new();

        // Groups: A(3), B(2), C(1)
        extractor.set_value(ids[0], "g", Value::string("A"));
        extractor.set_value(ids[1], "g", Value::string("A"));
        extractor.set_value(ids[2], "g", Value::string("A"));
        extractor.set_value(ids[3], "g", Value::string("B"));
        extractor.set_value(ids[4], "g", Value::string("B"));
        extractor.set_value(ids[5], "g", Value::string("C"));

        let source = Box::new(VecExecutor::new(ids, 2));

        let mut executor = AggregateBuilder::new()
            .source(source)
            .extractor(Arc::new(extractor))
            .group_by(1, "g", None)
            .count("cnt")
            .having(HavingPredicate::ge("cnt", Value::int(2)))
            .order_by_desc("cnt")
            .build()
            .unwrap();

        let results = executor.get_results().unwrap();

        // Only A(3) and B(2) pass, ordered descending
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].aggregate_values[0].as_i64(), Some(3));
        assert_eq!(results[1].aggregate_values[0].as_i64(), Some(2));
    }

    #[test]
    fn test_aggregate_builder_missing_source() {
        let result = AggregateBuilder::new()
            .extractor(Arc::new(MockValueExtractor::new()))
            .count("total")
            .build();

        assert!(matches!(result, Err(QueryError::InvalidPlan(_))));
    }

    #[test]
    fn test_aggregate_builder_missing_extractor() {
        let source = Box::new(VecExecutor::new(vec![], 1));

        let result = AggregateBuilder::new()
            .source(source)
            .count("total")
            .build();

        assert!(matches!(result, Err(QueryError::InvalidPlan(_))));
    }

    #[test]
    fn test_aggregate_builder_count_only() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids, 3));

        let mut executor = AggregateBuilder::new()
            .source(source)
            .build_count()
            .unwrap();

        assert_eq!(executor.get_count().unwrap(), 10);
    }

    // ========================================================================
    // HAVING Predicate Tests
    // ========================================================================

    #[test]
    fn test_having_predicate_not() {
        let ids = make_ids(4);
        let mut extractor = MockValueExtractor::new();

        extractor.set_value(ids[0], "g", Value::string("A"));
        extractor.set_value(ids[1], "g", Value::string("A"));
        extractor.set_value(ids[2], "g", Value::string("B"));
        extractor.set_value(ids[3], "g", Value::string("B"));

        // A has count=2, B has count=2
        // NOT(count == 2) should filter out everything
        let source = Box::new(VecExecutor::new(ids.clone(), 2));

        let spec = AggregateSpec {
            group_by: vec![GroupKey::new(1, FieldPath::new("g"))],
            aggregates: vec![NamedAggregate::new(AggregateFunction::Count, "cnt")],
            having: Some(HavingPredicate::eq("cnt", Value::int(2)).negate()),
            ..Default::default()
        };

        let mut executor = AggregateExecutor::new(source, Arc::new(extractor), spec);
        let results = executor.get_results().unwrap();

        assert!(results.is_empty());
    }

    #[test]
    fn test_having_predicate_or() {
        let ids = make_ids(6);
        let mut extractor = MockValueExtractor::new();

        // A=3, B=2, C=1
        extractor.set_value(ids[0], "g", Value::string("A"));
        extractor.set_value(ids[1], "g", Value::string("A"));
        extractor.set_value(ids[2], "g", Value::string("A"));
        extractor.set_value(ids[3], "g", Value::string("B"));
        extractor.set_value(ids[4], "g", Value::string("B"));
        extractor.set_value(ids[5], "g", Value::string("C"));

        let source = Box::new(VecExecutor::new(ids, 2));

        // cnt == 1 OR cnt == 3 (should get A and C)
        let having = HavingPredicate::eq("cnt", Value::int(1))
            .or(HavingPredicate::eq("cnt", Value::int(3)));

        let spec = AggregateSpec {
            group_by: vec![GroupKey::new(1, FieldPath::new("g"))],
            aggregates: vec![NamedAggregate::new(AggregateFunction::Count, "cnt")],
            having: Some(having),
            ..Default::default()
        };

        let mut executor = AggregateExecutor::new(source, Arc::new(extractor), spec);
        let results = executor.get_results().unwrap();

        assert_eq!(results.len(), 2);
        let counts: Vec<i64> = results
            .iter()
            .map(|r| r.aggregate_values[0].as_i64().unwrap())
            .collect();
        assert!(counts.contains(&1));
        assert!(counts.contains(&3));
    }
}
