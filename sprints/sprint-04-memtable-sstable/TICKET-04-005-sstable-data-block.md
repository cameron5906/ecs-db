# TICKET-04-005: SSTable Data Block (Revised - DELEGATED TO FJALL)

## Metadata
- **Sprint:** 04
- **Priority:** P2
- **Complexity:** S
- **Depends On:** TICKET-04-004
- **Blocks:** None (optional ticket)

## Revision Notice
> **ARCHITECTURAL CHANGE**: This ticket is now **OPTIONAL/DEFERRED**.
> - **Previous**: Custom data block format with prefix compression and restart points
> - **Revised**: Delegated to fjall's internal block format
>
> fjall implements its own block format internally. We leverage its implementation.

## Status: DEFERRED

This ticket is deferred indefinitely. fjall's internal block format provides:
- Prefix compression for keys
- Restart points for binary search
- Block-level compression (LZ4/ZSTD)
- CRC checksums

## Key Points for Our Use

### What fjall Handles
1. **Block building**: Automatic during flush
2. **Block reading**: Transparent to our code
3. **Compression**: Configurable per-partition
4. **Checksums**: Automatic integrity verification

### What We Configure
```rust
// Compression level per partition
fjall::PartitionConfig::default()
    .compression(fjall::CompressionType::Lz4)
```

## Original Design Reference

The original SSTable data block design with prefix compression and restart points is preserved in git history for reference.
