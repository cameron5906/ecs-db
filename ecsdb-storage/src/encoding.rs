//! Key encoding utilities.
//!
//! This module provides utilities for encoding keys in a lexicographically
//! sortable format suitable for the underlying storage engine. Keys are
//! encoded to enable efficient range scans and prefix queries.
//!
//! # Encoding Principles
//!
//! - **Big-endian integers**: Ensures lexicographic = numeric ordering
//! - **Signed integer XOR**: Flips sign bit for correct ordering of negative numbers
//! - **Null-byte escaping**: Allows variable-length strings in composite keys
//! - **Key prefixes**: Distinguishes different key types for safe interleaving
//!
//! # Key Types
//!
//! | Prefix | Type | Layout |
//! |--------|------|--------|
//! | 0x01 | Entity | prefix + entity_id (16 bytes) |
//! | 0x02 | Edge Forward | prefix + source_id + type + target_id |
//! | 0x03 | Edge Reverse | prefix + target_id + type + source_id |
//! | 0x04 | Component | prefix + entity_id + component_name |
//! | 0x05 | Index | prefix + ... (index-specific) |
//! | 0x10 | Metadata | prefix + ... (metadata-specific) |
//!
//! # Example
//!
//! ```
//! use ecsdb_storage::encoding::{encode_entity_key, decode_entity_key};
//! use ecsdb_storage::id::{EntityId, EntityType};
//!
//! let id = EntityId::new(EntityType::Entity, 0);
//! let encoded = encode_entity_key(id);
//! let decoded = decode_entity_key(&encoded).unwrap();
//! assert_eq!(id, decoded);
//! ```
//!
//! Implementation: TICKET-02-009

use bytes::{BufMut, Bytes, BytesMut};
use thiserror::Error;

use crate::edge::{EdgeKey, EdgeType};
use crate::id::EntityId;

/// Error type for encoding/decoding operations.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum EncodingError {
    /// Buffer is too small to hold the required data.
    #[error("buffer too small: need {needed}, have {available}")]
    BufferTooSmall {
        /// Minimum number of bytes needed.
        needed: usize,
        /// Actual number of bytes available.
        available: usize,
    },

    /// Invalid key prefix encountered.
    #[error("invalid key prefix: expected {expected:#04x}, got {actual:#04x}")]
    InvalidPrefix {
        /// Expected prefix byte.
        expected: u8,
        /// Actual prefix byte found.
        actual: u8,
    },

    /// Invalid escape sequence in encoded string.
    #[error("invalid escape sequence at position {0}")]
    InvalidEscape(usize),

    /// Unexpected end of input while decoding.
    #[error("unexpected end of input")]
    UnexpectedEnd,

    /// Invalid UTF-8 sequence in decoded string.
    #[error("invalid UTF-8 at position {0}")]
    InvalidUtf8(usize),
}

/// Result type for encoding/decoding operations.
pub type EncodingResult<T> = Result<T, EncodingError>;

/// Key prefix bytes for different key types.
///
/// These prefixes ensure that different key types are stored in
/// separate ranges and can be efficiently scanned.
pub mod prefix {
    /// Entity key prefix (0x01).
    pub const ENTITY: u8 = 0x01;
    /// Edge forward index prefix (source → target) (0x02).
    pub const EDGE_FORWARD: u8 = 0x02;
    /// Edge reverse index prefix (target → source) (0x03).
    pub const EDGE_REVERSE: u8 = 0x03;
    /// Component key prefix (0x04).
    pub const COMPONENT: u8 = 0x04;
    /// Index entry prefix (0x05).
    pub const INDEX: u8 = 0x05;
    /// Metadata key prefix (0x10).
    pub const META: u8 = 0x10;
}

/// Escape bytes for string encoding.
mod escape {
    /// Escape byte (0x00).
    pub const ESCAPE: u8 = 0x00;
    /// Escaped null: 0x00 → 0x00 0x01.
    pub const NULL: u8 = 0x01;
    /// String terminator: 0x00 0x00.
    pub const TERM: u8 = 0x00;
}

// =============================================================================
// Entity Key Encoding
// =============================================================================

/// Encodes an EntityId to a lexicographically sortable byte sequence.
///
/// Format: `[prefix:1][entity_id:16]` = 17 bytes
///
/// # Example
///
/// ```
/// use ecsdb_storage::encoding::encode_entity_key;
/// use ecsdb_storage::id::{EntityId, EntityType};
///
/// let id = EntityId::new(EntityType::User, 5);
/// let encoded = encode_entity_key(id);
/// assert_eq!(encoded.len(), 17);
/// assert_eq!(encoded[0], 0x01); // ENTITY prefix
/// ```
pub fn encode_entity_key(id: EntityId) -> Bytes {
    let mut buf = BytesMut::with_capacity(17);
    buf.put_u8(prefix::ENTITY);
    buf.put_slice(id.as_bytes());
    buf.freeze()
}

