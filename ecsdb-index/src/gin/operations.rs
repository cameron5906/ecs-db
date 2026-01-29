//! GIN index query operations.
//!
//! This module provides query operations for GIN indexes including:
//! - Equality and comparison operators
//! - Range queries
//! - String prefix and contains matching
//! - Multi-value IN/NOT IN queries
//! - Aggregation operations
//! - Bulk update operations
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_index::gin::{GinIndex, PropertyPath, PropertyValue};
//! use ecsdb_index::gin::operations::{GinQuery, GinCondition};
//!
//! let index = GinIndex::new("test");
//! // ... insert data ...
//!
//! let result = GinQuery::new(&index)
//!     .filter(GinCondition::eq(path, PropertyValue::String("active".into())))
//!     .execute()
//!     .unwrap();
//! ```
//!
//! # Implementation: TICKET-06-011

use std::cmp::Ordering;

use roaring::RoaringBitmap;
use serde_json::Value as JsonValue;

use crate::gin::structure::{
    ComponentId, EntityId, GinIndex, JsonExtractor, PropertyPath, PropertyValue,
};
use crate::traits::IndexError;

/// GIN query operators.
#[derive(Debug, Clone, PartialEq)]
pub enum GinOperator {
    /// Exact equality.
    Eq(PropertyValue),
    /// Not equal.
    Ne(PropertyValue),
    /// Less than.
    Lt(PropertyValue),
    /// Less than or equal.
    Le(PropertyValue),
    /// Greater than.
    Gt(PropertyValue),
    /// Greater than or equal.
    Ge(PropertyValue),
    /// Between (inclusive).
    Between(PropertyValue, PropertyValue),
    /// String prefix match.
    StartsWith(String),
    /// String contains.
    Contains(String),
    /// In set of values.
    In(Vec<PropertyValue>),
    /// Not in set of values.
    NotIn(Vec<PropertyValue>),
    /// Is null.
    IsNull,
    /// Is not null.
    IsNotNull,
}

/// A single condition in a GIN query.
#[derive(Debug, Clone)]
pub struct GinCondition {
    /// The property path to query.
    pub path: PropertyPath,
    /// The operator to apply.
    pub operator: GinOperator,
}

impl GinCondition {
    /// Create an equality condition.
    pub fn eq(path: PropertyPath, value: PropertyValue) -> Self {
        Self {
            path,
            operator: GinOperator::Eq(value),
        }
    }

    /// Create a not-equal condition.
    pub fn ne(path: PropertyPath, value: PropertyValue) -> Self {
        Self {
            path,
            operator: GinOperator::Ne(value),
        }
    }

    /// Create a greater-than condition.
    pub fn gt(path: PropertyPath, value: PropertyValue) -> Self {
        Self {
            path,
            operator: GinOperator::Gt(value),
        }
    }

    /// Create a greater-than-or-equal condition.
    pub fn ge(path: PropertyPath, value: PropertyValue) -> Self {
        Self {
            path,
            operator: GinOperator::Ge(value),
        }
    }

    /// Create a less-than condition.
    pub fn lt(path: PropertyPath, value: PropertyValue) -> Self {
        Self {
            path,
            operator: GinOperator::Lt(value),
        }
    }

    /// Create a less-than-or-equal condition.
    pub fn le(path: PropertyPath, value: PropertyValue) -> Self {
        Self {
            path,
            operator: GinOperator::Le(value),
        }
    }

    /// Create a between condition (inclusive).
    pub fn between(path: PropertyPath, low: PropertyValue, high: PropertyValue) -> Self {
        Self {
            path,
            operator: GinOperator::Between(low, high),
        }
    }

    /// Create a starts-with condition.
    pub fn starts_with(path: PropertyPath, prefix: impl Into<String>) -> Self {
        Self {
            path,
            operator: GinOperator::StartsWith(prefix.into()),
        }
    }

    /// Create a contains condition.
    pub fn contains(path: PropertyPath, substring: impl Into<String>) -> Self {
        Self {
            path,
            operator: GinOperator::Contains(substring.into()),
        }
    }

    /// Create an IN condition.
    pub fn in_values(path: PropertyPath, values: Vec<PropertyValue>) -> Self {
        Self {
            path,
            operator: GinOperator::In(values),
        }
    }

    /// Create a NOT IN condition.
    pub fn not_in_values(path: PropertyPath, values: Vec<PropertyValue>) -> Self {
        Self {
            path,
            operator: GinOperator::NotIn(values),
        }
    }

    /// Create an IS NULL condition.
    pub fn is_null(path: PropertyPath) -> Self {
        Self {
            path,
            operator: GinOperator::IsNull,
        }
    }

    /// Create an IS NOT NULL condition.
    pub fn is_not_null(path: PropertyPath) -> Self {
        Self {
            path,
            operator: GinOperator::IsNotNull,
        }
    }
}

/// How to combine multiple conditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CombineMode {
    /// All conditions must match (AND).
    #[default]
    All,
    /// Any condition can match (OR).
    Any,
}

