//! ECSdb Schema Registry
//!
//! This crate provides the schema registry infrastructure for ECSdb, including:
//! - Component schema definitions with JSON Schema support
//! - Schema registry trait for storage backends
//! - Validation result types
//! - Semantic versioning for schema evolution
//!
//! # Overview
//!
//! Every ECS component in ECSdb must have a registered schema that defines
//! its structure. Schemas use JSON Schema (draft-07) for validation and
//! support versioning for safe evolution over time.
//!
//! # Example
//!
//! ```rust
//! use ecsdb_schema::{ComponentSchema, SchemaVersion, SchemaId};
//! use serde_json::json;
//!
//! // Define a Position component schema
//! let schema = ComponentSchema::new("Position", json!({
//!     "type": "object",
//!     "properties": {
//!         "x": { "type": "number" },
//!         "y": { "type": "number" },
//!         "z": { "type": "number" }
//!     },
//!     "required": ["x", "y"]
//! }))
//! .with_description("3D position in world space");
//!
//! // Get the unique identifier
//! let id = schema.id();
//! assert_eq!(id.to_string(), "Position@1.0.0");
//!
//! // Serialize for storage
//! let bytes = schema.to_bytes().unwrap();
//! let restored = ComponentSchema::from_bytes(&bytes).unwrap();
//! assert_eq!(schema.name, restored.name);
//! ```
//!
//! # Schema Registry
//!
//! The [`SchemaRegistry`] trait provides the interface for managing schemas:
//!
//! ```rust,ignore
//! use ecsdb_schema::{SchemaRegistry, ComponentSchema, ValidationResult};
//!
//! async fn example(registry: &impl SchemaRegistry) {
//!     // Register a schema
//!     let schema = ComponentSchema::new("Health", json!({
//!         "type": "object",
//!         "properties": {
//!             "current": { "type": "integer" },
//!             "max": { "type": "integer" }
//!         }
//!     }));
//!     registry.register(schema).await?;
//!
//!     // Validate data
//!     let result = registry.validate("Health", &json!({"current": 100, "max": 100})).await?;
//!     assert!(result.is_valid);
//! }
//! ```
//!
//! # Schema Versioning
//!
//! Schemas use semantic versioning:
//! - **Major**: Breaking changes (field removed, type changed)
//! - **Minor**: Backward-compatible additions (new optional field)
//! - **Patch**: Bug fixes in validation rules
//!
//! ```rust
//! use ecsdb_schema::SchemaVersion;
//!
//! let v1 = SchemaVersion::initial(); // 1.0.0
//! let v2 = v1.bump_minor();          // 1.1.0
//! let v3 = v1.bump_major();          // 2.0.0
//!
//! // Same major version = compatible
//! assert!(v1.is_compatible_with(&v2));
//! // Different major version = incompatible
//! assert!(!v1.is_compatible_with(&v3));
//! ```

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod cache;
mod component;
pub mod deprecation;
mod error;
pub mod manager;
pub mod migration;
pub mod rejection;
mod registry;
mod storage;
pub mod tracking;
mod validation;
mod validator;
pub mod versioning;

pub use component::{ComponentSchema, SchemaId, SchemaVersion, VersionBump};
pub use error::SchemaError;
pub use registry::{ListOptions, SchemaInfo, SchemaRegistry, SchemaRegistryBatch};
pub use storage::{
    LatestVersionIndex, LsmSchemaStorage, SchemaKey, SchemaRecord, SchemaStorage,
    SchemaStorageBatch, SCHEMA_CF,
};
pub use validation::{ValidationError, ValidationResult};
pub use validator::{
    CompiledSchema, CustomValidator, EntityValidationResult, EntityValidator, SchemaValidator,
    ValidationPipeline,
};
pub use versioning::{
    CompatibilityLevel, CompatibilityReport, JsonSchemaComparator, SchemaChange, SchemaComparator,
    VersionGraph, VersionManager,
};
pub use manager::{
    RegistryConfig, RegistryError, RegistryStats, SchemaEvent, SchemaEventListener,
    SchemaRegistryManager, SchemaTransaction,
};
pub use rejection::{
    ComponentValidationConfig, ComponentValidationResult, ComponentValidator,
    UnknownComponentError, ValidatesComponents,
};
pub use deprecation::{
    DeprecatedSchemaInfo, DeprecationCheck, DeprecationError, DeprecationExt, DeprecationInfo,
    DeprecationRequest, DeprecationService, SchemaStatus,
};
pub use tracking::{
    EntityMetadata, EntitySchemaKey, EntitySchemaTracker, EntitySchemaVersions, MigrationStats,
    SchemaVersionQuery, SchemaVersionQueryResult,
};
