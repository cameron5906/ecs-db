//! Locality-aware edge placement for optimized cache performance.
//!
//! This module provides strategies for placing edges in storage near their
//! source and/or target entities to improve cache locality during traversals.
//!
//! # Overview
//!
//! When traversing a graph, accessing edges that are stored near their
//! related entities reduces cache misses and improves performance. This
//! module provides:
//!
//! - [`LocalityHint`] - Hints for where to place edges
//! - [`StorageLocation`] - Physical storage location tracking
//! - [`EdgePlacementStrategy`] - Determines optimal edge placement
//! - [`LocalityStats`] - Metrics for measuring effectiveness
//!
//! # Example
//!
//! ```
//! use ecsdb_core::edge::locality::{
//!     LocalityHint, PlacementConfig, EdgePlacementStrategy, StorageLocation,
//! };
//! use uuid::Uuid;
//!
//! // Create a placement strategy with default config
//! let mut strategy = EdgePlacementStrategy::new(PlacementConfig::default());
//!
//! // Register entity locations
//! let entity1 = Uuid::new_v4();
//! let entity2 = Uuid::new_v4();
//! strategy.register_entity(entity1, StorageLocation::new(0, 100, 64));
//! strategy.register_entity(entity2, StorageLocation::new(0, 200, 64));
//!
//! // Get statistics
//! let stats = strategy.stats();
//! println!("Locality ratio: {:.2}%", stats.locality_ratio() * 100.0);
//! ```

use std::collections::HashMap;

use uuid::Uuid;

use super::EdgeId;

/// Hint for where to place an edge in storage.
///
/// Locality hints guide the placement strategy to optimize for
/// different traversal patterns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LocalityHint {
    /// Place near the source entity for outgoing traversals.
    NearSource,
    /// Place near the target entity for incoming traversals.
    NearTarget,
    /// Balance between source and target for bidirectional traversals.
    #[default]
    Balanced,
    /// No locality preference.
    None,
}

impl std::fmt::Display for LocalityHint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LocalityHint::NearSource => write!(f, "NearSource"),
            LocalityHint::NearTarget => write!(f, "NearTarget"),
            LocalityHint::Balanced => write!(f, "Balanced"),
            LocalityHint::None => write!(f, "None"),
        }
    }
}

/// Storage location information for an entity or edge.
///
/// Represents a physical location in the storage system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StorageLocation {
    /// Page or region identifier.
    pub page_id: u32,
    /// Offset within the page.
    pub offset: u32,
    /// Size of the stored data.
    pub size: u32,
}

impl StorageLocation {
    /// Create a new storage location.
    pub fn new(page_id: u32, offset: u32, size: u32) -> Self {
        Self {
            page_id,
            offset,
            size,
        }
    }

    /// Check if two locations are on the same page.
    pub fn same_page(&self, other: &StorageLocation) -> bool {
        self.page_id == other.page_id
    }

    /// Calculate distance between locations (for locality scoring).
    ///
    /// Distance is measured as:
    /// - Page distance * 1000 (pages far apart are much worse)
    /// - Plus offset distance if on same page
    pub fn distance(&self, other: &StorageLocation) -> u64 {
        let page_distance = (self.page_id as i64 - other.page_id as i64).unsigned_abs();
        let offset_distance = if self.page_id == other.page_id {
            (self.offset as i64 - other.offset as i64).unsigned_abs()
        } else {
            0
        };
        page_distance * 1000 + offset_distance
    }

    /// Check if this location is within a given distance of another.
    pub fn is_near(&self, other: &StorageLocation, max_distance: u64) -> bool {
        self.distance(other) <= max_distance
    }

    /// Get the end offset (offset + size).
    pub fn end_offset(&self) -> u32 {
        self.offset.saturating_add(self.size)
    }
}

impl Default for StorageLocation {
    fn default() -> Self {
        Self::new(0, 0, 0)
    }
}

/// Configuration for edge placement.
#[derive(Debug, Clone)]
pub struct PlacementConfig {
    /// Default locality hint for new edges.
    pub default_hint: LocalityHint,
    /// Page size for locality calculations.
    pub page_size: usize,
    /// Maximum edges per page region.
    pub max_edges_per_region: usize,
    /// Enable dynamic rebalancing.
    pub enable_rebalancing: bool,
    /// Threshold for triggering rebalancing (0.0 to 1.0).
    pub rebalance_threshold: f64,
    /// Distance threshold for "well-placed" classification.
    pub well_placed_threshold: u64,
}