/// Decodes an EntityId from a byte sequence.
///
/// # Errors
///
/// Returns an error if:
/// - The buffer is too small (< 17 bytes)
/// - The prefix byte is not `ENTITY` (0x01)
///
/// # Example
///
/// ```
/// use ecsdb_storage::encoding::{encode_entity_key, decode_entity_key};
/// use ecsdb_storage::id::{EntityId, EntityType};
///
/// let id = EntityId::new(EntityType::Entity, 0);
/// let encoded = encode_entity_key(id);
/// let decoded = decode_entity_key(&encoded).unwrap();
/// assert_eq!(id, decoded);
/// ```
pub fn decode_entity_key(bytes: &[u8]) -> EncodingResult<EntityId> {
    if bytes.len() < 17 {
        return Err(EncodingError::BufferTooSmall {
            needed: 17,
            available: bytes.len(),
        });
    }

    if bytes[0] != prefix::ENTITY {
        return Err(EncodingError::InvalidPrefix {
            expected: prefix::ENTITY,
            actual: bytes[0],
        });
    }

    let mut id_bytes = [0u8; 16];
    id_bytes.copy_from_slice(&bytes[1..17]);
    Ok(EntityId::from_bytes(id_bytes))
}

// =============================================================================
// Edge Key Encoding
// =============================================================================

/// Encodes an edge key for forward index (source → target lookup).
///
/// Format: `[prefix:1][source_id:16][edge_type:var][target_id:16]`
///
/// The forward index enables efficient queries like "all edges from entity X".
///
/// # Example
///
/// ```
/// use ecsdb_storage::encoding::encode_edge_forward_key;
/// use ecsdb_storage::edge::{EdgeKey, EdgeType};
/// use ecsdb_storage::id::{EntityId, EntityType};
///
/// let source = EntityId::new(EntityType::User, 0);
/// let target = EntityId::new(EntityType::Entity, 0);
/// let key = EdgeKey::new(source, target, "owns");
/// let encoded = encode_edge_forward_key(&key);
/// assert_eq!(encoded[0], 0x02); // EDGE_FORWARD prefix
/// ```
pub fn encode_edge_forward_key(key: &EdgeKey) -> Bytes {
    let type_len = key.edge_type.as_str().len();
    // prefix(1) + source(16) + type(var+2) + target(16)
    let mut buf = BytesMut::with_capacity(35 + type_len);
    buf.put_u8(prefix::EDGE_FORWARD);
    buf.put_slice(key.source_id.as_bytes());
    encode_string(&mut buf, key.edge_type.as_str());
    buf.put_slice(key.target_id.as_bytes());
    buf.freeze()
}

/// Encodes an edge key for reverse index (target → source lookup).
///
/// Format: `[prefix:1][target_id:16][edge_type:var][source_id:16]`
///
/// The reverse index enables efficient queries like "all edges to entity X".
///
/// # Example
///
/// ```
/// use ecsdb_storage::encoding::encode_edge_reverse_key;
/// use ecsdb_storage::edge::{EdgeKey, EdgeType};
/// use ecsdb_storage::id::{EntityId, EntityType};
///
/// let source = EntityId::new(EntityType::User, 0);
/// let target = EntityId::new(EntityType::Entity, 0);
/// let key = EdgeKey::new(source, target, "owns");
/// let encoded = encode_edge_reverse_key(&key);
/// assert_eq!(encoded[0], 0x03); // EDGE_REVERSE prefix
/// ```
pub fn encode_edge_reverse_key(key: &EdgeKey) -> Bytes {
    let type_len = key.edge_type.as_str().len();
    // prefix(1) + target(16) + type(var+2) + source(16)
    let mut buf = BytesMut::with_capacity(35 + type_len);
    buf.put_u8(prefix::EDGE_REVERSE);
    buf.put_slice(key.target_id.as_bytes());
    encode_string(&mut buf, key.edge_type.as_str());
    buf.put_slice(key.source_id.as_bytes());
    buf.freeze()
}

/// Decodes a forward edge key.
///
/// # Errors
///
/// Returns an error if:
/// - The buffer is too small
/// - The prefix is not `EDGE_FORWARD`
/// - The edge type string is malformed
pub fn decode_edge_forward_key(bytes: &[u8]) -> EncodingResult<EdgeKey> {
    // Minimum: prefix(1) + source(16) + empty_string(2) + target(16) = 35
    if bytes.len() < 35 {
        return Err(EncodingError::BufferTooSmall {
            needed: 35,
            available: bytes.len(),
        });
    }

    if bytes[0] != prefix::EDGE_FORWARD {
        return Err(EncodingError::InvalidPrefix {
            expected: prefix::EDGE_FORWARD,
            actual: bytes[0],
        });
    }

    let mut cursor = 1;

    // Source ID
    let mut source_bytes = [0u8; 16];
    source_bytes.copy_from_slice(&bytes[cursor..cursor + 16]);
    let source_id = EntityId::from_bytes(source_bytes);
    cursor += 16;

    // Edge type (escaped string)
    let (edge_type_str, consumed) = decode_string(&bytes[cursor..])?;
    let edge_type = EdgeType::new(edge_type_str);
    cursor += consumed;

    // Target ID
    if bytes.len() < cursor + 16 {
        return Err(EncodingError::UnexpectedEnd);
    }
    let mut target_bytes = [0u8; 16];
    target_bytes.copy_from_slice(&bytes[cursor..cursor + 16]);
    let target_id = EntityId::from_bytes(target_bytes);

    Ok(EdgeKey {
        source_id,
        target_id,
        edge_type,
    })
}

