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
//! # Modules
//!
//! - [`component`]: Core bitmap types (`ComponentBitmap`, `ComponentBitmapIndex`)
//! - [`operations`]: Advanced query building and batch operations
//!
//! # Example
//!
//! ```rust
//! use ecsdb_index::bitmap::{ComponentBitmapIndex, BitmapQueryBuilder};
//!
//! let index = ComponentBitmapIndex::new();
//!
//! // Add components to entities
//! index.add_component(1, 100); // Entity 1 has component 100
//! index.add_component(1, 200); // Entity 1 has component 200
//! index.add_component(2, 100); // Entity 2 has component 100
//!
//! // Find entities with both components using query builder
//! let result = BitmapQueryBuilder::new(&index)
//!     .with([100, 200])
//!     .execute()
//!     .unwrap();
//! assert_eq!(result.to_vec(), vec![1]);
//! ```

mod component;
mod operations;

pub use component::{
    BitmapStats, ComponentBitmap, ComponentBitmapIndex, ComponentId, ComponentIndexStats, EntityId,
};

pub use operations::{
    BatchOperations, BitmapQueryBuilder, BitmapResult, CardinalityEstimator, OperationStats,
    SerializableQuery,
};
