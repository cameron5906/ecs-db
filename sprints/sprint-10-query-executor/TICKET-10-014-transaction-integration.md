# TICKET-10-014: Query Executor Transaction Integration

## Metadata
- **Sprint:** 10
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-10-001, Sprint 11 (Transactions)
- **Blocks:** Sprint 15 (gRPC Server)

## Description
Integrate the Query Executor with the Transaction Manager to support transactional queries. Queries must respect transaction isolation levels, use appropriate snapshots, and properly handle MVCC visibility. This is a critical integration point between Sprint 10 (Query Executor) and Sprint 11 (Transactions).

## Acceptance Criteria
- [ ] Execute queries within transaction context
- [ ] Respect transaction isolation levels
- [ ] Use snapshot for consistent reads
- [ ] Integrate with MVCC visibility rules
- [ ] Support read-only transaction optimization
- [ ] Handle transaction abort during query
- [ ] Track query reads for SSI validation
- [ ] Proper resource cleanup on completion

## Technical Details

### Transaction-Aware Query Execution
```rust
use crate::executor::{QueryExecutor, QueryResult, QueryOptions, QueryError};
use crate::plan::ExecutionPlan;
use crate::txn::{
    TransactionManager, TransactionId, TransactionHandle,
    Snapshot, IsolationLevel, VisibilityChecker,
};
use std::sync::Arc;

/// Query execution context with transaction support
#[derive(Debug, Clone)]
pub struct TransactionalQueryContext {
    /// Transaction ID for this query
    pub txn_id: TransactionId,
    /// Snapshot for consistent reads
    pub snapshot: Option<Snapshot>,
    /// Isolation level
    pub isolation: IsolationLevel,
    /// Whether this is a read-only query
    pub read_only: bool,
    /// Track reads for SSI
    pub track_reads: bool,
}

impl TransactionalQueryContext {
    pub fn from_handle(handle: &TransactionHandle) -> Self {
        Self {
            txn_id: handle.id(),
            snapshot: handle.snapshot().cloned(),
            isolation: handle.isolation_level(),
            read_only: handle.is_read_only(),
            track_reads: handle.isolation_level() == IsolationLevel::Serializable,
        }
    }

    pub fn read_committed() -> Self {
        Self {
            txn_id: TransactionId::INVALID,
            snapshot: None,
            isolation: IsolationLevel::ReadCommitted,
            read_only: true,
            track_reads: false,
        }
    }
}

/// Extended QueryOptions with transaction support
#[derive(Debug, Clone)]
pub struct TransactionalQueryOptions {
    /// Base query options
    pub base: QueryOptions,
    /// Transaction context
    pub txn_context: Option<TransactionalQueryContext>,
}

impl TransactionalQueryOptions {
    pub fn new(options: QueryOptions) -> Self {
        Self {
            base: options,
            txn_context: None,
        }
    }

    pub fn with_transaction(mut self, context: TransactionalQueryContext) -> Self {
        self.txn_context = Some(context);
        self
    }

    pub fn isolation_level(&self) -> IsolationLevel {
        self.txn_context
            .as_ref()
            .map(|c| c.isolation)
            .unwrap_or(IsolationLevel::ReadCommitted)
    }
}

/// Query executor with transaction support
pub struct TransactionalQueryExecutor {
    inner: Arc<dyn QueryExecutor>,
    txn_manager: Arc<TransactionManager>,
}

impl TransactionalQueryExecutor {
    pub fn new(
        executor: Arc<dyn QueryExecutor>,
        txn_manager: Arc<TransactionManager>,
    ) -> Self {
        Self {
            inner: executor,
            txn_manager,
        }
    }

    /// Execute a query within a transaction
    pub fn execute(
        &self,
        plan: &ExecutionPlan,
        options: &TransactionalQueryOptions,
    ) -> Result<QueryResult, QueryError> {
        match &options.txn_context {
            Some(ctx) => self.execute_transactional(plan, options, ctx),
            None => self.execute_auto_commit(plan, options),
        }
    }

    /// Execute within explicit transaction context
    fn execute_transactional(
        &self,
        plan: &ExecutionPlan,
        options: &TransactionalQueryOptions,
        ctx: &TransactionalQueryContext,
    ) -> Result<QueryResult, QueryError> {
        let txn = self.txn_manager.get_transaction(ctx.txn_id)
            .map_err(|e| QueryError::Internal(format!("Transaction error: {}", e)))?;

        if !txn.is_active() {
            return Err(QueryError::Internal("Transaction is not active".into()));
        }

        let mut exec_options = options.base.clone();
        if let Some(ref snapshot) = ctx.snapshot {
            exec_options.snapshot_version = Some(snapshot.xmax.value());
        }

        let visibility_executor = VisibilityFilteredExecutor::new(
            self.inner.clone(),
            ctx.clone(),
            self.txn_manager.clone(),
        );

        let result = visibility_executor.execute(plan, &exec_options)?;

        if ctx.track_reads {
            self.record_reads(&result, ctx.txn_id);
        }

        Ok(result)
    }

    /// Execute with auto-commit (implicit transaction)
    fn execute_auto_commit(
        &self,
        plan: &ExecutionPlan,
        options: &TransactionalQueryOptions,
    ) -> Result<QueryResult, QueryError> {
        let snapshot = self.txn_manager.create_snapshot();

        let ctx = TransactionalQueryContext {
            txn_id: TransactionId::INVALID,
            snapshot: Some(snapshot),
            isolation: IsolationLevel::ReadCommitted,
            read_only: true,
            track_reads: false,
        };

        self.execute_transactional(plan, options, &ctx)
    }

    fn record_reads(&self, result: &QueryResult, txn_id: TransactionId) {
        for entity in &result.entities {
            if let Err(e) = self.txn_manager.record_read(txn_id, entity.entity_id) {
                tracing::warn!("Failed to record read for SSI: {}", e);
            }
        }
    }
}

/// Executor that applies visibility rules
struct VisibilityFilteredExecutor {
    inner: Arc<dyn QueryExecutor>,
    context: TransactionalQueryContext,
    txn_manager: Arc<TransactionManager>,
}

impl VisibilityFilteredExecutor {
    fn new(
        inner: Arc<dyn QueryExecutor>,
        context: TransactionalQueryContext,
        txn_manager: Arc<TransactionManager>,
    ) -> Self {
        Self {
            inner,
            context,
            txn_manager,
        }
    }

    fn execute(
        &self,
        plan: &ExecutionPlan,
        options: &QueryOptions,
    ) -> Result<QueryResult, QueryError> {
        let mut result = self.inner.execute(plan, options)?;

        let checker = self.create_visibility_checker();
        result.entities.retain(|entity| {
            checker.is_visible(&entity.header())
        });

        Ok(result)
    }

    fn create_visibility_checker(&self) -> VisibilityChecker {
        match self.context.isolation {
            IsolationLevel::ReadCommitted => {
                VisibilityChecker::read_committed(
                    self.context.txn_id,
                    self.txn_manager.as_ref(),
                )
            }
            IsolationLevel::RepeatableRead | IsolationLevel::Serializable => {
                VisibilityChecker::snapshot(
                    self.context.txn_id,
                    self.context.snapshot.as_ref().unwrap(),
                    self.txn_manager.as_ref(),
                )
            }
        }
    }
}
```

