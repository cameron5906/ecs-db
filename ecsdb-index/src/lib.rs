//! ECSdb Indexing
//!
//! This crate provides the indexing infrastructure for ECSdb, including:
//! - Core index traits for unified index operations
//! - B-Tree indexes for ordered data and range queries
//! - Bitmap indexes for component membership using RoaringBitmap
//! - GIN-style indexes for JSON property values
//!
//! # Architecture
//!
//! All indexes implement the [`Index`] trait, providing a unified interface for:
//! - Insert, delete, and lookup operations
//! - Range scans and full scans
//! - Statistics collection
//!
//! Extension traits provide optional capabilities:
//! - [`MultiValueIndex`] for non-unique indexes
//! - [`BulkIndex`] for batch operations
//! - [`PersistentIndex`] for disk-backed indexes
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_index::{Index, IndexType, IndexKey};
//!
//! // All index types share the same trait interface
//! fn query_index<I: Index>(index: &I, key: &I::Key) {
//!     if let Ok(Some(value)) = index.get(key) {
//!         println!("Found value for key");
//!     }
//! }
//! ```

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod bitmap;
pub mod btree;
pub mod gin;
pub mod manager;
pub mod primary;
pub mod traits;

// Re-export main types at crate root
pub use traits::{
    BulkIndex, CompositeKey, EntityLocation, Index, IndexError, IndexKey, IndexStats, IndexType,
    IndexValue, MultiValueIndex, PersistentIndex,
};
