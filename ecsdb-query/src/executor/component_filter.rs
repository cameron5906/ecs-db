//! Component filter executor for ECSdb.
//!
//! This module provides the `ComponentFilterExecutor` that performs bitmap index
//! lookups and predicate evaluation on component data. It leverages existing indexes
//! for efficient filtering and falls back to sequential scan when indexes are unavailable.
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::executor::{ComponentFilterExecutor, ComponentPredicate, VecExecutor};
//!
//! // Create a filter that finds entities with a specific component
//! let source = Box::new(VecExecutor::new(entity_ids, 100));
//! let predicate = ComponentPredicate::HasComponent(1);
//! let mut executor = ComponentFilterExecutor::new(source, predicate);
//!
//! while let Some(batch) = executor.next_batch()? {
//!     println!("Found {} entities", batch.len());
//! }
//! ```

use std::cmp::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ecsdb_index::bitmap::ComponentBitmapIndex;
use roaring::RoaringBitmap;
use uuid::Uuid;

use super::plan_executor::{EntityBatch, PlanExecutor};
use super::query::{NodeExecutionStats, QueryError, QueryResult};

/// Component type identifier (maps to bitmap component IDs).
pub type ComponentTypeId = u32;

/// A path to a field within a component for nested property access.
///
/// Supports dot-notation paths like "position.x" or "inventory.items.0.name".
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FieldPath {
    /// Path segments (e.g., ["position", "x"]).
    pub segments: Vec<String>,
}

impl FieldPath {
    /// Create a new field path from a dot-separated string.
    ///
    /// # Example
    /// ```rust,ignore
    /// let path = FieldPath::new("position.x");
    /// assert_eq!(path.segments, vec!["position", "x"]);
    /// ```
    pub fn new(path: &str) -> Self {
        Self {
            segments: path.split('.').map(String::from).collect(),
        }
    }

    /// Create a single-segment field path.
    pub fn single(name: &str) -> Self {
        Self {
            segments: vec![name.to_string()],
        }
    }

    /// Create an empty field path (root).
    pub fn root() -> Self {
        Self {
            segments: Vec::new(),
        }
    }

    /// Check if the path is empty.
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// Get the number of segments.
    pub fn len(&self) -> usize {
        self.segments.len()
    }

    /// Get the path as a dot-separated string.
    pub fn as_str(&self) -> String {
        self.segments.join(".")
    }

    /// Append a segment to the path.
    pub fn push(&mut self, segment: impl Into<String>) {
        self.segments.push(segment.into());
    }

    /// Create a new path with an appended segment.
    pub fn with_segment(&self, segment: impl Into<String>) -> Self {
        let mut new_path = self.clone();
        new_path.push(segment);
        new_path
    }

    /// Extract a value from JSON using this path.
    pub fn extract_from(&self, value: &serde_json::Value) -> Option<serde_json::Value> {
        let mut current = value;
        for segment in &self.segments {
            current = match current {
                serde_json::Value::Object(map) => map.get(segment)?,
                serde_json::Value::Array(arr) => {
                    let index: usize = segment.parse().ok()?;
                    arr.get(index)?
                }
                _ => return None,
            };
        }
        Some(current.clone())
    }
}

impl std::fmt::Display for FieldPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl From<&str> for FieldPath {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl From<String> for FieldPath {
    fn from(s: String) -> Self {
        Self::new(&s)
    }
}

/// A value used in predicate comparisons.
///
/// This is a thin wrapper around `serde_json::Value` that provides
/// comparison operations.
#[derive(Debug, Clone, PartialEq)]
pub struct Value(pub serde_json::Value);

impl Value {
    /// Create a null value.
    pub fn null() -> Self {
        Self(serde_json::Value::Null)
    }

    /// Create a boolean value.
    pub fn bool(b: bool) -> Self {
        Self(serde_json::Value::Bool(b))
    }

    /// Create an integer value.
    pub fn int(n: i64) -> Self {
        Self(serde_json::json!(n))
    }

    /// Create a float value.
    pub fn float(n: f64) -> Self {
        Self(serde_json::json!(n))
    }

    /// Create a string value.
    pub fn string(s: impl Into<String>) -> Self {
        Self(serde_json::Value::String(s.into()))
    }

    /// Check if the value is null.
    pub fn is_null(&self) -> bool {
        self.0.is_null()
    }

    /// Get as a string reference.
    pub fn as_str(&self) -> Option<&str> {
        self.0.as_str()
    }

    /// Get as an i64.
    pub fn as_i64(&self) -> Option<i64> {
        self.0.as_i64()
    }

    /// Get as an f64.
    pub fn as_f64(&self) -> Option<f64> {
        self.0.as_f64()
    }

    /// Get as a bool.
    pub fn as_bool(&self) -> Option<bool> {
        self.0.as_bool()
    }

    /// Get the inner JSON value.
    pub fn inner(&self) -> &serde_json::Value {
        &self.0
    }

    /// Convert to inner JSON value.
    pub fn into_inner(self) -> serde_json::Value {
        self.0
    }
}

impl From<serde_json::Value> for Value {
    fn from(v: serde_json::Value) -> Self {
        Self(v)
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Self::string(s)
    }
}

impl From<String> for Value {
    fn from(s: String) -> Self {
        Self::string(s)
    }
}

impl From<i64> for Value {
    fn from(n: i64) -> Self {
        Self::int(n)
    }
}

impl From<i32> for Value {
    fn from(n: i32) -> Self {
        Self::int(n as i64)
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Self {
        Self::float(n)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Self::bool(b)
    }
}

impl PartialOrd for Value {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        compare_json_values(&self.0, &other.0)
    }
}

/// Compare two JSON values, returning an ordering if comparable.
fn compare_json_values(a: &serde_json::Value, b: &serde_json::Value) -> Option<Ordering> {
    use serde_json::Value::*;

    match (a, b) {
        (Null, Null) => Some(Ordering::Equal),
        (Bool(a), Bool(b)) => a.partial_cmp(b),
        (Number(a), Number(b)) => {
            let a_f = a.as_f64()?;
            let b_f = b.as_f64()?;
            a_f.partial_cmp(&b_f)
        }
        (String(a), String(b)) => a.partial_cmp(b),
        _ => None,
    }
}

/// Conditions for comparing component field values.
#[derive(Debug, Clone)]
pub enum ValueCondition {
    /// Equal to value.
    Eq(Value),
    /// Not equal to value.
    Ne(Value),
    /// Less than value.
    Lt(Value),
    /// Less than or equal to value.
    Le(Value),
    /// Greater than value.
    Gt(Value),
    /// Greater than or equal to value.
    Ge(Value),
    /// Value is in the given set.
    In(Vec<Value>),
    /// Value is not in the given set.
    NotIn(Vec<Value>),
    /// Value is between low and high (inclusive).
    Between(Value, Value),
    /// String matches SQL LIKE pattern (% and _ wildcards).
    Like(String),
    /// Value is null.
    IsNull,
    /// Value is not null.
    IsNotNull,
}

impl ValueCondition {
    /// Evaluate this condition against a JSON value.
    pub fn evaluate(&self, value: &serde_json::Value) -> bool {
        let value = Value(value.clone());

        match self {
            ValueCondition::Eq(expected) => value == *expected,
            ValueCondition::Ne(expected) => value != *expected,
            ValueCondition::Lt(expected) => {
                value.partial_cmp(expected) == Some(Ordering::Less)
            }
            ValueCondition::Le(expected) => {
                matches!(
                    value.partial_cmp(expected),
                    Some(Ordering::Less) | Some(Ordering::Equal)
                )
            }
            ValueCondition::Gt(expected) => {
                value.partial_cmp(expected) == Some(Ordering::Greater)
            }
            ValueCondition::Ge(expected) => {
                matches!(
                    value.partial_cmp(expected),
                    Some(Ordering::Greater) | Some(Ordering::Equal)
                )
            }
            ValueCondition::In(values) => values.contains(&value),
            ValueCondition::NotIn(values) => !values.contains(&value),
            ValueCondition::Between(low, high) => {
                matches!(
                    value.partial_cmp(low),
                    Some(Ordering::Greater) | Some(Ordering::Equal)
                ) && matches!(
                    value.partial_cmp(high),
                    Some(Ordering::Less) | Some(Ordering::Equal)
                )
            }
            ValueCondition::Like(pattern) => {
                if let Some(s) = value.as_str() {
                    matches_like_pattern(s, pattern)
                } else {
                    false
                }
            }
            ValueCondition::IsNull => value.is_null(),
            ValueCondition::IsNotNull => !value.is_null(),
        }
    }

