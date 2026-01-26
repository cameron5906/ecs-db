# TICKET-04-006: SSTable Bloom Filter

## Metadata
- **Sprint:** 04
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-04-004 (SSTable File Format)
- **Blocks:** TICKET-04-008, TICKET-04-009

## Description

Implement Bloom filters for SSTable files to enable efficient negative lookups. A Bloom filter is a space-efficient probabilistic data structure that can definitively say "key not present" but may have false positives for "key present". This reduces unnecessary disk reads by 50-80% for keys not in the SSTable.

The implementation uses a tiered false positive rate (FPR) based on LSM level: stricter filters for hot levels (L0-L1) that are accessed more frequently, and more relaxed filters for cold levels to save space.

## Acceptance Criteria

- [ ] Bloom filter with configurable false positive rate
- [ ] Tiered FPR: 0.1% for L0-L1, 1% for L2-L3, 5% for L4+
- [ ] Efficient hash function (xxHash or MurmurHash)
- [ ] Serialization/deserialization for SSTable storage
- [ ] 50-80% reduction in unnecessary disk reads
- [ ] Bloom filter builder for SSTable writer
- [ ] Thread-safe read access

## Technical Details

### File Location
`ecsdb-storage/src/sstable/bloom.rs`

### Bloom Filter Theory

```
Optimal parameters:
- m = bits in filter
- n = expected number of elements
- k = number of hash functions
- p = false positive rate

m = -n * ln(p) / (ln(2)^2)
k = (m/n) * ln(2)

For p = 0.1% (0.001), we need ~14.4 bits per key
For p = 1% (0.01), we need ~9.6 bits per key
For p = 5% (0.05), we need ~6.2 bits per key
```

### Data Structures

