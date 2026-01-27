# Sprint 11: Transactions (MVCC)

## Overview
Implement Multi-Version Concurrency Control (MVCC) for non-blocking reads and snapshot isolation, with optional serializable isolation via SSI.

## Goals
- Transaction ID and snapshot management
- Visibility rules based on xmin/xmax
- Lock manager with deadlock detection
- Serializable Snapshot Isolation (SSI)

## Dependencies
- Sprint 04 (MemTable/SSTable)
- Sprint 05 (Buffer Pool)

## Blocks
- Sprint 12 (Temporal)
- Sprint 13 (Relationships)
- Sprint 15 (gRPC Server)

## Tickets

| ID | Title | Priority | Complexity | Status |
|----|-------|----------|------------|--------|
| TICKET-11-001 | ecsdb-txn Crate Setup | P0 | S | 🟢 |
| TICKET-11-002 | Transaction ID Type | P0 | S | 🟢 |
| TICKET-11-003 | Transaction State | P0 | M | 🟢 |
| TICKET-11-004 | Snapshot Structure | P0 | M | 🟢 |
| TICKET-11-005 | Visibility Rules | P0 | L | 🟢 |
| TICKET-11-006 | Version Storage | P0 | L | 🔴 |
| TICKET-11-007 | Lock Manager Structure | P0 | M | 🔴 |
| TICKET-11-008 | Lock Acquisition and Release | P0 | M | 🔴 |
| TICKET-11-009 | Deadlock Detection | P0 | L | 🔴 |
| TICKET-11-010 | Lock Escalation | P1 | M | 🔴 |
| TICKET-11-011 | Serializable Snapshot Isolation (SSI) | P1 | XL | 🔴 |
| TICKET-11-012 | Transaction Manager | P0 | L | 🔴 |
| TICKET-11-013 | WAL Writer Implementation | P0 | L | 🔴 |
| TICKET-11-014 | Recovery Implementation | P0 | L | 🔴 |
| TICKET-11-015 | Garbage Collection | P1 | M | 🔴 |

## Acceptance Criteria
- [ ] Concurrent transactions see consistent snapshots
- [ ] Visibility rules correctly filter versions
- [ ] Deadlocks are detected and resolved
- [ ] SSI detects serialization anomalies
- [ ] GC reclaims old versions safely

## Isolation Levels
- **Snapshot Isolation** (default): Read committed, repeatable reads
- **Serializable** (SSI): Full serializability via dependency tracking

## Deliverables
- Complete MVCC implementation
- Lock manager with deadlock detection
- SSI for serializable isolation
- Epoch-based garbage collection
