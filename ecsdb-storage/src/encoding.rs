//! Key encoding utilities.
//!
//! This module provides utilities for encoding keys in a lexicographically
//! sortable format suitable for the underlying storage engine. Keys are
//! encoded to enable efficient range scans and prefix queries.
//!
//! Implementation: TICKET-02-009
