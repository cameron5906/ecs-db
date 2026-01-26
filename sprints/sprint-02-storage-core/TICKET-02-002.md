# TICKET-02-002: EntityId Type with Partition Support

## Metadata
- **Sprint:** 02
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-02-008
- **Blocks:** TICKET-02-001, TICKET-02-003, TICKET-02-005, TICKET-02-009

## Description
Define a 128-bit `EntityId` type that provides globally unique identification with embedded partition hints for distributed routing. The ID encodes timestamp, sequence, entity type, and partition information to enable efficient sorting, partitioning, and time-based queries without additional lookups.

## Acceptance Criteria
- [x] EntityId is exactly 128 bits (16 bytes)
- [x] Partition hint extractable without external lookup
- [x] Timestamp component enables time-range queries
- [x] Sequence component ensures uniqueness within same millisecond
- [x] Entity type encoded for type-aware routing
- [x] Lexicographic byte ordering matches temporal ordering
- [x] Display and FromStr implementations for human-readable format
- [x] Serde serialization supports both binary and string formats

## Technical Details

### Data Structures
```rust
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Error type for EntityId parsing
#[derive(Debug, Error)]
pub enum EntityIdError {
    #[error("invalid entity ID format: {0}")]
    InvalidFormat(String),
    #[error("invalid entity ID length: expected 16 bytes, got {0}")]
    InvalidLength(usize),
    #[error("invalid hex encoding: {0}")]
    InvalidHex(#[from] hex::FromHexError),
}

/// Entity type discriminator (8 bits)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum EntityType {
    /// Standard entity
    Entity = 0,
    /// User entity
    User = 1,
    /// System entity
    System = 2,
    /// Schema entity
    Schema = 3,
    /// Reserved for future use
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

/// 128-bit globally unique entity identifier with partition support
///
/// Layout (128 bits total):
/// - Bits 127-80 (48 bits): Timestamp in milliseconds since epoch
/// - Bits 79-64 (16 bits): Sequence number within millisecond
/// - Bits 63-56 (8 bits): Entity type discriminator
/// - Bits 55-48 (8 bits): Partition hint (0-255)
/// - Bits 47-0 (48 bits): Random component for uniqueness
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityId([u8; 16]);

impl EntityId {
    /// Creates a new EntityId with the current timestamp
    pub fn new(entity_type: EntityType, partition_hint: u8) -> Self {
        Self::with_timestamp(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
            entity_type,
            partition_hint,
        )
    }

    /// Creates an EntityId with a specific timestamp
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

        // Sequence (16 bits) - initialized to 0, incremented by generator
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

    /// Creates an EntityId from raw bytes
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// Returns the raw bytes of this EntityId
    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// Returns the timestamp component in milliseconds since Unix epoch
    pub fn timestamp_ms(&self) -> u64 {
        ((self.0[0] as u64) << 40)
            | ((self.0[1] as u64) << 32)
            | ((self.0[2] as u64) << 24)
            | ((self.0[3] as u64) << 16)
            | ((self.0[4] as u64) << 8)
            | (self.0[5] as u64)
    }

    /// Returns the sequence number within the millisecond
    pub fn sequence(&self) -> u16 {
        ((self.0[6] as u16) << 8) | (self.0[7] as u16)
    }

    /// Sets the sequence number (used by ID generator)
    pub fn with_sequence(mut self, seq: u16) -> Self {
        self.0[6] = (seq >> 8) as u8;
        self.0[7] = seq as u8;
        self
    }

    /// Returns the entity type
    pub fn entity_type(&self) -> EntityType {
        EntityType::from(self.0[8])
    }

    /// Returns the partition hint for distributed routing
    pub fn partition_hint(&self) -> u8 {
        self.0[9]
    }

    /// Computes the partition for a given number of partitions
    pub fn partition(&self, num_partitions: u16) -> u16 {
        (self.partition_hint() as u16) % num_partitions
    }

    /// Returns a nil/zero EntityId
    pub const fn nil() -> Self {
        Self([0u8; 16])
    }

    /// Checks if this is a nil EntityId
    pub fn is_nil(&self) -> bool {
        self.0 == [0u8; 16]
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
        if deserializer.is_human_readable() {
            let s = String::deserialize(deserializer)?;
            s.parse().map_err(serde::de::Error::custom)
        } else {
            let bytes = <[u8; 16]>::deserialize(deserializer)?;
            Ok(Self(bytes))
        }
    }
}

/// Thread-safe EntityId generator that ensures uniqueness
pub struct EntityIdGenerator {
    last_timestamp: std::sync::atomic::AtomicU64,
    sequence: std::sync::atomic::AtomicU16,
    partition_hint: u8,
}

impl EntityIdGenerator {
    /// Creates a new generator with the given partition hint
    pub fn new(partition_hint: u8) -> Self {
        Self {
            last_timestamp: std::sync::atomic::AtomicU64::new(0),
            sequence: std::sync::atomic::AtomicU16::new(0),
            partition_hint,
        }
    }

    /// Generates a new unique EntityId
    pub fn generate(&self, entity_type: EntityType) -> EntityId {
        use std::sync::atomic::Ordering;

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;

        let last = self.last_timestamp.load(Ordering::Acquire);

        let (timestamp, seq) = if now > last {
            self.last_timestamp.store(now, Ordering::Release);
            self.sequence.store(0, Ordering::Release);
            (now, 0)
        } else {
            let seq = self.sequence.fetch_add(1, Ordering::AcqRel);
            if seq == u16::MAX {
                std::thread::sleep(std::time::Duration::from_millis(1));
                return self.generate(entity_type);
            }
            (last, seq)
        };

        EntityId::with_timestamp(timestamp, entity_type, self.partition_hint)
            .with_sequence(seq)
    }
}
```

### Implementation Notes
- The 48-bit timestamp supports dates until year 10889
- Sequence number allows 65536 IDs per millisecond per generator
- Partition hint enables consistent hashing without ID parsing
- Lexicographic byte ordering ensures temporal sorting
- Random component prevents ID guessing attacks
- Generator is thread-safe using atomics

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/id.rs` | Create | EntityId and EntityIdGenerator definitions |
| `ecsdb-storage/src/lib.rs` | Modify | Export id module |
| `ecsdb-storage/Cargo.toml` | Modify | Add hex and rand dependencies |

## Testing Requirements
- [x] Unit test: EntityId creation and field extraction
- [x] Unit test: Timestamp ordering matches byte ordering
- [x] Unit test: Partition hint extraction
- [x] Unit test: Display and FromStr round-trip
- [x] Unit test: Serde JSON serialization (human readable)
- [ ] Unit test: Serde bincode serialization (binary) - deferred, bincode not in deps
- [x] Unit test: EntityIdGenerator uniqueness under contention
- [ ] Benchmark: ID generation throughput - deferred

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass
- [x] Documentation added for all public items
- [x] ID generation is thread-safe
- [x] Lexicographic ordering verified
