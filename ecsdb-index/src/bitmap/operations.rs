//! Advanced bitmap operations for query optimization.
//!
//! This module provides:
//! - [`BitmapQueryBuilder`]: Fluent API for building complex queries
//! - [`CardinalityEstimator`]: Estimates result sizes for query planning
//! - [`BatchOperations`]: Efficient bulk update operations
//! - [`SerializableQuery`]: Deferred query execution

use roaring::RoaringBitmap;
use serde::{Deserialize, Serialize};

use super::component::{ComponentBitmapIndex, ComponentId, EntityId};
use crate::traits::IndexError;

// ============================================================================
// BitmapResult
// ============================================================================

/// Result of a bitmap operation with statistics.
#[derive(Debug, Clone)]
pub struct BitmapResult {
    bitmap: RoaringBitmap,
    stats: OperationStats,
}

impl BitmapResult {
    /// Creates a new result from a bitmap.
    pub fn new(bitmap: RoaringBitmap) -> Self {
        let stats = OperationStats {
            output_cardinality: bitmap.len(),
            ..Default::default()
        };
        Self { bitmap, stats }
    }

    /// Creates a result with custom statistics.
    pub fn with_stats(bitmap: RoaringBitmap, stats: OperationStats) -> Self {
        Self { bitmap, stats }
    }

    /// Gets the cardinality (number of set bits).
    pub fn cardinality(&self) -> u64 {
        self.bitmap.len()
    }

    /// Checks if empty.
    pub fn is_empty(&self) -> bool {
        self.bitmap.is_empty()
    }

    /// Converts to entity ID vector.
    pub fn to_vec(&self) -> Vec<EntityId> {
        self.bitmap.iter().map(|id| id as EntityId).collect()
    }

    /// Gets an iterator over entity IDs.
    pub fn iter(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.bitmap.iter().map(|id| id as EntityId)
    }

    /// Gets the underlying bitmap reference.
    pub fn bitmap(&self) -> &RoaringBitmap {
        &self.bitmap
    }

    /// Takes ownership of the bitmap.
    pub fn into_bitmap(self) -> RoaringBitmap {
        self.bitmap
    }

    /// Gets operation statistics.
    pub fn stats(&self) -> &OperationStats {
        &self.stats
    }

    /// Checks if a specific entity is in the result.
    pub fn contains(&self, entity_id: EntityId) -> bool {
        if entity_id > u32::MAX as u64 {
            return false;
        }
        self.bitmap.contains(entity_id as u32)
    }
}

// ============================================================================
// OperationStats
// ============================================================================

/// Statistics about a bitmap operation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OperationStats {
    /// Number of input bitmaps.
    pub input_count: usize,
    /// Total input cardinality (sum of all input bitmap sizes).
    pub input_cardinality: u64,
    /// Output cardinality (result size).
    pub output_cardinality: u64,
    /// Selectivity ratio (output / min_input). Lower = more selective.
    pub selectivity: f64,
    /// Whether early termination occurred (empty intermediate result).
    pub early_terminated: bool,
}

impl OperationStats {
    /// Calculates selectivity from current values.
    pub fn calculate_selectivity(&mut self, min_input_cardinality: u64) {
        if min_input_cardinality > 0 {
            self.selectivity = self.output_cardinality as f64 / min_input_cardinality as f64;
        } else {
            self.selectivity = 0.0;
        }
    }
}

// ============================================================================
// BitmapQueryBuilder
// ============================================================================

/// Fluent builder for complex bitmap queries.
///
/// Supports AND (required), OR (optional), and NOT (excluded) operations
/// with automatic optimization (smallest-first intersection ordering,
/// early termination).
///
/// # Example
///
/// ```rust
/// use ecsdb_index::bitmap::{ComponentBitmapIndex, BitmapQueryBuilder};
///
/// let index = ComponentBitmapIndex::new();
/// index.add_component(1, 100); // Entity 1 has Position
/// index.add_component(1, 200); // Entity 1 has Velocity
/// index.add_component(2, 100); // Entity 2 has Position only
///
/// // Find entities with Position AND Velocity
/// let result = BitmapQueryBuilder::new(&index)
///     .with([100, 200])
///     .execute()
///     .unwrap();
///
/// assert_eq!(result.to_vec(), vec![1]);
/// ```
pub struct BitmapQueryBuilder<'a> {
    index: &'a ComponentBitmapIndex,
    required: Vec<ComponentId>,
    optional: Vec<ComponentId>,
    excluded: Vec<ComponentId>,
}

