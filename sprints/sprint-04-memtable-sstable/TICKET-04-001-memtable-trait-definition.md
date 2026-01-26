# TICKET-04-001: MemTable Trait Definition (Revised - Simplified)

## Metadata
- **Sprint:** 04
- **Priority:** P1
- **Complexity:** S
- **Depends On:** TICKET-02-011 (fjall StorageEngine Adapter)
- **Blocks:** TICKET-04-003

## Revision Notice
> **ARCHITECTURAL CHANGE**: This ticket has been significantly simplified.
> - **Previous**: Custom MemTable trait and data structures for LSM-tree
> - **Revised**: Thin wrapper/documentation for fjall's built-in MemTable
>
> fjall handles MemTable management internally. This ticket now defines the **interface contract** we rely on from fjall, not a custom implementation.

## Description
Document the MemTable behavior we rely on from fjall and define any wrapper types needed for our API. fjall provides a built-in concurrent skip list MemTable with automatic flush to SSTables. We leverage this rather than implementing our own.

## Acceptance Criteria
- [ ] Document fjall's MemTable guarantees we depend on
- [ ] Define MemTableConfig wrapper for fjall configuration
- [ ] Verify fjall's MemTable meets our performance requirements
- [ ] Create integration tests validating expected behavior

## Technical Details

### fjall MemTable Guarantees (Documentation)

fjall provides the following MemTable behavior that ECSdb depends on:

1. **Concurrent Access**: Lock-free reads, concurrent writes
2. **Sorted Order**: Keys stored in lexicographic order
3. **Size Limits**: Configurable max size before flush (default 64MB)
4. **Automatic Flush**: Background flush to SSTable when full
5. **WAL Integration**: All writes logged before MemTable insert
6. **Tombstones**: Delete operations create tombstone markers

### Wrapper Configuration
```rust
/// Configuration for MemTable behavior (passed to fjall)
#[derive(Debug, Clone)]
pub struct MemTableConfig {
    /// Maximum size in bytes before flush (default: 64MB)
    pub max_size_bytes: usize,

    /// Number of MemTables allowed before stalling writes (default: 3)
    pub max_immutable_memtables: usize,
}

impl Default for MemTableConfig {
    fn default() -> Self {
        Self {
            max_size_bytes: 64 * 1024 * 1024,  // 64MB
            max_immutable_memtables: 3,
        }
    }
}

impl MemTableConfig {
    /// Translate to fjall Config options
    pub fn apply_to_fjall_config(&self, config: fjall::Config) -> fjall::Config {
        config.max_write_buffer_size(self.max_size_bytes as u64)
    }
}

/// Entry types for MemTable entries (for testing/verification)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemTableEntry {
    Value(Vec<u8>),
    Tombstone,
}

impl MemTableEntry {
    pub fn is_tombstone(&self) -> bool {
        matches!(self, MemTableEntry::Tombstone)
    }

    pub fn value(&self) -> Option<&[u8]> {
        match self {
            MemTableEntry::Value(v) => Some(v),
            MemTableEntry::Tombstone => None,
        }
    }
}
```

### Performance Requirements (Validation)

fjall must meet these requirements (verified via benchmarks):

| Operation | Target | Verification |
|-----------|--------|--------------|
| Point write | 500K ops/sec | Benchmark |
| Point read (cached) | 2M ops/sec | Benchmark |
| Concurrent writes (4 threads) | 400K ops/sec total | Stress test |
| Flush latency | <100ms for 64MB | Benchmark |

### Integration Points

1. **FjallStorageEngine**: Uses MemTableConfig during initialization
2. **Write Path**: fjall handles MemTable insert automatically
3. **Read Path**: fjall reads from MemTable before SSTables
4. **Flush Trigger**: fjall monitors size and flushes automatically

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/memtable/mod.rs` | Create | MemTableConfig and entry types |
| `ecsdb-storage/src/memtable/config.rs` | Create | Configuration wrapper |
| `ecsdb-storage/src/lib.rs` | Modify | Export memtable module |

## Testing Requirements
- [ ] Integration test: Verify writes appear in reads immediately
- [ ] Integration test: Verify automatic flush at size threshold
- [ ] Benchmark: Point write throughput
- [ ] Benchmark: Concurrent write throughput
- [ ] Stress test: High contention workload

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] fjall MemTable behavior documented
- [ ] Performance requirements validated
