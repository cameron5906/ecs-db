//! Entity type and state management.
//!
//! This module defines the core `Entity` struct representing a single entity
//! in the ECS database. An entity is the fundamental unit of storage, identified
//! by a unique `EntityId`, and can have components attached to it.
//!
//! The entity struct tracks ownership, lifecycle state, temporal metadata,
//! and MVCC visibility through xmin/xmax fields.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::id::EntityId;
use crate::sequence::Sequence;

/// Represents the lifecycle state of an entity.
///
/// Entities progress through states as they are modified:
/// - `Active`: Normal operational state
/// - `Deleted`: Soft-deleted, can be restored
/// - `Tombstone`: Fully removed, retained only for replication
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityState {
    /// Entity is active and visible
    #[default]
    Active,
    /// Entity has been soft-deleted (can be restored)
    Deleted,
    /// Entity is a tombstone marker (fully removed, retained for replication)
    Tombstone,
}

impl std::fmt::Display for EntityState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EntityState::Active => write!(f, "active"),
            EntityState::Deleted => write!(f, "deleted"),
            EntityState::Tombstone => write!(f, "tombstone"),
        }
    }
}

/// Core entity type representing a single entity in the ECS database.
///
/// An entity is the fundamental unit of storage, identified by a unique
/// [`EntityId`], and can have components attached to it. The entity tracks:
///
/// - **Identity**: Unique ID and sequence number for ordering
/// - **Lifecycle**: Creation and deletion timestamps, state transitions
/// - **Ownership**: Owner entity and creator references
/// - **MVCC**: Transaction visibility bounds (xmin/xmax)
///
/// # MVCC Visibility
///
/// The `xmin` and `xmax` fields implement PostgreSQL-style MVCC:
/// - `xmin`: Transaction ID that created this version
/// - `xmax`: Transaction ID that deleted/superseded this version
/// - An entity is visible to transaction T if `xmin <= T < xmax`
/// - `xmax = u64::MAX` indicates the version is still current
///
/// # Example
///
/// ```
/// use ecsdb_storage::id::{EntityId, EntityType};
/// use ecsdb_storage::sequence::Sequence;
/// use ecsdb_storage::entity::{Entity, EntityState};
///
/// // Create a new entity
/// let id = EntityId::new(EntityType::Entity, 0);
/// let mut entity = Entity::new(id, Sequence::one(), None);
///
/// assert!(entity.is_active());
/// assert!(entity.is_visible_to(1));
///
/// // Mark as deleted
/// entity.mark_deleted(chrono::Utc::now());
/// assert!(!entity.is_active());
/// assert_eq!(entity.state, EntityState::Deleted);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entity {
    /// Unique identifier for this entity
    pub id: EntityId,

    /// Monotonically increasing sequence number for ordering
    pub sequence: Sequence,

    /// Current lifecycle state
    pub state: EntityState,

    /// ID of the owner entity (for hierarchical ownership).
    /// `None` indicates a root-level entity.
    pub owner_id: Option<EntityId>,

    /// ID of the entity that created this entity
    pub created_by: Option<EntityId>,

    /// Timestamp when the entity was created
    pub created_at: DateTime<Utc>,

    /// Timestamp when the entity was deleted (if applicable)
    pub deleted_at: Option<DateTime<Utc>>,

    /// Whether this entity belongs to a single user's personal space.
    /// Personal entities can have optimized storage and access patterns.
    pub is_personal: bool,

    /// Transaction ID that created this version (MVCC).
    /// This marks the lower bound of visibility.
    pub xmin: u64,

    /// Transaction ID that deleted/superseded this version (MVCC).
    /// `u64::MAX` indicates the version is still current.
    pub xmax: u64,
}

impl Entity {
    /// Creates a new active entity with the given ID.
    ///
    /// The entity starts in the `Active` state with default MVCC bounds
    /// (`xmin = 0`, `xmax = u64::MAX`).
    ///
    /// # Arguments
    ///
    /// * `id` - Unique identifier for the entity
    /// * `sequence` - Sequence number for ordering
    /// * `created_by` - Optional ID of the creating entity
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_storage::id::{EntityId, EntityType};
    /// use ecsdb_storage::sequence::Sequence;
    /// use ecsdb_storage::entity::Entity;
    ///
    /// let id = EntityId::new(EntityType::Entity, 0);
    /// let entity = Entity::new(id, Sequence::one(), None);
    ///
    /// assert!(entity.is_active());
    /// assert!(!entity.is_personal);
    /// ```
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