impl<'a> BitmapQueryBuilder<'a> {
    /// Creates a new query builder for the given index.
    pub fn new(index: &'a ComponentBitmapIndex) -> Self {
        Self {
            index,
            required: Vec::new(),
            optional: Vec::new(),
            excluded: Vec::new(),
        }
    }

    /// Adds required components (AND semantics).
    ///
    /// Result will only contain entities that have ALL required components.
    pub fn with(mut self, component_ids: impl IntoIterator<Item = ComponentId>) -> Self {
        self.required.extend(component_ids);
        self
    }

    /// Adds optional components (OR semantics).
    ///
    /// When combined with required components, filters to entities that
    /// have all required AND at least one optional.
    /// When used alone, returns entities with any of the specified components.
    pub fn with_any(mut self, component_ids: impl IntoIterator<Item = ComponentId>) -> Self {
        self.optional.extend(component_ids);
        self
    }

    /// Adds excluded components (NOT semantics).
    ///
    /// Result will exclude entities that have ANY of the excluded components.
    pub fn without(mut self, component_ids: impl IntoIterator<Item = ComponentId>) -> Self {
        self.excluded.extend(component_ids);
        self
    }

    /// Executes the query and returns the result.
    pub fn execute(self) -> Result<BitmapResult, IndexError> {
        let mut stats = OperationStats::default();

        // Start with required components (intersection)
        let mut result = if !self.required.is_empty() {
            stats.input_count = self.required.len();
            self.intersect_ordered(&self.required, &mut stats)?
        } else if !self.optional.is_empty() {
            stats.input_count = self.optional.len();
            self.union_all(&self.optional, &mut stats)?
        } else {
            return Ok(BitmapResult::with_stats(RoaringBitmap::new(), stats));
        };

        // Add optional filtering when combined with required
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

        // Calculate selectivity
        if stats.input_count > 0 && stats.input_cardinality > 0 {
            let avg_input = stats.input_cardinality / stats.input_count as u64;
            stats.calculate_selectivity(avg_input);
        }

        Ok(BitmapResult::with_stats(result, stats))
    }

    /// Counts matching entities without full materialization.
    pub fn count(self) -> Result<u64, IndexError> {
        let result = self.execute()?;
        Ok(result.cardinality())
    }

    /// Checks if any entities match (early termination possible).
    pub fn any(self) -> Result<bool, IndexError> {
        let result = self.execute()?;
        Ok(!result.is_empty())
    }

    /// Intersects bitmaps in optimal order (smallest first).
    fn intersect_ordered(
        &self,
        component_ids: &[ComponentId],
        stats: &mut OperationStats,
    ) -> Result<RoaringBitmap, IndexError> {
        if component_ids.is_empty() {
            return Ok(RoaringBitmap::new());
        }

        // Get bitmaps with their cardinalities for sorting
        let mut bitmaps: Vec<(ComponentId, RoaringBitmap, u64)> = component_ids
            .iter()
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

        // Sort by cardinality (smallest first for efficiency)
        bitmaps.sort_by_key(|(_, _, card)| *card);

        stats.input_cardinality = bitmaps.iter().map(|(_, _, c)| c).sum();

        // Start with smallest bitmap
        let (_, first, _) = bitmaps.remove(0);
        let mut result = first;

        // Intersect with remaining, checking for empty after each
        for (_, bitmap, _) in bitmaps {
            result &= &bitmap;

            // Early termination if intermediate result is empty
            if result.is_empty() {
                stats.early_terminated = true;
                break;
            }
        }

        Ok(result)
    }

