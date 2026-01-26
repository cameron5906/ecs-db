# TICKET-15-017: gRPC Server Reflection Service

## Metadata
- **Sprint:** 15
- **Priority:** P2
- **Complexity:** S
- **Depends On:** TICKET-15-001, TICKET-15-002
- **Blocks:** None

## Description
Implement the gRPC Server Reflection service to enable dynamic discovery of available services and methods. This allows tools like grpcurl, BloomRPC, and Postman to introspect the API without having access to .proto files. Essential for development, debugging, and client integration.

## Acceptance Criteria
- [ ] Server reflection service enabled by default in development
- [ ] Configurable enable/disable in production
- [ ] All services discoverable via reflection
- [ ] Message types and fields discoverable
- [ ] Compatible with grpcurl and BloomRPC
- [ ] No security information leaked via reflection

## Technical Details

### Implementation

```rust
// src/services/reflection.rs
use tonic_reflection::server::{ServerReflection, ServerReflectionServer};

pub fn create_reflection_service() -> ServerReflectionServer<impl ServerReflection> {
    tonic_reflection::server::Builder::configure()
        .register_encoded_file_descriptor_set(ecsdb_proto::FILE_DESCRIPTOR_SET)
        .build()
        .unwrap()
}
```

### Server Integration

```rust
// In main.rs
use ecsdb_server::services::reflection::create_reflection_service;

if config.server.enable_reflection {
    builder = builder.add_service(create_reflection_service());
    tracing::info!("gRPC reflection service enabled");
}
```

### Configuration

```toml
[server]
enable_reflection = true  # Default true for development
```

### Proto Build Changes

```rust
// ecsdb-proto/build.rs
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR")?);

    tonic_build::configure()
        .build_server(true)
        .build_client(true)
        .file_descriptor_set_path(out_dir.join("ecsdb_descriptor.bin"))
        .compile(&["proto/ecsdb.proto"], &["proto"])?;

    Ok(())
}
```

### Usage Examples

```bash
# List all services
grpcurl -plaintext localhost:9420 list

# Describe a service
grpcurl -plaintext localhost:9420 describe ecsdb.v1.EntityService

# Describe a message
grpcurl -plaintext localhost:9420 describe ecsdb.v1.Entity

# Call a method
grpcurl -plaintext -d '{"filter": "{}"}' localhost:9420 ecsdb.v1.QueryService/QueryCount
```

### Implementation Notes
- Use `tonic-reflection` crate for implementation
- File descriptor set must be generated at build time
- Reflection can be disabled in production for security
- Does not expose internal implementation details

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/services/reflection.rs` | Create | Reflection service |
| `ecsdb-proto/build.rs` | Modify | Generate file descriptor set |
| `ecsdb-proto/src/lib.rs` | Modify | Export FILE_DESCRIPTOR_SET |
| `ecsdb-server/src/config.rs` | Modify | Add enable_reflection config |
| `ecsdb-server/Cargo.toml` | Modify | Add tonic-reflection dependency |

## Testing Requirements
- [ ] Service discovery works with grpcurl
- [ ] All services are listed
- [ ] Message types are described correctly
- [ ] Disabled when configured off
- [ ] No sensitive information exposed

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Works with standard gRPC tools
- [ ] Documentation added
- [ ] Code reviewed