/// Decodes a reverse edge key.
///
/// # Errors
///
/// Returns an error if:
/// - The buffer is too small
/// - The prefix is not `EDGE_REVERSE`
/// - The edge type string is malformed
pub fn decode_edge_reverse_key(bytes: &[u8]) -> EncodingResult<EdgeKey> {
    // Minimum: prefix(1) + target(16) + empty_string(2) + source(16) = 35
    if bytes.len() < 35 {
        return Err(EncodingError::BufferTooSmall {
            needed: 35,
            available: bytes.len(),
        });
    }

    if bytes[0] != prefix::EDGE_REVERSE {
        return Err(EncodingError::InvalidPrefix {
            expected: prefix::EDGE_REVERSE,
            actual: bytes[0],
        });
    }

    let mut cursor = 1;

    // Target ID (first in reverse key)
    let mut target_bytes = [0u8; 16];
    target_bytes.copy_from_slice(&bytes[cursor..cursor + 16]);
    let target_id = EntityId::from_bytes(target_bytes);
    cursor += 16;

    // Edge type (escaped string)
    let (edge_type_str, consumed) = decode_string(&bytes[cursor..])?;
    let edge_type = EdgeType::new(edge_type_str);
    cursor += consumed;

    // Source ID (last in reverse key)
    if bytes.len() < cursor + 16 {
        return Err(EncodingError::UnexpectedEnd);
    }
    let mut source_bytes = [0u8; 16];
    source_bytes.copy_from_slice(&bytes[cursor..cursor + 16]);
    let source_id = EntityId::from_bytes(source_bytes);

    Ok(EdgeKey {
        source_id,
        target_id,
        edge_type,
    })
}

// =============================================================================
// Component Key Encoding
// =============================================================================

/// Encodes a component key (entity_id + component_name).
///
/// Format: `[prefix:1][entity_id:16][component_name:var]`
///
/// This enables efficient lookup of all components for an entity.
///
/// # Example
///
/// ```
/// use ecsdb_storage::encoding::encode_component_key;
/// use ecsdb_storage::id::{EntityId, EntityType};
///
/// let id = EntityId::new(EntityType::Entity, 0);
/// let encoded = encode_component_key(id, "Position");
/// assert_eq!(encoded[0], 0x04); // COMPONENT prefix
/// ```
pub fn encode_component_key(entity_id: EntityId, component_name: &str) -> Bytes {
    // prefix(1) + entity_id(16) + name(var+2)
    let mut buf = BytesMut::with_capacity(19 + component_name.len());
    buf.put_u8(prefix::COMPONENT);
    buf.put_slice(entity_id.as_bytes());
    encode_string(&mut buf, component_name);
    buf.freeze()
}

/// Decodes a component key to extract the entity ID and component name.
///
/// # Errors
///
/// Returns an error if:
/// - The buffer is too small
/// - The prefix is not `COMPONENT`
/// - The component name string is malformed
pub fn decode_component_key(bytes: &[u8]) -> EncodingResult<(EntityId, String)> {
    // Minimum: prefix(1) + entity_id(16) + empty_string(2) = 19
    if bytes.len() < 19 {
        return Err(EncodingError::BufferTooSmall {
            needed: 19,
            available: bytes.len(),
        });
    }

    if bytes[0] != prefix::COMPONENT {
        return Err(EncodingError::InvalidPrefix {
            expected: prefix::COMPONENT,
            actual: bytes[0],
        });
    }

    // Entity ID
    let mut id_bytes = [0u8; 16];
    id_bytes.copy_from_slice(&bytes[1..17]);
    let entity_id = EntityId::from_bytes(id_bytes);

    // Component name
    let (component_name, _) = decode_string(&bytes[17..])?;

    Ok((entity_id, component_name))
}

// =============================================================================
// Prefix Key Encoding (for range scans)
// =============================================================================