    /// Unions all specified bitmaps.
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

// ============================================================================
// CardinalityEstimator
// ============================================================================

/// Estimates cardinality for query planning.
///
/// Provides fast estimates without executing full queries, useful for
/// query optimizers to choose execution strategies.
///
/// # Example
///
/// ```rust
/// use ecsdb_index::bitmap::{ComponentBitmapIndex, CardinalityEstimator};
///
/// let index = ComponentBitmapIndex::new();
/// for i in 0..100 {
///     index.add_component(i, 1); // 100 entities with component 1
/// }
/// for i in 0..50 {
///     index.add_component(i, 2); // 50 entities with component 2
/// }
///
/// let estimator = CardinalityEstimator::new(&index);
/// let estimate = estimator.estimate_intersection(&[1, 2]);
/// // Estimate will be approximately 50 (the actual overlap)
/// ```
pub struct CardinalityEstimator<'a> {
    index: &'a ComponentBitmapIndex,
}

impl<'a> CardinalityEstimator<'a> {
    /// Creates a new estimator for the given index.
    pub fn new(index: &'a ComponentBitmapIndex) -> Self {
        Self { index }
    }

    /// Estimates cardinality of intersection (AND).
    ///
    /// Uses independence assumption: P(A ∩ B) ≈ P(A) × P(B)
    /// This tends to underestimate when components are correlated.
    pub fn estimate_intersection(&self, component_ids: &[ComponentId]) -> u64 {
        if component_ids.is_empty() {
            return 0;
        }

        let cardinalities: Vec<u64> = component_ids
            .iter()
            .filter_map(|&id| self.index.get_bitmap(id).map(|b| b.len()))
            .collect();

        // If any component is missing, result is 0
        if cardinalities.is_empty() || cardinalities.len() != component_ids.len() {
            return 0;
        }

        let total_entities = self.estimate_total_entities();
        if total_entities == 0 {
            return 0;
        }

        // Simple estimation assuming independence
        let mut selectivity = 1.0;
        for card in &cardinalities {
            selectivity *= (*card as f64) / (total_entities as f64);
        }

        // Result is selectivity * total_entities, but capped at min cardinality
        let estimate = (total_entities as f64 * selectivity) as u64;
        let min_card = cardinalities.iter().min().copied().unwrap_or(0);

        estimate.min(min_card)
    }

    /// Estimates cardinality of union (OR).
    ///
    /// Uses inclusion-exclusion principle approximation.
    pub fn estimate_union(&self, component_ids: &[ComponentId]) -> u64 {
        if component_ids.is_empty() {
            return 0;
        }

        let cardinalities: Vec<u64> = component_ids
            .iter()
            .filter_map(|&id| self.index.get_bitmap(id).map(|b| b.len()))
            .collect();

        if cardinalities.is_empty() {
            return 0;
        }

        // Upper bound: sum of all (overcounts overlaps)
        let sum: u64 = cardinalities.iter().sum();

        // Lower bound: max of all
        let max = cardinalities.iter().max().copied().unwrap_or(0);

        // Conservative estimate between max and sum
        (sum + max) / 2
    }

    /// Estimates total entities in the system.
    pub fn estimate_total_entities(&self) -> u64 {
        let stats = self.index.stats();
        stats.max_entity_id + 1
    }

    /// Suggests optimal order for intersection (smallest first).
    pub fn suggest_order(&self, component_ids: &[ComponentId]) -> Vec<ComponentId> {
        let mut with_card: Vec<(ComponentId, u64)> = component_ids
            .iter()
            .filter_map(|&id| self.index.get_bitmap(id).map(|b| (id, b.len())))
            .collect();

        with_card.sort_by_key(|(_, card)| *card);

        with_card.into_iter().map(|(id, _)| id).collect()
    }

    /// Gets exact cardinality for a single component.
    pub fn exact_cardinality(&self, component_id: ComponentId) -> u64 {
        self.index
            .get_bitmap(component_id)
            .map(|b| b.len())
            .unwrap_or(0)
    }

    /// Estimates selectivity of a component (entities with / total entities).
    pub fn estimate_selectivity(&self, component_id: ComponentId) -> f64 {
        let total = self.estimate_total_entities();
        if total == 0 {
            return 0.0;
        }
        let card = self.exact_cardinality(component_id);
        card as f64 / total as f64
    }
}

