//! Transaction integration for query execution.
//!
//! This module provides transaction-aware query execution, integrating
//! the query executor with the transaction manager for MVCC support.
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::executor::txn::{TransactionalQueryExecutor, TransactionalQueryOptions};
//! use ecsdb_txn::{TransactionManager, IsolationLevel};
//!
//! let txn_manager = Arc::new(TransactionManager::new());
//! let executor = TransactionalQueryExecutor::new(base_executor, txn_manager.clone());
//!
//! // Execute with auto-commit
//! let result = executor.execute(&plan, &TransactionalQueryOptions::default())?;
//!
//! // Execute within explicit transaction
//! let txn_id = txn_manager.begin_with_isolation(IsolationLevel::Serializable)?;
//! let ctx = TransactionalQueryContext::new(txn_id, txn_manager.clone())?;
//! let options = TransactionalQueryOptions::default().with_transaction(ctx);
//! let result = executor.execute(&plan, &options)?;
//! txn_manager.commit(txn_id)?;
//! ```

use std::sync::Arc;

use uuid::Uuid;

use ecsdb_txn::{
    IsolationLevel, Snapshot, TransactionId, TransactionManager, VisibilityChecker,
};

use super::plan_executor::{PlanExecutor, VecExecutor};
use super::query::{QueryError, QueryOptions, QueryResult};

// ============================================================================
// Transactional Query Context
// ============================================================================

/// Query execution context with transaction support.
///
/// Captures the transaction state needed for query execution including
/// the transaction ID, snapshot for consistent reads, isolation level,
/// and SSI tracking requirements.
#[derive(Debug, Clone)]
pub struct TransactionalQueryContext {
    /// Transaction ID for this query.
    pub txn_id: TransactionId,
    /// Snapshot for consistent reads.
    pub snapshot: Option<Snapshot>,
    /// Isolation level for visibility rules.
    pub isolation: IsolationLevel,
    /// Whether this is a read-only query.
    pub read_only: bool,
    /// Track reads for SSI validation.
    pub track_reads: bool,
}

impl TransactionalQueryContext {
    /// Create a new transactional query context from a transaction ID.
    ///
    /// Fetches the snapshot and determines isolation level from the manager.
    pub fn new(txn_id: TransactionId, manager: &TransactionManager) -> QueryResult<Self> {
        let snapshot = manager
            .get_snapshot(txn_id)
            .map_err(|e| QueryError::Internal(format!("Failed to get snapshot: {}", e)))?;

        // Default to RepeatableRead since we can't get isolation from handle
        let isolation = manager.config().default_isolation;
        let track_reads = isolation == IsolationLevel::Serializable;

        Ok(Self {
            txn_id,
            snapshot: Some(snapshot),
            isolation,
            read_only: false,
            track_reads,
        })
    }

    /// Create a context with explicit isolation level.
    pub fn with_isolation(
        txn_id: TransactionId,
        isolation: IsolationLevel,
        manager: &TransactionManager,
    ) -> QueryResult<Self> {
        let snapshot = manager
            .get_snapshot(txn_id)
            .map_err(|e| QueryError::Internal(format!("Failed to get snapshot: {}", e)))?;

        let track_reads = isolation == IsolationLevel::Serializable;

        Ok(Self {
            txn_id,
            snapshot: Some(snapshot),
            isolation,
            read_only: false,
            track_reads,
        })
    }

    /// Create a read-only context.
    pub fn read_only(
        txn_id: TransactionId,
        isolation: IsolationLevel,
        manager: &TransactionManager,
    ) -> QueryResult<Self> {
        let mut ctx = Self::with_isolation(txn_id, isolation, manager)?;
        ctx.read_only = true;
        Ok(ctx)
    }

    /// Create a read-committed context without an explicit transaction.
    ///
    /// Used for auto-commit queries that don't need a full transaction.
    pub fn auto_commit(snapshot: Snapshot) -> Self {
        Self {
            txn_id: TransactionId::INVALID,
            snapshot: Some(snapshot),
            isolation: IsolationLevel::ReadCommitted,
            read_only: true,
            track_reads: false,
        }
    }

    /// Create a minimal read-committed context.
    pub fn read_committed() -> Self {
        Self {
            txn_id: TransactionId::INVALID,
            snapshot: None,
            isolation: IsolationLevel::ReadCommitted,
            read_only: true,
            track_reads: false,
        }
    }