    /// Estimate selectivity of this condition (0.0 to 1.0).
    pub fn estimate_selectivity(&self) -> f64 {
        match self {
            ValueCondition::Eq(_) => 0.01,
            ValueCondition::Ne(_) => 0.99,
            ValueCondition::Lt(_) | ValueCondition::Gt(_) => 0.33,
            ValueCondition::Le(_) | ValueCondition::Ge(_) => 0.33,
            ValueCondition::In(values) => 0.01 * values.len() as f64,
            ValueCondition::NotIn(values) => 1.0 - (0.01 * values.len() as f64),
            ValueCondition::Between(_, _) => 0.25,
            ValueCondition::Like(pattern) => {
                if pattern.starts_with('%') {
                    0.5
                } else {
                    0.1
                }
            }
            ValueCondition::IsNull => 0.05,
            ValueCondition::IsNotNull => 0.95,
        }
    }
}

/// Match a string against a SQL LIKE pattern.
///
/// - `%` matches any sequence of characters (including empty)
/// - `_` matches any single character
fn matches_like_pattern(value: &str, pattern: &str) -> bool {
    let regex_pattern = pattern
        .chars()
        .map(|c| match c {
            '%' => ".*".to_string(),
            '_' => ".".to_string(),
            c if regex_syntax_needs_escape(c) => format!("\\{}", c),
            c => c.to_string(),
        })
        .collect::<String>();

    regex::Regex::new(&format!("^{}$", regex_pattern))
        .map(|re| re.is_match(value))
        .unwrap_or(false)
}

/// Check if a character needs escaping in regex.
fn regex_syntax_needs_escape(c: char) -> bool {
    matches!(
        c,
        '.' | '+' | '*' | '?' | '^' | '$' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '\\'
    )
}

/// Predicates for filtering entities based on component data.
#[derive(Debug, Clone)]
pub enum ComponentPredicate {
    /// Entity has a specific component type.
    HasComponent(ComponentTypeId),

    /// Entity does not have a component type.
    NotHasComponent(ComponentTypeId),

    /// Component value matches a condition.
    ValueCondition {
        /// The component type to check.
        component_type: ComponentTypeId,
        /// Path to the field within the component.
        field_path: FieldPath,
        /// The condition to evaluate.
        condition: ValueCondition,
    },

    /// Logical AND of multiple predicates.
    And(Vec<ComponentPredicate>),

    /// Logical OR of multiple predicates.
    Or(Vec<ComponentPredicate>),

    /// Logical NOT of a predicate.
    Not(Box<ComponentPredicate>),
}

impl ComponentPredicate {
    /// Create a HasComponent predicate.
    pub fn has_component(component_type: ComponentTypeId) -> Self {
        Self::HasComponent(component_type)
    }

    /// Create a NotHasComponent predicate.
    pub fn not_has_component(component_type: ComponentTypeId) -> Self {
        Self::NotHasComponent(component_type)
    }

    /// Create a value condition predicate.
    pub fn value_condition(
        component_type: ComponentTypeId,
        field_path: impl Into<FieldPath>,
        condition: ValueCondition,
    ) -> Self {
        Self::ValueCondition {
            component_type,
            field_path: field_path.into(),
            condition,
        }
    }

    /// Create an AND predicate.
    pub fn and(predicates: Vec<ComponentPredicate>) -> Self {
        Self::And(predicates)
    }

    /// Create an OR predicate.
    pub fn or(predicates: Vec<ComponentPredicate>) -> Self {
        Self::Or(predicates)
    }

    /// Create a NOT predicate.
    pub fn negated(predicate: ComponentPredicate) -> Self {
        Self::Not(Box::new(predicate))
    }

    /// Estimate selectivity of this predicate (0.0 to 1.0).
    pub fn estimate_selectivity(&self) -> f64 {
        match self {
            ComponentPredicate::HasComponent(_) => 0.5,
            ComponentPredicate::NotHasComponent(_) => 0.5,
            ComponentPredicate::ValueCondition { condition, .. } => {
                condition.estimate_selectivity()
            }
            ComponentPredicate::And(predicates) => {
                predicates.iter().map(|p| p.estimate_selectivity()).product()
            }
            ComponentPredicate::Or(predicates) => {
                let selectivities: Vec<f64> =
                    predicates.iter().map(|p| p.estimate_selectivity()).collect();
                1.0 - selectivities.iter().map(|s| 1.0 - s).product::<f64>()
            }
            ComponentPredicate::Not(inner) => 1.0 - inner.estimate_selectivity(),
        }
    }
}

/// Statistics collected during filter execution.
#[derive(Debug, Clone, Default)]
pub struct FilterStats {
    /// Number of entities evaluated.
    pub entities_evaluated: usize,
    /// Number of entities that passed the filter.
    pub entities_passed: usize,
    /// Number of bitmap index lookups performed.
    pub index_lookups: usize,
    /// Number of value evaluations performed.
    pub value_evaluations: usize,
    /// Total execution time.
    pub execution_time: Duration,
}

impl FilterStats {
    /// Create new empty stats.
    pub fn new() -> Self {
        Self::default()
    }

    /// Calculate pass ratio (entities passed / evaluated).
    pub fn pass_ratio(&self) -> f64 {
        if self.entities_evaluated == 0 {
            1.0
        } else {
            self.entities_passed as f64 / self.entities_evaluated as f64
        }
    }

    /// Merge stats from another instance.
    pub fn merge(&mut self, other: &FilterStats) {
        self.entities_evaluated += other.entities_evaluated;
        self.entities_passed += other.entities_passed;
        self.index_lookups += other.index_lookups;
        self.value_evaluations += other.value_evaluations;
        self.execution_time += other.execution_time;
    }
}

/// Component data provider trait for value-based filtering.
///
/// This trait abstracts access to component data for entities, allowing
/// the filter executor to evaluate value conditions.
pub trait ComponentDataProvider: Send + Sync {
    /// Check if an entity has a specific component.
    fn has_component(&self, entity_id: &Uuid, component_type: ComponentTypeId) -> bool;