/// Query builder for GIN operations.
pub struct GinQuery<'a> {
    index: &'a GinIndex,
    conditions: Vec<GinCondition>,
    combine: CombineMode,
}

impl<'a> GinQuery<'a> {
    /// Create a new query builder.
    pub fn new(index: &'a GinIndex) -> Self {
        Self {
            index,
            conditions: Vec::new(),
            combine: CombineMode::All,
        }
    }

    /// Add a condition to the query.
    pub fn filter(mut self, condition: GinCondition) -> Self {
        self.conditions.push(condition);
        self
    }

    /// Set combination mode to AND (all conditions must match).
    pub fn and_all(mut self) -> Self {
        self.combine = CombineMode::All;
        self
    }

    /// Set combination mode to OR (any condition can match).
    pub fn or_any(mut self) -> Self {
        self.combine = CombineMode::Any;
        self
    }

    /// Get the number of conditions.
    pub fn condition_count(&self) -> usize {
        self.conditions.len()
    }

    /// Execute the query.
    pub fn execute(&self) -> Result<GinQueryResult, IndexError> {
        if self.conditions.is_empty() {
            return Ok(GinQueryResult::empty());
        }

        let mut results: Vec<RoaringBitmap> = Vec::new();
        let mut stats = GinQueryStats::default();

        for condition in &self.conditions {
            stats.conditions_evaluated += 1;
            let bitmap = self.evaluate_condition(condition)?;
            stats.postings_scanned += bitmap.len();

            // Short-circuit optimization for AND mode
            if self.combine == CombineMode::All && bitmap.is_empty() && !results.is_empty() {
                return Ok(GinQueryResult {
                    entities: RoaringBitmap::new(),
                    stats,
                });
            }

            results.push(bitmap);
        }

        let final_bitmap = match self.combine {
            CombineMode::All => results
                .into_iter()
                .reduce(|a, b| a & b)
                .unwrap_or_default(),
            CombineMode::Any => results
                .into_iter()
                .reduce(|a, b| a | b)
                .unwrap_or_default(),
        };

        stats.result_count = final_bitmap.len();

        Ok(GinQueryResult {
            entities: final_bitmap,
            stats,
        })
    }

    /// Evaluate a single condition.
    fn evaluate_condition(&self, condition: &GinCondition) -> Result<RoaringBitmap, IndexError> {
        match &condition.operator {
            GinOperator::Eq(value) => self.lookup_exact(&condition.path, value),
            GinOperator::Ne(value) => {
                let all = self.index.entities_with_path(&condition.path);
                let matching = self.lookup_exact(&condition.path, value)?;
                Ok(all - matching)
            }
            GinOperator::Lt(value) => {
                self.lookup_range(&condition.path, None, Some(value), false, false)
            }
            GinOperator::Le(value) => {
                self.lookup_range(&condition.path, None, Some(value), false, true)
            }
            GinOperator::Gt(value) => {
                self.lookup_range(&condition.path, Some(value), None, false, false)
            }
            GinOperator::Ge(value) => {
                self.lookup_range(&condition.path, Some(value), None, true, false)
            }
            GinOperator::Between(low, high) => {
                self.lookup_range(&condition.path, Some(low), Some(high), true, true)
            }
            GinOperator::StartsWith(prefix) => self.lookup_prefix(&condition.path, prefix),
            GinOperator::Contains(substring) => self.lookup_contains(&condition.path, substring),
            GinOperator::In(values) => {
                let mut result = RoaringBitmap::new();
                for value in values {
                    result |= self.lookup_exact(&condition.path, value)?;
                }
                Ok(result)
            }
            GinOperator::NotIn(values) => {
                let all = self.index.entities_with_path(&condition.path);
                let mut excluded = RoaringBitmap::new();
                for value in values {
                    excluded |= self.lookup_exact(&condition.path, value)?;
                }
                Ok(all - excluded)
            }
            GinOperator::IsNull => self.lookup_exact(&condition.path, &PropertyValue::Null),
            GinOperator::IsNotNull => {
                let all = self.index.entities_with_path(&condition.path);
                let nulls = self.lookup_exact(&condition.path, &PropertyValue::Null)?;
                Ok(all - nulls)
            }
        }
    }

    /// Look up exact value match.
    fn lookup_exact(
        &self,
        path: &PropertyPath,
        value: &PropertyValue,
    ) -> Result<RoaringBitmap, IndexError> {
        Ok(self
            .index
            .lookup(path, value)
            .map(|p| p.into_bitmap())
            .unwrap_or_default())
    }

    /// Look up range of values.
    fn lookup_range(
        &self,
        path: &PropertyPath,
        low: Option<&PropertyValue>,
        high: Option<&PropertyValue>,
        low_inclusive: bool,
        high_inclusive: bool,
    ) -> Result<RoaringBitmap, IndexError> {
        let all_values = self.index.distinct_values(path);
        let mut result = RoaringBitmap::new();

        for value in all_values {
            if Self::value_in_range(&value, low, high, low_inclusive, high_inclusive) {
                if let Some(posting) = self.index.lookup(path, &value) {
                    result |= posting.bitmap();
                }
            }
        }

        Ok(result)
    }

