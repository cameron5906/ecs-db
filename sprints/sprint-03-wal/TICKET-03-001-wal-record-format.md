# TICKET-03-001: WAL Record Format (Revised - DELEGATED TO FJALL)

## Metadata
- **Sprint:** 03
- **Priority:** P2
- **Complexity:** S
- **Depends On:** TICKET-02-011 (fjall StorageEngine Adapter)
- **Blocks:** None (optional ticket)

## Revision Notice
> **ARCHITECTURAL CHANGE**: This ticket is now **OPTIONAL/DEFERRED**.
> - **Previous**: Custom WAL record format with serialization/deserialization
> - **Revised**: Delegated to fjall's built-in WAL
>
> fjall provides a production-quality Write-Ahead Log. We use it directly.

## Status: DEFERRED

This ticket is deferred indefinitely. fjall handles WAL internally:
- Write-ahead logging for durability
- Record format and serialization
- CRC checksums for integrity
- Segment rotation and cleanup

## What We DO Need

### Transaction Context
While fjall handles the WAL, we need to track transaction context at our layer:

```rust
/// Transaction context for MVCC
#[derive(Debug, Clone, Copy)]
pub struct TransactionContext {
    /// Transaction ID
    pub xid: u64,
    /// Snapshot timestamp
    pub snapshot_ts: u64,
    /// Whether this transaction has committed
    pub committed: bool,
}
```

### Operation Types (for our transaction layer)
```rust
/// Types of operations in a transaction
#[derive(Debug, Clone)]
pub enum Operation {
    /// Insert entity with components
    InsertEntity {
        entity_id: Uuid,
        components: Vec<(String, Vec<u8>)>,
    },
    /// Update component on entity
    UpdateComponent {
        entity_id: Uuid,
        component_name: String,
        data: Vec<u8>,
    },
    /// Delete entity
    DeleteEntity {
        entity_id: Uuid,
    },
    /// Add edge between entities
    AddEdge {
        parent_id: Uuid,
        child_id: Uuid,
    },
    /// Remove edge
    RemoveEdge {
        parent_id: Uuid,
        child_id: Uuid,
    },
}
```

## fjall WAL Configuration

```rust
// fjall handles WAL configuration
fjall::Config::new(&data_dir)
    .fsync_each_batch(true)  // Sync after each write for durability
```

## Original Design Reference

The original WAL record format specification is preserved in git history for reference if we ever need a custom WAL implementation.