/// Encodes a scan prefix for all edges from a source entity.
///
/// Use with range scans to find all outgoing edges from an entity.
///
/// # Example
///
/// ```
/// use ecsdb_storage::encoding::encode_edge_source_prefix;
/// use ecsdb_storage::id::{EntityId, EntityType};
///
/// let source = EntityId::new(EntityType::User, 0);
/// let prefix = encode_edge_source_prefix(source);
/// // Use prefix for range scan: [prefix, successor_key(prefix))
/// ```
pub fn encode_edge_source_prefix(source_id: EntityId) -> Bytes {
    let mut buf = BytesMut::with_capacity(17);
    buf.put_u8(prefix::EDGE_FORWARD);
    buf.put_slice(source_id.as_bytes());
    buf.freeze()
}

/// Encodes a scan prefix for all edges to a target entity.
///
/// Use with range scans to find all incoming edges to an entity.
pub fn encode_edge_target_prefix(target_id: EntityId) -> Bytes {
    let mut buf = BytesMut::with_capacity(17);
    buf.put_u8(prefix::EDGE_REVERSE);
    buf.put_slice(target_id.as_bytes());
    buf.freeze()
}

/// Encodes a scan prefix for edges of a specific type from a source.
///
/// Use with range scans to find all edges of a specific type from an entity.
pub fn encode_edge_type_prefix(source_id: EntityId, edge_type: &EdgeType) -> Bytes {
    let type_len = edge_type.as_str().len();
    // prefix(1) + source(16) + type(var+2)
    let mut buf = BytesMut::with_capacity(19 + type_len);
    buf.put_u8(prefix::EDGE_FORWARD);
    buf.put_slice(source_id.as_bytes());
    encode_string(&mut buf, edge_type.as_str());
    buf.freeze()
}

/// Encodes a scan prefix for all components of an entity.
///
/// Use with range scans to find all components attached to an entity.
pub fn encode_entity_components_prefix(entity_id: EntityId) -> Bytes {
    let mut buf = BytesMut::with_capacity(17);
    buf.put_u8(prefix::COMPONENT);
    buf.put_slice(entity_id.as_bytes());
    buf.freeze()
}

// =============================================================================
// Integer Encoding
// =============================================================================

/// Encodes a u64 in big-endian for lexicographic ordering.
///
/// Big-endian encoding ensures that byte comparison produces the
/// same result as numeric comparison.
///
/// # Example
///
/// ```
/// use ecsdb_storage::encoding::{encode_u64, decode_u64};
///
/// let encoded1 = encode_u64(100);
/// let encoded2 = encode_u64(200);
/// assert!(encoded1 < encoded2); // Lexicographic ordering matches numeric
/// ```
#[inline]
pub fn encode_u64(value: u64) -> [u8; 8] {
    value.to_be_bytes()
}

/// Decodes a big-endian u64.
#[inline]
pub fn decode_u64(bytes: &[u8; 8]) -> u64 {
    u64::from_be_bytes(*bytes)
}

/// Encodes a signed i64 for lexicographic ordering.
///
/// Uses XOR with sign bit to maintain ordering:
/// - Negative numbers become smaller than positive numbers
/// - Order within negative/positive ranges is preserved
///
/// # Example
///
/// ```
/// use ecsdb_storage::encoding::encode_i64;
///
/// let neg = encode_i64(-100);
/// let zero = encode_i64(0);
/// let pos = encode_i64(100);
/// assert!(neg < zero);
/// assert!(zero < pos);
/// ```
#[inline]
pub fn encode_i64(value: i64) -> [u8; 8] {
    // XOR with sign bit to flip ordering
    let unsigned = (value as u64) ^ (1u64 << 63);
    unsigned.to_be_bytes()
}

/// Decodes a lexicographically encoded i64.
#[inline]
pub fn decode_i64(bytes: &[u8; 8]) -> i64 {
    let unsigned = u64::from_be_bytes(*bytes);
    // XOR back to restore original value
    (unsigned ^ (1u64 << 63)) as i64
}

/// Encodes a u32 in big-endian for lexicographic ordering.
#[inline]
pub fn encode_u32(value: u32) -> [u8; 4] {
    value.to_be_bytes()
}

/// Decodes a big-endian u32.
#[inline]
pub fn decode_u32(bytes: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*bytes)
}

/// Encodes a signed i32 for lexicographic ordering.
#[inline]
pub fn encode_i32(value: i32) -> [u8; 4] {
    let unsigned = (value as u32) ^ (1u32 << 31);
    unsigned.to_be_bytes()
}

/// Decodes a lexicographically encoded i32.
#[inline]
pub fn decode_i32(bytes: &[u8; 4]) -> i32 {
    let unsigned = u32::from_be_bytes(*bytes);
    (unsigned ^ (1u32 << 31)) as i32
}

// =============================================================================
// String Encoding
// =============================================================================