    /// Check if a value is in a range.
    fn value_in_range(
        value: &PropertyValue,
        low: Option<&PropertyValue>,
        high: Option<&PropertyValue>,
        low_inclusive: bool,
        high_inclusive: bool,
    ) -> bool {
        if let Some(low) = low {
            let cmp = value.cmp(low);
            match cmp {
                Ordering::Less => return false,
                Ordering::Equal if !low_inclusive => return false,
                _ => {}
            }
        }

        if let Some(high) = high {
            let cmp = value.cmp(high);
            match cmp {
                Ordering::Greater => return false,
                Ordering::Equal if !high_inclusive => return false,
                _ => {}
            }
        }

        true
    }

    /// Look up string prefix match.
    fn lookup_prefix(
        &self,
        path: &PropertyPath,
        prefix: &str,
    ) -> Result<RoaringBitmap, IndexError> {
        let all_values = self.index.distinct_values(path);
        let mut result = RoaringBitmap::new();

        for value in all_values {
            if let PropertyValue::String(s) = &value {
                if s.starts_with(prefix) {
                    if let Some(posting) = self.index.lookup(path, &value) {
                        result |= posting.bitmap();
                    }
                }
            }
        }

        Ok(result)
    }

    /// Look up string contains match.
    fn lookup_contains(
        &self,
        path: &PropertyPath,
        substring: &str,
    ) -> Result<RoaringBitmap, IndexError> {
        let all_values = self.index.distinct_values(path);
        let mut result = RoaringBitmap::new();

        for value in all_values {
            if let PropertyValue::String(s) = &value {
                if s.contains(substring) {
                    if let Some(posting) = self.index.lookup(path, &value) {
                        result |= posting.bitmap();
                    }
                }
            }
        }

        Ok(result)
    }
}

/// Result of a GIN query.
#[derive(Debug, Clone)]
pub struct GinQueryResult {
    /// Entity IDs matching the query.
    entities: RoaringBitmap,
    /// Query statistics.
    stats: GinQueryStats,
}

impl GinQueryResult {
    /// Create an empty result.
    pub fn empty() -> Self {
        Self {
            entities: RoaringBitmap::new(),
            stats: GinQueryStats::default(),
        }
    }

    /// Create a result from a bitmap.
    pub fn from_bitmap(bitmap: RoaringBitmap) -> Self {
        let count = bitmap.len();
        Self {
            entities: bitmap,
            stats: GinQueryStats {
                conditions_evaluated: 0,
                postings_scanned: 0,
                result_count: count,
            },
        }
    }

    /// Get the number of matching entities.
    pub fn count(&self) -> u64 {
        self.entities.len()
    }

    /// Check if the result is empty.
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Iterate over matching entity IDs.
    pub fn iter(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.entities.iter().map(|id| id as EntityId)
    }

    /// Convert to a vector of entity IDs.
    pub fn to_vec(&self) -> Vec<EntityId> {
        self.entities.iter().map(|id| id as EntityId).collect()
    }

    /// Check if a specific entity is in the result.
    pub fn contains(&self, entity_id: EntityId) -> bool {
        if entity_id <= u32::MAX as u64 {
            self.entities.contains(entity_id as u32)
        } else {
            false
        }
    }

    /// Get a reference to the underlying bitmap.
    pub fn bitmap(&self) -> &RoaringBitmap {
        &self.entities
    }

    /// Consume and return the underlying bitmap.
    pub fn into_bitmap(self) -> RoaringBitmap {
        self.entities
    }

    /// Get query statistics.
    pub fn stats(&self) -> &GinQueryStats {
        &self.stats
    }

    /// Intersect with another result (AND).
    pub fn intersect(&self, other: &GinQueryResult) -> GinQueryResult {
        GinQueryResult::from_bitmap(&self.entities & &other.entities)
    }

    /// Union with another result (OR).
    pub fn union(&self, other: &GinQueryResult) -> GinQueryResult {
        GinQueryResult::from_bitmap(&self.entities | &other.entities)
    }

    /// Subtract another result.
    pub fn subtract(&self, other: &GinQueryResult) -> GinQueryResult {
        GinQueryResult::from_bitmap(&self.entities - &other.entities)
    }
}

impl Default for GinQueryResult {
    fn default() -> Self {
        Self::empty()
    }
}

/// Statistics about query execution.
#[derive(Debug, Clone, Default)]
pub struct GinQueryStats {
    /// Number of conditions evaluated.
    pub conditions_evaluated: usize,
    /// Number of posting list entries scanned.
    pub postings_scanned: u64,
    /// Number of results.
    pub result_count: u64,
}

/// Aggregation operations on GIN indexes.
pub struct GinAggregator<'a> {
    index: &'a GinIndex,
}

impl<'a> GinAggregator<'a> {
    /// Create a new aggregator.
    pub fn new(index: &'a GinIndex) -> Self {
        Self { index }
    }

    /// Count entities with a specific property.
    pub fn count(&self, path: &PropertyPath) -> u64 {
        self.index.entities_with_path(path).len()
    }