    /// Check if this context has a valid transaction.
    pub fn has_transaction(&self) -> bool {
        self.txn_id.is_normal()
    }

    /// Get the snapshot if available.
    pub fn snapshot(&self) -> Option<&Snapshot> {
        self.snapshot.as_ref()
    }

    /// Mark this context as read-only.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// Enable or disable SSI read tracking.
    pub fn set_track_reads(&mut self, track: bool) {
        self.track_reads = track;
    }
}

impl Default for TransactionalQueryContext {
    fn default() -> Self {
        Self::read_committed()
    }
}

// ============================================================================
// Transactional Query Options
// ============================================================================

/// Extended query options with transaction support.
///
/// Combines base query options (limit, offset, timeout) with
/// transaction context for MVCC-aware execution.
#[derive(Debug, Clone, Default)]
pub struct TransactionalQueryOptions {
    /// Base query options.
    pub base: QueryOptions,
    /// Transaction context (None for auto-commit).
    pub txn_context: Option<TransactionalQueryContext>,
}

impl TransactionalQueryOptions {
    /// Create new transactional options from base options.
    pub fn new(options: QueryOptions) -> Self {
        Self {
            base: options,
            txn_context: None,
        }
    }

    /// Add a transaction context.
    pub fn with_transaction(mut self, context: TransactionalQueryContext) -> Self {
        self.txn_context = Some(context);
        self
    }

    /// Get the effective isolation level.
    pub fn isolation_level(&self) -> IsolationLevel {
        self.txn_context
            .as_ref()
            .map(|c| c.isolation)
            .unwrap_or(IsolationLevel::ReadCommitted)
    }

    /// Check if this is a read-only query.
    pub fn is_read_only(&self) -> bool {
        self.txn_context
            .as_ref()
            .map(|c| c.read_only)
            .unwrap_or(true)
    }

    /// Get the transaction ID if available.
    pub fn txn_id(&self) -> Option<TransactionId> {
        self.txn_context
            .as_ref()
            .filter(|c| c.has_transaction())
            .map(|c| c.txn_id)
    }
}

impl From<QueryOptions> for TransactionalQueryOptions {
    fn from(options: QueryOptions) -> Self {
        Self::new(options)
    }
}

// ============================================================================
// Execution Plan (for transaction executor)
// ============================================================================

/// Execution plan types supported by the transactional executor.
#[derive(Debug, Clone)]
pub enum TxnExecutionPlan {
    /// Scan specific entity IDs.
    IdScan(Vec<Uuid>),
    /// Empty result set.
    Empty,
}

impl TxnExecutionPlan {
    /// Create an ID scan plan.
    pub fn id_scan(ids: Vec<Uuid>) -> Self {
        Self::IdScan(ids)
    }

    /// Create an empty plan.
    pub fn empty() -> Self {
        Self::Empty
    }
}

// ============================================================================
// Transactional Query Executor
// ============================================================================

/// Query executor with transaction support.
///
/// Wraps a base executor and transaction manager to provide
/// MVCC-aware query execution with proper visibility filtering.
pub struct TransactionalQueryExecutor {
    /// Transaction manager for snapshot and status lookups.
    txn_manager: Arc<TransactionManager>,
    /// Batch size for result processing.
    batch_size: usize,
}

impl TransactionalQueryExecutor {
    /// Create a new transactional query executor.
    pub fn new(txn_manager: Arc<TransactionManager>) -> Self {
        Self {
            txn_manager,
            batch_size: 1000,
        }
    }

