# ECSdb

A specialized database engine for Entity Component System (ECS) workloads, designed as a drop-in replacement for PostgreSQL's ECS storage in Nebula.NET.

## Overview

ECSdb is a Rust-based storage engine optimized for the unique access patterns of ECS architectures:

- **Entity-centric storage**: Entities as first-class citizens with component composition
- **Column-family storage**: Each component type stored separately for efficient queries
- **Temporal support**: Built-in versioning, checkpoints, and time-travel queries
- **JSON-native queries**: Compatible with Nebula.Queries syntax
- **High-performance indexing**: B-Tree, RoaringBitmap, and GIN indexes

### Why Not Just PostgreSQL?

PostgreSQL works, but has limitations for ECS workloads:

| Aspect | PostgreSQL | ECSdb |
|--------|------------|-------|
| **Component Queries** | JSONB path queries, slow for large datasets | Native component indexes, O(1) membership |
| **Entity Composition** | Single JSONB column, no component-level indexes | Per-component column families |
| **Temporal Queries** | Manual checkpoint tables | Built-in temporal operators |
| **Write Amplification** | Full row updates for any component change | Component-level updates |
| **Memory Model** | Generic buffer pool | ECS-optimized caching |

## Architecture

```
┌─────────────────────────────────────────────────────────────────┐
│                        gRPC API (Sprint 15)                     │
├─────────────────────────────────────────────────────────────────┤
│                    Query Engine (Sprints 08-10)                 │
│  ┌─────────────┐  ┌─────────────┐  ┌─────────────────────────┐  │
│  │ Parser      │→ │ Planner     │→ │ Executor                │  │
│  │ (JSON AST)  │  │ (Optimizer) │  │ (Streaming Results)     │  │
│  └─────────────┘  └─────────────┘  └─────────────────────────┘  │
├─────────────────────────────────────────────────────────────────┤
│                    Schema Registry (Sprint 07)                  │
│  ┌─────────────────────────────────────────────────────────┐    │
│  │ JSON Schema Validation │ Versioning │ Migrations        │    │
│  └─────────────────────────────────────────────────────────┘    │
├─────────────────────────────────────────────────────────────────┤
│                    Index Layer (Sprint 06)                      │
│  ┌───────────┐  ┌─────────────────┐  ┌──────────────────────┐   │
│  │ B-Tree    │  │ RoaringBitmap   │  │ GIN (JSON)           │   │
│  │ (Primary) │  │ (Components)    │  │ (Properties)         │   │
│  └───────────┘  └─────────────────┘  └──────────────────────┘   │
├─────────────────────────────────────────────────────────────────┤
│                    Transaction Layer (Sprint 11)                │
│  ┌─────────────────────────────────────────────────────────┐    │
│  │ MVCC │ Snapshot Isolation │ SSI Conflict Detection      │    │
│  └─────────────────────────────────────────────────────────┘    │
├─────────────────────────────────────────────────────────────────┤
│                    Storage Engine (Sprint 02)                   │
│  ┌─────────────────────────────────────────────────────────┐    │
│  │ fjall LSM-Tree │ Column Families │ WAL │ Compaction     │    │
│  └─────────────────────────────────────────────────────────┘    │
└─────────────────────────────────────────────────────────────────┘
```

## Crate Structure

| Crate | Description | Status |
|-------|-------------|--------|
| `ecsdb-core` | Error types, common utilities | ✅ Complete |
| `ecsdb-storage` | Storage engine, fjall adapter, core types | ✅ Complete |
| `ecsdb-index` | B-Tree, Bitmap, GIN indexes, Index Manager | ✅ P0 Complete |
| `ecsdb-schema` | JSON Schema registry, validation, versioning | ✅ Complete |
| `ecsdb-query` | Query parser, planner, optimizer, executor | ✅ Complete |
| `ecsdb-txn` | MVCC, transactions, snapshots | 🚧 Foundation only |
| `ecsdb-temporal` | Time-travel, checkpoints, deltas | 🚧 Types only |
| `ecsdb-proto` | Protocol Buffers definitions | ✅ Complete |
| `ecsdb-server` | gRPC server | ⏳ Not started |
| `ecsdb-client` | Rust client library | ⏳ Not started |

## Query Language

ECSdb uses the same JSON query syntax as Nebula.Queries:

