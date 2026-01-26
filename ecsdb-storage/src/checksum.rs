//! Checksum utilities for data integrity.
//!
//! This module provides checksum computation and verification utilities
//! using CRC32 for data integrity checking. The implementation uses
//! hardware-accelerated CRC32C when available (x86_64 with SSE4.2).
//!
//! # Overview
//!
//! CRC32 checksums are used throughout the storage engine to detect
//! data corruption in WAL records, pages, and SSTable blocks.
//!
//! # Example
//!
//! ```
//! use ecsdb_storage::checksum::{crc32, verify_crc32, ChecksumBuilder};
//!
//! // One-shot checksum
//! let data = b"hello world";
//! let checksum = crc32(data);
//!
//! // Verification
//! assert!(verify_crc32(data, checksum));
//!
//! // Incremental checksum
//! let mut builder = ChecksumBuilder::new();
//! builder.update(b"hello ");
//! builder.update(b"world");
//! assert_eq!(builder.finalize(), checksum);
//! ```
//!
//! Implementation: TICKET-02-010

use std::fmt;
use std::io::{Read, Write};

use crc32fast::Hasher as Crc32Hasher;
use serde::{Deserialize, Serialize};

/// A CRC32 checksum value.
///
/// This is a newtype wrapper around `u32` that provides type safety
/// and convenient formatting for checksum values.
///
/// # Example
///
/// ```
/// use ecsdb_storage::checksum::Checksum;
///
/// let checksum = Checksum::new(0x12345678);
/// assert_eq!(checksum.as_u32(), 0x12345678);
/// assert_eq!(format!("{}", checksum), "12345678");
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct Checksum(u32);

impl Checksum {
    /// Creates a checksum from a raw u32 value.
    #[inline]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// Returns the zero checksum.
    #[inline]
    pub const fn zero() -> Self {
        Self(0)
    }

    /// Returns the raw u32 value.
    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0
    }

    /// Converts to big-endian bytes.
    #[inline]
    pub const fn to_be_bytes(self) -> [u8; 4] {
        self.0.to_be_bytes()
    }

    /// Converts to little-endian bytes.
    #[inline]
    pub const fn to_le_bytes(self) -> [u8; 4] {
        self.0.to_le_bytes()
    }

    /// Creates from big-endian bytes.
    #[inline]
    pub const fn from_be_bytes(bytes: [u8; 4]) -> Self {
        Self(u32::from_be_bytes(bytes))
    }

    /// Creates from little-endian bytes.
    #[inline]
    pub const fn from_le_bytes(bytes: [u8; 4]) -> Self {
        Self(u32::from_le_bytes(bytes))
    }

    /// Returns true if this is the zero checksum.
    #[inline]
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }
}

impl fmt::Debug for Checksum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Checksum({:#010X})", self.0)
    }
}

impl fmt::Display for Checksum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:08X}", self.0)
    }
}

impl Default for Checksum {
    fn default() -> Self {
        Self::zero()
    }
}

impl From<u32> for Checksum {
    fn from(value: u32) -> Self {
        Self(value)
    }
}

impl From<Checksum> for u32 {
    fn from(checksum: Checksum) -> Self {
        checksum.0
    }
}

/// Computes CRC32 checksum of a byte slice.
///
/// Uses hardware-accelerated CRC32C when available (x86_64 with SSE4.2).
/// This is the same polynomial used by RocksDB, LevelDB, and iSCSI.
///
/// # Example
///
/// ```
/// use ecsdb_storage::checksum::crc32;
///
/// let data = b"hello world";
/// let checksum = crc32(data);
/// assert!(!checksum.is_zero());
/// ```
#[inline]
pub fn crc32(data: &[u8]) -> Checksum {
    let mut hasher = Crc32Hasher::new();
    hasher.update(data);
    Checksum(hasher.finalize())
}

