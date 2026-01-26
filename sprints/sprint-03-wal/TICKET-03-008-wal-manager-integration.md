# TICKET-03-008: WAL Manager Integration (Revised - DELEGATED TO FJALL)

## Metadata
- **Sprint:** 03
- **Priority:** P2
- **Complexity:** S
- **Depends On:** TICKET-02-011 (fjall StorageEngine Adapter)
- **Blocks:** None (optional ticket)

## Revision Notice
> **ARCHITECTURAL CHANGE**: This ticket is now **OPTIONAL/DEFERRED**.
> - **Previous**: Comprehensive WalManager integrating all WAL components
> - **Revised**: Delegated to fjall's built-in WAL management
>
> fjall provides a complete WAL solution. We don't need a separate WalManager.

## Status: DEFERRED

This ticket is deferred indefinitely. fjall provides:
- Integrated WAL as part of Keyspace
- Automatic write durability
- Recovery on open
- No separate WAL manager needed

## fjall WAL Integration

```rust
// fjall integrates WAL transparently

// Durable writes
engine.put(cf, key, value).await?;

// Persist/sync
engine.flush().await?;

// Recovery happens automatically on open
let engine = FjallStorageEngine::open(config)?;
// WAL already replayed
```

## What We DO Need

Instead of a WalManager, we have a simpler abstraction:

```rust
/// Durability configuration for the storage layer
pub struct DurabilityConfig {
    /// Whether to sync after each write batch
    pub sync_each_batch: bool,

    /// Whether to sync on transaction commit
    pub sync_on_commit: bool,
}

impl Default for DurabilityConfig {
    fn default() -> Self {
        Self {
            sync_each_batch: false,
            sync_on_commit: true,
        }
    }
}

/// Durability wrapper for the storage engine
pub struct DurableStorage<E: StorageEngine> {
    engine: E,
    config: DurabilityConfig,
}

impl<E: StorageEngine> DurableStorage<E> {
    pub async fn commit(&self) -> Result<(), Error> {
        if self.config.sync_on_commit {
            self.engine.flush().await?;
        }
        Ok(())
    }
}
```

## Original Design Reference

The original WalManager design is preserved in git history.
