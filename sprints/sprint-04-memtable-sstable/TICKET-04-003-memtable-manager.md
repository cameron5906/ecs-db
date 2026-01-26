# TICKET-04-003: MemTable Manager (Revised - DELEGATED TO FJALL)

## Metadata
- **Sprint:** 04
- **Priority:** P2
- **Complexity:** S
- **Depends On:** TICKET-04-001
- **Blocks:** None (optional ticket)

## Revision Notice
> **ARCHITECTURAL CHANGE**: This ticket is now **OPTIONAL/DEFERRED**.
> - **Previous**: Custom MemTable lifecycle manager with rotation, backpressure, and flush coordination
> - **Revised**: Delegated to fjall's built-in MemTable management
>
> fjall handles all MemTable lifecycle internally: rotation when full, immutable queue management, backpressure, and flush coordination.

## Status: DEFERRED

This ticket is deferred indefinitely. fjall's Keyspace handles:
- MemTable rotation when size threshold reached
- Queue of immutable MemTables
- Backpressure when write stalls are needed
- Coordination with background flush/compaction

## fjall Behavior We Rely On

```rust
// These operations happen automatically within fjall:

// 1. Write buffer management
fjall::Config::max_write_buffer_size(64 * 1024 * 1024); // 64MB

// 2. Automatic rotation on size limit
// fjall rotates to new MemTable when current is full

// 3. Backpressure via write stalls
// fjall stalls writes when too many immutable MemTables

// 4. Flush triggers
// fjall flushes immutables to SSTables in background
```

## If Custom Behavior Is Needed

If we need custom MemTable management behavior not supported by fjall:

1. **Memory budgeting**: Use fjall's block cache configuration
2. **Flush scheduling**: Configure fjall's background threads
3. **Write stalling**: Adjust immutable MemTable limits

Only implement custom manager if fjall configuration is insufficient.

## Original Design Reference

The original ticket design for custom MemTable manager remains in git history for reference if needed.
