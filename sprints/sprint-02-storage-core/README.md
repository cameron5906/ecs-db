# Sprint 02: Storage Core Types (Revised)

## Overview
Define the fundamental data types and traits that the storage engine will use. These types form the contract between storage, indexing, and query layers.

## Revision Notice
> **ARCHITECTURAL CHANGES in this sprint:**
> - **TICKET-02-004**: Changed from JSONB Value Type to **ComponentData Type** (per-component storage)
> - **TICKET-02-005**: StorageEngine trait now abstracts **fjall** with column families
> - **TICKET-02-011**: Changed from Storage Engine Facade to **fjall StorageEngine Adapter**
> - **NEW TICKET-02-012**: Column Family Management for dynamic component types

## Goals
- Define Entity, EntityId, Edge core types
- Define **ComponentData** type for per-component storage
- Define **StorageEngine** trait abstracting fjall
- Implement **fjall adapter** as primary storage backend
- Implement **Column Family Manager** for dynamic component types
- Establish key encoding scheme
- Create sequence/LSN types for ordering

## Dependencies
- Sprint 01 (Foundation)

## Blocks
- Sprint 03 (WAL) - Simplified due to fjall delegation
- Sprint 04 (MemTable/SSTable) - Simplified due to fjall delegation
- Sprint 05 (Buffer Pool) - May be simplified
- Sprint 08 (Query Parser)

## Tickets

| ID | Title | Priority | Complexity | Status | Notes |
|----|-------|----------|------------|--------|-------|
| TICKET-02-001 | Entity Core Type | P0 | M | 🟢 | |
| TICKET-02-002 | EntityId Type with Partition Support | P0 | L | 🟢 | |
| TICKET-02-003 | Edge Core Type | P0 | S | 🟢 | |
| TICKET-02-004 | **ComponentData Type** | P0 | M | 🟢 | **REVISED** - per-component storage |
| TICKET-02-005 | **StorageEngine Trait** | P0 | M | 🟢 | **REVISED** - fjall abstraction |
| TICKET-02-006 | LSN and Sequence Types | P0 | S | 🟢 | |
| TICKET-02-007 | Page Types and Constants | P0 | S | 🔴 | |
| TICKET-02-008 | ecsdb-storage Crate Initialization | P0 | S | 🟢 | |
| TICKET-02-009 | Key Encoding Module | P0 | M | 🟢 | |
| TICKET-02-010 | Checksum Utilities | P1 | S | 🔴 | |
| TICKET-02-011 | **fjall StorageEngine Adapter** | P0 | L | 🟢 | **COMPLETE** - fjall implementation |
| TICKET-02-012 | **Column Family Manager** | P0 | M | 🟢 | **COMPLETE** - dynamic CF management |

## Architecture Changes Summary

### ComponentData (TICKET-02-004)
Previously, entities had a single `state: JsonbValue` field. Now:
- Components are stored in **per-component-type column families**
- `ComponentData` struct with versioning for temporal queries
- MessagePack serialization for space efficiency

### StorageEngine Trait (TICKET-02-005)
Previously, abstract trait for custom LSM implementation. Now:
- Trait abstracts **fjall** as the storage backend
- Column family support for per-component storage
- Snapshot support for MVCC reads

### fjall Adapter (TICKET-02-011)
New ticket implementing the StorageEngine trait using fjall:
- Wraps fjall Keyspace and partitions
- Maps column families to fjall partitions
- Handles batch writes atomically

### Column Family Manager (TICKET-02-012)
New ticket for dynamic column family lifecycle:
- Creates column families when components are registered
- Reserved CFs: `_metadata`, `_edges`, `_schemas`, `_constraints`
- Component CFs: `component_<Name>`

## Acceptance Criteria
- [ ] Entity type serializes/deserializes correctly (without `state` field)
- [ ] **ComponentData** type supports versioning and MVCC
- [ ] EntityId generates unique, partition-aware IDs
- [ ] Key encoding is lexicographically sortable
- [ ] **StorageEngine trait** compiles and abstracts fjall
- [ ] **fjall adapter** passes all integration tests
- [ ] **Column Family Manager** creates CFs on component registration
- [ ] Unit tests for all types

## Deliverables
- Core domain types (Entity, EntityId, Edge, **ComponentData**)
- **StorageEngine trait** with fjall abstraction
- **FjallStorageEngine** implementation
- **ColumnFamilyManager** for dynamic component types
- Key encoding utilities
- ecsdb-storage crate skeleton

## Key Dependencies (Cargo.toml additions)
```toml
[dependencies]
fjall = "1.0"
rmp-serde = "1.0"
async-trait = "0.1"
```
