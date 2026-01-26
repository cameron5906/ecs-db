# ECSdb Dependency Graph

## Crate Dependencies

```
ecsdb-proto ←─────────────────────────────────────────────────────────────┐
    ↑                                                                     │
ecsdb-core ←──────────────────────────────────────────────────────────────┤
    ↑                                                                     │
    ├─────────────────────┬───────────────────┬───────────────────┐       │
    ↓                     ↓                   ↓                   ↓       │
ecsdb-storage        ecsdb-index         ecsdb-query         ecsdb-txn   │
    ↑                     ↑                   ↑                   ↑       │
    └─────────────────────┴───────────────────┼───────────────────┘       │
                                              ↓                           │
                                        ecsdb-schema ←────────────────────┤
                                              ↑                           │
                                        ecsdb-temporal ←──────────────────┤
                                              ↑                           │
                                        ecsdb-server ←────────────────────┤
                                              ↑                           │
                                        ecsdb-client ←────────────────────┘
```

## Sprint Dependencies (Gantt-style)

```
Sprint 01: ████████ Foundation
Sprint 02: ----████████ Storage Core
Sprint 03: --------████████ WAL
Sprint 04: ------------████████ MemTable/SSTable
Sprint 05: --------████████ Buffer Pool
Sprint 06: ----------------████████ Indexing
Sprint 07: --------------------████████ Schema Registry
Sprint 08: --------████████ Query Parser
Sprint 09: ------------------------████████ Query Planner
Sprint 10: ----------------------------████████ Query Executor
Sprint 11: ----------------████████ Transactions
Sprint 12: ------------------------████████ Temporal
Sprint 13: ------------------------████████ Relationships
Sprint 14: ----------------------------████████ Constraints
Sprint 15: --------------------------------████████ gRPC Server
Sprint 16: ------------------------------------████████ Client
Sprint 17: ------------------------------------████████ Scale-Ready
Sprint 18: ----------------------------------------████████ Production
```

## Cross-Sprint Ticket Dependencies

### Foundation Layer (Sprint 01)
```
TICKET-01-001 (Workspace Setup)
    ↓
TICKET-01-002 (Core Crate)
TICKET-01-003 (Proto Crate)
    ↓
All subsequent tickets
```

### Storage Layer (Sprints 02-05)
```
TICKET-02-* (Core Types)
    ↓
    ├─→ TICKET-03-* (WAL)
    │       ↓
    │   TICKET-04-* (MemTable/SSTable)
    │
    └─→ TICKET-05-* (Buffer Pool)
            ↓
        TICKET-06-* (Indexing)
```

### Query Layer (Sprints 08-10)
```
TICKET-08-* (Parser)
    ↓
TICKET-09-* (Planner) ←── TICKET-06-* (Indexing)
    ↓
TICKET-10-* (Executor) ←── TICKET-11-* (Transactions)
```

### Data Model Layer (Sprints 07, 13-14)
```
TICKET-07-* (Schema Registry) ←── TICKET-06-* (Indexing)
    ↓
TICKET-14-* (Constraints)

TICKET-06-* (Indexing)
    ↓
TICKET-13-* (Relationships) ←── TICKET-11-* (Transactions)
```

### Server Layer (Sprints 15-16)
```
TICKET-07-*, TICKET-10-*, TICKET-11-*, TICKET-13-*, TICKET-14-*
    ↓
TICKET-15-* (gRPC Server)
    ↓
TICKET-16-* (Client Library)
```

## Key Integration Points

### 1. Entity CRUD Flow
```
gRPC Request (Sprint 15)
    → Schema Validation (Sprint 07)
    → Transaction Begin (Sprint 11)
    → Constraint Check (Sprint 14)
    → Storage Write (Sprint 04)
    → Index Update (Sprint 06)
    → WAL Write (Sprint 03)
    → Transaction Commit (Sprint 11)
    → gRPC Response (Sprint 15)
```

### 2. Query Flow
```
gRPC Query Request (Sprint 15)
    → JSON Parse (Sprint 08)
    → AST → Logical Plan (Sprint 09)
    → Optimizer (Sprint 09)
    → Index Selection (Sprint 06)
    → Snapshot Acquire (Sprint 11)
    → Execution (Sprint 10)
    → Streaming Response (Sprint 15)
```

### 3. Temporal Query Flow
```
$asOf Query (Sprint 12)
    → Checkpoint Lookup (Sprint 12)
    → Historical Snapshot (Sprint 11)
    → Version Chain Walk (Sprint 04)
    → Result Assembly (Sprint 10)
```

## Critical Interfaces

These interfaces must be defined early as they connect multiple sprints:

| Interface | Defined In | Used By |
|-----------|------------|---------|
| `StorageEngine` trait | Sprint 02 | 03, 04, 05, 06, 10, 11 |
| `Index` trait | Sprint 06 | 07, 09, 13, 14 |
| `TransactionSnapshot` | Sprint 11 | 04, 06, 10, 12 |
| `QueryAst` | Sprint 08 | 09, 10 |
| `PlanNode` | Sprint 09 | 10 |
| `SchemaRegistry` trait | Sprint 07 | 14, 15 |
| `ConstraintManager` trait | Sprint 14 | 15 |
