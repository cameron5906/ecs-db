//! Recovery error types.

use std::io;

use thiserror::Error;

use crate::wal::entry::WalSequenceNumber;
use crate::wal::error::WalError;

/// Errors that can occur during recovery.
#[derive(Debug, Error)]
pub enum RecoveryError {
    /// WAL read error.
    #[error("WAL error: {0}")]
    Wal(#[from] WalError),

    /// IO error.
    #[error("IO error: {0}")]
    Io(#[from] io::Error),

    /// Corrupted WAL entry.
    #[error("corrupted WAL entry at LSN {0}")]
    CorruptedEntry(WalSequenceNumber),

    /// Checksum mismatch.
    #[error("checksum mismatch at LSN {0}")]
    ChecksumMismatch(WalSequenceNumber),

    /// Inconsistent recovery state.
    #[error("recovery state inconsistent: {0}")]
    InconsistentState(String),

    /// Recovery was aborted.
    #[error("recovery aborted")]
    Aborted,

    /// Missing undo information.
    #[error("missing undo information for transaction {0}")]
    MissingUndoInfo(u64),

    /// Unexpected entry type.
    #[error("unexpected entry type {0} at LSN {1}")]
    UnexpectedEntryType(String, WalSequenceNumber),
}

/// Result type for recovery operations.
pub type RecoveryResult<T> = Result<T, RecoveryError>;
