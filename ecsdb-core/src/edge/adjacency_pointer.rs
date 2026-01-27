//! Index-free adjacency pointers for O(1) traversal.
//!
//! This module implements index-free adjacency by embedding direct pointers
//! to neighbor entities within edge storage. This technique enables O(1)
//! traversal without secondary index lookups.
//!
//! # Design
//!
//! Each edge maintains pointers to form doubly-linked chains:
//! - Outgoing chain: All edges from the same source entity
//! - Incoming chain: All edges to the same target entity
//!
//! Entity heads track the first/last edge in each chain for O(1) access.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::EdgeId;

/// Physical or logical pointer to adjacent edge storage.
///
/// Supports multiple pointer types for different storage strategies:
/// - Logical: Uses EdgeId for simple implementations
/// - Physical: Page-based storage for disk-backed systems
/// - Slot: Arena-based allocation for memory efficiency
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AdjacencyPointer {
    /// No adjacent edge (end of chain).
    #[default]
    Null,
    /// Logical pointer using EdgeId.
    Logical(EdgeId),
    /// Physical pointer for memory-mapped storage.
    Physical {
        /// Page identifier in storage.
        page_id: u32,
        /// Offset within the page.
        offset: u32,
    },
    /// Slot-based pointer for arena allocation.
    Slot {
        /// Arena identifier.
        arena_id: u16,
        /// Slot index within arena.
        slot_index: u32,
    },
}

impl AdjacencyPointer {
    /// Check if this pointer is null (end of chain).
    #[inline]
    pub fn is_null(&self) -> bool {
        matches!(self, AdjacencyPointer::Null)
    }

    /// Create a logical pointer from an EdgeId.
    #[inline]
    pub fn logical(edge_id: EdgeId) -> Self {
        AdjacencyPointer::Logical(edge_id)
    }

    /// Create a physical pointer.
    #[inline]
    pub fn physical(page_id: u32, offset: u32) -> Self {
        AdjacencyPointer::Physical { page_id, offset }
    }

    /// Create a slot-based pointer.
    #[inline]
    pub fn slot(arena_id: u16, slot_index: u32) -> Self {
        AdjacencyPointer::Slot {
            arena_id,
            slot_index,
        }
    }

    /// Extract the EdgeId if this is a logical pointer.
    pub fn as_edge_id(&self) -> Option<EdgeId> {
        match self {
            AdjacencyPointer::Logical(id) => Some(*id),
            _ => None,
        }
    }

    /// Extract physical location if this is a physical pointer.
    pub fn as_physical(&self) -> Option<(u32, u32)> {
        match self {
            AdjacencyPointer::Physical { page_id, offset } => Some((*page_id, *offset)),
            _ => None,
        }
    }

    /// Extract slot location if this is a slot pointer.
    pub fn as_slot(&self) -> Option<(u16, u32)> {
        match self {
            AdjacencyPointer::Slot {
                arena_id,
                slot_index,
            } => Some((*arena_id, *slot_index)),
            _ => None,
        }
    }

    /// Check if this is a logical pointer.
    #[inline]
    pub fn is_logical(&self) -> bool {
        matches!(self, AdjacencyPointer::Logical(_))
    }

    /// Check if this is a physical pointer.
    #[inline]
    pub fn is_physical(&self) -> bool {
        matches!(self, AdjacencyPointer::Physical { .. })
    }

    /// Check if this is a slot pointer.
    #[inline]
    pub fn is_slot(&self) -> bool {
        matches!(self, AdjacencyPointer::Slot { .. })
    }
}

impl std::fmt::Display for AdjacencyPointer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AdjacencyPointer::Null => write!(f, "Null"),
            AdjacencyPointer::Logical(id) => write!(f, "Logical({})", id),
            AdjacencyPointer::Physical { page_id, offset } => {
                write!(f, "Physical(page={}, offset={})", page_id, offset)
            }
            AdjacencyPointer::Slot {
                arena_id,
                slot_index,
            } => {
                write!(f, "Slot(arena={}, slot={})", arena_id, slot_index)
            }
        }
    }
}