### Transaction Scoped Queries
```rust
/// Builder for executing queries within a transaction
pub struct TransactionalQueryBuilder<'a> {
    executor: &'a TransactionalQueryExecutor,
    handle: &'a TransactionHandle<'a>,
    options: QueryOptions,
}

impl<'a> TransactionalQueryBuilder<'a> {
    pub fn new(
        executor: &'a TransactionalQueryExecutor,
        handle: &'a TransactionHandle<'a>,
    ) -> Self {
        Self {
            executor,
            handle,
            options: QueryOptions::default(),
        }
    }

    pub fn with_limit(mut self, limit: usize) -> Self {
        self.options.limit = Some(limit);
        self
    }

    pub fn with_offset(mut self, offset: usize) -> Self {
        self.options.offset = offset;
        self
    }

    pub fn execute(self, plan: &ExecutionPlan) -> Result<QueryResult, QueryError> {
        let context = TransactionalQueryContext::from_handle(self.handle);
        let options = TransactionalQueryOptions::new(self.options)
            .with_transaction(context);
        self.executor.execute(plan, &options)
    }

    pub fn count(self, plan: &ExecutionPlan) -> Result<usize, QueryError> {
        let context = TransactionalQueryContext::from_handle(self.handle);
        let options = TransactionalQueryOptions::new(self.options)
            .with_transaction(context);

        let count_plan = plan.clone().with_count_only();
        self.executor.execute(&count_plan, &options)
            .map(|r| r.total_count.unwrap_or(0))
    }
}

/// Extension trait for TransactionHandle
pub trait TransactionQueryExt {
    fn query<'a>(
        &'a self,
        executor: &'a TransactionalQueryExecutor,
    ) -> TransactionalQueryBuilder<'a>;
}

impl TransactionQueryExt for TransactionHandle<'_> {
    fn query<'a>(
        &'a self,
        executor: &'a TransactionalQueryExecutor,
    ) -> TransactionalQueryBuilder<'a> {
        TransactionalQueryBuilder::new(executor, self)
    }
}
```

