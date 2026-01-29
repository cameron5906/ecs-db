//! ECSdb Storage Engine
//!
//! This crate provides the core storage types and traits for ECSdb.
//! It defines the fundamental data structures (Entity, Edge, EntityId),
//! the storage engine trait, and utilities for key encoding and checksums.
//!
//! # Architecture
//!
//! The storage layer is built on top of fjall, a high-performance LSM-tree
//! storage engine. Components are stored in per-component-type column families
//! for efficient querying and isolation.
//!
//! # Modules
//!
//! - [`entity`] - Entity type and state management
//! - [`id`] - EntityId with partition support
//! - [`edge`] - Edge type for relationships
//! - [`component`] - ComponentData for per-component storage
//! - [`engine`] - StorageEngine trait abstracting fjall
//! - [`sequence`] - LSN and Sequence types
//! - [`page`] - Page types and constants
//! - [`encoding`] - Key encoding utilities
//! - [`checksum`] - Checksum utilities
//! - [`config`] - Configuration types for storage engine tuning
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_storage::prelude::*;
//!
//! // Create an entity ID
//! let id = EntityId::new_v7();
//!
//! // Create an entity
//! let entity = Entity::new(id, Sequence::new(1), None);
//! ```

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod buffer;
pub mod cf_manager;
pub mod checksum;
pub mod component;
pub mod config;
pub mod constraint;
pub mod disk;
pub mod edge;
pub mod encoding;
pub mod engine;
pub mod entity;
pub mod fjall;
pub mod id;
pub mod page;
pub mod sequence;

// Re-export commonly used types at crate root
// Note: These will be populated as each module is implemented in subsequent tickets
// For now, we export placeholder types where available

pub mod prelude {
    //! Prelude module for convenient imports.
    //!
    //! Convenient re-exports for common types.
    //!
    //! # Usage
    //!
    //! ```rust,ignore
    //! use ecsdb_storage::prelude::*;
    //! ```

    // Re-exports will be added as modules are implemented
}

#[cfg(test)]
mod tests {
    #[test]
    fn crate_structure_valid() {
        // This test verifies the module structure compiles correctly.
        assert!(true);
    }
}