    /// Get component data for an entity.
    fn get_component(
        &self,
        entity_id: &Uuid,
        component_type: ComponentTypeId,
    ) -> Option<serde_json::Value>;
}

/// A simple in-memory component data provider for testing.
#[derive(Debug, Default)]
pub struct MockComponentProvider {
    /// Component data keyed by (entity_id, component_type).
    data: std::collections::HashMap<(Uuid, ComponentTypeId), serde_json::Value>,
}

impl MockComponentProvider {
    /// Create a new empty provider.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add component data for an entity.
    pub fn add_component(
        &mut self,
        entity_id: Uuid,
        component_type: ComponentTypeId,
        data: serde_json::Value,
    ) {
        self.data.insert((entity_id, component_type), data);
    }
}

impl ComponentDataProvider for MockComponentProvider {
    fn has_component(&self, entity_id: &Uuid, component_type: ComponentTypeId) -> bool {
        self.data.contains_key(&(*entity_id, component_type))
    }

    fn get_component(
        &self,
        entity_id: &Uuid,
        component_type: ComponentTypeId,
    ) -> Option<serde_json::Value> {
        self.data.get(&(*entity_id, component_type)).cloned()
    }
}

/// Executor that filters entities based on component predicates.
///
/// The `ComponentFilterExecutor` pulls batches from a source executor and
/// filters them based on the given predicate. It uses bitmap indexes when
/// available for efficient filtering, and falls back to sequential evaluation
/// when indexes are unavailable.
pub struct ComponentFilterExecutor {
    /// Source executor providing candidate entities.
    source: Box<dyn PlanExecutor>,

    /// Predicate to evaluate.
    predicate: ComponentPredicate,

    /// Bitmap index for component presence queries.
    bitmap_index: Option<Arc<ComponentBitmapIndex>>,

    /// Component data provider for value queries.
    component_provider: Option<Arc<dyn ComponentDataProvider>>,

    /// Whether an index was used for filtering.
    used_index: bool,

    /// Cached bitmap result from index lookup.
    cached_bitmap: Option<RoaringBitmap>,

    /// Filter statistics.
    stats: FilterStats,

    /// Start time for stats tracking.
    start_time: Instant,
}

impl ComponentFilterExecutor {
    /// Create a new component filter executor.
    ///
    /// # Arguments
    /// * `source` - The source executor providing candidate entities
    /// * `predicate` - The predicate to filter by
    pub fn new(source: Box<dyn PlanExecutor>, predicate: ComponentPredicate) -> Self {
        Self {
            source,
            predicate,
            bitmap_index: None,
            component_provider: None,
            used_index: false,
            cached_bitmap: None,
            stats: FilterStats::default(),
            start_time: Instant::now(),
        }
    }

    /// Set the bitmap index for component presence queries.
    pub fn with_bitmap_index(mut self, index: Arc<ComponentBitmapIndex>) -> Self {
        self.bitmap_index = Some(index);
        self
    }

    /// Set the component data provider for value queries.
    pub fn with_component_provider(mut self, provider: Arc<dyn ComponentDataProvider>) -> Self {
        self.component_provider = Some(provider);
        self
    }

    /// Get filter statistics.
    pub fn filter_stats(&self) -> &FilterStats {
        &self.stats
    }

    /// Check if an index was used for filtering.
    pub fn used_index(&self) -> bool {
        self.used_index
    }

    /// Try to use bitmap index for filtering.
    fn try_index_lookup(&mut self) -> Option<RoaringBitmap> {
        let index = self.bitmap_index.clone()?;
        let predicate = self.predicate.clone();
        self.try_index_lookup_predicate(&index, &predicate)
    }

    /// Recursively try to build a bitmap from predicate using index.
    fn try_index_lookup_predicate(
        &mut self,
        index: &ComponentBitmapIndex,
        predicate: &ComponentPredicate,
    ) -> Option<RoaringBitmap> {
        match predicate {
            ComponentPredicate::HasComponent(type_id) => {
                self.stats.index_lookups += 1;
                index.get_bitmap(*type_id)
            }

            ComponentPredicate::And(predicates) => {
                let mut bitmaps = Vec::with_capacity(predicates.len());
                for p in predicates {
                    match self.try_index_lookup_predicate(index, p) {
                        Some(bm) => bitmaps.push(bm),
                        None => return None,
                    }
                }
                Some(bitmaps.into_iter().reduce(|a, b| a & b).unwrap_or_default())
            }

            ComponentPredicate::Or(predicates) => {
                let mut bitmaps = Vec::with_capacity(predicates.len());
                for p in predicates {
                    match self.try_index_lookup_predicate(index, p) {
                        Some(bm) => bitmaps.push(bm),
                        None => return None,
                    }
                }
                Some(bitmaps.into_iter().reduce(|a, b| a | b).unwrap_or_default())
            }

            ComponentPredicate::NotHasComponent(_) => None,
            ComponentPredicate::Not(_) => None,
            ComponentPredicate::ValueCondition { .. } => None,
        }
    }

    /// Evaluate predicate on a single entity.
    fn evaluate_predicate(&mut self, entity_id: &Uuid) -> bool {
        self.evaluate_predicate_inner(entity_id, &self.predicate.clone())
    }

    /// Recursively evaluate predicate on an entity.
    fn evaluate_predicate_inner(
        &mut self,
        entity_id: &Uuid,
        predicate: &ComponentPredicate,
    ) -> bool {
        match predicate {
            ComponentPredicate::HasComponent(type_id) => {
                if let Some(ref index) = self.bitmap_index {
                    index.has_component(uuid_to_entity_id(entity_id), *type_id)
                } else if let Some(ref provider) = self.component_provider {
                    provider.has_component(entity_id, *type_id)
                } else {
                    false
                }
            }

            ComponentPredicate::NotHasComponent(type_id) => {
                if let Some(ref index) = self.bitmap_index {
                    !index.has_component(uuid_to_entity_id(entity_id), *type_id)
                } else if let Some(ref provider) = self.component_provider {
                    !provider.has_component(entity_id, *type_id)
                } else {
                    true
                }
            }

            ComponentPredicate::ValueCondition {
                component_type,
                field_path,
                condition,
            } => {
                self.stats.value_evaluations += 1;

                let Some(ref provider) = self.component_provider else {
                    return false;
                };

                let Some(component) = provider.get_component(entity_id, *component_type) else {
                    return false;
                };

                let value = if field_path.is_empty() {
                    component
                } else {
                    match field_path.extract_from(&component) {
                        Some(v) => v,
                        None => return false,
                    }
                };

                condition.evaluate(&value)
            }

            ComponentPredicate::And(predicates) => {
                predicates
                    .iter()
                    .all(|p| self.evaluate_predicate_inner(entity_id, p))
            }

            ComponentPredicate::Or(predicates) => {
                predicates
                    .iter()
                    .any(|p| self.evaluate_predicate_inner(entity_id, p))
            }

            ComponentPredicate::Not(inner) => !self.evaluate_predicate_inner(entity_id, inner),
        }
    }