/// Encodes a string with null-byte escaping for lexicographic ordering.
///
/// Encoding scheme:
/// - 0x00 byte → 0x00 0x01 (escaped null)
/// - Other bytes → unchanged
/// - Terminator → 0x00 0x00
///
/// This allows variable-length strings in composite keys while
/// maintaining lexicographic ordering.
pub fn encode_string(buf: &mut BytesMut, s: &str) {
    for byte in s.bytes() {
        if byte == escape::ESCAPE {
            buf.put_u8(escape::ESCAPE);
            buf.put_u8(escape::NULL);
        } else {
            buf.put_u8(byte);
        }
    }
    // Terminator: 0x00 0x00
    buf.put_u8(escape::ESCAPE);
    buf.put_u8(escape::TERM);
}

/// Encodes a string to a standalone Bytes buffer.
///
/// # Example
///
/// ```
/// use ecsdb_storage::encoding::{encode_string_to_bytes, decode_string};
///
/// let encoded = encode_string_to_bytes("hello");
/// let (decoded, _) = decode_string(&encoded).unwrap();
/// assert_eq!(decoded, "hello");
/// ```
pub fn encode_string_to_bytes(s: &str) -> Bytes {
    let mut buf = BytesMut::with_capacity(s.len() + 2);
    encode_string(&mut buf, s);
    buf.freeze()
}

/// Decodes an escaped string, returns string and bytes consumed.
///
/// # Errors
///
/// Returns an error if:
/// - The input ends without a terminator
/// - An invalid escape sequence is encountered
/// - The decoded bytes are not valid UTF-8
pub fn decode_string(bytes: &[u8]) -> EncodingResult<(String, usize)> {
    let mut result = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == escape::ESCAPE {
            if i + 1 >= bytes.len() {
                return Err(EncodingError::UnexpectedEnd);
            }
            match bytes[i + 1] {
                escape::TERM => {
                    // Terminator found
                    return String::from_utf8(result)
                        .map(|s| (s, i + 2))
                        .map_err(|_| EncodingError::InvalidUtf8(i));
                }
                escape::NULL => {
                    // Escaped null byte
                    result.push(escape::ESCAPE);
                    i += 2;
                }
                _ => {
                    return Err(EncodingError::InvalidEscape(i));
                }
            }
        } else {
            result.push(bytes[i]);
            i += 1;
        }
    }

    Err(EncodingError::UnexpectedEnd)
}

// =============================================================================
// Utility Functions
// =============================================================================

/// Computes the successor key for range scans.
///
/// Returns a key that is lexicographically just after the given prefix.
/// This is useful for exclusive upper bounds in range scans.
///
/// # Algorithm
///
/// Find the rightmost byte that is not 0xFF and increment it,
/// truncating everything to the right. If all bytes are 0xFF,
/// append 0x00.
///
/// # Example
///
/// ```
/// use ecsdb_storage::encoding::successor_key;
///
/// let prefix = b"hello";
/// let successor = successor_key(prefix);
/// assert!(successor.as_ref() > prefix.as_slice());
///
/// // Use for exclusive range: [prefix, successor)
/// ```
pub fn successor_key(prefix: &[u8]) -> Bytes {
    let mut result = BytesMut::from(prefix);

    // Find rightmost byte that isn't 0xFF and increment it
    for i in (0..result.len()).rev() {
        if result[i] < 0xFF {
            result[i] += 1;
            result.truncate(i + 1);
            return result.freeze();
        }
    }

    // All bytes are 0xFF, append 0x00
    result.put_u8(0x00);
    result.freeze()
}

