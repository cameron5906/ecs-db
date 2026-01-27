# TICKET-11-005: Visibility Rules

## Metadata
- **Sprint:** 11
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-11-002, TICKET-11-003, TICKET-11-004
- **Blocks:** TICKET-11-006, TICKET-11-012

## Description
Implement the `VisibilityChecker` that determines whether a tuple version is visible to a given transaction based on the MVCC rules. This includes checking xmin/xmax against the transaction's snapshot and handling various edge cases like in-progress transactions and aborted writes.

## Acceptance Criteria
- [x] is_visible function implementing MVCC visibility rules
- [x] Support for snapshot-based visibility (RepeatableRead, Serializable)
- [x] Support for current-committed visibility (ReadCommitted)
- [x] Handling of tuple creation (xmin) and deletion (xmax)
- [x] Self-visibility for uncommitted changes
- [x] Efficient hint bits for committed/aborted status

## Technical Details

### Visibility Rules
```
MVCC Visibility Decision Tree:

1. If xmin is the current transaction:
   - Tuple was created by this transaction
   - Visible if xmax is not set OR xmax is not this transaction

2. If xmin is committed (relative to snapshot):
   - If xmax is not set: VISIBLE
   - If xmax is the current transaction: NOT VISIBLE (we deleted it)
   - If xmax is committed: NOT VISIBLE (someone else deleted it)
   - If xmax is aborted: VISIBLE (delete was rolled back)
   - If xmax is in-progress: VISIBLE (delete not yet committed)

3. If xmin is aborted: NOT VISIBLE

4. If xmin is in-progress (not current txn): NOT VISIBLE
```

### Data Structures
```rust
// ecsdb-txn/src/visibility.rs

use crate::id::TransactionId;
use crate::snapshot::Snapshot;
use crate::state::TransactionState;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HintBits {
    Unknown = 0,
    XminCommitted = 1,
    XminAborted = 2,
    XmaxCommitted = 4,
    XmaxAborted = 8,
}

#[derive(Debug)]
pub struct TupleHeader {
    pub xmin: TransactionId,
    pub xmax: TransactionId,
    hints: AtomicU8,
}

impl TupleHeader {
    pub const XMAX_INVALID: TransactionId = TransactionId::INVALID;

    pub fn new(xmin: TransactionId) -> Self {
        Self {
            xmin,
            xmax: Self::XMAX_INVALID,
            hints: AtomicU8::new(0),
        }
    }

    pub fn with_xmax(mut self, xmax: TransactionId) -> Self {
        self.xmax = xmax;
        self
    }

    pub fn is_deleted(&self) -> bool {
        self.xmax.is_valid()
    }

    pub fn set_xmin_committed(&self) {
        self.hints.fetch_or(HintBits::XminCommitted as u8, Ordering::Relaxed);
    }

    pub fn set_xmin_aborted(&self) {
        self.hints.fetch_or(HintBits::XminAborted as u8, Ordering::Relaxed);
    }

    pub fn set_xmax_committed(&self) {
        self.hints.fetch_or(HintBits::XmaxCommitted as u8, Ordering::Relaxed);
    }

    pub fn set_xmax_aborted(&self) {
        self.hints.fetch_or(HintBits::XmaxAborted as u8, Ordering::Relaxed);
    }

    pub fn is_xmin_committed(&self) -> Option<bool> {
        let hints = self.hints.load(Ordering::Relaxed);
        if hints & (HintBits::XminCommitted as u8) != 0 {
            Some(true)
        } else if hints & (HintBits::XminAborted as u8) != 0 {
            Some(false)
        } else {
            None
        }
    }

    pub fn is_xmax_committed(&self) -> Option<bool> {
        let hints = self.hints.load(Ordering::Relaxed);
        if hints & (HintBits::XmaxCommitted as u8) != 0 {
            Some(true)
        } else if hints & (HintBits::XmaxAborted as u8) != 0 {
            Some(false)
        } else {
            None
        }
    }
}

impl Clone for TupleHeader {
    fn clone(&self) -> Self {
        Self {
            xmin: self.xmin,
            xmax: self.xmax,
            hints: AtomicU8::new(self.hints.load(Ordering::Relaxed)),
        }
    }
}
```