impl Default for PlacementConfig {
    fn default() -> Self {
        Self {
            default_hint: LocalityHint::Balanced,
            page_size: 4096,
            max_edges_per_region: 64,
            enable_rebalancing: true,
            rebalance_threshold: 0.7,
            well_placed_threshold: 1000, // Same page
        }
    }
}

impl PlacementConfig {
    /// Create a new configuration with defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the default locality hint.
    pub fn with_default_hint(mut self, hint: LocalityHint) -> Self {
        self.default_hint = hint;
        self
    }

    /// Set the page size.
    pub fn with_page_size(mut self, size: usize) -> Self {
        self.page_size = size;
        self
    }

    /// Set maximum edges per region.
    pub fn with_max_edges_per_region(mut self, max: usize) -> Self {
        self.max_edges_per_region = max;
        self
    }

    /// Enable or disable rebalancing.
    pub fn with_rebalancing(mut self, enabled: bool) -> Self {
        self.enable_rebalancing = enabled;
        self
    }

    /// Set the rebalance threshold.
    pub fn with_rebalance_threshold(mut self, threshold: f64) -> Self {
        self.rebalance_threshold = threshold.clamp(0.0, 1.0);
        self
    }

    /// Set the well-placed threshold.
    pub fn with_well_placed_threshold(mut self, threshold: u64) -> Self {
        self.well_placed_threshold = threshold;
        self
    }
}

/// Entity storage location tracker.
///
/// Maintains a mapping of entity IDs to their storage locations.
#[derive(Debug, Default)]
pub struct EntityLocationTracker {
    /// Map from entity ID to its storage location.
    locations: HashMap<Uuid, StorageLocation>,
    /// Map from page ID to entities on that page.
    page_entities: HashMap<u32, Vec<Uuid>>,
}

impl EntityLocationTracker {
    /// Create a new empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a tracker with pre-allocated capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            locations: HashMap::with_capacity(capacity),
            page_entities: HashMap::new(),
        }
    }

    /// Register an entity's storage location.
    pub fn register(&mut self, entity: Uuid, location: StorageLocation) {
        // Remove from old page if entity was already registered
        if let Some(old_location) = self.locations.insert(entity, location) {
            if let Some(entities) = self.page_entities.get_mut(&old_location.page_id) {
                entities.retain(|&e| e != entity);
            }
        }

        // Add to new page
        self.page_entities
            .entry(location.page_id)
            .or_default()
            .push(entity);
    }

    /// Unregister an entity's storage location.
    pub fn unregister(&mut self, entity: Uuid) -> Option<StorageLocation> {
        if let Some(location) = self.locations.remove(&entity) {
            if let Some(entities) = self.page_entities.get_mut(&location.page_id) {
                entities.retain(|&e| e != entity);
            }
            Some(location)
        } else {
            None
        }
    }

    /// Get an entity's storage location.
    pub fn get(&self, entity: Uuid) -> Option<&StorageLocation> {
        self.locations.get(&entity)
    }

    /// Check if an entity is tracked.
    pub fn contains(&self, entity: Uuid) -> bool {
        self.locations.contains_key(&entity)
    }

    /// Get all entities on a page.
    pub fn entities_on_page(&self, page_id: u32) -> &[Uuid] {
        self.page_entities
            .get(&page_id)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// Get the number of tracked entities.
    pub fn len(&self) -> usize {
        self.locations.len()
    }

    /// Check if the tracker is empty.
    pub fn is_empty(&self) -> bool {
        self.locations.is_empty()
    }

    /// Get the number of pages with entities.
    pub fn page_count(&self) -> usize {
        self.page_entities.len()
    }

    /// Clear all tracked locations.
    pub fn clear(&mut self) {
        self.locations.clear();
        self.page_entities.clear();
    }
}

/// Statistics for measuring locality effectiveness.
#[derive(Debug, Clone, Default)]
pub struct LocalityStats {
    /// Edges placed with good locality.
    pub well_placed: u64,
    /// Edges placed with poor locality.
    pub poorly_placed: u64,
    /// Total distance accumulated (for average calculation).
    total_distance: u64,
    /// Count of distance measurements.
    distance_count: u64,
    /// Estimated cache hits during traversal.
    pub estimated_cache_hits: u64,
    /// Estimated cache misses during traversal.
    pub estimated_cache_misses: u64,
}

