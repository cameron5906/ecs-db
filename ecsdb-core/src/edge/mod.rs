//! Edge types for entity relationships.
//!
//! This module provides the data structures for storing edges (relationships)
//! between entities in ECSdb. Edges are directed connections that can carry
//! optional payload data and integrate with the MVCC system.
//!
//! # Overview
//!
//! Edges represent relationships between entities in the ECS graph. Each edge:
//! - Has a unique [`EdgeId`] (UUIDv7 for time-ordering)
//! - Connects a source entity to a target entity
//! - Has a [`RelationshipType`] (e.g., "parent_of", "owns")
//! - Can carry optional payload data (weights, properties)
//! - Has [`EdgeMetadata`] for MVCC versioning
//!
//! # Example
//!
//! ```
//! use ecsdb_core::edge::{Edge, RelationshipType, EdgeRef};
//! use uuid::Uuid;
//!
//! // Create a relationship between two entities
//! let parent = Uuid::new_v4();
//! let child = Uuid::new_v4();
//! let rel_type = RelationshipType::new("parent_of");
//!
//! let edge = Edge::new(parent, child, rel_type, 1);
//!
//! // Check connectivity
//! assert!(edge.is_outgoing_from(parent));
//! assert!(edge.is_incoming_to(child));
//! assert_eq!(edge.other(parent), Some(child));
//!
//! // Create a compact reference for indexes
//! let edge_ref = EdgeRef::from_edge(&edge);
//! ```
//!
//! # Serialization
//!
//! Edges are serialized using bincode for efficient binary storage:
//!
//! ```
//! use ecsdb_core::edge::{Edge, RelationshipType};
//! use uuid::Uuid;
//!
//! let edge = Edge::new(
//!     Uuid::new_v4(),
//!     Uuid::new_v4(),
//!     RelationshipType::new("owns"),
//!     1,
//! );
//!
//! // Serialize for storage
//! let bytes = edge.to_bytes().unwrap();
//!
//! // Deserialize from storage
//! let restored = Edge::from_bytes(&bytes).unwrap();
//! ```

mod adjacency_pointer;
pub mod cache;
mod error;
mod forward_index;
pub mod locality;
mod manager;
pub mod mvcc;
mod operations;
mod reverse_index;
mod store;
mod traversal;
mod types;

pub use adjacency_pointer::{
    AdjacencyPointer, AdjacencyPointerManager, AdjacencyPointerUpdates, EdgeAdjacencyChain,
    EntityAdjacencyHead,
};
pub use error::{EdgeResult, EdgeStorageError};
pub use forward_index::{
    ForwardAdjacencyIndex, ForwardAdjacencyList, ForwardEdgeEntry, OutgoingEdgeIterator,
};
pub use manager::{
    AsyncRelationshipManager, AsyncRelationshipResult, RelationshipDirection, RelationshipFilter,
    RelationshipManager, RelationshipManagerExt, RelationshipResult, RelationshipStats,
};
pub use operations::{
    BatchOperationSummary, CreateEdgeRequest, EdgeOperationResult, EdgeQueryOptions,
    UpdateEdgeRequest,
};
pub use reverse_index::{
    IncomingEdgeIterator, ReverseAdjacencyIndex, ReverseAdjacencyList, ReverseEdgeEntry,
};
pub use store::{EdgeStore, EdgeStoreConfig, EntityValidator};
pub use traversal::{
    CollectingVisitor, FilteringVisitor, FindEntityVisitor, GraphTraversal, TraversalConfig,
    TraversalNode, TraversalResult, TraversalVisitor,
};
pub use types::{Edge, EdgeId, EdgeMetadata, EdgeRef, EdgeVersion, RelationshipType};
pub use cache::{
    AdjacencyCache, CachedAdjacency, CachedAdjacencyLookup, CacheConfig, CacheStats,
    CacheStatsSnapshot,
};

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn test_module_exports() {
        let id = EdgeId::new();
        let rel = RelationshipType::new("test");
        let ver = EdgeVersion::INITIAL;
        let meta = EdgeMetadata::new(1);
        let edge = Edge::new(Uuid::new_v4(), Uuid::new_v4(), rel, 1);
        let edge_ref = EdgeRef::from_edge(&edge);

        assert!(id.as_uuid().get_version() == Some(uuid::Version::SortRand));
        assert!(ver.as_u64() == 1);
        assert!(!meta.is_deleted());
        assert!(!edge.is_deleted());
        assert_eq!(edge_ref.edge_id, edge.id);
    }
}
