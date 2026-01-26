//! Edge type for entity relationships.
//!
//! This module defines the [`Edge`] struct representing directional relationships
//! between entities. Edges are first-class citizens in ECSdb, enabling graph-like
//! traversals while maintaining the ECS paradigm.
//!
//! # Features
//!
//! - **Typed relationships**: EdgeType allows custom relationship types
//! - **MVCC visibility**: xmin/xmax bounds for transaction isolation
//! - **Optional metadata**: Arbitrary JSON properties on relationships
//! - **Bidirectional lookup**: `reverse()` method for reverse traversal
//!
//! # Example
//!
//! ```
//! use ecsdb_storage::edge::{Edge, EdgeType, EdgeKey, EdgeQuery};
//! use ecsdb_storage::id::{EntityId, EntityType};
//! use ecsdb_storage::sequence::Sequence;
//!
//! // Create entities
//! let user_id = EntityId::new(EntityType::User, 0);
//! let doc_id = EntityId::new(EntityType::Entity, 0);
//!
//! // Create an edge representing "user owns document"
//! let edge = Edge::new(user_id, doc_id, "owns", Sequence::one());
//!
//! // Check visibility
//! assert!(edge.is_visible_to(1));
//! assert!(edge.is_active());
//!
//! // Get the reverse edge for incoming queries
//! let reverse = edge.reverse();
//! assert_eq!(reverse.source_id, doc_id);
//! assert_eq!(reverse.target_id, user_id);
//! ```

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::id::EntityId;
use crate::sequence::Sequence;

/// Type identifier for edges, enabling typed relationships.
///
/// EdgeType wraps a String to provide semantic meaning to relationships.
/// Common examples include "owns", "follows", "parent_of", "references".
///
/// # Example
///
/// ```
/// use ecsdb_storage::edge::EdgeType;
///
/// let edge_type = EdgeType::new("follows");
/// assert_eq!(edge_type.as_str(), "follows");
///
/// // Can also use From implementations
/// let from_str: EdgeType = "owns".into();
/// let from_string: EdgeType = String::from("parent_of").into();
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EdgeType(String);

impl EdgeType {
    /// Creates a new edge type from a name.
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// Returns the edge type name as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consumes the EdgeType and returns the inner String.
    pub fn into_string(self) -> String {
        self.0
    }
}

impl fmt::Display for EdgeType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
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

impl AsRef<str> for EdgeType {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Represents a directional relationship between two entities.
///
/// Edges are first-class citizens in ECSdb, stored in a dedicated column family
/// and indexed for efficient bidirectional lookups.
///
/// # Storage
///
/// Edges are stored in the `_edges` column family with keys that enable:
/// - Forward lookup: Find all edges from a source entity
/// - Reverse lookup: Find all edges to a target entity (via reverse index)
/// - Type-filtered lookup: Find edges of a specific type
///
/// # MVCC Visibility
///
/// Like entities, edges support MVCC through xmin/xmax bounds:
/// - `xmin`: Transaction ID that created this edge
/// - `xmax`: Transaction ID that deleted this edge (u64::MAX if still live)
///
/// # Example
///
/// ```
/// use ecsdb_storage::edge::Edge;
/// use ecsdb_storage::id::{EntityId, EntityType};
/// use ecsdb_storage::sequence::Sequence;
/// use serde_json::json;
///
/// let user = EntityId::new(EntityType::User, 0);
/// let post = EntityId::new(EntityType::Entity, 0);
///
/// // Create a simple edge
/// let likes = Edge::new(user, post, "likes", Sequence::one());
///
/// // Create an edge with metadata
/// let follows = Edge::with_metadata(
///     user,
///     EntityId::new(EntityType::User, 0),
///     "follows",
///     Sequence::one(),
///     json!({"since": "2024-01-01", "notifications": true}),
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    /// Source entity of the relationship.
    pub source_id: EntityId,

    /// Target entity of the relationship.
    pub target_id: EntityId,

    /// Type of the relationship (e.g., "owns", "follows", "parent_of").
    pub edge_type: EdgeType,

    /// Sequence number for ordering within a transaction.
    pub sequence: Sequence,

    /// Optional JSON metadata attached to this edge.
    pub metadata: Option<serde_json::Value>,

