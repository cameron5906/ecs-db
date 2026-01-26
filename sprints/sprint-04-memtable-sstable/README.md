# Sprint 04: MemTable & SSTable - REVISED

## Overview
The MemTable/SSTable sprint has been significantly simplified because fjall provides production-quality LSM-tree internals.

## Revision Notice
> **ARCHITECTURAL CHANGE**: Most MemTable/SSTable tickets are now DEFERRED.
> - fjall provides built-in MemTable (skip list), SSTable format, bloom filters, indexing
> - Custom implementation is no longer needed
> - Only configuration and tuning ticket is active

## Goals (Revised)
- ~~Lock-free skip list MemTable~~ → Delegated to fjall
- ~~SSTable file format~~ → Delegated to fjall
- ~~Flush process~~ → Delegated to fjall
- ~~Level-based compression~~ → Configure via FjallConfig
- **Configure fjall for optimal ECSdb performance**

## Dependencies
- Sprint 02 (Storage Core Types + fjall Adapter)

## Blocks
- Sprint 06 (Indexing)
- Sprint 11 (Transactions)
- Sprint 12 (Temporal)

## Tickets

| ID | Title | Priority | Status | Notes |
|----|-------|----------|--------|-------|
| TICKET-04-001 | MemTable Trait Definition | P1 | 📝 SIMPLIFIED | Document fjall behavior |
| TICKET-04-002 | Skip List MemTable Implementation | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-04-003 | MemTable Manager | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-04-004 | SSTable File Format | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-04-005 | SSTable Data Block | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-04-006 | SSTable Bloom Filter | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-04-007 | SSTable Index Block | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-04-008 | SSTable Writer | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-04-009 | SSTable Reader | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-04-010 | SSTable Statistics | P2 | 📝 DEFERRED | Available via fjall |
| TICKET-04-011 | Flush Process | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-04-012 | Level-Based Compression | P2 | 📝 DEFERRED | Configure in FjallConfig |
| TICKET-04-013 | LSM Level Metadata | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-04-014 | Manifest File Persistence | P2 | 📝 DEFERRED | Delegated to fjall |
| TICKET-04-015 | MemTable/SSTable Iterator Integration | P2 | 📝 DEFERRED | Delegated to fjall |
| **TICKET-04-016** | **fjall Configuration and Tuning** | **P0** | 🟢 | **COMPLETE** - Configuration module |

## What fjall Provides

fjall provides a complete LSM-tree implementation:
- Concurrent skip list MemTable
- SSTable format with data blocks, bloom filters, index blocks
- Two-level index for fast lookups
- Level-based compaction
- Compression (LZ4, ZSTD)
- Manifest file for metadata
- Automatic flush from MemTable to SSTable

## What We Still Need (Custom)

### TICKET-04-001: Document fjall Behavior
Document the MemTable/SSTable behavior we rely on from fjall:
- MemTable size and flush triggers
- SSTable format and compression
- Bloom filter false positive rates

### TICKET-04-016: fjall Configuration and Tuning
Configure fjall for optimal ECSdb performance:
- MemTable size (64MB default)
- Block cache size (256MB default)
- Compression tiers (LZ4 hot, ZSTD cold)
- Bloom filter bits per key
- Compaction settings

## Acceptance Criteria (Revised)
- [x] ~~MemTable supports concurrent reads/writes~~ → fjall provides
- [x] ~~SSTable round-trips data correctly~~ → fjall provides
- [x] ~~Bloom filters reduce disk reads~~ → fjall provides
- [x] ~~Two-level index enables fast lookups~~ → fjall provides
- [x] ~~Flush produces valid SSTable files~~ → fjall provides
- [x] **FjallConfig provides optimal settings for ECSdb**
- [ ] **Performance benchmarks validate configuration** (deferred to Sprint 18)

## Effort Reduction

| Original | Revised | Reduction |
|----------|---------|-----------|
| ~5000 lines of LSM code | ~200 lines (config) | **96%** |
| 15 tickets | 1-2 active tickets | **87%** |

## Deliverables (Revised)
- ~~Lock-free MemTable~~ → fjall provides
- ~~Complete SSTable implementation~~ → fjall provides
- ~~Flush process~~ → fjall provides
- **FjallConfig with tuned settings**
- **Performance benchmarks**

## Original Design Reference

All original MemTable/SSTable ticket designs are preserved in git history for reference if we ever need a custom LSM implementation.
