//! Buffer pool management for caching pages in memory.
//!
//! This module provides the buffer pool infrastructure for managing pages
//! in memory. The buffer pool caches frequently accessed pages to reduce
//! disk I/O, using a clock-sweep algorithm for eviction.
//!
//! # Components
//!
//! - [`frame`] - Buffer frame structure wrapping pages with metadata
//!
//! # Implementation: TICKET-05-003, TICKET-05-004, TICKET-05-005

pub mod frame;

pub use frame::{
    BufferFrame, FrameHeader, FrameId, FrameReadGuard, FrameState, FrameStats, FrameWriteGuard,
    PinnedPage,
};