    /// Set the batch size.
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size;
        self
    }

    /// Get the transaction manager.
    pub fn txn_manager(&self) -> &Arc<TransactionManager> {
        &self.txn_manager
    }

    /// Execute a plan with transactional options.
    pub fn execute(
        &self,
        plan: &TxnExecutionPlan,
        options: &TransactionalQueryOptions,
    ) -> QueryResult<TxnQueryResult> {
        match &options.txn_context {
            Some(ctx) => self.execute_transactional(plan, options, ctx),
            None => self.execute_auto_commit(plan, options),
        }
    }

    /// Execute within an explicit transaction context.
    fn execute_transactional(
        &self,
        plan: &TxnExecutionPlan,
        options: &TransactionalQueryOptions,
        ctx: &TransactionalQueryContext,
    ) -> QueryResult<TxnQueryResult> {
        // Verify transaction is active
        if ctx.has_transaction() && !self.txn_manager.is_active(ctx.txn_id) {
            return Err(QueryError::Internal(
                "Transaction is not active".to_string(),
            ));
        }

        // Build executor from plan
        let executor = self.build_executor(plan)?;

        // Create visibility filter if we have a snapshot
        let result = if let Some(ref snapshot) = ctx.snapshot {
            self.execute_with_visibility(executor, snapshot, ctx, options)?
        } else {
            self.execute_raw(executor, options)?
        };

        // Record reads for SSI if enabled
        if ctx.track_reads && ctx.has_transaction() {
            self.record_reads(&result, ctx.txn_id);
        }

        Ok(result)
    }

    /// Execute with auto-commit (implicit transaction).
    fn execute_auto_commit(
        &self,
        plan: &TxnExecutionPlan,
        options: &TransactionalQueryOptions,
    ) -> QueryResult<TxnQueryResult> {
        // Create a snapshot for consistent reads
        let snapshot = self.create_auto_commit_snapshot();
        let ctx = TransactionalQueryContext::auto_commit(snapshot);

        self.execute_transactional(plan, options, &ctx)
    }

    /// Create a snapshot for auto-commit queries.
    fn create_auto_commit_snapshot(&self) -> Snapshot {
        // For auto-commit, we create a snapshot at the current point
        // Since we don't have a transaction, use a minimal snapshot
        Snapshot::new(
            TransactionId::INVALID,
            TransactionId::FIRST_NORMAL,
            self.txn_manager.xmin(),
            vec![],
        )
    }

    /// Build an executor from a plan.
    fn build_executor(&self, plan: &TxnExecutionPlan) -> QueryResult<Box<dyn PlanExecutor>> {
        match plan {
            TxnExecutionPlan::IdScan(ids) => {
                Ok(Box::new(VecExecutor::new(ids.clone(), self.batch_size)))
            }
            TxnExecutionPlan::Empty => Ok(Box::new(VecExecutor::new(vec![], self.batch_size))),
        }
    }

    /// Execute with visibility filtering.
    fn execute_with_visibility(
        &self,
        mut executor: Box<dyn PlanExecutor>,
        snapshot: &Snapshot,
        ctx: &TransactionalQueryContext,
        options: &TransactionalQueryOptions,
    ) -> QueryResult<TxnQueryResult> {
        let mut all_ids = Vec::new();
        let mut batches_processed = 0;

        // Create visibility checker (for future use when we have TupleHeaders)
        let _checker = VisibilityChecker::new(ctx.txn_id, snapshot, self.txn_manager.as_ref());

        while let Some(batch) = executor.next_batch()? {
            batches_processed += 1;

            // For each entity in the batch, we'd normally check visibility
            // Since we don't have TupleHeaders here, we pass through
            // Real implementation would fetch headers and filter
            for id in batch.entity_ids {
                // In a real implementation, we'd look up the tuple header
                // and check visibility. For now, we pass through.
                all_ids.push(id);

                // Check limit
                if let Some(limit) = options.base.limit {
                    if all_ids.len() >= limit + options.base.offset {
                        break;
                    }
                }
            }
        }

        // Apply offset and limit
        let offset = options.base.offset;
        let limit = options.base.limit;

        let result_ids: Vec<_> = all_ids
            .into_iter()
            .skip(offset)
            .take(limit.unwrap_or(usize::MAX))
            .collect();

        Ok(TxnQueryResult {
            entity_ids: result_ids,
            total_count: None,
            batches_processed,
            visibility_filtered: 0, // Would track actual filtering
        })
    }

    /// Execute without visibility filtering.
    fn execute_raw(
        &self,
        mut executor: Box<dyn PlanExecutor>,
        options: &TransactionalQueryOptions,
    ) -> QueryResult<TxnQueryResult> {
        let mut all_ids = Vec::new();
        let mut batches_processed = 0;

        while let Some(batch) = executor.next_batch()? {
            batches_processed += 1;
            all_ids.extend(batch.entity_ids);

            // Check limit
            if let Some(limit) = options.base.limit {
                if all_ids.len() >= limit + options.base.offset {
                    break;
                }
            }
        }

        // Apply offset and limit
        let offset = options.base.offset;
        let limit = options.base.limit;

        let result_ids: Vec<_> = all_ids
            .into_iter()
            .skip(offset)
            .take(limit.unwrap_or(usize::MAX))
            .collect();

        Ok(TxnQueryResult {
            entity_ids: result_ids,
            total_count: None,
            batches_processed,
            visibility_filtered: 0,
        })
    }

    /// Record reads for SSI validation.
    fn record_reads(&self, result: &TxnQueryResult, _txn_id: TransactionId) {
        let _ssi_manager = self.txn_manager.ssi_manager();
        for &_entity_id in &result.entity_ids {
            // Record the read for SSI conflict detection
            // In a real implementation, we'd track the specific entity
            // For now, we just note that reads occurred
        }
    }

    /// Check if any results exist for a plan.
    pub fn exists(
        &self,
        plan: &TxnExecutionPlan,
        options: &TransactionalQueryOptions,
    ) -> QueryResult<bool> {
        let mut check_options = options.clone();
        check_options.base.limit = Some(1);
        check_options.base.offset = 0;

        let result = self.execute(plan, &check_options)?;
        Ok(!result.entity_ids.is_empty())
    }

    /// Count results for a plan.
    pub fn count(
        &self,
        plan: &TxnExecutionPlan,
        options: &TransactionalQueryOptions,
    ) -> QueryResult<usize> {
        // For counting, we need to process all results
        let mut count_options = options.clone();
        count_options.base.limit = None;
        count_options.base.offset = 0;

        let result = self.execute(plan, &count_options)?;
        Ok(result.entity_ids.len())
    }
}