/// Adjacency chain pointers embedded in edge storage.
///
/// Each edge stores four pointers to maintain doubly-linked chains
/// for both outgoing and incoming edges.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EdgeAdjacencyChain {
    /// Next outgoing edge from the same source entity.
    pub next_outgoing: AdjacencyPointer,
    /// Previous outgoing edge from the same source entity.
    pub prev_outgoing: AdjacencyPointer,
    /// Next incoming edge to the same target entity.
    pub next_incoming: AdjacencyPointer,
    /// Previous incoming edge to the same target entity.
    pub prev_incoming: AdjacencyPointer,
}

impl EdgeAdjacencyChain {
    /// Create a new empty adjacency chain.
    pub fn new() -> Self {
        Self::default()
    }

    /// Check if this edge is the first in the outgoing chain.
    #[inline]
    pub fn is_first_outgoing(&self) -> bool {
        self.prev_outgoing.is_null()
    }

    /// Check if this edge is the last in the outgoing chain.
    #[inline]
    pub fn is_last_outgoing(&self) -> bool {
        self.next_outgoing.is_null()
    }

    /// Check if this edge is the first in the incoming chain.
    #[inline]
    pub fn is_first_incoming(&self) -> bool {
        self.prev_incoming.is_null()
    }

    /// Check if this edge is the last in the incoming chain.
    #[inline]
    pub fn is_last_incoming(&self) -> bool {
        self.next_incoming.is_null()
    }

    /// Check if this edge is isolated in the outgoing chain (single edge).
    pub fn is_isolated_outgoing(&self) -> bool {
        self.is_first_outgoing() && self.is_last_outgoing()
    }

    /// Check if this edge is isolated in the incoming chain (single edge).
    pub fn is_isolated_incoming(&self) -> bool {
        self.is_first_incoming() && self.is_last_incoming()
    }

    /// Set the next outgoing pointer.
    pub fn set_next_outgoing(&mut self, pointer: AdjacencyPointer) {
        self.next_outgoing = pointer;
    }

    /// Set the previous outgoing pointer.
    pub fn set_prev_outgoing(&mut self, pointer: AdjacencyPointer) {
        self.prev_outgoing = pointer;
    }

    /// Set the next incoming pointer.
    pub fn set_next_incoming(&mut self, pointer: AdjacencyPointer) {
        self.next_incoming = pointer;
    }

    /// Set the previous incoming pointer.
    pub fn set_prev_incoming(&mut self, pointer: AdjacencyPointer) {
        self.prev_incoming = pointer;
    }
}

/// Head pointers for entity adjacency chains.
///
/// Stored separately from entity data, tracks the first and last
/// edges in each direction for O(1) access and append.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EntityAdjacencyHead {
    /// First outgoing edge from this entity.
    pub first_outgoing: AdjacencyPointer,
    /// Last outgoing edge from this entity (for O(1) append).
    pub last_outgoing: AdjacencyPointer,
    /// Count of outgoing edges.
    pub outgoing_count: u32,
    /// First incoming edge to this entity.
    pub first_incoming: AdjacencyPointer,
    /// Last incoming edge to this entity.
    pub last_incoming: AdjacencyPointer,
    /// Count of incoming edges.
    pub incoming_count: u32,
}

impl EntityAdjacencyHead {
    /// Create a new empty adjacency head.
    pub fn new() -> Self {
        Self::default()
    }

    /// Check if this entity has any outgoing edges.
    #[inline]
    pub fn has_outgoing(&self) -> bool {
        !self.first_outgoing.is_null()
    }

    /// Check if this entity has any incoming edges.
    #[inline]
    pub fn has_incoming(&self) -> bool {
        !self.first_incoming.is_null()
    }

    /// Check if this entity is isolated (no edges).
    pub fn is_isolated(&self) -> bool {
        !self.has_outgoing() && !self.has_incoming()
    }

    /// Get the total edge count (outgoing + incoming).
    pub fn total_edges(&self) -> u32 {
        self.outgoing_count + self.incoming_count
    }

    /// Get the degree of this entity (total edges).
    pub fn degree(&self) -> u32 {
        self.total_edges()
    }