### Usage Example
```rust
// Start a transaction
let txn = txn_manager.begin_with_options(
    TransactionOptions::new()
        .isolation(IsolationLevel::Serializable)
)?;

// Execute queries within transaction
let result1 = txn.query(&executor)
    .with_limit(100)
    .execute(&plan1)?;

// Results are consistent with the transaction snapshot
let result2 = txn.query(&executor)
    .execute(&plan2)?;

// Commit the transaction
txn.commit()?;
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/executor/txn.rs` | Create | Transaction integration |
| `ecsdb-query/src/executor/visibility.rs` | Create | Visibility filtering |
| `ecsdb-query/src/executor/mod.rs` | Modify | Export new modules |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_read_committed_sees_committed() {
        let (executor, txn_manager, storage) = setup_test_env();

        let txn1 = txn_manager.begin().unwrap();
        storage.insert(entity_id, "Position", data);
        txn1.commit().unwrap();

        let txn2 = txn_manager.begin_with_options(
            TransactionOptions::new()
                .isolation(IsolationLevel::ReadCommitted)
        ).unwrap();

        let result = txn2.query(&executor).execute(&plan).unwrap();
        assert!(result.entities.iter().any(|e| e.entity_id == entity_id));
    }

    #[test]
    fn test_snapshot_isolation_consistent() {
        let (executor, txn_manager, storage) = setup_test_env();

        storage.insert(entity_id, "Position", initial_data);

        let read_txn = txn_manager.begin_with_options(
            TransactionOptions::new()
                .isolation(IsolationLevel::RepeatableRead)
        ).unwrap();

        let write_txn = txn_manager.begin().unwrap();
        storage.update(entity_id, "Position", updated_data);
        write_txn.commit().unwrap();

        let result = read_txn.query(&executor).execute(&plan).unwrap();
        assert_eq!(result.entities[0].components["Position"], initial_data);
    }

    #[test]
    fn test_aborted_transaction_query_fails() {
        let (executor, txn_manager, _) = setup_test_env();

        let txn = txn_manager.begin().unwrap();
        let txn_id = txn.id();
        drop(txn);

        let ctx = TransactionalQueryContext {
            txn_id,
            snapshot: None,
            isolation: IsolationLevel::ReadCommitted,
            read_only: true,
            track_reads: false,
        };
        let options = TransactionalQueryOptions::new(QueryOptions::default())
            .with_transaction(ctx);

        assert!(executor.execute(&plan, &options).is_err());
    }
}
```

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Isolation levels work correctly
- [ ] Visibility rules applied
- [ ] SSI read tracking implemented
- [ ] Documentation added for public types