impl LocalityStats {
    /// Create new empty statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get the ratio of well-placed edges (0.0 to 1.0).
    pub fn locality_ratio(&self) -> f64 {
        let total = self.well_placed + self.poorly_placed;
        if total == 0 {
            1.0
        } else {
            self.well_placed as f64 / total as f64
        }
    }

    /// Get the average distance score.
    pub fn avg_distance(&self) -> f64 {
        if self.distance_count == 0 {
            0.0
        } else {
            self.total_distance as f64 / self.distance_count as f64
        }
    }

    /// Get the estimated cache hit rate (0.0 to 1.0).
    pub fn estimated_hit_rate(&self) -> f64 {
        let total = self.estimated_cache_hits + self.estimated_cache_misses;
        if total == 0 {
            0.0
        } else {
            self.estimated_cache_hits as f64 / total as f64
        }
    }

    /// Get the total number of placements recorded.
    pub fn total_placements(&self) -> u64 {
        self.well_placed + self.poorly_placed
    }

    /// Record a distance measurement.
    fn record_distance(&mut self, distance: u64) {
        self.total_distance = self.total_distance.saturating_add(distance);
        self.distance_count += 1;
    }

    /// Merge another stats into this one.
    pub fn merge(&mut self, other: &LocalityStats) {
        self.well_placed += other.well_placed;
        self.poorly_placed += other.poorly_placed;
        self.total_distance += other.total_distance;
        self.distance_count += other.distance_count;
        self.estimated_cache_hits += other.estimated_cache_hits;
        self.estimated_cache_misses += other.estimated_cache_misses;
    }

    /// Reset all statistics.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Edge placement strategy implementation.
///
/// Determines optimal storage locations for edges based on entity
/// locations and locality hints.
#[derive(Debug)]
pub struct EdgePlacementStrategy {
    config: PlacementConfig,
    entity_tracker: EntityLocationTracker,
    edge_locations: HashMap<EdgeId, StorageLocation>,
    stats: LocalityStats,
}

impl EdgePlacementStrategy {
    /// Create a new placement strategy with the given configuration.
    pub fn new(config: PlacementConfig) -> Self {
        Self {
            config,
            entity_tracker: EntityLocationTracker::new(),
            edge_locations: HashMap::new(),
            stats: LocalityStats::new(),
        }
    }

    /// Create a strategy with default configuration.
    pub fn with_defaults() -> Self {
        Self::new(PlacementConfig::default())
    }

    /// Register an entity's storage location.
    pub fn register_entity(&mut self, entity: Uuid, location: StorageLocation) {
        self.entity_tracker.register(entity, location);
    }

    /// Unregister an entity's storage location.
    pub fn unregister_entity(&mut self, entity: Uuid) -> Option<StorageLocation> {
        self.entity_tracker.unregister(entity)
    }

    /// Get an entity's storage location.
    pub fn get_entity_location(&self, entity: Uuid) -> Option<&StorageLocation> {
        self.entity_tracker.get(entity)
    }

    /// Determine the best storage location for a new edge.
    ///
    /// Returns the optimal location from the available options, or None
    /// if no locations are available.
    pub fn compute_placement(
        &self,
        source: Uuid,
        target: Uuid,
        hint: LocalityHint,
        available_locations: &[StorageLocation],
    ) -> Option<StorageLocation> {
        if available_locations.is_empty() {
            return None;
        }

        let source_location = self.entity_tracker.get(source);
        let target_location = self.entity_tracker.get(target);

        match (hint, source_location, target_location) {
            (LocalityHint::NearSource, Some(src), _) => {
                self.find_nearest(src, available_locations)
            }
            (LocalityHint::NearTarget, _, Some(tgt)) => {
                self.find_nearest(tgt, available_locations)
            }
            (LocalityHint::Balanced, Some(src), Some(tgt)) => {
                self.find_balanced(src, tgt, available_locations)
            }
            (LocalityHint::Balanced, Some(loc), None)
            | (LocalityHint::Balanced, None, Some(loc)) => {
                self.find_nearest(loc, available_locations)
            }
            _ => Some(available_locations[0]),
        }
    }

