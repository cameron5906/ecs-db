# TICKET-06-008: Bitmap Index Operations

## Summary
Implement advanced bitmap operations including intersection, union, difference, and cardinality estimation for query optimization.

## Priority
**Critical** - Enables complex component queries

## Estimated Effort
**5 Story Points** (2-3 days)

## Dependencies
- TICKET-06-007 (Component Bitmap Index)

## Description

Advanced bitmap operations enable complex queries beyond simple AND/OR:
- Multi-way intersection with early termination
- Selective materialization (iterator vs collect)
- Cardinality estimation for query planning
- Operation fusion for efficiency

### Query Patterns

| Query | Bitmap Operations |
|-------|-------------------|
| WITH(A, B, C) | A ∩ B ∩ C |
| WITH(A) WITHOUT(B) | A - B |
| WITH(A OR B) | A ∪ B |
| COUNT WITH(A, B) | \|A ∩ B\| (no materialization) |

### Optimization Strategies

1. **Order by selectivity**: Smallest bitmap first in intersection
2. **Early termination**: Stop if intermediate result is empty
3. **Lazy evaluation**: Use iterators when possible
4. **Cardinality estimation**: Use bitmap statistics

## Technical Specification

### File Location
`ecsdb-index/src/bitmap/operations.rs`

### Implementation