    /// Get the in-degree (incoming edge count).
    pub fn in_degree(&self) -> u32 {
        self.incoming_count
    }

    /// Get the out-degree (outgoing edge count).
    pub fn out_degree(&self) -> u32 {
        self.outgoing_count
    }
}

/// Manager for index-free adjacency operations.
///
/// Maintains entity adjacency heads and provides operations
/// for inserting/removing edges from the adjacency chains.
///
/// # Example
///
/// ```
/// use ecsdb_core::edge::{AdjacencyPointerManager, AdjacencyPointer, EdgeId};
/// use uuid::Uuid;
///
/// let mut manager = AdjacencyPointerManager::new();
///
/// let source = Uuid::new_v4();
/// let target = Uuid::new_v4();
/// let edge_id = EdgeId::new();
/// let pointer = AdjacencyPointer::logical(edge_id);
///
/// // Insert edge and get chain pointers
/// let chain = manager.insert_edge(source, target, pointer);
///
/// // First edge in chain has no previous
/// assert!(chain.is_first_outgoing());
/// assert!(chain.is_first_incoming());
/// ```
pub struct AdjacencyPointerManager {
    /// Entity adjacency heads.
    heads: HashMap<Uuid, EntityAdjacencyHead>,
}

impl AdjacencyPointerManager {
    /// Create a new adjacency pointer manager.
    pub fn new() -> Self {
        Self {
            heads: HashMap::new(),
        }
    }

    /// Create a manager with pre-allocated capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            heads: HashMap::with_capacity(capacity),
        }
    }

    /// Get or create adjacency head for an entity.
    pub fn get_or_create_head(&mut self, entity: Uuid) -> &mut EntityAdjacencyHead {
        self.heads.entry(entity).or_default()
    }

    /// Get adjacency head for an entity (read-only).
    pub fn get_head(&self, entity: Uuid) -> Option<&EntityAdjacencyHead> {
        self.heads.get(&entity)
    }

    /// Get mutable adjacency head for an entity.
    pub fn get_head_mut(&mut self, entity: Uuid) -> Option<&mut EntityAdjacencyHead> {
        self.heads.get_mut(&entity)
    }

    /// Check if an entity has adjacency information.
    pub fn contains_entity(&self, entity: Uuid) -> bool {
        self.heads.contains_key(&entity)
    }

    /// Insert a new edge into the adjacency chains.
    ///
    /// Returns the chain pointers to be stored with the edge.
    /// The caller must also update the previous edge's next_outgoing
    /// pointer if this is not the first edge.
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

    /// Remove an edge from the adjacency chains.
    ///
    /// Returns updates that must be applied to other edges in the chain.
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

    /// Get first outgoing edge pointer for traversal.
    pub fn first_outgoing(&self, entity: Uuid) -> AdjacencyPointer {
        self.heads
            .get(&entity)
            .map(|h| h.first_outgoing)
            .unwrap_or(AdjacencyPointer::Null)
    }

    /// Get last outgoing edge pointer.
    pub fn last_outgoing(&self, entity: Uuid) -> AdjacencyPointer {
        self.heads
            .get(&entity)
            .map(|h| h.last_outgoing)
            .unwrap_or(AdjacencyPointer::Null)
    }

    /// Get first incoming edge pointer for traversal.
    pub fn first_incoming(&self, entity: Uuid) -> AdjacencyPointer {
        self.heads
            .get(&entity)
            .map(|h| h.first_incoming)
            .unwrap_or(AdjacencyPointer::Null)
    }

    /// Get last incoming edge pointer.
    pub fn last_incoming(&self, entity: Uuid) -> AdjacencyPointer {
        self.heads
            .get(&entity)
            .map(|h| h.last_incoming)
            .unwrap_or(AdjacencyPointer::Null)
    }

    /// Get the outgoing edge count for an entity.
    pub fn outgoing_count(&self, entity: Uuid) -> u32 {
        self.heads
            .get(&entity)
            .map(|h| h.outgoing_count)
            .unwrap_or(0)
    }

    /// Get the incoming edge count for an entity.
    pub fn incoming_count(&self, entity: Uuid) -> u32 {
        self.heads
            .get(&entity)
            .map(|h| h.incoming_count)
            .unwrap_or(0)
    }

    /// Get the total number of entities tracked.
    pub fn entity_count(&self) -> usize {
        self.heads.len()
    }

    /// Remove an entity's adjacency head (cleanup).
    pub fn remove_entity(&mut self, entity: Uuid) -> Option<EntityAdjacencyHead> {
        self.heads.remove(&entity)
    }

    /// Clear all adjacency information.
    pub fn clear(&mut self) {
        self.heads.clear();
    }

    /// Validate chain integrity for an entity.
    ///
    /// Returns true if counts match null pointer states.
    pub fn validate_entity(&self, entity: Uuid) -> bool {
        if let Some(head) = self.heads.get(&entity) {
            // If count is 0, first/last should be null
            if head.outgoing_count == 0
                && (!head.first_outgoing.is_null() || !head.last_outgoing.is_null())
            {
                return false;
            }
            if head.incoming_count == 0
                && (!head.first_incoming.is_null() || !head.last_incoming.is_null())
            {
                return false;
            }
            // If count > 0, first/last should not be null
            if head.outgoing_count > 0
                && (head.first_outgoing.is_null() || head.last_outgoing.is_null())
            {
                return false;
            }
            if head.incoming_count > 0
                && (head.first_incoming.is_null() || head.last_incoming.is_null())
            {
                return false;
            }
        }
        true
    }
}