    /// Filter a batch of entities.
    fn filter_batch(&mut self, batch: &EntityBatch) -> QueryResult<EntityBatch> {
        if self.cached_bitmap.is_none() {
            if let Some(bitmap) = self.try_index_lookup() {
                self.cached_bitmap = Some(bitmap);
                self.used_index = true;
            }
        }

        if self.cached_bitmap.is_some() {
            let bitmap = self.cached_bitmap.clone().unwrap();
            self.filter_batch_with_bitmap(batch, &bitmap)
        } else {
            self.filter_batch_sequential(batch)
        }
    }

    /// Filter batch using bitmap index.
    fn filter_batch_with_bitmap(
        &mut self,
        batch: &EntityBatch,
        bitmap: &RoaringBitmap,
    ) -> QueryResult<EntityBatch> {
        let mut passed = Vec::with_capacity(batch.len());

        for entity_id in &batch.entity_ids {
            self.stats.entities_evaluated += 1;

            let entity_num = uuid_to_entity_id(entity_id);
            if entity_num <= u32::MAX as u64 && bitmap.contains(entity_num as u32) {
                if self.needs_value_evaluation(&self.predicate.clone()) {
                    if self.evaluate_predicate(entity_id) {
                        passed.push(*entity_id);
                        self.stats.entities_passed += 1;
                    }
                } else {
                    passed.push(*entity_id);
                    self.stats.entities_passed += 1;
                }
            }
        }

        Ok(EntityBatch::new(passed).with_sequence(batch.sequence))
    }

    /// Filter batch sequentially (no index).
    fn filter_batch_sequential(&mut self, batch: &EntityBatch) -> QueryResult<EntityBatch> {
        let mut passed = Vec::with_capacity(batch.len());

        for entity_id in &batch.entity_ids {
            self.stats.entities_evaluated += 1;

            if self.evaluate_predicate(entity_id) {
                passed.push(*entity_id);
                self.stats.entities_passed += 1;
            }
        }

        Ok(EntityBatch::new(passed).with_sequence(batch.sequence))
    }

    /// Check if predicate requires value evaluation beyond index lookup.
    fn needs_value_evaluation(&self, predicate: &ComponentPredicate) -> bool {
        match predicate {
            ComponentPredicate::HasComponent(_) => false,
            ComponentPredicate::NotHasComponent(_) => true,
            ComponentPredicate::ValueCondition { .. } => true,
            ComponentPredicate::And(predicates) => {
                predicates.iter().any(|p| self.needs_value_evaluation(p))
            }
            ComponentPredicate::Or(predicates) => {
                predicates.iter().any(|p| self.needs_value_evaluation(p))
            }
            ComponentPredicate::Not(_) => true,
        }
    }
}

impl PlanExecutor for ComponentFilterExecutor {
    fn next_batch(&mut self) -> QueryResult<Option<EntityBatch>> {
        loop {
            match self.source.next_batch()? {
                Some(batch) => {
                    let filtered = self.filter_batch(&batch)?;

                    if !filtered.is_empty() {
                        self.stats.execution_time = self.start_time.elapsed();
                        return Ok(Some(filtered));
                    }
                }
                None => {
                    self.stats.execution_time = self.start_time.elapsed();
                    return Ok(None);
                }
            }
        }
    }

    fn reset(&mut self) -> QueryResult<()> {
        self.source.reset()?;
        self.stats = FilterStats::default();
        self.used_index = false;
        self.cached_bitmap = None;
        self.start_time = Instant::now();
        Ok(())
    }

    fn stats(&self) -> NodeExecutionStats {
        NodeExecutionStats {
            node_type: format!("ComponentFilter(indexed={})", self.used_index),
            execution_time: self.stats.execution_time,
            rows_input: self.stats.entities_evaluated,
            rows_output: self.stats.entities_passed,
        }
    }

    fn estimated_cardinality(&self) -> Option<usize> {
        self.source.estimated_cardinality().map(|c| {
            let selectivity = self.predicate.estimate_selectivity();
            (c as f64 * selectivity) as usize
        })
    }
}

/// Convert a UUID to an entity ID for bitmap lookup.
///
/// Uses the lower 32 bits of the UUID's u128 value, suitable for
/// RoaringBitmap which only supports u32 values.
pub fn uuid_to_entity_id(uuid: &Uuid) -> u64 {
    (uuid.as_u128() & 0xFFFFFFFF) as u64
}

/// Predicate optimizer that reorders predicates for efficient evaluation.
pub struct PredicateOptimizer;

impl PredicateOptimizer {
    /// Optimize a predicate by reordering for efficient evaluation.
    ///
    /// For AND predicates: most selective predicates first, indexed predicates prioritized.
    /// For OR predicates: least selective predicates first for short-circuit.
    pub fn optimize(
        predicate: ComponentPredicate,
        index: Option<&ComponentBitmapIndex>,
    ) -> ComponentPredicate {
        Self::optimize_inner(predicate, index)
    }

    fn optimize_inner(
        predicate: ComponentPredicate,
        index: Option<&ComponentBitmapIndex>,
    ) -> ComponentPredicate {
        match predicate {
            ComponentPredicate::And(mut predicates) => {
                predicates.sort_by(|a, b| {
                    let sel_a = a.estimate_selectivity();
                    let sel_b = b.estimate_selectivity();
                    let cmp = sel_a.partial_cmp(&sel_b).unwrap_or(Ordering::Equal);

                    if cmp == Ordering::Equal {
                        let idx_a = Self::has_index(a, index);
                        let idx_b = Self::has_index(b, index);
                        idx_b.cmp(&idx_a)
                    } else {
                        cmp
                    }
                });

                ComponentPredicate::And(
                    predicates
                        .into_iter()
                        .map(|p| Self::optimize_inner(p, index))
                        .collect(),
                )
            }

            ComponentPredicate::Or(mut predicates) => {
                predicates.sort_by(|a, b| {
                    let sel_a = a.estimate_selectivity();
                    let sel_b = b.estimate_selectivity();
                    sel_b.partial_cmp(&sel_a).unwrap_or(Ordering::Equal)
                });

                ComponentPredicate::Or(
                    predicates
                        .into_iter()
                        .map(|p| Self::optimize_inner(p, index))
                        .collect(),
                )
            }

            ComponentPredicate::Not(inner) => {
                ComponentPredicate::Not(Box::new(Self::optimize_inner(*inner, index)))
            }

            other => other,
        }
    }

    fn has_index(predicate: &ComponentPredicate, index: Option<&ComponentBitmapIndex>) -> bool {
        let Some(index) = index else {
            return false;
        };

        match predicate {
            ComponentPredicate::HasComponent(type_id) => index.has_component_type(*type_id),
            ComponentPredicate::And(predicates) => {
                predicates.iter().all(|p| Self::has_index(p, Some(index)))
            }
            ComponentPredicate::Or(predicates) => {
                predicates.iter().all(|p| Self::has_index(p, Some(index)))
            }
            _ => false,
        }
    }
}

/// Builder for constructing ComponentFilterExecutor instances.
pub struct ComponentFilterBuilder {
    source: Option<Box<dyn PlanExecutor>>,
    predicates: Vec<ComponentPredicate>,
    bitmap_index: Option<Arc<ComponentBitmapIndex>>,
    component_provider: Option<Arc<dyn ComponentDataProvider>>,
    optimize: bool,
}

impl ComponentFilterBuilder {
    /// Create a new builder.
    pub fn new() -> Self {
        Self {
            source: None,
            predicates: Vec::new(),
            bitmap_index: None,
            component_provider: None,
            optimize: true,
        }
    }

