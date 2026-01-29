//! GIN (Generalized Inverted Index) for JSON property values.
//!
//! This module provides inverted index structures for efficient property-based
//! queries on JSON data. GIN indexes map property values to entity IDs, enabling
//! fast lookups like "find all entities where component.property = value".
//!
//! # Architecture
//!
//! ```text
//! Traditional Index:  entity_id -> { properties }
//! Inverted Index:     property_value -> { entity_ids }
//! ```
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_index::gin::{GinIndex, PropertyPath, PropertyValue, JsonExtractor};
//!
//! // Create an index
//! let index = GinIndex::new("player_props");
//!
//! // Insert entity properties
//! let path = PropertyPath::from_str(1, "status");
//! let value = PropertyValue::String("active".into());
//! index.insert(entity_id, path, value);
//!
//! // Query
//! let entities = index.lookup(&path, &value);
//! ```
//!
//! # Implementation: TICKET-06-010

pub mod structure;

pub use structure::{
    ComponentId, EntityId, GinIndex, GinKey, GinStats, JsonExtractor, OrderedFloat, PostingList,
    PropertyPath, PropertyValue,
};
