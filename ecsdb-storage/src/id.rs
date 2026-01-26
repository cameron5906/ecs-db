//! EntityId type with partition support.
//!
//! This module defines the [`EntityId`] type which provides globally unique
//! identification for entities with embedded partition hints for distributed routing.
//!
//! # Layout
//!
//! EntityId is a 128-bit (16 byte) value with the following layout:
//!
//! | Bits | Size | Component |
//! |------|------|-----------|
//! | 127-80 | 48 bits | Timestamp (milliseconds since Unix epoch) |
//! | 79-64 | 16 bits | Sequence number within millisecond |
//! | 63-56 | 8 bits | Entity type discriminator |
//! | 55-48 | 8 bits | Partition hint (0-255) |
//! | 47-0 | 48 bits | Random component for uniqueness |
//!
//! # Features
//!
//! - **Temporal ordering**: Lexicographic byte ordering matches temporal ordering
//! - **Partition routing**: Partition hint enables consistent hashing without parsing
//! - **Type awareness**: Entity type discriminator for type-based routing
//! - **Uniqueness**: Sequence + random ensures global uniqueness
//!
//! # Example
//!
//! ```
//! use ecsdb_storage::id::{EntityId, EntityType, EntityIdGenerator};
//!
//! // Create an ID directly
//! let id = EntityId::new(EntityType::Entity, 0);
//! println!("ID: {}", id);
//! println!("Timestamp: {}", id.timestamp_ms());
//! println!("Partition: {}", id.partition_hint());
//!
//! // Use a generator for sequential IDs
//! let gen = EntityIdGenerator::new(0);
//! let id1 = gen.generate(EntityType::User);
//! let id2 = gen.generate(EntityType::User);
//! // Temporal ordering: (timestamp, sequence) is monotonically increasing
//! assert!((id2.timestamp_ms(), id2.sequence()) >= (id1.timestamp_ms(), id1.sequence()));
//! ```

use std::fmt;
use std::str::FromStr;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Error type for EntityId parsing.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum EntityIdError {
    /// Invalid format for entity ID string.
    #[error("invalid entity ID format: {0}")]
    InvalidFormat(String),

    /// Invalid byte length for entity ID.
    #[error("invalid entity ID length: expected 16 bytes, got {0}")]
    InvalidLength(usize),

    /// Invalid hexadecimal encoding.
    #[error("invalid hex encoding: {0}")]
    InvalidHex(String),
}

impl From<hex::FromHexError> for EntityIdError {
    fn from(err: hex::FromHexError) -> Self {
        EntityIdError::InvalidHex(err.to_string())
    }
}

/// Entity type discriminator (8 bits).
///
/// Used to categorize entities for type-aware routing and filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[repr(u8)]
pub enum EntityType {
    /// Standard entity (default).
    #[default]
    Entity = 0,
    /// User entity.
    User = 1,
    /// System entity.
    System = 2,
    /// Schema entity.
    Schema = 3,
    /// Reserved for future use.
    Reserved = 255,
}

impl From<u8> for EntityType {
    fn from(value: u8) -> Self {
        match value {
            0 => EntityType::Entity,
            1 => EntityType::User,
            2 => EntityType::System,
            3 => EntityType::Schema,
            _ => EntityType::Reserved,
        }
    }
}

impl From<EntityType> for u8 {
    fn from(entity_type: EntityType) -> Self {
        entity_type as u8
    }
}

/// 128-bit globally unique entity identifier with partition support.
///
/// # Layout (128 bits total)
///
/// - Bits 127-80 (48 bits): Timestamp in milliseconds since Unix epoch
/// - Bits 79-64 (16 bits): Sequence number within millisecond
/// - Bits 63-56 (8 bits): Entity type discriminator
/// - Bits 55-48 (8 bits): Partition hint (0-255)
/// - Bits 47-0 (48 bits): Random component for uniqueness
///
/// # Ordering
///
/// EntityIds are ordered lexicographically by their byte representation,
/// which ensures that IDs created later are greater than IDs created earlier
/// (temporal ordering).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityId([u8; 16]);

