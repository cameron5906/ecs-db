# Sprint 12: Temporal Features

## Overview
Implement temporal queries ($asOf, $during, $changed) with checkpoint-based history storage and JSONB merge-patch deltas.

## Goals
- Checkpoint storage for entity history
- Point-in-time queries ($asOf)
- Range queries ($during)
- Change detection ($changed)

## Dependencies
- Sprint 04 (MemTable/SSTable)
- Sprint 11 (Transactions)

## Blocks
- Sprint 15 (gRPC Server)

## Tickets

| ID | Title | Priority | Complexity | Status |
|----|-------|----------|------------|--------|
| TICKET-12-001 | ecsdb-temporal Crate Setup | P0 | S | 🟢 |
| TICKET-12-002 | Checkpoint Structure | P0 | M | 🟢 |
| TICKET-12-003 | Checkpoint Storage | P0 | L | 🔴 |
| TICKET-12-004 | Checkpoint Creation | P0 | M | 🔴 |
| TICKET-12-005 | JSONB Merge-Patch Deltas | P0 | M | 🔴 |
| TICKET-12-006 | $asOf Implementation | P0 | L | 🔴 |
| TICKET-12-007 | $during Implementation | P0 | L | 🔴 |
| TICKET-12-008 | $changed Detection | P0 | M | 🔴 |
| TICKET-12-009 | Temporal Index | P0 | M | 🔴 |
| TICKET-12-010 | Temporal Query Integration | P0 | M | 🔴 |
| TICKET-12-011 | Temporal Query Executor Integration | P0 | L | 🔴 |
| TICKET-12-012 | $changed Detection Implementation | P0 | L | 🔴 |
| TICKET-12-013 | Checkpoint Retention Policy | P1 | S | 🔴 |

## Acceptance Criteria
- [ ] $asOf returns correct historical state
- [ ] $during returns all versions in range
- [ ] $changed detects property modifications
- [ ] Deltas reconstruct state efficiently
- [ ] Indefinite retention preserves all history

## Temporal Query Examples
```json
// Get entity state at specific time
{ "$asOf": { "timestamp": "2024-01-01T00:00:00Z", "query": {...} } }

// Get all versions in time range
{ "$during": { "from": "2024-01-01", "to": "2024-06-01", "query": {...} } }

// Find entities where property changed
{ "$changed": { "from": "2024-01-01", "to": "2024-06-01", "properties": ["Employee.salary"] } }
```

## Deliverables
- Checkpoint storage system
- All temporal query operators
- JSONB delta computation
- Temporal index