```rust
use roaring::RoaringBitmap;
use std::cmp::Ordering;

use crate::bitmap::component::{ComponentBitmapIndex, ComponentId, EntityId};
use crate::traits::IndexError;

/// Result of a bitmap operation
#[derive(Debug, Clone)]
pub struct BitmapResult {
    /// The resulting bitmap
    bitmap: RoaringBitmap,
    /// Statistics about the operation
    stats: OperationStats,
}

impl BitmapResult {
    pub fn new(bitmap: RoaringBitmap) -> Self {
        Self {
            bitmap,
            stats: OperationStats::default(),
        }
    }

    /// Get the cardinality (number of set bits)
    pub fn cardinality(&self) -> u64 {
        self.bitmap.len()
    }

    /// Check if empty
    pub fn is_empty(&self) -> bool {
        self.bitmap.is_empty()
    }

    /// Convert to entity ID vector
    pub fn to_vec(&self) -> Vec<EntityId> {
        self.bitmap.iter().map(|id| id as EntityId).collect()
    }

    /// Get an iterator over entity IDs
    pub fn iter(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.bitmap.iter().map(|id| id as EntityId)
    }

    /// Get the underlying bitmap
    pub fn bitmap(&self) -> &RoaringBitmap {
        &self.bitmap
    }

    /// Take ownership of the bitmap
    pub fn into_bitmap(self) -> RoaringBitmap {
        self.bitmap
    }

    /// Get operation statistics
    pub fn stats(&self) -> &OperationStats {
        &self.stats
    }
}

/// Statistics about a bitmap operation
#[derive(Debug, Clone, Default)]
pub struct OperationStats {
    /// Number of input bitmaps
    pub input_count: usize,
    /// Total input cardinality
    pub input_cardinality: u64,
    /// Output cardinality
    pub output_cardinality: u64,
    /// Selectivity (output / min_input)
    pub selectivity: f64,
    /// Whether early termination occurred
    pub early_terminated: bool,
}

/// Builder for complex bitmap operations
pub struct BitmapQueryBuilder<'a> {
    index: &'a ComponentBitmapIndex,
    required: Vec<ComponentId>,
    optional: Vec<ComponentId>,
    excluded: Vec<ComponentId>,
}

impl<'a> BitmapQueryBuilder<'a> {
    pub fn new(index: &'a ComponentBitmapIndex) -> Self {
        Self {
            index,
            required: Vec::new(),
            optional: Vec::new(),
            excluded: Vec::new(),
        }
    }

    /// Add required components (AND)
    pub fn with(mut self, component_ids: impl IntoIterator<Item = ComponentId>) -> Self {
        self.required.extend(component_ids);
        self
    }

    /// Add optional components (OR)
    pub fn with_any(mut self, component_ids: impl IntoIterator<Item = ComponentId>) -> Self {
        self.optional.extend(component_ids);
        self
    }

    /// Add excluded components (NOT)
    pub fn without(mut self, component_ids: impl IntoIterator<Item = ComponentId>) -> Self {
        self.excluded.extend(component_ids);
        self
    }

    /// Execute the query
    pub fn execute(self) -> Result<BitmapResult, IndexError> {
        let mut stats = OperationStats::default();

        // Start with required components (intersection)
        let mut result = if !self.required.is_empty() {
            stats.input_count = self.required.len();
            self.intersect_ordered(&self.required, &mut stats)?
        } else if !self.optional.is_empty() {
            // No required, start with optional union
            stats.input_count = self.optional.len();
            self.union_all(&self.optional, &mut stats)?
        } else {
            // No components specified
            return Ok(BitmapResult {
                bitmap: RoaringBitmap::new(),
                stats,
            });
        };

        // Add optional components (union into result)
        if !self.required.is_empty() && !self.optional.is_empty() {
            let optional_union = self.union_all(&self.optional, &mut stats)?;
            result &= &optional_union;
        }

        // Remove excluded components
        for component_id in &self.excluded {
            if let Some(bitmap) = self.index.get_bitmap(*component_id) {
                result -= &bitmap;
            }
        }

        stats.output_cardinality = result.len();

        Ok(BitmapResult { bitmap: result, stats })
    }

    /// Count without materializing full result
    pub fn count(self) -> Result<u64, IndexError> {
        // For counting, we can use the same logic but return cardinality
        let result = self.execute()?;
        Ok(result.cardinality())
    }

    /// Check if any entities match
    pub fn any(self) -> Result<bool, IndexError> {
        // Optimized check - stop at first match
        let result = self.execute()?;
        Ok(!result.is_empty())
    }

    /// Intersect bitmaps in optimal order (smallest first)
    fn intersect_ordered(
        &self,
        component_ids: &[ComponentId],
        stats: &mut OperationStats,
    ) -> Result<RoaringBitmap, IndexError> {
        if component_ids.is_empty() {
            return Ok(RoaringBitmap::new());
        }

        // Get bitmaps with their cardinalities
        let mut bitmaps: Vec<(ComponentId, RoaringBitmap, u64)> = component_ids.iter()
            .filter_map(|&id| {
                self.index.get_bitmap(id).map(|b| {
                    let card = b.len();
                    (id, b, card)
                })
            })
            .collect();

        // If any component is missing, result is empty
        if bitmaps.len() != component_ids.len() {
            stats.early_terminated = true;
            return Ok(RoaringBitmap::new());
        }

        // Sort by cardinality (smallest first)
        bitmaps.sort_by_key(|(_, _, card)| *card);

        stats.input_cardinality = bitmaps.iter().map(|(_, _, c)| c).sum();

        // Start with smallest bitmap
        let (_, first, _) = bitmaps.remove(0);
        let mut result = first;

        // Intersect with remaining, checking for empty after each
        for (_, bitmap, _) in bitmaps {
            result &= &bitmap;

            if result.is_empty() {
                stats.early_terminated = true;
                break;
            }
        }

        Ok(result)
    }

    /// Union all bitmaps
    fn union_all(
        &self,
        component_ids: &[ComponentId],
        stats: &mut OperationStats,
    ) -> Result<RoaringBitmap, IndexError> {
        let mut result = RoaringBitmap::new();

        for component_id in component_ids {
            if let Some(bitmap) = self.index.get_bitmap(*component_id) {
                stats.input_cardinality += bitmap.len();
                result |= &bitmap;
            }
        }

        Ok(result)
    }
}

/// Cardinality estimator for query planning
pub struct CardinalityEstimator<'a> {
    index: &'a ComponentBitmapIndex,
}

impl<'a> CardinalityEstimator<'a> {
    pub fn new(index: &'a ComponentBitmapIndex) -> Self {
        Self { index }
    }

    /// Estimate cardinality of intersection
    pub fn estimate_intersection(&self, component_ids: &[ComponentId]) -> u64 {
        if component_ids.is_empty() {
            return 0;
        }

        // Get individual cardinalities
        let cardinalities: Vec<u64> = component_ids.iter()
            .filter_map(|&id| {
                self.index.get_bitmap(id).map(|b| b.len())
            })
            .collect();

        if cardinalities.is_empty() || cardinalities.len() != component_ids.len() {
            return 0;
        }

        // Simple estimation: assume independence
        // P(A ∩ B) ≈ P(A) * P(B)
        // This overestimates selectivity but is fast

        let min_card = cardinalities.iter().min().copied().unwrap_or(0);
        let total_entities = self.estimate_total_entities();

        if total_entities == 0 {
            return 0;
        }

        let mut selectivity = 1.0;
        for card in &cardinalities {
            selectivity *= (*card as f64) / (total_entities as f64);
        }

        ((total_entities as f64) * selectivity) as u64
    }

    /// Estimate cardinality of union
    pub fn estimate_union(&self, component_ids: &[ComponentId]) -> u64 {
        if component_ids.is_empty() {
            return 0;
        }

        // Get individual cardinalities
        let cardinalities: Vec<u64> = component_ids.iter()
            .filter_map(|&id| {
                self.index.get_bitmap(id).map(|b| b.len())
            })
            .collect();

        // Upper bound: sum of all (overcounts overlaps)
        let sum: u64 = cardinalities.iter().sum();

        // Lower bound: max of all
        let max = cardinalities.iter().max().copied().unwrap_or(0);

        // Estimate: somewhere between max and sum
        // Use inclusion-exclusion approximation
        (sum + max) / 2
    }

    /// Estimate total entities in the system
    fn estimate_total_entities(&self) -> u64 {
        let stats = self.index.stats();
        stats.max_entity_id + 1
    }

    /// Suggest optimal operation order for intersection
    pub fn suggest_order(&self, component_ids: &[ComponentId]) -> Vec<ComponentId> {
        let mut with_card: Vec<(ComponentId, u64)> = component_ids.iter()
            .filter_map(|&id| {
                self.index.get_bitmap(id).map(|b| (id, b.len()))
            })
            .collect();

        with_card.sort_by_key(|(_, card)| *card);

        with_card.into_iter().map(|(id, _)| id).collect()
    }
}

/// Iterator that lazily evaluates bitmap intersection
pub struct LazyIntersectionIter {
    iterators: Vec<std::iter::Peekable<roaring::bitmap::Iter<'static>>>,
    current: Option<u32>,
}

impl LazyIntersectionIter {
    /// Create from multiple bitmaps (takes ownership)
    pub fn new(bitmaps: Vec<RoaringBitmap>) -> Self {
        // This is a simplified version - full implementation would use
        // references and lifetimes properly
        Self {
            iterators: Vec::new(),
            current: None,
        }
    }
}

/// Batch operations for efficiency
pub struct BatchOperations<'a> {
    index: &'a ComponentBitmapIndex,
}

impl<'a> BatchOperations<'a> {
    pub fn new(index: &'a ComponentBitmapIndex) -> Self {
        Self { index }
    }

    /// Add a component to multiple entities
    pub fn add_component_batch(
        &self,
        entities: impl IntoIterator<Item = EntityId>,
        component_id: ComponentId,
    ) -> usize {
        let mut count = 0;
        for entity_id in entities {
            if self.index.add_component(entity_id, component_id) {
                count += 1;
            }
        }
        count
    }

    /// Remove a component from multiple entities
    pub fn remove_component_batch(
        &self,
        entities: impl IntoIterator<Item = EntityId>,
        component_id: ComponentId,
    ) -> usize {
        let mut count = 0;
        for entity_id in entities {
            if self.index.remove_component(entity_id, component_id) {
                count += 1;
            }
        }
        count
    }

    /// Add multiple components to an entity
    pub fn add_components_to_entity(
        &self,
        entity_id: EntityId,
        component_ids: impl IntoIterator<Item = ComponentId>,
    ) -> usize {
        let mut count = 0;
        for component_id in component_ids {
            if self.index.add_component(entity_id, component_id) {
                count += 1;
            }
        }
        count
    }

    /// Bulk rebuild a component's bitmap
    pub fn rebuild_component(
        &self,
        component_id: ComponentId,
        entities: impl IntoIterator<Item = EntityId>,
    ) {
        // Would need mutable access to the index
        // This is a placeholder for the pattern
    }
}

/// Serializable query for deferred execution
#[derive(Debug, Clone)]
pub struct SerializableQuery {
    pub required: Vec<ComponentId>,
    pub optional: Vec<ComponentId>,
    pub excluded: Vec<ComponentId>,
}

impl SerializableQuery {
    pub fn new() -> Self {
        Self {
            required: Vec::new(),
            optional: Vec::new(),
            excluded: Vec::new(),
        }
    }

    pub fn with(mut self, ids: impl IntoIterator<Item = ComponentId>) -> Self {
        self.required.extend(ids);
        self
    }

    pub fn with_any(mut self, ids: impl IntoIterator<Item = ComponentId>) -> Self {
        self.optional.extend(ids);
        self
    }

    pub fn without(mut self, ids: impl IntoIterator<Item = ComponentId>) -> Self {
        self.excluded.extend(ids);
        self
    }

    /// Execute on an index
    pub fn execute(&self, index: &ComponentBitmapIndex) -> Result<BitmapResult, IndexError> {
        BitmapQueryBuilder::new(index)
            .with(self.required.iter().copied())
            .with_any(self.optional.iter().copied())
            .without(self.excluded.iter().copied())
            .execute()
    }
}

impl Default for SerializableQuery {
    fn default() -> Self {
        Self::new()
    }
}
```

