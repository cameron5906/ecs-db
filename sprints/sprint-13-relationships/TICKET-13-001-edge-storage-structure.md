# TICKET-13-001: Edge Storage Structure

## Metadata
- **Sprint:** 13
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-01-001
- **Blocks:** TICKET-13-002, TICKET-13-003, TICKET-13-004, TICKET-13-005, TICKET-13-006

## Description
Define the core data structures for storing edges (relationships) between entities in ECSdb. Edges represent directed connections between entities, optionally typed with a relationship name and carrying arbitrary payload data. The storage structure must support efficient traversal in both directions (forward and reverse) and integrate with the existing entity storage system.

## Acceptance Criteria
- [ ] `Edge` struct defined with source, target, relationship type, and payload
- [ ] `EdgeId` type for unique edge identification
- [ ] `RelationshipType` for categorizing edges
- [ ] Serialization/deserialization for persistent storage
- [ ] Edge metadata (created_at, version) for MVCC compatibility
- [ ] Support for weighted edges via payload
- [ ] Efficient memory layout for cache-friendly access

## Technical Details

### Data Structures
```rust
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Unique identifier for an edge
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EdgeId(pub Uuid);

impl EdgeId {
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    pub fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    pub fn as_bytes(&self) -> &[u8; 16] {
        self.0.as_bytes()
    }
}

impl Default for EdgeId {
    fn default() -> Self {
        Self::new()
    }
}

/// Type of relationship between entities
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RelationshipType {
    /// Name of the relationship (e.g., "parent_of", "owns", "follows")
    pub name: String,
    /// Whether this relationship type is directional
    pub directional: bool,
}

impl RelationshipType {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            directional: true,
        }
    }

    pub fn bidirectional(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            directional: false,
        }
    }
}

/// Edge version for MVCC
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EdgeVersion(pub u64);

impl EdgeVersion {
    pub const INITIAL: EdgeVersion = EdgeVersion(1);

    pub fn next(self) -> EdgeVersion {
        EdgeVersion(self.0 + 1)
    }
}

/// Metadata associated with an edge
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeMetadata {
    /// When this edge was created
    pub created_at: DateTime<Utc>,
    /// When this edge was last modified
    pub modified_at: DateTime<Utc>,
    /// Current version for MVCC
    pub version: EdgeVersion,
    /// Transaction ID that created this version
    pub created_by_txn: u64,
    /// Whether this edge is marked as deleted (tombstone)
    pub deleted: bool,
}

impl EdgeMetadata {
    pub fn new(txn_id: u64) -> Self {
        let now = Utc::now();
        Self {
            created_at: now,
            modified_at: now,
            version: EdgeVersion::INITIAL,
            created_by_txn: txn_id,
            deleted: false,
        }
    }

    pub fn mark_deleted(&mut self, txn_id: u64) {
        self.modified_at = Utc::now();
        self.version = self.version.next();
        self.created_by_txn = txn_id;
        self.deleted = true;
    }
}

/// A directed edge between two entities
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Edge {
    /// Unique identifier for this edge
    pub id: EdgeId,
    /// Source entity (the "from" node)
    pub source: Uuid,
    /// Target entity (the "to" node)
    pub target: Uuid,
    /// Type of relationship
    pub relationship_type: RelationshipType,
    /// Optional payload data (weights, properties, etc.)
    pub payload: Option<Vec<u8>>,
    /// Edge metadata for versioning
    pub metadata: EdgeMetadata,
}

impl Edge {
    pub fn new(
        source: Uuid,
        target: Uuid,
        relationship_type: RelationshipType,
        txn_id: u64,
    ) -> Self {
        Self {
            id: EdgeId::new(),
            source,
            target,
            relationship_type,
            payload: None,
            metadata: EdgeMetadata::new(txn_id),
        }
    }

    pub fn with_payload(mut self, payload: Vec<u8>) -> Self {
        self.payload = Some(payload);
        self
    }

    pub fn with_id(mut self, id: EdgeId) -> Self {
        self.id = id;
        self
    }

    /// Check if this edge connects the given entities (in either direction)
    pub fn connects(&self, a: Uuid, b: Uuid) -> bool {
        (self.source == a && self.target == b) || (self.source == b && self.target == a)
    }

    /// Check if this edge is outgoing from the given entity
    pub fn is_outgoing_from(&self, entity: Uuid) -> bool {
        self.source == entity
    }

    /// Check if this edge is incoming to the given entity
    pub fn is_incoming_to(&self, entity: Uuid) -> bool {
        self.target == entity
    }

    /// Get the other entity in this edge
    pub fn other(&self, entity: Uuid) -> Option<Uuid> {
        if self.source == entity {
            Some(self.target)
        } else if self.target == entity {
            Some(self.source)
        } else {
            None
        }
    }

    /// Serialize the edge for storage
    pub fn to_bytes(&self) -> Result<Vec<u8>, EdgeStorageError> {
        bincode::serialize(self).map_err(|e| EdgeStorageError::SerializationFailed(e.to_string()))
    }

    /// Deserialize an edge from storage
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, EdgeStorageError> {
        bincode::deserialize(bytes)
            .map_err(|e| EdgeStorageError::DeserializationFailed(e.to_string()))
    }
}

/// Compact edge representation for index storage
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EdgeRef {
    pub edge_id: EdgeId,
    pub source: Uuid,
    pub target: Uuid,
}

impl EdgeRef {
    pub fn from_edge(edge: &Edge) -> Self {
        Self {
            edge_id: edge.id,
            source: edge.source,
            target: edge.target,
        }
    }
}

/// Errors related to edge storage operations
#[derive(Debug, Clone, thiserror::Error)]
pub enum EdgeStorageError {
    #[error("Edge not found: {0}")]
    NotFound(EdgeId),

    #[error("Edge already exists: {0:?}")]
    AlreadyExists(EdgeId),

    #[error("Self-loop not allowed for entity: {0}")]
    SelfLoopNotAllowed(Uuid),

    #[error("Serialization failed: {0}")]
    SerializationFailed(String),

    #[error("Deserialization failed: {0}")]
    DeserializationFailed(String),

    #[error("Invalid relationship type: {0}")]
    InvalidRelationshipType(String),

    #[error("Storage I/O error: {0}")]
    IoError(String),
}
```

### Implementation Notes
- EdgeId uses UUIDv7 for time-ordered identifiers enabling efficient range scans
- Edge struct is designed to be compact while maintaining all necessary metadata
- Payload is optional and stored as raw bytes to support arbitrary data types
- EdgeRef provides a lightweight reference for index structures
- The deleted flag enables soft deletes for MVCC tombstones
- bincode is used for efficient binary serialization

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/edge/mod.rs` | Create | Module root with exports |
| `ecsdb-core/src/edge/types.rs` | Create | Edge, EdgeId, RelationshipType structs |
| `ecsdb-core/src/edge/error.rs` | Create | EdgeStorageError enum |
| `ecsdb-core/src/lib.rs` | Modify | Add edge module export |

## Testing Requirements
- [ ] Unit tests for Edge construction and methods
- [ ] Unit tests for EdgeId generation and comparison
- [ ] Unit tests for RelationshipType equality
- [ ] Unit tests for serialization round-trip
- [ ] Unit tests for EdgeRef creation
- [ ] Property tests for edge connectivity checks
- [ ] Benchmark for serialization/deserialization

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
