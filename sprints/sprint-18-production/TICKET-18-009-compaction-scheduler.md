# TICKET-18-009: Compaction Scheduler

## Summary
Implement a compaction scheduler with background threads and priority queue for managing compaction work. This ensures compaction happens without blocking foreground operations.

## Priority
High

## Estimated Effort
5 story points

## Technical Details

### Scheduler Architecture

```rust
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Mutex, Semaphore};
use priority_queue::PriorityQueue;

/// Compaction scheduler manages background compaction workers
pub struct CompactionScheduler {
    /// Compaction strategy (hybrid)
    compaction: Arc<Mutex<HybridCompaction>>,

    /// Task queue
    task_queue: Arc<Mutex<PriorityQueue<CompactionTaskId, TaskPriority>>>,

    /// Task registry
    tasks: Arc<Mutex<HashMap<CompactionTaskId, ScheduledTask>>>,

    /// Number of worker threads
    num_workers: usize,

    /// Semaphore for concurrent compaction limit
    concurrency_limit: Arc<Semaphore>,

    /// Configuration
    config: SchedulerConfig,

    /// Shutdown signal
    shutdown: Arc<tokio::sync::Notify>,

    /// Statistics
    stats: Arc<CompactionSchedulerStats>,
}

#[derive(Debug, Clone)]
pub struct SchedulerConfig {
    /// Maximum concurrent compactions
    pub max_concurrent: usize,

    /// Scheduling interval
    pub schedule_interval: Duration,

    /// Maximum compaction duration before warning
    pub max_compaction_duration: Duration,

    /// Enable rate limiting
    pub rate_limit_enabled: bool,

    /// Maximum bytes per second for compaction
    pub rate_limit_bytes_per_sec: u64,

    /// Minimum delay between compactions
    pub min_compaction_delay: Duration,

    /// Enable L0 prioritization
    pub prioritize_l0: bool,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            max_concurrent: num_cpus::get().max(2),
            schedule_interval: Duration::from_millis(100),
            max_compaction_duration: Duration::from_secs(300),
            rate_limit_enabled: false,
            rate_limit_bytes_per_sec: 100 * 1024 * 1024, // 100 MB/s
            min_compaction_delay: Duration::from_millis(10),
            prioritize_l0: true,
        }
    }
}

/// Unique task identifier
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CompactionTaskId(u64);

/// Task priority (higher = more urgent)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TaskPriority(u32);

impl TaskPriority {
    pub const L0_COMPACTION: TaskPriority = TaskPriority(100);
    pub const L1_COMPACTION: TaskPriority = TaskPriority(80);
    pub const L2_COMPACTION: TaskPriority = TaskPriority(60);
    pub const LEVELED_COMPACTION: TaskPriority = TaskPriority(40);
    pub const BACKGROUND_GC: TaskPriority = TaskPriority(20);
}

/// Scheduled compaction task
#[derive(Debug)]
pub struct ScheduledTask {
    pub id: CompactionTaskId,
    pub task: HybridCompactionTask,
    pub priority: TaskPriority,
    pub scheduled_at: Instant,
    pub started_at: Option<Instant>,
    pub state: TaskState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
}
```

### Scheduler Implementation