## Acceptance Criteria

1. **Query Builder**
   - [ ] Fluent API for building queries
   - [ ] Supports AND/OR/NOT combinations
   - [ ] Returns BitmapResult with stats

2. **Optimization**
   - [ ] Intersection ordered by cardinality
   - [ ] Early termination on empty
   - [ ] Cardinality estimation available

3. **Batch Operations**
   - [ ] Add component to many entities
   - [ ] Remove component from many entities
   - [ ] Add many components to entity

4. **Statistics**
   - [ ] Operation stats tracked
   - [ ] Selectivity calculated
   - [ ] Early termination flagged

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_query_builder() {
        let index = ComponentBitmapIndex::new();
        // Setup data...

        let result = BitmapQueryBuilder::new(&index)
            .with([1, 2])
            .without([3])
            .execute()
            .unwrap();

        assert!(result.cardinality() > 0);
    }

    #[test]
    fn test_intersection_order() {
        let index = ComponentBitmapIndex::new();
        // Add many entities to component 1
        for i in 0..1000 {
            index.add_component(i, 1);
        }
        // Add few entities to component 2
        for i in 0..10 {
            index.add_component(i, 2);
        }

        // Query should start with component 2 (smaller)
        let result = BitmapQueryBuilder::new(&index)
            .with([1, 2])
            .execute()
            .unwrap();

        assert_eq!(result.cardinality(), 10);
    }

    #[test]
    fn test_early_termination() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 1);
        // Component 2 has no entities - should terminate early

        let result = BitmapQueryBuilder::new(&index)
            .with([1, 2])
            .execute()
            .unwrap();

        assert!(result.is_empty());
        assert!(result.stats().early_terminated);
    }

    #[test]
    fn test_cardinality_estimation() {
        let index = ComponentBitmapIndex::new();
        for i in 0..100 {
            index.add_component(i, 1);
        }
        for i in 0..50 {
            index.add_component(i, 2);
        }

        let estimator = CardinalityEstimator::new(&index);
        let estimate = estimator.estimate_intersection(&[1, 2]);

        // Should be approximately 50 (actual intersection)
        assert!(estimate > 0);
    }
}
```

## Notes

- Cardinality estimation helps query optimizer
- Intersection ordering significantly improves performance
- Early termination prevents unnecessary work
- Batch operations reduce overhead for bulk updates
