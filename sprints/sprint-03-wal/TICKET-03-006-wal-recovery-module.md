# TICKET-03-006: WAL Recovery Module (Revised - Simplified)

## Metadata
- **Sprint:** 03
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-02-011 (fjall StorageEngine Adapter)
- **Blocks:** None

## Revision Notice
> **ARCHITECTURAL CHANGE**: This ticket is significantly simplified.
> - **Previous**: Full ARIES-style WAL recovery with analysis, redo, and undo phases
> - **Revised**: MVCC transaction resolution layer built on top of fjall's automatic recovery
>
> fjall handles WAL replay automatically. We only need to resolve MVCC transaction visibility.

## Description

While fjall handles WAL replay during database open, we need a transaction recovery layer that resolves MVCC visibility for in-progress transactions at crash time. This layer scans the `_metadata` column family to build a transaction table and marks uncommitted data as invisible.

## Acceptance Criteria
- [ ] TransactionTable built from committed transaction records
- [ ] Uncommitted transaction detection
- [ ] MVCC visibility resolution for recovered data
- [ ] Integration with database startup sequence

## Technical Details

### Data Structures
```rust
use std::collections::HashSet;

/// Transaction state after recovery
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionState {
    Committed,
    Aborted,
    Unknown, // Crashed before commit/abort
}

/// Transaction entry from recovery scan
#[derive(Debug, Clone)]
pub struct TransactionEntry {
    pub xid: u64,
    pub state: TransactionState,
    pub commit_time: Option<u64>,
}

/// Transaction table for MVCC visibility resolution
pub struct TransactionTable {
    committed: HashSet<u64>,
    aborted: HashSet<u64>,
    max_committed_xid: u64,
}

impl TransactionTable {
    pub fn new() -> Self {
        Self {
            committed: HashSet::new(),
            aborted: HashSet::new(),
            max_committed_xid: 0,
        }
    }

    /// Check if a transaction is committed
    pub fn is_committed(&self, xid: u64) -> bool {
        self.committed.contains(&xid)
    }

    /// Check if a transaction is aborted (or crashed)
    pub fn is_aborted(&self, xid: u64) -> bool {
        self.aborted.contains(&xid) ||
        (!self.committed.contains(&xid) && xid < self.max_committed_xid)
    }

    /// Register a committed transaction
    pub fn mark_committed(&mut self, xid: u64) {
        self.committed.insert(xid);
        if xid > self.max_committed_xid {
            self.max_committed_xid = xid;
        }
    }

    /// Get the next transaction ID to allocate
    pub fn next_xid(&self) -> u64 {
        self.max_committed_xid + 1
    }
}

/// Result of recovery process
#[derive(Debug)]
pub struct RecoveryResult {
    pub committed_txns: usize,
    pub aborted_txns: usize,
    pub next_xid: u64,
}
```

### Recovery Process
```rust
/// Recover transaction state from storage
pub async fn recover_transactions<E: StorageEngine>(
    engine: &E,
) -> Result<TransactionTable, RecoveryError> {
    let mut table = TransactionTable::new();

    // Scan _metadata for committed transaction records
    // (We store commit markers in _metadata)
    let iter = engine.scan_prefix(
        "_metadata",
        b"txn_commit:",
        Default::default(),
    ).await?;

    for result in iter {
        let (key, value) = result?;
        let xid = parse_xid_from_key(&key)?;
        table.mark_committed(xid);
    }

    Ok(table)
}
```

### Integration with Startup
```rust
impl Database {
    pub async fn open(config: DatabaseConfig) -> Result<Self, Error> {
        // 1. Open fjall (automatic WAL recovery happens here)
        let engine = FjallStorageEngine::open(config.storage)?;

        // 2. Recover transaction table
        let txn_table = recover_transactions(&engine).await?;

        // 3. Initialize MVCC manager with recovered state
        let mvcc = MvccManager::with_next_xid(txn_table.next_xid());

        Ok(Self { engine, mvcc, txn_table })
    }
}
```

### MVCC Visibility with Recovery
```rust
impl MvccManager {
    /// Check if a record is visible, considering crashed transactions
    pub fn is_visible(&self, xmin: u64, xmax: u64, snapshot: &Snapshot) -> bool {
        // xmin must be committed AND before snapshot
        let xmin_visible = self.txn_table.is_committed(xmin)
            && xmin < snapshot.xmax;

        // xmax must be 0, aborted, or after snapshot
        let not_deleted = xmax == 0
            || self.txn_table.is_aborted(xmax)
            || xmax >= snapshot.xmax;

        xmin_visible && not_deleted
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-txn/src/recovery.rs` | Create | TransactionTable and recovery logic |
| `ecsdb-txn/src/lib.rs` | Modify | Export recovery module |

## Testing Requirements
- [ ] Unit test: TransactionTable committed/aborted tracking
- [ ] Unit test: Visibility rules with crashed transactions
- [ ] Integration test: Recovery after simulated crash

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added
- [ ] Integrates with database startup sequence

## Original Design Reference

The original full ARIES recovery design is preserved in git history.
