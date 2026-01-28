//! ECSdb Core Library
//!
//! This crate provides the foundational types, traits, and utilities
//! for the ECSdb Entity Component System database.
//!
//! # Module Overview
//!
//! - [`component`] - ComponentData for per-component storage in column families
//! - [`config`] - Configuration types for database and server settings
//! - [`constraint`] - Uniqueness constraint types
//! - [`edge`] - Edge type for entity relationships
//! - [`entity`] - Entity type for the ECS data model
//! - [`entity_id`] - EntityId type using UUIDv7
//! - [`error`] - Error types and Result alias
//! - [`jsonb`] - JSONB value wrapper for component data
//! - [`sequence`] - LSN, TransactionId, and sequence generators
//! - [`traits`] - Core traits for storage and other abstractions

#![forbid(unsafe_code)]

pub mod component;
pub mod config;
pub mod constraint;
pub mod edge;
pub mod entity;
pub mod entity_id;
pub mod error;
pub mod jsonb;
pub mod sequence;
pub mod traits;

// Re-exports for convenience
pub use error::{EcsDbError, Result};

#[cfg(test)]
mod tests {
    #[test]
    fn crate_structure_valid() {
        // This test verifies the module structure compiles correctly.
        // If any module is missing or malformed, this crate will fail to compile.
        // The actual test is that this file compiles with all module declarations.
        assert!(true);
    }
}
