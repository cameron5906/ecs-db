//! Bitmap indexes for ECSdb.
//!
//! This module provides RoaringBitmap-based indexes for fast set operations,
//! particularly useful for ECS component membership queries.
//!
//! # Overview
//!
//! The primary use case is tracking which entities have which components:
//! - Each component type has its own bitmap
//! - Bit position represents entity ID
//! - Set operations enable fast "find all entities with components A, B, C"
//!
//! # Example
//!
//! ```rust
//! use ecsdb_index::bitmap::ComponentBitmapIndex;
//!
//! let index = ComponentBitmapIndex::new();
//!
//! // Add components to entities
//! index.add_component(1, 100); // Entity 1 has component 100
//! index.add_component(1, 200); // Entity 1 has component 200
//! index.add_component(2, 100); // Entity 2 has component 100
//!
//! // Find entities with both components
//! let result = index.entities_with_all(&[100, 200]);
//! assert_eq!(result, vec![1]);
//! ```

mod component;

pub use component::{
    BitmapStats, ComponentBitmap, ComponentBitmapIndex, ComponentId, ComponentIndexStats, EntityId,
};