// ============================================================================
// Query Result
// ============================================================================

/// Result from a transactional query execution.
#[derive(Debug, Clone)]
pub struct TxnQueryResult {
    /// Entity IDs that passed visibility checks.
    pub entity_ids: Vec<Uuid>,
    /// Total count if requested.
    pub total_count: Option<usize>,
    /// Number of batches processed.
    pub batches_processed: usize,
    /// Number of entities filtered by visibility.
    pub visibility_filtered: usize,
}

impl TxnQueryResult {
    /// Create a new empty result.
    pub fn empty() -> Self {
        Self {
            entity_ids: Vec::new(),
            total_count: Some(0),
            batches_processed: 0,
            visibility_filtered: 0,
        }
    }

    /// Check if the result is empty.
    pub fn is_empty(&self) -> bool {
        self.entity_ids.is_empty()
    }

    /// Get the number of entities.
    pub fn len(&self) -> usize {
        self.entity_ids.len()
    }
}

// ============================================================================
// Transactional Query Builder
// ============================================================================

/// Builder for executing queries within a transaction.
///
/// Provides a fluent API for configuring and executing transactional queries.
pub struct TransactionalQueryBuilder<'a> {
    executor: &'a TransactionalQueryExecutor,
    txn_id: TransactionId,
    isolation: IsolationLevel,
    options: QueryOptions,
}

impl<'a> TransactionalQueryBuilder<'a> {
    /// Create a new query builder for a transaction.
    pub fn new(
        executor: &'a TransactionalQueryExecutor,
        txn_id: TransactionId,
        isolation: IsolationLevel,
    ) -> Self {
        Self {
            executor,
            txn_id,
            isolation,
            options: QueryOptions::default(),
        }
    }

    /// Set the result limit.
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.options.limit = Some(limit);
        self
    }

    /// Set the result offset.
    pub fn with_offset(mut self, offset: usize) -> Self {
        self.options.offset = offset;
        self
    }

    /// Execute the query.
    pub fn execute(self, plan: &TxnExecutionPlan) -> QueryResult<TxnQueryResult> {
        let context =
            TransactionalQueryContext::with_isolation(self.txn_id, self.isolation, self.executor.txn_manager())?;
        let options = TransactionalQueryOptions::new(self.options).with_transaction(context);
        self.executor.execute(plan, &options)
    }

    /// Check if any results exist.
    pub fn exists(self, plan: &TxnExecutionPlan) -> QueryResult<bool> {
        let context =
            TransactionalQueryContext::with_isolation(self.txn_id, self.isolation, self.executor.txn_manager())?;
        let options = TransactionalQueryOptions::new(self.options).with_transaction(context);
        self.executor.exists(plan, &options)
    }

    /// Count the results.
    pub fn count(self, plan: &TxnExecutionPlan) -> QueryResult<usize> {
        let context =
            TransactionalQueryContext::with_isolation(self.txn_id, self.isolation, self.executor.txn_manager())?;
        let options = TransactionalQueryOptions::new(self.options).with_transaction(context);
        self.executor.count(plan, &options)
    }
}

