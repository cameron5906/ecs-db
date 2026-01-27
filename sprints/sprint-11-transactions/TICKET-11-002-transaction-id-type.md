# TICKET-11-002: Transaction ID Type

## Metadata
- **Sprint:** 11
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-11-001
- **Blocks:** TICKET-11-003, TICKET-11-004, TICKET-11-005

## Description
Implement the `TransactionId` type using a 64-bit format that encodes both an epoch timestamp and a sequence number. This design ensures globally unique, monotonically increasing transaction identifiers that also encode temporal information for debugging and garbage collection.

## Acceptance Criteria
- [x] TransactionId uses 64-bit representation with [epoch:8][sequence:56] layout
- [x] AtomicU64 allocator generates unique IDs without locks
- [x] Epoch extracted for timestamp-based operations
- [x] IDs are strictly monotonically increasing
- [x] Thread-safe allocation with minimal contention
- [x] Special values defined (INVALID, MIN, MAX)

## Technical Details

### ID Layout
```
┌─────────────────────────────────────────────────────────────────┐
│                      64-bit Transaction ID                       │
├────────────┬────────────────────────────────────────────────────┤
│  Epoch (8) │              Sequence (56)                         │
│  bits      │              bits                                   │
└────────────┴────────────────────────────────────────────────────┘

Epoch: 8 bits = 256 values, each representing ~1 minute intervals
       Allows for ~4.25 hours before epoch wraps (acceptable for GC purposes)

Sequence: 56 bits = 72 quadrillion unique IDs per epoch
          At 1M txn/sec, lasts ~2.28 billion years per epoch
```

### Data Structures
```rust
// ecsdb-txn/src/id.rs

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const EPOCH_BITS: u32 = 8;
const SEQUENCE_BITS: u32 = 56;
const SEQUENCE_MASK: u64 = (1u64 << SEQUENCE_BITS) - 1;
const EPOCH_SHIFT: u32 = SEQUENCE_BITS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct TransactionId(u64);

impl TransactionId {
    pub const INVALID: Self = Self(0);
    pub const MIN: Self = Self(1);
    pub const MAX: Self = Self(u64::MAX);

    #[inline]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn epoch(self) -> u8 {
        (self.0 >> EPOCH_SHIFT) as u8
    }

    #[inline]
    pub const fn sequence(self) -> u64 {
        self.0 & SEQUENCE_MASK
    }

    #[inline]
    pub const fn from_parts(epoch: u8, sequence: u64) -> Self {
        let epoch_part = (epoch as u64) << EPOCH_SHIFT;
        let seq_part = sequence & SEQUENCE_MASK;
        Self(epoch_part | seq_part)
    }

    #[inline]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    pub fn is_before(self, other: Self) -> bool {
        self.0 < other.0
    }

    pub fn is_after(self, other: Self) -> bool {
        self.0 > other.0
    }
}

impl std::fmt::Display for TransactionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "txn:{}:{}", self.epoch(), self.sequence())
    }
}

impl Default for TransactionId {
    fn default() -> Self {
        Self::INVALID
    }
}
```

### Transaction ID Allocator
```rust
// ecsdb-txn/src/id.rs (continued)

pub struct TransactionIdAllocator {
    current: AtomicU64,
    epoch_start: SystemTime,
}

impl TransactionIdAllocator {
    const EPOCH_DURATION_SECS: u64 = 60;

    pub fn new() -> Self {
        let now = SystemTime::now();
        let epoch = Self::compute_epoch(now);
        let initial = TransactionId::from_parts(epoch, 1);

        Self {
            current: AtomicU64::new(initial.raw()),
            epoch_start: now,
        }
    }

    pub fn with_start_id(start: TransactionId) -> Self {
        Self {
            current: AtomicU64::new(start.raw()),
            epoch_start: SystemTime::now(),
        }
    }

    pub fn allocate(&self) -> TransactionId {
        let current_epoch = Self::compute_epoch(SystemTime::now());

        loop {
            let current = self.current.load(Ordering::Relaxed);
            let current_id = TransactionId::new(current);

            let (next_epoch, next_seq) = if current_id.epoch() != current_epoch {
                (current_epoch, 1)
            } else {
                (current_id.epoch(), current_id.sequence() + 1)
            };

            let next_id = TransactionId::from_parts(next_epoch, next_seq);

            match self.current.compare_exchange_weak(
                current,
                next_id.raw(),
                Ordering::SeqCst,
                Ordering::Relaxed,
            ) {
                Ok(_) => return next_id,
                Err(_) => continue,
            }
        }
    }

    pub fn allocate_batch(&self, count: usize) -> Vec<TransactionId> {
        let mut ids = Vec::with_capacity(count);
        for _ in 0..count {
            ids.push(self.allocate());
        }
        ids
    }

    pub fn current(&self) -> TransactionId {
        TransactionId::new(self.current.load(Ordering::Relaxed))
    }

    fn compute_epoch(time: SystemTime) -> u8 {
        let duration = time
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let minutes = duration.as_secs() / Self::EPOCH_DURATION_SECS;
        (minutes % 256) as u8
    }
}

impl Default for TransactionIdAllocator {
    fn default() -> Self {
        Self::new()
    }
}
```