```json
{
  "$and": [
    { "Claim": { "$exists": true } },
    { "ClaimAnalysis": { "$exists": false } },
    { "Claim.chargeAmount": { "$gte": 1000 } }
  ]
}
```

### Supported Operators

**Root Scope:**
- `$and`, `$or`, `$not` - Logical operators
- `$id`, `$ownedBy`, `$createdBy`, `$mine` - Entity filters
- `$child`, `$parent` - Relationship traversal

**Component Scope:**
- `$exists` - Component presence
- `$match`, `$filter` - Component filtering

**Property Scope:**
- `$eq`, `$neq`, `$gt`, `$gte`, `$lt`, `$lte` - Comparisons
- `$in`, `$nin` - Set membership
- `$ilike`, `$regex` - String patterns
- `$between` - Range queries
- `$exists`, `$type` - Schema checks

**Temporal:**
- `$asOf` - Point-in-time queries
- `$during` - Time range queries
- `$changed` - Change detection

**Aggregates:**
- `$count`, `$sum`, `$avg`, `$min`, `$max`
- `$groupBy`, `$having`, `$orderBy`

## Development

### Prerequisites

- Rust 1.75+ (2024 edition)
- Protobuf compiler (`protoc`)

### Building

```bash
# Build all crates
cargo build --workspace

# Run tests
cargo test --workspace

# Run with optimizations
cargo build --release
```

### Testing

```bash
# Run all tests (~4,800 tests)
cargo test --workspace

# Run specific crate tests
cargo test -p ecsdb-index
cargo test -p ecsdb-query

# Run with output
cargo test -- --nocapture
```

### Code Quality

```bash
# Lint
cargo clippy --workspace -- -D warnings

# Format
cargo fmt --all

# Check for unused dependencies
cargo +nightly udeps
```

## Integration with Nebula.NET

ECSdb is designed as a drop-in replacement for Nebula's PostgreSQL ECS storage:

### Current Nebula Architecture (PostgreSQL)

```
Nebula.NET
    ↓
EntityRepository (EF Core)
    ↓
PostgreSQL
    └── entities (JSONB state column)
    └── entity_edges (parent-child)
    └── components (schema registry)
    └── entity_checkpoints (versioning)
```

### Target Architecture (ECSdb)

```
Nebula.NET
    ↓
ECSdb.Client.NET (gRPC)
    ↓
ECSdb Server (Rust)
    └── Per-component column families
    └── Native edge storage
    └── Integrated schema registry
    └── Built-in temporal support
```

### Migration Path

1. **Phase 1**: Run ECSdb alongside PostgreSQL (dual-write)
2. **Phase 2**: Read from ECSdb, write to both
3. **Phase 3**: ECSdb primary, PostgreSQL backup
4. **Phase 4**: Remove PostgreSQL for ECS data

### API Compatibility

ECSdb will support the same operations as `EntityRepository`:

| Nebula Operation | ECSdb Equivalent |
|------------------|------------------|
| `GetEntityRecordAsync` | `GetEntity` RPC |
| `CommitBatchForCheckpointsAsync` | `CommitBatch` RPC |
| `GetChildrenPaginatedAsync` | `QueryChildren` RPC with cursor |
| `GetEntityCheckpointsAsync` | `GetHistory` RPC |

## Project Status

### Completed (Ready for Integration)

- ✅ Storage engine with fjall LSM-tree
- ✅ Entity, Component, Edge core types
- ✅ B-Tree, Bitmap, GIN indexing
- ✅ JSON Schema validation
- ✅ Full query parser (Nebula.Queries compatible)
- ✅ Query planner with optimization
- ✅ Streaming query executor

### In Progress

- 🚧 Transaction layer (MVCC foundation complete)
- 🚧 Temporal query execution
- 🚧 Index persistence

### Remaining

- ⏳ Full MVCC implementation (Sprint 11)
- ⏳ Relationship traversal (Sprint 13)
- ⏳ gRPC server (Sprint 15)
- ⏳ Client libraries (Sprint 16)
- ⏳ Production hardening (Sprint 18)

## Performance Targets

| Operation | Target | Notes |
|-----------|--------|-------|
| Point lookup | < 1ms | By entity ID |
| Component query | < 10ms | For 100M entities |
| Batch insert | > 100k/sec | Per component type |
| Range scan | > 1M/sec | Sequential reads |

## License

[TBD]

## Contributing

See [CLAUDE.md](./CLAUDE.md) for development workflow and conventions.