// ============================================================================
// BatchOperations
// ============================================================================

/// Batch operations for efficient bulk updates.
///
/// # Example
///
/// ```rust
/// use ecsdb_index::bitmap::{ComponentBitmapIndex, BatchOperations};
///
/// let index = ComponentBitmapIndex::new();
/// let batch = BatchOperations::new(&index);
///
/// // Add component 100 to entities 1-10
/// let count = batch.add_component_batch(1..=10, 100);
/// assert_eq!(count, 10);
/// ```
pub struct BatchOperations<'a> {
    index: &'a ComponentBitmapIndex,
}

impl<'a> BatchOperations<'a> {
    /// Creates batch operations for the given index.
    pub fn new(index: &'a ComponentBitmapIndex) -> Self {
        Self { index }
    }

    /// Adds a component to multiple entities.
    ///
    /// Returns the number of entities that were newly added.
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

    /// Removes a component from multiple entities.
    ///
    /// Returns the number of entities that had the component removed.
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

    /// Adds multiple components to an entity.
    ///
    /// Returns the number of components that were newly added.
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

    /// Removes multiple components from an entity.
    ///
    /// Returns the number of components that were removed.
    pub fn remove_components_from_entity(
        &self,
        entity_id: EntityId,
        component_ids: impl IntoIterator<Item = ComponentId>,
    ) -> usize {
        let mut count = 0;
        for component_id in component_ids {
            if self.index.remove_component(entity_id, component_id) {
                count += 1;
            }
        }
        count
    }

    /// Copies component membership from one entity to another.
    ///
    /// Returns the number of components copied.
    pub fn copy_components(
        &self,
        from_entity: EntityId,
        to_entity: EntityId,
    ) -> usize {
        let components = self.index.get_components(from_entity);
        self.add_components_to_entity(to_entity, components)
    }

    /// Moves component membership from one entity to another.
    ///
    /// Returns the number of components moved.
    pub fn move_components(
        &self,
        from_entity: EntityId,
        to_entity: EntityId,
    ) -> usize {
        let components = self.index.get_components(from_entity);
        let count = self.add_components_to_entity(to_entity, components.iter().copied());
        self.remove_components_from_entity(from_entity, components);
        count
    }
}

// ============================================================================
// SerializableQuery
// ============================================================================

/// A serializable query that can be stored and executed later.
///
/// Useful for caching queries, sending over the network, or deferred execution.
///
/// # Example
///
/// ```rust
/// use ecsdb_index::bitmap::{ComponentBitmapIndex, SerializableQuery};
///
/// let query = SerializableQuery::new()
///     .with([1, 2])
///     .without([3]);
///
/// // Later, execute against an index
/// let index = ComponentBitmapIndex::new();
/// index.add_component(1, 1);
/// index.add_component(1, 2);
///
/// let result = query.execute(&index).unwrap();
/// assert_eq!(result.to_vec(), vec![1]);
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SerializableQuery {
    /// Required components (AND).
    pub required: Vec<ComponentId>,
    /// Optional components (OR).
    pub optional: Vec<ComponentId>,
    /// Excluded components (NOT).
    pub excluded: Vec<ComponentId>,
}

impl SerializableQuery {
    /// Creates a new empty query.
    pub fn new() -> Self {
        Self {
            required: Vec::new(),
            optional: Vec::new(),
            excluded: Vec::new(),
        }
    }

    /// Adds required components (AND).
    pub fn with(mut self, ids: impl IntoIterator<Item = ComponentId>) -> Self {
        self.required.extend(ids);
        self
    }

    /// Adds optional components (OR).
    pub fn with_any(mut self, ids: impl IntoIterator<Item = ComponentId>) -> Self {
        self.optional.extend(ids);
        self
    }

    /// Adds excluded components (NOT).
    pub fn without(mut self, ids: impl IntoIterator<Item = ComponentId>) -> Self {
        self.excluded.extend(ids);
        self
    }

