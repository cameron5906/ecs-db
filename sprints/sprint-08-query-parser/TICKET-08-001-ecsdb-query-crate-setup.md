# TICKET-08-001: ecsdb-query Crate Setup

## Metadata
- **Sprint:** 08
- **Priority:** P0
- **Complexity:** S
- **Depends On:** TICKET-02-001
- **Blocks:** TICKET-08-002, TICKET-08-003, TICKET-08-004, TICKET-08-009, TICKET-08-010

## Description
Initialize the `ecsdb-query` crate that will house the Nebula.Queries JSON query language parser. This crate provides the bridge between user-facing JSON queries and the internal query execution engine. It must be designed for extensibility as new query operators may be added in future versions.

## Acceptance Criteria
- [ ] `ecsdb-query` crate created with proper Cargo.toml
- [ ] Module structure established for parser, ast, and validation
- [ ] Dependencies configured (serde, serde_json, thiserror, uuid)
- [ ] Re-exports configured in lib.rs for public API
- [ ] Basic documentation comments added
- [ ] Crate compiles with no warnings

## Technical Details

### Data Structures
```rust
// ecsdb-query/src/lib.rs

//! # ecsdb-query
//!
//! JSON query language parser for ECSdb, implementing the Nebula.Queries
//! specification. This crate provides:
//!
//! - `QueryAst` - Abstract syntax tree representation of queries
//! - `parse()` - Entry point for parsing JSON queries
//! - `validate()` - Semantic validation against schema
//! - Error types with detailed location information
//!
//! ## Example
//!
//! ```rust,ignore
//! use ecsdb_query::{parse, QueryAst};
//!
//! let json = r#"{
//!     "Position": {
//!         "x": { "$gt": 0 }
//!     }
//! }"#;
//!
//! let ast = parse(json)?;
//! ```

pub mod ast;
pub mod error;
pub mod parser;
pub mod validation;

pub use ast::{QueryAst, PropertyPredicate, AggregateOp};
pub use error::{ParseError, ParseErrorKind, ValidationError};
pub use parser::parse;
pub use validation::validate;
```

### Project Structure
```
ecsdb-query/
├── Cargo.toml
└── src/
    ├── lib.rs           # Crate root with re-exports
    ├── ast/
    │   ├── mod.rs       # AST type definitions
    │   ├── query.rs     # QueryAst enum
    │   ├── predicate.rs # PropertyPredicate enum
    │   └── aggregate.rs # Aggregate types
    ├── parser/
    │   ├── mod.rs       # Parser entry point
    │   ├── root.rs      # Root scope parser
    │   ├── component.rs # Component scope parser
    │   ├── property.rs  # Property scope parser
    │   ├── temporal.rs  # Temporal operator parser
    │   └── aggregate.rs # Aggregate operator parser
    ├── error/
    │   ├── mod.rs       # Error type definitions
    │   └── location.rs  # Source location tracking
    └── validation/
        ├── mod.rs       # Validation entry point
        └── schema.rs    # Schema-aware validation
```

### Interfaces/Traits
```rust
// Cargo.toml
[package]
name = "ecsdb-query"
version = "0.1.0"
edition = "2021"
description = "JSON query parser for ECSdb implementing Nebula.Queries"
license = "MIT OR Apache-2.0"

[dependencies]
serde = { version = "1.0", features = ["derive"] }
serde_json = "1.0"
thiserror = "1.0"
uuid = { version = "1.0", features = ["v4", "serde"] }
chrono = { version = "0.4", features = ["serde"] }

[dev-dependencies]
pretty_assertions = "1.4"
```

### Implementation Notes
- Use feature flags for optional schema validation dependency
- Keep public API surface minimal and well-documented
- Parser modules should be internal; only expose `parse()` function
- Error types must be `Send + Sync` for async compatibility
- Consider `#[non_exhaustive]` on enums for future extensibility

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/Cargo.toml` | Create | Crate manifest with dependencies |
| `ecsdb-query/src/lib.rs` | Create | Crate root with module declarations |
| `ecsdb-query/src/ast/mod.rs` | Create | AST module placeholder |
| `ecsdb-query/src/parser/mod.rs` | Create | Parser module placeholder |
| `ecsdb-query/src/error/mod.rs` | Create | Error module placeholder |
| `ecsdb-query/src/validation/mod.rs` | Create | Validation module placeholder |
| `Cargo.toml` (workspace) | Modify | Add ecsdb-query to workspace members |

## Testing Requirements
- [ ] Crate compiles successfully
- [ ] All modules can be imported
- [ ] Documentation examples compile (doctests)

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types
- [ ] Code reviewed
