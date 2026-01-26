# TICKET-17-011: Partition-Aware Entity ID Generation

## Summary
Implement partition-aware entity ID generation with `with_locality()` support for co-locating related entities on the same partition. This enables efficient queries across related entities.

## Priority
Medium

## Estimated Effort
3 story points

## Technical Details

### Entity ID Structure

```rust
/// Entity ID with embedded partition information
///
/// Layout (64 bits):
/// [16 bits: partition hint] [16 bits: generation] [32 bits: index]
///
/// The partition hint is used for locality-based placement.
/// Generation prevents ABA problems after entity recycling.
/// Index is the actual entity identifier within a partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntityId {
    /// Raw 64-bit value
    raw: u64,
}

impl EntityId {
    /// Bits allocated to each field
    const PARTITION_BITS: u32 = 16;
    const GENERATION_BITS: u32 = 16;
    const INDEX_BITS: u32 = 32;

    /// Bit masks
    const PARTITION_MASK: u64 = (1 << Self::PARTITION_BITS) - 1;
    const GENERATION_MASK: u64 = (1 << Self::GENERATION_BITS) - 1;
    const INDEX_MASK: u64 = (1 << Self::INDEX_BITS) - 1;

    /// Bit offsets
    const GENERATION_OFFSET: u32 = Self::INDEX_BITS;
    const PARTITION_OFFSET: u32 = Self::INDEX_BITS + Self::GENERATION_BITS;

    /// Create a new entity ID with explicit values
    pub fn new(partition_hint: u16, generation: u16, index: u32) -> Self {
        let raw = ((partition_hint as u64) << Self::PARTITION_OFFSET)
            | ((generation as u64) << Self::GENERATION_OFFSET)
            | (index as u64);
        Self { raw }
    }

    /// Create from raw value
    pub fn from_raw(raw: u64) -> Self {
        Self { raw }
    }

    /// Get raw value
    pub fn to_raw(self) -> u64 {
        self.raw
    }

    /// Get partition hint (used for routing)
    pub fn partition_hint(self) -> u16 {
        ((self.raw >> Self::PARTITION_OFFSET) & Self::PARTITION_MASK) as u16
    }

    /// Get generation (for ABA prevention)
    pub fn generation(self) -> u16 {
        ((self.raw >> Self::GENERATION_OFFSET) & Self::GENERATION_MASK) as u16
    }

    /// Get index within partition
    pub fn index(self) -> u32 {
        (self.raw & Self::INDEX_MASK) as u32
    }

    /// Convert to bytes for hashing
    pub fn to_bytes(self) -> [u8; 8] {
        self.raw.to_le_bytes()
    }

    /// Check if this entity has locality with another
    pub fn has_locality_with(self, other: EntityId) -> bool {
        self.partition_hint() == other.partition_hint()
    }
}

impl std::fmt::Display for EntityId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}:{}", self.partition_hint(), self.generation(), self.index())
    }
}
```

### Entity ID Generator

```rust
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Thread-safe entity ID generator with partition awareness
pub struct EntityIdGenerator {
    /// Node-specific seed for distributed uniqueness
    node_seed: u16,

    /// Current generation
    generation: AtomicU32,

    /// Next index per partition hint
    next_indices: Vec<AtomicU32>,

    /// Global fallback counter
    global_counter: AtomicU64,

    /// Number of partition hints
    num_partitions: u32,
}

impl EntityIdGenerator {
    /// Create a new generator with specified partition count
    pub fn new(num_partitions: u32, node_seed: u16) -> Self {
        let mut next_indices = Vec::with_capacity(num_partitions as usize);
        for _ in 0..num_partitions {
            next_indices.push(AtomicU32::new(0));
        }

        Self {
            node_seed,
            generation: AtomicU32::new(0),
            next_indices,
            global_counter: AtomicU64::new(0),
            num_partitions,
        }
    }

    /// Generate a new entity ID with random partition placement
    pub fn generate(&self) -> EntityId {
        // Use global counter for partition hint distribution
        let counter = self.global_counter.fetch_add(1, Ordering::Relaxed);
        let partition_hint = ((counter ^ self.node_seed as u64) % self.num_partitions as u64) as u16;

        self.generate_with_hint(partition_hint)
    }

    /// Generate an entity ID with a specific partition hint
    pub fn generate_with_hint(&self, partition_hint: u16) -> EntityId {
        let partition_idx = (partition_hint as usize) % self.next_indices.len();
        let index = self.next_indices[partition_idx].fetch_add(1, Ordering::Relaxed);

        // Increment generation if index wraps
        if index == u32::MAX {
            self.generation.fetch_add(1, Ordering::Relaxed);
        }

        let generation = (self.generation.load(Ordering::Relaxed) as u16)
            .wrapping_add(self.node_seed); // Mix in node seed for uniqueness

        EntityId::new(partition_hint, generation, index)
    }

    /// Generate an entity ID with locality to an existing entity
    pub fn with_locality(&self, reference: EntityId) -> EntityId {
        self.generate_with_hint(reference.partition_hint())
    }

    /// Generate multiple entity IDs with the same locality
    pub fn generate_batch_with_locality(&self, reference: EntityId, count: usize) -> Vec<EntityId> {
        let hint = reference.partition_hint();
        (0..count)
            .map(|_| self.generate_with_hint(hint))
            .collect()
    }

    /// Generate entity ID for a specific partition
    pub fn for_partition(&self, partition_id: PartitionId) -> EntityId {
        let partition_hint = (partition_id.0 % self.num_partitions) as u16;
        self.generate_with_hint(partition_hint)
    }
}
```

### Locality Groups

