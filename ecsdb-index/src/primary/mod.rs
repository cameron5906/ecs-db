//! Primary Entity Index for mapping entity IDs to storage locations.
//!
//! This module provides the fundamental index that maps every entity ID
//! to its physical storage location. This enables O(1) entity lookups,
//! tracking entity existence, and supporting entity deletion/updates.
//!
//! # Architecture
//!
//! Uses a hybrid storage strategy:
//! - Hash table (sparse) for scattered entity IDs
//! - Dense segments for sequential entity ID ranges
//! - Automatic migration between strategies based on density
//!
//! # Example
//!
//! ```rust
//! use ecsdb_index::primary::{PrimaryEntityIndex, EntityLocation};
//!
//! let index = PrimaryEntityIndex::new();
//! let location = EntityLocation::new(1, 10);
//!
//! index.insert(100, location);
//! assert!(index.contains(100));
//!
//! let retrieved = index.get(100).unwrap();
//! assert_eq!(retrieved.page_id, 1);
//! ```
//!
//! # Implementation: TICKET-06-013

mod entity;

pub use entity::{
    EntityId, EntityLocation, PageId, PrimaryEntityIndex, PrimaryIndexStats, VersionedPrimaryIndex,
};
