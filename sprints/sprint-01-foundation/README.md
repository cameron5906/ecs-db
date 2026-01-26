# Sprint 01: Foundation & Project Setup

## Overview
Establish the Rust workspace, core crate structure, and foundational types that all other sprints depend on.

## Goals
- Set up Cargo workspace with all crates
- Define core error and configuration types
- Establish CI/CD pipeline
- Create consistent project structure

## Dependencies
- None (this is the first sprint)

## Blocks
- All subsequent sprints depend on this foundation

## Tickets

| ID | Title | Priority | Complexity | Status |
|----|-------|----------|------------|--------|
| TICKET-01-001 | Rust Workspace Setup | P0 | S | 🟢 |
| TICKET-01-002 | ecsdb-core Crate Initialization | P0 | S | 🟢 |
| TICKET-01-003 | ecsdb-proto Crate Initialization | P1 | M | 🟢 |
| TICKET-01-004 | Result and Error Types | P0 | M | 🟢 |
| TICKET-01-005 | Configuration Types | P1 | M | 🔴 |
| TICKET-01-006 | CI/CD Pipeline Setup | P1 | M | 🔴 |

## Acceptance Criteria
- [ ] `cargo build` succeeds for all crates
- [ ] `cargo test` runs (even with no tests yet)
- [ ] `cargo clippy` passes with no warnings
- [ ] CI pipeline runs on push
- [ ] All crates have proper module structure

## Deliverables
- Working Cargo workspace
- ecsdb-core crate with error/config types
- ecsdb-proto crate with build setup
- GitHub Actions CI pipeline
