# Sprint 14: Uniqueness Constraints

## Overview
Implement compound uniqueness constraints that enforce de-duplication based on component presence and property values.

## Goals
- Define constraint types (component exists, property value)
- Constraint index structure
- Validation on insert/update
- Transactional constraint operations

## Dependencies
- Sprint 06 (Indexing)
- Sprint 07 (Schema Registry)

## Blocks
- Sprint 15 (gRPC Server)

## Tickets

| ID | Title | Priority | Complexity | Status |
|----|-------|----------|------------|--------|
| TICKET-14-001 | UniqueConstraint Type | P0 | M | 🟢 |
| TICKET-14-002 | ConstraintManager Trait | P0 | M | 🟢 |
| TICKET-14-003 | Constraint Storage | P0 | M | 🟢 |
| TICKET-14-004 | Compound Key Extraction | P0 | M | 🟢 |
| TICKET-14-005 | Constraint Index Structure | P0 | L | 🟢 |
| TICKET-14-006 | Constraint Checking on Insert | P0 | M | 🔴 |
| TICKET-14-007 | Constraint Checking on Update | P0 | M | 🔴 |
| TICKET-14-008 | Constraint Creation Validation | P0 | M | 🔴 |
| TICKET-14-009 | Constraint Error Types | P0 | S | 🔴 |
| TICKET-14-010 | Transactional Constraint Operations | P0 | M | 🔴 |
| TICKET-14-011 | Constraint Manager Implementation | P0 | L | 🔴 |
| TICKET-14-012 | Constraint Query Integration | P0 | M | 🔴 |
| TICKET-14-013 | Constraint-Query Integration | P1 | M | 🔴 |

## Acceptance Criteria
- [ ] Constraints prevent duplicate entries
- [ ] Constraint violations return conflicting entity
- [ ] NULL values are treated as distinct
- [ ] Partial constraints only index matching entities
- [ ] Constraint changes are transactional

## Constraint Examples

**One standalone per customer slug:**
```json
{
  "name": "unique_customer_standalone",
  "parts": [
    { "property": { "component": "Customer", "path": ["slug"] } },
    { "exists": "Standalone" }
  ]
}
```

**One claim hash per customer:**
```json
{
  "name": "unique_claim_per_customer",
  "parts": [
    { "property": { "component": "Claim", "path": ["hash"] } },
    { "property": { "component": "Customer", "path": ["slug"] } }
  ]
}
```

## Deliverables
- Constraint type definitions
- Constraint index implementation
- Insert/update validation
- Constraint management API