    /// Count entities with a specific value.
    pub fn count_value(&self, path: &PropertyPath, value: &PropertyValue) -> u64 {
        self.index.lookup(path, value).map(|p| p.len()).unwrap_or(0)
    }

    /// Get distinct value count for a property.
    pub fn distinct_count(&self, path: &PropertyPath) -> usize {
        self.index.distinct_values(path).len()
    }

    /// Get value distribution (value -> count).
    pub fn value_distribution(&self, path: &PropertyPath) -> Vec<(PropertyValue, u64)> {
        let values = self.index.distinct_values(path);
        values
            .into_iter()
            .map(|v| {
                let count = self.count_value(path, &v);
                (v, count)
            })
            .collect()
    }

    /// Get top N values by frequency.
    pub fn top_values(&self, path: &PropertyPath, n: usize) -> Vec<(PropertyValue, u64)> {
        let mut dist = self.value_distribution(path);
        dist.sort_by(|a, b| b.1.cmp(&a.1));
        dist.truncate(n);
        dist
    }

    /// Get min value (for comparable types).
    pub fn min(&self, path: &PropertyPath) -> Option<PropertyValue> {
        self.index.distinct_values(path).into_iter().min()
    }

    /// Get max value (for comparable types).
    pub fn max(&self, path: &PropertyPath) -> Option<PropertyValue> {
        self.index.distinct_values(path).into_iter().max()
    }

    /// Check if any entity has a specific property.
    pub fn exists(&self, path: &PropertyPath) -> bool {
        !self.index.entities_with_path(path).is_empty()
    }

    /// Get all distinct values as a vector.
    pub fn distinct_values(&self, path: &PropertyPath) -> Vec<PropertyValue> {
        self.index.distinct_values(path)
    }
}

/// Bulk update operations for GIN indexes.
pub struct GinBulkUpdater<'a> {
    index: &'a GinIndex,
    extractor: JsonExtractor,
}

impl<'a> GinBulkUpdater<'a> {
    /// Create a new bulk updater.
    pub fn new(index: &'a GinIndex) -> Self {
        Self {
            index,
            extractor: JsonExtractor::new(),
        }
    }

    /// Create a bulk updater with a custom extractor.
    pub fn with_extractor(index: &'a GinIndex, extractor: JsonExtractor) -> Self {
        Self { index, extractor }
    }

    /// Index an entity's JSON document.
    ///
    /// Returns the number of property values indexed.
    pub fn index_entity(
        &self,
        entity_id: EntityId,
        component_id: ComponentId,
        json: &JsonValue,
    ) -> usize {
        let pairs = self.extractor.extract(component_id, json);

        let mut count = 0;
        for (path, value) in pairs {
            if self.index.should_index(&path) && self.index.insert(entity_id, path, value) {
                count += 1;
            }
        }
        count
    }

    /// Remove an entity's indexed data for a component.
    ///
    /// Returns the number of property values removed.
    pub fn remove_entity_component(
        &self,
        entity_id: EntityId,
        component_id: ComponentId,
        json: &JsonValue,
    ) -> usize {
        let pairs = self.extractor.extract(component_id, json);

        let mut count = 0;
        for (path, value) in pairs {
            if self.index.remove(entity_id, path, value) {
                count += 1;
            }
        }
        count
    }

    /// Update an entity's indexed data (remove old, add new).
    ///
    /// Returns (removed_count, added_count).
    pub fn update_entity(
        &self,
        entity_id: EntityId,
        component_id: ComponentId,
        old_json: &JsonValue,
        new_json: &JsonValue,
    ) -> (usize, usize) {
        let removed = self.remove_entity_component(entity_id, component_id, old_json);
        let added = self.index_entity(entity_id, component_id, new_json);
        (removed, added)
    }