```rust
use std::sync::atomic::{AtomicU64, AtomicBool, Ordering};

impl CompactionScheduler {
    pub fn new(
        compaction: Arc<Mutex<HybridCompaction>>,
        config: SchedulerConfig,
    ) -> Self {
        let num_workers = config.max_concurrent;

        Self {
            compaction,
            task_queue: Arc::new(Mutex::new(PriorityQueue::new())),
            tasks: Arc::new(Mutex::new(HashMap::new())),
            num_workers,
            concurrency_limit: Arc::new(Semaphore::new(config.max_concurrent)),
            config,
            shutdown: Arc::new(tokio::sync::Notify::new()),
            stats: Arc::new(CompactionSchedulerStats::default()),
        }
    }

    /// Start the scheduler
    pub fn start(self: &Arc<Self>) -> Vec<tokio::task::JoinHandle<()>> {
        let mut handles = Vec::new();

        // Start task scanner
        let scheduler = Arc::clone(self);
        handles.push(tokio::spawn(async move {
            scheduler.task_scanner_loop().await;
        }));

        // Start workers
        for worker_id in 0..self.num_workers {
            let scheduler = Arc::clone(self);
            handles.push(tokio::spawn(async move {
                scheduler.worker_loop(worker_id).await;
            }));
        }

        handles
    }

    /// Task scanner loop - checks for new compaction work
    async fn task_scanner_loop(&self) {
        let mut interval = tokio::time::interval(self.config.schedule_interval);

        loop {
            tokio::select! {
                _ = interval.tick() => {
                    self.scan_for_tasks().await;
                }
                _ = self.shutdown.notified() => {
                    tracing::info!("Task scanner shutting down");
                    break;
                }
            }
        }
    }

    /// Scan for new compaction tasks
    async fn scan_for_tasks(&self) {
        let compaction = self.compaction.lock().await;
        let pending_tasks = compaction.get_pending_tasks();

        drop(compaction);

        for (task, priority) in pending_tasks {
            self.schedule_task(task, TaskPriority(priority)).await;
        }
    }

    /// Schedule a compaction task
    pub async fn schedule_task(&self, task: HybridCompactionTask, priority: TaskPriority) {
        let task_id = CompactionTaskId(self.stats.next_task_id());

        let scheduled = ScheduledTask {
            id: task_id,
            task,
            priority,
            scheduled_at: Instant::now(),
            started_at: None,
            state: TaskState::Pending,
        };

        let mut tasks = self.tasks.lock().await;
        let mut queue = self.task_queue.lock().await;

        tasks.insert(task_id, scheduled);
        queue.push(task_id, priority);

        self.stats.tasks_scheduled.fetch_add(1, Ordering::Relaxed);

        tracing::debug!("Scheduled compaction task {:?} with priority {:?}", task_id, priority);
    }

    /// Worker loop - executes compaction tasks
    async fn worker_loop(&self, worker_id: usize) {
        loop {
            // Wait for shutdown or task
            let task = tokio::select! {
                task = self.get_next_task() => task,
                _ = self.shutdown.notified() => {
                    tracing::info!("Worker {} shutting down", worker_id);
                    break;
                }
            };

            if let Some((task_id, task)) = task {
                // Acquire concurrency permit
                let _permit = self.concurrency_limit.acquire().await.unwrap();

                self.execute_task(worker_id, task_id, task).await;

                // Rate limiting delay
                if self.config.min_compaction_delay > Duration::ZERO {
                    tokio::time::sleep(self.config.min_compaction_delay).await;
                }
            }
        }
    }

    /// Get next task from queue
    async fn get_next_task(&self) -> Option<(CompactionTaskId, HybridCompactionTask)> {
        loop {
            let mut queue = self.task_queue.lock().await;

            if let Some((task_id, _)) = queue.pop() {
                let mut tasks = self.tasks.lock().await;

                if let Some(scheduled) = tasks.get_mut(&task_id) {
                    if scheduled.state == TaskState::Pending {
                        scheduled.state = TaskState::Running;
                        scheduled.started_at = Some(Instant::now());

                        return Some((task_id, scheduled.task.clone()));
                    }
                }
            } else {
                drop(queue);
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }

    /// Execute a compaction task
    async fn execute_task(
        &self,
        worker_id: usize,
        task_id: CompactionTaskId,
        task: HybridCompactionTask,
    ) {
        let start_time = Instant::now();

        tracing::info!("Worker {} executing task {:?}", worker_id, task_id);

        let result = {
            let mut compaction = self.compaction.lock().await;
            compaction.execute_compaction(task).await
        };

        let duration = start_time.elapsed();

        // Update task state
        let mut tasks = self.tasks.lock().await;
        if let Some(scheduled) = tasks.get_mut(&task_id) {
            match &result {
                Ok(result) => {
                    scheduled.state = TaskState::Completed;
                    self.stats.tasks_completed.fetch_add(1, Ordering::Relaxed);
                    self.stats.bytes_compacted.fetch_add(result.bytes_written, Ordering::Relaxed);

                    tracing::info!(
                        "Task {:?} completed in {:?}, {} bytes written",
                        task_id, duration, result.bytes_written
                    );
                }
                Err(e) => {
                    scheduled.state = TaskState::Failed;
                    self.stats.tasks_failed.fetch_add(1, Ordering::Relaxed);

                    tracing::error!("Task {:?} failed: {}", task_id, e);
                }
            }
        }

        if duration > self.config.max_compaction_duration {
            tracing::warn!(
                "Task {:?} took {:?}, exceeding threshold of {:?}",
                task_id, duration, self.config.max_compaction_duration
            );
        }
    }

    /// Cancel a pending task
    pub async fn cancel_task(&self, task_id: CompactionTaskId) -> bool {
        let mut tasks = self.tasks.lock().await;

        if let Some(scheduled) = tasks.get_mut(&task_id) {
            if scheduled.state == TaskState::Pending {
                scheduled.state = TaskState::Cancelled;
                self.stats.tasks_cancelled.fetch_add(1, Ordering::Relaxed);
                return true;
            }
        }

        false
    }

    /// Get scheduler statistics
    pub fn stats(&self) -> SchedulerStatsSnapshot {
        self.stats.snapshot()
    }

    /// Shutdown the scheduler
    pub async fn shutdown(&self) {
        tracing::info!("Shutting down compaction scheduler");
        self.shutdown.notify_waiters();
    }

    /// Force a specific compaction
    pub async fn force_compaction(&self, task: HybridCompactionTask) -> Result<CompactionResult, CompactionError> {
        let mut compaction = self.compaction.lock().await;
        compaction.execute_compaction(task).await
    }
}
```

