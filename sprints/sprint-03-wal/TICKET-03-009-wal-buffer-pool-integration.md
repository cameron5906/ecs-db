# TICKET-03-009: WAL and Buffer Pool Integration (Revised - DELEGATED TO FJALL)

## Metadata
- **Sprint:** 03
- **Priority:** P2
- **Complexity:** S
- **Depends On:** TICKET-02-011 (fjall StorageEngine Adapter)
- **Blocks:** None (optional ticket)

## Revision Notice
> **ARCHITECTURAL CHANGE**: This ticket is now **OPTIONAL/DEFERRED**.
> - **Previous**: Custom integration between WAL and buffer pool with LSN tracking
> - **Revised**: Delegated to fjall's internal architecture
>
> fjall integrates MemTable, WAL, and block cache internally.

## Status: DEFERRED

This ticket is deferred indefinitely. fjall handles:
- Write path: WAL → MemTable → SSTable
- Read path: MemTable → Block Cache → SSTable
- Checkpoint coordination
- Page LSN tracking (internal to fjall)
- WAL force-before-flush protocol

## fjall Internal Architecture

```
Write Path (automatic):
  put(key, value) → WAL → MemTable → (background) → SSTable

Read Path (automatic):
  get(key) → MemTable → Block Cache → SSTable

Checkpoint (automatic):
  fjall::Keyspace::persist() flushes MemTable + syncs WAL

fjall manages all coordination internally.
```

## What We Configure

The only configuration we provide is via FjallConfig:

```rust
pub struct FjallConfig {
    // MemTable size (triggers flush to SSTable)
    pub max_write_buffer_size: usize,

    // Block cache size (for read caching)
    pub block_cache_size: usize,

    // Sync behavior
    pub sync_writes: bool,
}
```

## Our Checkpoint Semantics

While fjall handles low-level checkpointing, we may need application-level checkpoints for MVCC:

```rust
/// Application-level checkpoint for MVCC transaction boundaries
pub struct MvccCheckpoint {
    /// Highest committed transaction ID at checkpoint
    pub committed_xid: u64,
    /// Timestamp of checkpoint
    pub timestamp: DateTime<Utc>,
}

impl MvccCheckpoint {
    pub async fn create<E: StorageEngine>(engine: &E, xid: u64) -> Result<Self, Error> {
        // Persist checkpoint marker to _metadata
        engine.put("_metadata", b"checkpoint:latest", &xid.to_be_bytes()).await?;
        engine.flush().await?;

        Ok(Self {
            committed_xid: xid,
            timestamp: Utc::now(),
        })
    }
}
```

## Original Design Reference

The original WAL/buffer pool integration design is preserved in git history.