```rust
use std::hash::{Hash, Hasher};
use xxhash_rust::xxh3::{xxh3_64, xxh3_64_with_seed};

/// Bloom filter false positive rate tiers based on LSM level
#[derive(Debug, Clone, Copy)]
pub enum BloomFilterTier {
    /// Hot tier (L0-L1): 0.1% FPR
    Hot,
    /// Warm tier (L2-L3): 1% FPR
    Warm,
    /// Cold tier (L4+): 5% FPR
    Cold,
}

impl BloomFilterTier {
    /// Get the tier for a given LSM level
    pub fn from_level(level: u32) -> Self {
        match level {
            0 | 1 => BloomFilterTier::Hot,
            2 | 3 => BloomFilterTier::Warm,
            _ => BloomFilterTier::Cold,
        }
    }

    /// Get the false positive rate for this tier
    pub fn fpr(&self) -> f64 {
        match self {
            BloomFilterTier::Hot => 0.001,  // 0.1%
            BloomFilterTier::Warm => 0.01,   // 1%
            BloomFilterTier::Cold => 0.05,   // 5%
        }
    }

    /// Get bits per key for this tier
    pub fn bits_per_key(&self) -> f64 {
        let p = self.fpr();
        -p.ln() / (2.0_f64.ln().powi(2))
    }
}

/// Configuration for Bloom filter creation
#[derive(Debug, Clone)]
pub struct BloomFilterConfig {
    /// Target false positive rate
    pub fpr: f64,
    /// Expected number of keys (for sizing)
    pub expected_keys: usize,
}

impl BloomFilterConfig {
    /// Create config for a specific tier and key count
    pub fn for_tier(tier: BloomFilterTier, expected_keys: usize) -> Self {
        Self {
            fpr: tier.fpr(),
            expected_keys,
        }
    }

    /// Calculate optimal number of bits
    pub fn optimal_bits(&self) -> usize {
        if self.expected_keys == 0 {
            return 64; // Minimum size
        }
        let m = -(self.expected_keys as f64) * self.fpr.ln()
            / (2.0_f64.ln().powi(2));
        (m.ceil() as usize).max(64)
    }

    /// Calculate optimal number of hash functions
    pub fn optimal_hashes(&self) -> u8 {
        if self.expected_keys == 0 {
            return 1;
        }
        let bits = self.optimal_bits();
        let k = (bits as f64 / self.expected_keys as f64) * 2.0_f64.ln();
        (k.round() as u8).clamp(1, 30)
    }
}

/// A Bloom filter for efficient set membership testing
#[derive(Clone)]
pub struct BloomFilter {
    /// Bit array (packed as bytes)
    bits: Vec<u8>,
    /// Number of bits in the filter
    num_bits: usize,
    /// Number of hash functions
    num_hashes: u8,
}

impl BloomFilter {
    /// Create a new Bloom filter with the given configuration
    pub fn new(config: &BloomFilterConfig) -> Self {
        let num_bits = config.optimal_bits();
        let num_hashes = config.optimal_hashes();
        let num_bytes = (num_bits + 7) / 8;

        Self {
            bits: vec![0u8; num_bytes],
            num_bits,
            num_hashes,
        }
    }

    /// Create a Bloom filter with explicit parameters
    pub fn with_params(num_bits: usize, num_hashes: u8) -> Self {
        let num_bytes = (num_bits + 7) / 8;
        Self {
            bits: vec![0u8; num_bytes],
            num_bits,
            num_hashes,
        }
    }

    /// Add a key to the filter
    pub fn add(&mut self, key: &[u8]) {
        let (h1, h2) = self.hash_pair(key);

        for i in 0..self.num_hashes as u64 {
            let bit_idx = self.nth_hash(h1, h2, i) % self.num_bits as u64;
            self.set_bit(bit_idx as usize);
        }
    }

    /// Check if a key might be in the set
    /// Returns true if the key might be present (may be false positive)
    /// Returns false if the key is definitely not present
    pub fn may_contain(&self, key: &[u8]) -> bool {
        let (h1, h2) = self.hash_pair(key);

        for i in 0..self.num_hashes as u64 {
            let bit_idx = self.nth_hash(h1, h2, i) % self.num_bits as u64;
            if !self.get_bit(bit_idx as usize) {
                return false;
            }
        }

        true
    }

    /// Compute two independent hashes for double hashing
    fn hash_pair(&self, key: &[u8]) -> (u64, u64) {
        let h1 = xxh3_64(key);
        let h2 = xxh3_64_with_seed(key, 0xDEADBEEF);
        (h1, h2)
    }

    /// Compute the nth hash using double hashing: h(i) = h1 + i*h2
    fn nth_hash(&self, h1: u64, h2: u64, i: u64) -> u64 {
        h1.wrapping_add(i.wrapping_mul(h2))
    }

    /// Set a bit in the filter
    fn set_bit(&mut self, idx: usize) {
        let byte_idx = idx / 8;
        let bit_offset = idx % 8;
        self.bits[byte_idx] |= 1 << bit_offset;
    }

    /// Get a bit from the filter
    fn get_bit(&self, idx: usize) -> bool {
        let byte_idx = idx / 8;
        let bit_offset = idx % 8;
        (self.bits[byte_idx] & (1 << bit_offset)) != 0
    }

    /// Get the size in bytes
    pub fn size_bytes(&self) -> usize {
        self.bits.len()
    }

    /// Get the number of bits
    pub fn num_bits(&self) -> usize {
        self.num_bits
    }

    /// Get the number of hash functions
    pub fn num_hashes(&self) -> u8 {
        self.num_hashes
    }

    /// Estimate the false positive rate based on fill ratio
    pub fn estimated_fpr(&self, num_keys: usize) -> f64 {
        let k = self.num_hashes as f64;
        let m = self.num_bits as f64;
        let n = num_keys as f64;

        // FPR ≈ (1 - e^(-kn/m))^k
        (1.0 - (-k * n / m).exp()).powf(k)
    }
}

impl std::fmt::Debug for BloomFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BloomFilter")
            .field("num_bits", &self.num_bits)
            .field("num_hashes", &self.num_hashes)
            .field("size_bytes", &self.bits.len())
            .finish()
    }
}
```

### Serialization

