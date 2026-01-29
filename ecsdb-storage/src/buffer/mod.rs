//! Buffer pool management for caching pages in memory.
//!
//! This module provides the buffer pool infrastructure for managing pages
//! in memory. The buffer pool caches frequently accessed pages to reduce
//! disk I/O, using a pluggable eviction algorithm.
//!
//! # Components
//!
//! - [`frame`] - Buffer frame structure wrapping pages with metadata
//! - [`eviction`] - Eviction policy trait and implementations
//! - [`pool`] - Buffer pool manager coordinating frames, disk I/O, and eviction
//!
//! # Implementation: TICKET-05-003, TICKET-05-004, TICKET-05-005

pub mod eviction;
pub mod frame;
pub mod pool;

pub use eviction::{
    ClockSweep, EvictionPolicy, EvictionStats, FifoEviction, InstrumentedClockSweep,
    MultiHandClockSweep, NoOpEviction,
};
pub use frame::{
    BufferFrame, FrameHeader, FrameId, FrameReadGuard, FrameState, FrameStats, FrameWriteGuard,
    PinnedPage,
};
pub use pool::{
    BufferPoolConfig, BufferPoolError, BufferPoolManager, BufferPoolStats, BufferPoolStatsSnapshot,
    DEFAULT_POOL_SIZE, MIN_POOL_SIZE,
};