    /// Set the source executor.
    pub fn source(mut self, source: Box<dyn PlanExecutor>) -> Self {
        self.source = Some(source);
        self
    }

    /// Set the bitmap index.
    pub fn bitmap_index(mut self, index: Arc<ComponentBitmapIndex>) -> Self {
        self.bitmap_index = Some(index);
        self
    }

    /// Set the component data provider.
    pub fn component_provider(mut self, provider: Arc<dyn ComponentDataProvider>) -> Self {
        self.component_provider = Some(provider);
        self
    }

    /// Add a HasComponent predicate.
    pub fn has_component(mut self, component_type: ComponentTypeId) -> Self {
        self.predicates
            .push(ComponentPredicate::HasComponent(component_type));
        self
    }

    /// Add a NotHasComponent predicate.
    pub fn not_has_component(mut self, component_type: ComponentTypeId) -> Self {
        self.predicates
            .push(ComponentPredicate::NotHasComponent(component_type));
        self
    }

    /// Add a value equals predicate.
    pub fn field_equals(
        mut self,
        component_type: ComponentTypeId,
        field: &str,
        value: impl Into<Value>,
    ) -> Self {
        self.predicates
            .push(ComponentPredicate::ValueCondition {
                component_type,
                field_path: FieldPath::new(field),
                condition: ValueCondition::Eq(value.into()),
            });
        self
    }

    /// Add a custom predicate.
    pub fn predicate(mut self, predicate: ComponentPredicate) -> Self {
        self.predicates.push(predicate);
        self
    }

    /// Enable or disable optimization.
    pub fn optimize(mut self, enable: bool) -> Self {
        self.optimize = enable;
        self
    }

    /// Build the executor.
    pub fn build(self) -> QueryResult<ComponentFilterExecutor> {
        let source = self
            .source
            .ok_or_else(|| QueryError::InvalidPlan("Source executor required".into()))?;

        if self.predicates.is_empty() {
            return Err(QueryError::InvalidPlan("At least one predicate required".into()));
        }

        let predicate = if self.predicates.len() == 1 {
            self.predicates.into_iter().next().unwrap()
        } else {
            ComponentPredicate::And(self.predicates)
        };

        let predicate = if self.optimize {
            PredicateOptimizer::optimize(predicate, self.bitmap_index.as_deref())
        } else {
            predicate
        };

        let mut executor = ComponentFilterExecutor::new(source, predicate);

        if let Some(index) = self.bitmap_index {
            executor = executor.with_bitmap_index(index);
        }

        if let Some(provider) = self.component_provider {
            executor = executor.with_component_provider(provider);
        }

        Ok(executor)
    }
}

impl Default for ComponentFilterBuilder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::plan_executor::VecExecutor;

    fn make_ids(count: usize) -> Vec<Uuid> {
        (0..count as u128).map(|i| Uuid::from_u128(i)).collect()
    }

    // ========================================================================
    // FieldPath tests
    // ========================================================================

    #[test]
    fn test_field_path_new() {
        let path = FieldPath::new("position.x");
        assert_eq!(path.segments, vec!["position", "x"]);
        assert_eq!(path.len(), 2);
        assert!(!path.is_empty());
    }

    #[test]
    fn test_field_path_single() {
        let path = FieldPath::single("health");
        assert_eq!(path.segments, vec!["health"]);
        assert_eq!(path.len(), 1);
    }

    #[test]
    fn test_field_path_root() {
        let path = FieldPath::root();
        assert!(path.is_empty());
        assert_eq!(path.len(), 0);
    }

    #[test]
    fn test_field_path_as_str() {
        let path = FieldPath::new("a.b.c");
        assert_eq!(path.as_str(), "a.b.c");
    }

    #[test]
    fn test_field_path_push() {
        let mut path = FieldPath::new("a");
        path.push("b");
        assert_eq!(path.segments, vec!["a", "b"]);
    }

    #[test]
    fn test_field_path_with_segment() {
        let path = FieldPath::new("a").with_segment("b");
        assert_eq!(path.segments, vec!["a", "b"]);
    }

    #[test]
    fn test_field_path_extract_from() {
        let value = serde_json::json!({
            "position": {
                "x": 10,
                "y": 20
            }
        });

        let path = FieldPath::new("position.x");
        let extracted = path.extract_from(&value);
        assert_eq!(extracted, Some(serde_json::json!(10)));
    }

    #[test]
    fn test_field_path_extract_from_array() {
        let value = serde_json::json!({
            "items": [{"name": "sword"}, {"name": "shield"}]
        });

        let path = FieldPath::new("items.1.name");
        let extracted = path.extract_from(&value);
        assert_eq!(extracted, Some(serde_json::json!("shield")));
    }

    #[test]
    fn test_field_path_extract_missing() {
        let value = serde_json::json!({"a": 1});
        let path = FieldPath::new("b");
        assert!(path.extract_from(&value).is_none());
    }

    #[test]
    fn test_field_path_display() {
        let path = FieldPath::new("a.b.c");
        assert_eq!(format!("{}", path), "a.b.c");
    }

    #[test]
    fn test_field_path_from_str() {
        let path: FieldPath = "a.b".into();
        assert_eq!(path.segments, vec!["a", "b"]);
    }

    // ========================================================================
    // Value tests
    // ========================================================================

    #[test]
    fn test_value_types() {
        assert!(Value::null().is_null());
        assert_eq!(Value::bool(true).as_bool(), Some(true));
        assert_eq!(Value::int(42).as_i64(), Some(42));
        assert_eq!(Value::float(3.14).as_f64(), Some(3.14));
        assert_eq!(Value::string("hello").as_str(), Some("hello"));
    }

    #[test]
    fn test_value_comparison() {
        assert!(Value::int(5) < Value::int(10));
        assert!(Value::int(10) > Value::int(5));
        assert!(Value::int(5) == Value::int(5));
        assert!(Value::string("a") < Value::string("b"));
    }

    #[test]
    fn test_value_from_conversions() {
        let v: Value = "hello".into();
        assert_eq!(v.as_str(), Some("hello"));

        let v: Value = 42i64.into();
        assert_eq!(v.as_i64(), Some(42));

        let v: Value = 3.14f64.into();
        assert_eq!(v.as_f64(), Some(3.14));

        let v: Value = true.into();
        assert_eq!(v.as_bool(), Some(true));
    }

    // ========================================================================
    // ValueCondition tests
    // ========================================================================

    #[test]
    fn test_value_condition_eq() {
        let cond = ValueCondition::Eq(Value::int(42));
        assert!(cond.evaluate(&serde_json::json!(42)));
        assert!(!cond.evaluate(&serde_json::json!(43)));
    }

    #[test]
    fn test_value_condition_ne() {
        let cond = ValueCondition::Ne(Value::int(42));
        assert!(!cond.evaluate(&serde_json::json!(42)));
        assert!(cond.evaluate(&serde_json::json!(43)));
    }

    #[test]
    fn test_value_condition_lt() {
        let cond = ValueCondition::Lt(Value::int(10));
        assert!(cond.evaluate(&serde_json::json!(5)));
        assert!(!cond.evaluate(&serde_json::json!(10)));
        assert!(!cond.evaluate(&serde_json::json!(15)));
    }

