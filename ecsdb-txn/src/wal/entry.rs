//! WAL entry types and serialization.

use crc32fast::Hasher;
use serde::{Deserialize, Serialize};

use crate::id::TransactionId;
use super::error::{WalError, WalResult};

/// WAL sequence number (Log Sequence Number).
///
/// LSNs are monotonically increasing identifiers for WAL entries.
/// They are used to track progress and ensure correct ordering during recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub struct WalSequenceNumber(pub u64);

impl WalSequenceNumber {
    /// Zero LSN (before any entries).
    pub const ZERO: Self = Self(0);

    /// First valid LSN.
    pub const FIRST: Self = Self(1);

    /// Create a new LSN from a raw value.
    pub fn new(value: u64) -> Self {
        Self(value)
    }

    /// Get the next LSN.
    pub fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// Get the raw value.
    pub fn value(self) -> u64 {
        self.0
    }

    /// Check if this LSN is valid (non-zero).
    pub fn is_valid(self) -> bool {
        self.0 > 0
    }
}

impl std::fmt::Display for WalSequenceNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LSN({})", self.0)
    }
}

impl From<u64> for WalSequenceNumber {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl From<WalSequenceNumber> for u64 {
    fn from(lsn: WalSequenceNumber) -> Self {
        lsn.0
    }
}

/// WAL entry types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum WalEntryType {
    /// Transaction begin.
    Begin = 1,
    /// Transaction commit.
    Commit = 2,
    /// Transaction abort.
    Abort = 3,
    /// Insert operation.
    Insert = 4,
    /// Update operation.
    Update = 5,
    /// Delete operation.
    Delete = 6,
    /// Checkpoint marker.
    Checkpoint = 7,
}

impl WalEntryType {
    /// Try to create from a raw byte value.
    pub fn from_u8(value: u8) -> WalResult<Self> {
        match value {
            1 => Ok(Self::Begin),
            2 => Ok(Self::Commit),
            3 => Ok(Self::Abort),
            4 => Ok(Self::Insert),
            5 => Ok(Self::Update),
            6 => Ok(Self::Delete),
            7 => Ok(Self::Checkpoint),
            _ => Err(WalError::InvalidEntryType(value)),
        }
    }

    /// Check if this is a transaction control entry (begin/commit/abort).
    pub fn is_transaction_control(self) -> bool {
        matches!(self, Self::Begin | Self::Commit | Self::Abort)
    }

    /// Check if this is a data modification entry.
    pub fn is_data_modification(self) -> bool {
        matches!(self, Self::Insert | Self::Update | Self::Delete)
    }
}

impl std::fmt::Display for WalEntryType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Begin => write!(f, "BEGIN"),
            Self::Commit => write!(f, "COMMIT"),
            Self::Abort => write!(f, "ABORT"),
            Self::Insert => write!(f, "INSERT"),
            Self::Update => write!(f, "UPDATE"),
            Self::Delete => write!(f, "DELETE"),
            Self::Checkpoint => write!(f, "CHECKPOINT"),
        }
    }
}

/// Entry flags.
pub mod flags {
    /// Entry has been fsync'd to disk.
    pub const SYNCED: u8 = 0x01;
    /// Entry is part of a group commit batch.
    pub const GROUP_COMMIT: u8 = 0x02;
    /// Entry marks a prepared transaction (2PC).
    pub const PREPARED: u8 = 0x04;
}

/// WAL entry header.
///
/// Format: `[len:4][crc32:4][lsn:8][ts:8][xid:8][type:1][flags:1][key_len:2][val_len:4]`
/// Total: 40 bytes
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalEntryHeader {
    /// Total length of the entry (header + key + value).
    pub total_length: u32,
    /// CRC32 checksum of the entry (excluding total_length and checksum fields).
    pub checksum: u32,
    /// Log sequence number.
    pub lsn: WalSequenceNumber,
    /// Timestamp in milliseconds since Unix epoch.
    pub timestamp: i64,
    /// Transaction ID.
    pub txn_id: TransactionId,
    /// Entry type.
    pub entry_type: WalEntryType,
    /// Entry flags.
    pub flags: u8,
    /// Length of the key in bytes.
    pub key_length: u16,
    /// Length of the value in bytes.
    pub value_length: u32,
}

impl WalEntryHeader {
    /// Size of the header in bytes.
    pub const SIZE: usize = 40;

