//! WAL error types.

use std::io;
use thiserror::Error;

use super::WalSequenceNumber;

/// WAL-specific errors.
#[derive(Debug, Error)]
pub enum WalError {
    /// I/O error during WAL operations.
    #[error("WAL I/O error: {0}")]
    Io(#[from] io::Error),

    /// Checksum mismatch indicating corruption.
    #[error("checksum mismatch at LSN {lsn}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        /// The LSN of the corrupted entry.
        lsn: WalSequenceNumber,
        /// Expected checksum.
        expected: u32,
        /// Actual checksum.
        actual: u32,
    },

    /// Invalid entry type byte.
    #[error("invalid entry type: {0}")]
    InvalidEntryType(u8),

    /// Entry too large for segment.
    #[error("entry too large: {size} bytes exceeds maximum {max}")]
    EntryTooLarge {
        /// Actual size.
        size: usize,
        /// Maximum allowed.
        max: usize,
    },

    /// Unexpected end of file while reading.
    #[error("unexpected end of file at LSN {0}")]
    UnexpectedEof(WalSequenceNumber),

    /// Segment not found.
    #[error("segment not found: {0}")]
    SegmentNotFound(u64),

    /// WAL directory does not exist.
    #[error("WAL directory does not exist: {0}")]
    DirectoryNotFound(String),

    /// Entry header truncated.
    #[error("truncated entry header at offset {0}")]
    TruncatedHeader(u64),

    /// Entry body truncated.
    #[error("truncated entry body at LSN {0}")]
    TruncatedBody(WalSequenceNumber),
}

/// Result type for WAL operations.
pub type WalResult<T> = Result<T, WalError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wal_error_display() {
        let err = WalError::ChecksumMismatch {
            lsn: WalSequenceNumber(42),
            expected: 1234,
            actual: 5678,
        };
        assert!(err.to_string().contains("42"));
        assert!(err.to_string().contains("1234"));
        assert!(err.to_string().contains("5678"));
    }

    #[test]
    fn test_wal_error_io() {
        let io_err = io::Error::new(io::ErrorKind::NotFound, "file not found");
        let err = WalError::from(io_err);
        assert!(err.to_string().contains("I/O error"));
    }

    #[test]
    fn test_wal_error_invalid_entry_type() {
        let err = WalError::InvalidEntryType(99);
        assert!(err.to_string().contains("99"));
    }

    #[test]
    fn test_wal_error_entry_too_large() {
        let err = WalError::EntryTooLarge {
            size: 1000000,
            max: 65536,
        };
        assert!(err.to_string().contains("1000000"));
    }
}
