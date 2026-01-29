//! Disk I/O management for page storage.
//!
//! This module provides the disk manager for reading and writing pages
//! to persistent storage. It handles:
//!
//! - Page-level I/O operations
//! - Page allocation and deallocation with free list
//! - File header management
//! - I/O statistics tracking
//!
//! # Implementation: TICKET-05-006

pub mod manager;

pub use manager::{
    DiskError, DiskManager, DiskManagerConfig, DiskStats, DiskStatsSnapshot, FileHeader,
    FILE_HEADER_SIZE, FILE_VERSION, MAGIC_NUMBER,
};