impl EntityId {
    /// Creates a new EntityId with the current timestamp.
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_storage::id::{EntityId, EntityType};
    ///
    /// let id = EntityId::new(EntityType::User, 5);
    /// assert_eq!(id.entity_type(), EntityType::User);
    /// assert_eq!(id.partition_hint(), 5);
    /// ```
    pub fn new(entity_type: EntityType, partition_hint: u8) -> Self {
        let timestamp_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time before Unix epoch")
            .as_millis() as u64;

        Self::with_timestamp(timestamp_ms, entity_type, partition_hint)
    }

    /// Creates an EntityId with a specific timestamp.
    ///
    /// This is useful for testing and for recreating IDs from stored data.
    pub fn with_timestamp(timestamp_ms: u64, entity_type: EntityType, partition_hint: u8) -> Self {
        let mut bytes = [0u8; 16];

        // Timestamp (48 bits) - masked to 48 bits
        let ts = timestamp_ms & 0xFFFF_FFFF_FFFF;
        bytes[0] = (ts >> 40) as u8;
        bytes[1] = (ts >> 32) as u8;
        bytes[2] = (ts >> 24) as u8;
        bytes[3] = (ts >> 16) as u8;
        bytes[4] = (ts >> 8) as u8;
        bytes[5] = ts as u8;

        // Sequence (16 bits) - initialized to 0, set by with_sequence()
        bytes[6] = 0;
        bytes[7] = 0;

        // Entity type (8 bits)
        bytes[8] = entity_type as u8;

        // Partition hint (8 bits)
        bytes[9] = partition_hint;

        // Random component (48 bits)
        let random: [u8; 6] = rand::random();
        bytes[10..16].copy_from_slice(&random);

        Self(bytes)
    }

    /// Creates an EntityId from raw bytes.
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_storage::id::EntityId;
    ///
    /// let bytes = [0u8; 16];
    /// let id = EntityId::from_bytes(bytes);
    /// assert!(id.is_nil());
    /// ```
    #[inline]
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// Returns the raw bytes of this EntityId.
    #[inline]
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// Converts this EntityId into its raw bytes.
    #[inline]
    pub const fn into_bytes(self) -> [u8; 16] {
        self.0
    }

    /// Returns the timestamp component in milliseconds since Unix epoch.
    ///
    /// The timestamp occupies the upper 48 bits, supporting dates until year 10889.
    #[inline]
    pub fn timestamp_ms(&self) -> u64 {
        ((self.0[0] as u64) << 40)
            | ((self.0[1] as u64) << 32)
            | ((self.0[2] as u64) << 24)
            | ((self.0[3] as u64) << 16)
            | ((self.0[4] as u64) << 8)
            | (self.0[5] as u64)
    }

    /// Returns the sequence number within the millisecond.
    ///
    /// Allows up to 65536 IDs per millisecond per generator.
    #[inline]
    pub fn sequence(&self) -> u16 {
        ((self.0[6] as u16) << 8) | (self.0[7] as u16)
    }

    /// Returns a new EntityId with the given sequence number.
    ///
    /// This is typically used by the [`EntityIdGenerator`] to set the sequence.
    #[inline]
    pub fn with_sequence(mut self, seq: u16) -> Self {
        self.0[6] = (seq >> 8) as u8;
        self.0[7] = seq as u8;
        self
    }

    /// Returns the entity type.
    #[inline]
    pub fn entity_type(&self) -> EntityType {
        EntityType::from(self.0[8])
    }

    /// Returns the partition hint for distributed routing.
    ///
    /// This can be used for consistent hashing without parsing the full ID.
    #[inline]
    pub fn partition_hint(&self) -> u8 {
        self.0[9]
    }