    /// Creates a new personal entity owned by the specified entity.
    ///
    /// Personal entities have `is_personal = true` and are automatically
    /// owned by and created by the specified owner.
    ///
    /// # Arguments
    ///
    /// * `id` - Unique identifier for the entity
    /// * `sequence` - Sequence number for ordering
    /// * `owner_id` - ID of the owning entity
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_storage::id::{EntityId, EntityType};
    /// use ecsdb_storage::sequence::Sequence;
    /// use ecsdb_storage::entity::Entity;
    ///
    /// let owner_id = EntityId::new(EntityType::User, 0);
    /// let id = EntityId::new(EntityType::Entity, 0);
    /// let entity = Entity::new_personal(id, Sequence::one(), owner_id);
    ///
    /// assert!(entity.is_personal);
    /// assert_eq!(entity.owner_id, Some(owner_id));
    /// assert_eq!(entity.created_by, Some(owner_id));
    /// ```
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

    /// Creates an entity with a specific timestamp.
    ///
    /// This is primarily useful for testing and data migration.
    ///
    /// # Arguments
    ///
    /// * `id` - Unique identifier for the entity
    /// * `sequence` - Sequence number for ordering
    /// * `created_by` - Optional ID of the creating entity
    /// * `created_at` - Specific creation timestamp
    pub fn with_timestamp(
        id: EntityId,
        sequence: Sequence,
        created_by: Option<EntityId>,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id,
            sequence,
            state: EntityState::Active,
            owner_id: None,
            created_by,
            created_at,
            deleted_at: None,
            is_personal: false,
            xmin: 0,
            xmax: u64::MAX,
        }
    }

    /// Checks if this entity version is visible to the given transaction.
    ///
    /// Implements PostgreSQL-style MVCC visibility:
    /// - An entity is visible if `xmin <= txn_id < xmax`
    /// - `xmax = u64::MAX` means the entity is still current
    ///
    /// # Arguments
    ///
    /// * `txn_id` - Transaction ID to check visibility against
    ///
    /// # Returns
    ///
    /// `true` if the entity is visible to the transaction, `false` otherwise.
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_storage::id::{EntityId, EntityType};
    /// use ecsdb_storage::sequence::Sequence;
    /// use ecsdb_storage::entity::Entity;
    ///
    /// let id = EntityId::new(EntityType::Entity, 0);
    /// let mut entity = Entity::new(id, Sequence::one(), None);
    ///
    /// // Set MVCC bounds: visible from txn 5 to txn 10
    /// entity.set_mvcc_bounds(5, 10);
    ///
    /// assert!(!entity.is_visible_to(4));  // Before xmin
    /// assert!(entity.is_visible_to(5));   // At xmin
    /// assert!(entity.is_visible_to(7));   // Between bounds
    /// assert!(!entity.is_visible_to(10)); // At xmax
    /// assert!(!entity.is_visible_to(15)); // After xmax
    /// ```
    pub fn is_visible_to(&self, txn_id: u64) -> bool {
        self.xmin <= txn_id && txn_id < self.xmax
    }

    /// Checks if this entity is currently active.
    ///
    /// # Returns
    ///
    /// `true` if the entity state is `Active`, `false` otherwise.
    pub fn is_active(&self) -> bool {
        self.state == EntityState::Active
    }

    /// Checks if this entity has been deleted (soft or hard).
    ///
    /// # Returns
    ///
    /// `true` if the entity state is `Deleted` or `Tombstone`, `false` otherwise.
    pub fn is_deleted(&self) -> bool {
        matches!(self.state, EntityState::Deleted | EntityState::Tombstone)
    }

    /// Checks if this entity is a tombstone.
    ///
    /// # Returns
    ///
    /// `true` if the entity state is `Tombstone`, `false` otherwise.
    pub fn is_tombstone(&self) -> bool {
        self.state == EntityState::Tombstone
    }

    /// Marks the entity as deleted (soft delete).
    ///
    /// Sets the state to `Deleted` and records the deletion timestamp.
    /// The entity can potentially be restored from this state.
    ///
    /// # Arguments
    ///
    /// * `deleted_at` - Timestamp of the deletion
    pub fn mark_deleted(&mut self, deleted_at: DateTime<Utc>) {
        self.state = EntityState::Deleted;
        self.deleted_at = Some(deleted_at);
    }

    /// Marks the entity as a tombstone (hard delete).
    ///
    /// Sets the state to `Tombstone`. Tombstones are retained only for
    /// replication purposes and cannot be restored.
    pub fn mark_tombstone(&mut self) {
        self.state = EntityState::Tombstone;
    }

    /// Restores a deleted entity to active state.
    ///
    /// Clears the deletion timestamp and sets the state back to `Active`.
    /// This only works for soft-deleted entities, not tombstones.
    ///
    /// # Returns
    ///
    /// `true` if the entity was restored, `false` if it was a tombstone.
    pub fn restore(&mut self) -> bool {
        if self.state == EntityState::Tombstone {
            return false;
        }
        self.state = EntityState::Active;
        self.deleted_at = None;
        true
    }

    /// Sets the MVCC transaction bounds.
    ///
    /// # Arguments
    ///
    /// * `xmin` - Transaction ID that created this version
    /// * `xmax` - Transaction ID that deleted this version (u64::MAX if current)
    pub fn set_mvcc_bounds(&mut self, xmin: u64, xmax: u64) {
        self.xmin = xmin;
        self.xmax = xmax;
    }

    /// Sets the owner of this entity.
    ///
    /// # Arguments
    ///
    /// * `owner_id` - ID of the new owner entity
    pub fn set_owner(&mut self, owner_id: Option<EntityId>) {
        self.owner_id = owner_id;
    }

    /// Checks if this entity is owned by the given entity.
    ///
    /// # Arguments
    ///
    /// * `entity_id` - ID to check ownership against
    ///
    /// # Returns
    ///
    /// `true` if this entity is owned by the specified entity.
    pub fn is_owned_by(&self, entity_id: EntityId) -> bool {
        self.owner_id == Some(entity_id)
    }

    /// Returns `true` if this is a root-level entity (no owner).
    pub fn is_root(&self) -> bool {
        self.owner_id.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::EntityType;

    fn make_entity_id() -> EntityId {
        EntityId::new(EntityType::Entity, 0)
    }

    fn make_user_id() -> EntityId {
        EntityId::new(EntityType::User, 0)
    }

    #[test]
    fn test_entity_state_default() {
        let state = EntityState::default();
        assert_eq!(state, EntityState::Active);
    }

    #[test]
    fn test_entity_state_display() {
        assert_eq!(EntityState::Active.to_string(), "active");
        assert_eq!(EntityState::Deleted.to_string(), "deleted");
        assert_eq!(EntityState::Tombstone.to_string(), "tombstone");
    }

    #[test]
    fn test_entity_creation_with_default_values() {
        let id = make_entity_id();
        let entity = Entity::new(id, Sequence::one(), None);

        assert_eq!(entity.id, id);
        assert_eq!(entity.sequence, Sequence::one());
        assert_eq!(entity.state, EntityState::Active);
        assert_eq!(entity.owner_id, None);
        assert_eq!(entity.created_by, None);
        assert_eq!(entity.deleted_at, None);
        assert!(!entity.is_personal);
        assert_eq!(entity.xmin, 0);
        assert_eq!(entity.xmax, u64::MAX);
        assert!(entity.is_active());
        assert!(!entity.is_deleted());
        assert!(entity.is_root());
    }

    #[test]
    fn test_entity_creation_with_created_by() {
        let id = make_entity_id();
        let creator_id = make_user_id();
        let entity = Entity::new(id, Sequence::one(), Some(creator_id));

        assert_eq!(entity.created_by, Some(creator_id));
    }

    #[test]
    fn test_personal_entity_creation() {
        let id = make_entity_id();
        let owner_id = make_user_id();
        let entity = Entity::new_personal(id, Sequence::one(), owner_id);

        assert_eq!(entity.id, id);
        assert_eq!(entity.sequence, Sequence::one());
        assert_eq!(entity.state, EntityState::Active);
        assert_eq!(entity.owner_id, Some(owner_id));
        assert_eq!(entity.created_by, Some(owner_id));
        assert!(entity.is_personal);
        assert!(!entity.is_root());
        assert!(entity.is_owned_by(owner_id));
    }

    #[test]
    fn test_entity_with_timestamp() {
        let id = make_entity_id();
        let timestamp = DateTime::parse_from_rfc3339("2024-01-15T10:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let entity = Entity::with_timestamp(id, Sequence::one(), None, timestamp);

        assert_eq!(entity.created_at, timestamp);
    }

    #[test]
    fn test_mvcc_visibility_default_bounds() {
        let id = make_entity_id();
        let entity = Entity::new(id, Sequence::one(), None);

        // With default bounds (xmin=0, xmax=MAX), visible to all transactions
        assert!(entity.is_visible_to(0));
        assert!(entity.is_visible_to(1));
        assert!(entity.is_visible_to(100));
        assert!(entity.is_visible_to(u64::MAX - 1));
        // Not visible at xmax
        assert!(!entity.is_visible_to(u64::MAX));
    }

    #[test]
    fn test_mvcc_visibility_custom_bounds() {
        let id = make_entity_id();
        let mut entity = Entity::new(id, Sequence::one(), None);
        entity.set_mvcc_bounds(5, 10);

        // Before xmin
        assert!(!entity.is_visible_to(0));
        assert!(!entity.is_visible_to(4));

        // At and after xmin
        assert!(entity.is_visible_to(5));
        assert!(entity.is_visible_to(6));
        assert!(entity.is_visible_to(9));

        // At and after xmax
        assert!(!entity.is_visible_to(10));
        assert!(!entity.is_visible_to(100));
    }

    #[test]
    fn test_mvcc_visibility_zero_range() {
        let id = make_entity_id();
        let mut entity = Entity::new(id, Sequence::one(), None);
        entity.set_mvcc_bounds(5, 5);

        // With equal bounds, never visible
        assert!(!entity.is_visible_to(4));
        assert!(!entity.is_visible_to(5));
        assert!(!entity.is_visible_to(6));
    }

    #[test]
    fn test_state_transition_active_to_deleted() {
        let id = make_entity_id();
        let mut entity = Entity::new(id, Sequence::one(), None);

        assert!(entity.is_active());
        assert!(!entity.is_deleted());
        assert_eq!(entity.deleted_at, None);

        let deleted_time = Utc::now();
        entity.mark_deleted(deleted_time);

        assert!(!entity.is_active());
        assert!(entity.is_deleted());
        assert!(!entity.is_tombstone());
        assert_eq!(entity.state, EntityState::Deleted);
        assert_eq!(entity.deleted_at, Some(deleted_time));
    }

    #[test]
    fn test_state_transition_deleted_to_tombstone() {
        let id = make_entity_id();
        let mut entity = Entity::new(id, Sequence::one(), None);

        entity.mark_deleted(Utc::now());
        entity.mark_tombstone();

        assert!(!entity.is_active());
        assert!(entity.is_deleted());
        assert!(entity.is_tombstone());
        assert_eq!(entity.state, EntityState::Tombstone);
    }

    #[test]
    fn test_state_transition_active_to_tombstone() {
        let id = make_entity_id();
        let mut entity = Entity::new(id, Sequence::one(), None);

        // Direct transition from active to tombstone
        entity.mark_tombstone();

        assert!(!entity.is_active());
        assert!(entity.is_tombstone());
        assert_eq!(entity.state, EntityState::Tombstone);
    }

    #[test]
    fn test_restore_deleted_entity() {
        let id = make_entity_id();
        let mut entity = Entity::new(id, Sequence::one(), None);

        entity.mark_deleted(Utc::now());
        assert!(entity.is_deleted());

        let restored = entity.restore();
        assert!(restored);
        assert!(entity.is_active());
        assert_eq!(entity.deleted_at, None);
    }

    #[test]
    fn test_restore_tombstone_fails() {
        let id = make_entity_id();
        let mut entity = Entity::new(id, Sequence::one(), None);

        entity.mark_tombstone();

        let restored = entity.restore();
        assert!(!restored);
        assert!(entity.is_tombstone());
    }

    #[test]
    fn test_ownership_operations() {
        let id = make_entity_id();
        let owner_id = make_user_id();
        let other_id = make_entity_id();
        let mut entity = Entity::new(id, Sequence::one(), None);

        assert!(entity.is_root());
        assert!(!entity.is_owned_by(owner_id));

        entity.set_owner(Some(owner_id));
        assert!(!entity.is_root());
        assert!(entity.is_owned_by(owner_id));
        assert!(!entity.is_owned_by(other_id));

        entity.set_owner(None);
        assert!(entity.is_root());
    }

    #[test]
    fn test_serialization_json_roundtrip() {
        let id = make_entity_id();
        let entity = Entity::new(id, Sequence::new(42), None);

        let json = serde_json::to_string(&entity).expect("serialization failed");
        let deserialized: Entity = serde_json::from_str(&json).expect("deserialization failed");

        assert_eq!(entity.id, deserialized.id);
        assert_eq!(entity.sequence, deserialized.sequence);
        assert_eq!(entity.state, deserialized.state);
        assert_eq!(entity.owner_id, deserialized.owner_id);
        assert_eq!(entity.created_by, deserialized.created_by);
        assert_eq!(entity.is_personal, deserialized.is_personal);
        assert_eq!(entity.xmin, deserialized.xmin);
        assert_eq!(entity.xmax, deserialized.xmax);
    }

    #[test]
    fn test_serialization_json_deleted_entity() {
        let id = make_entity_id();
        let mut entity = Entity::new(id, Sequence::one(), None);
        entity.mark_deleted(Utc::now());

        let json = serde_json::to_string(&entity).expect("serialization failed");
        let deserialized: Entity = serde_json::from_str(&json).expect("deserialization failed");

        assert_eq!(entity.state, deserialized.state);
        assert!(deserialized.deleted_at.is_some());
    }

    #[test]
    fn test_serialization_json_personal_entity() {
        let id = make_entity_id();
        let owner_id = make_user_id();
        let entity = Entity::new_personal(id, Sequence::one(), owner_id);

        let json = serde_json::to_string(&entity).expect("serialization failed");
        let deserialized: Entity = serde_json::from_str(&json).expect("deserialization failed");

        assert!(deserialized.is_personal);
        assert_eq!(deserialized.owner_id, Some(owner_id));
    }

    #[test]
    fn test_entity_state_json_serialization() {
        // Test that state serializes as snake_case
        let json = serde_json::to_string(&EntityState::Active).unwrap();
        assert_eq!(json, "\"active\"");

        let json = serde_json::to_string(&EntityState::Deleted).unwrap();
        assert_eq!(json, "\"deleted\"");

        let json = serde_json::to_string(&EntityState::Tombstone).unwrap();
        assert_eq!(json, "\"tombstone\"");
    }

    #[test]
    fn test_entity_state_json_deserialization() {
        let state: EntityState = serde_json::from_str("\"active\"").unwrap();
        assert_eq!(state, EntityState::Active);

        let state: EntityState = serde_json::from_str("\"deleted\"").unwrap();
        assert_eq!(state, EntityState::Deleted);

        let state: EntityState = serde_json::from_str("\"tombstone\"").unwrap();
        assert_eq!(state, EntityState::Tombstone);
    }

    #[test]
    fn test_entity_clone() {
        let id = make_entity_id();
        let entity = Entity::new(id, Sequence::one(), None);
        let cloned = entity.clone();

        assert_eq!(entity, cloned);
    }

    #[test]
    fn test_entity_debug() {
        let id = make_entity_id();
        let entity = Entity::new(id, Sequence::one(), None);
        let debug_str = format!("{:?}", entity);

        assert!(debug_str.contains("Entity"));
        assert!(debug_str.contains("Active"));
    }

    #[test]
    fn test_entity_with_all_fields() {
        let id = make_entity_id();
        let owner_id = make_user_id();
        let creator_id = make_user_id();
        let timestamp = DateTime::parse_from_rfc3339("2024-06-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let mut entity = Entity::with_timestamp(id, Sequence::new(100), Some(creator_id), timestamp);
        entity.owner_id = Some(owner_id);
        entity.is_personal = true;
        entity.set_mvcc_bounds(10, 50);

        assert_eq!(entity.sequence, Sequence::new(100));
        assert_eq!(entity.created_by, Some(creator_id));
        assert_eq!(entity.owner_id, Some(owner_id));
        assert_eq!(entity.created_at, timestamp);
        assert!(entity.is_personal);
        assert_eq!(entity.xmin, 10);
        assert_eq!(entity.xmax, 50);
        assert!(entity.is_visible_to(25));
        assert!(!entity.is_visible_to(5));
        assert!(!entity.is_visible_to(50));
    }
}
