# TICKET-13-009: Locality-Aware Edge Creation

## Metadata
- **Sprint:** 13
- **Priority:** P2
- **Complexity:** L
- **Depends On:** TICKET-13-004, TICKET-13-005
- **Blocks:** None

## Description
Implement locality-aware edge storage that places edges near their source and target entities in physical storage. This optimization improves cache performance during traversals by ensuring that frequently accessed edges are stored close together. The implementation considers storage page boundaries and uses placement heuristics based on access patterns.

## Acceptance Criteria
- [ ] `LocalityHint` enum for edge placement preferences
- [ ] `EdgePlacementStrategy` for determining storage location
- [ ] Integration with storage allocator
- [ ] Source-locality and target-locality options
- [ ] Balanced placement for bidirectional traversals
- [ ] Metrics for measuring locality effectiveness
- [ ] Configurable locality thresholds

## Technical Details

### Data Structures
```rust
use std::collections::HashMap;
use uuid::Uuid;

use crate::edge::{Edge, EdgeId};

/// Hint for where to place an edge in storage
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalityHint {
    /// Place near the source entity
    NearSource,
    /// Place near the target entity
    NearTarget,
    /// Balance between source and target
    Balanced,
    /// No locality preference
    None,
}

impl Default for LocalityHint {
    fn default() -> Self {
        LocalityHint::Balanced
    }
}

/// Storage location information
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StorageLocation {
    /// Page or region identifier
    pub page_id: u32,
    /// Offset within the page
    pub offset: u32,
    /// Size of the stored data
    pub size: u32,
}

impl StorageLocation {
    pub fn new(page_id: u32, offset: u32, size: u32) -> Self {
        Self { page_id, offset, size }
    }

    /// Check if two locations are on the same page
    pub fn same_page(&self, other: &StorageLocation) -> bool {
        self.page_id == other.page_id
    }

    /// Calculate distance between locations (for locality scoring)
    pub fn distance(&self, other: &StorageLocation) -> u64 {
        let page_distance = (self.page_id as i64 - other.page_id as i64).unsigned_abs();
        let offset_distance = if self.page_id == other.page_id {
            (self.offset as i64 - other.offset as i64).unsigned_abs()
        } else {
            0
        };
        page_distance * 1000 + offset_distance
    }
}

/// Configuration for edge placement
#[derive(Debug, Clone)]
pub struct PlacementConfig {
    /// Default locality hint for new edges
    pub default_hint: LocalityHint,
    /// Page size for locality calculations
    pub page_size: usize,
    /// Maximum edges per page region
    pub max_edges_per_region: usize,
    /// Enable dynamic rebalancing
    pub enable_rebalancing: bool,
    /// Threshold for triggering rebalancing (0.0 to 1.0)
    pub rebalance_threshold: f64,
}

impl Default for PlacementConfig {
    fn default() -> Self {
        Self {
            default_hint: LocalityHint::Balanced,
            page_size: 4096,
            max_edges_per_region: 64,
            enable_rebalancing: true,
            rebalance_threshold: 0.7,
        }
    }
}

/// Entity storage location tracker
pub struct EntityLocationTracker {
    /// Map from entity ID to its storage location
    locations: HashMap<Uuid, StorageLocation>,
    /// Map from page ID to entities on that page
    page_entities: HashMap<u32, Vec<Uuid>>,
}

impl EntityLocationTracker {
    pub fn new() -> Self {
        Self {
            locations: HashMap::new(),
            page_entities: HashMap::new(),
        }
    }

    /// Register an entity's storage location
    pub fn register(&mut self, entity: Uuid, location: StorageLocation) {
        if let Some(old_location) = self.locations.insert(entity, location) {
            if let Some(entities) = self.page_entities.get_mut(&old_location.page_id) {
                entities.retain(|&e| e != entity);
            }
        }
        self.page_entities
            .entry(location.page_id)
            .or_insert_with(Vec::new)
            .push(entity);
    }

    /// Get an entity's storage location
    pub fn get(&self, entity: Uuid) -> Option<&StorageLocation> {
        self.locations.get(&entity)
    }

    /// Get all entities on a page
    pub fn entities_on_page(&self, page_id: u32) -> &[Uuid] {
        self.page_entities.get(&page_id).map(|v| v.as_slice()).unwrap_or(&[])
    }
}

impl Default for EntityLocationTracker {
    fn default() -> Self {
        Self::new()
    }
}

/// Edge placement strategy implementation
pub struct EdgePlacementStrategy {
    config: PlacementConfig,
    entity_tracker: EntityLocationTracker,
    edge_locations: HashMap<EdgeId, StorageLocation>,
    /// Statistics for locality effectiveness
    stats: LocalityStats,
}

/// Statistics for measuring locality effectiveness
#[derive(Debug, Clone, Default)]
pub struct LocalityStats {
    /// Edges placed with good locality
    pub well_placed: u64,
    /// Edges placed with poor locality
    pub poorly_placed: u64,
    /// Average distance score
    pub avg_distance: f64,
    /// Cache hits during traversal (estimated)
    pub estimated_cache_hits: u64,
    /// Cache misses during traversal (estimated)
    pub estimated_cache_misses: u64,
}

impl LocalityStats {
    pub fn locality_ratio(&self) -> f64 {
        let total = self.well_placed + self.poorly_placed;
        if total == 0 {
            1.0
        } else {
            self.well_placed as f64 / total as f64
        }
    }

    pub fn estimated_hit_rate(&self) -> f64 {
        let total = self.estimated_cache_hits + self.estimated_cache_misses;
        if total == 0 {
            0.0
        } else {
            self.estimated_cache_hits as f64 / total as f64
        }
    }
}

impl EdgePlacementStrategy {
    pub fn new(config: PlacementConfig) -> Self {
        Self {
            config,
            entity_tracker: EntityLocationTracker::new(),
            edge_locations: HashMap::new(),
            stats: LocalityStats::default(),
        }
    }

    /// Register an entity's storage location
    pub fn register_entity(&mut self, entity: Uuid, location: StorageLocation) {
        self.entity_tracker.register(entity, location);
    }

    /// Determine the best storage location for a new edge
    pub fn compute_placement(
        &self,
        edge: &Edge,
        hint: LocalityHint,
        available_locations: &[StorageLocation],
    ) -> Option<StorageLocation> {
        if available_locations.is_empty() {
            return None;
        }

        let source_location = self.entity_tracker.get(edge.source);
        let target_location = self.entity_tracker.get(edge.target);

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
            (LocalityHint::Balanced, Some(loc), None) | (LocalityHint::Balanced, None, Some(loc)) => {
                self.find_nearest(loc, available_locations)
            }
            _ => Some(available_locations[0]),
        }
    }

    /// Find location nearest to a reference point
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

    /// Find location balanced between two reference points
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

    /// Record edge placement and update statistics
    pub fn record_placement(
        &mut self,
        edge: &Edge,
        location: StorageLocation,
        hint: LocalityHint,
    ) {
        self.edge_locations.insert(edge.id, location);

        let source_dist = self
            .entity_tracker
            .get(edge.source)
            .map(|src| src.distance(&location))
            .unwrap_or(u64::MAX);

        let target_dist = self
            .entity_tracker
            .get(edge.target)
            .map(|tgt| tgt.distance(&location))
            .unwrap_or(u64::MAX);

        let is_well_placed = match hint {
            LocalityHint::NearSource => source_dist < 1000,
            LocalityHint::NearTarget => target_dist < 1000,
            LocalityHint::Balanced => source_dist < 2000 && target_dist < 2000,
            LocalityHint::None => true,
        };

        if is_well_placed {
            self.stats.well_placed += 1;
        } else {
            self.stats.poorly_placed += 1;
        }

        let total = (self.stats.well_placed + self.stats.poorly_placed) as f64;
        let min_dist = source_dist.min(target_dist) as f64;
        self.stats.avg_distance =
            (self.stats.avg_distance * (total - 1.0) + min_dist) / total;
    }

    /// Get the storage location for an edge
    pub fn get_edge_location(&self, edge_id: EdgeId) -> Option<&StorageLocation> {
        self.edge_locations.get(&edge_id)
    }

    /// Estimate cache behavior for a traversal path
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

    /// Check if rebalancing should be triggered
    pub fn should_rebalance(&self) -> bool {
        self.config.enable_rebalancing
            && self.stats.locality_ratio() < self.config.rebalance_threshold
    }

    /// Get placement statistics
    pub fn get_stats(&self) -> &LocalityStats {
        &self.stats
    }

    /// Get configuration
    pub fn config(&self) -> &PlacementConfig {
        &self.config
    }
}

/// Locality hint provider based on relationship type and access patterns
pub struct LocalityHintProvider {
    /// Hints by relationship type
    type_hints: HashMap<String, LocalityHint>,
    /// Default hint
    default_hint: LocalityHint,
}

impl LocalityHintProvider {
    pub fn new(default_hint: LocalityHint) -> Self {
        Self {
            type_hints: HashMap::new(),
            default_hint,
        }
    }

    /// Set hint for a specific relationship type
    pub fn set_hint(&mut self, relationship_type: &str, hint: LocalityHint) {
        self.type_hints.insert(relationship_type.to_string(), hint);
    }

    /// Get hint for an edge
    pub fn get_hint(&self, edge: &Edge) -> LocalityHint {
        self.type_hints
            .get(&edge.relationship_type.name)
            .copied()
            .unwrap_or(self.default_hint)
    }
}

impl Default for LocalityHintProvider {
    fn default() -> Self {
        Self::new(LocalityHint::Balanced)
    }
}
```

### Implementation Notes
- Locality is measured as distance in storage pages
- Same-page placement provides best cache behavior
- Balanced placement works well for bidirectional traversals
- Statistics help tune placement strategies
- Rebalancing threshold triggers compaction when locality degrades
- Consider integrating with WAL for persistence
- Page size should match OS page size for optimal performance
- Hint provider allows per-relationship-type optimization

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/edge/locality.rs` | Create | EdgePlacementStrategy implementation |
| `ecsdb-storage/src/edge/mod.rs` | Create | Edge storage module |

## Testing Requirements
- [ ] Unit tests for locality hint selection
- [ ] Unit tests for placement strategy
- [ ] Unit tests for distance calculations
- [ ] Unit tests for statistics tracking
- [ ] Unit tests for rebalancing trigger
- [ ] Integration tests with storage allocator
- [ ] Benchmark for traversal with/without locality
- [ ] Memory access pattern analysis

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