impl Default for AdjacencyPointerManager {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for AdjacencyPointerManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdjacencyPointerManager")
            .field("entity_count", &self.heads.len())
            .finish()
    }
}

/// Updates to apply to other edges when an edge is removed.
///
/// When removing an edge from a doubly-linked chain, the adjacent
/// edges must be updated to maintain chain integrity.
#[derive(Debug, Default)]
pub struct AdjacencyPointerUpdates {
    /// Updates to outgoing next pointers: (edge_to_update, new_next).
    pub outgoing_next_updates: Vec<(AdjacencyPointer, AdjacencyPointer)>,
    /// Updates to outgoing prev pointers: (edge_to_update, new_prev).
    pub outgoing_prev_updates: Vec<(AdjacencyPointer, AdjacencyPointer)>,
    /// Updates to incoming next pointers: (edge_to_update, new_next).
    pub incoming_next_updates: Vec<(AdjacencyPointer, AdjacencyPointer)>,
    /// Updates to incoming prev pointers: (edge_to_update, new_prev).
    pub incoming_prev_updates: Vec<(AdjacencyPointer, AdjacencyPointer)>,
}

impl AdjacencyPointerUpdates {
    /// Create a new empty updates struct.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an update to an edge's outgoing next pointer.
    pub fn add_outgoing_next_update(
        &mut self,
        edge: AdjacencyPointer,
        new_next: AdjacencyPointer,
    ) {
        self.outgoing_next_updates.push((edge, new_next));
    }

    /// Add an update to an edge's outgoing prev pointer.
    pub fn add_outgoing_prev_update(
        &mut self,
        edge: AdjacencyPointer,
        new_prev: AdjacencyPointer,
    ) {
        self.outgoing_prev_updates.push((edge, new_prev));
    }

    /// Add an update to an edge's incoming next pointer.
    pub fn add_incoming_next_update(
        &mut self,
        edge: AdjacencyPointer,
        new_next: AdjacencyPointer,
    ) {
        self.incoming_next_updates.push((edge, new_next));
    }

    /// Add an update to an edge's incoming prev pointer.
    pub fn add_incoming_prev_update(
        &mut self,
        edge: AdjacencyPointer,
        new_prev: AdjacencyPointer,
    ) {
        self.incoming_prev_updates.push((edge, new_prev));
    }

    /// Check if there are no updates to apply.
    pub fn is_empty(&self) -> bool {
        self.outgoing_next_updates.is_empty()
            && self.outgoing_prev_updates.is_empty()
            && self.incoming_next_updates.is_empty()
            && self.incoming_prev_updates.is_empty()
    }