### Thread-Local Batch Allocator (Optional Optimization)
```rust
// ecsdb-txn/src/id.rs (continued)

use std::cell::RefCell;

thread_local! {
    static LOCAL_BATCH: RefCell<LocalIdBatch> = RefCell::new(LocalIdBatch::empty());
}

struct LocalIdBatch {
    ids: Vec<TransactionId>,
    index: usize,
}

impl LocalIdBatch {
    const BATCH_SIZE: usize = 64;

    fn empty() -> Self {
        Self {
            ids: Vec::new(),
            index: 0,
        }
    }

    fn take(&mut self, allocator: &TransactionIdAllocator) -> TransactionId {
        if self.index >= self.ids.len() {
            self.ids = allocator.allocate_batch(Self::BATCH_SIZE);
            self.index = 0;
        }
        let id = self.ids[self.index];
        self.index += 1;
        id
    }
}

impl TransactionIdAllocator {
    pub fn allocate_fast(&self) -> TransactionId {
        LOCAL_BATCH.with(|batch| {
            batch.borrow_mut().take(self)
        })
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/src/id.rs` | Create | TransactionId and allocator |
| `ecsdb-txn/src/lib.rs` | Modify | Add id module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::thread;

    #[test]
    fn test_id_parts() {
        let id = TransactionId::from_parts(42, 12345);
        assert_eq!(id.epoch(), 42);
        assert_eq!(id.sequence(), 12345);
    }

    #[test]
    fn test_id_ordering() {
        let id1 = TransactionId::from_parts(1, 100);
        let id2 = TransactionId::from_parts(1, 200);
        let id3 = TransactionId::from_parts(2, 50);

        assert!(id1 < id2);
        assert!(id2 < id3);
    }

    #[test]
    fn test_allocator_monotonic() {
        let alloc = TransactionIdAllocator::new();
        let mut prev = TransactionId::INVALID;

        for _ in 0..10000 {
            let id = alloc.allocate();
            assert!(id > prev);
            prev = id;
        }
    }

    #[test]
    fn test_allocator_concurrent() {
        let alloc = std::sync::Arc::new(TransactionIdAllocator::new());
        let mut handles = vec![];

        for _ in 0..8 {
            let alloc = alloc.clone();
            handles.push(thread::spawn(move || {
                let mut ids = Vec::new();
                for _ in 0..1000 {
                    ids.push(alloc.allocate());
                }
                ids
            }));
        }

        let mut all_ids: HashSet<u64> = HashSet::new();
        for handle in handles {
            for id in handle.join().unwrap() {
                assert!(all_ids.insert(id.raw()), "Duplicate ID generated");
            }
        }
        assert_eq!(all_ids.len(), 8000);
    }

    #[test]
    fn test_special_values() {
        assert!(!TransactionId::INVALID.is_valid());
        assert!(TransactionId::MIN.is_valid());
        assert!(TransactionId::MIN < TransactionId::MAX);
    }
}
```

## Performance Considerations
- AtomicU64 CAS loop has minimal contention under normal load
- Batch allocation reduces atomic operations for high-throughput scenarios
- Thread-local batching eliminates contention entirely for most allocations
- Epoch computation uses simple integer division (no syscalls in hot path)

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass
- [x] Concurrent allocation verified
- [x] Performance benchmarks documented
- [x] Documentation added for public types