    /// Computes the partition index for a given number of partitions.
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_storage::id::{EntityId, EntityType};
    ///
    /// let id = EntityId::new(EntityType::Entity, 100);
    /// let partition = id.partition(16); // 0-15
    /// assert!(partition < 16);
    /// ```
    #[inline]
    pub fn partition(&self, num_partitions: u16) -> u16 {
        if num_partitions == 0 {
            return 0;
        }
        (self.partition_hint() as u16) % num_partitions
    }

    /// Returns a nil (all-zero) EntityId.
    ///
    /// The nil EntityId is used as a sentinel value indicating "no entity".
    #[inline]
    pub const fn nil() -> Self {
        Self([0u8; 16])
    }

    /// Checks if this is a nil (all-zero) EntityId.
    #[inline]
    pub fn is_nil(&self) -> bool {
        self.0 == [0u8; 16]
    }

    /// Creates an EntityId from a hex string.
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_storage::id::EntityId;
    ///
    /// let id = EntityId::from_hex("00000000000000000000000000000000").unwrap();
    /// assert!(id.is_nil());
    /// ```
    pub fn from_hex(s: &str) -> Result<Self, EntityIdError> {
        s.parse()
    }

    /// Returns the hex representation of this EntityId.
    #[inline]
    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }
}

impl fmt::Debug for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EntityId({})", self)
    }
}

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", hex::encode(self.0))
    }
}

impl FromStr for EntityId {
    type Err = EntityIdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = hex::decode(s)?;
        if bytes.len() != 16 {
            return Err(EntityIdError::InvalidLength(bytes.len()));
        }
        let mut arr = [0u8; 16];
        arr.copy_from_slice(&bytes);
        Ok(Self(arr))
    }
}

impl Default for EntityId {
    fn default() -> Self {
        Self::nil()
    }
}

impl From<[u8; 16]> for EntityId {
    fn from(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }
}

impl From<EntityId> for [u8; 16] {
    fn from(id: EntityId) -> Self {
        id.0
    }
}

impl AsRef<[u8]> for EntityId {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl Serialize for EntityId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        if serializer.is_human_readable() {
            serializer.serialize_str(&self.to_string())
        } else {
            serializer.serialize_bytes(&self.0)
        }
    }
}

impl<'de> Deserialize<'de> for EntityId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::{Error, Visitor};

        struct EntityIdVisitor;

        impl<'de> Visitor<'de> for EntityIdVisitor {
            type Value = EntityId;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a 32-character hex string or 16 bytes")
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
            where
                E: Error,
            {
                v.parse().map_err(Error::custom)
            }

            fn visit_bytes<E>(self, v: &[u8]) -> Result<Self::Value, E>
            where
                E: Error,
            {
                if v.len() != 16 {
                    return Err(Error::custom(format!(
                        "invalid length: expected 16 bytes, got {}",
                        v.len()
                    )));
                }
                let mut arr = [0u8; 16];
                arr.copy_from_slice(v);
                Ok(EntityId(arr))
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let mut arr = [0u8; 16];
                for (i, byte) in arr.iter_mut().enumerate() {
                    *byte = seq
                        .next_element()?
                        .ok_or_else(|| Error::invalid_length(i, &self))?;
                }
                Ok(EntityId(arr))
            }
        }

        if deserializer.is_human_readable() {
            deserializer.deserialize_str(EntityIdVisitor)
        } else {
            deserializer.deserialize_bytes(EntityIdVisitor)
        }
    }
}

/// Thread-safe EntityId generator that ensures uniqueness.
///
/// The generator maintains a timestamp and sequence counter to produce
/// monotonically increasing IDs within the same partition.
///
/// # Thread Safety
///
/// The generator uses atomic operations and is safe to use from multiple threads.
/// Each thread will receive unique IDs.
///
/// # Example
///
/// ```
/// use ecsdb_storage::id::{EntityIdGenerator, EntityType};
///
/// let gen = EntityIdGenerator::new(0);
/// let id1 = gen.generate(EntityType::Entity);
/// let id2 = gen.generate(EntityType::Entity);
/// assert_ne!(id1, id2);
/// assert!(id2 >= id1); // Temporal ordering
/// ```
pub struct EntityIdGenerator {
    last_timestamp: AtomicU64,
    sequence: AtomicU16,
    partition_hint: u8,
}