    #[test]
    fn test_value_condition_le() {
        let cond = ValueCondition::Le(Value::int(10));
        assert!(cond.evaluate(&serde_json::json!(5)));
        assert!(cond.evaluate(&serde_json::json!(10)));
        assert!(!cond.evaluate(&serde_json::json!(15)));
    }

    #[test]
    fn test_value_condition_gt() {
        let cond = ValueCondition::Gt(Value::int(10));
        assert!(!cond.evaluate(&serde_json::json!(5)));
        assert!(!cond.evaluate(&serde_json::json!(10)));
        assert!(cond.evaluate(&serde_json::json!(15)));
    }

    #[test]
    fn test_value_condition_ge() {
        let cond = ValueCondition::Ge(Value::int(10));
        assert!(!cond.evaluate(&serde_json::json!(5)));
        assert!(cond.evaluate(&serde_json::json!(10)));
        assert!(cond.evaluate(&serde_json::json!(15)));
    }

    #[test]
    fn test_value_condition_in() {
        let cond = ValueCondition::In(vec![Value::int(1), Value::int(2), Value::int(3)]);
        assert!(cond.evaluate(&serde_json::json!(2)));
        assert!(!cond.evaluate(&serde_json::json!(5)));
    }

    #[test]
    fn test_value_condition_not_in() {
        let cond = ValueCondition::NotIn(vec![Value::int(1), Value::int(2), Value::int(3)]);
        assert!(!cond.evaluate(&serde_json::json!(2)));
        assert!(cond.evaluate(&serde_json::json!(5)));
    }

    #[test]
    fn test_value_condition_between() {
        let cond = ValueCondition::Between(Value::int(5), Value::int(15));
        assert!(!cond.evaluate(&serde_json::json!(3)));
        assert!(cond.evaluate(&serde_json::json!(5)));
        assert!(cond.evaluate(&serde_json::json!(10)));
        assert!(cond.evaluate(&serde_json::json!(15)));
        assert!(!cond.evaluate(&serde_json::json!(20)));
    }

    #[test]
    fn test_value_condition_like() {
        let cond = ValueCondition::Like("hello%".to_string());
        assert!(cond.evaluate(&serde_json::json!("hello")));
        assert!(cond.evaluate(&serde_json::json!("hello world")));
        assert!(!cond.evaluate(&serde_json::json!("world")));
    }

    #[test]
    fn test_value_condition_like_underscore() {
        let cond = ValueCondition::Like("h_llo".to_string());
        assert!(cond.evaluate(&serde_json::json!("hello")));
        assert!(cond.evaluate(&serde_json::json!("hallo")));
        assert!(!cond.evaluate(&serde_json::json!("heeello")));
    }

    #[test]
    fn test_value_condition_like_middle() {
        let cond = ValueCondition::Like("%world%".to_string());
        assert!(cond.evaluate(&serde_json::json!("world")));
        assert!(cond.evaluate(&serde_json::json!("hello world")));
        assert!(cond.evaluate(&serde_json::json!("world!")));
        assert!(!cond.evaluate(&serde_json::json!("hello")));
    }

    #[test]
    fn test_value_condition_is_null() {
        let cond = ValueCondition::IsNull;
        assert!(cond.evaluate(&serde_json::Value::Null));
        assert!(!cond.evaluate(&serde_json::json!(42)));
    }

    #[test]
    fn test_value_condition_is_not_null() {
        let cond = ValueCondition::IsNotNull;
        assert!(!cond.evaluate(&serde_json::Value::Null));
        assert!(cond.evaluate(&serde_json::json!(42)));
    }

    #[test]
    fn test_value_condition_selectivity() {
        assert!(ValueCondition::Eq(Value::int(1)).estimate_selectivity() < 0.1);
        assert!(ValueCondition::IsNotNull.estimate_selectivity() > 0.9);
    }

    // ========================================================================
    // ComponentPredicate tests
    // ========================================================================

    #[test]
    fn test_predicate_has_component() {
        let pred = ComponentPredicate::has_component(1);
        assert!(matches!(pred, ComponentPredicate::HasComponent(1)));
    }

    #[test]
    fn test_predicate_not_has_component() {
        let pred = ComponentPredicate::not_has_component(1);
        assert!(matches!(pred, ComponentPredicate::NotHasComponent(1)));
    }

    #[test]
    fn test_predicate_value_condition() {
        let pred = ComponentPredicate::value_condition(1, "x", ValueCondition::Eq(Value::int(10)));
        match pred {
            ComponentPredicate::ValueCondition {
                component_type,
                field_path,
                ..
            } => {
                assert_eq!(component_type, 1);
                assert_eq!(field_path.as_str(), "x");
            }
            _ => panic!("Expected ValueCondition"),
        }
    }

    #[test]
    fn test_predicate_and() {
        let pred = ComponentPredicate::and(vec![
            ComponentPredicate::has_component(1),
            ComponentPredicate::has_component(2),
        ]);
        assert!(matches!(pred, ComponentPredicate::And(_)));
    }

    #[test]
    fn test_predicate_or() {
        let pred = ComponentPredicate::or(vec![
            ComponentPredicate::has_component(1),
            ComponentPredicate::has_component(2),
        ]);
        assert!(matches!(pred, ComponentPredicate::Or(_)));
    }

    #[test]
    fn test_predicate_not() {
        let pred = ComponentPredicate::negated(ComponentPredicate::has_component(1));
        assert!(matches!(pred, ComponentPredicate::Not(_)));
    }

    #[test]
    fn test_predicate_selectivity_and() {
        let pred = ComponentPredicate::and(vec![
            ComponentPredicate::value_condition(1, "x", ValueCondition::Eq(Value::int(1))),
            ComponentPredicate::value_condition(2, "y", ValueCondition::Eq(Value::int(2))),
        ]);
        let sel = pred.estimate_selectivity();
        assert!(sel < 0.01);
    }

    #[test]
    fn test_predicate_selectivity_or() {
        let pred = ComponentPredicate::or(vec![
            ComponentPredicate::value_condition(1, "x", ValueCondition::IsNull),
            ComponentPredicate::value_condition(2, "y", ValueCondition::IsNull),
        ]);
        let sel = pred.estimate_selectivity();
        assert!(sel > 0.05);
    }

    #[test]
    fn test_predicate_selectivity_not() {
        let pred = ComponentPredicate::negated(ComponentPredicate::value_condition(
            1,
            "x",
            ValueCondition::Eq(Value::int(1)),
        ));
        let sel = pred.estimate_selectivity();
        assert!(sel > 0.9);
    }

    // ========================================================================
    // FilterStats tests
    // ========================================================================

    #[test]
    fn test_filter_stats_default() {
        let stats = FilterStats::new();
        assert_eq!(stats.entities_evaluated, 0);
        assert_eq!(stats.entities_passed, 0);
        assert_eq!(stats.pass_ratio(), 1.0);
    }

    #[test]
    fn test_filter_stats_pass_ratio() {
        let mut stats = FilterStats::new();
        stats.entities_evaluated = 100;
        stats.entities_passed = 25;
        assert!((stats.pass_ratio() - 0.25).abs() < 0.001);
    }

