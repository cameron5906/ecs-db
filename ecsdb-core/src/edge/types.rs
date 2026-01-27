//! Core edge types for relationship storage.
//!
//! This module defines the data structures for storing edges (relationships)
//! between entities in ECSdb.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::EdgeStorageError;

/// Unique identifier for an edge.
///
/// Uses UUIDv7 for time-ordered identifiers, enabling efficient range scans
/// based on creation time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
pub struct EdgeId(pub Uuid);

impl EdgeId {
    /// Create a new EdgeId with a time-ordered UUIDv7.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    /// Create an EdgeId from an existing UUID.
    pub fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    /// Get the underlying UUID bytes.
    pub fn as_bytes(&self) -> &[u8; 16] {
        self.0.as_bytes()
    }

    /// Get the underlying UUID.
    pub fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl Default for EdgeId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for EdgeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EdgeId({})", self.0)
    }
}

impl From<Uuid> for EdgeId {
    fn from(uuid: Uuid) -> Self {
        Self(uuid)
    }
}

impl From<EdgeId> for Uuid {
    fn from(edge_id: EdgeId) -> Self {
        edge_id.0
    }
}

/// Type of relationship between entities.
///
/// Relationships can be directional (A -> B is different from B -> A) or
/// bidirectional (A -- B is the same as B -- A).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RelationshipType {
    /// Name of the relationship (e.g., "parent_of", "owns", "follows").
    pub name: String,
    /// Whether this relationship type is directional.
    pub directional: bool,
}

impl RelationshipType {
    /// Create a new directional relationship type.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            directional: true,
        }
    }

    /// Create a new bidirectional relationship type.
    pub fn bidirectional(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            directional: false,
        }
    }

    /// Check if this relationship type is directional.
    pub fn is_directional(&self) -> bool {
        self.directional
    }

    /// Get the relationship name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl fmt::Display for RelationshipType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let dir = if self.directional { "->" } else { "--" };
        write!(f, "[{}{}]", self.name, dir)
    }
}

/// Edge version for MVCC.
///
/// Versions are monotonically increasing integers used to track
/// modifications to edges for multi-version concurrency control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EdgeVersion(pub u64);

impl EdgeVersion {
    /// The initial version for a newly created edge.
    pub const INITIAL: EdgeVersion = EdgeVersion(1);

    /// Create a new edge version.
    pub fn new(version: u64) -> Self {
        Self(version)
    }

    /// Get the next version.
    pub fn next(self) -> EdgeVersion {
        EdgeVersion(self.0 + 1)
    }

    /// Get the version number.
    pub fn as_u64(self) -> u64 {
        self.0
    }
}

impl Default for EdgeVersion {
    fn default() -> Self {
        Self::INITIAL
    }
}

impl fmt::Display for EdgeVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v{}", self.0)
    }
}

/// Metadata associated with an edge.
///
/// Contains timestamps, versioning information, and MVCC-related fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeMetadata {
    /// When this edge was created.
    pub created_at: DateTime<Utc>,
    /// When this edge was last modified.
    pub modified_at: DateTime<Utc>,
    /// Current version for MVCC.
    pub version: EdgeVersion,
    /// Transaction ID that created this version.
    pub created_by_txn: u64,
    /// Whether this edge is marked as deleted (tombstone).
    pub deleted: bool,
}

impl EdgeMetadata {
    /// Create new metadata for a fresh edge.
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

    /// Create metadata with a specific timestamp (for testing).
    pub fn with_timestamp(txn_id: u64, timestamp: DateTime<Utc>) -> Self {
        Self {
            created_at: timestamp,
            modified_at: timestamp,
            version: EdgeVersion::INITIAL,
            created_by_txn: txn_id,
            deleted: false,
        }
    }

    /// Mark this edge as deleted (soft delete).
    pub fn mark_deleted(&mut self, txn_id: u64) {
        self.modified_at = Utc::now();
        self.version = self.version.next();
        self.created_by_txn = txn_id;
        self.deleted = true;
    }

    /// Update the version for a modification.
    pub fn update(&mut self, txn_id: u64) {
        self.modified_at = Utc::now();
        self.version = self.version.next();
        self.created_by_txn = txn_id;
    }