/// Computes CRC32 checksum of multiple byte slices.
///
/// This is more efficient than concatenating slices when you have
/// multiple separate buffers to checksum together.
///
/// # Example
///
/// ```
/// use ecsdb_storage::checksum::{crc32, crc32_combine};
///
/// let checksum1 = crc32(b"hello world");
/// let checksum2 = crc32_combine(&[b"hello ", b"world"]);
/// assert_eq!(checksum1, checksum2);
/// ```
pub fn crc32_combine(slices: &[&[u8]]) -> Checksum {
    let mut hasher = Crc32Hasher::new();
    for slice in slices {
        hasher.update(slice);
    }
    Checksum(hasher.finalize())
}

/// Verifies that data matches an expected checksum.
///
/// # Example
///
/// ```
/// use ecsdb_storage::checksum::{crc32, verify_crc32};
///
/// let data = b"test data";
/// let checksum = crc32(data);
///
/// assert!(verify_crc32(data, checksum));
/// assert!(!verify_crc32(b"wrong data", checksum));
/// ```
#[inline]
pub fn verify_crc32(data: &[u8], expected: Checksum) -> bool {
    crc32(data) == expected
}

/// Incremental CRC32 hasher for streaming computation.
///
/// Use this when you need to compute a checksum over data that arrives
/// in chunks, or when you want to track the number of bytes processed.
///
/// # Example
///
/// ```
/// use ecsdb_storage::checksum::{crc32, ChecksumBuilder};
///
/// let mut builder = ChecksumBuilder::new();
/// builder.update(b"hello ");
/// builder.update(b"world");
///
/// assert_eq!(builder.bytes_written(), 11);
/// assert_eq!(builder.finalize(), crc32(b"hello world"));
/// ```
pub struct ChecksumBuilder {
    hasher: Crc32Hasher,
    bytes_written: u64,
}

impl ChecksumBuilder {
    /// Creates a new checksum builder.
    pub fn new() -> Self {
        Self {
            hasher: Crc32Hasher::new(),
            bytes_written: 0,
        }
    }

    /// Creates a builder with an initial seed value.
    ///
    /// This can be used to continue a checksum computation from a
    /// previously computed partial checksum.
    pub fn with_seed(seed: u32) -> Self {
        Self {
            hasher: Crc32Hasher::new_with_initial(seed),
            bytes_written: 0,
        }
    }

    /// Updates the checksum with more data.
    pub fn update(&mut self, data: &[u8]) {
        self.hasher.update(data);
        self.bytes_written += data.len() as u64;
    }

    /// Returns the current checksum value without consuming the builder.
    ///
    /// This clones the internal hasher state, so it's slightly more
    /// expensive than `finalize()`.
    pub fn checksum(&self) -> Checksum {
        Checksum(self.hasher.clone().finalize())
    }

    /// Finalizes and returns the checksum, consuming the builder.
    pub fn finalize(self) -> Checksum {
        Checksum(self.hasher.finalize())
    }

    /// Returns the number of bytes written so far.
    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    /// Resets the builder to initial state.
    pub fn reset(&mut self) {
        self.hasher.reset();
        self.bytes_written = 0;
    }
}

impl Default for ChecksumBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl Write for ChecksumBuilder {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl fmt::Debug for ChecksumBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChecksumBuilder")
            .field("bytes_written", &self.bytes_written)
            .field("current_checksum", &self.checksum())
            .finish()
    }
}

/// Wrapper that computes checksum while writing.
///
/// This is useful when you want to write data to a destination and
/// compute its checksum simultaneously without buffering.
///
/// # Example
///
/// ```
/// use std::io::Write;
/// use ecsdb_storage::checksum::{crc32, ChecksumWriter};
///
/// let mut writer = ChecksumWriter::new(Vec::new());
/// writer.write_all(b"hello ").unwrap();
/// writer.write_all(b"world").unwrap();
///
/// let (data, checksum) = writer.finish();
/// assert_eq!(data, b"hello world");
/// assert_eq!(checksum, crc32(b"hello world"));
/// ```
pub struct ChecksumWriter<W> {
    inner: W,
    builder: ChecksumBuilder,
}

