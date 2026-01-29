# Sprint 05: Buffer Pool & Pages

## Overview
Implement the buffer pool for caching pages in memory, with clock-sweep eviction and disk I/O management.

## Goals
- Slotted page structure for variable-size tuples
- Buffer pool with configurable size (default 4GB)
- Clock-sweep eviction algorithm
- Disk manager with mmap support

## Dependencies
- Sprint 02 (Storage Core Types)

## Blocks
- Sprint 06 (Indexing) - B-tree uses buffer pool

## Tickets

| ID | Title | Priority | Complexity | Status |
|----|-------|----------|------------|--------|
| TICKET-05-001 | Page Structure | P0 | M | 🟢 |
| TICKET-05-002 | Page Operations | P0 | M | 🟢 |
| TICKET-05-003 | Buffer Pool Frame | P0 | M | 🟢 |
| TICKET-05-004 | Buffer Pool Manager | P0 | L | 🟢 |
| TICKET-05-005 | Clock-Sweep Eviction | P0 | M | 🟢 |
| TICKET-05-006 | Disk Manager | P0 | M | 🟢 |
| TICKET-05-007 | Memory-Mapped File Support | P1 | M | 🔴 |
| TICKET-05-008 | Page Layout for SSTable Blocks | P1 | M | 🔴 |
| TICKET-05-009 | Buffer Pool Statistics | P1 | S | 🔴 |
| TICKET-05-010 | Huge Pages Support (Optional) | P2 | M | 🔴 |

## Acceptance Criteria
- [ ] Page operations (insert/delete/update) work correctly
- [ ] Buffer pool evicts pages when full
- [ ] Clock-sweep is O(1) amortized
- [ ] Disk manager handles concurrent I/O
- [ ] Hit ratio tracking works

## Performance Targets
- Buffer pool hit ratio: >90% for hot workloads
- Eviction: O(1) amortized
- Page fetch: <50μs cached, <1ms disk

## Deliverables
- 16KB slotted page implementation
- Buffer pool manager
- Disk I/O management
- Statistics collection