/// Creates an exclusive upper bound for prefix scans.
///
/// Equivalent to `successor_key`, but takes ownership of a `Bytes` value.
pub fn prefix_end(prefix: Bytes) -> Bytes {
    successor_key(&prefix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::EntityType;

    // =========================================================================
    // Entity key tests
    // =========================================================================

    #[test]
    fn test_entity_key_roundtrip() {
        let id = EntityId::new(EntityType::Entity, 42);
        let encoded = encode_entity_key(id);
        let decoded = decode_entity_key(&encoded).unwrap();
        assert_eq!(id, decoded);
    }

    #[test]
    fn test_entity_key_format() {
        let id = EntityId::new(EntityType::User, 5);
        let encoded = encode_entity_key(id);
        assert_eq!(encoded.len(), 17);
        assert_eq!(encoded[0], prefix::ENTITY);
        assert_eq!(&encoded[1..], id.as_bytes());
    }

    #[test]
    fn test_entity_key_ordering() {
        // IDs created later should have greater encoded keys
        let id1 = EntityId::with_timestamp(1000, EntityType::Entity, 0);
        let id2 = EntityId::with_timestamp(2000, EntityType::Entity, 0);
        let enc1 = encode_entity_key(id1);
        let enc2 = encode_entity_key(id2);
        assert!(enc1 < enc2);
    }

    #[test]
    fn test_entity_key_decode_too_small() {
        let small = [0u8; 10];
        let result = decode_entity_key(&small);
        assert!(matches!(result, Err(EncodingError::BufferTooSmall { .. })));
    }

    #[test]
    fn test_entity_key_decode_wrong_prefix() {
        let mut bytes = [0u8; 17];
        bytes[0] = prefix::EDGE_FORWARD;
        let result = decode_entity_key(&bytes);
        assert!(matches!(result, Err(EncodingError::InvalidPrefix { .. })));
    }

    // =========================================================================
    // Edge key tests
    // =========================================================================

    #[test]
    fn test_edge_forward_key_roundtrip() {
        let source = EntityId::new(EntityType::User, 1);
        let target = EntityId::new(EntityType::Entity, 2);
        let key = EdgeKey::new(source, target, "owns");

        let encoded = encode_edge_forward_key(&key);
        let decoded = decode_edge_forward_key(&encoded).unwrap();

        assert_eq!(decoded.source_id, source);
        assert_eq!(decoded.target_id, target);
        assert_eq!(decoded.edge_type.as_str(), "owns");
    }

    #[test]
    fn test_edge_reverse_key_roundtrip() {
        let source = EntityId::new(EntityType::User, 1);
        let target = EntityId::new(EntityType::Entity, 2);
        let key = EdgeKey::new(source, target, "follows");

        let encoded = encode_edge_reverse_key(&key);
        let decoded = decode_edge_reverse_key(&encoded).unwrap();

        assert_eq!(decoded.source_id, source);
        assert_eq!(decoded.target_id, target);
        assert_eq!(decoded.edge_type.as_str(), "follows");
    }

    #[test]
    fn test_edge_key_format() {
        let source = EntityId::new(EntityType::User, 1);
        let target = EntityId::new(EntityType::Entity, 2);
        let key = EdgeKey::new(source, target, "test");

        let forward = encode_edge_forward_key(&key);
        let reverse = encode_edge_reverse_key(&key);

        assert_eq!(forward[0], prefix::EDGE_FORWARD);
        assert_eq!(reverse[0], prefix::EDGE_REVERSE);

        // Forward: source first
        assert_eq!(&forward[1..17], source.as_bytes());
        // Reverse: target first
        assert_eq!(&reverse[1..17], target.as_bytes());
    }

    #[test]
    fn test_edge_key_with_empty_type() {
        let source = EntityId::new(EntityType::User, 1);
        let target = EntityId::new(EntityType::Entity, 2);
        let key = EdgeKey::new(source, target, "");

        let encoded = encode_edge_forward_key(&key);
        let decoded = decode_edge_forward_key(&encoded).unwrap();
        assert_eq!(decoded.edge_type.as_str(), "");
    }

    #[test]
    fn test_edge_key_with_special_chars() {
        let source = EntityId::new(EntityType::User, 1);
        let target = EntityId::new(EntityType::Entity, 2);
        let key = EdgeKey::new(source, target, "has\x00null");

        let encoded = encode_edge_forward_key(&key);
        let decoded = decode_edge_forward_key(&encoded).unwrap();
        assert_eq!(decoded.edge_type.as_str(), "has\x00null");
    }

    #[test]
    fn test_edge_forward_decode_too_small() {
        let small = [0u8; 20];
        let result = decode_edge_forward_key(&small);
        assert!(matches!(result, Err(EncodingError::BufferTooSmall { .. })));
    }

    #[test]
    fn test_edge_forward_decode_wrong_prefix() {
        let mut bytes = [0u8; 40];
        bytes[0] = prefix::EDGE_REVERSE;
        let result = decode_edge_forward_key(&bytes);
        assert!(matches!(result, Err(EncodingError::InvalidPrefix { .. })));
    }

    // =========================================================================
    // Component key tests
    // =========================================================================

    #[test]
    fn test_component_key_roundtrip() {
        let id = EntityId::new(EntityType::Entity, 5);
        let encoded = encode_component_key(id, "Position");
        let (decoded_id, decoded_name) = decode_component_key(&encoded).unwrap();
        assert_eq!(decoded_id, id);
        assert_eq!(decoded_name, "Position");
    }

    #[test]
    fn test_component_key_format() {
        let id = EntityId::new(EntityType::Entity, 0);
        let encoded = encode_component_key(id, "Vel");
        assert_eq!(encoded[0], prefix::COMPONENT);
        assert_eq!(&encoded[1..17], id.as_bytes());
    }

    #[test]
    fn test_component_key_ordering() {
        // Components for same entity should be ordered by name
        let id = EntityId::new(EntityType::Entity, 0);
        let enc_a = encode_component_key(id, "Alpha");
        let enc_b = encode_component_key(id, "Beta");
        assert!(enc_a < enc_b);
    }

    // =========================================================================
    // Prefix key tests
    // =========================================================================

    #[test]
    fn test_edge_source_prefix() {
        let source = EntityId::new(EntityType::User, 1);
        let target = EntityId::new(EntityType::Entity, 2);
        let key = EdgeKey::new(source, target, "owns");

        let prefix = encode_edge_source_prefix(source);
        let full_key = encode_edge_forward_key(&key);

        // Full key should start with prefix
        assert!(full_key.starts_with(&prefix));
    }

    #[test]
    fn test_edge_target_prefix() {
        let source = EntityId::new(EntityType::User, 1);
        let target = EntityId::new(EntityType::Entity, 2);
        let key = EdgeKey::new(source, target, "owns");

        let prefix = encode_edge_target_prefix(target);
        let reverse_key = encode_edge_reverse_key(&key);

        // Reverse key should start with prefix
        assert!(reverse_key.starts_with(&prefix));
    }

    #[test]
    fn test_edge_type_prefix() {
        let source = EntityId::new(EntityType::User, 1);
        let target = EntityId::new(EntityType::Entity, 2);
        let key = EdgeKey::new(source, target, "owns");

        let prefix = encode_edge_type_prefix(source, &EdgeType::new("owns"));
        let full_key = encode_edge_forward_key(&key);

        // Full key should start with type prefix
        assert!(full_key.starts_with(&prefix));
    }

    #[test]
    fn test_entity_components_prefix() {
        let id = EntityId::new(EntityType::Entity, 0);
        let prefix = encode_entity_components_prefix(id);
        let component_key = encode_component_key(id, "Position");

        assert!(component_key.starts_with(&prefix));
    }

    // =========================================================================
    // Integer encoding tests
    // =========================================================================

    #[test]
    fn test_u64_roundtrip() {
        let values = [0u64, 1, 100, u64::MAX / 2, u64::MAX];
        for value in values {
            let encoded = encode_u64(value);
            let decoded = decode_u64(&encoded);
            assert_eq!(value, decoded);
        }
    }

    #[test]
    fn test_u64_ordering() {
        let values = [0u64, 1, 100, 1000, u64::MAX];
        let encoded: Vec<_> = values.iter().map(|v| encode_u64(*v)).collect();

        for i in 0..encoded.len() - 1 {
            assert!(
                encoded[i] < encoded[i + 1],
                "{} should be < {}",
                values[i],
                values[i + 1]
            );
        }
    }

    #[test]
    fn test_i64_roundtrip() {
        let values = [i64::MIN, -1000, -1, 0, 1, 1000, i64::MAX];
        for value in values {
            let encoded = encode_i64(value);
            let decoded = decode_i64(&encoded);
            assert_eq!(value, decoded);
        }
    }

    #[test]
    fn test_i64_ordering() {
        let values = [i64::MIN, -1000, -1, 0, 1, 1000, i64::MAX];
        let encoded: Vec<_> = values.iter().map(|v| encode_i64(*v)).collect();

        for i in 0..encoded.len() - 1 {
            assert!(
                encoded[i] < encoded[i + 1],
                "{} should be < {}",
                values[i],
                values[i + 1]
            );
        }
    }

    #[test]
    fn test_u32_roundtrip() {
        let values = [0u32, 1, 100, u32::MAX / 2, u32::MAX];
        for value in values {
            let encoded = encode_u32(value);
            let decoded = decode_u32(&encoded);
            assert_eq!(value, decoded);
        }
    }

    #[test]
    fn test_i32_roundtrip() {
        let values = [i32::MIN, -1000, -1, 0, 1, 1000, i32::MAX];
        for value in values {
            let encoded = encode_i32(value);
            let decoded = decode_i32(&encoded);
            assert_eq!(value, decoded);
        }
    }

    #[test]
    fn test_i32_ordering() {
        let values = [i32::MIN, -1000, -1, 0, 1, 1000, i32::MAX];
        let encoded: Vec<_> = values.iter().map(|v| encode_i32(*v)).collect();

        for i in 0..encoded.len() - 1 {
            assert!(
                encoded[i] < encoded[i + 1],
                "{} should be < {}",
                values[i],
                values[i + 1]
            );
        }
    }

    // =========================================================================
    // String encoding tests
    // =========================================================================

    #[test]
    fn test_string_roundtrip() {
        let strings = ["", "hello", "hello world", "with\nnewline", "unicode: 你好"];

        for s in strings {
            let encoded = encode_string_to_bytes(s);
            let (decoded, consumed) = decode_string(&encoded).unwrap();
            assert_eq!(s, decoded);
            assert_eq!(consumed, encoded.len());
        }
    }

    #[test]
    fn test_string_with_null_bytes() {
        let s = "hello\x00world\x00!";
        let encoded = encode_string_to_bytes(s);
        let (decoded, _) = decode_string(&encoded).unwrap();
        assert_eq!(s, decoded);
    }

    #[test]
    fn test_string_ordering() {
        let strings = ["", "a", "aa", "ab", "b", "ba", "bb"];
        let encoded: Vec<_> = strings.iter().map(|s| encode_string_to_bytes(s)).collect();

        for i in 0..encoded.len() - 1 {
            assert!(
                encoded[i] < encoded[i + 1],
                "{:?} should be < {:?}",
                strings[i],
                strings[i + 1]
            );
        }
    }

    #[test]
    fn test_string_decode_no_terminator() {
        let bytes = b"hello";
        let result = decode_string(bytes);
        assert!(matches!(result, Err(EncodingError::UnexpectedEnd)));
    }

    #[test]
    fn test_string_decode_invalid_escape() {
        // 0x00 0x02 is not a valid escape sequence
        let bytes = [b'h', b'i', 0x00, 0x02];
        let result = decode_string(&bytes);
        assert!(matches!(result, Err(EncodingError::InvalidEscape(_))));
    }

    // =========================================================================
    // Successor key tests
    // =========================================================================

    #[test]
    fn test_successor_key_simple() {
        let prefix = b"hello";
        let successor = successor_key(prefix);
        assert!(successor.as_ref() > prefix.as_slice());
        // "hello" -> "hellp" (increment 'o' to 'p')
        assert_eq!(successor.as_ref(), b"hellp");
    }

    #[test]
    fn test_successor_key_trailing_ff() {
        let prefix = &[0x01, 0xFF, 0xFF];
        let successor = successor_key(prefix);
        // Increment 0x01 to 0x02, truncate the FFs
        assert_eq!(successor.as_ref(), &[0x02]);
    }

    #[test]
    fn test_successor_key_all_ff() {
        let prefix = &[0xFF, 0xFF, 0xFF];
        let successor = successor_key(prefix);
        // All FF, append 0x00
        assert_eq!(successor.as_ref(), &[0xFF, 0xFF, 0xFF, 0x00]);
    }

    #[test]
    fn test_successor_key_empty() {
        let prefix: &[u8] = &[];
        let successor = successor_key(prefix);
        assert_eq!(successor.as_ref(), &[0x00]);
    }

    #[test]
    fn test_successor_key_for_range_scan() {
        // Verify successor works for range scan pattern
        let source = EntityId::new(EntityType::User, 1);
        let prefix = encode_edge_source_prefix(source);
        let upper = successor_key(&prefix);

        // Any key starting with prefix should be < upper
        let target1 = EntityId::new(EntityType::Entity, 1);
        let target2 = EntityId::new(EntityType::Entity, 2);
        let key1 = EdgeKey::new(source, target1, "a");
        let key2 = EdgeKey::new(source, target2, "z");

        let enc1 = encode_edge_forward_key(&key1);
        let enc2 = encode_edge_forward_key(&key2);

        assert!(enc1.as_ref() >= prefix.as_ref());
        assert!(enc1.as_ref() < upper.as_ref());
        assert!(enc2.as_ref() >= prefix.as_ref());
        assert!(enc2.as_ref() < upper.as_ref());
    }

    // =========================================================================
    // Error handling tests
    // =========================================================================

    #[test]
    fn test_encoding_error_display() {
        let err = EncodingError::BufferTooSmall {
            needed: 17,
            available: 10,
        };
        assert_eq!(format!("{}", err), "buffer too small: need 17, have 10");

        let err = EncodingError::InvalidPrefix {
            expected: 0x01,
            actual: 0x02,
        };
        assert_eq!(
            format!("{}", err),
            "invalid key prefix: expected 0x01, got 0x02"
        );

        let err = EncodingError::InvalidEscape(5);
        assert_eq!(format!("{}", err), "invalid escape sequence at position 5");

        let err = EncodingError::UnexpectedEnd;
        assert_eq!(format!("{}", err), "unexpected end of input");

        let err = EncodingError::InvalidUtf8(10);
        assert_eq!(format!("{}", err), "invalid UTF-8 at position 10");
    }

    // =========================================================================
    // Property-based tests (using fixed values for determinism)
    // =========================================================================

    #[test]
    fn test_encoding_bijective_entity_keys() {
        // For a variety of entity IDs, encoding then decoding should give back the original
        for i in 0..100 {
            let id = EntityId::with_timestamp(1000 + i, EntityType::Entity, (i % 256) as u8);
            let encoded = encode_entity_key(id);
            let decoded = decode_entity_key(&encoded).unwrap();
            assert_eq!(id, decoded, "Failed at iteration {}", i);
        }
    }

    #[test]
    fn test_encoding_bijective_i64() {
        // Test across the full range
        let test_values: Vec<i64> = vec![
            i64::MIN,
            i64::MIN + 1,
            -1_000_000_000_000,
            -1_000_000,
            -1000,
            -1,
            0,
            1,
            1000,
            1_000_000,
            1_000_000_000_000,
            i64::MAX - 1,
            i64::MAX,
        ];

        for value in test_values {
            let encoded = encode_i64(value);
            let decoded = decode_i64(&encoded);
            assert_eq!(value, decoded, "Failed for value {}", value);
        }
    }
}