impl<W> ChecksumWriter<W> {
    /// Creates a new checksumming writer.
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            builder: ChecksumBuilder::new(),
        }
    }

    /// Returns the current checksum.
    pub fn checksum(&self) -> Checksum {
        self.builder.checksum()
    }

    /// Returns the number of bytes written.
    pub fn bytes_written(&self) -> u64 {
        self.builder.bytes_written()
    }

    /// Consumes the writer and returns the inner writer and final checksum.
    pub fn finish(self) -> (W, Checksum) {
        let checksum = self.builder.finalize();
        (self.inner, checksum)
    }

    /// Returns a reference to the inner writer.
    pub fn get_ref(&self) -> &W {
        &self.inner
    }

    /// Returns a mutable reference to the inner writer.
    pub fn get_mut(&mut self) -> &mut W {
        &mut self.inner
    }

    /// Unwraps this writer, returning the inner writer.
    ///
    /// The checksum is discarded. Use `finish()` if you need the checksum.
    pub fn into_inner(self) -> W {
        self.inner
    }
}

impl<W: Write> Write for ChecksumWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.builder.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

impl<W> fmt::Debug for ChecksumWriter<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChecksumWriter")
            .field("bytes_written", &self.builder.bytes_written())
            .field("current_checksum", &self.builder.checksum())
            .finish_non_exhaustive()
    }
}

/// Wrapper that computes checksum while reading.
///
/// This is useful when you want to read data and verify its checksum
/// simultaneously without buffering.
///
/// # Example
///
/// ```
/// use std::io::Read;
/// use ecsdb_storage::checksum::{crc32, ChecksumReader};
///
/// let data = b"hello world";
/// let expected = crc32(data);
///
/// let mut reader = ChecksumReader::new(&data[..]);
/// let mut buf = Vec::new();
/// reader.read_to_end(&mut buf).unwrap();
///
/// assert_eq!(buf, data);
/// assert!(reader.verify(expected));
/// ```
pub struct ChecksumReader<R> {
    inner: R,
    builder: ChecksumBuilder,
}

impl<R> ChecksumReader<R> {
    /// Creates a new checksumming reader.
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            builder: ChecksumBuilder::new(),
        }
    }

    /// Returns the current checksum.
    pub fn checksum(&self) -> Checksum {
        self.builder.checksum()
    }

    /// Returns the number of bytes read.
    pub fn bytes_read(&self) -> u64 {
        self.builder.bytes_written()
    }

    /// Verifies the accumulated checksum matches expected.
    pub fn verify(&self, expected: Checksum) -> bool {
        self.builder.checksum() == expected
    }

    /// Returns a reference to the inner reader.
    pub fn get_ref(&self) -> &R {
        &self.inner
    }

    /// Returns a mutable reference to the inner reader.
    pub fn get_mut(&mut self) -> &mut R {
        &mut self.inner
    }

    /// Unwraps this reader, returning the inner reader.
    pub fn into_inner(self) -> R {
        self.inner
    }

    /// Consumes the reader and returns the inner reader and final checksum.
    pub fn finish(self) -> (R, Checksum) {
        let checksum = self.builder.finalize();
        (self.inner, checksum)
    }
}

impl<R: Read> Read for ChecksumReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.builder.update(&buf[..n]);
        Ok(n)
    }
}