    /// Maximum key length.
    pub const MAX_KEY_LENGTH: usize = u16::MAX as usize;

    /// Maximum value length.
    pub const MAX_VALUE_LENGTH: usize = u32::MAX as usize;

    /// Encode the header to bytes.
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut buf = [0u8; Self::SIZE];
        buf[0..4].copy_from_slice(&self.total_length.to_le_bytes());
        buf[4..8].copy_from_slice(&self.checksum.to_le_bytes());
        buf[8..16].copy_from_slice(&self.lsn.0.to_le_bytes());
        buf[16..24].copy_from_slice(&self.timestamp.to_le_bytes());
        buf[24..32].copy_from_slice(&self.txn_id.raw().to_le_bytes());
        buf[32] = self.entry_type as u8;
        buf[33] = self.flags;
        buf[34..36].copy_from_slice(&self.key_length.to_le_bytes());
        buf[36..40].copy_from_slice(&self.value_length.to_le_bytes());
        buf
    }

    /// Decode a header from bytes.
    pub fn decode(buf: &[u8; Self::SIZE]) -> WalResult<Self> {
        let entry_type = WalEntryType::from_u8(buf[32])?;

        Ok(Self {
            total_length: u32::from_le_bytes(buf[0..4].try_into().unwrap()),
            checksum: u32::from_le_bytes(buf[4..8].try_into().unwrap()),
            lsn: WalSequenceNumber(u64::from_le_bytes(buf[8..16].try_into().unwrap())),
            timestamp: i64::from_le_bytes(buf[16..24].try_into().unwrap()),
            txn_id: TransactionId::from(u64::from_le_bytes(buf[24..32].try_into().unwrap())),
            entry_type,
            flags: buf[33],
            key_length: u16::from_le_bytes(buf[34..36].try_into().unwrap()),
            value_length: u32::from_le_bytes(buf[36..40].try_into().unwrap()),
        })
    }

    /// Calculate the expected body length (key + value).
    pub fn body_length(&self) -> usize {
        self.key_length as usize + self.value_length as usize
    }
}

/// Full WAL entry (header + key + value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalEntry {
    /// Entry header.
    pub header: WalEntryHeader,
    /// Key data (entity_id:component for data entries).
    pub key: Vec<u8>,
    /// Value data (serialized component data).
    pub value: Vec<u8>,
}

impl WalEntry {
    /// Create a new WAL entry.
    pub fn new(
        lsn: WalSequenceNumber,
        timestamp: i64,
        txn_id: TransactionId,
        entry_type: WalEntryType,
        flags: u8,
        key: Vec<u8>,
        value: Vec<u8>,
    ) -> Self {
        let header = WalEntryHeader {
            total_length: (WalEntryHeader::SIZE + key.len() + value.len()) as u32,
            checksum: 0,
            lsn,
            timestamp,
            txn_id,
            entry_type,
            flags,
            key_length: key.len() as u16,
            value_length: value.len() as u32,
        };

        let mut entry = Self { header, key, value };
        entry.header.checksum = entry.compute_checksum();
        entry
    }

    /// Create a transaction control entry (begin/commit/abort).
    pub fn transaction_control(
        lsn: WalSequenceNumber,
        timestamp: i64,
        txn_id: TransactionId,
        entry_type: WalEntryType,
    ) -> Self {
        Self::new(lsn, timestamp, txn_id, entry_type, 0, vec![], vec![])
    }

    /// Create a checkpoint entry.
    pub fn checkpoint(lsn: WalSequenceNumber, timestamp: i64) -> Self {
        Self::new(
            lsn,
            timestamp,
            TransactionId::INVALID,
            WalEntryType::Checkpoint,
            0,
            vec![],
            vec![],
        )
    }

    /// Compute the CRC32 checksum for this entry.
    pub fn compute_checksum(&self) -> u32 {
        let mut hasher = Hasher::new();
        hasher.update(&self.header.lsn.0.to_le_bytes());
        hasher.update(&self.header.timestamp.to_le_bytes());
        hasher.update(&self.header.txn_id.raw().to_le_bytes());
        hasher.update(&[self.header.entry_type as u8, self.header.flags]);
        hasher.update(&self.key);
        hasher.update(&self.value);
        hasher.finalize()
    }