### Statistics

```rust
/// Thread-safe scheduler statistics
pub struct CompactionSchedulerStats {
    task_id_counter: AtomicU64,
    tasks_scheduled: AtomicU64,
    tasks_completed: AtomicU64,
    tasks_failed: AtomicU64,
    tasks_cancelled: AtomicU64,
    bytes_compacted: AtomicU64,
    total_duration_ms: AtomicU64,
}

impl Default for CompactionSchedulerStats {
    fn default() -> Self {
        Self {
            task_id_counter: AtomicU64::new(0),
            tasks_scheduled: AtomicU64::new(0),
            tasks_completed: AtomicU64::new(0),
            tasks_failed: AtomicU64::new(0),
            tasks_cancelled: AtomicU64::new(0),
            bytes_compacted: AtomicU64::new(0),
            total_duration_ms: AtomicU64::new(0),
        }
    }
}

impl CompactionSchedulerStats {
    fn next_task_id(&self) -> u64 {
        self.task_id_counter.fetch_add(1, Ordering::SeqCst)
    }

    pub fn snapshot(&self) -> SchedulerStatsSnapshot {
        SchedulerStatsSnapshot {
            tasks_scheduled: self.tasks_scheduled.load(Ordering::Relaxed),
            tasks_completed: self.tasks_completed.load(Ordering::Relaxed),
            tasks_failed: self.tasks_failed.load(Ordering::Relaxed),
            tasks_cancelled: self.tasks_cancelled.load(Ordering::Relaxed),
            bytes_compacted: self.bytes_compacted.load(Ordering::Relaxed),
            avg_duration_ms: {
                let total = self.total_duration_ms.load(Ordering::Relaxed);
                let completed = self.tasks_completed.load(Ordering::Relaxed);
                if completed > 0 { total / completed } else { 0 }
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct SchedulerStatsSnapshot {
    pub tasks_scheduled: u64,
    pub tasks_completed: u64,
    pub tasks_failed: u64,
    pub tasks_cancelled: u64,
    pub bytes_compacted: u64,
    pub avg_duration_ms: u64,
}
```

### Rate Limiter

```rust
/// Rate limiter for compaction I/O
pub struct CompactionRateLimiter {
    bytes_per_second: u64,
    tokens: AtomicU64,
    last_refill: Mutex<Instant>,
}

impl CompactionRateLimiter {
    pub fn new(bytes_per_second: u64) -> Self {
        Self {
            bytes_per_second,
            tokens: AtomicU64::new(bytes_per_second),
            last_refill: Mutex::new(Instant::now()),
        }
    }

    /// Wait until bytes can be consumed
    pub async fn acquire(&self, bytes: u64) {
        loop {
            self.refill().await;

            let current = self.tokens.load(Ordering::Relaxed);
            if current >= bytes {
                if self.tokens.compare_exchange(
                    current,
                    current - bytes,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ).is_ok() {
                    return;
                }
            }

            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn refill(&self) {
        let mut last = self.last_refill.lock().await;
        let elapsed = last.elapsed();

        if elapsed >= Duration::from_millis(100) {
            let new_tokens = (elapsed.as_secs_f64() * self.bytes_per_second as f64) as u64;
            let current = self.tokens.load(Ordering::Relaxed);
            let new_value = (current + new_tokens).min(self.bytes_per_second * 2);
            self.tokens.store(new_value, Ordering::Relaxed);
            *last = Instant::now();
        }
    }
}
```

## Acceptance Criteria
- [ ] `CompactionScheduler` manages background compaction workers
- [ ] Priority queue for task scheduling
- [ ] Configurable number of concurrent compactions
- [ ] Task scanner periodically checks for work
- [ ] Workers execute tasks from queue
- [ ] Rate limiting for I/O throttling
- [ ] Task cancellation support
- [ ] Statistics tracking
- [ ] Graceful shutdown
- [ ] Integration with hybrid compaction
- [ ] Unit tests for scheduler behavior

## Dependencies
- TICKET-18-008: Hybrid Compaction

## Blocked By
- TICKET-18-008

## Notes
- Background threads prevent foreground blocking
- Priority ensures L0 compaction is timely
- Rate limiting prevents I/O saturation
- Graceful shutdown waits for running tasks
