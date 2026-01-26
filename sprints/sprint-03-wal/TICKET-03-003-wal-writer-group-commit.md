# TICKET-03-003: WAL Writer Group Commit (Revised - DELEGATED TO FJALL)

## Metadata
- **Sprint:** 03
- **Priority:** P2
- **Complexity:** S
- **Depends On:** TICKET-02-011 (fjall StorageEngine Adapter)
- **Blocks:** None (optional ticket)

## Revision Notice
> **ARCHITECTURAL CHANGE**: This ticket is now **OPTIONAL/DEFERRED**.
> - **Previous**: Custom group commit implementation for batching WAL syncs
> - **Revised**: Delegated to fjall's built-in write batching
>
> fjall's write batching provides similar benefits to group commit.

## Status: DEFERRED

This ticket is deferred indefinitely. fjall provides:
- Batch write API for atomic multi-key operations
- Internal write buffering before sync
- Configurable sync behavior

## Batch Writing via fjall

```rust
// Use fjall's batch API for group commit semantics
use crate::engine::{StorageEngine, WriteBatch};

let mut batch = WriteBatch::new();
batch.put("cf1", key1.to_vec(), value1.to_vec());
batch.put("cf2", key2.to_vec(), value2.to_vec());
engine.write_batch(batch).await?;

// One sync for the entire batch - equivalent to group commit
```

## Original Design Reference

The original group commit design is preserved in git history.
