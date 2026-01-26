# TICKET-13-004: Index-Free Adjacency Pointers

## Metadata
- **Sprint:** 13
- **Priority:** P1
- **Complexity:** L
- **Depends On:** TICKET-13-001
- **Blocks:** TICKET-13-009, TICKET-13-010

## Description
Implement index-free adjacency by embedding direct pointers to neighbor entities within the edge storage itself. This technique, commonly used in graph databases, allows traversal without secondary index lookups by storing physical or logical references to adjacent edges inline. This provides O(1) access to neighbors once an entity's first edge is located.

## Acceptance Criteria
- [ ] `AdjacencyPointer` struct for direct neighbor references
- [ ] Doubly-linked edge chains per entity
- [ ] Support for both forward and reverse adjacency pointers
- [ ] Pointer update operations for edge insertion/deletion
- [ ] Pointer validation for data integrity
- [ ] Integration with Edge struct as optional optimization
- [ ] Fallback to index-based traversal when pointers unavailable

## Technical Details

### Data Structures
```rust
use uuid::Uuid;
use crate::edge::EdgeId;

/// Physical or logical pointer to adjacent edge storage
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AdjacencyPointer {
    /// No adjacent edge (end of chain)
    Null,
    /// Logical pointer using EdgeId
    Logical(EdgeId),
    /// Physical pointer for memory-mapped storage (page_id, offset)
    Physical { page_id: u32, offset: u32 },
    /// Slot-based pointer for arena allocation
    Slot { arena_id: u16, slot_index: u32 },
}

impl AdjacencyPointer {
    pub fn is_null(&self) -> bool {
        matches!(self, AdjacencyPointer::Null)
    }

    pub fn logical(edge_id: EdgeId) -> Self {
        AdjacencyPointer::Logical(edge_id)
    }

    pub fn physical(page_id: u32, offset: u32) -> Self {
        AdjacencyPointer::Physical { page_id, offset }
    }

    pub fn slot(arena_id: u16, slot_index: u32) -> Self {
        AdjacencyPointer::Slot { arena_id, slot_index }
    }

    pub fn as_edge_id(&self) -> Option<EdgeId> {
        match self {
            AdjacencyPointer::Logical(id) => Some(*id),
            _ => None,
        }
    }
}

impl Default for AdjacencyPointer {
    fn default() -> Self {
        AdjacencyPointer::Null
    }
}

/// Adjacency chain pointers embedded in edge storage
#[derive(Debug, Clone, Default)]
pub struct EdgeAdjacencyChain {
    /// Next outgoing edge from the same source entity
    pub next_outgoing: AdjacencyPointer,
    /// Previous outgoing edge from the same source entity
    pub prev_outgoing: AdjacencyPointer,
    /// Next incoming edge to the same target entity
    pub next_incoming: AdjacencyPointer,
    /// Previous incoming edge to the same target entity
    pub prev_incoming: AdjacencyPointer,
}

impl EdgeAdjacencyChain {
    pub fn new() -> Self {
        Self::default()
    }

    /// Check if this edge is the first in the outgoing chain
    pub fn is_first_outgoing(&self) -> bool {
        self.prev_outgoing.is_null()
    }

    /// Check if this edge is the last in the outgoing chain
    pub fn is_last_outgoing(&self) -> bool {
        self.next_outgoing.is_null()
    }

    /// Check if this edge is the first in the incoming chain
    pub fn is_first_incoming(&self) -> bool {
        self.prev_incoming.is_null()
    }

    /// Check if this edge is the last in the incoming chain
    pub fn is_last_incoming(&self) -> bool {
        self.next_incoming.is_null()
    }
}

/// Head pointers for entity adjacency chains
#[derive(Debug, Clone, Default)]
pub struct EntityAdjacencyHead {
    /// First outgoing edge from this entity
    pub first_outgoing: AdjacencyPointer,
    /// Last outgoing edge from this entity (for O(1) append)
    pub last_outgoing: AdjacencyPointer,
    /// Count of outgoing edges
    pub outgoing_count: u32,
    /// First incoming edge to this entity
    pub first_incoming: AdjacencyPointer,
    /// Last incoming edge to this entity
    pub last_incoming: AdjacencyPointer,
    /// Count of incoming edges
    pub incoming_count: u32,
}

impl EntityAdjacencyHead {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_outgoing(&self) -> bool {
        !self.first_outgoing.is_null()
    }

    pub fn has_incoming(&self) -> bool {
        !self.first_incoming.is_null()
    }

    pub fn is_isolated(&self) -> bool {
        !self.has_outgoing() && !self.has_incoming()
    }
}

/// Manager for index-free adjacency operations
pub struct AdjacencyPointerManager {
    /// Entity adjacency heads (stored separately from entities)
    heads: std::collections::HashMap<Uuid, EntityAdjacencyHead>,
}

impl AdjacencyPointerManager {
    pub fn new() -> Self {
        Self {
            heads: std::collections::HashMap::new(),
        }
    }

    /// Get or create adjacency head for an entity
    pub fn get_or_create_head(&mut self, entity: Uuid) -> &mut EntityAdjacencyHead {
        self.heads.entry(entity).or_insert_with(EntityAdjacencyHead::new)
    }

    /// Get adjacency head for an entity (read-only)
    pub fn get_head(&self, entity: Uuid) -> Option<&EntityAdjacencyHead> {
        self.heads.get(&entity)
    }

    /// Insert a new edge into the adjacency chains
    /// Returns the chain pointers to be stored with the edge
    pub fn insert_edge(
        &mut self,
        source: Uuid,
        target: Uuid,
        edge_pointer: AdjacencyPointer,
    ) -> EdgeAdjacencyChain {
        let mut chain = EdgeAdjacencyChain::new();

        // Update source entity's outgoing chain
        let source_head = self.get_or_create_head(source);
        if source_head.has_outgoing() {
            chain.prev_outgoing = source_head.last_outgoing;
        }
        source_head.last_outgoing = edge_pointer;
        if !source_head.has_outgoing() {
            source_head.first_outgoing = edge_pointer;
        }
        source_head.outgoing_count += 1;

        // Update target entity's incoming chain
        let target_head = self.get_or_create_head(target);
        if target_head.has_incoming() {
            chain.prev_incoming = target_head.last_incoming;
        }
        target_head.last_incoming = edge_pointer;
        if !target_head.has_incoming() {
            target_head.first_incoming = edge_pointer;
        }
        target_head.incoming_count += 1;

        chain
    }

    /// Remove an edge from the adjacency chains
    /// Must also update previous/next edges in the chain
    pub fn remove_edge(
        &mut self,
        source: Uuid,
        target: Uuid,
        chain: &EdgeAdjacencyChain,
        edge_pointer: AdjacencyPointer,
    ) -> AdjacencyPointerUpdates {
        let mut updates = AdjacencyPointerUpdates::new();

        // Update source entity's outgoing chain
        if let Some(source_head) = self.heads.get_mut(&source) {
            if source_head.first_outgoing == edge_pointer {
                source_head.first_outgoing = chain.next_outgoing;
            }
            if source_head.last_outgoing == edge_pointer {
                source_head.last_outgoing = chain.prev_outgoing;
            }
            source_head.outgoing_count = source_head.outgoing_count.saturating_sub(1);

            // Previous edge's next should point to our next
            if !chain.prev_outgoing.is_null() {
                updates.add_outgoing_next_update(chain.prev_outgoing, chain.next_outgoing);
            }
            // Next edge's prev should point to our prev
            if !chain.next_outgoing.is_null() {
                updates.add_outgoing_prev_update(chain.next_outgoing, chain.prev_outgoing);
            }
        }

        // Update target entity's incoming chain
        if let Some(target_head) = self.heads.get_mut(&target) {
            if target_head.first_incoming == edge_pointer {
                target_head.first_incoming = chain.next_incoming;
            }
            if target_head.last_incoming == edge_pointer {
                target_head.last_incoming = chain.prev_incoming;
            }
            target_head.incoming_count = target_head.incoming_count.saturating_sub(1);

            // Previous edge's next should point to our next
            if !chain.prev_incoming.is_null() {
                updates.add_incoming_next_update(chain.prev_incoming, chain.next_incoming);
            }
            // Next edge's prev should point to our prev
            if !chain.next_incoming.is_null() {
                updates.add_incoming_prev_update(chain.next_incoming, chain.prev_incoming);
            }
        }

        updates
    }

    /// Get first outgoing edge for traversal
    pub fn first_outgoing(&self, entity: Uuid) -> AdjacencyPointer {
        self.heads
            .get(&entity)
            .map(|h| h.first_outgoing)
            .unwrap_or(AdjacencyPointer::Null)
    }

    /// Get first incoming edge for traversal
    pub fn first_incoming(&self, entity: Uuid) -> AdjacencyPointer {
        self.heads
            .get(&entity)
            .map(|h| h.first_incoming)
            .unwrap_or(AdjacencyPointer::Null)
    }
}

impl Default for AdjacencyPointerManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Updates to apply to other edges when an edge is removed
#[derive(Debug, Default)]
pub struct AdjacencyPointerUpdates {
    pub outgoing_next_updates: Vec<(AdjacencyPointer, AdjacencyPointer)>,
    pub outgoing_prev_updates: Vec<(AdjacencyPointer, AdjacencyPointer)>,
    pub incoming_next_updates: Vec<(AdjacencyPointer, AdjacencyPointer)>,
    pub incoming_prev_updates: Vec<(AdjacencyPointer, AdjacencyPointer)>,
}

impl AdjacencyPointerUpdates {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_outgoing_next_update(&mut self, edge: AdjacencyPointer, new_next: AdjacencyPointer) {
        self.outgoing_next_updates.push((edge, new_next));
    }

    pub fn add_outgoing_prev_update(&mut self, edge: AdjacencyPointer, new_prev: AdjacencyPointer) {
        self.outgoing_prev_updates.push((edge, new_prev));
    }

    pub fn add_incoming_next_update(&mut self, edge: AdjacencyPointer, new_next: AdjacencyPointer) {
        self.incoming_next_updates.push((edge, new_next));
    }

    pub fn add_incoming_prev_update(&mut self, edge: AdjacencyPointer, new_prev: AdjacencyPointer) {
        self.incoming_prev_updates.push((edge, new_prev));
    }

    pub fn is_empty(&self) -> bool {
        self.outgoing_next_updates.is_empty()
            && self.outgoing_prev_updates.is_empty()
            && self.incoming_next_updates.is_empty()
            && self.incoming_prev_updates.is_empty()
    }
}
```

### Implementation Notes
- Doubly-linked chains allow O(1) removal without traversal
- Three pointer types support different storage strategies
- Entity heads stored separately to avoid polluting entity data
- Pointer updates are returned for caller to apply to edge storage
- Consider memory overhead vs index lookup tradeoff
- Physical pointers require careful handling during compaction
- Slot-based pointers work well with arena allocators

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/edge/adjacency_pointer.rs` | Create | AdjacencyPointer and related types |
| `ecsdb-core/src/edge/mod.rs` | Modify | Add adjacency_pointer module |

## Testing Requirements
- [ ] Unit tests for pointer types and conversions
- [ ] Unit tests for edge insertion chain updates
- [ ] Unit tests for edge removal chain updates
- [ ] Unit tests for chain traversal
- [ ] Unit tests for entity head management
- [ ] Integration tests with Edge storage
- [ ] Property tests for chain integrity invariants

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
