//! Write-Ahead Log (WAL) for transaction durability.
//!
//! This module provides the WAL implementation for ECSdb's transaction system.
//! The WAL ensures that all changes are persisted to disk before being
//! acknowledged, enabling crash recovery.
//!
//! # Architecture
//!
//! ```text
//! ┌─────────────────────────────────────────────────────────────┐
//! │                       WalWriter                              │
//! │  - Allocates LSNs                                            │
//! │  - Writes entries to segments                                │
//! │  - Handles sync modes (Sync/GroupCommit/NoSync)             │
//! └─────────────────────────────────────────────────────────────┘
//!                              │
//!                              ▼
//! ┌─────────────────────────────────────────────────────────────┐
//! │                      WalSegment                              │
//! │  - Sequential file writes                                    │
//! │  - Automatic rotation when full                              │
//! │  - Old segment cleanup                                       │
//! └─────────────────────────────────────────────────────────────┘
//!                              │
//!                              ▼
//! ┌─────────────────────────────────────────────────────────────┐
//! │                       WalEntry                               │
//! │  - Header (40 bytes): LSN, timestamp, txn_id, type, etc.    │
//! │  - Key: entity_id:component                                  │
//! │  - Value: operation-specific data                            │
//! │  - CRC32 checksum for integrity                              │
//! └─────────────────────────────────────────────────────────────┘
//! ```
//!
//! # Example
//!
//! ```rust,no_run
//! use ecsdb_txn::wal::{WalWriter, WalConfig, WalSyncMode};
//! use ecsdb_txn::TransactionId;
//! use uuid::Uuid;
//!
//! // Create a WAL writer
//! let config = WalConfig::new()
//!     .dir("/tmp/wal")
//!     .sync_mode(WalSyncMode::GroupCommit);
//! let writer = WalWriter::new(config).unwrap();
//!
//! // Write transaction entries
//! let txn_id = TransactionId::new(1);
//! writer.write_begin(txn_id).unwrap();
//! writer.write_insert(txn_id, Uuid::new_v4(), "Position", b"data").unwrap();
//! writer.write_commit(txn_id).unwrap();
//! writer.flush().unwrap();
//! ```
//!
//! # Recovery
//!
//! ```rust,no_run
//! use ecsdb_txn::wal::{WalReader, WalEntryType};
//!
//! // Read entries for recovery
//! let mut reader = WalReader::new("/tmp/wal").unwrap();
//! for entry in reader {
//!     let entry = entry.unwrap();
//!     match entry.header.entry_type {
//!         WalEntryType::Begin => println!("BEGIN txn {:?}", entry.header.txn_id),
//!         WalEntryType::Commit => println!("COMMIT txn {:?}", entry.header.txn_id),
//!         WalEntryType::Abort => println!("ABORT txn {:?}", entry.header.txn_id),
//!         _ => {}
//!     }
//! }
//! ```

pub mod config;
pub mod entry;
pub mod error;
pub mod reader;
pub mod writer;

pub use config::{GroupCommitConfig, WalConfig, WalSyncMode};
pub use entry::{flags, WalEntry, WalEntryHeader, WalEntryType, WalSequenceNumber};
pub use error::{WalError, WalResult};
pub use reader::WalReader;
pub use writer::{WalStats, WalStatsSnapshot, WalWriter};
