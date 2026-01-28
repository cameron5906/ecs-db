# Sprint 13: Relationships & Edges

## Overview
Implement edge storage and relationship queries ($child, $parent) with index-free adjacency for O(1) traversal per hop.

## Goals
- Edge storage with forward and reverse indexes
- Index-free adjacency pointers for fast traversal
- Relationship query execution
- Locality-aware edge creation

## Dependencies
- Sprint 06 (Indexing)
- Sprint 11 (Transactions)

## Blocks
- Sprint 15 (gRPC Server)

## Tickets

| ID | Title | Priority | Complexity | Status |
|----|-------|----------|------------|--------|
| TICKET-13-001 | Edge Storage Structure | P0 | M | 🟢 |
| TICKET-13-002 | Forward Adjacency Index | P0 | M | 🟢 |
| TICKET-13-003 | Reverse Adjacency Index | P0 | M | 🟢 |
| TICKET-13-004 | Index-Free Adjacency Pointers | P0 | L | 🟢 |
| TICKET-13-005 | Edge CRUD Operations | P0 | M | 🟢 |
| TICKET-13-006 | RelationshipManager Trait | P0 | M | 🟢 |
| TICKET-13-007 | Relationship Traversal | P0 | L | 🟢 |
| TICKET-13-008 | Relationship Query Operators | P0 | M | 🟢 |
| TICKET-13-009 | Locality-Aware Edge Creation | P0 | M | 🟢 |
| TICKET-13-010 | Adjacency Cache | P1 | M | 🔴 |
| TICKET-13-011 | Edge MVCC Integration | P0 | M | 🟢 |
| TICKET-13-012 | Relationship Query Integration | P0 | L | 🟢 |

## Acceptance Criteria
- [ ] Edges persist and recover correctly
- [ ] $child/$parent queries work
- [ ] Traversal is O(1) per hop
- [ ] Locality-aware creation co-locates related entities
- [ ] Edge changes are transactional

## Key Design: Index-Free Adjacency
Like Neo4j, relationships are stored as direct pointers rather than requiring index lookups. This enables O(1) traversal per hop regardless of graph size.

## Relationship Query Examples
```json
// Find children of entities matching query
{ "$child": { "Employee": { "department": { "$eq": "Engineering" } } } }

// Find parents of entities
{ "$parent": { "Invoice": {} } }
```

## Deliverables
- Edge storage system
- Adjacency indexes (forward and reverse)
- O(1) traversal implementation
- Relationship query operators
