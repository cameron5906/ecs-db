# TICKET-02-008: ecsdb-storage Crate Initialization

## Metadata
- **Sprint:** 02
- **Priority:** P0
- **Complexity:** S
- **Depends On:** TICKET-01-001
- **Blocks:** TICKET-02-001, TICKET-02-002, TICKET-02-003, TICKET-02-004, TICKET-02-005, TICKET-02-006, TICKET-02-007, TICKET-02-009, TICKET-02-010

## Description
Initialize the `ecsdb-storage` crate within the workspace. This crate will contain all storage engine types, traits, and implementations. Set up the crate structure, dependencies, and module organization to support the Sprint 02 deliverables.

## Acceptance Criteria
- [ ] Crate created at `ecsdb-storage/`
- [ ] Cargo.toml configured with required dependencies
- [ ] Module structure established
- [ ] Crate compiles successfully
- [ ] Re-exports organized for clean public API
- [ ] Error types established at crate root

## Technical Details

### Data Structures
```rust
// ecsdb-storage/Cargo.toml
[package]
name = "ecsdb-storage"
version.workspace = true
edition.workspace = true
authors.workspace = true
license.workspace = true
repository.workspace = true
rust-version.workspace = true

description = "Storage engine for ECSdb"

[dependencies]
# Serialization
serde = { workspace = true }
serde_json = { workspace = true }

# Async runtime
tokio = { workspace = true }
async-trait = "0.1"
futures = "0.3"

# Error handling
thiserror = { workspace = true }

# Utilities
chrono = { workspace = true }
bytes = { workspace = true }
parking_lot = { workspace = true }
hex = "0.4"
rand = "0.8"

# Storage
crc32fast = { workspace = true }

# Tracing
tracing = { workspace = true }

[dev-dependencies]
# Testing
tokio = { workspace = true, features = ["test-util", "macros"] }
proptest = { workspace = true }
tempfile = { workspace = true }
criterion = { workspace = true }

[[bench]]
name = "id_generation"
harness = false
```

```rust
// ecsdb-storage/src/lib.rs

//! ECSdb Storage Engine
//!
//! This crate provides the core storage types and traits for ECSdb.
//! It defines the fundamental data structures (Entity, Edge, EntityId),
//! the storage engine trait, and utilities for key encoding and checksums.
//!
//! # Modules
//!
//! - [`entity`] - Entity type and state management
//! - [`id`] - EntityId with partition support
//! - [`edge`] - Edge type for relationships
//! - [`jsonb`] - JSONB value wrapper
//! - [`engine`] - StorageEngine trait
//! - [`sequence`] - LSN and Sequence types
//! - [`page`] - Page types and constants
//! - [`encoding`] - Key encoding utilities
//! - [`checksum`] - Checksum utilities

#![warn(missing_docs)]
#![warn(rustdoc::missing_crate_level_docs)]

pub mod checksum;
pub mod edge;
pub mod encoding;
pub mod engine;
pub mod entity;
pub mod id;
pub mod jsonb;
pub mod page;
pub mod sequence;

// Re-export commonly used types at crate root
pub use edge::{Edge, EdgeKey, EdgeQuery, EdgeType};
pub use engine::{StorageEngine, StorageError, StorageResult};
pub use entity::{Entity, EntityState};
pub use id::{EntityId, EntityIdGenerator, EntityType};
pub use jsonb::JsonbValue;
pub use page::{PageId, PageType, PAGE_SIZE};
pub use sequence::{Lsn, LsnGenerator, Sequence, SequenceGenerator};

/// Prelude module for convenient imports
pub mod prelude {
    pub use crate::edge::{Edge, EdgeKey, EdgeQuery, EdgeType};
    pub use crate::engine::{StorageEngine, StorageError, StorageResult};
    pub use crate::entity::{Entity, EntityState};
    pub use crate::id::{EntityId, EntityIdGenerator, EntityType};
    pub use crate::jsonb::JsonbValue;
    pub use crate::page::{PageId, PageType, PAGE_SIZE};
    pub use crate::sequence::{Lsn, Sequence};
    pub use crate::jsonb;
}
```

### Module Structure
```
ecsdb-storage/
├── Cargo.toml
├── src/
│   ├── lib.rs           # Crate root with re-exports
│   ├── entity.rs        # TICKET-02-001
│   ├── id.rs            # TICKET-02-002
│   ├── edge.rs          # TICKET-02-003
│   ├── jsonb.rs         # TICKET-02-004
│   ├── engine.rs        # TICKET-02-005
│   ├── sequence.rs      # TICKET-02-006
│   ├── page.rs          # TICKET-02-007
│   ├── encoding.rs      # TICKET-02-009
│   └── checksum.rs      # TICKET-02-010
└── benches/
    └── id_generation.rs # Benchmark for EntityId generation
```

### Implementation Notes
- Use workspace dependencies where available for version consistency
- Enable `missing_docs` warning to enforce documentation
- Prelude module allows `use ecsdb_storage::prelude::*;`
- Module files will be created by subsequent tickets
- Benchmark harness set up for performance testing

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/Cargo.toml` | Create | Crate manifest with dependencies |
| `ecsdb-storage/src/lib.rs` | Create | Crate root with module declarations |
| `Cargo.toml` (workspace) | Modify | Add ecsdb-storage to members if not present |

## Testing Requirements
- [ ] `cargo check -p ecsdb-storage` succeeds
- [ ] `cargo doc -p ecsdb-storage` builds documentation
- [ ] `cargo clippy -p ecsdb-storage` passes with no warnings

## Definition of Done
- [ ] Crate compiles with no warnings
- [ ] Crate is a member of the workspace
- [ ] Documentation builds successfully
- [ ] Module structure ready for subsequent tickets
- [ ] All dependency versions are consistent with workspace