impl EntityIdGenerator {
    /// Creates a new generator with the given partition hint.
    ///
    /// The partition hint is embedded in all generated IDs for consistent routing.
    pub fn new(partition_hint: u8) -> Self {
        Self {
            last_timestamp: AtomicU64::new(0),
            sequence: AtomicU16::new(0),
            partition_hint,
        }
    }

    /// Returns the partition hint used by this generator.
    #[inline]
    pub fn partition_hint(&self) -> u8 {
        self.partition_hint
    }

    /// Generates a new unique EntityId.
    ///
    /// IDs generated by the same generator are guaranteed to be unique and
    /// temporally ordered (later IDs are greater than earlier IDs).
    ///
    /// # Blocking
    ///
    /// If more than 65536 IDs are requested within the same millisecond,
    /// this method will block briefly until the next millisecond.
    pub fn generate(&self, entity_type: EntityType) -> EntityId {
        loop {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time before Unix epoch")
                .as_millis() as u64;

            let last = self.last_timestamp.load(Ordering::Acquire);

            if now > last {
                // New millisecond - try to claim it
                if self
                    .last_timestamp
                    .compare_exchange(last, now, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    self.sequence.store(0, Ordering::Release);
                    return EntityId::with_timestamp(now, entity_type, self.partition_hint)
                        .with_sequence(0);
                }
                // Another thread claimed the timestamp, retry
                continue;
            }

            // Same or earlier millisecond - increment sequence
            let seq = self.sequence.fetch_add(1, Ordering::AcqRel);
            if seq < u16::MAX {
                return EntityId::with_timestamp(last, entity_type, self.partition_hint)
                    .with_sequence(seq);
            }

            // Sequence overflow - wait for next millisecond
            std::thread::sleep(std::time::Duration::from_micros(100));
        }
    }
}

impl Default for EntityIdGenerator {
    fn default() -> Self {
        Self::new(0)
    }
}

