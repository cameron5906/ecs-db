# TICKET-18-014: Stress Testing Framework

## Summary
Implement a stress testing framework for concurrent transactions and large-scale entity handling (100M+ entities). This validates system behavior under extreme load.

## Priority
High

## Estimated Effort
5 story points

## Technical Details

### Stress Test Framework

```rust
use std::sync::atomic::{AtomicU64, AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

/// Stress test configuration
#[derive(Debug, Clone)]
pub struct StressTestConfig {
    /// Duration of the stress test
    pub duration: Duration,

    /// Number of concurrent workers
    pub worker_count: usize,

    /// Maximum concurrent transactions
    pub max_concurrent_transactions: usize,

    /// Target entity count
    pub target_entity_count: u64,

    /// Operations per worker per second (0 = unlimited)
    pub ops_per_second: u64,

    /// Enable chaos testing (random failures)
    pub chaos_enabled: bool,

    /// Chaos failure probability
    pub chaos_probability: f64,

    /// Memory limit for test
    pub memory_limit_mb: u64,

    /// Enable progress reporting
    pub report_progress: bool,

    /// Progress report interval
    pub report_interval: Duration,
}

impl Default for StressTestConfig {
    fn default() -> Self {
        Self {
            duration: Duration::from_secs(300), // 5 minutes
            worker_count: num_cpus::get() * 2,
            max_concurrent_transactions: 1000,
            target_entity_count: 100_000_000, // 100M
            ops_per_second: 0,
            chaos_enabled: false,
            chaos_probability: 0.001,
            memory_limit_mb: 0,
            report_progress: true,
            report_interval: Duration::from_secs(10),
        }
    }
}

/// Stress test runner
pub struct StressTestRunner {
    config: StressTestConfig,
    database: Arc<Database>,
    stats: Arc<StressTestStats>,
    shutdown: Arc<AtomicBool>,
}

/// Real-time stress test statistics
pub struct StressTestStats {
    // Operation counts
    entities_created: AtomicU64,
    entities_deleted: AtomicU64,
    components_added: AtomicU64,
    components_removed: AtomicU64,
    queries_executed: AtomicU64,
    transactions_committed: AtomicU64,
    transactions_aborted: AtomicU64,

    // Error counts
    errors: AtomicU64,
    conflicts: AtomicU64,
    timeouts: AtomicU64,

    // Timing
    start_time: Instant,
    current_entity_count: AtomicU64,

    // Memory
    peak_memory_mb: AtomicU64,
}

impl StressTestStats {
    pub fn new() -> Self {
        Self {
            entities_created: AtomicU64::new(0),
            entities_deleted: AtomicU64::new(0),
            components_added: AtomicU64::new(0),
            components_removed: AtomicU64::new(0),
            queries_executed: AtomicU64::new(0),
            transactions_committed: AtomicU64::new(0),
            transactions_aborted: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            conflicts: AtomicU64::new(0),
            timeouts: AtomicU64::new(0),
            start_time: Instant::now(),
            current_entity_count: AtomicU64::new(0),
            peak_memory_mb: AtomicU64::new(0),
        }
    }

    pub fn ops_per_second(&self) -> f64 {
        let total_ops = self.entities_created.load(Ordering::Relaxed)
            + self.entities_deleted.load(Ordering::Relaxed)
            + self.components_added.load(Ordering::Relaxed)
            + self.queries_executed.load(Ordering::Relaxed);

        let elapsed = self.start_time.elapsed().as_secs_f64();
        if elapsed > 0.0 {
            total_ops as f64 / elapsed
        } else {
            0.0
        }
    }

    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            entities_created: self.entities_created.load(Ordering::Relaxed),
            entities_deleted: self.entities_deleted.load(Ordering::Relaxed),
            components_added: self.components_added.load(Ordering::Relaxed),
            queries_executed: self.queries_executed.load(Ordering::Relaxed),
            transactions_committed: self.transactions_committed.load(Ordering::Relaxed),
            transactions_aborted: self.transactions_aborted.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
            conflicts: self.conflicts.load(Ordering::Relaxed),
            current_entity_count: self.current_entity_count.load(Ordering::Relaxed),
            elapsed: self.start_time.elapsed(),
            ops_per_second: self.ops_per_second(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct StatsSnapshot {
    pub entities_created: u64,
    pub entities_deleted: u64,
    pub components_added: u64,
    pub queries_executed: u64,
    pub transactions_committed: u64,
    pub transactions_aborted: u64,
    pub errors: u64,
    pub conflicts: u64,
    pub current_entity_count: u64,
    pub elapsed: Duration,
    pub ops_per_second: f64,
}

impl StressTestRunner {
    pub fn new(config: StressTestConfig, database: Arc<Database>) -> Self {
        Self {
            config,
            database,
            stats: Arc::new(StressTestStats::new()),
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Run the stress test
    pub async fn run(&self) -> StressTestResult {
        tracing::info!("Starting stress test: {:?}", self.config);

        // Start progress reporter
        let progress_handle = if self.config.report_progress {
            Some(self.start_progress_reporter())
        } else {
            None
        };

        // Start workers
        let txn_semaphore = Arc::new(Semaphore::new(self.config.max_concurrent_transactions));
        let mut worker_handles = Vec::new();

        for worker_id in 0..self.config.worker_count {
            let handle = self.spawn_worker(worker_id, txn_semaphore.clone());
            worker_handles.push(handle);
        }

        // Wait for duration
        tokio::time::sleep(self.config.duration).await;

        // Signal shutdown
        self.shutdown.store(true, Ordering::SeqCst);

        // Wait for workers
        for handle in worker_handles {
            handle.await.ok();
        }

        // Stop progress reporter
        if let Some(handle) = progress_handle {
            handle.abort();
        }

        self.generate_result()
    }

    fn spawn_worker(
        &self,
        worker_id: usize,
        txn_semaphore: Arc<Semaphore>,
    ) -> tokio::task::JoinHandle<()> {
        let db = self.database.clone();
        let stats = self.stats.clone();
        let shutdown = self.shutdown.clone();
        let config = self.config.clone();

        tokio::spawn(async move {
            let mut rng = rand::thread_rng();
            let mut local_entities: Vec<EntityId> = Vec::new();

            while !shutdown.load(Ordering::Relaxed) {
                let operation = select_operation(&mut rng, &local_entities, &stats, &config);

                let _permit = txn_semaphore.acquire().await.unwrap();

                let result = match operation {
                    StressOperation::CreateEntity => {
                        Self::create_entity(&db, &stats, &mut local_entities, &config).await
                    }
                    StressOperation::DeleteEntity(id) => {
                        Self::delete_entity(&db, &stats, &mut local_entities, id).await
                    }
                    StressOperation::AddComponent(id) => {
                        Self::add_component(&db, &stats, id, &config).await
                    }
                    StressOperation::UpdateComponent(id) => {
                        Self::update_component(&db, &stats, id, &config).await
                    }
                    StressOperation::Query => {
                        Self::run_query(&db, &stats).await
                    }
                    StressOperation::Transaction(ops) => {
                        Self::run_transaction(&db, &stats, ops, &config).await
                    }
                };

                if let Err(e) = result {
                    stats.errors.fetch_add(1, Ordering::Relaxed);
                    match e {
                        StressError::Conflict => {
                            stats.conflicts.fetch_add(1, Ordering::Relaxed);
                        }
                        StressError::Timeout => {
                            stats.timeouts.fetch_add(1, Ordering::Relaxed);
                        }
                        _ => {}
                    }
                }

                // Rate limiting
                if config.ops_per_second > 0 {
                    let delay = Duration::from_secs_f64(
                        1.0 / (config.ops_per_second as f64 / config.worker_count as f64)
                    );
                    tokio::time::sleep(delay).await;
                }
            }
        })
    }

    async fn create_entity(
        db: &Database,
        stats: &StressTestStats,
        local_entities: &mut Vec<EntityId>,
        config: &StressTestConfig,
    ) -> Result<(), StressError> {
        let entity = db.create_entity().await?;
        local_entities.push(entity);
        stats.entities_created.fetch_add(1, Ordering::Relaxed);
        stats.current_entity_count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn delete_entity(
        db: &Database,
        stats: &StressTestStats,
        local_entities: &mut Vec<EntityId>,
        entity_id: EntityId,
    ) -> Result<(), StressError> {
        db.delete_entity(entity_id).await?;
        local_entities.retain(|&id| id != entity_id);
        stats.entities_deleted.fetch_add(1, Ordering::Relaxed);
        stats.current_entity_count.fetch_sub(1, Ordering::Relaxed);
        Ok(())
    }

    async fn add_component(
        db: &Database,
        stats: &StressTestStats,
        entity_id: EntityId,
        config: &StressTestConfig,
    ) -> Result<(), StressError> {
        let component = generate_random_component();
        db.add_component_dynamic(entity_id, component).await?;
        stats.components_added.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn update_component(
        db: &Database,
        stats: &StressTestStats,
        entity_id: EntityId,
        config: &StressTestConfig,
    ) -> Result<(), StressError> {
        let component = generate_random_component();
        db.update_component_dynamic(entity_id, component).await?;
        Ok(())
    }

    async fn run_query(
        db: &Database,
        stats: &StressTestStats,
    ) -> Result<(), StressError> {
        let _results: Vec<_> = db.query::<Position>().take(100).collect().await;
        stats.queries_executed.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn run_transaction(
        db: &Database,
        stats: &StressTestStats,
        ops: Vec<TransactionOp>,
        config: &StressTestConfig,
    ) -> Result<(), StressError> {
        let result = db.transaction(|txn| async move {
            for op in ops {
                match op {
                    TransactionOp::Create => {
                        txn.create_entity().await?;
                    }
                    TransactionOp::AddComponent(id) => {
                        txn.add_component(id, generate_random_component()).await?;
                    }
                    TransactionOp::Update(id) => {
                        txn.update_component(id, generate_random_component()).await?;
                    }
                }
            }
            Ok(())
        }).await;

        match result {
            Ok(_) => {
                stats.transactions_committed.fetch_add(1, Ordering::Relaxed);
            }
            Err(_) => {
                stats.transactions_aborted.fetch_add(1, Ordering::Relaxed);
            }
        }

        Ok(())
    }

    fn start_progress_reporter(&self) -> tokio::task::JoinHandle<()> {
        let stats = self.stats.clone();
        let interval = self.config.report_interval;

        tokio::spawn(async move {
            let mut timer = tokio::time::interval(interval);

            loop {
                timer.tick().await;
                let snapshot = stats.snapshot();

                tracing::info!(
                    "Progress: {} entities, {:.0} ops/sec, {} errors, {} conflicts",
                    snapshot.current_entity_count,
                    snapshot.ops_per_second,
                    snapshot.errors,
                    snapshot.conflicts
                );
            }
        })
    }

    fn generate_result(&self) -> StressTestResult {
        let snapshot = self.stats.snapshot();

        StressTestResult {
            config: self.config.clone(),
            duration: snapshot.elapsed,
            final_entity_count: snapshot.current_entity_count,
            total_operations: snapshot.entities_created
                + snapshot.entities_deleted
                + snapshot.components_added
                + snapshot.queries_executed,
            operations_per_second: snapshot.ops_per_second,
            transactions_committed: snapshot.transactions_committed,
            transactions_aborted: snapshot.transactions_aborted,
            errors: snapshot.errors,
            conflicts: snapshot.conflicts,
            success: snapshot.errors < snapshot.current_entity_count / 1000, // <0.1% error rate
        }
    }
}

#[derive(Debug)]
pub struct StressTestResult {
    pub config: StressTestConfig,
    pub duration: Duration,
    pub final_entity_count: u64,
    pub total_operations: u64,
    pub operations_per_second: f64,
    pub transactions_committed: u64,
    pub transactions_aborted: u64,
    pub errors: u64,
    pub conflicts: u64,
    pub success: bool,
}

enum StressOperation {
    CreateEntity,
    DeleteEntity(EntityId),
    AddComponent(EntityId),
    UpdateComponent(EntityId),
    Query,
    Transaction(Vec<TransactionOp>),
}

enum TransactionOp {
    Create,
    AddComponent(EntityId),
    Update(EntityId),
}

#[derive(Debug, thiserror::Error)]
enum StressError {
    #[error("Database error: {0}")]
    Database(#[from] DatabaseError),

    #[error("Conflict")]
    Conflict,

    #[error("Timeout")]
    Timeout,
}
```

### Large Scale Entity Test

```rust
/// Test for 100M+ entities
pub async fn test_large_scale_entities(db: Arc<Database>) -> StressTestResult {
    let config = StressTestConfig {
        target_entity_count: 100_000_000,
        worker_count: 64,
        duration: Duration::from_secs(3600), // 1 hour
        ..Default::default()
    };

    let runner = StressTestRunner::new(config, db);
    runner.run().await
}
```

## Acceptance Criteria
- [ ] `StressTestRunner` supports configurable duration and worker count
- [ ] Concurrent transaction limiting via semaphore
- [ ] Mixed workload (create, delete, update, query, transaction)
- [ ] Real-time statistics collection
- [ ] Progress reporting during test
- [ ] Error and conflict tracking
- [ ] Rate limiting option
- [ ] Memory monitoring
- [ ] Support for 100M+ entity tests
- [ ] Chaos testing (random failures)
- [ ] Test result summary

## Dependencies
- Database implementation
- Transaction system

## Blocked By
- TICKET-18-013: Integration Test Suite

## Notes
- Stress tests should run in CI nightly
- Memory limits prevent OOM during tests
- Chaos testing finds edge cases
- 100M entity test validates scalability claims