    /// Index multiple entities at once.
    ///
    /// Returns total number of property values indexed.
    pub fn index_batch<'b, I>(&self, entities: I) -> usize
    where
        I: IntoIterator<Item = (EntityId, ComponentId, &'b JsonValue)>,
    {
        let mut total = 0;
        for (entity_id, component_id, json) in entities {
            total += self.index_entity(entity_id, component_id, json);
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gin::structure::OrderedFloat;
    use serde_json::json;

    fn create_test_index() -> GinIndex {
        GinIndex::new("test")
    }

    // =========================================================================
    // GinOperator Tests
    // =========================================================================

    #[test]
    fn test_gin_operator_variants() {
        let _eq = GinOperator::Eq(PropertyValue::Integer(1));
        let _ne = GinOperator::Ne(PropertyValue::Integer(1));
        let _lt = GinOperator::Lt(PropertyValue::Integer(1));
        let _le = GinOperator::Le(PropertyValue::Integer(1));
        let _gt = GinOperator::Gt(PropertyValue::Integer(1));
        let _ge = GinOperator::Ge(PropertyValue::Integer(1));
        let _between = GinOperator::Between(PropertyValue::Integer(1), PropertyValue::Integer(10));
        let _starts = GinOperator::StartsWith("test".into());
        let _contains = GinOperator::Contains("test".into());
        let _in = GinOperator::In(vec![PropertyValue::Integer(1)]);
        let _not_in = GinOperator::NotIn(vec![PropertyValue::Integer(1)]);
        let _null = GinOperator::IsNull;
        let _not_null = GinOperator::IsNotNull;
    }

    // =========================================================================
    // GinCondition Tests
    // =========================================================================

    #[test]
    fn test_gin_condition_eq() {
        let path = PropertyPath::from_str(1, "status");
        let cond = GinCondition::eq(path.clone(), PropertyValue::String("active".into()));

        assert_eq!(cond.path, path);
        assert!(matches!(cond.operator, GinOperator::Eq(_)));
    }

    #[test]
    fn test_gin_condition_constructors() {
        let path = PropertyPath::from_str(1, "level");

        let _ = GinCondition::eq(path.clone(), PropertyValue::Integer(1));
        let _ = GinCondition::ne(path.clone(), PropertyValue::Integer(1));
        let _ = GinCondition::gt(path.clone(), PropertyValue::Integer(1));
        let _ = GinCondition::ge(path.clone(), PropertyValue::Integer(1));
        let _ = GinCondition::lt(path.clone(), PropertyValue::Integer(1));
        let _ = GinCondition::le(path.clone(), PropertyValue::Integer(1));
        let _ = GinCondition::between(
            path.clone(),
            PropertyValue::Integer(1),
            PropertyValue::Integer(10),
        );
        let _ = GinCondition::starts_with(path.clone(), "test");
        let _ = GinCondition::contains(path.clone(), "test");
        let _ = GinCondition::in_values(path.clone(), vec![PropertyValue::Integer(1)]);
        let _ = GinCondition::not_in_values(path.clone(), vec![PropertyValue::Integer(1)]);
        let _ = GinCondition::is_null(path.clone());
        let _ = GinCondition::is_not_null(path);
    }

    // =========================================================================
    // Equality Query Tests
    // =========================================================================

    #[test]
    fn test_equality_query() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "status");

        index.insert(1, path.clone(), PropertyValue::String("active".into()));
        index.insert(2, path.clone(), PropertyValue::String("idle".into()));
        index.insert(3, path.clone(), PropertyValue::String("active".into()));

        let result = GinQuery::new(&index)
            .filter(GinCondition::eq(
                path.clone(),
                PropertyValue::String("active".into()),
            ))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 2);
        assert!(result.contains(1));
        assert!(!result.contains(2));
        assert!(result.contains(3));
    }

