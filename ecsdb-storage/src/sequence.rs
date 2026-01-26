//! LSN and Sequence types for ordering.
//!
//! This module defines the `Lsn` (Log Sequence Number) and `Sequence` types
//! used for ordering operations and tracking WAL positions. LSN provides a
//! global ordering of all write operations, while Sequence provides per-entity
//! version ordering.
//!
//! Implementation: TICKET-02-006