    /// Timestamp when the edge was created.
    pub created_at: DateTime<Utc>,

    /// Timestamp when the edge was deleted (soft delete).
    /// `None` indicates the edge is still active.
    pub deleted_at: Option<DateTime<Utc>>,

    /// Transaction ID that created this edge (MVCC xmin).
    pub xmin: u64,

    /// Transaction ID that deleted this edge (MVCC xmax).
    /// `u64::MAX` indicates the edge is still live.
    pub xmax: u64,
}

impl Edge {
    /// Creates a new edge between two entities without metadata.
    ///
    /// The edge starts with default MVCC bounds (`xmin = 0`, `xmax = u64::MAX`).
    ///
    /// # Arguments
    ///
    /// * `source_id` - The source entity of the relationship
    /// * `target_id` - The target entity of the relationship
    /// * `edge_type` - The type of relationship
    /// * `sequence` - Sequence number for ordering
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

    /// Creates a new edge with metadata.
    ///
    /// # Arguments
    ///
    /// * `source_id` - The source entity of the relationship
    /// * `target_id` - The target entity of the relationship
    /// * `edge_type` - The type of relationship
    /// * `sequence` - Sequence number for ordering
    /// * `metadata` - JSON metadata to attach to the edge
    pub fn with_metadata(
        source_id: EntityId,
        target_id: EntityId,
        edge_type: impl Into<EdgeType>,
        sequence: Sequence,
        metadata: serde_json::Value,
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

    /// Creates an edge with a specific timestamp.
    ///
    /// Useful for testing and data migration.
    pub fn with_timestamp(
        source_id: EntityId,
        target_id: EntityId,
        edge_type: impl Into<EdgeType>,
        sequence: Sequence,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            source_id,
            target_id,
            edge_type: edge_type.into(),
            sequence,
            metadata: None,
            created_at,
            deleted_at: None,
            xmin: 0,
            xmax: u64::MAX,
        }
    }

    /// Returns the composite key for this edge.
    ///
    /// The key uniquely identifies the edge by (source, target, type).
    pub fn key(&self) -> EdgeKey {
        EdgeKey {
            source_id: self.source_id,
            target_id: self.target_id,
            edge_type: self.edge_type.clone(),
        }
    }

    /// Checks if this edge is visible to the given transaction.
    ///
    /// Implements PostgreSQL-style MVCC visibility:
    /// - Visible if `xmin <= txn_id < xmax`
    pub fn is_visible_to(&self, txn_id: u64) -> bool {
        self.xmin <= txn_id && txn_id < self.xmax
    }

    /// Checks if this edge is currently active (not soft-deleted).
    pub fn is_active(&self) -> bool {
        self.deleted_at.is_none()
    }

    /// Checks if this edge is still live (xmax not set).
    pub fn is_live(&self) -> bool {
        self.xmax == u64::MAX
    }

    /// Marks the edge as deleted (soft delete).
    ///
    /// Sets the `deleted_at` timestamp but does not change MVCC bounds.
    /// To fully delete for MVCC, also call `set_mvcc_bounds` with an appropriate xmax.
    pub fn mark_deleted(&mut self, deleted_at: DateTime<Utc>) {
        self.deleted_at = Some(deleted_at);
    }

    /// Marks the edge as deleted by a transaction.
    ///
    /// Sets both the deletion timestamp and the MVCC xmax bound.
    pub fn delete(&mut self, txn_id: u64) {
        self.deleted_at = Some(Utc::now());
        self.xmax = txn_id;
    }

    /// Sets the MVCC transaction bounds.
    pub fn set_mvcc_bounds(&mut self, xmin: u64, xmax: u64) {
        self.xmin = xmin;
        self.xmax = xmax;
    }

    /// Returns the reverse of this edge (swapped source and target).
    ///
    /// Useful for bidirectional traversals. The returned edge has the same
    /// type, sequence, metadata, timestamps, and MVCC bounds.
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

    /// Sets metadata on this edge.
    pub fn set_metadata(&mut self, metadata: serde_json::Value) {
        self.metadata = Some(metadata);
    }

    /// Removes metadata from this edge.
    pub fn clear_metadata(&mut self) {
        self.metadata = None;
    }

    /// Returns true if this edge has metadata.
    pub fn has_metadata(&self) -> bool {
        self.metadata.is_some()
    }