    #[test]
    fn test_inequality_query() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "status");

        index.insert(1, path.clone(), PropertyValue::String("active".into()));
        index.insert(2, path.clone(), PropertyValue::String("idle".into()));
        index.insert(3, path.clone(), PropertyValue::String("pending".into()));

        let result = GinQuery::new(&index)
            .filter(GinCondition::ne(
                path.clone(),
                PropertyValue::String("active".into()),
            ))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 2);
        assert!(!result.contains(1));
        assert!(result.contains(2));
        assert!(result.contains(3));
    }

    // =========================================================================
    // Range Query Tests
    // =========================================================================

    #[test]
    fn test_greater_than_query() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "level");

        for i in 1..=10 {
            index.insert(i, path.clone(), PropertyValue::Integer(i as i64));
        }

        let result = GinQuery::new(&index)
            .filter(GinCondition::gt(path.clone(), PropertyValue::Integer(5)))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 5); // 6, 7, 8, 9, 10
        assert!(!result.contains(5));
        assert!(result.contains(6));
        assert!(result.contains(10));
    }

    #[test]
    fn test_greater_or_equal_query() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "level");

        for i in 1..=10 {
            index.insert(i, path.clone(), PropertyValue::Integer(i as i64));
        }

        let result = GinQuery::new(&index)
            .filter(GinCondition::ge(path.clone(), PropertyValue::Integer(5)))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 6); // 5, 6, 7, 8, 9, 10
        assert!(result.contains(5));
        assert!(result.contains(10));
    }

    #[test]
    fn test_less_than_query() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "level");

        for i in 1..=10 {
            index.insert(i, path.clone(), PropertyValue::Integer(i as i64));
        }

        let result = GinQuery::new(&index)
            .filter(GinCondition::lt(path.clone(), PropertyValue::Integer(5)))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 4); // 1, 2, 3, 4
        assert!(result.contains(1));
        assert!(result.contains(4));
        assert!(!result.contains(5));
    }

    #[test]
    fn test_less_or_equal_query() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "level");

        for i in 1..=10 {
            index.insert(i, path.clone(), PropertyValue::Integer(i as i64));
        }

        let result = GinQuery::new(&index)
            .filter(GinCondition::le(path.clone(), PropertyValue::Integer(5)))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 5); // 1, 2, 3, 4, 5
        assert!(result.contains(1));
        assert!(result.contains(5));
        assert!(!result.contains(6));
    }

    #[test]
    fn test_between_query() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "level");

        for i in 1..=10 {
            index.insert(i, path.clone(), PropertyValue::Integer(i as i64));
        }

        let result = GinQuery::new(&index)
            .filter(GinCondition::between(
                path.clone(),
                PropertyValue::Integer(3),
                PropertyValue::Integer(7),
            ))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 5); // 3, 4, 5, 6, 7
        assert!(!result.contains(2));
        assert!(result.contains(3));
        assert!(result.contains(7));
        assert!(!result.contains(8));
    }

    #[test]
    fn test_range_query_with_floats() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "score");

        index.insert(1, path.clone(), PropertyValue::Float(OrderedFloat(1.5)));
        index.insert(2, path.clone(), PropertyValue::Float(OrderedFloat(2.5)));
        index.insert(3, path.clone(), PropertyValue::Float(OrderedFloat(3.5)));

        let result = GinQuery::new(&index)
            .filter(GinCondition::ge(
                path.clone(),
                PropertyValue::Float(OrderedFloat(2.0)),
            ))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 2);
        assert!(!result.contains(1));
        assert!(result.contains(2));
        assert!(result.contains(3));
    }

    // =========================================================================
    // String Operation Tests
    // =========================================================================

    #[test]
    fn test_starts_with_query() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "name");

        index.insert(1, path.clone(), PropertyValue::String("John".into()));
        index.insert(2, path.clone(), PropertyValue::String("Jane".into()));
        index.insert(3, path.clone(), PropertyValue::String("Bob".into()));
        index.insert(4, path.clone(), PropertyValue::String("Joanna".into()));

        let result = GinQuery::new(&index)
            .filter(GinCondition::starts_with(path.clone(), "Jo"))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 2);
        assert!(result.contains(1)); // John
        assert!(result.contains(4)); // Joanna
        assert!(!result.contains(2)); // Jane
        assert!(!result.contains(3)); // Bob
    }

    #[test]
    fn test_contains_query() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "description");

        index.insert(
            1,
            path.clone(),
            PropertyValue::String("Hello world".into()),
        );
        index.insert(2, path.clone(), PropertyValue::String("World peace".into()));
        index.insert(
            3,
            path.clone(),
            PropertyValue::String("Say hello".into()),
        );

        let result = GinQuery::new(&index)
            .filter(GinCondition::contains(path.clone(), "orld"))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 2);
        assert!(result.contains(1));
        assert!(result.contains(2));
        assert!(!result.contains(3));
    }

    // =========================================================================
    // IN/NOT IN Tests
    // =========================================================================

    #[test]
    fn test_in_query() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "status");

        index.insert(1, path.clone(), PropertyValue::String("active".into()));
        index.insert(2, path.clone(), PropertyValue::String("pending".into()));
        index.insert(3, path.clone(), PropertyValue::String("idle".into()));

        let result = GinQuery::new(&index)
            .filter(GinCondition::in_values(
                path.clone(),
                vec![
                    PropertyValue::String("active".into()),
                    PropertyValue::String("pending".into()),
                ],
            ))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 2);
        assert!(result.contains(1));
        assert!(result.contains(2));
        assert!(!result.contains(3));
    }

    #[test]
    fn test_not_in_query() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "status");

        index.insert(1, path.clone(), PropertyValue::String("active".into()));
        index.insert(2, path.clone(), PropertyValue::String("pending".into()));
        index.insert(3, path.clone(), PropertyValue::String("idle".into()));

        let result = GinQuery::new(&index)
            .filter(GinCondition::not_in_values(
                path.clone(),
                vec![PropertyValue::String("idle".into())],
            ))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 2);
        assert!(result.contains(1));
        assert!(result.contains(2));
        assert!(!result.contains(3));
    }

    // =========================================================================
    // NULL Tests
    // =========================================================================

    #[test]
    fn test_is_null_query() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "optional");

        index.insert(1, path.clone(), PropertyValue::Null);
        index.insert(2, path.clone(), PropertyValue::String("value".into()));
        index.insert(3, path.clone(), PropertyValue::Null);

        let result = GinQuery::new(&index)
            .filter(GinCondition::is_null(path.clone()))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 2);
        assert!(result.contains(1));
        assert!(!result.contains(2));
        assert!(result.contains(3));
    }

    #[test]
    fn test_is_not_null_query() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "optional");

        index.insert(1, path.clone(), PropertyValue::Null);
        index.insert(2, path.clone(), PropertyValue::String("value".into()));
        index.insert(3, path.clone(), PropertyValue::Integer(42));

        let result = GinQuery::new(&index)
            .filter(GinCondition::is_not_null(path.clone()))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 2);
        assert!(!result.contains(1));
        assert!(result.contains(2));
        assert!(result.contains(3));
    }

    // =========================================================================
    // Combined Query Tests
    // =========================================================================

    #[test]
    fn test_and_query() {
        let index = create_test_index();
        let status_path = PropertyPath::from_str(1, "status");
        let level_path = PropertyPath::from_str(1, "level");

        index.insert(
            1,
            status_path.clone(),
            PropertyValue::String("active".into()),
        );
        index.insert(1, level_path.clone(), PropertyValue::Integer(10));
        index.insert(
            2,
            status_path.clone(),
            PropertyValue::String("active".into()),
        );
        index.insert(2, level_path.clone(), PropertyValue::Integer(5));
        index.insert(
            3,
            status_path.clone(),
            PropertyValue::String("idle".into()),
        );
        index.insert(3, level_path.clone(), PropertyValue::Integer(10));

        let result = GinQuery::new(&index)
            .filter(GinCondition::eq(
                status_path,
                PropertyValue::String("active".into()),
            ))
            .filter(GinCondition::ge(level_path, PropertyValue::Integer(8)))
            .and_all()
            .execute()
            .unwrap();

        assert_eq!(result.count(), 1);
        assert!(result.contains(1));
    }

    #[test]
    fn test_or_query() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "status");

        index.insert(1, path.clone(), PropertyValue::String("active".into()));
        index.insert(2, path.clone(), PropertyValue::String("pending".into()));
        index.insert(3, path.clone(), PropertyValue::String("idle".into()));

        let result = GinQuery::new(&index)
            .filter(GinCondition::eq(
                path.clone(),
                PropertyValue::String("active".into()),
            ))
            .filter(GinCondition::eq(
                path.clone(),
                PropertyValue::String("pending".into()),
            ))
            .or_any()
            .execute()
            .unwrap();

        assert_eq!(result.count(), 2);
        assert!(result.contains(1));
        assert!(result.contains(2));
        assert!(!result.contains(3));
    }

    #[test]
    fn test_empty_query() {
        let index = create_test_index();

        let result = GinQuery::new(&index).execute().unwrap();

        assert!(result.is_empty());
        assert_eq!(result.count(), 0);
    }

    // =========================================================================
    // Query Result Tests
    // =========================================================================

    #[test]
    fn test_query_result_operations() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "value");

        index.insert(1, path.clone(), PropertyValue::Integer(1));
        index.insert(2, path.clone(), PropertyValue::Integer(2));
        index.insert(3, path.clone(), PropertyValue::Integer(3));

        let result = GinQuery::new(&index)
            .filter(GinCondition::ge(path.clone(), PropertyValue::Integer(1)))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 3);
        assert!(!result.is_empty());

        let vec = result.to_vec();
        assert_eq!(vec.len(), 3);

        let collected: Vec<_> = result.iter().collect();
        assert_eq!(collected.len(), 3);

        assert!(result.stats().conditions_evaluated > 0);
    }

    #[test]
    fn test_query_result_set_operations() {
        let mut bitmap1 = RoaringBitmap::new();
        bitmap1.insert(1);
        bitmap1.insert(2);

        let mut bitmap2 = RoaringBitmap::new();
        bitmap2.insert(2);
        bitmap2.insert(3);

        let result1 = GinQueryResult::from_bitmap(bitmap1);
        let result2 = GinQueryResult::from_bitmap(bitmap2);

        let intersection = result1.intersect(&result2);
        assert_eq!(intersection.count(), 1);
        assert!(intersection.contains(2));

        let union = result1.union(&result2);
        assert_eq!(union.count(), 3);

        let difference = result1.subtract(&result2);
        assert_eq!(difference.count(), 1);
        assert!(difference.contains(1));
    }

    // =========================================================================
    // Aggregator Tests
    // =========================================================================

    #[test]
    fn test_aggregator_count() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "status");

        index.insert(1, path.clone(), PropertyValue::String("active".into()));
        index.insert(2, path.clone(), PropertyValue::String("active".into()));
        index.insert(3, path.clone(), PropertyValue::String("idle".into()));

        let agg = GinAggregator::new(&index);

        assert_eq!(agg.count(&path), 3);
        assert_eq!(
            agg.count_value(&path, &PropertyValue::String("active".into())),
            2
        );
        assert_eq!(
            agg.count_value(&path, &PropertyValue::String("idle".into())),
            1
        );
    }

    #[test]
    fn test_aggregator_distinct() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "status");

        index.insert(1, path.clone(), PropertyValue::String("active".into()));
        index.insert(2, path.clone(), PropertyValue::String("active".into()));
        index.insert(3, path.clone(), PropertyValue::String("idle".into()));
        index.insert(4, path.clone(), PropertyValue::String("pending".into()));

        let agg = GinAggregator::new(&index);

        assert_eq!(agg.distinct_count(&path), 3);
    }

    #[test]
    fn test_aggregator_distribution() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "status");

        index.insert(1, path.clone(), PropertyValue::String("a".into()));
        index.insert(2, path.clone(), PropertyValue::String("a".into()));
        index.insert(3, path.clone(), PropertyValue::String("b".into()));

        let agg = GinAggregator::new(&index);
        let dist = agg.value_distribution(&path);

        assert_eq!(dist.len(), 2);
    }

    #[test]
    fn test_aggregator_top_values() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "letter");

        for i in 0..5 {
            index.insert(i, path.clone(), PropertyValue::String("a".into()));
        }
        for i in 5..8 {
            index.insert(i, path.clone(), PropertyValue::String("b".into()));
        }
        for i in 8..10 {
            index.insert(i, path.clone(), PropertyValue::String("c".into()));
        }

        let agg = GinAggregator::new(&index);
        let top = agg.top_values(&path, 2);

        assert_eq!(top.len(), 2);
        assert_eq!(top[0].0, PropertyValue::String("a".into()));
        assert_eq!(top[0].1, 5);
        assert_eq!(top[1].0, PropertyValue::String("b".into()));
        assert_eq!(top[1].1, 3);
    }

    #[test]
    fn test_aggregator_min_max() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "level");

        index.insert(1, path.clone(), PropertyValue::Integer(5));
        index.insert(2, path.clone(), PropertyValue::Integer(10));
        index.insert(3, path.clone(), PropertyValue::Integer(3));

        let agg = GinAggregator::new(&index);

        assert_eq!(agg.min(&path), Some(PropertyValue::Integer(3)));
        assert_eq!(agg.max(&path), Some(PropertyValue::Integer(10)));
    }

    #[test]
    fn test_aggregator_exists() {
        let index = create_test_index();
        let path1 = PropertyPath::from_str(1, "exists");
        let path2 = PropertyPath::from_str(1, "missing");

        index.insert(1, path1.clone(), PropertyValue::Integer(1));

        let agg = GinAggregator::new(&index);

        assert!(agg.exists(&path1));
        assert!(!agg.exists(&path2));
    }

    // =========================================================================
    // Bulk Updater Tests
    // =========================================================================

    #[test]
    fn test_bulk_updater_index_entity() {
        let index = create_test_index();
        let updater = GinBulkUpdater::new(&index);

        let json = json!({
            "name": "Alice",
            "level": 10,
            "active": true
        });

        let count = updater.index_entity(1, 1, &json);
        assert_eq!(count, 3);

        let path = PropertyPath::from_str(1, "name");
        let posting = index.lookup(&path, &PropertyValue::String("Alice".into()));
        assert!(posting.is_some());
        assert!(posting.unwrap().contains(1));
    }

    #[test]
    fn test_bulk_updater_remove_entity() {
        let index = create_test_index();
        let updater = GinBulkUpdater::new(&index);

        let json = json!({
            "name": "Alice",
            "level": 10
        });

        updater.index_entity(1, 1, &json);
        let count = updater.remove_entity_component(1, 1, &json);
        assert_eq!(count, 2);

        let path = PropertyPath::from_str(1, "name");
        let posting = index.lookup(&path, &PropertyValue::String("Alice".into()));
        assert!(posting.is_none());
    }

    #[test]
    fn test_bulk_updater_update_entity() {
        let index = create_test_index();
        let updater = GinBulkUpdater::new(&index);

        let old_json = json!({ "name": "Alice" });
        let new_json = json!({ "name": "Bob" });

        updater.index_entity(1, 1, &old_json);
        let (removed, added) = updater.update_entity(1, 1, &old_json, &new_json);

        assert_eq!(removed, 1);
        assert_eq!(added, 1);

        let path = PropertyPath::from_str(1, "name");
        assert!(index
            .lookup(&path, &PropertyValue::String("Alice".into()))
            .is_none());
        assert!(index
            .lookup(&path, &PropertyValue::String("Bob".into()))
            .is_some());
    }

    #[test]
    fn test_bulk_updater_batch() {
        let index = create_test_index();
        let updater = GinBulkUpdater::new(&index);

        let json1 = json!({ "name": "A" });
        let json2 = json!({ "name": "B" });
        let json3 = json!({ "name": "C" });

        let entities = vec![(1u64, 1u32, &json1), (2, 1, &json2), (3, 1, &json3)];

        let count = updater.index_batch(entities);
        assert_eq!(count, 3);

        assert_eq!(index.key_count(), 3);
    }

    // =========================================================================
    // Edge Cases
    // =========================================================================

    #[test]
    fn test_query_no_matches() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "status");

        index.insert(1, path.clone(), PropertyValue::String("active".into()));

        let result = GinQuery::new(&index)
            .filter(GinCondition::eq(
                path.clone(),
                PropertyValue::String("nonexistent".into()),
            ))
            .execute()
            .unwrap();

        assert!(result.is_empty());
    }

    #[test]
    fn test_range_query_no_matches() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "level");

        index.insert(1, path.clone(), PropertyValue::Integer(5));

        let result = GinQuery::new(&index)
            .filter(GinCondition::gt(path.clone(), PropertyValue::Integer(100)))
            .execute()
            .unwrap();

        assert!(result.is_empty());
    }

    #[test]
    fn test_starts_with_empty_prefix() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "name");

        index.insert(1, path.clone(), PropertyValue::String("Alice".into()));
        index.insert(2, path.clone(), PropertyValue::String("Bob".into()));

        let result = GinQuery::new(&index)
            .filter(GinCondition::starts_with(path.clone(), ""))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 2); // All strings start with empty string
    }

    #[test]
    fn test_contains_non_string() {
        let index = create_test_index();
        let path = PropertyPath::from_str(1, "value");

        index.insert(1, path.clone(), PropertyValue::Integer(42));
        index.insert(2, path.clone(), PropertyValue::String("test42".into()));

        let result = GinQuery::new(&index)
            .filter(GinCondition::contains(path.clone(), "42"))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 1); // Only string matches
        assert!(result.contains(2));
    }
}
