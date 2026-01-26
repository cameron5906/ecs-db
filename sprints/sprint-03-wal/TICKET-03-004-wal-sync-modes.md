# TICKET-03-004: WAL Sync Modes (Revised - Configuration Only)

## Metadata
- **Sprint:** 03
- **Priority:** P1
- **Complexity:** S
- **Depends On:** TICKET-02-011 (fjall StorageEngine Adapter)
- **Blocks:** TICKET-04-016

## Revision Notice
> **ARCHITECTURAL CHANGE**: This ticket is simplified to configuration.
> - **Previous**: Custom sync mode implementation with platform-specific code
> - **Revised**: Document and configure fjall's sync behavior

## Description

Configure and document fjall's durability/sync behavior for different use cases. fjall handles platform-specific sync operations internally.

## Acceptance Criteria
- [ ] Document fjall's sync options
- [ ] Define configuration presets for different durability needs
- [ ] Integrate sync configuration into FjallConfig

## Technical Details

### Sync Configuration
```rust
/// Durability mode for write operations
#[derive(Debug, Clone, Copy, Default)]
pub enum DurabilityMode {
    /// Sync after every batch (safest, slowest)
    SyncEach,
    /// Let fjall batch syncs (balanced)
    #[default]
    Batched,
    /// No explicit sync (fastest, relies on OS)
    NoSync,
}

impl DurabilityMode {
    pub fn to_fjall_config(&self) -> bool {
        match self {
            DurabilityMode::SyncEach => true,
            DurabilityMode::Batched => false,
            DurabilityMode::NoSync => false,
        }
    }
}
```

### Trade-offs

| Mode | Durability | Performance | Use Case |
|------|------------|-------------|----------|
| SyncEach | Highest | Slowest | Financial data, critical records |
| Batched | Good | Fast | General production use |
| NoSync | None | Fastest | Testing, ephemeral data |

## fjall Platform Handling

fjall handles platform-specific sync internally:
- Linux: `fdatasync()`
- macOS: `F_FULLFSYNC` when needed
- Windows: `FlushFileBuffers()`

We don't need to implement platform-specific code.

## Testing Requirements
- [ ] Verify each mode produces expected behavior
- [ ] Benchmark performance difference between modes

## Original Design Reference

The original platform-specific sync implementation is preserved in git history.
