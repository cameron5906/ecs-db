# Sprint 06: Indexing

## Overview
Implement all index structures: B-Tree for primary/property lookups, RoaringBitmap for component membership, and GIN-style indexes for JSON properties.

## Goals
- B-Tree index with insert/delete/search/range
- Component bitmap index using RoaringBitmap
- GIN-style inverted index for property values
- Index manager for coordination

## Dependencies
- Sprint 04 (MemTable/SSTable)
- Sprint 05 (Buffer Pool)

## Blocks
- Sprint 07 (Schema Registry)
- Sprint 09 (Query Planner)
- Sprint 13 (Relationships)
- Sprint 14 (Constraints)

## Tickets

| ID | Title | Priority | Complexity | Status |
|----|-------|----------|------------|--------|
| TICKET-06-001 | Index Trait Definition | P0 | S | 🟢 |
| TICKET-06-002 | B-Tree Node Structure | P0 | M | 🟢 |
| TICKET-06-003 | B-Tree Insert Operation | P0 | L | 🟢 |
| TICKET-06-004 | B-Tree Delete Operation | P0 | L | 🟢 |
| TICKET-06-005 | B-Tree Search and Range Scan | P0 | M | 🟢 |
| TICKET-06-006 | B-Tree Manager | P0 | M | 🟢 |
| TICKET-06-007 | Component Bitmap Index | P0 | M | 🟢 |
| TICKET-06-008 | Bitmap Index Operations | P0 | M | 🟢 |
| TICKET-06-009 | Bitmap Index Persistence | P1 | M | 🔴 |
| TICKET-06-010 | GIN-Style Property Index Structure | P0 | L | 🟢 |
| TICKET-06-011 | GIN Index Operations | P0 | M | 🔴 |
| TICKET-06-012 | GIN Index Persistence | P1 | M | 🔴 |
| TICKET-06-013 | Primary Entity Index | P0 | M | 🔴 |
| TICKET-06-014 | Index Manager | P0 | M | 🔴 |
| TICKET-06-015 | Index WAL Integration | P1 | M | 🔴 |

## Acceptance Criteria
- [ ] B-Tree handles insert/delete/search correctly
- [ ] Bitmap intersection is O(min(n,m))
- [ ] GIN index supports property path queries
- [ ] All indexes persist and recover
- [ ] Index manager coordinates all types

## Performance Targets
- B-Tree lookup: O(log n)
- Bitmap intersection: 10-100x faster than scan
- Component query: <10ms for 100M entities

## Deliverables
- Complete B-Tree implementation
- RoaringBitmap component indexes
- GIN-style property indexes
- Unified index manager
