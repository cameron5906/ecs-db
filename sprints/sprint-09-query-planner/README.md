# Sprint 09: Query Planner

## Overview
Translate parsed AST into optimized execution plans, selecting indexes and reordering operations for performance.

## Goals
- Define PlanNode/PlanSet types
- AST to logical plan translation
- Query optimization rules
- Cost-based index selection

## Dependencies
- Sprint 06 (Indexing)
- Sprint 08 (Query Parser)

## Blocks
- Sprint 10 (Query Executor)

## Tickets

| ID | Title | Priority | Complexity | Status |
|----|-------|----------|------------|--------|
| TICKET-09-001 | PlanNode Type Definition | P0 | L | 🟢 |
| TICKET-09-002 | IrExpression Type | P0 | M | 🟢 |
| TICKET-09-003 | AST to Logical Plan Translation | P0 | L | 🟢 |
| TICKET-09-004 | Predicate Pushdown Optimization | P0 | M | 🟢 |
| TICKET-09-005 | Component Filter Merging | P1 | M | 🟢 |
| TICKET-09-006 | Index Selection | P0 | L | 🟢 |
| TICKET-09-007 | Intersection Reordering | P1 | M | 🔴 |
| TICKET-09-008 | Relationship Join Strategy | P1 | M | 🔴 |
| TICKET-09-009 | Query Optimizer Pipeline | P0 | M | 🔴 |
| TICKET-09-010 | Query Statistics | P1 | M | 🔴 |
| TICKET-09-011 | Explain Plan Output | P2 | S | 🔴 |
| TICKET-09-012 | Schema Registry Integration | P0 | M | 🟢 |

## Acceptance Criteria
- [ ] All AST nodes translate to plan nodes
- [ ] Predicate pushdown reduces work
- [ ] Index selection chooses best index
- [ ] Intersection reordering improves performance
- [ ] Explain shows readable plan

## Optimization Rules (in order)
1. Predicate pushdown
2. Component filter merging
3. Index selection (bitmap vs B-tree)
4. Intersection reordering by selectivity
5. Relationship join strategy selection

## Deliverables
- Complete plan type definitions
- AST-to-plan translation
- Rule-based optimizer
- Cost model for index selection