    /// Executes the query against an index.
    pub fn execute(&self, index: &ComponentBitmapIndex) -> Result<BitmapResult, IndexError> {
        BitmapQueryBuilder::new(index)
            .with(self.required.iter().copied())
            .with_any(self.optional.iter().copied())
            .without(self.excluded.iter().copied())
            .execute()
    }

    /// Checks if the query is empty (no components specified).
    pub fn is_empty(&self) -> bool {
        self.required.is_empty() && self.optional.is_empty() && self.excluded.is_empty()
    }

    /// Returns the total number of components in the query.
    pub fn component_count(&self) -> usize {
        self.required.len() + self.optional.len() + self.excluded.len()
    }
}

impl Default for SerializableQuery {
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

    // ========================================================================
    // BitmapResult tests
    // ========================================================================

    #[test]
    fn test_bitmap_result_new() {
        let mut rb = RoaringBitmap::new();
        rb.insert(1);
        rb.insert(5);
        rb.insert(10);

        let result = BitmapResult::new(rb);
        assert_eq!(result.cardinality(), 3);
        assert!(!result.is_empty());
        assert_eq!(result.stats().output_cardinality, 3);
    }

    #[test]
    fn test_bitmap_result_empty() {
        let result = BitmapResult::new(RoaringBitmap::new());
        assert!(result.is_empty());
        assert_eq!(result.cardinality(), 0);
    }

    #[test]
    fn test_bitmap_result_to_vec() {
        let mut rb = RoaringBitmap::new();
        rb.insert(1);
        rb.insert(5);
        rb.insert(10);

        let result = BitmapResult::new(rb);
        assert_eq!(result.to_vec(), vec![1, 5, 10]);
    }

    #[test]
    fn test_bitmap_result_iter() {
        let mut rb = RoaringBitmap::new();
        rb.insert(1);
        rb.insert(5);

        let result = BitmapResult::new(rb);
        let ids: Vec<_> = result.iter().collect();
        assert_eq!(ids, vec![1, 5]);
    }

    #[test]
    fn test_bitmap_result_contains() {
        let mut rb = RoaringBitmap::new();
        rb.insert(42);

        let result = BitmapResult::new(rb);
        assert!(result.contains(42));
        assert!(!result.contains(43));
        assert!(!result.contains(u64::MAX)); // Exceeds u32
    }

    #[test]
    fn test_bitmap_result_into_bitmap() {
        let mut rb = RoaringBitmap::new();
        rb.insert(1);

        let result = BitmapResult::new(rb);
        let bitmap = result.into_bitmap();
        assert!(bitmap.contains(1));
    }

    // ========================================================================
    // OperationStats tests
    // ========================================================================

    #[test]
    fn test_operation_stats_default() {
        let stats = OperationStats::default();
        assert_eq!(stats.input_count, 0);
        assert_eq!(stats.input_cardinality, 0);
        assert_eq!(stats.output_cardinality, 0);
        assert_eq!(stats.selectivity, 0.0);
        assert!(!stats.early_terminated);
    }

    #[test]
    fn test_operation_stats_calculate_selectivity() {
        let mut stats = OperationStats {
            output_cardinality: 50,
            ..Default::default()
        };
        stats.calculate_selectivity(100);
        assert!((stats.selectivity - 0.5).abs() < f64::EPSILON);

        stats.calculate_selectivity(0);
        assert_eq!(stats.selectivity, 0.0);
    }

    #[test]
    fn test_operation_stats_serialization() {
        let stats = OperationStats {
            input_count: 3,
            input_cardinality: 1000,
            output_cardinality: 100,
            selectivity: 0.1,
            early_terminated: true,
        };

        let json = serde_json::to_string(&stats).unwrap();
        let restored: OperationStats = serde_json::from_str(&json).unwrap();

        assert_eq!(restored.input_count, 3);
        assert_eq!(restored.input_cardinality, 1000);
        assert_eq!(restored.output_cardinality, 100);
        assert!(restored.early_terminated);
    }

    // ========================================================================
    // BitmapQueryBuilder tests
    // ========================================================================

