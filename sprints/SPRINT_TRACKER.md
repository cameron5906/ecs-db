# ECSdb Sprint Tracker

## Status Legend
- 🔴 Not Started
- 🟡 In Progress
- 🟢 Complete
- ⏸️ Blocked
- 📝 Revised (architectural changes)

## Architectural Revision Notice

> **IMPORTANT**: The following sprints have been revised due to architectural changes:
>
> | Change | Impact |
> |--------|--------|
> | **fjall as storage engine** | Sprint 03, 04, 05, 18 simplified (delegated to fjall) |
> | **Per-component column families** | Sprint 02, 06, 10, 12 updated for column family storage |
> | **New tickets created** | TICKET-02-011, TICKET-02-012, TICKET-04-016 |

## Sprint Status

| Sprint | Name | Status | Notes |
|--------|------|--------|-------|
| 01 | Foundation & Project Setup | 🟢 | All tickets complete |
| 02 | Storage Core Types | 🟢 📝 | **REVISED**: All 12 tickets complete |
| 03 | Write-Ahead Log (WAL) | 🔴 📝 | **SIMPLIFIED**: Most tickets delegated to fjall |
| 04 | MemTable & SSTable | 🟢 📝 | **SIMPLIFIED**: Delegated to fjall; config ticket complete |
| 05 | Buffer Pool & Pages | 🟡 📝 | **SIMPLIFIED**: fjall handles caching; SlottedPage complete |
| 06 | Indexing | 🟡 📝 | GIN index updated for column families; bitmap ops complete |
| 07 | Schema Registry | 🟢 | **COMPLETE**: All 11 tickets done |
| 08 | Query Parser | 🟢 | **COMPLETE**: All 13 tickets done (AST, parser, validation, serialization) |
| 09 | Query Planner | 🟢 | **COMPLETE**: All 12 tickets done (PlanSet, IrExpression, translation, optimization, EXPLAIN) |
| 10 | Query Executor | 🟡 📝 | 13/14 complete; only P2 caching ticket remaining |
| 11 | Transactions (MVCC) | 🔴 | - |
| 12 | Temporal Features | 🔴 📝 | Per-component version history |
| 13 | Relationships & Edges | 🔴 | - |
| 14 | Uniqueness Constraints | 🔴 | - |
| 15 | gRPC Server | 🔴 | - |
| 16 | Client Library | 🔴 | - |
| 17 | Scale-Ready Architecture | 🔴 | - |
| 18 | Production Hardening | 🔴 📝 | **SIMPLIFIED**: Compaction delegated to fjall |

## Revised Critical Path

With fjall as the storage engine, the critical path is simplified:

```
Sprint 01 (Foundation)
    ↓
Sprint 02 (Storage Core + fjall adapter) ──── KEY SPRINT
    ↓
Sprint 03 (WAL) ← SIMPLIFIED: Only txn recovery layer
    ↓
Sprint 04 (MemTable/SSTable) ← SIMPLIFIED: fjall config only
    ↓
Sprint 06 (Indexing) ─────────────────────┐
    ↓                                     │
Sprint 11 (Transactions/MVCC) ────────────┤
    ↓                                     │
Sprint 07 (Schema Registry)               │
Sprint 08 (Query Parser) ─────────────────┤
    ↓                                     │
Sprint 09 (Query Planner)                 │
    ↓                                     │
Sprint 10 (Query Executor) ───────────────┤
Sprint 12 (Temporal) ─────────────────────┤
Sprint 13 (Relationships) ────────────────┤
Sprint 14 (Constraints) ──────────────────┘
    ↓
Sprint 15 (gRPC Server)
    ↓
Sprint 16 (Client) + Sprint 17 (Scale-Ready)
    ↓
Sprint 18 (Production)
```

**Note**: Sprint 05 (Buffer Pool) may be optional since fjall handles caching.

## Milestone Definitions

### M1: Storage Engine Core (REVISED)
**Sprints:** 01-02 (plus simplified 03-04)
**Deliverable:** Working fjall-based storage with column families, component data, WAL integration
**Effort reduction:** ~60% less custom code due to fjall

### M2: Indexing & Schema
**Sprints:** 06-07
**Deliverable:** B-Tree, bitmap (Roaring), and property indexes; schema validation

### M3: Query Engine
**Sprints:** 08-10
**Deliverable:** Full Nebula.Queries parsing and execution with column family reads

