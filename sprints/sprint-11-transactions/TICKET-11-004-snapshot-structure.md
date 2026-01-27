# TICKET-11-004: Snapshot Structure

## Metadata
- **Sprint:** 11
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-11-001, TICKET-11-002
- **Blocks:** TICKET-11-005, TICKET-11-011

## Description
Implement the `Snapshot` structure that captures a consistent point-in-time view of the database for MVCC. The snapshot includes xmin (earliest visible transaction), xmax (first invisible transaction), and an active transactions bitmap used to determine tuple visibility.

## Acceptance Criteria
- [x] Snapshot struct with xmin, xmax, and active_txns bitmap
- [x] Efficient bitmap representation for active transactions
- [x] Snapshot creation from current transaction state
- [x] Snapshot comparison and containment operations
- [x] Memory-efficient storage for typical workloads

## Technical Details

### Snapshot Layout
```
Snapshot Structure:
┌─────────────────────────────────────────────────────────────────┐
│  xmin: TransactionId   - Oldest active transaction at snapshot  │
│  xmax: TransactionId   - First transaction ID not yet assigned  │
│  active_txns: Bitmap   - Set of active txns in [xmin, xmax)     │
└─────────────────────────────────────────────────────────────────┘

Visibility Rule:
  A tuple with xmin=T is visible if:
    1. T < snapshot.xmin (committed before snapshot), OR
    2. T >= snapshot.xmin AND T < snapshot.xmax AND T NOT IN active_txns
```

### Data Structures
```rust
// ecsdb-txn/src/snapshot.rs

use crate::id::TransactionId;
use smallvec::SmallVec;
use std::collections::BTreeSet;

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub xmin: TransactionId,
    pub xmax: TransactionId,
    active_txns: ActiveTransactions,
    pub taken_at: std::time::Instant,
}

#[derive(Debug, Clone)]
enum ActiveTransactions {
    Small(SmallVec<[TransactionId; 16]>),
    Large(BTreeSet<TransactionId>),
}

impl Snapshot {
    const SMALL_THRESHOLD: usize = 64;

    pub fn new(xmin: TransactionId, xmax: TransactionId, active: Vec<TransactionId>) -> Self {
        let active_txns = if active.len() <= Self::SMALL_THRESHOLD {
            let mut sv = SmallVec::new();
            sv.extend(active);
            ActiveTransactions::Small(sv)
        } else {
            ActiveTransactions::Large(active.into_iter().collect())
        };

        Self {
            xmin,
            xmax,
            active_txns,
            taken_at: std::time::Instant::now(),
        }
    }

    pub fn empty() -> Self {
        Self {
            xmin: TransactionId::MIN,
            xmax: TransactionId::MIN,
            active_txns: ActiveTransactions::Small(SmallVec::new()),
            taken_at: std::time::Instant::now(),
        }
    }

    pub fn is_txn_active(&self, txn_id: TransactionId) -> bool {
        if txn_id < self.xmin || txn_id >= self.xmax {
            return false;
        }

        match &self.active_txns {
            ActiveTransactions::Small(sv) => sv.contains(&txn_id),
            ActiveTransactions::Large(set) => set.contains(&txn_id),
        }
    }

    pub fn is_txn_committed(&self, txn_id: TransactionId) -> bool {
        if txn_id < self.xmin {
            return true;
        }
        if txn_id >= self.xmax {
            return false;
        }
        !self.is_txn_active(txn_id)
    }

    pub fn is_txn_visible(&self, txn_id: TransactionId) -> bool {
        self.is_txn_committed(txn_id)
    }

    pub fn active_count(&self) -> usize {
        match &self.active_txns {
            ActiveTransactions::Small(sv) => sv.len(),
            ActiveTransactions::Large(set) => set.len(),
        }
    }

    pub fn active_transactions(&self) -> impl Iterator<Item = TransactionId> + '_ {
        match &self.active_txns {
            ActiveTransactions::Small(sv) => {
                ActiveTxnIter::Small(sv.iter().copied())
            }
            ActiveTransactions::Large(set) => {
                ActiveTxnIter::Large(set.iter().copied())
            }
        }
    }

    pub fn oldest_active(&self) -> Option<TransactionId> {
        match &self.active_txns {
            ActiveTransactions::Small(sv) => sv.iter().min().copied(),
            ActiveTransactions::Large(set) => set.iter().next().copied(),
        }
    }

    pub fn is_newer_than(&self, other: &Snapshot) -> bool {
        self.xmax > other.xmax
    }

    pub fn contains(&self, other: &Snapshot) -> bool {
        self.xmin <= other.xmin && self.xmax >= other.xmax
    }

    pub fn advance_xmin(&mut self, new_xmin: TransactionId) {
        if new_xmin > self.xmin {
            self.xmin = new_xmin;
            match &mut self.active_txns {
                ActiveTransactions::Small(sv) => {
                    sv.retain(|&id| id >= new_xmin);
                }
                ActiveTransactions::Large(set) => {
                    *set = set.split_off(&new_xmin);
                }
            }
        }
    }
}

enum ActiveTxnIter<'a> {
    Small(std::iter::Copied<std::slice::Iter<'a, TransactionId>>),
    Large(std::iter::Copied<std::collections::btree_set::Iter<'a, TransactionId>>),
}

impl<'a> Iterator for ActiveTxnIter<'a> {
    type Item = TransactionId;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Small(iter) => iter.next(),
            Self::Large(iter) => iter.next(),
        }
    }
}
```