    /// Get total number of updates.
    pub fn len(&self) -> usize {
        self.outgoing_next_updates.len()
            + self.outgoing_prev_updates.len()
            + self.incoming_next_updates.len()
            + self.incoming_prev_updates.len()
    }

    /// Iterate over all updates.
    pub fn iter(&self) -> impl Iterator<Item = (&AdjacencyPointer, &AdjacencyPointer, &str)> {
        self.outgoing_next_updates
            .iter()
            .map(|(e, n)| (e, n, "outgoing_next"))
            .chain(
                self.outgoing_prev_updates
                    .iter()
                    .map(|(e, n)| (e, n, "outgoing_prev")),
            )
            .chain(
                self.incoming_next_updates
                    .iter()
                    .map(|(e, n)| (e, n, "incoming_next")),
            )
            .chain(
                self.incoming_prev_updates
                    .iter()
                    .map(|(e, n)| (e, n, "incoming_prev")),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // AdjacencyPointer tests
    #[test]
    fn test_pointer_null() {
        let ptr = AdjacencyPointer::Null;
        assert!(ptr.is_null());
        assert!(ptr.as_edge_id().is_none());
        assert!(ptr.as_physical().is_none());
        assert!(ptr.as_slot().is_none());
    }

    #[test]
    fn test_pointer_logical() {
        let edge_id = EdgeId::new();
        let ptr = AdjacencyPointer::logical(edge_id);

        assert!(!ptr.is_null());
        assert!(ptr.is_logical());
        assert!(!ptr.is_physical());
        assert!(!ptr.is_slot());
        assert_eq!(ptr.as_edge_id(), Some(edge_id));
    }

    #[test]
    fn test_pointer_physical() {
        let ptr = AdjacencyPointer::physical(42, 100);

        assert!(!ptr.is_null());
        assert!(!ptr.is_logical());
        assert!(ptr.is_physical());
        assert!(!ptr.is_slot());
        assert_eq!(ptr.as_physical(), Some((42, 100)));
    }

    #[test]
    fn test_pointer_slot() {
        let ptr = AdjacencyPointer::slot(5, 1000);

        assert!(!ptr.is_null());
        assert!(!ptr.is_logical());
        assert!(!ptr.is_physical());
        assert!(ptr.is_slot());
        assert_eq!(ptr.as_slot(), Some((5, 1000)));
    }

    #[test]
    fn test_pointer_default() {
        let ptr = AdjacencyPointer::default();
        assert!(ptr.is_null());
    }

    #[test]
    fn test_pointer_display() {
        assert_eq!(format!("{}", AdjacencyPointer::Null), "Null");

        let edge_id = EdgeId::from_uuid(Uuid::nil());
        let logical = AdjacencyPointer::logical(edge_id);
        assert!(format!("{}", logical).starts_with("Logical("));

        let physical = AdjacencyPointer::physical(1, 2);
        assert_eq!(format!("{}", physical), "Physical(page=1, offset=2)");

        let slot = AdjacencyPointer::slot(3, 4);
        assert_eq!(format!("{}", slot), "Slot(arena=3, slot=4)");
    }

    #[test]
    fn test_pointer_equality() {
        let edge_id = EdgeId::new();
        let ptr1 = AdjacencyPointer::logical(edge_id);
        let ptr2 = AdjacencyPointer::logical(edge_id);
        let ptr3 = AdjacencyPointer::logical(EdgeId::new());

        assert_eq!(ptr1, ptr2);
        assert_ne!(ptr1, ptr3);
    }

    // EdgeAdjacencyChain tests
    #[test]
    fn test_chain_new() {
        let chain = EdgeAdjacencyChain::new();
        assert!(chain.is_first_outgoing());
        assert!(chain.is_last_outgoing());
        assert!(chain.is_first_incoming());
        assert!(chain.is_last_incoming());
    }

    #[test]
    fn test_chain_isolated() {
        let chain = EdgeAdjacencyChain::new();
        assert!(chain.is_isolated_outgoing());
        assert!(chain.is_isolated_incoming());
    }

    #[test]
    fn test_chain_setters() {
        let mut chain = EdgeAdjacencyChain::new();
        let ptr = AdjacencyPointer::logical(EdgeId::new());

        chain.set_next_outgoing(ptr);
        assert_eq!(chain.next_outgoing, ptr);

        chain.set_prev_outgoing(ptr);
        assert_eq!(chain.prev_outgoing, ptr);

        chain.set_next_incoming(ptr);
        assert_eq!(chain.next_incoming, ptr);

        chain.set_prev_incoming(ptr);
        assert_eq!(chain.prev_incoming, ptr);
    }

    // EntityAdjacencyHead tests
    #[test]
    fn test_head_new() {
        let head = EntityAdjacencyHead::new();
        assert!(!head.has_outgoing());
        assert!(!head.has_incoming());
        assert!(head.is_isolated());
    }

    #[test]
    fn test_head_degrees() {
        let mut head = EntityAdjacencyHead::new();
        head.outgoing_count = 3;
        head.incoming_count = 2;

        assert_eq!(head.out_degree(), 3);
        assert_eq!(head.in_degree(), 2);
        assert_eq!(head.degree(), 5);
        assert_eq!(head.total_edges(), 5);
    }

    // AdjacencyPointerManager tests
    #[test]
    fn test_manager_new() {
        let manager = AdjacencyPointerManager::new();
        assert_eq!(manager.entity_count(), 0);
    }

    #[test]
    fn test_manager_with_capacity() {
        let manager = AdjacencyPointerManager::with_capacity(100);
        assert_eq!(manager.entity_count(), 0);
    }

    #[test]
    fn test_manager_insert_single_edge() {
        let mut manager = AdjacencyPointerManager::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge_id = EdgeId::new();
        let pointer = AdjacencyPointer::logical(edge_id);

        let chain = manager.insert_edge(source, target, pointer);

        // First edge should have no prev pointers
        assert!(chain.is_first_outgoing());
        assert!(chain.is_first_incoming());
        assert!(chain.is_last_outgoing());
        assert!(chain.is_last_incoming());

        // Check heads
        assert_eq!(manager.first_outgoing(source), pointer);
        assert_eq!(manager.last_outgoing(source), pointer);
        assert_eq!(manager.first_incoming(target), pointer);
        assert_eq!(manager.last_incoming(target), pointer);
        assert_eq!(manager.outgoing_count(source), 1);
        assert_eq!(manager.incoming_count(target), 1);
    }

    #[test]
    fn test_manager_insert_multiple_edges_same_source() {
        let mut manager = AdjacencyPointerManager::new();
        let source = Uuid::new_v4();
        let target1 = Uuid::new_v4();
        let target2 = Uuid::new_v4();

        let edge_id1 = EdgeId::new();
        let edge_id2 = EdgeId::new();
        let ptr1 = AdjacencyPointer::logical(edge_id1);
        let ptr2 = AdjacencyPointer::logical(edge_id2);

        let chain1 = manager.insert_edge(source, target1, ptr1);
        let chain2 = manager.insert_edge(source, target2, ptr2);

        // First edge is first, no prev
        assert!(chain1.is_first_outgoing());
        // Second edge has prev pointing to first
        assert!(!chain2.is_first_outgoing());
        assert_eq!(chain2.prev_outgoing, ptr1);

        // Counts
        assert_eq!(manager.outgoing_count(source), 2);
        assert_eq!(manager.first_outgoing(source), ptr1);
        assert_eq!(manager.last_outgoing(source), ptr2);
    }

    #[test]
    fn test_manager_insert_multiple_edges_same_target() {
        let mut manager = AdjacencyPointerManager::new();
        let source1 = Uuid::new_v4();
        let source2 = Uuid::new_v4();
        let target = Uuid::new_v4();

        let edge_id1 = EdgeId::new();
        let edge_id2 = EdgeId::new();
        let ptr1 = AdjacencyPointer::logical(edge_id1);
        let ptr2 = AdjacencyPointer::logical(edge_id2);

        let chain1 = manager.insert_edge(source1, target, ptr1);
        let chain2 = manager.insert_edge(source2, target, ptr2);

        // First edge is first, no prev
        assert!(chain1.is_first_incoming());
        // Second edge has prev pointing to first
        assert!(!chain2.is_first_incoming());
        assert_eq!(chain2.prev_incoming, ptr1);

        // Counts
        assert_eq!(manager.incoming_count(target), 2);
        assert_eq!(manager.first_incoming(target), ptr1);
        assert_eq!(manager.last_incoming(target), ptr2);
    }

    #[test]
    fn test_manager_remove_only_edge() {
        let mut manager = AdjacencyPointerManager::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge_id = EdgeId::new();
        let pointer = AdjacencyPointer::logical(edge_id);

        let chain = manager.insert_edge(source, target, pointer);
        let updates = manager.remove_edge(source, target, &chain, pointer);

        // No updates needed for adjacent edges (there are none)
        assert!(updates.is_empty());

        // Counts should be 0
        assert_eq!(manager.outgoing_count(source), 0);
        assert_eq!(manager.incoming_count(target), 0);
        assert!(manager.first_outgoing(source).is_null());
        assert!(manager.first_incoming(target).is_null());
    }

    #[test]
    fn test_manager_remove_first_edge() {
        let mut manager = AdjacencyPointerManager::new();
        let source = Uuid::new_v4();
        let target1 = Uuid::new_v4();
        let target2 = Uuid::new_v4();

        let ptr1 = AdjacencyPointer::logical(EdgeId::new());
        let ptr2 = AdjacencyPointer::logical(EdgeId::new());

        let mut chain1 = manager.insert_edge(source, target1, ptr1);
        let _chain2 = manager.insert_edge(source, target2, ptr2);

        // Simulate that chain1's next was updated to point to chain2
        chain1.next_outgoing = ptr2;

        let updates = manager.remove_edge(source, target1, &chain1, ptr1);

        // Next edge (ptr2) should have its prev updated to null
        assert_eq!(updates.outgoing_prev_updates.len(), 1);
        assert_eq!(updates.outgoing_prev_updates[0], (ptr2, AdjacencyPointer::Null));

        // First pointer should now be ptr2
        assert_eq!(manager.first_outgoing(source), ptr2);
        assert_eq!(manager.outgoing_count(source), 1);
    }

    #[test]
    fn test_manager_remove_last_edge() {
        let mut manager = AdjacencyPointerManager::new();
        let source = Uuid::new_v4();
        let target1 = Uuid::new_v4();
        let target2 = Uuid::new_v4();

        let ptr1 = AdjacencyPointer::logical(EdgeId::new());
        let ptr2 = AdjacencyPointer::logical(EdgeId::new());

        let _chain1 = manager.insert_edge(source, target1, ptr1);
        let mut chain2 = manager.insert_edge(source, target2, ptr2);

        // Simulate that chain1's next points to chain2
        chain2.prev_outgoing = ptr1;

        let updates = manager.remove_edge(source, target2, &chain2, ptr2);

        // Previous edge (ptr1) should have its next updated to null
        assert_eq!(updates.outgoing_next_updates.len(), 1);
        assert_eq!(updates.outgoing_next_updates[0], (ptr1, AdjacencyPointer::Null));

        // Last pointer should now be ptr1
        assert_eq!(manager.last_outgoing(source), ptr1);
        assert_eq!(manager.outgoing_count(source), 1);
    }

    #[test]
    fn test_manager_remove_middle_edge() {
        let mut manager = AdjacencyPointerManager::new();
        let source = Uuid::new_v4();
        let target1 = Uuid::new_v4();
        let target2 = Uuid::new_v4();
        let target3 = Uuid::new_v4();

        let ptr1 = AdjacencyPointer::logical(EdgeId::new());
        let ptr2 = AdjacencyPointer::logical(EdgeId::new());
        let ptr3 = AdjacencyPointer::logical(EdgeId::new());

        let _chain1 = manager.insert_edge(source, target1, ptr1);
        let mut chain2 = manager.insert_edge(source, target2, ptr2);
        let _chain3 = manager.insert_edge(source, target3, ptr3);

        // Simulate proper chain linkage
        chain2.prev_outgoing = ptr1;
        chain2.next_outgoing = ptr3;

        let updates = manager.remove_edge(source, target2, &chain2, ptr2);

        // Previous edge should point to next, next should point to prev
        assert_eq!(updates.outgoing_next_updates.len(), 1);
        assert_eq!(updates.outgoing_next_updates[0], (ptr1, ptr3));
        assert_eq!(updates.outgoing_prev_updates.len(), 1);
        assert_eq!(updates.outgoing_prev_updates[0], (ptr3, ptr1));

        // First/last should be unchanged
        assert_eq!(manager.first_outgoing(source), ptr1);
        assert_eq!(manager.last_outgoing(source), ptr3);
        assert_eq!(manager.outgoing_count(source), 2);
    }

    #[test]
    fn test_manager_contains_entity() {
        let mut manager = AdjacencyPointerManager::new();
        let entity = Uuid::new_v4();

        assert!(!manager.contains_entity(entity));

        manager.get_or_create_head(entity);
        assert!(manager.contains_entity(entity));
    }

    #[test]
    fn test_manager_remove_entity() {
        let mut manager = AdjacencyPointerManager::new();
        let entity = Uuid::new_v4();

        manager.get_or_create_head(entity);
        assert!(manager.contains_entity(entity));

        let head = manager.remove_entity(entity);
        assert!(head.is_some());
        assert!(!manager.contains_entity(entity));
    }

    #[test]
    fn test_manager_clear() {
        let mut manager = AdjacencyPointerManager::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let pointer = AdjacencyPointer::logical(EdgeId::new());

        manager.insert_edge(source, target, pointer);
        assert_eq!(manager.entity_count(), 2);

        manager.clear();
        assert_eq!(manager.entity_count(), 0);
    }

    #[test]
    fn test_manager_validate_entity() {
        let mut manager = AdjacencyPointerManager::new();
        let entity = Uuid::new_v4();

        // Non-existent entity is valid
        assert!(manager.validate_entity(entity));

        // Empty entity is valid
        manager.get_or_create_head(entity);
        assert!(manager.validate_entity(entity));

        // After adding edge, should still be valid
        let target = Uuid::new_v4();
        let pointer = AdjacencyPointer::logical(EdgeId::new());
        manager.insert_edge(entity, target, pointer);
        assert!(manager.validate_entity(entity));
    }

    #[test]
    fn test_manager_debug() {
        let manager = AdjacencyPointerManager::new();
        let debug_str = format!("{:?}", manager);
        assert!(debug_str.contains("AdjacencyPointerManager"));
    }

    // AdjacencyPointerUpdates tests
    #[test]
    fn test_updates_new() {
        let updates = AdjacencyPointerUpdates::new();
        assert!(updates.is_empty());
        assert_eq!(updates.len(), 0);
    }

    #[test]
    fn test_updates_add() {
        let mut updates = AdjacencyPointerUpdates::new();
        let ptr1 = AdjacencyPointer::logical(EdgeId::new());
        let ptr2 = AdjacencyPointer::logical(EdgeId::new());

        updates.add_outgoing_next_update(ptr1, ptr2);
        updates.add_outgoing_prev_update(ptr1, ptr2);
        updates.add_incoming_next_update(ptr1, ptr2);
        updates.add_incoming_prev_update(ptr1, ptr2);

        assert!(!updates.is_empty());
        assert_eq!(updates.len(), 4);
    }

    #[test]
    fn test_updates_iter() {
        let mut updates = AdjacencyPointerUpdates::new();
        let ptr1 = AdjacencyPointer::logical(EdgeId::new());
        let ptr2 = AdjacencyPointer::logical(EdgeId::new());

        updates.add_outgoing_next_update(ptr1, ptr2);
        updates.add_incoming_prev_update(ptr1, ptr2);

        let items: Vec<_> = updates.iter().collect();
        assert_eq!(items.len(), 2);
    }
}
