# TICKET-01-003: ecsdb-proto Crate Initialization

## Metadata
- **Sprint:** 01
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-01-001
- **Blocks:** Future gRPC service implementation

## Description
Create the ecsdb-proto crate which handles Protocol Buffer definitions and code generation for the gRPC API. This crate uses prost for message generation and tonic-build for service stubs.

## Acceptance Criteria
- [x] ecsdb-proto crate created with proper Cargo.toml
- [x] build.rs configured for protobuf compilation
- [x] Proto file directory structure established
- [x] Empty proto files created as placeholders
- [x] Generated code compiles successfully

## Technical Details

### Data Structures
```rust
// ecsdb-proto/Cargo.toml
[package]
name = "ecsdb-proto"
version.workspace = true
edition.workspace = true
authors.workspace = true
license.workspace = true
description = "Protocol Buffer definitions for ECSdb gRPC API"

[dependencies]
prost = { workspace = true }
prost-types = "0.12"
tonic = { workspace = true }

[build-dependencies]
tonic-build = "0.11"

[dev-dependencies]
# None yet
```

```rust
// ecsdb-proto/build.rs
use std::io::Result;

fn main() -> Result<()> {
    let proto_files = [
        "proto/ecsdb/v1/common.proto",
        "proto/ecsdb/v1/entity.proto",
        "proto/ecsdb/v1/query.proto",
        "proto/ecsdb/v1/service.proto",
    ];

    let include_dirs = ["proto"];

    // Compile protos with tonic
    tonic_build::configure()
        .build_server(true)
        .build_client(true)
        .out_dir("src/generated")
        .compile(&proto_files, &include_dirs)?;

    // Rerun if any proto file changes
    for proto in &proto_files {
        println!("cargo:rerun-if-changed={}", proto);
    }

    Ok(())
}
```

```rust
// ecsdb-proto/src/lib.rs
//! ECSdb Protocol Buffer Definitions
//!
//! This crate provides the gRPC service definitions and message types
//! for communicating with ECSdb servers.

#[allow(clippy::all)]
pub mod ecsdb {
    pub mod v1 {
        include!("generated/ecsdb.v1.rs");
    }
}

pub use ecsdb::v1::*;
```

### Implementation Notes
- Use versioned proto package (ecsdb.v1) for API evolution
- Generate both server and client code
- Output generated code to src/generated for IDE support
- Include prost-types for well-known types (Timestamp, Duration)
- Add clippy::all allow for generated code

### Proto Directory Structure
```
ecsdb-proto/
├── Cargo.toml
├── build.rs
├── proto/
│   └── ecsdb/
│       └── v1/
│           ├── common.proto    # Common types (EntityId, Error)
│           ├── entity.proto    # Entity and Edge messages
│           ├── query.proto     # Query request/response
│           └── service.proto   # gRPC service definition
└── src/
    ├── lib.rs
    └── generated/
        └── .gitkeep
```

### Initial Proto File (common.proto)
```protobuf
syntax = "proto3";

package ecsdb.v1;

import "google/protobuf/timestamp.proto";

message EntityId {
  bytes value = 1;
}

message Error {
  string code = 1;
  string message = 2;
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| ecsdb-proto/Cargo.toml | Create | Crate manifest |
| ecsdb-proto/build.rs | Create | Protobuf build script |
| ecsdb-proto/src/lib.rs | Create | Crate root with module inclusion |
| ecsdb-proto/src/generated/.gitkeep | Create | Placeholder for generated code |
| ecsdb-proto/proto/ecsdb/v1/common.proto | Create | Common type definitions |
| ecsdb-proto/proto/ecsdb/v1/entity.proto | Create | Entity message definitions |
| ecsdb-proto/proto/ecsdb/v1/query.proto | Create | Query message definitions |
| ecsdb-proto/proto/ecsdb/v1/service.proto | Create | gRPC service definition |

## Testing Requirements
- [x] `cargo build -p ecsdb-proto` compiles generated code
- [x] Generated Rust code is valid and usable
- [x] Proto files pass protoc validation (stub used if protoc unavailable)

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass
- [x] Documentation added
- [x] Proto files follow Google style guide
