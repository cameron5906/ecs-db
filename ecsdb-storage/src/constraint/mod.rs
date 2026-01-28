//! Constraint storage module.
//!
//! This module provides persistent storage for uniqueness constraints.
//! Constraints are stored in an append-only log format with an in-memory
//! index for fast lookups.
//!
//! # Architecture
//!
//! - Append-only log file for durability
//! - In-memory index rebuilt on startup
//! - Tombstone marking for deletes
//! - Compaction to remove deleted records
//!
//! # Example
//!
//! ```ignore
//! use ecsdb_storage::constraint::{ConstraintStore, ConstraintStorageConfig};
//! use ecsdb_core::constraint::UniqueConstraint;
//!
//! let config = ConstraintStorageConfig::default();
//! let store = ConstraintStore::new(config)?;
//!
//! let constraint = UniqueConstraint::on_field("User", "email");
//! store.store(&constraint)?;
//!
//! let retrieved = store.get(constraint.id);
//! assert!(retrieved.is_some());
//! ```

mod store;

pub use store::{CompactionStats, ConstraintStorageConfig, ConstraintStore, ConstraintStoreError};
