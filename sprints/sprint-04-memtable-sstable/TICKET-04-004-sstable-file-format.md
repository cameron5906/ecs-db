# TICKET-04-004: SSTable File Format (Revised - DELEGATED TO FJALL)

## Metadata
- **Sprint:** 04
- **Priority:** P2
- **Complexity:** S
- **Depends On:** TICKET-02-011 (fjall StorageEngine Adapter)
- **Blocks:** None (optional ticket)

## Revision Notice
> **ARCHITECTURAL CHANGE**: This ticket is now **OPTIONAL/DEFERRED**.
> - **Previous**: Custom SSTable file format specification and implementation
> - **Revised**: Delegated to fjall's internal SSTable format (LSM-tree segments)
>
> fjall uses its own internal SSTable-like segment format. We don't need to define our own.

## Status: DEFERRED

This ticket is deferred indefinitely. fjall handles SSTable/segment format internally:
- Data blocks with prefix compression
- Bloom filters for point lookups
- Index blocks for range queries
- Compression (LZ4, ZSTD)
- Checksums for integrity

## What We DO Need

While we don't implement custom SSTable format, we need to understand fjall's behavior:

### Key Encoding
We control key format that goes INTO fjall:
```rust
// Entity metadata key
fn encode_entity_key(id: &Uuid) -> [u8; 16] {
    *id.as_bytes()
}

// Component data key (per column family)
fn encode_component_key(entity_id: Uuid, version: u64) -> [u8; 24] {
    let mut key = [0u8; 24];
    key[0..16].copy_from_slice(entity_id.as_bytes());
    key[16..24].copy_from_slice(&version.to_be_bytes());
    key
}
```

### Value Serialization
We control how values are serialized:
```rust
// Entity metadata uses MessagePack
let bytes = rmp_serde::to_vec(&entity)?;

// Component data uses MessagePack
let bytes = rmp_serde::to_vec(&component_data)?;
```

## Documentation Task

Instead of implementing SSTable format, document:
- Key encoding conventions for each column family
- Value serialization format (MessagePack)
- Expected key ordering for efficient scans

## Original Design Reference

The original SSTable format specification remains in git history for reference if we ever need a custom storage backend.
