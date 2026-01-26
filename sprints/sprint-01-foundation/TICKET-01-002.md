# TICKET-01-002: ecsdb-core Crate Initialization

## Metadata
- **Sprint:** 01
- **Priority:** P0
- **Complexity:** S
- **Depends On:** TICKET-01-001
- **Blocks:** TICKET-01-004, TICKET-01-005, TICKET-02-001, TICKET-02-002, TICKET-02-003, TICKET-02-004, TICKET-02-005, TICKET-02-006

## Description
Create the ecsdb-core crate which serves as the foundation for all shared types, traits, and utilities used across the ECSdb system. This crate defines the core domain model and abstractions that other crates depend upon.

## Acceptance Criteria
- [ ] ecsdb-core crate created with proper Cargo.toml
- [ ] lib.rs established with module declarations
- [ ] Base dependencies added (serde, uuid, chrono, thiserror)
- [ ] Crate compiles successfully
- [ ] Module structure supports future expansion

## Technical Details

### Data Structures
```rust
// ecsdb-core/Cargo.toml
[package]
name = "ecsdb-core"
version.workspace = true
edition.workspace = true
authors.workspace = true
license.workspace = true
description = "Core types and traits for ECSdb"

[dependencies]
serde = { workspace = true }
serde_json = { workspace = true }
uuid = { workspace = true }
chrono = { workspace = true }
thiserror = { workspace = true }
bytes = { workspace = true }
parking_lot = { workspace = true }

[dev-dependencies]
proptest = { workspace = true }
```

```rust
// ecsdb-core/src/lib.rs
//! ECSdb Core Library
//!
//! This crate provides the foundational types, traits, and utilities
//! for the ECSdb Entity Component System database.

pub mod config;
pub mod edge;
pub mod entity;
pub mod entity_id;
pub mod error;
pub mod jsonb;
pub mod sequence;
pub mod traits;

pub use config::{EcsDbConfig, ServerConfig};
pub use edge::Edge;
pub use entity::Entity;
pub use entity_id::EntityId;
pub use error::{EcsDbError, Result};
pub use jsonb::JsonbValue;
pub use sequence::{Lsn, SequenceGenerator, TransactionId};
```

### Implementation Notes
- Use workspace inheritance for version and metadata
- Keep public API minimal and well-documented
- All public types should derive Debug, Clone where appropriate
- Consider `#![forbid(unsafe_code)]` for safety guarantees
- Use feature flags for optional functionality

### Module Structure
```
ecsdb-core/
├── Cargo.toml
└── src/
    ├── lib.rs           # Crate root with re-exports
    ├── config.rs        # Configuration types (TICKET-01-005)
    ├── edge.rs          # Edge type (TICKET-02-003)
    ├── entity.rs        # Entity type (TICKET-02-001)
    ├── entity_id.rs     # EntityId type (TICKET-02-002)
    ├── error.rs         # Error types (TICKET-01-004)
    ├── jsonb.rs         # JSONB wrapper (TICKET-02-004)
    ├── sequence.rs      # LSN and sequences (TICKET-02-006)
    └── traits/
        ├── mod.rs       # Trait module root
        └── storage.rs   # Storage traits (TICKET-02-005)
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| ecsdb-core/Cargo.toml | Create | Crate manifest with dependencies |
| ecsdb-core/src/lib.rs | Create | Crate root with module structure |
| ecsdb-core/src/traits/mod.rs | Create | Traits module root |

## Testing Requirements
- [ ] Crate compiles with `cargo build -p ecsdb-core`
- [ ] `cargo doc -p ecsdb-core` generates documentation without warnings
- [ ] Module structure is correctly organized

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added
- [ ] Crate publishes cleanly (dry-run)