### Visibility Checker
```rust
// ecsdb-txn/src/visibility.rs (continued)

pub trait TransactionStatusLookup {
    fn get_status(&self, txn_id: TransactionId) -> Option<TransactionState>;
}

pub struct VisibilityChecker<'a, L: TransactionStatusLookup> {
    current_txn: TransactionId,
    snapshot: &'a Snapshot,
    lookup: &'a L,
}

impl<'a, L: TransactionStatusLookup> VisibilityChecker<'a, L> {
    pub fn new(current_txn: TransactionId, snapshot: &'a Snapshot, lookup: &'a L) -> Self {
        Self {
            current_txn,
            snapshot,
            lookup,
        }
    }

    pub fn is_visible(&self, header: &TupleHeader) -> bool {
        if header.xmin == self.current_txn {
            return self.check_self_visibility(header);
        }

        if !self.is_xmin_visible(header) {
            return false;
        }

        self.is_xmax_allows_visibility(header)
    }

    fn check_self_visibility(&self, header: &TupleHeader) -> bool {
        if !header.xmax.is_valid() {
            return true;
        }
        header.xmax != self.current_txn
    }

    fn is_xmin_visible(&self, header: &TupleHeader) -> bool {
        if let Some(committed) = header.is_xmin_committed() {
            if !committed {
                return false;
            }
            return self.snapshot.is_txn_visible(header.xmin);
        }

        if header.xmin < self.snapshot.xmin {
            header.set_xmin_committed();
            return true;
        }

        if header.xmin >= self.snapshot.xmax {
            return false;
        }

        if self.snapshot.is_txn_active(header.xmin) {
            return false;
        }

        match self.lookup.get_status(header.xmin) {
            Some(TransactionState::Committed) => {
                header.set_xmin_committed();
                true
            }
            Some(TransactionState::Aborted) => {
                header.set_xmin_aborted();
                false
            }
            _ => false,
        }
    }

    fn is_xmax_allows_visibility(&self, header: &TupleHeader) -> bool {
        if !header.xmax.is_valid() {
            return true;
        }

        if header.xmax == self.current_txn {
            return false;
        }

        if let Some(committed) = header.is_xmax_committed() {
            if committed {
                return !self.snapshot.is_txn_visible(header.xmax);
            }
            return true;
        }

        if header.xmax < self.snapshot.xmin {
            header.set_xmax_committed();
            return false;
        }

        if header.xmax >= self.snapshot.xmax {
            return true;
        }

        if self.snapshot.is_txn_active(header.xmax) {
            return true;
        }

        match self.lookup.get_status(header.xmax) {
            Some(TransactionState::Committed) => {
                header.set_xmax_committed();
                false
            }
            Some(TransactionState::Aborted) => {
                header.set_xmax_aborted();
                true
            }
            _ => true,
        }
    }
}
```

### Read Committed Visibility
```rust
// ecsdb-txn/src/visibility.rs (continued)

pub struct ReadCommittedChecker<'a, L: TransactionStatusLookup> {
    current_txn: TransactionId,
    lookup: &'a L,
}

impl<'a, L: TransactionStatusLookup> ReadCommittedChecker<'a, L> {
    pub fn new(current_txn: TransactionId, lookup: &'a L) -> Self {
        Self { current_txn, lookup }
    }

    pub fn is_visible(&self, header: &TupleHeader) -> bool {
        if header.xmin == self.current_txn {
            if !header.xmax.is_valid() {
                return true;
            }
            return header.xmax != self.current_txn;
        }

        if !self.is_xmin_committed(header) {
            return false;
        }

        self.is_xmax_not_committed(header)
    }

    fn is_xmin_committed(&self, header: &TupleHeader) -> bool {
        if let Some(committed) = header.is_xmin_committed() {
            return committed;
        }

        match self.lookup.get_status(header.xmin) {
            Some(TransactionState::Committed) => {
                header.set_xmin_committed();
                true
            }
            Some(TransactionState::Aborted) => {
                header.set_xmin_aborted();
                false
            }
            _ => false,
        }
    }

    fn is_xmax_not_committed(&self, header: &TupleHeader) -> bool {
        if !header.xmax.is_valid() {
            return true;
        }

        if header.xmax == self.current_txn {
            return false;
        }

        if let Some(committed) = header.is_xmax_committed() {
            return !committed;
        }

        match self.lookup.get_status(header.xmax) {
            Some(TransactionState::Committed) => {
                header.set_xmax_committed();
                false
            }
            Some(TransactionState::Aborted) => {
                header.set_xmax_aborted();
                true
            }
            _ => true,
        }
    }
}
```