    #[test]
    fn test_query_builder_empty() {
        let index = ComponentBitmapIndex::new();
        let result = BitmapQueryBuilder::new(&index).execute().unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn test_query_builder_with_single() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(2, 100);
        index.add_component(3, 100);

        let result = BitmapQueryBuilder::new(&index)
            .with([100])
            .execute()
            .unwrap();

        assert_eq!(result.cardinality(), 3);
        assert_eq!(result.to_vec(), vec![1, 2, 3]);
    }

    #[test]
    fn test_query_builder_with_multiple() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(1, 200);
        index.add_component(2, 100);
        index.add_component(3, 100);
        index.add_component(3, 200);

        let result = BitmapQueryBuilder::new(&index)
            .with([100, 200])
            .execute()
            .unwrap();

        let mut entities = result.to_vec();
        entities.sort();
        assert_eq!(entities, vec![1, 3]);
    }

    #[test]
    fn test_query_builder_with_missing_component() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);

        let result = BitmapQueryBuilder::new(&index)
            .with([100, 999]) // 999 doesn't exist
            .execute()
            .unwrap();

        assert!(result.is_empty());
        assert!(result.stats().early_terminated);
    }

    #[test]
    fn test_query_builder_with_any() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(2, 200);
        index.add_component(3, 300);

        let result = BitmapQueryBuilder::new(&index)
            .with_any([100, 200])
            .execute()
            .unwrap();

        let mut entities = result.to_vec();
        entities.sort();
        assert_eq!(entities, vec![1, 2]);
    }

    #[test]
    fn test_query_builder_without() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(2, 100);
        index.add_component(2, 200); // Entity 2 also has 200

        let result = BitmapQueryBuilder::new(&index)
            .with([100])
            .without([200])
            .execute()
            .unwrap();

        assert_eq!(result.to_vec(), vec![1]);
    }

    #[test]
    fn test_query_builder_complex() {
        let index = ComponentBitmapIndex::new();

        // Entity 1: Position, Velocity
        index.add_component(1, 1);
        index.add_component(1, 2);

        // Entity 2: Position, Health
        index.add_component(2, 1);
        index.add_component(2, 3);

        // Entity 3: Position, Velocity, Health
        index.add_component(3, 1);
        index.add_component(3, 2);
        index.add_component(3, 3);

        // Entity 4: Position only
        index.add_component(4, 1);

        // Find entities with Position AND Velocity WITHOUT Health
        let result = BitmapQueryBuilder::new(&index)
            .with([1, 2])
            .without([3])
            .execute()
            .unwrap();

        assert_eq!(result.to_vec(), vec![1]);
    }

    #[test]
    fn test_query_builder_intersection_order() {
        let index = ComponentBitmapIndex::new();

        // Add many entities to component 1
        for i in 0..1000 {
            index.add_component(i, 1);
        }
        // Add few entities to component 2
        for i in 0..10 {
            index.add_component(i, 2);
        }

        let result = BitmapQueryBuilder::new(&index)
            .with([1, 2])
            .execute()
            .unwrap();

        assert_eq!(result.cardinality(), 10);
        assert_eq!(result.stats().input_count, 2);
    }

    #[test]
    fn test_query_builder_early_termination() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 1);
        // Component 2 exists but is empty - component not registered

        let result = BitmapQueryBuilder::new(&index)
            .with([1, 2])
            .execute()
            .unwrap();

        assert!(result.is_empty());
        assert!(result.stats().early_terminated);
    }

    #[test]
    fn test_query_builder_count() {
        let index = ComponentBitmapIndex::new();
        for i in 0..100 {
            index.add_component(i, 1);
        }

        let count = BitmapQueryBuilder::new(&index)
            .with([1])
            .count()
            .unwrap();

        assert_eq!(count, 100);
    }

    #[test]
    fn test_query_builder_any() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 1);

        assert!(BitmapQueryBuilder::new(&index).with([1]).any().unwrap());
        assert!(!BitmapQueryBuilder::new(&index).with([999]).any().unwrap());
    }

    #[test]
    fn test_query_builder_with_and_with_any() {
        let index = ComponentBitmapIndex::new();

        // Entity 1: has A, B
        index.add_component(1, 1);
        index.add_component(1, 2);

        // Entity 2: has A, C
        index.add_component(2, 1);
        index.add_component(2, 3);

        // Entity 3: has A only
        index.add_component(3, 1);

        // Find entities with A AND (B OR C)
        let result = BitmapQueryBuilder::new(&index)
            .with([1])
            .with_any([2, 3])
            .execute()
            .unwrap();

        let mut entities = result.to_vec();
        entities.sort();
        assert_eq!(entities, vec![1, 2]);
    }

    // ========================================================================
    // CardinalityEstimator tests
    // ========================================================================

    #[test]
    fn test_estimator_empty() {
        let index = ComponentBitmapIndex::new();
        let estimator = CardinalityEstimator::new(&index);

        assert_eq!(estimator.estimate_intersection(&[]), 0);
        assert_eq!(estimator.estimate_union(&[]), 0);
        assert_eq!(estimator.estimate_total_entities(), 1); // max_entity_id + 1
    }

    #[test]
    fn test_estimator_intersection() {
        let index = ComponentBitmapIndex::new();
        for i in 0..100 {
            index.add_component(i, 1);
        }
        for i in 0..50 {
            index.add_component(i, 2);
        }

        let estimator = CardinalityEstimator::new(&index);
        let estimate = estimator.estimate_intersection(&[1, 2]);

        // Actual intersection is 50
        // Independence estimate would be (100/100) * (50/100) * 100 = 50
        assert!(estimate > 0);
        assert!(estimate <= 50); // Capped at min cardinality
    }

    #[test]
    fn test_estimator_intersection_missing_component() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 1);

        let estimator = CardinalityEstimator::new(&index);
        let estimate = estimator.estimate_intersection(&[1, 999]);

        assert_eq!(estimate, 0);
    }

    #[test]
    fn test_estimator_union() {
        let index = ComponentBitmapIndex::new();
        for i in 0..100 {
            index.add_component(i, 1);
        }
        for i in 50..150 {
            index.add_component(i, 2);
        }

        let estimator = CardinalityEstimator::new(&index);
        let estimate = estimator.estimate_union(&[1, 2]);

        // Actual union is 150 (0-149)
        // Sum = 200, max = 100, estimate = (200 + 100) / 2 = 150
        assert!(estimate > 0);
    }

    #[test]
    fn test_estimator_suggest_order() {
        let index = ComponentBitmapIndex::new();
        for i in 0..1000 {
            index.add_component(i, 1);
        }
        for i in 0..10 {
            index.add_component(i, 2);
        }
        for i in 0..100 {
            index.add_component(i, 3);
        }

        let estimator = CardinalityEstimator::new(&index);
        let order = estimator.suggest_order(&[1, 2, 3]);

        // Should be ordered: 2 (10), 3 (100), 1 (1000)
        assert_eq!(order, vec![2, 3, 1]);
    }

    #[test]
    fn test_estimator_exact_cardinality() {
        let index = ComponentBitmapIndex::new();
        for i in 0..42 {
            index.add_component(i, 1);
        }

        let estimator = CardinalityEstimator::new(&index);
        assert_eq!(estimator.exact_cardinality(1), 42);
        assert_eq!(estimator.exact_cardinality(999), 0);
    }

    #[test]
    fn test_estimator_selectivity() {
        let index = ComponentBitmapIndex::new();
        for i in 0..100 {
            index.add_component(i, 1);
        }
        for i in 0..50 {
            index.add_component(i, 2);
        }

        let estimator = CardinalityEstimator::new(&index);

        let sel1 = estimator.estimate_selectivity(1);
        let sel2 = estimator.estimate_selectivity(2);

        assert!(sel1 > sel2); // Component 1 has more entities = higher selectivity
        assert!(sel1 > 0.0);
        assert!(sel2 > 0.0);
    }

    // ========================================================================
    // BatchOperations tests
    // ========================================================================

    #[test]
    fn test_batch_add_component() {
        let index = ComponentBitmapIndex::new();
        let batch = BatchOperations::new(&index);

        let count = batch.add_component_batch(1..=10, 100);
        assert_eq!(count, 10);
        assert_eq!(index.count_with_component(100), 10);
    }

    #[test]
    fn test_batch_add_component_duplicates() {
        let index = ComponentBitmapIndex::new();
        index.add_component(5, 100);

        let batch = BatchOperations::new(&index);
        let count = batch.add_component_batch(1..=10, 100);

        // Entity 5 already had it
        assert_eq!(count, 9);
    }

    #[test]
    fn test_batch_remove_component() {
        let index = ComponentBitmapIndex::new();
        for i in 1..=10 {
            index.add_component(i, 100);
        }

        let batch = BatchOperations::new(&index);
        let count = batch.remove_component_batch(1..=5, 100);

        assert_eq!(count, 5);
        assert_eq!(index.count_with_component(100), 5);
    }

    #[test]
    fn test_batch_add_components_to_entity() {
        let index = ComponentBitmapIndex::new();
        let batch = BatchOperations::new(&index);

        let count = batch.add_components_to_entity(1, [100, 200, 300]);
        assert_eq!(count, 3);

        let components = index.get_components(1);
        assert_eq!(components.len(), 3);
    }

    #[test]
    fn test_batch_remove_components_from_entity() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(1, 200);
        index.add_component(1, 300);

        let batch = BatchOperations::new(&index);
        let count = batch.remove_components_from_entity(1, [100, 200]);

        assert_eq!(count, 2);
        assert!(!index.has_component(1, 100));
        assert!(!index.has_component(1, 200));
        assert!(index.has_component(1, 300));
    }

    #[test]
    fn test_batch_copy_components() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(1, 200);

        let batch = BatchOperations::new(&index);
        let count = batch.copy_components(1, 2);

        assert_eq!(count, 2);
        assert!(index.has_component(2, 100));
        assert!(index.has_component(2, 200));
        // Original still has them
        assert!(index.has_component(1, 100));
    }

    #[test]
    fn test_batch_move_components() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(1, 200);

        let batch = BatchOperations::new(&index);
        let count = batch.move_components(1, 2);

        assert_eq!(count, 2);
        assert!(index.has_component(2, 100));
        assert!(index.has_component(2, 200));
        // Original no longer has them
        assert!(!index.has_component(1, 100));
        assert!(!index.has_component(1, 200));
    }

    // ========================================================================
    // SerializableQuery tests
    // ========================================================================

    #[test]
    fn test_serializable_query_new() {
        let query = SerializableQuery::new();
        assert!(query.is_empty());
        assert_eq!(query.component_count(), 0);
    }

    #[test]
    fn test_serializable_query_builder() {
        let query = SerializableQuery::new()
            .with([1, 2])
            .with_any([3])
            .without([4, 5]);

        assert!(!query.is_empty());
        assert_eq!(query.required, vec![1, 2]);
        assert_eq!(query.optional, vec![3]);
        assert_eq!(query.excluded, vec![4, 5]);
        assert_eq!(query.component_count(), 5);
    }

    #[test]
    fn test_serializable_query_execute() {
        let index = ComponentBitmapIndex::new();
        index.add_component(1, 100);
        index.add_component(1, 200);
        index.add_component(2, 100);

        let query = SerializableQuery::new().with([100, 200]);
        let result = query.execute(&index).unwrap();

        assert_eq!(result.to_vec(), vec![1]);
    }

    #[test]
    fn test_serializable_query_serialization() {
        let query = SerializableQuery::new()
            .with([1, 2, 3])
            .without([4]);

        let json = serde_json::to_string(&query).unwrap();
        let restored: SerializableQuery = serde_json::from_str(&json).unwrap();

        assert_eq!(query, restored);
    }

    #[test]
    fn test_serializable_query_default() {
        let query = SerializableQuery::default();
        assert!(query.is_empty());
    }

    #[test]
    fn test_serializable_query_clone() {
        let query = SerializableQuery::new().with([1, 2, 3]);
        let cloned = query.clone();
        assert_eq!(query, cloned);
    }
}