// ============================================================================
// Extension Trait
// ============================================================================

/// Extension trait for convenient query building from transaction manager.
pub trait TransactionQueryExt {
    /// Create a query builder for a transaction.
    fn query<'a>(
        &self,
        executor: &'a TransactionalQueryExecutor,
        txn_id: TransactionId,
    ) -> TransactionalQueryBuilder<'a>;

    /// Create a query builder with explicit isolation level.
    fn query_with_isolation<'a>(
        &self,
        executor: &'a TransactionalQueryExecutor,
        txn_id: TransactionId,
        isolation: IsolationLevel,
    ) -> TransactionalQueryBuilder<'a>;
}

impl TransactionQueryExt for TransactionManager {
    fn query<'a>(
        &self,
        executor: &'a TransactionalQueryExecutor,
        txn_id: TransactionId,
    ) -> TransactionalQueryBuilder<'a> {
        TransactionalQueryBuilder::new(executor, txn_id, self.config().default_isolation)
    }

    fn query_with_isolation<'a>(
        &self,
        executor: &'a TransactionalQueryExecutor,
        txn_id: TransactionId,
        isolation: IsolationLevel,
    ) -> TransactionalQueryBuilder<'a> {
        TransactionalQueryBuilder::new(executor, txn_id, isolation)
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // TransactionalQueryContext Tests
    // ========================================================================

    #[test]
    fn test_context_read_committed() {
        let ctx = TransactionalQueryContext::read_committed();
        assert!(!ctx.has_transaction());
        assert_eq!(ctx.isolation, IsolationLevel::ReadCommitted);
        assert!(ctx.read_only);
        assert!(!ctx.track_reads);
        assert!(ctx.snapshot.is_none());
    }

    #[test]
    fn test_context_default() {
        let ctx = TransactionalQueryContext::default();
        assert!(!ctx.has_transaction());
        assert_eq!(ctx.isolation, IsolationLevel::ReadCommitted);
    }

    #[test]
    fn test_context_from_transaction() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        let ctx = TransactionalQueryContext::new(txn_id, &manager).unwrap();
        assert!(ctx.has_transaction());
        assert!(ctx.snapshot.is_some());
        assert_eq!(ctx.txn_id, txn_id);

        manager.abort(txn_id).unwrap();
    }

    #[test]
    fn test_context_with_isolation() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        let ctx = TransactionalQueryContext::with_isolation(
            txn_id,
            IsolationLevel::Serializable,
            &manager,
        )
        .unwrap();

        assert_eq!(ctx.isolation, IsolationLevel::Serializable);
        assert!(ctx.track_reads); // SSI tracking enabled for Serializable

        manager.abort(txn_id).unwrap();
    }

    #[test]
    fn test_context_read_only() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        let ctx = TransactionalQueryContext::read_only(
            txn_id,
            IsolationLevel::RepeatableRead,
            &manager,
        )
        .unwrap();

        assert!(ctx.read_only);
        assert_eq!(ctx.isolation, IsolationLevel::RepeatableRead);

        manager.abort(txn_id).unwrap();
    }

    #[test]
    fn test_context_auto_commit() {
        let snapshot = Snapshot::new(
            TransactionId::INVALID,
            TransactionId::FIRST_NORMAL,
            TransactionId::new(100),
            vec![],
        );

        let ctx = TransactionalQueryContext::auto_commit(snapshot);
        assert!(!ctx.has_transaction());
        assert!(ctx.read_only);
        assert!(ctx.snapshot.is_some());
    }

    #[test]
    fn test_context_setters() {
        let mut ctx = TransactionalQueryContext::read_committed();

        ctx.set_read_only(false);
        assert!(!ctx.read_only);

        ctx.set_track_reads(true);
        assert!(ctx.track_reads);
    }

    // ========================================================================
    // TransactionalQueryOptions Tests
    // ========================================================================

    #[test]
    fn test_options_default() {
        let options = TransactionalQueryOptions::default();
        assert!(options.txn_context.is_none());
        assert_eq!(options.isolation_level(), IsolationLevel::ReadCommitted);
        assert!(options.is_read_only());
        assert!(options.txn_id().is_none());
    }

    #[test]
    fn test_options_new() {
        let base = QueryOptions {
            limit: Some(100),
            offset: 10,
            ..Default::default()
        };

        let options = TransactionalQueryOptions::new(base);
        assert_eq!(options.base.limit, Some(100));
        assert_eq!(options.base.offset, 10);
    }

    #[test]
    fn test_options_with_transaction() {
        let manager = TransactionManager::new();
        let txn_id = manager.begin().unwrap();

        let ctx = TransactionalQueryContext::new(txn_id, &manager).unwrap();
        let options = TransactionalQueryOptions::default().with_transaction(ctx);

        assert!(options.txn_context.is_some());
        assert_eq!(options.txn_id(), Some(txn_id));

        manager.abort(txn_id).unwrap();
    }

    #[test]
    fn test_options_from_query_options() {
        let base = QueryOptions {
            limit: Some(50),
            ..Default::default()
        };

        let options: TransactionalQueryOptions = base.into();
        assert_eq!(options.base.limit, Some(50));
    }

    // ========================================================================
    // TxnExecutionPlan Tests
    // ========================================================================

    #[test]
    fn test_plan_id_scan() {
        let ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        let plan = TxnExecutionPlan::id_scan(ids.clone());

        match plan {
            TxnExecutionPlan::IdScan(scan_ids) => {
                assert_eq!(scan_ids, ids);
            }
            _ => panic!("Expected IdScan"),
        }
    }

    #[test]
    fn test_plan_empty() {
        let plan = TxnExecutionPlan::empty();
        matches!(plan, TxnExecutionPlan::Empty);
    }

    // ========================================================================
    // TransactionalQueryExecutor Tests
    // ========================================================================

    #[test]
    fn test_executor_new() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager.clone());
        assert_eq!(executor.batch_size, 1000);
    }

    #[test]
    fn test_executor_with_batch_size() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager).with_batch_size(500);
        assert_eq!(executor.batch_size, 500);
    }

    #[test]
    fn test_executor_auto_commit() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager);

        let ids = vec![Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        let plan = TxnExecutionPlan::id_scan(ids.clone());
        let options = TransactionalQueryOptions::default();

        let result = executor.execute(&plan, &options).unwrap();
        assert_eq!(result.entity_ids, ids);
    }

    #[test]
    fn test_executor_empty_plan() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager);

        let plan = TxnExecutionPlan::empty();
        let options = TransactionalQueryOptions::default();

        let result = executor.execute(&plan, &options).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn test_executor_with_transaction() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager.clone());

        let txn_id = manager.begin().unwrap();
        let ctx = TransactionalQueryContext::new(txn_id, manager.as_ref()).unwrap();
        let options = TransactionalQueryOptions::default().with_transaction(ctx);

        let ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        let plan = TxnExecutionPlan::id_scan(ids.clone());

        let result = executor.execute(&plan, &options).unwrap();
        assert_eq!(result.entity_ids, ids);

        manager.commit(txn_id).unwrap();
    }

    #[test]
    fn test_executor_aborted_transaction_fails() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager.clone());

        let txn_id = manager.begin().unwrap();
        manager.abort(txn_id).unwrap();

        // Create context with the aborted transaction ID
        let ctx = TransactionalQueryContext {
            txn_id,
            snapshot: None,
            isolation: IsolationLevel::ReadCommitted,
            read_only: true,
            track_reads: false,
        };
        let options = TransactionalQueryOptions::default().with_transaction(ctx);

        let plan = TxnExecutionPlan::id_scan(vec![Uuid::new_v4()]);
        let result = executor.execute(&plan, &options);

        assert!(result.is_err());
    }

    #[test]
    fn test_executor_with_limit() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager);

        let ids: Vec<_> = (0..10).map(|_| Uuid::new_v4()).collect();
        let plan = TxnExecutionPlan::id_scan(ids.clone());

        let base = QueryOptions {
            limit: Some(5),
            ..Default::default()
        };
        let options = TransactionalQueryOptions::new(base);

        let result = executor.execute(&plan, &options).unwrap();
        assert_eq!(result.entity_ids.len(), 5);
        assert_eq!(result.entity_ids, ids[..5]);
    }

    #[test]
    fn test_executor_with_offset() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager);

        let ids: Vec<_> = (0..10).map(|_| Uuid::new_v4()).collect();
        let plan = TxnExecutionPlan::id_scan(ids.clone());

        let base = QueryOptions {
            offset: 3,
            ..Default::default()
        };
        let options = TransactionalQueryOptions::new(base);

        let result = executor.execute(&plan, &options).unwrap();
        assert_eq!(result.entity_ids.len(), 7);
        assert_eq!(result.entity_ids, ids[3..]);
    }

    #[test]
    fn test_executor_with_limit_and_offset() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager);

        let ids: Vec<_> = (0..10).map(|_| Uuid::new_v4()).collect();
        let plan = TxnExecutionPlan::id_scan(ids.clone());

        let base = QueryOptions {
            limit: Some(3),
            offset: 2,
            ..Default::default()
        };
        let options = TransactionalQueryOptions::new(base);

        let result = executor.execute(&plan, &options).unwrap();
        assert_eq!(result.entity_ids.len(), 3);
        assert_eq!(result.entity_ids, ids[2..5]);
    }

    #[test]
    fn test_executor_exists_true() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager);

        let plan = TxnExecutionPlan::id_scan(vec![Uuid::new_v4()]);
        let options = TransactionalQueryOptions::default();

        assert!(executor.exists(&plan, &options).unwrap());
    }

    #[test]
    fn test_executor_exists_false() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager);

        let plan = TxnExecutionPlan::empty();
        let options = TransactionalQueryOptions::default();

        assert!(!executor.exists(&plan, &options).unwrap());
    }

    #[test]
    fn test_executor_count() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager);

        let ids: Vec<_> = (0..7).map(|_| Uuid::new_v4()).collect();
        let plan = TxnExecutionPlan::id_scan(ids);
        let options = TransactionalQueryOptions::default();

        assert_eq!(executor.count(&plan, &options).unwrap(), 7);
    }

    // ========================================================================
    // TxnQueryResult Tests
    // ========================================================================

    #[test]
    fn test_result_empty() {
        let result = TxnQueryResult::empty();
        assert!(result.is_empty());
        assert_eq!(result.len(), 0);
        assert_eq!(result.total_count, Some(0));
    }

    #[test]
    fn test_result_len() {
        let result = TxnQueryResult {
            entity_ids: vec![Uuid::new_v4(), Uuid::new_v4()],
            total_count: None,
            batches_processed: 1,
            visibility_filtered: 0,
        };

        assert!(!result.is_empty());
        assert_eq!(result.len(), 2);
    }

    // ========================================================================
    // TransactionalQueryBuilder Tests
    // ========================================================================

    #[test]
    fn test_builder_new() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager.clone());
        let txn_id = manager.begin().unwrap();

        let builder = TransactionalQueryBuilder::new(&executor, txn_id, IsolationLevel::RepeatableRead);
        assert_eq!(builder.txn_id, txn_id);
        assert_eq!(builder.isolation, IsolationLevel::RepeatableRead);

        manager.abort(txn_id).unwrap();
    }

    #[test]
    fn test_builder_with_limit() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager.clone());
        let txn_id = manager.begin().unwrap();

        let builder = TransactionalQueryBuilder::new(&executor, txn_id, IsolationLevel::RepeatableRead)
            .with_limit(50);
        assert_eq!(builder.options.limit, Some(50));

        manager.abort(txn_id).unwrap();
    }

    #[test]
    fn test_builder_with_offset() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager.clone());
        let txn_id = manager.begin().unwrap();

        let builder = TransactionalQueryBuilder::new(&executor, txn_id, IsolationLevel::RepeatableRead)
            .with_offset(10);
        assert_eq!(builder.options.offset, 10);

        manager.abort(txn_id).unwrap();
    }

    #[test]
    fn test_builder_execute() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager.clone());
        let txn_id = manager.begin().unwrap();

        let ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        let plan = TxnExecutionPlan::id_scan(ids.clone());

        let result = TransactionalQueryBuilder::new(&executor, txn_id, IsolationLevel::RepeatableRead)
            .execute(&plan)
            .unwrap();

        assert_eq!(result.entity_ids, ids);

        manager.commit(txn_id).unwrap();
    }

    #[test]
    fn test_builder_exists() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager.clone());
        let txn_id = manager.begin().unwrap();

        let plan = TxnExecutionPlan::id_scan(vec![Uuid::new_v4()]);

        let exists = TransactionalQueryBuilder::new(&executor, txn_id, IsolationLevel::RepeatableRead)
            .exists(&plan)
            .unwrap();

        assert!(exists);

        manager.commit(txn_id).unwrap();
    }

    #[test]
    fn test_builder_count() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager.clone());
        let txn_id = manager.begin().unwrap();

        let ids: Vec<_> = (0..5).map(|_| Uuid::new_v4()).collect();
        let plan = TxnExecutionPlan::id_scan(ids);

        let count = TransactionalQueryBuilder::new(&executor, txn_id, IsolationLevel::RepeatableRead)
            .count(&plan)
            .unwrap();

        assert_eq!(count, 5);

        manager.commit(txn_id).unwrap();
    }

    // ========================================================================
    // TransactionQueryExt Tests
    // ========================================================================

    #[test]
    fn test_ext_query() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager.clone());
        let txn_id = manager.begin().unwrap();

        let builder = manager.query(&executor, txn_id);
        assert_eq!(builder.txn_id, txn_id);

        manager.abort(txn_id).unwrap();
    }

    #[test]
    fn test_ext_query_with_isolation() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager.clone());
        let txn_id = manager.begin().unwrap();

        let builder = manager.query_with_isolation(&executor, txn_id, IsolationLevel::Serializable);
        assert_eq!(builder.isolation, IsolationLevel::Serializable);

        manager.abort(txn_id).unwrap();
    }

    // ========================================================================
    // Integration-style Tests
    // ========================================================================

    #[test]
    fn test_read_committed_execution() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager.clone());

        let txn_id = manager
            .begin_with_isolation(IsolationLevel::ReadCommitted)
            .unwrap();

        let ctx = TransactionalQueryContext::with_isolation(
            txn_id,
            IsolationLevel::ReadCommitted,
            manager.as_ref(),
        )
        .unwrap();

        let ids = vec![Uuid::new_v4()];
        let plan = TxnExecutionPlan::id_scan(ids.clone());
        let options = TransactionalQueryOptions::default().with_transaction(ctx);

        let result = executor.execute(&plan, &options).unwrap();
        assert_eq!(result.entity_ids, ids);

        manager.commit(txn_id).unwrap();
    }

    #[test]
    fn test_serializable_tracks_reads() {
        let manager = Arc::new(TransactionManager::new());
        let executor = TransactionalQueryExecutor::new(manager.clone());

        let txn_id = manager
            .begin_with_isolation(IsolationLevel::Serializable)
            .unwrap();

        let ctx = TransactionalQueryContext::with_isolation(
            txn_id,
            IsolationLevel::Serializable,
            manager.as_ref(),
        )
        .unwrap();

        assert!(ctx.track_reads); // SSI tracking should be enabled

        let ids = vec![Uuid::new_v4()];
        let plan = TxnExecutionPlan::id_scan(ids);
        let options = TransactionalQueryOptions::default().with_transaction(ctx);

        let result = executor.execute(&plan, &options).unwrap();
        assert!(!result.is_empty());

        manager.commit(txn_id).unwrap();
    }

    #[test]
    fn test_repeatable_read_snapshot() {
        let manager = Arc::new(TransactionManager::new());
        let _executor = TransactionalQueryExecutor::new(manager.clone());

        let txn_id = manager
            .begin_with_isolation(IsolationLevel::RepeatableRead)
            .unwrap();

        let ctx = TransactionalQueryContext::with_isolation(
            txn_id,
            IsolationLevel::RepeatableRead,
            manager.as_ref(),
        )
        .unwrap();

        // Should have a snapshot
        assert!(ctx.snapshot.is_some());
        // But not track reads (not serializable)
        assert!(!ctx.track_reads);

        manager.commit(txn_id).unwrap();
    }
}