    /// Find location nearest to a reference point.
    fn find_nearest(
        &self,
        reference: &StorageLocation,
        available: &[StorageLocation],
    ) -> Option<StorageLocation> {
        available
            .iter()
            .min_by_key(|loc| reference.distance(loc))
            .copied()
    }

    /// Find location balanced between two reference points.
    fn find_balanced(
        &self,
        loc1: &StorageLocation,
        loc2: &StorageLocation,
        available: &[StorageLocation],
    ) -> Option<StorageLocation> {
        available
            .iter()
            .min_by_key(|loc| loc1.distance(loc) + loc2.distance(loc))
            .copied()
    }

    /// Record edge placement and update statistics.
    pub fn record_placement(
        &mut self,
        edge_id: EdgeId,
        source: Uuid,
        target: Uuid,
        location: StorageLocation,
        hint: LocalityHint,
    ) {
        self.edge_locations.insert(edge_id, location);

        let source_dist = self
            .entity_tracker
            .get(source)
            .map(|src| src.distance(&location))
            .unwrap_or(u64::MAX);

        let target_dist = self
            .entity_tracker
            .get(target)
            .map(|tgt| tgt.distance(&location))
            .unwrap_or(u64::MAX);

        let threshold = self.config.well_placed_threshold;
        let is_well_placed = match hint {
            LocalityHint::NearSource => source_dist <= threshold,
            LocalityHint::NearTarget => target_dist <= threshold,
            LocalityHint::Balanced => source_dist <= threshold * 2 && target_dist <= threshold * 2,
            LocalityHint::None => true,
        };

        if is_well_placed {
            self.stats.well_placed += 1;
        } else {
            self.stats.poorly_placed += 1;
        }

        let min_dist = source_dist.min(target_dist);
        if min_dist != u64::MAX {
            self.stats.record_distance(min_dist);
        }
    }

    /// Get the storage location for an edge.
    pub fn get_edge_location(&self, edge_id: EdgeId) -> Option<&StorageLocation> {
        self.edge_locations.get(&edge_id)
    }

    /// Remove an edge's location tracking.
    pub fn remove_edge(&mut self, edge_id: EdgeId) -> Option<StorageLocation> {
        self.edge_locations.remove(&edge_id)
    }

    /// Estimate cache behavior for a traversal path.
    ///
    /// Assumes sequential access through the path of edges.
    pub fn estimate_cache_behavior(&mut self, path: &[EdgeId]) {
        let mut last_page: Option<u32> = None;

        for edge_id in path {
            if let Some(location) = self.edge_locations.get(edge_id) {
                if last_page == Some(location.page_id) {
                    self.stats.estimated_cache_hits += 1;
                } else {
                    self.stats.estimated_cache_misses += 1;
                }
                last_page = Some(location.page_id);
            }
        }
    }

    /// Check if rebalancing should be triggered.
    pub fn should_rebalance(&self) -> bool {
        self.config.enable_rebalancing
            && self.stats.total_placements() > 0
            && self.stats.locality_ratio() < self.config.rebalance_threshold
    }

    /// Get placement statistics.
    pub fn stats(&self) -> &LocalityStats {
        &self.stats
    }

    /// Reset statistics.
    pub fn reset_stats(&mut self) {
        self.stats.reset();
    }

    /// Get configuration.
    pub fn config(&self) -> &PlacementConfig {
        &self.config
    }

    /// Get the number of tracked edges.
    pub fn edge_count(&self) -> usize {
        self.edge_locations.len()
    }

    /// Get the entity tracker.
    pub fn entity_tracker(&self) -> &EntityLocationTracker {
        &self.entity_tracker
    }

    /// Clear all tracked data.
    pub fn clear(&mut self) {
        self.entity_tracker.clear();
        self.edge_locations.clear();
        self.stats.reset();
    }
}

impl Default for EdgePlacementStrategy {
    fn default() -> Self {
        Self::with_defaults()
    }
}

/// Locality hint provider based on relationship type.
///
/// Allows configuring different locality hints for different
/// relationship types based on expected access patterns.
#[derive(Debug, Default)]
pub struct LocalityHintProvider {
    /// Hints by relationship type.
    type_hints: HashMap<String, LocalityHint>,
    /// Default hint.
    default_hint: LocalityHint,
}

impl LocalityHintProvider {
    /// Create a new provider with the specified default hint.
    pub fn new(default_hint: LocalityHint) -> Self {
        Self {
            type_hints: HashMap::new(),
            default_hint,
        }
    }

