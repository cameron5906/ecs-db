# Sprint 03: Write-Ahead Log (WAL) - REVISED

## Overview
The WAL sprint has been significantly simplified because fjall provides a production-quality Write-Ahead Log internally.

## Revision Notice
> **ARCHITECTURAL CHANGE**: Most WAL tickets are now DEFERRED.
> - fjall provides built-in WAL with durability guarantees
> - Custom WAL implementation is no longer needed
> - Only MVCC transaction recovery layer is custom

## Goals (Revised)
- ~~Define WAL record format~~ → Delegated to fjall
- ~~Implement segment file management~~ → Delegated to fjall
- ~~Add group commit for throughput~~ → Delegated to fjall (batch writes)
- **Implement MVCC transaction recovery layer** (still needed)

## Dependencies
- Sprint 02 (Storage Core Types + fjall Adapter)

## Blocks
- Sprint 04 (MemTable/SSTable) - simplified, uses fjall
- Sprint 11 (Transactions) - needs transaction recovery

## Tickets

| ID | Title | Priority | Status | Notes |
|----|-------|----------|--------|-------|
| TICKET-03-001 | WAL Record Format | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-03-002 | WAL Segment File Management | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-03-003 | WAL Writer with Group Commit | P2 | 📝 DEFERRED | Use fjall batch writes |
| TICKET-03-004 | WAL Sync Modes | P1 | 📝 SIMPLIFIED | Config only |
| TICKET-03-005 | WAL Reader and Iterator | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-03-006 | WAL Recovery Module | P1 | 📝 SIMPLIFIED | MVCC txn recovery only |
| TICKET-03-007 | WAL Garbage Collection | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-03-008 | WAL Manager Integration | P2 | 📝 DEFERRED | Not needed with fjall |
| TICKET-03-009 | WAL and Buffer Pool Integration | P2 | 📝 DEFERRED | fjall handles this |

## What fjall Provides

fjall provides a complete WAL solution:
- Write-ahead logging for durability
- Segment management and rotation
- Automatic recovery on open
- Batch writes (equivalent to group commit)
- WAL cleanup during compaction

## What We Still Need (Custom)

### TICKET-03-004: Sync Configuration
Configure fjall's durability behavior for different use cases:
- Production: sync on commit
- Testing: async sync
- High-throughput: batched sync

### TICKET-03-006: MVCC Transaction Recovery
Build transaction table from metadata after fjall recovery:
- Identify committed vs crashed transactions
- Resolve MVCC visibility for recovered data
- Initialize transaction ID allocator

## Acceptance Criteria (Revised)
- [x] ~~WAL records serialize/deserialize correctly~~ → fjall handles
- [x] ~~Segment rotation at 64MB works~~ → fjall handles
- [x] ~~Group commit batches writes~~ → Use fjall batch writes
- [ ] **MVCC transaction recovery resolves visibility**
- [ ] **Sync configuration works for different durability modes**
- [x] ~~Checksums detect corruption~~ → fjall handles

## Effort Reduction

| Original | Revised | Reduction |
|----------|---------|-----------|
| ~2000 lines of WAL code | ~200 lines (txn recovery + config) | **90%** |
| 9 tickets | 2 active tickets | **78%** |

## Deliverables (Revised)
- ~~Complete WAL implementation~~ → fjall provides
- **MVCC transaction recovery layer**
- **Durability configuration wrapper**
- ~~Configurable sync modes~~ → Config only

## Original Design Reference

All original WAL ticket designs are preserved in git history for reference if we ever need a custom WAL implementation.