```rust
/// Bloom filter header for serialization
#[derive(Debug, Clone, Copy)]
pub struct BloomFilterHeader {
    /// Number of bits in the filter
    pub num_bits: u32,
    /// Number of hash functions
    pub num_hashes: u8,
    /// Reserved for future use
    pub _reserved: [u8; 3],
}

impl BloomFilterHeader {
    pub const SIZE: usize = 8;

    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut buf = [0u8; Self::SIZE];
        buf[0..4].copy_from_slice(&self.num_bits.to_le_bytes());
        buf[4] = self.num_hashes;
        buf
    }

    pub fn from_bytes(data: &[u8]) -> Self {
        Self {
            num_bits: u32::from_le_bytes(data[0..4].try_into().unwrap()),
            num_hashes: data[4],
            _reserved: [0; 3],
        }
    }
}

impl BloomFilter {
    /// Serialize the Bloom filter to bytes
    pub fn to_bytes(&self) -> Vec<u8> {
        let header = BloomFilterHeader {
            num_bits: self.num_bits as u32,
            num_hashes: self.num_hashes,
            _reserved: [0; 3],
        };

        let mut buf = Vec::with_capacity(BloomFilterHeader::SIZE + self.bits.len());
        buf.extend_from_slice(&header.to_bytes());
        buf.extend_from_slice(&self.bits);
        buf
    }

    /// Deserialize a Bloom filter from bytes
    pub fn from_bytes(data: &[u8]) -> Result<Self, BloomFilterError> {
        if data.len() < BloomFilterHeader::SIZE {
            return Err(BloomFilterError::InvalidData("Data too short".into()));
        }

        let header = BloomFilterHeader::from_bytes(&data[..BloomFilterHeader::SIZE]);
        let bits = data[BloomFilterHeader::SIZE..].to_vec();

        let expected_bytes = (header.num_bits as usize + 7) / 8;
        if bits.len() != expected_bytes {
            return Err(BloomFilterError::InvalidData(
                format!("Expected {} bytes, got {}", expected_bytes, bits.len())
            ));
        }

        Ok(Self {
            bits,
            num_bits: header.num_bits as usize,
            num_hashes: header.num_hashes,
        })
    }
}

/// Errors related to Bloom filter operations
#[derive(Debug, thiserror::Error)]
pub enum BloomFilterError {
    #[error("Invalid Bloom filter data: {0}")]
    InvalidData(String),
}
```

### Builder for SSTable Integration

```rust
/// Builder for creating Bloom filters during SSTable construction
pub struct BloomFilterBuilder {
    /// Keys collected for building
    keys: Vec<Vec<u8>>,
    /// LSM level for tier selection
    level: u32,
}

impl BloomFilterBuilder {
    /// Create a new builder for the given LSM level
    pub fn new(level: u32) -> Self {
        Self {
            keys: Vec::new(),
            level,
        }
    }

    /// Add a key to the builder
    pub fn add_key(&mut self, key: &[u8]) {
        self.keys.push(key.to_vec());
    }

    /// Add a key without cloning (takes ownership)
    pub fn add_key_owned(&mut self, key: Vec<u8>) {
        self.keys.push(key);
    }

    /// Get the number of keys added
    pub fn key_count(&self) -> usize {
        self.keys.len()
    }

    /// Build the Bloom filter
    pub fn build(self) -> BloomFilter {
        let tier = BloomFilterTier::from_level(self.level);
        let config = BloomFilterConfig::for_tier(tier, self.keys.len());

        let mut filter = BloomFilter::new(&config);
        for key in &self.keys {
            filter.add(key);
        }

        filter
    }

    /// Build the filter and return serialized bytes
    pub fn build_bytes(self) -> Vec<u8> {
        self.build().to_bytes()
    }

    /// Estimated size of the final filter in bytes
    pub fn estimated_size(&self) -> usize {
        let tier = BloomFilterTier::from_level(self.level);
        let config = BloomFilterConfig::for_tier(tier, self.keys.len());
        (config.optimal_bits() + 7) / 8 + BloomFilterHeader::SIZE
    }
}

/// Thread-safe wrapper for read-only Bloom filter access
pub struct SharedBloomFilter {
    inner: BloomFilter,
}

impl SharedBloomFilter {
    pub fn new(filter: BloomFilter) -> Self {
        Self { inner: filter }
    }

    pub fn may_contain(&self, key: &[u8]) -> bool {
        self.inner.may_contain(key)
    }
}

unsafe impl Send for SharedBloomFilter {}
unsafe impl Sync for SharedBloomFilter {}
```

### Implementation Notes

- xxHash is used for its excellent performance and distribution
- Double hashing (h1 + i*h2) generates k hash values from 2 hash computations
- The tiered FPR balances memory usage vs read amplification across levels
- At L0-L1, we sacrifice ~5 extra bits/key for 10x better FPR
- Bloom filters are immutable after construction, enabling lock-free reads

## Files to Create/Modify

| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/sstable/bloom.rs` | Create | Bloom filter implementation |
| `ecsdb-storage/src/sstable/mod.rs` | Modify | Export bloom types |
| `ecsdb-storage/Cargo.toml` | Modify | Add xxhash-rust dependency |

## Testing Requirements

- [ ] Unit tests for basic add/contains operations
- [ ] Unit tests for false positive rate measurement
- [ ] Unit tests for serialization roundtrip
- [ ] Unit tests for tier-based configuration
- [ ] Benchmark for hash performance
- [ ] Statistical test for FPR accuracy

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_basic_operations() {
        let config = BloomFilterConfig {
            fpr: 0.01,
            expected_keys: 100,
        };
        let mut filter = BloomFilter::new(&config);

        filter.add(b"key1");
        filter.add(b"key2");
        filter.add(b"key3");

        assert!(filter.may_contain(b"key1"));
        assert!(filter.may_contain(b"key2"));
        assert!(filter.may_contain(b"key3"));
    }

    #[test]
    fn test_false_negative_never_happens() {
        let config = BloomFilterConfig {
            fpr: 0.01,
            expected_keys: 10000,
        };
        let mut filter = BloomFilter::new(&config);

        let keys: Vec<Vec<u8>> = (0..10000)
            .map(|i| format!("key_{:08}", i).into_bytes())
            .collect();

        for key in &keys {
            filter.add(key);
        }

        // All added keys MUST be found
        for key in &keys {
            assert!(filter.may_contain(key), "False negative for {:?}", key);
        }
    }

    #[test]
    fn test_false_positive_rate() {
        let expected_keys = 10000;
        let config = BloomFilterConfig {
            fpr: 0.01, // 1%
            expected_keys,
        };
        let mut filter = BloomFilter::new(&config);

        // Add known keys
        for i in 0..expected_keys {
            filter.add(format!("known_{:08}", i).as_bytes());
        }

        // Test unknown keys
        let mut false_positives = 0;
        let test_count = 100000;

        for i in 0..test_count {
            if filter.may_contain(format!("unknown_{:08}", i).as_bytes()) {
                false_positives += 1;
            }
        }

        let actual_fpr = false_positives as f64 / test_count as f64;
        println!("Actual FPR: {:.4}%, Expected: 1%", actual_fpr * 100.0);

        // Allow some variance (should be roughly 1% ± 0.5%)
        assert!(actual_fpr < 0.02, "FPR too high: {}", actual_fpr);
    }

    #[test]
    fn test_serialization_roundtrip() {
        let config = BloomFilterConfig {
            fpr: 0.01,
            expected_keys: 1000,
        };
        let mut filter = BloomFilter::new(&config);

        for i in 0..1000 {
            filter.add(format!("key{}", i).as_bytes());
        }

        let bytes = filter.to_bytes();
        let restored = BloomFilter::from_bytes(&bytes).unwrap();

        assert_eq!(filter.num_bits, restored.num_bits);
        assert_eq!(filter.num_hashes, restored.num_hashes);

        // Check all keys still found
        for i in 0..1000 {
            assert!(restored.may_contain(format!("key{}", i).as_bytes()));
        }
    }

    #[test]
    fn test_tier_configuration() {
        let hot = BloomFilterTier::from_level(0);
        let warm = BloomFilterTier::from_level(2);
        let cold = BloomFilterTier::from_level(5);

        assert_eq!(hot.fpr(), 0.001);
        assert_eq!(warm.fpr(), 0.01);
        assert_eq!(cold.fpr(), 0.05);

        // Hot tier needs more bits per key
        assert!(hot.bits_per_key() > warm.bits_per_key());
        assert!(warm.bits_per_key() > cold.bits_per_key());
    }

    #[test]
    fn test_builder() {
        let mut builder = BloomFilterBuilder::new(0); // Hot tier

        for i in 0..1000 {
            builder.add_key(format!("key{}", i).as_bytes());
        }

        let filter = builder.build();

        for i in 0..1000 {
            assert!(filter.may_contain(format!("key{}", i).as_bytes()));
        }
    }

    #[test]
    fn test_empty_filter() {
        let config = BloomFilterConfig {
            fpr: 0.01,
            expected_keys: 0,
        };
        let filter = BloomFilter::new(&config);

        assert!(!filter.may_contain(b"any_key"));
    }
}
```

## Definition of Done

- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] FPR accuracy verified statistically
- [ ] Documentation complete
- [ ] Code reviewed and approved
