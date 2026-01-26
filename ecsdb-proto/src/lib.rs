//! ECSdb Protocol Buffer Definitions
//!
//! This crate provides the gRPC service definitions and message types
//! for communicating with ECSdb servers.
//!
//! # Overview
//!
//! The protocol is versioned under the `ecsdb.v1` package to support
//! API evolution. The main types are:
//!
//! - [`EntityId`] - Unique identifier for entities (UUID as bytes)
//! - [`Entity`] - An entity with components
//! - [`Edge`] - A directed relationship between entities
//! - [`Query`] - Query specification for finding entities
//!
//! # Example
//!
//! ```ignore
//! use ecsdb_proto::ecs_db_client::EcsDbClient;
//! use ecsdb_proto::CreateEntityRequest;
//!
//! let mut client = EcsDbClient::connect("http://localhost:50051").await?;
//! let request = CreateEntityRequest { components: Default::default() };
//! let response = client.create_entity(request).await?;
//! ```

#![allow(clippy::all)]
#![allow(rustdoc::bare_urls)]
#![allow(rustdoc::broken_intra_doc_links)]

pub mod ecsdb {
    pub mod v1 {
        include!("generated/ecsdb.v1.rs");
    }
}

// Re-export all types from v1 for convenience
pub use ecsdb::v1::*;