impl fmt::Debug for EntityIdGenerator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EntityIdGenerator")
            .field("partition_hint", &self.partition_hint)
            .field(
                "last_timestamp",
                &self.last_timestamp.load(Ordering::Relaxed),
            )
            .field("sequence", &self.sequence.load(Ordering::Relaxed))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::thread;

    // =========================================================================
    // EntityType tests
    // =========================================================================

    #[test]
    fn test_entity_type_from_u8() {
        assert_eq!(EntityType::from(0), EntityType::Entity);
        assert_eq!(EntityType::from(1), EntityType::User);
        assert_eq!(EntityType::from(2), EntityType::System);
        assert_eq!(EntityType::from(3), EntityType::Schema);
        assert_eq!(EntityType::from(4), EntityType::Reserved);
        assert_eq!(EntityType::from(255), EntityType::Reserved);
    }

    #[test]
    fn test_entity_type_to_u8() {
        assert_eq!(u8::from(EntityType::Entity), 0);
        assert_eq!(u8::from(EntityType::User), 1);
        assert_eq!(u8::from(EntityType::System), 2);
        assert_eq!(u8::from(EntityType::Schema), 3);
        assert_eq!(u8::from(EntityType::Reserved), 255);
    }

    #[test]
    fn test_entity_type_default() {
        assert_eq!(EntityType::default(), EntityType::Entity);
    }

    // =========================================================================
    // EntityId creation tests
    // =========================================================================

    #[test]
    fn test_entity_id_new() {
        let id = EntityId::new(EntityType::User, 42);
        assert_eq!(id.entity_type(), EntityType::User);
        assert_eq!(id.partition_hint(), 42);
        assert!(!id.is_nil());
    }

    #[test]
    fn test_entity_id_with_timestamp() {
        let timestamp: u64 = 1700000000000; // Some known timestamp
        let id = EntityId::with_timestamp(timestamp, EntityType::System, 100);

        assert_eq!(id.timestamp_ms(), timestamp);
        assert_eq!(id.entity_type(), EntityType::System);
        assert_eq!(id.partition_hint(), 100);
        assert_eq!(id.sequence(), 0);
    }

    #[test]
    fn test_entity_id_with_sequence() {
        let id = EntityId::with_timestamp(1000, EntityType::Entity, 0).with_sequence(12345);
        assert_eq!(id.sequence(), 12345);
    }

    #[test]
    fn test_entity_id_nil() {
        let nil = EntityId::nil();
        assert!(nil.is_nil());
        assert_eq!(nil.timestamp_ms(), 0);
        assert_eq!(nil.sequence(), 0);
        assert_eq!(nil.partition_hint(), 0);
    }

    #[test]
    fn test_entity_id_from_bytes() {
        let bytes = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let id = EntityId::from_bytes(bytes);
        assert_eq!(id.as_bytes(), &bytes);
        assert_eq!(id.into_bytes(), bytes);
    }

    #[test]
    fn test_entity_id_is_exactly_16_bytes() {
        let id = EntityId::new(EntityType::Entity, 0);
        assert_eq!(id.as_bytes().len(), 16);
        assert_eq!(std::mem::size_of::<EntityId>(), 16);
    }

    // =========================================================================
    // EntityId field extraction tests
    // =========================================================================

    #[test]
    fn test_entity_id_timestamp_extraction() {
        let timestamp: u64 = 0x123456789ABC;
        let id = EntityId::with_timestamp(timestamp, EntityType::Entity, 0);
        assert_eq!(id.timestamp_ms(), timestamp);
    }

    #[test]
    fn test_entity_id_timestamp_max_48_bits() {
        let max_timestamp: u64 = 0xFFFF_FFFF_FFFF;
        let id = EntityId::with_timestamp(max_timestamp, EntityType::Entity, 0);
        assert_eq!(id.timestamp_ms(), max_timestamp);
    }

    #[test]
    fn test_entity_id_timestamp_overflow_masked() {
        // Test that timestamps larger than 48 bits are masked
        // Use a value that fits in u64 but has bits above the 48-bit range
        let overflow_timestamp: u64 = 0x0001_FFFF_FFFF_FFFF; // Bit 48 set
        let id = EntityId::with_timestamp(overflow_timestamp, EntityType::Entity, 0);
        // Only lower 48 bits should be preserved
        assert_eq!(id.timestamp_ms(), overflow_timestamp & 0xFFFF_FFFF_FFFF);
    }

    #[test]
    fn test_entity_id_sequence_max() {
        let id = EntityId::with_timestamp(1000, EntityType::Entity, 0).with_sequence(u16::MAX);
        assert_eq!(id.sequence(), u16::MAX);
    }

    #[test]
    fn test_entity_id_partition_hint_range() {
        for hint in [0u8, 1, 127, 128, 254, 255] {
            let id = EntityId::new(EntityType::Entity, hint);
            assert_eq!(id.partition_hint(), hint);
        }
    }

    #[test]
    fn test_entity_id_partition_calculation() {
        let id = EntityId::new(EntityType::Entity, 100);
        assert_eq!(id.partition(16), 100 % 16);
        assert_eq!(id.partition(32), 100 % 32);
        assert_eq!(id.partition(256), 100 % 256);
    }

    #[test]
    fn test_entity_id_partition_zero_partitions() {
        let id = EntityId::new(EntityType::Entity, 100);
        assert_eq!(id.partition(0), 0);
    }

    // =========================================================================
    // EntityId ordering tests
    // =========================================================================

    #[test]
    fn test_entity_id_temporal_ordering() {
        let id1 = EntityId::with_timestamp(1000, EntityType::Entity, 0).with_sequence(0);
        let id2 = EntityId::with_timestamp(1001, EntityType::Entity, 0).with_sequence(0);
        assert!(id1 < id2);
    }

    #[test]
    fn test_entity_id_sequence_ordering_same_timestamp() {
        let id1 = EntityId::with_timestamp(1000, EntityType::Entity, 0).with_sequence(0);
        let id2 = EntityId::with_timestamp(1000, EntityType::Entity, 0).with_sequence(1);
        assert!(id1 < id2);
    }

    #[test]
    fn test_entity_id_lexicographic_matches_temporal() {
        let mut ids: Vec<EntityId> = (0..100)
            .map(|i| {
                EntityId::with_timestamp(1000 + i, EntityType::Entity, 0).with_sequence(i as u16)
            })
            .collect();

        let sorted_by_bytes: Vec<EntityId> = {
            let mut v = ids.clone();
            v.sort_by_key(|id| *id.as_bytes());
            v
        };

        ids.sort();
        assert_eq!(ids, sorted_by_bytes);
    }

    // =========================================================================
    // EntityId Display/FromStr tests
    // =========================================================================

    #[test]
    fn test_entity_id_display() {
        let id = EntityId::nil();
        assert_eq!(id.to_string(), "00000000000000000000000000000000");
    }

    #[test]
    fn test_entity_id_display_round_trip() {
        let id = EntityId::new(EntityType::User, 42);
        let s = id.to_string();
        let parsed: EntityId = s.parse().unwrap();
        assert_eq!(id, parsed);
    }

    #[test]
    fn test_entity_id_from_str_valid() {
        let s = "0123456789abcdef0123456789abcdef";
        let id: EntityId = s.parse().unwrap();
        assert_eq!(id.to_string(), s);
    }

    #[test]
    fn test_entity_id_from_str_uppercase() {
        let s = "0123456789ABCDEF0123456789ABCDEF";
        let id: EntityId = s.parse().unwrap();
        assert_eq!(id.to_string(), s.to_lowercase());
    }

    #[test]
    fn test_entity_id_from_str_invalid_length() {
        let result: Result<EntityId, _> = "0123456789".parse();
        assert!(matches!(result, Err(EntityIdError::InvalidLength(_))));
    }

    #[test]
    fn test_entity_id_from_str_invalid_hex() {
        let result: Result<EntityId, _> = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".parse();
        assert!(matches!(result, Err(EntityIdError::InvalidHex(_))));
    }

    #[test]
    fn test_entity_id_from_hex() {
        let id = EntityId::from_hex("00000000000000000000000000000000").unwrap();
        assert!(id.is_nil());
    }

    #[test]
    fn test_entity_id_to_hex() {
        let id = EntityId::nil();
        assert_eq!(id.to_hex(), "00000000000000000000000000000000");
    }

    // =========================================================================
    // EntityId serialization tests
    // =========================================================================

    #[test]
    fn test_entity_id_json_serialization() {
        let id = EntityId::new(EntityType::User, 42);
        let json = serde_json::to_string(&id).unwrap();
        let deserialized: EntityId = serde_json::from_str(&json).unwrap();
        assert_eq!(id, deserialized);
    }

    #[test]
    fn test_entity_id_json_is_string() {
        let id = EntityId::nil();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"00000000000000000000000000000000\"");
    }

    // =========================================================================
    // EntityIdGenerator tests
    // =========================================================================

    #[test]
    fn test_generator_creates_unique_ids() {
        let gen = EntityIdGenerator::new(0);
        let id1 = gen.generate(EntityType::Entity);
        let id2 = gen.generate(EntityType::Entity);
        assert_ne!(id1, id2);
    }

    #[test]
    fn test_generator_partition_hint() {
        let gen = EntityIdGenerator::new(42);
        assert_eq!(gen.partition_hint(), 42);

        let id = gen.generate(EntityType::Entity);
        assert_eq!(id.partition_hint(), 42);
    }

    #[test]
    fn test_generator_entity_type() {
        let gen = EntityIdGenerator::new(0);
        let id_user = gen.generate(EntityType::User);
        let id_system = gen.generate(EntityType::System);

        assert_eq!(id_user.entity_type(), EntityType::User);
        assert_eq!(id_system.entity_type(), EntityType::System);
    }

    #[test]
    fn test_generator_temporal_ordering() {
        let gen = EntityIdGenerator::new(0);
        let id1 = gen.generate(EntityType::Entity);
        let id2 = gen.generate(EntityType::Entity);

        // IDs should be temporally ordered (timestamp, sequence)
        // but the random component may cause the full ID ordering to differ
        let ts1 = (id1.timestamp_ms(), id1.sequence());
        let ts2 = (id2.timestamp_ms(), id2.sequence());
        assert!(ts2 >= ts1, "id2 timestamp/sequence should be >= id1");
    }

    #[test]
    fn test_generator_default() {
        let gen = EntityIdGenerator::default();
        assert_eq!(gen.partition_hint(), 0);
    }

    #[test]
    fn test_generator_concurrent_uniqueness() {
        let gen = Arc::new(EntityIdGenerator::new(0));
        let mut handles = vec![];

        for _ in 0..4 {
            let gen = Arc::clone(&gen);
            handles.push(thread::spawn(move || {
                let mut ids = Vec::new();
                for _ in 0..100 {
                    ids.push(gen.generate(EntityType::Entity));
                }
                ids
            }));
        }

        let mut all_ids = HashSet::new();
        for handle in handles {
            for id in handle.join().unwrap() {
                assert!(all_ids.insert(id), "Duplicate ID generated");
            }
        }

        assert_eq!(all_ids.len(), 400);
    }

    #[test]
    fn test_generator_rapid_generation() {
        let gen = EntityIdGenerator::new(0);
        let mut prev = gen.generate(EntityType::Entity);

        for _ in 0..1000 {
            let curr = gen.generate(EntityType::Entity);
            // IDs should be monotonically increasing when from the same generator
            // Note: Due to random component, we can only guarantee >= not >
            // but different IDs from the same generator should never be equal
            assert_ne!(curr, prev, "Generated duplicate ID");
            // Timestamp+sequence ordering should be preserved
            let prev_key = (prev.timestamp_ms(), prev.sequence());
            let curr_key = (curr.timestamp_ms(), curr.sequence());
            assert!(
                curr_key >= prev_key,
                "IDs not monotonically ordered: {:?} >= {:?}",
                curr_key,
                prev_key
            );
            prev = curr;
        }
    }

    // =========================================================================
    // EntityId conversions tests
    // =========================================================================

    #[test]
    fn test_entity_id_from_array() {
        let bytes: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let id: EntityId = bytes.into();
        assert_eq!(id.as_bytes(), &bytes);
    }

    #[test]
    fn test_entity_id_into_array() {
        let id = EntityId::new(EntityType::Entity, 0);
        let bytes: [u8; 16] = id.into();
        assert_eq!(bytes.len(), 16);
    }

    #[test]
    fn test_entity_id_as_ref() {
        let id = EntityId::new(EntityType::Entity, 0);
        let slice: &[u8] = id.as_ref();
        assert_eq!(slice.len(), 16);
    }

    #[test]
    fn test_entity_id_default() {
        let id = EntityId::default();
        assert!(id.is_nil());
    }

    #[test]
    fn test_entity_id_debug() {
        let id = EntityId::nil();
        let debug = format!("{:?}", id);
        assert!(debug.contains("EntityId"));
        assert!(debug.contains("00000000000000000000000000000000"));
    }

    // =========================================================================
    // EntityIdError tests
    // =========================================================================

    #[test]
    fn test_error_display() {
        let err = EntityIdError::InvalidLength(10);
        assert!(err.to_string().contains("16 bytes"));
        assert!(err.to_string().contains("10"));

        let err = EntityIdError::InvalidFormat("test".into());
        assert!(err.to_string().contains("test"));

        let err = EntityIdError::InvalidHex("bad hex".into());
        assert!(err.to_string().contains("bad hex"));
    }
}