### Visibility Result
```rust
// ecsdb-txn/src/visibility.rs (continued)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisibilityResult {
    Visible,
    Invisible,
    Deleted,
    MaybeVisible,
}

impl VisibilityResult {
    pub fn is_visible(self) -> bool {
        matches!(self, Self::Visible)
    }

    pub fn needs_recheck(self) -> bool {
        matches!(self, Self::MaybeVisible)
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/src/visibility.rs` | Create | Visibility checker implementation |
| `ecsdb-txn/src/lib.rs` | Modify | Add visibility module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct MockLookup {
        statuses: HashMap<TransactionId, TransactionState>,
    }

    impl TransactionStatusLookup for MockLookup {
        fn get_status(&self, txn_id: TransactionId) -> Option<TransactionState> {
            self.statuses.get(&txn_id).copied()
        }
    }

    #[test]
    fn test_self_created_visible() {
        let current = TransactionId::from_parts(1, 100);
        let header = TupleHeader::new(current);

        let lookup = MockLookup { statuses: HashMap::new() };
        let snapshot = Snapshot::empty();
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(checker.is_visible(&header));
    }

    #[test]
    fn test_self_deleted_invisible() {
        let current = TransactionId::from_parts(1, 100);
        let header = TupleHeader::new(current).with_xmax(current);

        let lookup = MockLookup { statuses: HashMap::new() };
        let snapshot = Snapshot::empty();
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(!checker.is_visible(&header));
    }

    #[test]
    fn test_committed_visible() {
        let creator = TransactionId::from_parts(1, 50);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator);

        let mut statuses = HashMap::new();
        statuses.insert(creator, TransactionState::Committed);
        let lookup = MockLookup { statuses };

        let snapshot = Snapshot::new(
            TransactionId::from_parts(1, 60),
            TransactionId::from_parts(1, 110),
            vec![],
        );
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(checker.is_visible(&header));
    }

    #[test]
    fn test_aborted_invisible() {
        let creator = TransactionId::from_parts(1, 50);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator);

        let mut statuses = HashMap::new();
        statuses.insert(creator, TransactionState::Aborted);
        let lookup = MockLookup { statuses };

        let snapshot = Snapshot::new(
            TransactionId::from_parts(1, 40),
            TransactionId::from_parts(1, 110),
            vec![TransactionId::from_parts(1, 50)],
        );
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(!checker.is_visible(&header));
    }

    #[test]
    fn test_deleted_by_committed_invisible() {
        let creator = TransactionId::from_parts(1, 50);
        let deleter = TransactionId::from_parts(1, 70);
        let current = TransactionId::from_parts(1, 100);

        let header = TupleHeader::new(creator).with_xmax(deleter);

        let mut statuses = HashMap::new();
        statuses.insert(creator, TransactionState::Committed);
        statuses.insert(deleter, TransactionState::Committed);
        let lookup = MockLookup { statuses };

        let snapshot = Snapshot::new(
            TransactionId::from_parts(1, 80),
            TransactionId::from_parts(1, 110),
            vec![],
        );
        let checker = VisibilityChecker::new(current, &snapshot, &lookup);

        assert!(!checker.is_visible(&header));
    }

    #[test]
    fn test_hint_bits_caching() {
        let creator = TransactionId::from_parts(1, 50);
        let header = TupleHeader::new(creator);

        assert!(header.is_xmin_committed().is_none());

        header.set_xmin_committed();
        assert_eq!(header.is_xmin_committed(), Some(true));
    }
}
```

## Performance Considerations
- Hint bits eliminate repeated transaction status lookups
- AtomicU8 for thread-safe hint bit updates without locks
- Early termination in visibility checks for common cases
- Snapshot-based checks avoid status lookups for old transactions

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass
- [x] Hint bits correctly cached and updated
- [x] Performance benchmarks completed
- [x] Documentation added for public types
