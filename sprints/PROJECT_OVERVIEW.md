# ECSdb Project Overview

## Vision
A specialized Rust database engine for Entity Component System workloads, designed to replace PostgreSQL for Nebula.NET.

## Core Capabilities
- Entity/component data with dynamic composition
- Edge-based relationships ($child, $parent)
- Ownership and access control
- Temporal queries ($asOf, $during, $changed)
- Nebula.Queries JSON query language compatibility
- 100M+ entity scale
- Sharding-ready architecture

## Design Constraints

| Constraint | Choice |
|------------|--------|
| Deployment | Standalone gRPC server |
| Scale | 100M+ entities |
| Foundation | Hybrid (proven crates + custom ECS logic) |
| History | Indefinite retention |

## Architecture Summary

| Component | Technology |
|-----------|------------|
| Storage Engine | LSM-Tree with hybrid compaction |
| Component Storage | Sparse-Set pattern |
| Relationship Storage | Index-Free Adjacency |
| Concurrency | MVCC with SSI |
| Network Protocol | gRPC with Protobuf |
| Schema Management | Built-in registry |

## Crate Structure

```
ecsdb/
├── ecsdb-core/          # Entity, Component types, core traits
├── ecsdb-schema/        # Schema registry, validation, migrations
├── ecsdb-storage/       # LSM engine, WAL, buffer pool, pages
├── ecsdb-index/         # B-tree, bitmap indexes, GIN-style property index
├── ecsdb-query/         # Parser, planner, optimizer, executor
├── ecsdb-txn/           # MVCC, snapshots, conflict detection
├── ecsdb-temporal/      # Checkpoints, $asOf, $during, $changed
├── ecsdb-server/        # gRPC server, configuration
├── ecsdb-client/        # Rust client library
└── ecsdb-proto/         # Protobuf definitions
```

## External Dependencies

| Layer | Crate | Purpose |
|-------|-------|---------|
| Memory mapping | `memmap2` | Cross-platform mmap |
| Bloom filters | `bloomfilter` | SSTable bloom filters |
| Compression | `lz4_flex` | Block compression |
| Bitmaps | `roaring` | Component indexes |
| Checksums | `crc32fast` | Page/WAL checksums |
| JSON | `serde_json` | Query parsing, JSONB |
| JSON Schema | `jsonschema` | Schema validation |
| UUID | `uuid` | UUID7 generation |
| Time | `chrono` | Timestamps |
| Async | `tokio` | Server runtime |
| gRPC | `tonic` + `prost` | Protocol |
| Metrics | `prometheus` | Observability |

## Sprint Organization

| Sprint | Focus Area | Dependencies |
|--------|------------|--------------|
| 01 | Foundation & Project Setup | None |
| 02 | Storage Core Types | 01 |
| 03 | Write-Ahead Log (WAL) | 02 |
| 04 | MemTable & SSTable | 02, 03 |
| 05 | Buffer Pool & Pages | 02 |
| 06 | Indexing (B-Tree, Bitmap, GIN) | 04, 05 |
| 07 | Schema Registry | 02, 06 |
| 08 | Query Parser | 02 |
| 09 | Query Planner | 06, 08 |
| 10 | Query Executor | 09 |
| 11 | Transactions (MVCC) | 04, 05 |
| 12 | Temporal Features | 04, 11 |
| 13 | Relationships & Edges | 06, 11 |
| 14 | Uniqueness Constraints | 06, 07 |
| 15 | gRPC Server | 07, 10, 11, 13, 14 |
| 16 | Client Library | 15 |
| 17 | Scale-Ready Architecture | 15 |
| 18 | Production Hardening | All |

## Performance Targets

| Operation | Target | Latency p99 |
|-----------|--------|-------------|
| Point Write | 500K ops/sec | 200μs |
| Batch Write (1000) | 50K batches/sec | 5ms |
| Point Read (cached) | 2M ops/sec | 50μs |
| Point Read (disk) | 100K ops/sec | 1ms |
| Range Scan | 1M entities/sec | - |
| Component Query | 500K ops/sec | 10ms |

## Reference Documents
- [Architecture Plan](../C:/Users/camer/.claude/plans/polymorphic-noodling-gadget.md)
- [Sprint Tracker](./SPRINT_TRACKER.md)
- [Dependency Graph](./DEPENDENCY_GRAPH.md)
