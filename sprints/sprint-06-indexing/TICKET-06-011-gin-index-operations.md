# TICKET-06-011: GIN Index Operations

## Summary
Implement GIN index query operations including equality, range, prefix, and multi-value lookups.

## Priority
**Critical** - Enables property queries

## Estimated Effort
**5 Story Points** (2-3 days)

## Dependencies
- TICKET-06-010 (GIN-Style Property Index Structure)

## Description

GIN indexes support various query patterns:
- Equality: `property = value`
- Range: `property >= value`
- Prefix: `property STARTS WITH value`
- Contains: `property CONTAINS value`
- Multi-value AND/OR combinations

### Query Types

| Query | Description | Use Case |
|-------|-------------|----------|
| Equality | Exact match | `status = "active"` |
| Range | Comparison | `level >= 10` |
| Prefix | String prefix | `name LIKE "Jo%"` |
| IN | Multiple values | `status IN ("active", "pending")` |
| ALL | All values match | Array contains all |

## Technical Specification

### File Location
`ecsdb-index/src/gin/operations.rs`

### Implementation

```rust
use std::ops::RangeBounds;
use roaring::RoaringBitmap;

use crate::gin::structure::{
    GinIndex, GinKey, PropertyPath, PropertyValue, PostingList, OrderedFloat,
    ComponentId, EntityId,
};
use crate::traits::IndexError;

/// GIN query operators
#[derive(Debug, Clone)]
pub enum GinOperator {
    /// Exact equality
    Eq(PropertyValue),
    /// Not equal
    Ne(PropertyValue),
    /// Less than
    Lt(PropertyValue),
    /// Less than or equal
    Le(PropertyValue),
    /// Greater than
    Gt(PropertyValue),
    /// Greater than or equal
    Ge(PropertyValue),
    /// Between (inclusive)
    Between(PropertyValue, PropertyValue),
    /// String prefix match
    StartsWith(String),
    /// String contains
    Contains(String),
    /// In set of values
    In(Vec<PropertyValue>),
    /// Not in set of values
    NotIn(Vec<PropertyValue>),
    /// Is null
    IsNull,
    /// Is not null
    IsNotNull,
}

/// A single condition in a GIN query
#[derive(Debug, Clone)]
pub struct GinCondition {
    pub path: PropertyPath,
    pub operator: GinOperator,
}

impl GinCondition {
    pub fn eq(path: PropertyPath, value: PropertyValue) -> Self {
        Self { path, operator: GinOperator::Eq(value) }
    }

    pub fn ne(path: PropertyPath, value: PropertyValue) -> Self {
        Self { path, operator: GinOperator::Ne(value) }
    }

    pub fn gt(path: PropertyPath, value: PropertyValue) -> Self {
        Self { path, operator: GinOperator::Gt(value) }
    }

    pub fn ge(path: PropertyPath, value: PropertyValue) -> Self {
        Self { path, operator: GinOperator::Ge(value) }
    }

    pub fn lt(path: PropertyPath, value: PropertyValue) -> Self {
        Self { path, operator: GinOperator::Lt(value) }
    }

    pub fn le(path: PropertyPath, value: PropertyValue) -> Self {
        Self { path, operator: GinOperator::Le(value) }
    }

    pub fn between(path: PropertyPath, low: PropertyValue, high: PropertyValue) -> Self {
        Self { path, operator: GinOperator::Between(low, high) }
    }

    pub fn starts_with(path: PropertyPath, prefix: String) -> Self {
        Self { path, operator: GinOperator::StartsWith(prefix) }
    }

    pub fn contains(path: PropertyPath, substring: String) -> Self {
        Self { path, operator: GinOperator::Contains(substring) }
    }

    pub fn in_values(path: PropertyPath, values: Vec<PropertyValue>) -> Self {
        Self { path, operator: GinOperator::In(values) }
    }
}

/// Query builder for GIN operations
pub struct GinQuery<'a> {
    index: &'a GinIndex,
    conditions: Vec<GinCondition>,
    combine: CombineMode,
}

/// How to combine multiple conditions
#[derive(Debug, Clone, Copy)]
pub enum CombineMode {
    /// All conditions must match (AND)
    All,
    /// Any condition can match (OR)
    Any,
}

impl<'a> GinQuery<'a> {
    pub fn new(index: &'a GinIndex) -> Self {
        Self {
            index,
            conditions: Vec::new(),
            combine: CombineMode::All,
        }
    }

    /// Add a condition
    pub fn filter(mut self, condition: GinCondition) -> Self {
        self.conditions.push(condition);
        self
    }

    /// Set combination mode to AND
    pub fn and_all(mut self) -> Self {
        self.combine = CombineMode::All;
        self
    }

    /// Set combination mode to OR
    pub fn or_any(mut self) -> Self {
        self.combine = CombineMode::Any;
        self
    }

    /// Execute the query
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
            results.push(bitmap);
        }

        let final_bitmap = match self.combine {
            CombineMode::All => {
                results.into_iter()
                    .reduce(|a, b| a & b)
                    .unwrap_or_default()
            }
            CombineMode::Any => {
                results.into_iter()
                    .reduce(|a, b| a | b)
                    .unwrap_or_default()
            }
        };

        stats.result_count = final_bitmap.len();

        Ok(GinQueryResult {
            entities: final_bitmap,
            stats,
        })
    }

    /// Evaluate a single condition
    fn evaluate_condition(&self, condition: &GinCondition) -> Result<RoaringBitmap, IndexError> {
        match &condition.operator {
            GinOperator::Eq(value) => {
                self.lookup_exact(&condition.path, value)
            }
            GinOperator::Ne(value) => {
                // All entities with this path minus those with this value
                let all = self.index.entities_with_path(&condition.path);
                let matching = self.lookup_exact(&condition.path, value)?;
                Ok(all - matching)
            }
            GinOperator::Lt(value) => {
                self.lookup_range(&condition.path, None, Some(value), false)
            }
            GinOperator::Le(value) => {
                self.lookup_range(&condition.path, None, Some(value), true)
            }
            GinOperator::Gt(value) => {
                self.lookup_range(&condition.path, Some(value), None, false)
            }
            GinOperator::Ge(value) => {
                self.lookup_range(&condition.path, Some(value), None, true)
            }
            GinOperator::Between(low, high) => {
                self.lookup_range(&condition.path, Some(low), Some(high), true)
            }
            GinOperator::StartsWith(prefix) => {
                self.lookup_prefix(&condition.path, prefix)
            }
            GinOperator::Contains(substring) => {
                self.lookup_contains(&condition.path, substring)
            }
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
            GinOperator::IsNull => {
                self.lookup_exact(&condition.path, &PropertyValue::Null)
            }
            GinOperator::IsNotNull => {
                let all = self.index.entities_with_path(&condition.path);
                let nulls = self.lookup_exact(&condition.path, &PropertyValue::Null)?;
                Ok(all - nulls)
            }
        }
    }

    /// Look up exact value match
    fn lookup_exact(
        &self,
        path: &PropertyPath,
        value: &PropertyValue,
    ) -> Result<RoaringBitmap, IndexError> {
        Ok(self.index.lookup(path, value)
            .map(|p| p.into_bitmap())
            .unwrap_or_default())
    }

    /// Look up range of values
    fn lookup_range(
        &self,
        path: &PropertyPath,
        low: Option<&PropertyValue>,
        high: Option<&PropertyValue>,
        inclusive: bool,
    ) -> Result<RoaringBitmap, IndexError> {
        let all_values = self.index.distinct_values(path);
        let mut result = RoaringBitmap::new();

        for value in all_values {
            let in_range = Self::value_in_range(&value, low, high, inclusive);
            if in_range {
                if let Some(posting) = self.index.lookup(path, &value) {
                    result |= posting.bitmap();
                }
            }
        }

        Ok(result)
    }

    /// Check if a value is in a range
    fn value_in_range(
        value: &PropertyValue,
        low: Option<&PropertyValue>,
        high: Option<&PropertyValue>,
        inclusive: bool,
    ) -> bool {
        if let Some(low) = low {
            let cmp = value.cmp(low);
            if inclusive && cmp == std::cmp::Ordering::Less {
                return false;
            }
            if !inclusive && cmp != std::cmp::Ordering::Greater {
                return false;
            }
        }

        if let Some(high) = high {
            let cmp = value.cmp(high);
            if inclusive && cmp == std::cmp::Ordering::Greater {
                return false;
            }
            if !inclusive && cmp != std::cmp::Ordering::Less {
                return false;
            }
        }

        true
    }

    /// Look up string prefix match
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

    /// Look up string contains match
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

/// Result of a GIN query
#[derive(Debug, Clone)]
pub struct GinQueryResult {
    /// Entity IDs matching the query
    entities: RoaringBitmap,
    /// Query statistics
    stats: GinQueryStats,
}

impl GinQueryResult {
    pub fn empty() -> Self {
        Self {
            entities: RoaringBitmap::new(),
            stats: GinQueryStats::default(),
        }
    }

    pub fn count(&self) -> u64 {
        self.entities.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.entities.iter().map(|id| id as EntityId)
    }

    pub fn to_vec(&self) -> Vec<EntityId> {
        self.entities.iter().map(|id| id as EntityId).collect()
    }

    pub fn contains(&self, entity_id: EntityId) -> bool {
        if entity_id <= u32::MAX as u64 {
            self.entities.contains(entity_id as u32)
        } else {
            false
        }
    }

    pub fn bitmap(&self) -> &RoaringBitmap {
        &self.entities
    }

    pub fn into_bitmap(self) -> RoaringBitmap {
        self.entities
    }

    pub fn stats(&self) -> &GinQueryStats {
        &self.stats
    }
}

/// Statistics about query execution
#[derive(Debug, Clone, Default)]
pub struct GinQueryStats {
    /// Number of conditions evaluated
    pub conditions_evaluated: usize,
    /// Number of posting list entries scanned
    pub postings_scanned: u64,
    /// Number of results
    pub result_count: u64,
}

/// Aggregation operations on GIN results
pub struct GinAggregator<'a> {
    index: &'a GinIndex,
}

impl<'a> GinAggregator<'a> {
    pub fn new(index: &'a GinIndex) -> Self {
        Self { index }
    }

    /// Count entities with a specific property
    pub fn count(&self, path: &PropertyPath) -> u64 {
        self.index.entities_with_path(path).len()
    }

    /// Count entities with a specific value
    pub fn count_value(&self, path: &PropertyPath, value: &PropertyValue) -> u64 {
        self.index.lookup(path, value)
            .map(|p| p.len())
            .unwrap_or(0)
    }

    /// Get distinct value count for a property
    pub fn distinct_count(&self, path: &PropertyPath) -> usize {
        self.index.distinct_values(path).len()
    }

    /// Get value distribution (value -> count)
    pub fn value_distribution(&self, path: &PropertyPath) -> Vec<(PropertyValue, u64)> {
        let values = self.index.distinct_values(path);
        values.into_iter()
            .map(|v| {
                let count = self.count_value(path, &v);
                (v, count)
            })
            .collect()
    }

    /// Get top N values by frequency
    pub fn top_values(&self, path: &PropertyPath, n: usize) -> Vec<(PropertyValue, u64)> {
        let mut dist = self.value_distribution(path);
        dist.sort_by(|a, b| b.1.cmp(&a.1));
        dist.truncate(n);
        dist
    }

    /// Get min value (for comparable types)
    pub fn min(&self, path: &PropertyPath) -> Option<PropertyValue> {
        self.index.distinct_values(path).into_iter().min()
    }

    /// Get max value (for comparable types)
    pub fn max(&self, path: &PropertyPath) -> Option<PropertyValue> {
        self.index.distinct_values(path).into_iter().max()
    }
}

/// Bulk update operations
pub struct GinBulkUpdater<'a> {
    index: &'a GinIndex,
}

impl<'a> GinBulkUpdater<'a> {
    pub fn new(index: &'a GinIndex) -> Self {
        Self { index }
    }

    /// Index an entity's JSON document
    pub fn index_entity(
        &self,
        entity_id: EntityId,
        component_id: ComponentId,
        json: &serde_json::Value,
    ) -> usize {
        use crate::gin::structure::JsonExtractor;

        let extractor = JsonExtractor::new();
        let pairs = extractor.extract(component_id, json);

        let mut count = 0;
        for (path, value) in pairs {
            if self.index.insert(entity_id, path, value) {
                count += 1;
            }
        }
        count
    }

    /// Remove an entity's indexed data for a component
    pub fn remove_entity_component(
        &self,
        entity_id: EntityId,
        component_id: ComponentId,
        json: &serde_json::Value,
    ) -> usize {
        use crate::gin::structure::JsonExtractor;

        let extractor = JsonExtractor::new();
        let pairs = extractor.extract(component_id, json);

        let mut count = 0;
        for (path, value) in pairs {
            if self.index.remove(entity_id, path, value) {
                count += 1;
            }
        }
        count
    }
}
```