    #[test]
    fn test_filter_stats_merge() {
        let mut stats1 = FilterStats {
            entities_evaluated: 100,
            entities_passed: 50,
            index_lookups: 1,
            value_evaluations: 100,
            execution_time: Duration::from_millis(10),
        };

        let stats2 = FilterStats {
            entities_evaluated: 200,
            entities_passed: 100,
            index_lookups: 2,
            value_evaluations: 200,
            execution_time: Duration::from_millis(20),
        };

        stats1.merge(&stats2);

        assert_eq!(stats1.entities_evaluated, 300);
        assert_eq!(stats1.entities_passed, 150);
        assert_eq!(stats1.index_lookups, 3);
        assert_eq!(stats1.value_evaluations, 300);
        assert_eq!(stats1.execution_time, Duration::from_millis(30));
    }

    // ========================================================================
    // MockComponentProvider tests
    // ========================================================================

    #[test]
    fn test_mock_provider() {
        let mut provider = MockComponentProvider::new();
        let entity_id = Uuid::new_v4();

        provider.add_component(entity_id, 1, serde_json::json!({"x": 10}));

        assert!(provider.has_component(&entity_id, 1));
        assert!(!provider.has_component(&entity_id, 2));

        let comp = provider.get_component(&entity_id, 1);
        assert_eq!(comp, Some(serde_json::json!({"x": 10})));
    }

    // ========================================================================
    // ComponentFilterExecutor tests
    // ========================================================================

