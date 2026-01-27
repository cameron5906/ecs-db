# Sprint 07: Schema Registry

## Overview
Implement the schema registry that makes ECSdb the source of truth for component definitions. All entity mutations are validated against registered schemas.

## Goals
- Component schema storage and versioning
- JSON Schema validation on mutations
- Schema migration support
- Unknown component rejection

## Dependencies
- Sprint 02 (Storage Core Types)
- Sprint 06 (Indexing)

## Blocks
- Sprint 14 (Constraints)
- Sprint 15 (gRPC Server)

## Tickets

| ID | Title | Priority | Complexity | Status |
|----|-------|----------|------------|--------|
| TICKET-07-001 | ComponentSchema Type | P0 | M | 🟢 |
| TICKET-07-002 | SchemaRegistry Trait | P0 | M | 🟢 |
| TICKET-07-003 | Schema Storage (_schemas table) | P0 | M | 🟢 |
| TICKET-07-004 | JSON Schema Validation | P0 | L | 🟢 |
| TICKET-07-005 | Schema Version Management | P1 | M | 🟢 |
| TICKET-07-006 | Schema Migration Support | P1 | L | 🟢 |
| TICKET-07-007 | Schema Cache | P1 | M | 🟢 |
| TICKET-07-008 | Schema Registry Manager | P0 | M | 🟢 |
| TICKET-07-009 | Unknown Component Rejection | P0 | S | 🟢 |
| TICKET-07-010 | Schema Deprecation | P1 | S | 🟢 |
| TICKET-07-011 | Schema Version Tracking Per Entity | P1 | M | 🟢 |

## Acceptance Criteria
- [ ] Schemas register and persist correctly
- [ ] Entity validation catches schema violations
- [ ] Unknown components are rejected
- [ ] Schema cache improves validation performance
- [ ] Deprecated schemas block new entities

## Deliverables
- Complete schema registry implementation
- JSON Schema validation integration
- Migration support
- Deprecation handling