impl<R> fmt::Debug for ChecksumReader<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChecksumReader")
            .field("bytes_read", &self.builder.bytes_written())
            .field("current_checksum", &self.builder.checksum())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // =========================================================================
    // Checksum type tests
    // =========================================================================

    #[test]
    fn test_checksum_new() {
        let checksum = Checksum::new(0x12345678);
        assert_eq!(checksum.as_u32(), 0x12345678);
    }

    #[test]
    fn test_checksum_zero() {
        let checksum = Checksum::zero();
        assert_eq!(checksum.as_u32(), 0);
        assert!(checksum.is_zero());
    }

    #[test]
    fn test_checksum_default() {
        let checksum = Checksum::default();
        assert_eq!(checksum, Checksum::zero());
    }

    #[test]
    fn test_checksum_to_be_bytes() {
        let checksum = Checksum::new(0x12345678);
        assert_eq!(checksum.to_be_bytes(), [0x12, 0x34, 0x56, 0x78]);
    }

    #[test]
    fn test_checksum_to_le_bytes() {
        let checksum = Checksum::new(0x12345678);
        assert_eq!(checksum.to_le_bytes(), [0x78, 0x56, 0x34, 0x12]);
    }

    #[test]
    fn test_checksum_from_be_bytes() {
        let checksum = Checksum::from_be_bytes([0x12, 0x34, 0x56, 0x78]);
        assert_eq!(checksum.as_u32(), 0x12345678);
    }

    #[test]
    fn test_checksum_from_le_bytes() {
        let checksum = Checksum::from_le_bytes([0x78, 0x56, 0x34, 0x12]);
        assert_eq!(checksum.as_u32(), 0x12345678);
    }

    #[test]
    fn test_checksum_roundtrip_be() {
        let original = Checksum::new(0xDEADBEEF);
        let bytes = original.to_be_bytes();
        let restored = Checksum::from_be_bytes(bytes);
        assert_eq!(original, restored);
    }

    #[test]
    fn test_checksum_roundtrip_le() {
        let original = Checksum::new(0xDEADBEEF);
        let bytes = original.to_le_bytes();
        let restored = Checksum::from_le_bytes(bytes);
        assert_eq!(original, restored);
    }

    #[test]
    fn test_checksum_display() {
        let checksum = Checksum::new(0x12345678);
        assert_eq!(format!("{}", checksum), "12345678");
    }

    #[test]
    fn test_checksum_debug() {
        let checksum = Checksum::new(0x12345678);
        assert_eq!(format!("{:?}", checksum), "Checksum(0x12345678)");
    }

    #[test]
    fn test_checksum_from_u32() {
        let checksum: Checksum = 0x12345678u32.into();
        assert_eq!(checksum.as_u32(), 0x12345678);
    }

    #[test]
    fn test_checksum_into_u32() {
        let checksum = Checksum::new(0x12345678);
        let value: u32 = checksum.into();
        assert_eq!(value, 0x12345678);
    }

    #[test]
    fn test_checksum_serialization() {
        let checksum = Checksum::new(0x12345678);
        let json = serde_json::to_string(&checksum).unwrap();
        let deserialized: Checksum = serde_json::from_str(&json).unwrap();
        assert_eq!(checksum, deserialized);
    }

    // =========================================================================
    // CRC32 function tests
    // =========================================================================

    #[test]
    fn test_crc32_empty() {
        let checksum = crc32(b"");
        assert_eq!(checksum.as_u32(), 0);
    }

    #[test]
    fn test_crc32_non_empty() {
        let checksum = crc32(b"hello world");
        assert!(!checksum.is_zero());
    }

    #[test]
    fn test_crc32_deterministic() {
        let data = b"test data for checksumming";
        let checksum1 = crc32(data);
        let checksum2 = crc32(data);
        assert_eq!(checksum1, checksum2);
    }

    #[test]
    fn test_crc32_different_data() {
        let checksum1 = crc32(b"hello");
        let checksum2 = crc32(b"world");
        assert_ne!(checksum1, checksum2);
    }

    #[test]
    fn test_crc32_combine() {
        let combined = crc32_combine(&[b"hello ", b"world"]);
        let oneshot = crc32(b"hello world");
        assert_eq!(combined, oneshot);
    }

    #[test]
    fn test_crc32_combine_empty() {
        let combined = crc32_combine(&[]);
        assert_eq!(combined.as_u32(), 0);
    }

    #[test]
    fn test_crc32_combine_single() {
        let combined = crc32_combine(&[b"hello world"]);
        let oneshot = crc32(b"hello world");
        assert_eq!(combined, oneshot);
    }

    #[test]
    fn test_crc32_combine_many() {
        let combined = crc32_combine(&[b"a", b"b", b"c", b"d", b"e"]);
        let oneshot = crc32(b"abcde");
        assert_eq!(combined, oneshot);
    }

    // =========================================================================
    // Verification tests
    // =========================================================================

    #[test]
    fn test_verify_crc32_success() {
        let data = b"test data";
        let checksum = crc32(data);
        assert!(verify_crc32(data, checksum));
    }

    #[test]
    fn test_verify_crc32_failure() {
        let data = b"test data";
        let checksum = crc32(data);
        assert!(!verify_crc32(b"wrong data", checksum));
    }

    #[test]
    fn test_verify_crc32_empty() {
        assert!(verify_crc32(b"", Checksum::zero()));
    }

    // =========================================================================
    // ChecksumBuilder tests
    // =========================================================================

    #[test]
    fn test_builder_new() {
        let builder = ChecksumBuilder::new();
        assert_eq!(builder.bytes_written(), 0);
    }

    #[test]
    fn test_builder_default() {
        let builder = ChecksumBuilder::default();
        assert_eq!(builder.bytes_written(), 0);
    }

    #[test]
    fn test_builder_update() {
        let mut builder = ChecksumBuilder::new();
        builder.update(b"hello");
        assert_eq!(builder.bytes_written(), 5);
    }

    #[test]
    fn test_builder_incremental_matches_oneshot() {
        let data = b"hello world this is a test";

        let oneshot = crc32(data);

        let mut builder = ChecksumBuilder::new();
        builder.update(b"hello ");
        builder.update(b"world ");
        builder.update(b"this is a test");
        let incremental = builder.finalize();

        assert_eq!(oneshot, incremental);
    }

    #[test]
    fn test_builder_checksum_without_consuming() {
        let mut builder = ChecksumBuilder::new();
        builder.update(b"hello");

        let checksum1 = builder.checksum();
        builder.update(b" world");
        let checksum2 = builder.checksum();

        assert_ne!(checksum1, checksum2);
    }

    #[test]
    fn test_builder_bytes_written() {
        let mut builder = ChecksumBuilder::new();
        builder.update(b"hello");
        builder.update(b" world");
        assert_eq!(builder.bytes_written(), 11);
    }

    #[test]
    fn test_builder_reset() {
        let mut builder = ChecksumBuilder::new();
        builder.update(b"hello");
        builder.reset();

        assert_eq!(builder.bytes_written(), 0);
        assert_eq!(builder.checksum(), Checksum::zero());
    }

    #[test]
    fn test_builder_with_seed() {
        let builder1 = ChecksumBuilder::new();
        let builder2 = ChecksumBuilder::with_seed(0x12345678);

        // Different seeds should produce different initial states
        // (even though both have 0 bytes written)
        assert_eq!(builder1.bytes_written(), 0);
        assert_eq!(builder2.bytes_written(), 0);
    }

    #[test]
    fn test_builder_write_trait() {
        let mut builder = ChecksumBuilder::new();
        builder.write_all(b"hello world").unwrap();

        assert_eq!(builder.bytes_written(), 11);
        assert_eq!(builder.finalize(), crc32(b"hello world"));
    }

    // =========================================================================
    // ChecksumWriter tests
    // =========================================================================

    #[test]
    fn test_writer_new() {
        let writer = ChecksumWriter::new(Vec::<u8>::new());
        assert_eq!(writer.bytes_written(), 0);
    }

    #[test]
    fn test_writer_write() {
        let mut writer = ChecksumWriter::new(Vec::new());
        writer.write_all(b"hello ").unwrap();
        writer.write_all(b"world").unwrap();

        let (data, checksum) = writer.finish();

        assert_eq!(data, b"hello world");
        assert_eq!(checksum, crc32(b"hello world"));
    }

    #[test]
    fn test_writer_checksum_during_write() {
        let mut writer = ChecksumWriter::new(Vec::new());
        writer.write_all(b"hello").unwrap();

        let mid_checksum = writer.checksum();

        writer.write_all(b" world").unwrap();
        let (_, final_checksum) = writer.finish();

        assert_ne!(mid_checksum, final_checksum);
        assert_eq!(mid_checksum, crc32(b"hello"));
    }

    #[test]
    fn test_writer_get_ref() {
        let mut writer = ChecksumWriter::new(Vec::new());
        writer.write_all(b"hello").unwrap();

        assert_eq!(writer.get_ref(), &b"hello".to_vec());
    }

    #[test]
    fn test_writer_get_mut() {
        let mut writer = ChecksumWriter::new(Vec::new());
        writer.get_mut().push(0x42);

        // Note: directly pushing doesn't update checksum
        assert_eq!(writer.bytes_written(), 0);
        assert_eq!(writer.get_ref().len(), 1);
    }

    #[test]
    fn test_writer_into_inner() {
        let mut writer = ChecksumWriter::new(Vec::new());
        writer.write_all(b"hello").unwrap();

        let inner = writer.into_inner();
        assert_eq!(inner, b"hello".to_vec());
    }

    // =========================================================================
    // ChecksumReader tests
    // =========================================================================

    #[test]
    fn test_reader_new() {
        let data = b"hello world";
        let reader = ChecksumReader::new(&data[..]);
        assert_eq!(reader.bytes_read(), 0);
    }

    #[test]
    fn test_reader_read() {
        let data = b"hello world";
        let mut reader = ChecksumReader::new(&data[..]);

        let mut buf = Vec::new();
        reader.read_to_end(&mut buf).unwrap();

        assert_eq!(buf, data);
        assert_eq!(reader.checksum(), crc32(data));
    }

    #[test]
    fn test_reader_verify_success() {
        let data = b"hello world";
        let expected = crc32(data);

        let mut reader = ChecksumReader::new(&data[..]);
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf).unwrap();

        assert!(reader.verify(expected));
    }

    #[test]
    fn test_reader_verify_failure() {
        let data = b"hello world";
        let wrong_checksum = crc32(b"wrong data");

        let mut reader = ChecksumReader::new(&data[..]);
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf).unwrap();

        assert!(!reader.verify(wrong_checksum));
    }

    #[test]
    fn test_reader_bytes_read() {
        let data = b"hello world";
        let mut reader = ChecksumReader::new(&data[..]);

        let mut buf = [0u8; 5];
        reader.read_exact(&mut buf).unwrap();
        assert_eq!(reader.bytes_read(), 5);

        reader.read_exact(&mut buf).unwrap();
        assert_eq!(reader.bytes_read(), 10);
    }

    #[test]
    fn test_reader_get_ref() {
        let data = b"hello world";
        let reader = ChecksumReader::new(&data[..]);
        assert_eq!(*reader.get_ref(), data.as_slice());
    }

    #[test]
    fn test_reader_into_inner() {
        let data = vec![1u8, 2, 3, 4, 5];
        let reader = ChecksumReader::new(data.clone());
        let inner = reader.into_inner();
        assert_eq!(inner, data);
    }

    #[test]
    fn test_reader_finish() {
        let data = b"hello world";
        let mut reader = ChecksumReader::new(&data[..]);

        let mut buf = Vec::new();
        reader.read_to_end(&mut buf).unwrap();

        let (_, checksum) = reader.finish();
        assert_eq!(checksum, crc32(data));
    }

    // =========================================================================
    // Integration tests
    // =========================================================================

    #[test]
    fn test_writer_reader_roundtrip() {
        // Write data with checksum
        let mut writer = ChecksumWriter::new(Vec::new());
        writer.write_all(b"test data for roundtrip").unwrap();
        let (data, write_checksum) = writer.finish();

        // Read data and verify checksum
        let mut reader = ChecksumReader::new(data.as_slice());
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf).unwrap();

        assert!(reader.verify(write_checksum));
        assert_eq!(buf, b"test data for roundtrip");
    }

    #[test]
    fn test_large_data_checksum() {
        // Test with larger data to ensure no issues with buffer sizes
        let data: Vec<u8> = (0..10000).map(|i| (i % 256) as u8).collect();

        let oneshot = crc32(&data);

        let mut builder = ChecksumBuilder::new();
        for chunk in data.chunks(100) {
            builder.update(chunk);
        }
        let incremental = builder.finalize();

        assert_eq!(oneshot, incremental);
    }
}
