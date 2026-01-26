//! StorageEngine trait abstracting the storage backend.
//!
//! This module defines the `StorageEngine` trait that abstracts fjall as the
//! storage backend with column family support for per-component storage and
//! snapshot support for MVCC reads.
//!
//! Implementation: TICKET-02-005