### M4: Transactions & Temporal
**Sprints:** 11-12
**Deliverable:** MVCC with snapshot isolation, per-component temporal queries

### M5: Data Model Complete
**Sprints:** 13-14
**Deliverable:** Relationships and uniqueness constraints

### M6: Server & Client
**Sprints:** 15-16
**Deliverable:** gRPC server with Rust client

### M7: Production Ready
**Sprints:** 17-18
**Deliverable:** Scale-ready, crash recovery (simplified), observability

## New Tickets Summary

| Ticket | Sprint | Description |
|--------|--------|-------------|
| TICKET-02-011 | 02 | fjall StorageEngine adapter implementation |
| TICKET-02-012 | 02 | Column family management for dynamic component types |
| TICKET-04-016 | 04 | fjall configuration and tuning |

## Deferred Tickets Summary

The following tickets are **deferred** because fjall handles the functionality:

| Sprint | Tickets | Reason |
|--------|---------|--------|
| 03 | 03-001 through 03-005, 03-007 through 03-009 | fjall built-in WAL |
| 04 | 04-002 through 04-015 | fjall MemTable/SSTable handling |
| 05 | TBD | fjall block cache |
| 18 | 18-006 through 18-009 | fjall compaction |

## Recent Updates

| Date | Sprint | Update |
|------|--------|--------|
| 2026-01-29 | 05 | TICKET-05-005 complete - Clock-Sweep eviction with ClockSweep (O(1) amortized, second-chance), MultiHandClockSweep (concurrent), InstrumentedClockSweep (stats), EvictionStats, updated EvictionPolicy trait with frame-aware evict(), 88 tests |
| 2026-01-29 | 05 | TICKET-05-004 complete - BufferPoolManager with EvictionPolicy trait, FifoEviction/NoOpEviction, BufferPoolConfig (size, frames, buckets), PageTable (chained hashing), fetch_page/new_page/delete_page/flush operations, BufferPoolStats (hit/miss/eviction), 62 tests |
| 2026-01-29 | 05 | TICKET-05-006 complete - DiskManager for page I/O with FileHeader (magic, version, page count), allocate/deallocate with free list, read/write single and multi-page, DiskStats, 23 tests |
| 2026-01-29 | 05 | TICKET-05-003 complete - BufferFrame for page caching with FrameState, FrameId, FrameHeader (atomic metadata), BufferFrame (RwLock data), Guards, PinnedPage (RAII), FrameStats, 35 tests |
| 2026-01-29 | 05 | TICKET-05-002 complete - Page Operations with fragmented_space(), needs_compaction(), PageStats (utilization, fill_ratio, fragmentation_ratio), PageBuilder for bulk insertions, 20 new tests |
| 2026-01-29 | 05 | TICKET-05-001 complete - SlottedPage for variable-size tuples with 32-byte header, slot array, insert/delete/update/compact operations, CRC32 checksums, TupleId, 37 tests |
| 2026-01-29 | 10 | TICKET-10-010 complete - Aggregate Executor with Accumulator trait (Count, Sum, Min, Max, Avg, CountDistinct, First, Last, Collect), AggregateExecutor with hash-based grouping, HAVING/ORDER BY/LIMIT, CountExecutor, AggregateBuilder, 56 tests |
| 2026-01-29 | 09 | **SPRINT 09 COMPLETE** - TICKET-09-011 done: Explain Plan Output with ExplainFormat (Text/Tree/Json/Verbose), ExplainOptions builder, ExplainNode tree, ExplainPlan generator for all PlanSet variants, 30 tests |
| 2026-01-29 | 10 | TICKET-10-014 complete - Transaction Integration with TransactionalQueryContext, TransactionalQueryOptions, TransactionalQueryExecutor, TxnExecutionPlan, TxnQueryResult, TransactionalQueryBuilder, TransactionQueryExt trait, MVCC visibility integration |
| 2026-01-29 | 10 | TICKET-10-012 complete - Query Execution Manager with ExecutionId, TransactionId, ExecutionStatsCollector, ExecutionContext, SnapshotManager trait, SnapshotHandle, ExecutionLimits, ExecutionStatus, ExecutionPlan, ExecutorFactory, QueryExecutionManager, MockSnapshotManager |
| 2026-01-29 | 10 | TICKET-10-011 complete - Streaming Result Assembly with StreamConfig, Projection, ProjectedField, ProjectedEntity, BackpressureState, StreamStats, ComponentDataSource trait, ProjectionResultStream, ResultStreamBuilder |
| 2026-01-28 | 10 | TICKET-10-009 complete - Temporal Query Executor with VersionIndex trait, TemporalAsOfExecutor, TemporalDuringExecutor, VersionHistoryPlanExecutor, TemporalDiffPlanExecutor, TemporalPlanBuilder |
| 2026-01-28 | 10 | TICKET-10-008 complete - Relationship Traversal Executor with AdjacencyIndex trait, single-hop and multi-hop BFS traversal, HasRelationshipExecutor, TraversalBuilder |
| 2026-01-26 | 09 | TICKET-09-004 complete - Predicate Pushdown Optimization with OptimizationRule trait, PredicatePushdown, Filter node, 13 tests |
| 2026-01-26 | 09 | TICKET-09-003 complete - AST to Logical Plan Translation with PlanTranslator, all query constructs, predicate translation, 35 tests |
| 2026-01-26 | 09 | TICKET-09-002 complete - IrExpression Type with literals, property access, comparison/logical/arithmetic ops, aggregates, visitor/fold patterns |
| 2026-01-26 | 09 | TICKET-09-001 complete - PlanNode Type Definition with PlanSet enum, visitor/transformer patterns, utility types |
| 2026-01-26 | 08 | **SPRINT 08 COMPLETE** - All 13 tickets done (QueryAst, parsers, validation, serialization, temporal clause) |
| 2026-01-26 | 08 | TICKET-08-012 complete - Query Serialization with to_json, to_value, pretty/compact output, round-trip support, normalize functions |
| 2026-01-26 | 08 | TICKET-08-013 complete - Temporal Clause Parser with AS OF, DURING, VERSIONS; nom-based SQL-like syntax; NOW +/- intervals |
| 2026-01-26 | 08 | TICKET-08-011 complete - Query Validation with SchemaValidator, ValidationResult, PropertyType, QueryValidator trait, type checking, suggestions |
| 2026-01-26 | 08 | TICKET-08-009 complete - Query Parser Entry Point with ParseOptions, parse/parse_value functions, routing, utility functions, Parseable/QueryValueExt traits |
| 2026-01-26 | 08 | TICKET-08-008 complete - Aggregate Operators Parser with $count, $sum, $avg, $min, $max; groupBy, aliased selections |
| 2026-01-26 | 08 | TICKET-08-007 complete - Temporal Operators Parser with $asOf, $during, $changed; ISO 8601, Unix millis, date-only timestamps |
| 2026-01-26 | 08 | TICKET-08-006 complete - Property Scope Parser with $eq/$neq/$gt/$gte/$lt/$lte, $in/$nin, $ilike/$regex, $exists/$type, $between, array ops, logical ops |
| 2026-01-26 | 08 | TICKET-08-005 complete - Component Scope Parser with name validation, existence checks, $match/$filter, $and/$or |
| 2026-01-26 | 08 | TICKET-08-004 complete - Root Scope Parser with ParseContext, $and/$or/$not, $child/$parent, $id/$ownedBy/$createdBy/$mine |
| 2026-01-26 | 08 | TICKET-08-003 complete - PropertyPredicate Type (completed via TICKET-08-002) |
| 2026-01-26 | 08 | TICKET-08-010 complete - Parser Error Types with Location, ParseErrorKind (34 variants), ValidationError, ApiError |
| 2026-01-26 | 08 | TICKET-08-002 complete - QueryAst Type Definition with all operators, predicates, aggregates, visitor pattern |
| 2026-01-26 | 08 | TICKET-08-001 complete - ecsdb-query Crate Setup with AST, parser, error, validation modules |
| 2026-01-26 | 07 | **SPRINT 07 COMPLETE** - All 11 tickets done (schema registry, validation, versioning, migration, deprecation, tracking) |
| 2026-01-26 | 07 | TICKET-07-011 complete - Schema Version Tracking with EntitySchemaVersions, EntitySchemaTracker trait, MigrationStats |
| 2026-01-26 | 07 | TICKET-07-010 complete - Schema Deprecation with DeprecationService, SchemaStatus, DeprecationInfo, read/write checks |
| 2026-01-26 | 07 | TICKET-07-009 complete - Unknown Component Rejection with ComponentValidator, strict/lenient modes, fail-fast |
| 2026-01-26 | 07 | TICKET-07-008 complete - Schema Registry Manager with RegistryConfig, SchemaTransaction, events, RegistryStats |
| 2026-01-26 | 07 | TICKET-07-007 complete - Schema Cache with LRU eviction, TTL support, CacheStats, CachedLoader |
| 2026-01-26 | 07 | TICKET-07-006 complete - Schema Migration Support with Migration, MigrationRegistry, MigrationExecutor, BFS path-finding |
| 2026-01-26 | 07 | TICKET-07-005 complete - Schema Version Management with CompatibilityLevel, SchemaChange, VersionGraph, VersionManager, JsonSchemaComparator |
| 2026-01-26 | 07 | TICKET-07-003 complete - Schema Storage with SchemaKey, SchemaRecord, LatestVersionIndex, LsmSchemaStorage |
| 2026-01-26 | 07 | TICKET-07-004 complete - JSON Schema Validation with CompiledSchema, SchemaValidator, EntityValidator, CustomValidator, ValidationPipeline |
| 2026-01-26 | 07 | TICKET-07-002 complete - SchemaRegistry trait with ValidationResult, ListOptions, async support |
| 2026-01-26 | 07 | TICKET-07-001 complete - ComponentSchema Type with SchemaVersion, SchemaId, serialization |
| 2026-01-26 | 06 | TICKET-06-008 complete - Bitmap Index Operations with query builder, cardinality estimator, batch ops |
| 2026-01-26 | 06 | TICKET-06-007 complete - Component Bitmap Index with RoaringBitmap set operations |
| 2026-01-26 | 06 | TICKET-06-001 complete - Index Trait Definition with IndexKey, IndexValue, Index, extension traits |
| 2026-01-26 | 04 | TICKET-04-016 complete - fjall Configuration and Tuning with presets, compression tiers, validation |
| 2026-01-26 | 02 | **SPRINT 02 COMPLETE** - All 12 tickets done (types, fjall adapter, column families, encoding, checksum) |
| 2026-01-26 | 02 | TICKET-02-010 complete - Checksum Utilities with CRC32, builder, reader/writer wrappers |
| 2026-01-26 | 02 | TICKET-02-007 complete - Page Types and Constants (PageId, PageHeader, PageFlags, utilities) |
| 2026-01-26 | 02 | TICKET-02-012 complete - Column Family Manager for dynamic component types |
| 2026-01-26 | 02 | TICKET-02-011 complete - fjall StorageEngine Adapter implementation |
| 2026-01-26 | 02 | TICKET-02-009 complete - Key Encoding Module with lexicographic ordering |
| 2026-01-26 | 02 | TICKET-02-005 complete - StorageEngine trait with column families, snapshots, batch writes |
| 2026-01-26 | 02 | TICKET-02-003 complete - Edge Core Type with EdgeType, EdgeKey, EdgeQuery |
| 2026-01-26 | 02 | TICKET-02-004 complete - ComponentData type with MessagePack serialization |
| 2026-01-26 | 02 | TICKET-02-001 complete - Entity core type with MVCC support |
| 2026-01-26 | 02 | TICKET-02-002 complete - EntityId with partition support |
| 2026-01-26 | 02 | TICKET-02-006 complete - LSN and Sequence types |
| 2026-01-26 | 02 | TICKET-02-008 complete - ecsdb-storage crate initialization |
| 2026-01-26 | 01 | **SPRINT 01 COMPLETE** - All 6 tickets done (foundation, error types, proto, config, CI/CD) |
| 2026-01-26 | 01 | TICKET-01-006 complete - GitHub Actions CI/CD pipeline |
| 2026-01-26 | 01 | TICKET-01-005 complete - Configuration types |
| 2026-01-26 | 01 | TICKET-01-003 complete - ecsdb-proto with real generated code |
| 2026-01-26 | 01 | TICKET-01-002 complete - ecsdb-core crate initialization |
| 2026-01-26 | 01 | TICKET-01-001 complete - Rust workspace setup |
| 2026-01-26 | 02 | Added TICKET-02-011 (fjall adapter), TICKET-02-012 (CF manager) |
| 2026-01-26 | 02 | Revised TICKET-02-004 (ComponentData), TICKET-02-005 (StorageEngine) |
| 2026-01-26 | 03 | Simplified WAL tickets - delegated to fjall |
| 2026-01-26 | 04 | Simplified MemTable/SSTable tickets - delegated to fjall |
| 2026-01-26 | 04 | Added TICKET-04-016 (fjall configuration) |
| - | - | Project initialized |