    #[test]
    fn test_filter_executor_basic() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids.clone(), 5));

        let bitmap_index = Arc::new(ComponentBitmapIndex::new());
        for (i, id) in ids.iter().enumerate() {
            if i % 2 == 0 {
                bitmap_index.add_component(uuid_to_entity_id(id), 1);
            }
        }

        let predicate = ComponentPredicate::has_component(1);
        let mut executor = ComponentFilterExecutor::new(source, predicate)
            .with_bitmap_index(bitmap_index);

        let mut results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            results.extend(batch.entity_ids);
        }

        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_filter_executor_no_match() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids, 5));

        let bitmap_index = Arc::new(ComponentBitmapIndex::new());
        let predicate = ComponentPredicate::has_component(999);
        let mut executor = ComponentFilterExecutor::new(source, predicate)
            .with_bitmap_index(bitmap_index);

        let mut results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            results.extend(batch.entity_ids);
        }

        assert!(results.is_empty());
    }

    #[test]
    fn test_filter_executor_all_match() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids.clone(), 5));

        let bitmap_index = Arc::new(ComponentBitmapIndex::new());
        for id in &ids {
            bitmap_index.add_component(uuid_to_entity_id(id), 1);
        }

        let predicate = ComponentPredicate::has_component(1);
        let mut executor = ComponentFilterExecutor::new(source, predicate)
            .with_bitmap_index(bitmap_index);

        let mut results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            results.extend(batch.entity_ids);
        }

        assert_eq!(results.len(), 10);
    }

    #[test]
    fn test_filter_executor_and_predicate() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids.clone(), 5));

        let bitmap_index = Arc::new(ComponentBitmapIndex::new());
        for (i, id) in ids.iter().enumerate() {
            if i % 2 == 0 {
                bitmap_index.add_component(uuid_to_entity_id(id), 1);
            }
            if i % 3 == 0 {
                bitmap_index.add_component(uuid_to_entity_id(id), 2);
            }
        }

        let predicate = ComponentPredicate::and(vec![
            ComponentPredicate::has_component(1),
            ComponentPredicate::has_component(2),
        ]);
        let mut executor = ComponentFilterExecutor::new(source, predicate)
            .with_bitmap_index(bitmap_index);

        let mut results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            results.extend(batch.entity_ids);
        }

        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_filter_executor_or_predicate() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids.clone(), 5));

        let bitmap_index = Arc::new(ComponentBitmapIndex::new());
        for (i, id) in ids.iter().enumerate() {
            if i < 3 {
                bitmap_index.add_component(uuid_to_entity_id(id), 1);
            }
            if i >= 7 {
                bitmap_index.add_component(uuid_to_entity_id(id), 2);
            }
        }

        let predicate = ComponentPredicate::or(vec![
            ComponentPredicate::has_component(1),
            ComponentPredicate::has_component(2),
        ]);
        let mut executor = ComponentFilterExecutor::new(source, predicate)
            .with_bitmap_index(bitmap_index);

        let mut results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            results.extend(batch.entity_ids);
        }

        assert_eq!(results.len(), 6);
    }

    #[test]
    fn test_filter_executor_not_has_component() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids.clone(), 5));

        let bitmap_index = Arc::new(ComponentBitmapIndex::new());
        for (i, id) in ids.iter().enumerate() {
            if i < 3 {
                bitmap_index.add_component(uuid_to_entity_id(id), 1);
            }
        }

        let predicate = ComponentPredicate::not_has_component(1);
        let mut executor = ComponentFilterExecutor::new(source, predicate)
            .with_bitmap_index(bitmap_index);

        let mut results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            results.extend(batch.entity_ids);
        }

        assert_eq!(results.len(), 7);
    }

    #[test]
    fn test_filter_executor_value_condition() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids.clone(), 5));

        let mut provider = MockComponentProvider::new();
        for (i, id) in ids.iter().enumerate() {
            provider.add_component(*id, 1, serde_json::json!({"value": i}));
        }

        let predicate = ComponentPredicate::value_condition(
            1,
            "value",
            ValueCondition::Ge(Value::int(5)),
        );

        let mut executor = ComponentFilterExecutor::new(source, predicate)
            .with_component_provider(Arc::new(provider));

        let mut results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            results.extend(batch.entity_ids);
        }

        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_filter_executor_value_condition_nested() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids.clone(), 5));

        let mut provider = MockComponentProvider::new();
        for (i, id) in ids.iter().enumerate() {
            provider.add_component(*id, 1, serde_json::json!({"pos": {"x": i}}));
        }

        let predicate = ComponentPredicate::value_condition(
            1,
            "pos.x",
            ValueCondition::Lt(Value::int(3)),
        );

        let mut executor = ComponentFilterExecutor::new(source, predicate)
            .with_component_provider(Arc::new(provider));

        let mut results = Vec::new();
        while let Some(batch) = executor.next_batch().unwrap() {
            results.extend(batch.entity_ids);
        }

        assert_eq!(results.len(), 3);
    }

    #[test]
    fn test_filter_executor_reset() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids.clone(), 5));

        let bitmap_index = Arc::new(ComponentBitmapIndex::new());
        for id in &ids {
            bitmap_index.add_component(uuid_to_entity_id(id), 1);
        }

        let predicate = ComponentPredicate::has_component(1);
        let mut executor = ComponentFilterExecutor::new(source, predicate)
            .with_bitmap_index(bitmap_index);

        let count1: usize = std::iter::from_fn(|| executor.next_batch().ok().flatten())
            .map(|b| b.len())
            .sum();

        executor.reset().unwrap();

        let count2: usize = std::iter::from_fn(|| executor.next_batch().ok().flatten())
            .map(|b| b.len())
            .sum();

        assert_eq!(count1, count2);
        assert_eq!(count1, 10);
    }

    #[test]
    fn test_filter_executor_stats() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids.clone(), 5));

        let bitmap_index = Arc::new(ComponentBitmapIndex::new());
        for (i, id) in ids.iter().enumerate() {
            if i % 2 == 0 {
                bitmap_index.add_component(uuid_to_entity_id(id), 1);
            }
        }

        let predicate = ComponentPredicate::has_component(1);
        let mut executor = ComponentFilterExecutor::new(source, predicate)
            .with_bitmap_index(bitmap_index);

        while executor.next_batch().unwrap().is_some() {}

        let stats = executor.stats();
        assert!(stats.node_type.contains("ComponentFilter"));
        assert_eq!(stats.rows_input, 10);
        assert_eq!(stats.rows_output, 5);
    }

    #[test]
    fn test_filter_executor_estimated_cardinality() {
        let ids = make_ids(100);
        let source = Box::new(VecExecutor::new(ids, 10));

        let predicate = ComponentPredicate::value_condition(
            1,
            "x",
            ValueCondition::Eq(Value::int(1)),
        );
        let executor = ComponentFilterExecutor::new(source, predicate);

        let est = executor.estimated_cardinality();
        assert!(est.is_some());
        assert!(est.unwrap() < 100);
    }

    #[test]
    fn test_filter_executor_used_index() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids.clone(), 5));

        let bitmap_index = Arc::new(ComponentBitmapIndex::new());
        for id in &ids {
            bitmap_index.add_component(uuid_to_entity_id(id), 1);
        }

        let predicate = ComponentPredicate::has_component(1);
        let mut executor = ComponentFilterExecutor::new(source, predicate)
            .with_bitmap_index(bitmap_index);

        assert!(!executor.used_index());

        executor.next_batch().unwrap();

        assert!(executor.used_index());
    }

    // ========================================================================
    // PredicateOptimizer tests
    // ========================================================================

    #[test]
    fn test_optimizer_reorders_and_by_selectivity() {
        let pred = ComponentPredicate::and(vec![
            ComponentPredicate::value_condition(1, "x", ValueCondition::IsNotNull),
            ComponentPredicate::value_condition(2, "y", ValueCondition::Eq(Value::int(1))),
        ]);

        let optimized = PredicateOptimizer::optimize(pred, None);

        if let ComponentPredicate::And(predicates) = optimized {
            if let ComponentPredicate::ValueCondition { condition, .. } = &predicates[0] {
                assert!(matches!(condition, ValueCondition::Eq(_)));
            } else {
                panic!("Expected ValueCondition");
            }
        } else {
            panic!("Expected And");
        }
    }

    #[test]
    fn test_optimizer_reorders_or_by_selectivity() {
        let pred = ComponentPredicate::or(vec![
            ComponentPredicate::value_condition(1, "x", ValueCondition::Eq(Value::int(1))),
            ComponentPredicate::value_condition(2, "y", ValueCondition::IsNotNull),
        ]);

        let optimized = PredicateOptimizer::optimize(pred, None);

        if let ComponentPredicate::Or(predicates) = optimized {
            if let ComponentPredicate::ValueCondition { condition, .. } = &predicates[0] {
                assert!(matches!(condition, ValueCondition::IsNotNull));
            } else {
                panic!("Expected ValueCondition");
            }
        } else {
            panic!("Expected Or");
        }
    }

    #[test]
    fn test_optimizer_prioritizes_indexed() {
        let bitmap_index = ComponentBitmapIndex::new();
        bitmap_index.register_component(1);

        let pred = ComponentPredicate::and(vec![
            ComponentPredicate::has_component(2),
            ComponentPredicate::has_component(1),
        ]);

        let optimized = PredicateOptimizer::optimize(pred, Some(&bitmap_index));

        if let ComponentPredicate::And(predicates) = optimized {
            assert!(matches!(predicates[0], ComponentPredicate::HasComponent(1)));
        } else {
            panic!("Expected And");
        }
    }

    // ========================================================================
    // ComponentFilterBuilder tests
    // ========================================================================

    #[test]
    fn test_builder_basic() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids, 5));

        let executor = ComponentFilterBuilder::new()
            .source(source)
            .has_component(1)
            .build();

        assert!(executor.is_ok());
    }

    #[test]
    fn test_builder_no_source() {
        let result = ComponentFilterBuilder::new()
            .has_component(1)
            .build();

        assert!(result.is_err());
    }

    #[test]
    fn test_builder_no_predicates() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids, 5));

        let result = ComponentFilterBuilder::new()
            .source(source)
            .build();

        assert!(result.is_err());
    }

    #[test]
    fn test_builder_multiple_predicates() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids, 5));

        let executor = ComponentFilterBuilder::new()
            .source(source)
            .has_component(1)
            .has_component(2)
            .build();

        assert!(executor.is_ok());
    }

    #[test]
    fn test_builder_with_all_options() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids, 5));
        let bitmap_index = Arc::new(ComponentBitmapIndex::new());
        let provider = Arc::new(MockComponentProvider::new());

        let executor = ComponentFilterBuilder::new()
            .source(source)
            .bitmap_index(bitmap_index)
            .component_provider(provider)
            .has_component(1)
            .not_has_component(2)
            .field_equals(1, "x", 10i64)
            .optimize(false)
            .build();

        assert!(executor.is_ok());
    }

    #[test]
    fn test_builder_custom_predicate() {
        let ids = make_ids(10);
        let source = Box::new(VecExecutor::new(ids, 5));

        let executor = ComponentFilterBuilder::new()
            .source(source)
            .predicate(ComponentPredicate::or(vec![
                ComponentPredicate::has_component(1),
                ComponentPredicate::has_component(2),
            ]))
            .build();

        assert!(executor.is_ok());
    }

    // ========================================================================
    // LIKE pattern tests
    // ========================================================================

    #[test]
    fn test_like_pattern_exact() {
        assert!(matches_like_pattern("hello", "hello"));
        assert!(!matches_like_pattern("hello", "world"));
    }

    #[test]
    fn test_like_pattern_percent_end() {
        assert!(matches_like_pattern("hello", "hel%"));
        assert!(matches_like_pattern("hello world", "hel%"));
        assert!(!matches_like_pattern("world", "hel%"));
    }

    #[test]
    fn test_like_pattern_percent_start() {
        assert!(matches_like_pattern("hello", "%llo"));
        assert!(matches_like_pattern("world hello", "%llo"));
        assert!(!matches_like_pattern("hello world", "%llo"));
    }

    #[test]
    fn test_like_pattern_percent_both() {
        assert!(matches_like_pattern("hello", "%ell%"));
        assert!(matches_like_pattern("hello world", "%ell%"));
        assert!(matches_like_pattern("well done", "%ell%"));
        assert!(!matches_like_pattern("world", "%ell%"));
    }

    #[test]
    fn test_like_pattern_underscore() {
        assert!(matches_like_pattern("cat", "c_t"));
        assert!(matches_like_pattern("cut", "c_t"));
        assert!(!matches_like_pattern("ct", "c_t"));
        assert!(!matches_like_pattern("cart", "c_t"));
    }

    #[test]
    fn test_like_pattern_mixed() {
        assert!(matches_like_pattern("hello world", "h_llo%"));
        assert!(matches_like_pattern("hallo world", "h_llo%"));
        assert!(!matches_like_pattern("hello", "h_llo%world"));
    }

    #[test]
    fn test_like_pattern_special_chars() {
        assert!(matches_like_pattern("a.b", "a.b"));
        assert!(matches_like_pattern("a*b", "a*b"));
        assert!(matches_like_pattern("a[b]c", "a[b]c"));
    }
}