```rust
/// A group of related entities that should be co-located
pub struct LocalityGroup {
    /// The partition hint for this group
    partition_hint: u16,

    /// Entity IDs in this group
    entities: Vec<EntityId>,

    /// Label for debugging
    label: Option<String>,
}

impl LocalityGroup {
    /// Create a new locality group
    pub fn new(generator: &EntityIdGenerator) -> Self {
        let first = generator.generate();
        Self {
            partition_hint: first.partition_hint(),
            entities: vec![first],
            label: None,
        }
    }

    /// Create from an existing entity
    pub fn from_entity(entity: EntityId) -> Self {
        Self {
            partition_hint: entity.partition_hint(),
            entities: vec![entity],
            label: None,
        }
    }

    /// Add a label for debugging
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Generate a new entity in this group
    pub fn generate(&mut self, generator: &EntityIdGenerator) -> EntityId {
        let id = generator.generate_with_hint(self.partition_hint);
        self.entities.push(id);
        id
    }

    /// Get the root entity (first created)
    pub fn root(&self) -> EntityId {
        self.entities[0]
    }

    /// Get all entities in the group
    pub fn entities(&self) -> &[EntityId] {
        &self.entities
    }

    /// Check if an entity belongs to this group
    pub fn contains(&self, entity: EntityId) -> bool {
        entity.partition_hint() == self.partition_hint
    }
}
```

### Parent-Child Relationships

```rust
/// Builder for creating hierarchical entity relationships with locality
pub struct EntityHierarchyBuilder<'a> {
    generator: &'a EntityIdGenerator,
    root: EntityId,
}

impl<'a> EntityHierarchyBuilder<'a> {
    /// Create a new hierarchy rooted at a new entity
    pub fn new(generator: &'a EntityIdGenerator) -> Self {
        let root = generator.generate();
        Self { generator, root }
    }

    /// Create a hierarchy rooted at an existing entity
    pub fn from_root(generator: &'a EntityIdGenerator, root: EntityId) -> Self {
        Self { generator, root }
    }

    /// Get the root entity
    pub fn root(&self) -> EntityId {
        self.root
    }

    /// Create a child entity (co-located with parent)
    pub fn create_child(&self) -> EntityId {
        self.generator.with_locality(self.root)
    }

    /// Create multiple children
    pub fn create_children(&self, count: usize) -> Vec<EntityId> {
        self.generator.generate_batch_with_locality(self.root, count)
    }

    /// Create a subtree builder
    pub fn subtree(&self) -> EntityHierarchyBuilder<'a> {
        let child = self.create_child();
        EntityHierarchyBuilder {
            generator: self.generator,
            root: child,
        }
    }
}
```

### Integration with Partition Map

```rust
impl PartitionMap {
    /// Get the partition for an entity ID
    pub fn partition_for_entity(&self, entity_id: EntityId) -> PartitionId {
        // Use the partition hint for routing
        let hint = entity_id.partition_hint() as u32;
        PartitionId(hint % self.num_partitions)
    }

    /// Check if two entities are on the same partition
    pub fn are_colocated(&self, a: EntityId, b: EntityId) -> bool {
        self.partition_for_entity(a) == self.partition_for_entity(b)
    }
}

impl EntityIdGenerator {
    /// Create an entity that will be on a specific partition
    pub fn for_exact_partition(&self, partition_id: PartitionId, partition_map: &PartitionMap) -> EntityId {
        // Find a partition hint that maps to this partition
        // For simple modulo mapping, the partition ID itself works
        let hint = partition_id.0 as u16;
        self.generate_with_hint(hint)
    }
}
```

### Usage Examples

```rust
// Example: Game with Player and their Inventory
fn create_player_with_inventory(
    generator: &EntityIdGenerator,
    world: &mut World,
) -> (EntityId, Vec<EntityId>) {
    // Create player entity
    let player_id = generator.generate();

    // Create inventory items co-located with player
    let inventory_items = generator.generate_batch_with_locality(player_id, 10);

    // All these entities will be on the same partition
    assert!(player_id.has_locality_with(inventory_items[0]));

    (player_id, inventory_items)
}

// Example: Scene graph with parent-child relationships
fn create_scene_graph(generator: &EntityIdGenerator) -> EntityHierarchyBuilder {
    let mut builder = EntityHierarchyBuilder::new(generator);

    // Root transform
    let root = builder.root();

    // Child nodes (all co-located)
    let children = builder.create_children(5);

    // Subtree for complex child
    let subtree = builder.subtree();
    let grandchildren = subtree.create_children(3);

    // All entities in the hierarchy are on the same partition
    for child in &children {
        assert!(root.has_locality_with(*child));
    }
    for grandchild in &grandchildren {
        assert!(root.has_locality_with(*grandchild));
    }

    builder
}
```

## Acceptance Criteria
- [ ] `EntityId` with 64-bit layout (partition hint, generation, index)
- [ ] `EntityIdGenerator` with thread-safe ID generation
- [ ] `generate()` creates IDs with distributed partition placement
- [ ] `with_locality(reference)` creates co-located entities
- [ ] `generate_batch_with_locality()` for bulk creation
- [ ] `LocalityGroup` for managing related entities
- [ ] `EntityHierarchyBuilder` for parent-child relationships
- [ ] Integration with `PartitionMap` for routing
- [ ] `has_locality_with()` for checking co-location
- [ ] Unit tests for ID uniqueness and locality guarantees

## Dependencies
- TICKET-17-001: PartitionMap Structure

## Blocked By
- TICKET-17-001

## Notes
- Partition hint enables O(1) routing decisions
- Locality groups minimize cross-partition queries
- Generation field prevents ABA problems during entity recycling
- 32-bit index supports 4B entities per partition hint