### Snapshot Builder
```rust
// ecsdb-txn/src/snapshot.rs (continued)

pub struct SnapshotBuilder {
    xmin: Option<TransactionId>,
    xmax: Option<TransactionId>,
    active: Vec<TransactionId>,
}

impl SnapshotBuilder {
    pub fn new() -> Self {
        Self {
            xmin: None,
            xmax: None,
            active: Vec::new(),
        }
    }

    pub fn xmin(mut self, xmin: TransactionId) -> Self {
        self.xmin = Some(xmin);
        self
    }

    pub fn xmax(mut self, xmax: TransactionId) -> Self {
        self.xmax = Some(xmax);
        self
    }

    pub fn add_active(mut self, txn_id: TransactionId) -> Self {
        self.active.push(txn_id);
        self
    }

    pub fn active_transactions(mut self, txns: impl IntoIterator<Item = TransactionId>) -> Self {
        self.active.extend(txns);
        self
    }

    pub fn build(self) -> Snapshot {
        let xmin = self.xmin.unwrap_or(TransactionId::MIN);
        let xmax = self.xmax.unwrap_or(TransactionId::MIN);
        Snapshot::new(xmin, xmax, self.active)
    }
}

impl Default for SnapshotBuilder {
    fn default() -> Self {
        Self::new()
    }
}
```

### Serialization for WAL
```rust
// ecsdb-txn/src/snapshot.rs (continued)

impl Snapshot {
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(24 + self.active_count() * 8);

        buf.extend_from_slice(&self.xmin.raw().to_le_bytes());
        buf.extend_from_slice(&self.xmax.raw().to_le_bytes());

        let count = self.active_count() as u64;
        buf.extend_from_slice(&count.to_le_bytes());

        for txn_id in self.active_transactions() {
            buf.extend_from_slice(&txn_id.raw().to_le_bytes());
        }

        buf
    }

    pub fn deserialize(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 24 {
            return None;
        }

        let xmin = TransactionId::new(u64::from_le_bytes(bytes[0..8].try_into().ok()?));
        let xmax = TransactionId::new(u64::from_le_bytes(bytes[8..16].try_into().ok()?));
        let count = u64::from_le_bytes(bytes[16..24].try_into().ok()?) as usize;

        if bytes.len() < 24 + count * 8 {
            return None;
        }

        let mut active = Vec::with_capacity(count);
        for i in 0..count {
            let offset = 24 + i * 8;
            let txn_id = TransactionId::new(
                u64::from_le_bytes(bytes[offset..offset + 8].try_into().ok()?)
            );
            active.push(txn_id);
        }

        Some(Self::new(xmin, xmax, active))
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/src/snapshot.rs` | Create | Snapshot implementation |
| `ecsdb-txn/src/lib.rs` | Modify | Add snapshot module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_snapshot_visibility() {
        let snapshot = SnapshotBuilder::new()
            .xmin(TransactionId::from_parts(1, 100))
            .xmax(TransactionId::from_parts(1, 200))
            .add_active(TransactionId::from_parts(1, 150))
            .add_active(TransactionId::from_parts(1, 175))
            .build();

        assert!(snapshot.is_txn_visible(TransactionId::from_parts(1, 50)));
        assert!(snapshot.is_txn_visible(TransactionId::from_parts(1, 120)));
        assert!(!snapshot.is_txn_visible(TransactionId::from_parts(1, 150)));
        assert!(!snapshot.is_txn_visible(TransactionId::from_parts(1, 175)));
        assert!(!snapshot.is_txn_visible(TransactionId::from_parts(1, 250)));
    }

    #[test]
    fn test_snapshot_active_tracking() {
        let active: Vec<_> = (100..200)
            .map(|seq| TransactionId::from_parts(1, seq))
            .collect();

        let snapshot = Snapshot::new(
            TransactionId::from_parts(1, 100),
            TransactionId::from_parts(1, 300),
            active.clone(),
        );

        assert_eq!(snapshot.active_count(), 100);

        for id in &active {
            assert!(snapshot.is_txn_active(*id));
        }
    }

    #[test]
    fn test_snapshot_serialization() {
        let snapshot = SnapshotBuilder::new()
            .xmin(TransactionId::from_parts(1, 100))
            .xmax(TransactionId::from_parts(1, 200))
            .add_active(TransactionId::from_parts(1, 150))
            .build();

        let bytes = snapshot.serialize();
        let restored = Snapshot::deserialize(&bytes).unwrap();

        assert_eq!(restored.xmin, snapshot.xmin);
        assert_eq!(restored.xmax, snapshot.xmax);
        assert_eq!(restored.active_count(), snapshot.active_count());
    }

    #[test]
    fn test_snapshot_advance_xmin() {
        let mut snapshot = SnapshotBuilder::new()
            .xmin(TransactionId::from_parts(1, 100))
            .xmax(TransactionId::from_parts(1, 200))
            .add_active(TransactionId::from_parts(1, 110))
            .add_active(TransactionId::from_parts(1, 150))
            .build();

        snapshot.advance_xmin(TransactionId::from_parts(1, 120));

        assert_eq!(snapshot.xmin, TransactionId::from_parts(1, 120));
        assert!(!snapshot.is_txn_active(TransactionId::from_parts(1, 110)));
        assert!(snapshot.is_txn_active(TransactionId::from_parts(1, 150)));
    }
}
```

## Performance Considerations
- SmallVec optimization for typical transaction counts (<64 active)
- BTreeSet for ordered iteration when needed for large active sets
- Serialization designed for WAL efficiency (fixed-size header)
- Contains check is O(log n) or O(n) depending on active transaction count

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass
- [x] Serialization/deserialization verified
- [x] Memory usage benchmarked
- [x] Documentation added for public types