    /// Verify the checksum.
    pub fn verify_checksum(&self) -> bool {
        self.compute_checksum() == self.header.checksum
    }

    /// Encode the entry to bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(
            WalEntryHeader::SIZE + self.key.len() + self.value.len()
        );
        buf.extend_from_slice(&self.header.encode());
        buf.extend_from_slice(&self.key);
        buf.extend_from_slice(&self.value);
        buf
    }

    /// Decode an entry from header and body bytes.
    pub fn decode(header: WalEntryHeader, key: Vec<u8>, value: Vec<u8>) -> Self {
        Self { header, key, value }
    }

    /// Get the total size of this entry in bytes.
    pub fn size(&self) -> usize {
        WalEntryHeader::SIZE + self.key.len() + self.value.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wal_sequence_number_new() {
        let lsn = WalSequenceNumber::new(42);
        assert_eq!(lsn.value(), 42);
    }

    #[test]
    fn test_wal_sequence_number_next() {
        let lsn = WalSequenceNumber::new(1);
        assert_eq!(lsn.next(), WalSequenceNumber::new(2));
    }

    #[test]
    fn test_wal_sequence_number_is_valid() {
        assert!(!WalSequenceNumber::ZERO.is_valid());
        assert!(WalSequenceNumber::FIRST.is_valid());
    }

    #[test]
    fn test_wal_sequence_number_ordering() {
        let lsn1 = WalSequenceNumber::new(1);
        let lsn2 = WalSequenceNumber::new(2);
        assert!(lsn1 < lsn2);
    }

    #[test]
    fn test_wal_sequence_number_display() {
        let lsn = WalSequenceNumber::new(42);
        assert_eq!(format!("{}", lsn), "LSN(42)");
    }

    #[test]
    fn test_wal_entry_type_from_u8() {
        assert_eq!(WalEntryType::from_u8(1).unwrap(), WalEntryType::Begin);
        assert_eq!(WalEntryType::from_u8(2).unwrap(), WalEntryType::Commit);
        assert_eq!(WalEntryType::from_u8(3).unwrap(), WalEntryType::Abort);
        assert_eq!(WalEntryType::from_u8(4).unwrap(), WalEntryType::Insert);
        assert_eq!(WalEntryType::from_u8(5).unwrap(), WalEntryType::Update);
        assert_eq!(WalEntryType::from_u8(6).unwrap(), WalEntryType::Delete);
        assert_eq!(WalEntryType::from_u8(7).unwrap(), WalEntryType::Checkpoint);
        assert!(WalEntryType::from_u8(0).is_err());
        assert!(WalEntryType::from_u8(99).is_err());
    }

    #[test]
    fn test_wal_entry_type_is_transaction_control() {
        assert!(WalEntryType::Begin.is_transaction_control());
        assert!(WalEntryType::Commit.is_transaction_control());
        assert!(WalEntryType::Abort.is_transaction_control());
        assert!(!WalEntryType::Insert.is_transaction_control());
    }

    #[test]
    fn test_wal_entry_type_is_data_modification() {
        assert!(WalEntryType::Insert.is_data_modification());
        assert!(WalEntryType::Update.is_data_modification());
        assert!(WalEntryType::Delete.is_data_modification());
        assert!(!WalEntryType::Begin.is_data_modification());
    }

    #[test]
    fn test_wal_entry_type_display() {
        assert_eq!(format!("{}", WalEntryType::Begin), "BEGIN");
        assert_eq!(format!("{}", WalEntryType::Commit), "COMMIT");
        assert_eq!(format!("{}", WalEntryType::Checkpoint), "CHECKPOINT");
    }

    #[test]
    fn test_wal_entry_header_encode_decode() {
        let header = WalEntryHeader {
            total_length: 100,
            checksum: 12345,
            lsn: WalSequenceNumber::new(42),
            timestamp: 1000000,
            txn_id: TransactionId::new(5),
            entry_type: WalEntryType::Insert,
            flags: 0x03,
            key_length: 20,
            value_length: 40,
        };

        let encoded = header.encode();
        assert_eq!(encoded.len(), WalEntryHeader::SIZE);

        let decoded = WalEntryHeader::decode(&encoded).unwrap();
        assert_eq!(decoded.total_length, header.total_length);
        assert_eq!(decoded.checksum, header.checksum);
        assert_eq!(decoded.lsn, header.lsn);
        assert_eq!(decoded.timestamp, header.timestamp);
        assert_eq!(decoded.txn_id, header.txn_id);
        assert_eq!(decoded.entry_type, header.entry_type);
        assert_eq!(decoded.flags, header.flags);
        assert_eq!(decoded.key_length, header.key_length);
        assert_eq!(decoded.value_length, header.value_length);
    }

    #[test]
    fn test_wal_entry_header_body_length() {
        let header = WalEntryHeader {
            total_length: 100,
            checksum: 0,
            lsn: WalSequenceNumber::FIRST,
            timestamp: 0,
            txn_id: TransactionId::INVALID,
            entry_type: WalEntryType::Insert,
            flags: 0,
            key_length: 20,
            value_length: 40,
        };
        assert_eq!(header.body_length(), 60);
    }

    #[test]
    fn test_wal_entry_new() {
        let entry = WalEntry::new(
            WalSequenceNumber::new(1),
            1000,
            TransactionId::new(5),
            WalEntryType::Insert,
            0,
            vec![1, 2, 3, 4],
            vec![5, 6, 7, 8, 9, 10],
        );

        assert_eq!(entry.header.lsn, WalSequenceNumber::new(1));
        assert_eq!(entry.header.txn_id, TransactionId::new(5));
        assert_eq!(entry.header.entry_type, WalEntryType::Insert);
        assert_eq!(entry.header.key_length, 4);
        assert_eq!(entry.header.value_length, 6);
        assert_ne!(entry.header.checksum, 0);
    }

    #[test]
    fn test_wal_entry_transaction_control() {
        let entry = WalEntry::transaction_control(
            WalSequenceNumber::new(1),
            1000,
            TransactionId::new(5),
            WalEntryType::Begin,
        );

        assert!(entry.key.is_empty());
        assert!(entry.value.is_empty());
        assert_eq!(entry.header.entry_type, WalEntryType::Begin);
    }

    #[test]
    fn test_wal_entry_checkpoint() {
        let entry = WalEntry::checkpoint(WalSequenceNumber::new(100), 5000);

        assert_eq!(entry.header.entry_type, WalEntryType::Checkpoint);
        assert_eq!(entry.header.txn_id, TransactionId::INVALID);
    }

    #[test]
    fn test_wal_entry_checksum_verification() {
        let entry = WalEntry::new(
            WalSequenceNumber::new(1),
            1000,
            TransactionId::new(5),
            WalEntryType::Insert,
            0,
            vec![1, 2, 3, 4],
            vec![5, 6, 7, 8, 9, 10],
        );

        assert!(entry.verify_checksum());

        let mut corrupted = entry.clone();
        corrupted.value[0] = 99;
        assert!(!corrupted.verify_checksum());
    }

    #[test]
    fn test_wal_entry_encode_decode() {
        let entry = WalEntry::new(
            WalSequenceNumber::new(42),
            1000000,
            TransactionId::new(7),
            WalEntryType::Update,
            flags::GROUP_COMMIT,
            vec![1, 2, 3, 4, 5],
            vec![10, 20, 30, 40],
        );

        let encoded = entry.encode();
        assert_eq!(encoded.len(), entry.size());

        let header_bytes: [u8; WalEntryHeader::SIZE] =
            encoded[..WalEntryHeader::SIZE].try_into().unwrap();
        let header = WalEntryHeader::decode(&header_bytes).unwrap();

        let key_start = WalEntryHeader::SIZE;
        let key_end = key_start + header.key_length as usize;
        let key = encoded[key_start..key_end].to_vec();

        let value_start = key_end;
        let value_end = value_start + header.value_length as usize;
        let value = encoded[value_start..value_end].to_vec();

        let decoded = WalEntry::decode(header, key, value);
        assert_eq!(decoded.header.lsn, entry.header.lsn);
        assert_eq!(decoded.key, entry.key);
        assert_eq!(decoded.value, entry.value);
        assert!(decoded.verify_checksum());
    }

    #[test]
    fn test_wal_entry_size() {
        let entry = WalEntry::new(
            WalSequenceNumber::FIRST,
            0,
            TransactionId::INVALID,
            WalEntryType::Begin,
            0,
            vec![1, 2, 3],
            vec![4, 5, 6, 7],
        );
        assert_eq!(entry.size(), WalEntryHeader::SIZE + 3 + 4);
    }
}
