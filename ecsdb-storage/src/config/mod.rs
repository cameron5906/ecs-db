//! Configuration types for ECSdb storage engine.
//!
//! This module provides configuration types for tuning the storage engine,
//! particularly the fjall-based backend.
//!
//! # Overview
//!
//! The primary configuration type is [`FjallConfig`], which provides:
//! - Memory configuration (memtable size, block cache)
//! - Compaction settings (threads, level sizes)
//! - Compression tiers (hot/warm/cold data)
//! - Durability options (sync writes)
//!
//! # Example
//!
//! ```rust
//! use ecsdb_storage::config::{FjallConfig, ConfigPreset};
//!
//! // Use default configuration
//! let config = FjallConfig::default();
//!
//! // Use a preset
//! let config = FjallConfig::preset(ConfigPreset::LargeScale);
//!
//! // Builder pattern for customization
//! let config = FjallConfig::builder("./data")
//!     .memtable_size(128 * 1024 * 1024)
//!     .block_cache_size(512 * 1024 * 1024)
//!     .sync_writes(true)
//!     .build();
//! ```
//!
//! Implementation: TICKET-04-016

mod fjall_config;

pub use fjall_config::{
    CompressionAlgorithm, CompressionConfig, ConfigError, ConfigPreset, FjallConfig,
    FjallConfigBuilder,
};
