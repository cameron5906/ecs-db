# TICKET-03-007: WAL Garbage Collection (Revised - DELEGATED TO FJALL)

## Metadata
- **Sprint:** 03
- **Priority:** P2
- **Complexity:** S
- **Depends On:** TICKET-02-011 (fjall StorageEngine Adapter)
- **Blocks:** None (optional ticket)

## Revision Notice
> **ARCHITECTURAL CHANGE**: This ticket is now **OPTIONAL/DEFERRED**.
> - **Previous**: Custom WAL garbage collection with LSN tracking
> - **Revised**: Delegated to fjall's built-in WAL cleanup
>
> fjall handles WAL segment cleanup automatically during compaction.

## Status: DEFERRED

This ticket is deferred indefinitely. fjall handles:
- WAL segment cleanup after data is flushed to SSTables
- Tracking of safe deletion points
- Background cleanup during compaction

## fjall WAL Cleanup Behavior

```rust
// fjall automatically cleans up WAL segments that are no longer needed
// This happens as part of the compaction process

// We can trigger manual compaction if needed
engine.compact().await?;
```

## What We May Need

If we need to track transaction-related cleanup:

```rust
/// Track active transactions for MVCC visibility
pub struct ActiveTransactions {
    active: HashSet<u64>,
    min_active_xid: u64,
}

impl ActiveTransactions {
    /// Register a new transaction
    pub fn register(&mut self, xid: u64) {
        self.active.insert(xid);
        self.update_min();
    }

    /// Unregister a completed transaction
    pub fn unregister(&mut self, xid: u64) {
        self.active.remove(&xid);
        self.update_min();
    }

    /// Get the minimum active transaction ID
    /// (for visibility/vacuum purposes)
    pub fn min_xid(&self) -> u64 {
        self.min_active_xid
    }
}
```

This is for MVCC visibility purposes, not WAL cleanup.

## Original Design Reference

The original WAL garbage collection design is preserved in git history.