    /// Check if the edge is deleted.
    pub fn is_deleted(&self) -> bool {
        self.deleted
    }
}

/// A directed edge between two entities.
///
/// Edges represent relationships between entities in the ECS graph.
/// They are directed (have a source and target), typed (have a relationship type),
/// and can carry optional payload data.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Edge {
    /// Unique identifier for this edge.
    pub id: EdgeId,
    /// Source entity (the "from" node).
    pub source: Uuid,
    /// Target entity (the "to" node).
    pub target: Uuid,
    /// Type of relationship.
    pub relationship_type: RelationshipType,
    /// Optional payload data (weights, properties, etc.).
    pub payload: Option<Vec<u8>>,
    /// Edge metadata for versioning.
    pub metadata: EdgeMetadata,
}

impl Edge {
    /// Create a new edge between two entities.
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

    /// Add a payload to this edge.
    pub fn with_payload(mut self, payload: Vec<u8>) -> Self {
        self.payload = Some(payload);
        self
    }

    /// Set a specific EdgeId.
    pub fn with_id(mut self, id: EdgeId) -> Self {
        self.id = id;
        self
    }

    /// Check if this edge connects the given entities (in either direction).
    pub fn connects(&self, a: Uuid, b: Uuid) -> bool {
        (self.source == a && self.target == b) || (self.source == b && self.target == a)
    }

    /// Check if this edge is outgoing from the given entity.
    pub fn is_outgoing_from(&self, entity: Uuid) -> bool {
        self.source == entity
    }

    /// Check if this edge is incoming to the given entity.
    pub fn is_incoming_to(&self, entity: Uuid) -> bool {
        self.target == entity
    }

    /// Get the other entity in this edge given one endpoint.
    ///
    /// Returns None if the given entity is not part of this edge.
    pub fn other(&self, entity: Uuid) -> Option<Uuid> {
        if self.source == entity {
            Some(self.target)
        } else if self.target == entity {
            Some(self.source)
        } else {
            None
        }
    }

    /// Check if this edge is deleted.
    pub fn is_deleted(&self) -> bool {
        self.metadata.is_deleted()
    }

    /// Get the relationship type name.
    pub fn relationship_name(&self) -> &str {
        self.relationship_type.name()
    }

    /// Serialize the edge for storage.
    pub fn to_bytes(&self) -> Result<Vec<u8>, EdgeStorageError> {
        bincode::serialize(self).map_err(|e| EdgeStorageError::SerializationFailed(e.to_string()))
    }

    /// Deserialize an edge from storage.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, EdgeStorageError> {
        bincode::deserialize(bytes)
            .map_err(|e| EdgeStorageError::DeserializationFailed(e.to_string()))
    }
}

/// Compact edge representation for index storage.
///
/// Contains only the essential identifiers needed for index lookups,
/// without the full edge metadata and payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EdgeRef {
    /// The edge identifier.
    pub edge_id: EdgeId,
    /// Source entity UUID.
    pub source: Uuid,
    /// Target entity UUID.
    pub target: Uuid,
}

impl EdgeRef {
    /// Create an EdgeRef from a full Edge.
    pub fn from_edge(edge: &Edge) -> Self {
        Self {
            edge_id: edge.id,
            source: edge.source,
            target: edge.target,
        }
    }

    /// Create an EdgeRef directly.
    pub fn new(edge_id: EdgeId, source: Uuid, target: Uuid) -> Self {
        Self {
            edge_id,
            source,
            target,
        }
    }

    /// Serialize the edge reference for storage.
    pub fn to_bytes(&self) -> Result<Vec<u8>, EdgeStorageError> {
        bincode::serialize(self).map_err(|e| EdgeStorageError::SerializationFailed(e.to_string()))
    }

