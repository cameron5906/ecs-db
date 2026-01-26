# Sprint 17: Scale-Ready Architecture

## Overview
Add abstractions for future horizontal scaling without requiring code changes. Single-node remains the default, but the architecture supports multi-node deployment.

## Goals
- Partition-aware entity ID generation
- Query routing abstraction
- Transaction coordinator abstraction
- Scale metrics and recommendations

## Dependencies
- Sprint 15 (gRPC Server)

## Blocks
- Sprint 18 (Production Hardening)

## Tickets

| ID | Title | Priority | Complexity | Status |
|----|-------|----------|------------|--------|
| TICKET-17-001 | PartitionMap Structure | P0 | M | 🔴 |
| TICKET-17-002 | Consistent Hashing Ring | P1 | L | 🔴 |
| TICKET-17-003 | QueryRouter Trait | P0 | M | 🔴 |
| TICKET-17-004 | LocalQueryRouter Implementation | P0 | S | 🔴 |
| TICKET-17-005 | DistributedQueryRouter Implementation | P1 | L | 🔴 |
| TICKET-17-006 | TransactionCoordinator Trait | P0 | M | 🔴 |
| TICKET-17-007 | LocalTransactionCoordinator | P0 | S | 🔴 |
| TICKET-17-008 | DistributedTransactionCoordinator (Skeleton) | P2 | L | 🔴 |
| TICKET-17-009 | ClusterConfig | P0 | M | 🔴 |
| TICKET-17-010 | Scale Metrics | P1 | M | 🔴 |
| TICKET-17-011 | Partition-Aware Entity ID Generation | P0 | M | 🔴 |
| TICKET-17-012 | Cross-Partition Query Execution | P2 | L | 🔴 |
| TICKET-17-013 | Metadata Service Abstraction | P1 | M | 🔴 |
| TICKET-17-015 | Cross-Partition Query Coordinator | P1 | L | 🔴 |
| TICKET-17-016 | Partition Rebalancing | P1 | XL | 🔴 |

## Acceptance Criteria
- [ ] Single-node deployment works unchanged
- [ ] Entity IDs include partition hints
- [ ] QueryRouter abstraction enables future distribution
- [ ] Scale metrics indicate when to add nodes
- [ ] Locality-aware ID generation co-locates related entities

## Scale Path

| Phase | Configuration | Capacity |
|-------|---------------|----------|
| 1 | Standalone | 100M+ entities, single node |
| 2 | Read replicas (future) | Read scaling |
| 3 | Distributed | Horizontal write scaling |

## Entity ID Format
```
128-bit Entity ID:
|---- 16 bits ----|---- 48 bits ----|---- 48 bits ----|---- 16 bits ----|
|  Partition Hint |   Timestamp     |    Sequence     |   Entity Type   |
```

## Deliverables
- Partition-aware ID generation
- Query routing abstraction
- Transaction coordinator abstraction
- Scale monitoring metrics