    /// Returns a reference to the metadata if present.
    pub fn get_metadata(&self) -> Option<&serde_json::Value> {
        self.metadata.as_ref()
    }
}

/// Composite key for edge lookups.
///
/// An edge is uniquely identified by the combination of source entity,
/// target entity, and edge type. This key is used for efficient lookups
/// and as part of the storage key format.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EdgeKey {
    /// Source entity of the relationship.
    pub source_id: EntityId,

    /// Target entity of the relationship.
    pub target_id: EntityId,

    /// Type of the relationship.
    pub edge_type: EdgeType,
}

impl EdgeKey {
    /// Creates a new edge key.
    pub fn new(
        source_id: EntityId,
        target_id: EntityId,
        edge_type: impl Into<EdgeType>,
    ) -> Self {
        Self {
            source_id,
            target_id,
            edge_type: edge_type.into(),
        }
    }

    /// Returns the reverse key (swapped source and target).
    pub fn reverse(&self) -> EdgeKey {
        EdgeKey {
            source_id: self.target_id,
            target_id: self.source_id,
            edge_type: self.edge_type.clone(),
        }
    }
}

impl fmt::Display for EdgeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}->{}:{}",
            self.source_id, self.target_id, self.edge_type
        )
    }
}

/// Query specification for edge lookups.
///
/// EdgeQuery provides a builder-style API for constructing edge queries
/// with various filters. Queries can filter by source, target, edge type,
/// and can specify a maximum number of results.
///
/// # Example
///
/// ```
/// use ecsdb_storage::edge::EdgeQuery;
/// use ecsdb_storage::id::{EntityId, EntityType};
///
/// let user_id = EntityId::new(EntityType::User, 0);
///
/// // Find all outgoing edges from a user
/// let query = EdgeQuery::outgoing(user_id);
///
/// // Find all "follows" edges from a user, limited to 10
/// let query = EdgeQuery::outgoing_of_type(user_id, "follows")
///     .with_limit(10);
///
/// // Find all incoming edges to a user
/// let query = EdgeQuery::incoming(user_id);
/// ```
#[derive(Debug, Clone, Default)]
pub struct EdgeQuery {
    /// Filter by source entity.
    pub source_id: Option<EntityId>,

    /// Filter by target entity.
    pub target_id: Option<EntityId>,

    /// Filter by edge type.
    pub edge_type: Option<EdgeType>,

    /// Maximum number of results.
    pub limit: Option<usize>,

    /// Offset for pagination.
    pub offset: Option<usize>,

    /// Include deleted edges in results.
    pub include_deleted: bool,
}

impl EdgeQuery {
    /// Creates a new empty query.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a query for all outgoing edges from an entity.
    pub fn outgoing(source_id: EntityId) -> Self {
        Self {
            source_id: Some(source_id),
            target_id: None,
            edge_type: None,
            limit: None,
            offset: None,
            include_deleted: false,
        }
    }

    /// Creates a query for all incoming edges to an entity.
    pub fn incoming(target_id: EntityId) -> Self {
        Self {
            source_id: None,
            target_id: Some(target_id),
            edge_type: None,
            limit: None,
            offset: None,
            include_deleted: false,
        }
    }

    /// Creates a query for edges of a specific type from an entity.
    pub fn outgoing_of_type(source_id: EntityId, edge_type: impl Into<EdgeType>) -> Self {
        Self {
            source_id: Some(source_id),
            target_id: None,
            edge_type: Some(edge_type.into()),
            limit: None,
            offset: None,
            include_deleted: false,
        }
    }

    /// Creates a query for edges of a specific type to an entity.
    pub fn incoming_of_type(target_id: EntityId, edge_type: impl Into<EdgeType>) -> Self {
        Self {
            source_id: None,
            target_id: Some(target_id),
            edge_type: Some(edge_type.into()),
            limit: None,
            offset: None,
            include_deleted: false,
        }
    }

    /// Creates a query for a specific edge between two entities.
    pub fn between(
        source_id: EntityId,
        target_id: EntityId,
        edge_type: impl Into<EdgeType>,
    ) -> Self {
        Self {
            source_id: Some(source_id),
            target_id: Some(target_id),
            edge_type: Some(edge_type.into()),
            limit: None,
            offset: None,
            include_deleted: false,
        }
    }

