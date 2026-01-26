# TICKET-01-001: Rust Workspace Setup

## Metadata
- **Sprint:** 01
- **Priority:** P0
- **Complexity:** S
- **Depends On:** None
- **Blocks:** TICKET-01-002, TICKET-01-003, TICKET-01-006, TICKET-02-008

## Description
Initialize the Rust workspace structure for ECSdb. This establishes the monorepo layout with all planned crates and configures workspace-level tooling for consistent code style and quality across the project.

## Acceptance Criteria
- [x] Cargo workspace created with virtual manifest
- [x] All planned crate directories defined as workspace members
- [x] Workspace-level dependencies configured for version consistency
- [x] rustfmt.toml configured with project style settings
- [x] clippy.toml configured with lint rules
- [x] .gitignore properly excludes build artifacts and IDE files

## Technical Details

### Data Structures
```rust
// Cargo.toml (workspace root)
[workspace]
resolver = "2"
members = [
    "ecsdb-core",
    "ecsdb-proto",
    "ecsdb-storage",
    "ecsdb-query",
    "ecsdb-server",
    "ecsdb-client",
]

[workspace.package]
version = "0.1.0"
edition = "2021"
authors = ["ECSdb Contributors"]
license = "MIT OR Apache-2.0"
repository = "https://github.com/your-org/ecs-db"
rust-version = "1.75"

[workspace.dependencies]
# Serialization
serde = { version = "1.0", features = ["derive"] }
serde_json = "1.0"

# Async runtime
tokio = { version = "1.35", features = ["full"] }

# gRPC
tonic = "0.11"
prost = "0.12"

# Error handling
thiserror = "1.0"
anyhow = "1.0"

# Utilities
uuid = { version = "1.6", features = ["v4", "v7", "serde"] }
chrono = { version = "0.4", features = ["serde"] }
bytes = "1.5"
parking_lot = "0.12"

# Storage
memmap2 = "0.9"
crc32fast = "1.3"
lz4_flex = "0.11"

# Tracing
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }

# Testing
criterion = "0.5"
proptest = "1.4"
tempfile = "3.9"
```

### Implementation Notes
- Use resolver = "2" for proper feature unification
- Pin major versions in workspace.dependencies for consistency
- Configure rust-version to enforce minimum supported Rust version
- Keep workspace members in alphabetical order for readability

### rustfmt.toml Settings
```toml
edition = "2021"
max_width = 100
tab_spaces = 4
use_small_heuristics = "Default"
imports_granularity = "Module"
group_imports = "StdExternalCrate"
reorder_imports = true
```

### clippy.toml Settings
```toml
msrv = "1.75"
cognitive-complexity-threshold = 25
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| Cargo.toml | Create | Workspace manifest with all members and shared dependencies |
| rustfmt.toml | Create | Code formatting configuration |
| clippy.toml | Create | Lint configuration |
| .gitignore | Create | Version control exclusions |

## Testing Requirements
- [x] `cargo check --workspace` succeeds
- [x] `cargo fmt --check` passes with no changes needed
- [x] `cargo clippy --workspace` passes with no warnings

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass
- [x] Documentation added
- [x] Workspace structure validated with `cargo metadata`