## Acceptance Criteria

1. **Operators**
   - [ ] Equality (=)
   - [ ] Inequality (<>)
   - [ ] Comparisons (<, <=, >, >=)
   - [ ] Between
   - [ ] IN / NOT IN
   - [ ] IS NULL / IS NOT NULL

2. **String Operations**
   - [ ] Prefix match (STARTS WITH)
   - [ ] Contains match

3. **Query Builder**
   - [ ] Fluent API
   - [ ] AND/OR combination
   - [ ] Returns bitmap result

4. **Aggregations**
   - [ ] Count
   - [ ] Distinct count
   - [ ] Value distribution
   - [ ] Min/Max

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_equality_query() {
        let index = GinIndex::new("test");
        let path = PropertyPath::from_str(1, "status");

        index.insert(1, path.clone(), PropertyValue::String("active".into()));
        index.insert(2, path.clone(), PropertyValue::String("idle".into()));

        let result = GinQuery::new(&index)
            .filter(GinCondition::eq(path.clone(), PropertyValue::String("active".into())))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 1);
        assert!(result.contains(1));
    }

    #[test]
    fn test_range_query() {
        let index = GinIndex::new("test");
        let path = PropertyPath::from_str(1, "level");

        for i in 1..=10 {
            index.insert(i, path.clone(), PropertyValue::Integer(i as i64));
        }

        let result = GinQuery::new(&index)
            .filter(GinCondition::ge(path.clone(), PropertyValue::Integer(5)))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 6); // 5, 6, 7, 8, 9, 10
    }

    #[test]
    fn test_in_query() {
        let index = GinIndex::new("test");
        let path = PropertyPath::from_str(1, "status");

        index.insert(1, path.clone(), PropertyValue::String("active".into()));
        index.insert(2, path.clone(), PropertyValue::String("pending".into()));
        index.insert(3, path.clone(), PropertyValue::String("idle".into()));

        let result = GinQuery::new(&index)
            .filter(GinCondition::in_values(path.clone(), vec![
                PropertyValue::String("active".into()),
                PropertyValue::String("pending".into()),
            ]))
            .execute()
            .unwrap();

        assert_eq!(result.count(), 2);
    }

    #[test]
    fn test_combined_query() {
        let index = GinIndex::new("test");
        let status_path = PropertyPath::from_str(1, "status");
        let level_path = PropertyPath::from_str(1, "level");

        index.insert(1, status_path.clone(), PropertyValue::String("active".into()));
        index.insert(1, level_path.clone(), PropertyValue::Integer(10));
        index.insert(2, status_path.clone(), PropertyValue::String("active".into()));
        index.insert(2, level_path.clone(), PropertyValue::Integer(5));

        let result = GinQuery::new(&index)
            .filter(GinCondition::eq(status_path, PropertyValue::String("active".into())))
            .filter(GinCondition::ge(level_path, PropertyValue::Integer(8)))
            .and_all()
            .execute()
            .unwrap();

        assert_eq!(result.count(), 1);
        assert!(result.contains(1));
    }
}
```

## Notes

- Range queries scan all values for path (could be optimized with sorted storage)
- String operations are linear in distinct values
- Combine mode allows flexible AND/OR logic
- Aggregator provides analytics capabilities
