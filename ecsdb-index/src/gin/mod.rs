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
//! use ecsdb_index::gin::operations::{GinQuery, GinCondition};
//!
//! // Create an index
//! let index = GinIndex::new("player_props");
//!
//! // Insert entity properties
//! let path = PropertyPath::from_str(1, "status");
//! let value = PropertyValue::String("active".into());
//! index.insert(entity_id, path, value);
//!
//! // Query with fluent API
//! let result = GinQuery::new(&index)
//!     .filter(GinCondition::eq(path, value))
//!     .execute()
//!     .unwrap();
//! ```
//!
//! # Implementation: TICKET-06-010, TICKET-06-011

pub mod operations;
pub mod structure;

pub use operations::{
    CombineMode, GinAggregator, GinBulkUpdater, GinCondition, GinOperator, GinQuery,
    GinQueryResult, GinQueryStats,
};
pub use structure::{
    ComponentId, EntityId, GinIndex, GinKey, GinStats, JsonExtractor, OrderedFloat, PostingList,
    PropertyPath, PropertyValue,
};