    /// Create a provider with the default hint (Balanced).
    pub fn with_defaults() -> Self {
        Self::new(LocalityHint::Balanced)
    }

    /// Set hint for a specific relationship type.
    pub fn set_hint(&mut self, relationship_type: impl Into<String>, hint: LocalityHint) {
        self.type_hints.insert(relationship_type.into(), hint);
    }

    /// Get hint for a relationship type.
    pub fn get_hint(&self, relationship_type: &str) -> LocalityHint {
        self.type_hints
            .get(relationship_type)
            .copied()
            .unwrap_or(self.default_hint)
    }

    /// Get the default hint.
    pub fn default_hint(&self) -> LocalityHint {
        self.default_hint
    }

    /// Set the default hint.
    pub fn set_default_hint(&mut self, hint: LocalityHint) {
        self.default_hint = hint;
    }

    /// Remove a type-specific hint.
    pub fn remove_hint(&mut self, relationship_type: &str) -> Option<LocalityHint> {
        self.type_hints.remove(relationship_type)
    }

    /// Get the number of type-specific hints.
    pub fn hint_count(&self) -> usize {
        self.type_hints.len()
    }

    /// Clear all type-specific hints.
    pub fn clear(&mut self) {
        self.type_hints.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // LocalityHint tests
    #[test]
    fn test_locality_hint_default() {
        assert_eq!(LocalityHint::default(), LocalityHint::Balanced);
    }

    #[test]
    fn test_locality_hint_display() {
        assert_eq!(format!("{}", LocalityHint::NearSource), "NearSource");
        assert_eq!(format!("{}", LocalityHint::NearTarget), "NearTarget");
        assert_eq!(format!("{}", LocalityHint::Balanced), "Balanced");
        assert_eq!(format!("{}", LocalityHint::None), "None");
    }

    // StorageLocation tests
    #[test]
    fn test_storage_location_new() {
        let loc = StorageLocation::new(1, 100, 64);
        assert_eq!(loc.page_id, 1);
        assert_eq!(loc.offset, 100);
        assert_eq!(loc.size, 64);
    }

    #[test]
    fn test_storage_location_same_page() {
        let loc1 = StorageLocation::new(1, 100, 64);
        let loc2 = StorageLocation::new(1, 200, 64);
        let loc3 = StorageLocation::new(2, 100, 64);

        assert!(loc1.same_page(&loc2));
        assert!(!loc1.same_page(&loc3));
    }

    #[test]
    fn test_storage_location_distance() {
        let loc1 = StorageLocation::new(0, 100, 64);
        let loc2 = StorageLocation::new(0, 200, 64);
        let loc3 = StorageLocation::new(1, 100, 64);

        // Same page, offset difference
        assert_eq!(loc1.distance(&loc2), 100);

        // Different page
        assert_eq!(loc1.distance(&loc3), 1000);

        // Self distance
        assert_eq!(loc1.distance(&loc1), 0);
    }

    #[test]
    fn test_storage_location_is_near() {
        let loc1 = StorageLocation::new(0, 100, 64);
        let loc2 = StorageLocation::new(0, 150, 64);
        let loc3 = StorageLocation::new(1, 100, 64);

        assert!(loc1.is_near(&loc2, 100));
        assert!(!loc1.is_near(&loc3, 100));
    }

    #[test]
    fn test_storage_location_end_offset() {
        let loc = StorageLocation::new(0, 100, 64);
        assert_eq!(loc.end_offset(), 164);
    }

    // PlacementConfig tests
    #[test]
    fn test_placement_config_default() {
        let config = PlacementConfig::default();
        assert_eq!(config.default_hint, LocalityHint::Balanced);
        assert_eq!(config.page_size, 4096);
        assert_eq!(config.max_edges_per_region, 64);
        assert!(config.enable_rebalancing);
        assert!((config.rebalance_threshold - 0.7).abs() < 0.001);
    }

    #[test]
    fn test_placement_config_builder() {
        let config = PlacementConfig::new()
            .with_default_hint(LocalityHint::NearSource)
            .with_page_size(8192)
            .with_max_edges_per_region(128)
            .with_rebalancing(false)
            .with_rebalance_threshold(0.5)
            .with_well_placed_threshold(500);

        assert_eq!(config.default_hint, LocalityHint::NearSource);
        assert_eq!(config.page_size, 8192);
        assert_eq!(config.max_edges_per_region, 128);
        assert!(!config.enable_rebalancing);
        assert!((config.rebalance_threshold - 0.5).abs() < 0.001);
        assert_eq!(config.well_placed_threshold, 500);
    }

    #[test]
    fn test_placement_config_threshold_clamp() {
        let config = PlacementConfig::new().with_rebalance_threshold(1.5);
        assert!((config.rebalance_threshold - 1.0).abs() < 0.001);

        let config = PlacementConfig::new().with_rebalance_threshold(-0.5);
        assert!((config.rebalance_threshold - 0.0).abs() < 0.001);
    }

    // EntityLocationTracker tests
    #[test]
    fn test_entity_tracker_register() {
        let mut tracker = EntityLocationTracker::new();
        let entity = Uuid::new_v4();
        let location = StorageLocation::new(0, 100, 64);

        tracker.register(entity, location);

        assert!(tracker.contains(entity));
        assert_eq!(tracker.get(entity), Some(&location));
        assert_eq!(tracker.len(), 1);
    }

    #[test]
    fn test_entity_tracker_unregister() {
        let mut tracker = EntityLocationTracker::new();
        let entity = Uuid::new_v4();
        let location = StorageLocation::new(0, 100, 64);

        tracker.register(entity, location);
        let removed = tracker.unregister(entity);

        assert_eq!(removed, Some(location));
        assert!(!tracker.contains(entity));
        assert!(tracker.is_empty());
    }

    #[test]
    fn test_entity_tracker_reregister() {
        let mut tracker = EntityLocationTracker::new();
        let entity = Uuid::new_v4();
        let loc1 = StorageLocation::new(0, 100, 64);
        let loc2 = StorageLocation::new(1, 200, 64);

        tracker.register(entity, loc1);
        tracker.register(entity, loc2);

        assert_eq!(tracker.get(entity), Some(&loc2));
        assert_eq!(tracker.len(), 1);
        assert!(tracker.entities_on_page(0).is_empty());
        assert_eq!(tracker.entities_on_page(1), &[entity]);
    }

    #[test]
    fn test_entity_tracker_entities_on_page() {
        let mut tracker = EntityLocationTracker::new();
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();
        let e3 = Uuid::new_v4();

        tracker.register(e1, StorageLocation::new(0, 100, 64));
        tracker.register(e2, StorageLocation::new(0, 200, 64));
        tracker.register(e3, StorageLocation::new(1, 100, 64));

        let page0 = tracker.entities_on_page(0);
        assert_eq!(page0.len(), 2);
        assert!(page0.contains(&e1));
        assert!(page0.contains(&e2));

        let page1 = tracker.entities_on_page(1);
        assert_eq!(page1, &[e3]);
    }

    #[test]
    fn test_entity_tracker_clear() {
        let mut tracker = EntityLocationTracker::new();
        tracker.register(Uuid::new_v4(), StorageLocation::new(0, 100, 64));
        tracker.register(Uuid::new_v4(), StorageLocation::new(1, 100, 64));

        tracker.clear();

        assert!(tracker.is_empty());
        assert_eq!(tracker.page_count(), 0);
    }

    // LocalityStats tests
    #[test]
    fn test_locality_stats_new() {
        let stats = LocalityStats::new();
        assert_eq!(stats.well_placed, 0);
        assert_eq!(stats.poorly_placed, 0);
        assert_eq!(stats.total_placements(), 0);
    }

    #[test]
    fn test_locality_stats_locality_ratio() {
        let mut stats = LocalityStats::new();

        // Empty stats return 1.0
        assert!((stats.locality_ratio() - 1.0).abs() < 0.001);

        stats.well_placed = 7;
        stats.poorly_placed = 3;

        assert!((stats.locality_ratio() - 0.7).abs() < 0.001);
    }

    #[test]
    fn test_locality_stats_avg_distance() {
        let mut stats = LocalityStats::new();

        assert!((stats.avg_distance() - 0.0).abs() < 0.001);

        stats.record_distance(100);
        stats.record_distance(200);
        stats.record_distance(300);

        assert!((stats.avg_distance() - 200.0).abs() < 0.001);
    }

    #[test]
    fn test_locality_stats_hit_rate() {
        let mut stats = LocalityStats::new();

        assert!((stats.estimated_hit_rate() - 0.0).abs() < 0.001);

        stats.estimated_cache_hits = 80;
        stats.estimated_cache_misses = 20;

        assert!((stats.estimated_hit_rate() - 0.8).abs() < 0.001);
    }

    #[test]
    fn test_locality_stats_merge() {
        let mut stats1 = LocalityStats::new();
        stats1.well_placed = 10;
        stats1.poorly_placed = 5;

        let mut stats2 = LocalityStats::new();
        stats2.well_placed = 20;
        stats2.poorly_placed = 10;

        stats1.merge(&stats2);

        assert_eq!(stats1.well_placed, 30);
        assert_eq!(stats1.poorly_placed, 15);
    }

    #[test]
    fn test_locality_stats_reset() {
        let mut stats = LocalityStats::new();
        stats.well_placed = 10;
        stats.poorly_placed = 5;

        stats.reset();

        assert_eq!(stats.well_placed, 0);
        assert_eq!(stats.poorly_placed, 0);
    }

    // EdgePlacementStrategy tests
    #[test]
    fn test_strategy_new() {
        let strategy = EdgePlacementStrategy::new(PlacementConfig::default());
        assert_eq!(strategy.edge_count(), 0);
        assert_eq!(strategy.stats().total_placements(), 0);
    }

    #[test]
    fn test_strategy_register_entity() {
        let mut strategy = EdgePlacementStrategy::with_defaults();
        let entity = Uuid::new_v4();
        let location = StorageLocation::new(0, 100, 64);

        strategy.register_entity(entity, location);

        assert_eq!(strategy.get_entity_location(entity), Some(&location));
    }

    #[test]
    fn test_strategy_compute_placement_near_source() {
        let mut strategy = EdgePlacementStrategy::with_defaults();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        strategy.register_entity(source, StorageLocation::new(0, 100, 64));

        let available = vec![
            StorageLocation::new(0, 200, 64),  // Near source
            StorageLocation::new(5, 100, 64),  // Far from source
        ];

        let result = strategy.compute_placement(source, target, LocalityHint::NearSource, &available);

        assert_eq!(result, Some(StorageLocation::new(0, 200, 64)));
    }

    #[test]
    fn test_strategy_compute_placement_near_target() {
        let mut strategy = EdgePlacementStrategy::with_defaults();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        strategy.register_entity(target, StorageLocation::new(5, 100, 64));

        let available = vec![
            StorageLocation::new(0, 200, 64),  // Far from target
            StorageLocation::new(5, 200, 64),  // Near target
        ];

        let result = strategy.compute_placement(source, target, LocalityHint::NearTarget, &available);

        assert_eq!(result, Some(StorageLocation::new(5, 200, 64)));
    }

    #[test]
    fn test_strategy_compute_placement_balanced() {
        let mut strategy = EdgePlacementStrategy::with_defaults();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        strategy.register_entity(source, StorageLocation::new(0, 100, 64));
        strategy.register_entity(target, StorageLocation::new(2, 100, 64));

        let available = vec![
            StorageLocation::new(0, 200, 64),  // Near source only
            StorageLocation::new(1, 100, 64),  // Between both
            StorageLocation::new(2, 200, 64),  // Near target only
        ];

        let result = strategy.compute_placement(source, target, LocalityHint::Balanced, &available);

        // Should pick the one in the middle
        assert_eq!(result, Some(StorageLocation::new(1, 100, 64)));
    }

    #[test]
    fn test_strategy_compute_placement_no_locations() {
        let strategy = EdgePlacementStrategy::with_defaults();
        let result = strategy.compute_placement(
            Uuid::new_v4(),
            Uuid::new_v4(),
            LocalityHint::Balanced,
            &[],
        );
        assert!(result.is_none());
    }

    #[test]
    fn test_strategy_record_placement() {
        let mut strategy = EdgePlacementStrategy::with_defaults();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge_id = EdgeId::new();
        let location = StorageLocation::new(0, 100, 64);

        strategy.register_entity(source, StorageLocation::new(0, 50, 64));

        strategy.record_placement(edge_id, source, target, location, LocalityHint::NearSource);

        assert_eq!(strategy.get_edge_location(edge_id), Some(&location));
        assert_eq!(strategy.stats().total_placements(), 1);
    }

    #[test]
    fn test_strategy_record_placement_well_placed() {
        let mut strategy = EdgePlacementStrategy::with_defaults();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge_id = EdgeId::new();

        // Source on same page as edge
        strategy.register_entity(source, StorageLocation::new(0, 50, 64));
        let location = StorageLocation::new(0, 100, 64);

        strategy.record_placement(edge_id, source, target, location, LocalityHint::NearSource);

        assert_eq!(strategy.stats().well_placed, 1);
        assert_eq!(strategy.stats().poorly_placed, 0);
    }

    #[test]
    fn test_strategy_record_placement_poorly_placed() {
        let mut strategy = EdgePlacementStrategy::with_defaults();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge_id = EdgeId::new();

        // Source on different page from edge
        strategy.register_entity(source, StorageLocation::new(5, 50, 64));
        let location = StorageLocation::new(0, 100, 64);

        strategy.record_placement(edge_id, source, target, location, LocalityHint::NearSource);

        assert_eq!(strategy.stats().well_placed, 0);
        assert_eq!(strategy.stats().poorly_placed, 1);
    }

    #[test]
    fn test_strategy_estimate_cache_behavior() {
        let mut strategy = EdgePlacementStrategy::with_defaults();

        let e1 = EdgeId::new();
        let e2 = EdgeId::new();
        let e3 = EdgeId::new();

        strategy.edge_locations.insert(e1, StorageLocation::new(0, 100, 64));
        strategy.edge_locations.insert(e2, StorageLocation::new(0, 200, 64)); // Same page
        strategy.edge_locations.insert(e3, StorageLocation::new(1, 100, 64)); // Different page

        strategy.estimate_cache_behavior(&[e1, e2, e3]);

        assert_eq!(strategy.stats().estimated_cache_hits, 1);
        assert_eq!(strategy.stats().estimated_cache_misses, 2);
    }

    #[test]
    fn test_strategy_should_rebalance() {
        let mut strategy = EdgePlacementStrategy::with_defaults();

        // No placements - shouldn't rebalance
        assert!(!strategy.should_rebalance());

        // All well placed - shouldn't rebalance
        strategy.stats.well_placed = 10;
        assert!(!strategy.should_rebalance());

        // Below threshold - should rebalance
        strategy.stats.well_placed = 5;
        strategy.stats.poorly_placed = 5;
        assert!(strategy.should_rebalance());
    }

    #[test]
    fn test_strategy_clear() {
        let mut strategy = EdgePlacementStrategy::with_defaults();
        strategy.register_entity(Uuid::new_v4(), StorageLocation::new(0, 100, 64));
        strategy.edge_locations.insert(EdgeId::new(), StorageLocation::new(0, 100, 64));
        strategy.stats.well_placed = 10;

        strategy.clear();

        assert!(strategy.entity_tracker().is_empty());
        assert_eq!(strategy.edge_count(), 0);
        assert_eq!(strategy.stats().total_placements(), 0);
    }

    // LocalityHintProvider tests
    #[test]
    fn test_hint_provider_new() {
        let provider = LocalityHintProvider::new(LocalityHint::NearSource);
        assert_eq!(provider.default_hint(), LocalityHint::NearSource);
    }

    #[test]
    fn test_hint_provider_set_get() {
        let mut provider = LocalityHintProvider::with_defaults();

        provider.set_hint("parent_of", LocalityHint::NearSource);
        provider.set_hint("child_of", LocalityHint::NearTarget);

        assert_eq!(provider.get_hint("parent_of"), LocalityHint::NearSource);
        assert_eq!(provider.get_hint("child_of"), LocalityHint::NearTarget);
        assert_eq!(provider.get_hint("unknown"), LocalityHint::Balanced);
    }

    #[test]
    fn test_hint_provider_remove() {
        let mut provider = LocalityHintProvider::with_defaults();
        provider.set_hint("parent_of", LocalityHint::NearSource);

        let removed = provider.remove_hint("parent_of");

        assert_eq!(removed, Some(LocalityHint::NearSource));
        assert_eq!(provider.get_hint("parent_of"), LocalityHint::Balanced);
    }

    #[test]
    fn test_hint_provider_clear() {
        let mut provider = LocalityHintProvider::with_defaults();
        provider.set_hint("a", LocalityHint::NearSource);
        provider.set_hint("b", LocalityHint::NearTarget);

        provider.clear();

        assert_eq!(provider.hint_count(), 0);
    }
}