    /// Deserialize an edge reference from storage.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, EdgeStorageError> {
        bincode::deserialize(bytes)
            .map_err(|e| EdgeStorageError::DeserializationFailed(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_edge_id_new() {
        let id1 = EdgeId::new();
        let id2 = EdgeId::new();
        assert_ne!(id1, id2);
    }

    #[test]
    fn test_edge_id_from_uuid() {
        let uuid = Uuid::new_v4();
        let id = EdgeId::from_uuid(uuid);
        assert_eq!(id.as_uuid(), uuid);
    }

    #[test]
    fn test_edge_id_as_bytes() {
        let uuid = Uuid::nil();
        let id = EdgeId::from_uuid(uuid);
        assert_eq!(id.as_bytes(), uuid.as_bytes());
    }

    #[test]
    fn test_edge_id_display() {
        let uuid = Uuid::nil();
        let id = EdgeId::from_uuid(uuid);
        let display = format!("{}", id);
        assert!(display.contains("EdgeId"));
    }

    #[test]
    fn test_edge_id_conversions() {
        let uuid = Uuid::new_v4();
        let id: EdgeId = uuid.into();
        let back: Uuid = id.into();
        assert_eq!(uuid, back);
    }

    #[test]
    fn test_edge_id_ordering() {
        let id1 = EdgeId::new();
        std::thread::sleep(std::time::Duration::from_millis(1));
        let id2 = EdgeId::new();
        assert!(id1 < id2);
    }

    #[test]
    fn test_relationship_type_new() {
        let rel = RelationshipType::new("parent_of");
        assert_eq!(rel.name(), "parent_of");
        assert!(rel.is_directional());
    }

    #[test]
    fn test_relationship_type_bidirectional() {
        let rel = RelationshipType::bidirectional("friend");
        assert_eq!(rel.name(), "friend");
        assert!(!rel.is_directional());
    }

    #[test]
    fn test_relationship_type_equality() {
        let rel1 = RelationshipType::new("owns");
        let rel2 = RelationshipType::new("owns");
        let rel3 = RelationshipType::new("has");
        assert_eq!(rel1, rel2);
        assert_ne!(rel1, rel3);
    }

    #[test]
    fn test_relationship_type_display() {
        let directional = RelationshipType::new("parent_of");
        assert!(format!("{}", directional).contains("->"));

        let bidirectional = RelationshipType::bidirectional("friend");
        assert!(format!("{}", bidirectional).contains("--"));
    }

    #[test]
    fn test_edge_version_initial() {
        assert_eq!(EdgeVersion::INITIAL.as_u64(), 1);
    }

    #[test]
    fn test_edge_version_next() {
        let v1 = EdgeVersion::INITIAL;
        let v2 = v1.next();
        let v3 = v2.next();
        assert_eq!(v1.as_u64(), 1);
        assert_eq!(v2.as_u64(), 2);
        assert_eq!(v3.as_u64(), 3);
    }

    #[test]
    fn test_edge_version_ordering() {
        let v1 = EdgeVersion::new(1);
        let v2 = EdgeVersion::new(2);
        assert!(v1 < v2);
    }

    #[test]
    fn test_edge_version_display() {
        let v = EdgeVersion::new(5);
        assert_eq!(format!("{}", v), "v5");
    }

    #[test]
    fn test_edge_metadata_new() {
        let meta = EdgeMetadata::new(42);
        assert_eq!(meta.version, EdgeVersion::INITIAL);
        assert_eq!(meta.created_by_txn, 42);
        assert!(!meta.deleted);
    }

    #[test]
    fn test_edge_metadata_mark_deleted() {
        let mut meta = EdgeMetadata::new(1);
        assert!(!meta.is_deleted());

        meta.mark_deleted(2);
        assert!(meta.is_deleted());
        assert_eq!(meta.version.as_u64(), 2);
        assert_eq!(meta.created_by_txn, 2);
    }

    #[test]
    fn test_edge_metadata_update() {
        let mut meta = EdgeMetadata::new(1);
        let original_version = meta.version;

        meta.update(2);
        assert_eq!(meta.version, original_version.next());
        assert_eq!(meta.created_by_txn, 2);
        assert!(!meta.is_deleted());
    }

    #[test]
    fn test_edge_new() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let rel = RelationshipType::new("owns");

        let edge = Edge::new(source, target, rel.clone(), 1);

        assert_eq!(edge.source, source);
        assert_eq!(edge.target, target);
        assert_eq!(edge.relationship_type, rel);
        assert!(edge.payload.is_none());
        assert!(!edge.is_deleted());
    }

    #[test]
    fn test_edge_with_payload() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let rel = RelationshipType::new("weighted");

        let payload = vec![1, 2, 3, 4];
        let edge = Edge::new(source, target, rel, 1).with_payload(payload.clone());

        assert_eq!(edge.payload, Some(payload));
    }

