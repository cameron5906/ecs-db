# Sprint 08: Query Parser

## Overview
Implement the Nebula.Queries JSON query language parser, converting JSON input to an Abstract Syntax Tree (AST).

## Goals
- Define QueryAst type with all operators
- Parse root scope operators ($and, $or, $child, etc.)
- Parse component and property scope operators
- Parse temporal and aggregate operators

## Dependencies
- Sprint 02 (Storage Core Types)

## Blocks
- Sprint 09 (Query Planner)

## Tickets

| ID | Title | Priority | Complexity | Status |
|----|-------|----------|------------|--------|
| TICKET-08-001 | ecsdb-query Crate Setup | P0 | S | 🟢 |
| TICKET-08-002 | QueryAst Type Definition | P0 | L | 🟢 |
| TICKET-08-003 | PropertyPredicate Type | P0 | M | 🔴 |
| TICKET-08-004 | Root Scope Parser | P0 | L | 🔴 |
| TICKET-08-005 | Component Scope Parser | P0 | M | 🔴 |
| TICKET-08-006 | Property Scope Parser | P0 | M | 🔴 |
| TICKET-08-007 | Temporal Operators Parser | P0 | M | 🔴 |
| TICKET-08-008 | Aggregate Operators Parser | P1 | M | 🔴 |
| TICKET-08-009 | Query Parser Entry Point | P0 | M | 🔴 |
| TICKET-08-010 | Parser Error Types | P0 | S | 🔴 |
| TICKET-08-011 | Query Validation | P1 | M | 🔴 |
| TICKET-08-012 | Query Serialization | P2 | S | 🔴 |
| TICKET-08-013 | Temporal Clause Parser | P0 | M | 🔴 |

## Acceptance Criteria
- [ ] All Nebula.Queries operators parse correctly
- [ ] Error messages include location information
- [ ] Validation catches semantic errors
- [ ] Round-trip serialization works

## Nebula.Queries Compatibility
**Root Scope:** $and, $or, $not, $child, $parent, $id, $ownedBy, $createdBy, $mine, $asOf, $during, $changed, $aggregate

**Component Scope:** Property access, $match, $filter, $and, $or

**Property Scope:** $eq, $neq, $gt, $gte, $lt, $lte, $in, $nin, $ilike

## Deliverables
- Complete query parser
- Full AST type definitions
- Error handling with helpful messages