    /// Sets the source entity filter.
    pub fn with_source(mut self, source_id: EntityId) -> Self {
        self.source_id = Some(source_id);
        self
    }

    /// Sets the target entity filter.
    pub fn with_target(mut self, target_id: EntityId) -> Self {
        self.target_id = Some(target_id);
        self
    }

    /// Sets the edge type filter.
    pub fn with_type(mut self, edge_type: impl Into<EdgeType>) -> Self {
        self.edge_type = Some(edge_type.into());
        self
    }

    /// Sets the maximum number of results.
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Sets the offset for pagination.
    pub fn with_offset(mut self, offset: usize) -> Self {
        self.offset = Some(offset);
        self
    }

    /// Includes deleted edges in the results.
    pub fn include_deleted(mut self) -> Self {
        self.include_deleted = true;
        self
    }

    /// Returns true if this query has any filters set.
    pub fn has_filters(&self) -> bool {
        self.source_id.is_some() || self.target_id.is_some() || self.edge_type.is_some()
    }

    /// Checks if an edge matches this query's filters.
    ///
    /// This does not check pagination (limit/offset) or deleted status.
    pub fn matches(&self, edge: &Edge) -> bool {
        if let Some(ref source) = self.source_id {
            if edge.source_id != *source {
                return false;
            }
        }
        if let Some(ref target) = self.target_id {
            if edge.target_id != *target {
                return false;
            }
        }
        if let Some(ref edge_type) = self.edge_type {
            if edge.edge_type != *edge_type {
                return false;
            }
        }
        if !self.include_deleted && edge.deleted_at.is_some() {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::EntityType;
    use serde_json::json;

    fn make_entity_id() -> EntityId {
        EntityId::new(EntityType::Entity, 0)
    }

    fn make_user_id() -> EntityId {
        EntityId::new(EntityType::User, 0)
    }

    // =========================================================================
    // EdgeType tests
    // =========================================================================

    #[test]
    fn test_edge_type_new() {
        let et = EdgeType::new("follows");
        assert_eq!(et.as_str(), "follows");
    }

    #[test]
    fn test_edge_type_from_str() {
        let et: EdgeType = "owns".into();
        assert_eq!(et.as_str(), "owns");
    }

    #[test]
    fn test_edge_type_from_string() {
        let et: EdgeType = String::from("parent_of").into();
        assert_eq!(et.as_str(), "parent_of");
    }

    #[test]
    fn test_edge_type_display() {
        let et = EdgeType::new("follows");
        assert_eq!(format!("{}", et), "follows");
    }

    #[test]
    fn test_edge_type_as_ref() {
        let et = EdgeType::new("likes");
        let s: &str = et.as_ref();
        assert_eq!(s, "likes");
    }

    #[test]
    fn test_edge_type_into_string() {
        let et = EdgeType::new("owns");
        let s = et.into_string();
        assert_eq!(s, "owns");
    }

    #[test]
    fn test_edge_type_equality() {
        let et1 = EdgeType::new("follows");
        let et2 = EdgeType::new("follows");
        let et3 = EdgeType::new("owns");

        assert_eq!(et1, et2);
        assert_ne!(et1, et3);
    }

    #[test]
    fn test_edge_type_hash() {
        use std::collections::HashSet;

        let mut set = HashSet::new();
        set.insert(EdgeType::new("follows"));

        assert!(set.contains(&EdgeType::new("follows")));
        assert!(!set.contains(&EdgeType::new("owns")));
    }

    // =========================================================================
    // Edge creation tests
    // =========================================================================

    #[test]
    fn test_edge_new() {
        let source = make_user_id();
        let target = make_entity_id();
        let edge = Edge::new(source, target, "owns", Sequence::one());

        assert_eq!(edge.source_id, source);
        assert_eq!(edge.target_id, target);
        assert_eq!(edge.edge_type.as_str(), "owns");
        assert_eq!(edge.sequence, Sequence::one());
        assert!(edge.metadata.is_none());
        assert!(edge.deleted_at.is_none());
        assert_eq!(edge.xmin, 0);
        assert_eq!(edge.xmax, u64::MAX);
        assert!(edge.is_active());
        assert!(edge.is_live());
    }

    #[test]
    fn test_edge_with_metadata() {
        let source = make_user_id();
        let target = make_user_id();
        let metadata = json!({"since": "2024-01-01"});

        let edge = Edge::with_metadata(source, target, "follows", Sequence::one(), metadata.clone());

        assert!(edge.has_metadata());
        assert_eq!(edge.get_metadata(), Some(&metadata));
    }

    #[test]
    fn test_edge_with_timestamp() {
        let source = make_user_id();
        let target = make_entity_id();
        let timestamp = DateTime::parse_from_rfc3339("2024-06-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let edge = Edge::with_timestamp(source, target, "created", Sequence::one(), timestamp);

        assert_eq!(edge.created_at, timestamp);
    }

    // =========================================================================
    // Edge key tests
    // =========================================================================

    #[test]
    fn test_edge_key_generation() {
        let source = make_user_id();
        let target = make_entity_id();
        let edge = Edge::new(source, target, "owns", Sequence::one());

        let key = edge.key();

        assert_eq!(key.source_id, source);
        assert_eq!(key.target_id, target);
        assert_eq!(key.edge_type.as_str(), "owns");
    }

    #[test]
    fn test_edge_key_new() {
        let source = make_user_id();
        let target = make_entity_id();

        let key = EdgeKey::new(source, target, "owns");

        assert_eq!(key.source_id, source);
        assert_eq!(key.target_id, target);
        assert_eq!(key.edge_type.as_str(), "owns");
    }

    #[test]
    fn test_edge_key_reverse() {
        let source = make_user_id();
        let target = make_entity_id();
        let key = EdgeKey::new(source, target, "owns");

        let reversed = key.reverse();

        assert_eq!(reversed.source_id, target);
        assert_eq!(reversed.target_id, source);
        assert_eq!(reversed.edge_type.as_str(), "owns");
    }

    #[test]
    fn test_edge_key_display() {
        let source = make_user_id();
        let target = make_entity_id();
        let key = EdgeKey::new(source, target, "owns");

        let display = format!("{}", key);

        assert!(display.contains("owns"));
        assert!(display.contains("->"));
    }

    #[test]
    fn test_edge_key_equality() {
        let source = make_user_id();
        let target = make_entity_id();

        let key1 = EdgeKey::new(source, target, "owns");
        let key2 = EdgeKey::new(source, target, "owns");
        let key3 = EdgeKey::new(source, target, "likes");

        assert_eq!(key1, key2);
        assert_ne!(key1, key3);
    }

    // =========================================================================
    // Edge reversal tests
    // =========================================================================

    #[test]
    fn test_edge_reverse() {
        let source = make_user_id();
        let target = make_entity_id();
        let metadata = json!({"weight": 1.0});

        let edge = Edge::with_metadata(source, target, "owns", Sequence::new(42), metadata.clone());
        let reversed = edge.reverse();

        assert_eq!(reversed.source_id, target);
        assert_eq!(reversed.target_id, source);
        assert_eq!(reversed.edge_type.as_str(), "owns");
        assert_eq!(reversed.sequence, Sequence::new(42));
        assert_eq!(reversed.metadata, Some(metadata));
        assert_eq!(reversed.created_at, edge.created_at);
        assert_eq!(reversed.xmin, edge.xmin);
        assert_eq!(reversed.xmax, edge.xmax);
    }

    #[test]
    fn test_edge_reverse_twice_equals_original() {
        let source = make_user_id();
        let target = make_entity_id();
        let edge = Edge::new(source, target, "owns", Sequence::one());

        let reversed_twice = edge.reverse().reverse();

        assert_eq!(edge.source_id, reversed_twice.source_id);
        assert_eq!(edge.target_id, reversed_twice.target_id);
    }

    // =========================================================================
    // MVCC visibility tests
    // =========================================================================

    #[test]
    fn test_edge_visibility_default_bounds() {
        let edge = Edge::new(make_user_id(), make_entity_id(), "owns", Sequence::one());

        // Default bounds: xmin=0, xmax=MAX
        assert!(edge.is_visible_to(0));
        assert!(edge.is_visible_to(100));
        assert!(edge.is_visible_to(u64::MAX - 1));
        assert!(!edge.is_visible_to(u64::MAX));
    }

    #[test]
    fn test_edge_visibility_custom_bounds() {
        let mut edge = Edge::new(make_user_id(), make_entity_id(), "owns", Sequence::one());
        edge.set_mvcc_bounds(5, 10);

        assert!(!edge.is_visible_to(4));
        assert!(edge.is_visible_to(5));
        assert!(edge.is_visible_to(9));
        assert!(!edge.is_visible_to(10));
        assert!(!edge.is_visible_to(100));
    }

    #[test]
    fn test_edge_is_live() {
        let mut edge = Edge::new(make_user_id(), make_entity_id(), "owns", Sequence::one());

        assert!(edge.is_live());

        edge.xmax = 100;
        assert!(!edge.is_live());
    }

    // =========================================================================
    // Edge deletion tests
    // =========================================================================

    #[test]
    fn test_edge_mark_deleted() {
        let mut edge = Edge::new(make_user_id(), make_entity_id(), "owns", Sequence::one());
        let delete_time = Utc::now();

        assert!(edge.is_active());

        edge.mark_deleted(delete_time);

        assert!(!edge.is_active());
        assert_eq!(edge.deleted_at, Some(delete_time));
        // MVCC bounds unchanged
        assert_eq!(edge.xmax, u64::MAX);
    }

    #[test]
    fn test_edge_delete_with_txn() {
        let mut edge = Edge::new(make_user_id(), make_entity_id(), "owns", Sequence::one());

        edge.delete(100);

        assert!(!edge.is_active());
        assert!(edge.deleted_at.is_some());
        assert_eq!(edge.xmax, 100);
        assert!(!edge.is_live());
    }

    // =========================================================================
    // Edge metadata tests
    // =========================================================================

    #[test]
    fn test_edge_set_metadata() {
        let mut edge = Edge::new(make_user_id(), make_entity_id(), "owns", Sequence::one());

        assert!(!edge.has_metadata());

        edge.set_metadata(json!({"key": "value"}));

        assert!(edge.has_metadata());
        assert_eq!(edge.get_metadata(), Some(&json!({"key": "value"})));
    }

    #[test]
    fn test_edge_clear_metadata() {
        let metadata = json!({"key": "value"});
        let mut edge = Edge::with_metadata(
            make_user_id(),
            make_entity_id(),
            "owns",
            Sequence::one(),
            metadata,
        );

        assert!(edge.has_metadata());

        edge.clear_metadata();

        assert!(!edge.has_metadata());
        assert_eq!(edge.get_metadata(), None);
    }

    // =========================================================================
    // EdgeQuery tests
    // =========================================================================

    #[test]
    fn test_edge_query_outgoing() {
        let source = make_user_id();
        let query = EdgeQuery::outgoing(source);

        assert_eq!(query.source_id, Some(source));
        assert!(query.target_id.is_none());
        assert!(query.edge_type.is_none());
        assert!(query.has_filters());
    }

    #[test]
    fn test_edge_query_incoming() {
        let target = make_entity_id();
        let query = EdgeQuery::incoming(target);

        assert!(query.source_id.is_none());
        assert_eq!(query.target_id, Some(target));
        assert!(query.edge_type.is_none());
    }

    #[test]
    fn test_edge_query_outgoing_of_type() {
        let source = make_user_id();
        let query = EdgeQuery::outgoing_of_type(source, "follows");

        assert_eq!(query.source_id, Some(source));
        assert!(query.target_id.is_none());
        assert_eq!(query.edge_type, Some(EdgeType::new("follows")));
    }

    #[test]
    fn test_edge_query_incoming_of_type() {
        let target = make_user_id();
        let query = EdgeQuery::incoming_of_type(target, "follows");

        assert!(query.source_id.is_none());
        assert_eq!(query.target_id, Some(target));
        assert_eq!(query.edge_type, Some(EdgeType::new("follows")));
    }

    #[test]
    fn test_edge_query_between() {
        let source = make_user_id();
        let target = make_entity_id();
        let query = EdgeQuery::between(source, target, "owns");

        assert_eq!(query.source_id, Some(source));
        assert_eq!(query.target_id, Some(target));
        assert_eq!(query.edge_type, Some(EdgeType::new("owns")));
    }

    #[test]
    fn test_edge_query_with_limit() {
        let query = EdgeQuery::outgoing(make_user_id()).with_limit(10);

        assert_eq!(query.limit, Some(10));
    }

    #[test]
    fn test_edge_query_with_offset() {
        let query = EdgeQuery::outgoing(make_user_id()).with_offset(20);

        assert_eq!(query.offset, Some(20));
    }

    #[test]
    fn test_edge_query_builder_chain() {
        let source = make_user_id();
        let target = make_entity_id();

        let query = EdgeQuery::new()
            .with_source(source)
            .with_target(target)
            .with_type("owns")
            .with_limit(10)
            .with_offset(5)
            .include_deleted();

        assert_eq!(query.source_id, Some(source));
        assert_eq!(query.target_id, Some(target));
        assert_eq!(query.edge_type, Some(EdgeType::new("owns")));
        assert_eq!(query.limit, Some(10));
        assert_eq!(query.offset, Some(5));
        assert!(query.include_deleted);
    }

    #[test]
    fn test_edge_query_matches() {
        let source = make_user_id();
        let target = make_entity_id();
        let edge = Edge::new(source, target, "owns", Sequence::one());

        // Query matches
        let query = EdgeQuery::outgoing(source);
        assert!(query.matches(&edge));

        // Query doesn't match source
        let other_source = make_entity_id();
        let query = EdgeQuery::outgoing(other_source);
        assert!(!query.matches(&edge));

        // Query doesn't match type
        let query = EdgeQuery::outgoing_of_type(source, "follows");
        assert!(!query.matches(&edge));
    }

    #[test]
    fn test_edge_query_matches_deleted() {
        let mut edge = Edge::new(make_user_id(), make_entity_id(), "owns", Sequence::one());
        edge.mark_deleted(Utc::now());

        // Default query excludes deleted
        let query = EdgeQuery::outgoing(edge.source_id);
        assert!(!query.matches(&edge));

        // Include deleted
        let query = EdgeQuery::outgoing(edge.source_id).include_deleted();
        assert!(query.matches(&edge));
    }

    #[test]
    fn test_edge_query_has_filters() {
        let empty = EdgeQuery::new();
        assert!(!empty.has_filters());

        let with_source = EdgeQuery::outgoing(make_user_id());
        assert!(with_source.has_filters());

        let with_type = EdgeQuery::new().with_type("owns");
        assert!(with_type.has_filters());
    }

    // =========================================================================
    // Serialization tests
    // =========================================================================

    #[test]
    fn test_edge_json_serialization() {
        let source = make_user_id();
        let target = make_entity_id();
        let edge = Edge::new(source, target, "owns", Sequence::one());

        let json = serde_json::to_string(&edge).expect("serialization failed");
        let restored: Edge = serde_json::from_str(&json).expect("deserialization failed");

        assert_eq!(edge.source_id, restored.source_id);
        assert_eq!(edge.target_id, restored.target_id);
        assert_eq!(edge.edge_type, restored.edge_type);
        assert_eq!(edge.sequence, restored.sequence);
        assert_eq!(edge.xmin, restored.xmin);
        assert_eq!(edge.xmax, restored.xmax);
    }

    #[test]
    fn test_edge_with_metadata_serialization() {
        let source = make_user_id();
        let target = make_entity_id();
        let metadata = json!({"key": "value", "count": 42});
        let edge = Edge::with_metadata(source, target, "owns", Sequence::one(), metadata.clone());

        let json = serde_json::to_string(&edge).expect("serialization failed");
        let restored: Edge = serde_json::from_str(&json).expect("deserialization failed");

        assert_eq!(edge.metadata, restored.metadata);
    }

    #[test]
    fn test_edge_key_serialization() {
        let key = EdgeKey::new(make_user_id(), make_entity_id(), "owns");

        let json = serde_json::to_string(&key).expect("serialization failed");
        let restored: EdgeKey = serde_json::from_str(&json).expect("deserialization failed");

        assert_eq!(key, restored);
    }

    #[test]
    fn test_edge_type_serialization() {
        let et = EdgeType::new("follows");

        let json = serde_json::to_string(&et).expect("serialization failed");
        let restored: EdgeType = serde_json::from_str(&json).expect("deserialization failed");

        assert_eq!(et, restored);
    }
}
