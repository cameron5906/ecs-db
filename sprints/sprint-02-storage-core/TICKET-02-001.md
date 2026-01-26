# TICKET-02-001: Entity Core Type

## Metadata
- **Sprint:** 02
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-02-002, TICKET-02-006, TICKET-02-008
- **Blocks:** TICKET-02-003, TICKET-02-005, TICKET-03-001

## Description
Define the core `Entity` struct that represents a single entity in the ECS database. An entity is the fundamental unit of storage, identified by a unique `EntityId`, and can have components attached to it. The entity struct tracks ownership, lifecycle state, temporal metadata, and MVCC visibility through xmin/xmax fields.

## Acceptance Criteria
- [x] Entity struct defined with all required fields
- [x] EntityState enum defined (Active, Deleted, Tombstone)
- [x] Serde serialization/deserialization implemented
- [x] Entity supports MVCC visibility checks via xmin/xmax
- [x] Personal entity flag properly handled
- [x] Created/deleted timestamps use proper temporal types
- [x] Unit tests cover all entity states and transitions

## Technical Details

### Data Structures
```rust
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::id::EntityId;
use crate::sequence::Sequence;

/// Represents the lifecycle state of an entity
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityState {
    /// Entity is active and visible
    Active,
    /// Entity has been soft-deleted (can be restored)
    Deleted,
    /// Entity is a tombstone marker (fully removed, retained for replication)
    Tombstone,
}

impl Default for EntityState {
    fn default() -> Self {
        EntityState::Active
    }
}

/// Core entity type representing a single entity in the ECS database
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entity {
    /// Unique identifier for this entity
    pub id: EntityId,

    /// Monotonically increasing sequence number for ordering
    pub sequence: Sequence,

    /// Current lifecycle state
    pub state: EntityState,

    /// ID of the owner entity (for hierarchical ownership)
    /// None indicates a root-level entity
    pub owner_id: Option<EntityId>,

    /// ID of the entity that created this entity
    pub created_by: Option<EntityId>,

    /// Timestamp when the entity was created
    pub created_at: DateTime<Utc>,

    /// Timestamp when the entity was deleted (if applicable)
    pub deleted_at: Option<DateTime<Utc>>,

    /// Whether this entity belongs to a single user's personal space
    pub is_personal: bool,

    /// Transaction ID that created this version (MVCC)
    pub xmin: u64,

    /// Transaction ID that deleted/superseded this version (MVCC)
    /// u64::MAX indicates the version is still current
    pub xmax: u64,
}

impl Entity {
    /// Creates a new active entity with the given ID
    pub fn new(id: EntityId, sequence: Sequence, created_by: Option<EntityId>) -> Self {
        Self {
            id,
            sequence,
            state: EntityState::Active,
            owner_id: None,
            created_by,
            created_at: Utc::now(),
            deleted_at: None,
            is_personal: false,
            xmin: 0,
            xmax: u64::MAX,
        }
    }

    /// Creates a new personal entity
    pub fn new_personal(id: EntityId, sequence: Sequence, owner_id: EntityId) -> Self {
        Self {
            id,
            sequence,
            state: EntityState::Active,
            owner_id: Some(owner_id),
            created_by: Some(owner_id),
            created_at: Utc::now(),
            deleted_at: None,
            is_personal: true,
            xmin: 0,
            xmax: u64::MAX,
        }
    }

    /// Checks if this entity version is visible to the given transaction
    pub fn is_visible_to(&self, txn_id: u64) -> bool {
        self.xmin <= txn_id && txn_id < self.xmax
    }

    /// Checks if this entity is currently active
    pub fn is_active(&self) -> bool {
        self.state == EntityState::Active
    }

    /// Marks the entity as deleted
    pub fn mark_deleted(&mut self, deleted_at: DateTime<Utc>) {
        self.state = EntityState::Deleted;
        self.deleted_at = Some(deleted_at);
    }

    /// Marks the entity as a tombstone
    pub fn mark_tombstone(&mut self) {
        self.state = EntityState::Tombstone;
    }

    /// Sets the MVCC transaction bounds
    pub fn set_mvcc_bounds(&mut self, xmin: u64, xmax: u64) {
        self.xmin = xmin;
        self.xmax = xmax;
    }
}
```

### Implementation Notes
- `xmin` and `xmax` follow PostgreSQL's MVCC model
- `xmax = u64::MAX` indicates the row is currently visible (not yet deleted)
- Sequence numbers are separate from transaction IDs for ordering within a transaction
- `owner_id` enables hierarchical ownership for multi-tenant scenarios
- `is_personal` flag allows optimizations for single-user data

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/entity.rs` | Create | Entity and EntityState definitions |
| `ecsdb-storage/src/lib.rs` | Modify | Export entity module |

## Testing Requirements
- [x] Unit test: Entity creation with default values
- [x] Unit test: Personal entity creation
- [x] Unit test: MVCC visibility checks
- [x] Unit test: State transitions (Active -> Deleted -> Tombstone)
- [x] Unit test: Serialization round-trip with serde_json
- [ ] Unit test: Serialization round-trip with bincode - deferred, bincode not in deps

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass
- [x] Documentation added for all public items
- [x] Entity integrates with EntityId from TICKET-02-002
- [x] Entity integrates with Sequence from TICKET-02-006