    #[test]
    fn test_edge_with_id() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let rel = RelationshipType::new("test");
        let custom_id = EdgeId::from_uuid(Uuid::nil());

        let edge = Edge::new(source, target, rel, 1).with_id(custom_id);

        assert_eq!(edge.id, custom_id);
    }

    #[test]
    fn test_edge_connects() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        let edge = Edge::new(a, b, RelationshipType::new("test"), 1);

        assert!(edge.connects(a, b));
        assert!(edge.connects(b, a));
        assert!(!edge.connects(a, c));
        assert!(!edge.connects(b, c));
    }

    #[test]
    fn test_edge_is_outgoing_from() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = Edge::new(source, target, RelationshipType::new("test"), 1);

        assert!(edge.is_outgoing_from(source));
        assert!(!edge.is_outgoing_from(target));
    }

    #[test]
    fn test_edge_is_incoming_to() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = Edge::new(source, target, RelationshipType::new("test"), 1);

        assert!(edge.is_incoming_to(target));
        assert!(!edge.is_incoming_to(source));
    }

    #[test]
    fn test_edge_other() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();
        let edge = Edge::new(a, b, RelationshipType::new("test"), 1);

        assert_eq!(edge.other(a), Some(b));
        assert_eq!(edge.other(b), Some(a));
        assert_eq!(edge.other(c), None);
    }

    #[test]
    fn test_edge_relationship_name() {
        let edge = Edge::new(
            Uuid::new_v4(),
            Uuid::new_v4(),
            RelationshipType::new("parent_of"),
            1,
        );

        assert_eq!(edge.relationship_name(), "parent_of");
    }

    #[test]
    fn test_edge_serialization_roundtrip() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let rel = RelationshipType::new("owns");
        let payload = vec![1, 2, 3, 4];

        let edge = Edge::new(source, target, rel, 1).with_payload(payload.clone());

        let bytes = edge.to_bytes().unwrap();
        let restored = Edge::from_bytes(&bytes).unwrap();

        assert_eq!(restored.id, edge.id);
        assert_eq!(restored.source, edge.source);
        assert_eq!(restored.target, edge.target);
        assert_eq!(restored.relationship_type, edge.relationship_type);
        assert_eq!(restored.payload, Some(payload));
    }

    #[test]
    fn test_edge_deserialization_error() {
        let invalid_bytes = vec![0, 1, 2];
        let result = Edge::from_bytes(&invalid_bytes);
        assert!(result.is_err());
    }

    #[test]
    fn test_edge_ref_from_edge() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = Edge::new(source, target, RelationshipType::new("test"), 1);

        let edge_ref = EdgeRef::from_edge(&edge);

        assert_eq!(edge_ref.edge_id, edge.id);
        assert_eq!(edge_ref.source, source);
        assert_eq!(edge_ref.target, target);
    }

    #[test]
    fn test_edge_ref_new() {
        let edge_id = EdgeId::new();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();

        let edge_ref = EdgeRef::new(edge_id, source, target);

        assert_eq!(edge_ref.edge_id, edge_id);
        assert_eq!(edge_ref.source, source);
        assert_eq!(edge_ref.target, target);
    }

    #[test]
    fn test_edge_ref_serialization_roundtrip() {
        let edge_ref = EdgeRef::new(EdgeId::new(), Uuid::new_v4(), Uuid::new_v4());

        let bytes = edge_ref.to_bytes().unwrap();
        let restored = EdgeRef::from_bytes(&bytes).unwrap();

        assert_eq!(restored, edge_ref);
    }

    #[test]
    fn test_edge_ref_size_smaller_than_edge() {
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = Edge::new(source, target, RelationshipType::new("test"), 1);
        let edge_ref = EdgeRef::from_edge(&edge);

        let edge_bytes = edge.to_bytes().unwrap();
        let ref_bytes = edge_ref.to_bytes().unwrap();

        assert!(ref_bytes.len() < edge_bytes.len());
    }
}
