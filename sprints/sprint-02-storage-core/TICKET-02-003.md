# TICKET-02-003: Edge Core Type

## Metadata
- **Sprint:** 02
- **Priority:** P0
- **Complexity:** S
- **Depends On:** TICKET-02-001, TICKET-02-002, TICKET-02-008
- **Blocks:** TICKET-02-005, TICKET-02-009

## Description
Define the `Edge` struct that represents a directional relationship between two entities. Edges are first-class citizens in ECSdb, enabling graph-like traversals while maintaining the ECS paradigm. Each edge has a type, optional metadata, and supports the same MVCC visibility as entities.

## Acceptance Criteria
- [x] Edge struct defined with source, target, and edge type
- [x] Edge supports optional JSONB metadata
- [x] Serde serialization/deserialization implemented
- [x] Edge supports MVCC visibility via xmin/xmax
- [x] EdgeType allows custom relationship types
- [x] Bidirectional edge lookup supported via separate indexes

## Technical Details

### Data Structures
```rust
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::id::EntityId;
use crate::jsonb::JsonbValue;
use crate::sequence::Sequence;

/// Type identifier for edges, enabling typed relationships
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EdgeType(pub String);

impl EdgeType {
    /// Creates a new edge type
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// Returns the edge type name
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for EdgeType {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for EdgeType {
    fn from(s: String) -> Self {
        Self(s)
    }
}

/// Represents a directional relationship between two entities
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    /// Source entity of the relationship
    pub source_id: EntityId,

    /// Target entity of the relationship
    pub target_id: EntityId,

    /// Type of the relationship
    pub edge_type: EdgeType,

    /// Sequence number for ordering
    pub sequence: Sequence,

    /// Optional metadata attached to this edge
    pub metadata: Option<JsonbValue>,

    /// Timestamp when the edge was created
    pub created_at: DateTime<Utc>,

    /// Timestamp when the edge was deleted (soft delete)
    pub deleted_at: Option<DateTime<Utc>>,

    /// Transaction ID that created this edge (MVCC)
    pub xmin: u64,

    /// Transaction ID that deleted this edge (MVCC)
    pub xmax: u64,
}

impl Edge {
    /// Creates a new edge between two entities
    pub fn new(
        source_id: EntityId,
        target_id: EntityId,
        edge_type: impl Into<EdgeType>,
        sequence: Sequence,
    ) -> Self {
        Self {
            source_id,
            target_id,
            edge_type: edge_type.into(),
            sequence,
            metadata: None,
            created_at: Utc::now(),
            deleted_at: None,
            xmin: 0,
            xmax: u64::MAX,
        }
    }

    /// Creates a new edge with metadata
    pub fn with_metadata(
        source_id: EntityId,
        target_id: EntityId,
        edge_type: impl Into<EdgeType>,
        sequence: Sequence,
        metadata: JsonbValue,
    ) -> Self {
        Self {
            source_id,
            target_id,
            edge_type: edge_type.into(),
            sequence,
            metadata: Some(metadata),
            created_at: Utc::now(),
            deleted_at: None,
            xmin: 0,
            xmax: u64::MAX,
        }
    }

    /// Returns the composite key for this edge (source, target, type)
    pub fn key(&self) -> EdgeKey {
        EdgeKey {
            source_id: self.source_id,
            target_id: self.target_id,
            edge_type: self.edge_type.clone(),
        }
    }

    /// Checks if this edge is visible to the given transaction
    pub fn is_visible_to(&self, txn_id: u64) -> bool {
        self.xmin <= txn_id && txn_id < self.xmax
    }

    /// Checks if this edge is currently active (not deleted)
    pub fn is_active(&self) -> bool {
        self.deleted_at.is_none()
    }

    /// Marks the edge as deleted
    pub fn mark_deleted(&mut self, deleted_at: DateTime<Utc>) {
        self.deleted_at = Some(deleted_at);
    }

    /// Sets the MVCC transaction bounds
    pub fn set_mvcc_bounds(&mut self, xmin: u64, xmax: u64) {
        self.xmin = xmin;
        self.xmax = xmax;
    }

    /// Returns the reverse of this edge (swapped source and target)
    pub fn reverse(&self) -> Edge {
        Edge {
            source_id: self.target_id,
            target_id: self.source_id,
            edge_type: self.edge_type.clone(),
            sequence: self.sequence,
            metadata: self.metadata.clone(),
            created_at: self.created_at,
            deleted_at: self.deleted_at,
            xmin: self.xmin,
            xmax: self.xmax,
        }
    }
}

/// Composite key for edge lookups
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EdgeKey {
    pub source_id: EntityId,
    pub target_id: EntityId,
    pub edge_type: EdgeType,
}

impl EdgeKey {
    /// Creates a new edge key
    pub fn new(source_id: EntityId, target_id: EntityId, edge_type: impl Into<EdgeType>) -> Self {
        Self {
            source_id,
            target_id,
            edge_type: edge_type.into(),
        }
    }
}

/// Query specification for edge lookups
#[derive(Debug, Clone)]
pub struct EdgeQuery {
    /// Filter by source entity
    pub source_id: Option<EntityId>,

    /// Filter by target entity
    pub target_id: Option<EntityId>,

    /// Filter by edge type
    pub edge_type: Option<EdgeType>,

    /// Maximum number of results
    pub limit: Option<usize>,
}

impl EdgeQuery {
    /// Creates a query for all outgoing edges from an entity
    pub fn outgoing(source_id: EntityId) -> Self {
        Self {
            source_id: Some(source_id),
            target_id: None,
            edge_type: None,
            limit: None,
        }
    }

    /// Creates a query for all incoming edges to an entity
    pub fn incoming(target_id: EntityId) -> Self {
        Self {
            source_id: None,
            target_id: Some(target_id),
            edge_type: None,
            limit: None,
        }
    }

    /// Creates a query for edges of a specific type from an entity
    pub fn outgoing_of_type(source_id: EntityId, edge_type: impl Into<EdgeType>) -> Self {
        Self {
            source_id: Some(source_id),
            target_id: None,
            edge_type: Some(edge_type.into()),
            limit: None,
        }
    }

    /// Sets the maximum number of results
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }
}
```

### Implementation Notes
- Edges are stored in both forward and reverse indexes for efficient bidirectional lookup
- EdgeType uses String for flexibility; consider interning for performance
- Metadata allows arbitrary JSONB properties on relationships
- EdgeQuery enables efficient index-based lookups
- MVCC support allows consistent reads across transactions

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/edge.rs` | Create | Edge, EdgeType, EdgeKey, and EdgeQuery definitions |
| `ecsdb-storage/src/lib.rs` | Modify | Export edge module |

## Testing Requirements
- [x] Unit test: Edge creation with and without metadata
- [x] Unit test: Edge key generation
- [x] Unit test: Edge reversal
- [x] Unit test: MVCC visibility checks
- [x] Unit test: EdgeQuery construction
- [x] Unit test: Serialization round-trip

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass (40 tests)
- [x] Documentation added for all public items
- [x] Edge integrates with EntityId from TICKET-02-002
- [x] Edge integrates with serde_json::Value for metadata (JsonbValue is placeholder)
