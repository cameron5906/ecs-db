# TICKET-18-012: Performance Benchmarks

## Summary
Implement YCSB-style performance benchmarks covering CRUD operations and query patterns. This provides standardized performance measurements for regression testing and optimization.

## Priority
High

## Estimated Effort
5 story points

## Technical Details

### YCSB Workloads

```rust
/// YCSB-style workload definitions
#[derive(Debug, Clone)]
pub enum YcsbWorkload {
    /// Workload A: Update heavy (50% read, 50% update)
    UpdateHeavy,

    /// Workload B: Read mostly (95% read, 5% update)
    ReadMostly,

    /// Workload C: Read only (100% read)
    ReadOnly,

    /// Workload D: Read latest (read recently inserted)
    ReadLatest,

    /// Workload E: Short ranges (95% scan, 5% insert)
    ShortRanges,

    /// Workload F: Read-modify-write
    ReadModifyWrite,

    /// Custom workload
    Custom {
        read_proportion: f64,
        update_proportion: f64,
        insert_proportion: f64,
        scan_proportion: f64,
        rmw_proportion: f64,
    },
}

impl YcsbWorkload {
    pub fn proportions(&self) -> WorkloadProportions {
        match self {
            YcsbWorkload::UpdateHeavy => WorkloadProportions {
                read: 0.50,
                update: 0.50,
                insert: 0.0,
                scan: 0.0,
                rmw: 0.0,
            },
            YcsbWorkload::ReadMostly => WorkloadProportions {
                read: 0.95,
                update: 0.05,
                insert: 0.0,
                scan: 0.0,
                rmw: 0.0,
            },
            YcsbWorkload::ReadOnly => WorkloadProportions {
                read: 1.0,
                update: 0.0,
                insert: 0.0,
                scan: 0.0,
                rmw: 0.0,
            },
            YcsbWorkload::ReadLatest => WorkloadProportions {
                read: 0.95,
                update: 0.0,
                insert: 0.05,
                scan: 0.0,
                rmw: 0.0,
            },
            YcsbWorkload::ShortRanges => WorkloadProportions {
                read: 0.0,
                update: 0.0,
                insert: 0.05,
                scan: 0.95,
                rmw: 0.0,
            },
            YcsbWorkload::ReadModifyWrite => WorkloadProportions {
                read: 0.50,
                update: 0.0,
                insert: 0.0,
                scan: 0.0,
                rmw: 0.50,
            },
            YcsbWorkload::Custom { read_proportion, update_proportion, insert_proportion, scan_proportion, rmw_proportion } => {
                WorkloadProportions {
                    read: *read_proportion,
                    update: *update_proportion,
                    insert: *insert_proportion,
                    scan: *scan_proportion,
                    rmw: *rmw_proportion,
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct WorkloadProportions {
    pub read: f64,
    pub update: f64,
    pub insert: f64,
    pub scan: f64,
    pub rmw: f64,
}
```

### Benchmark Configuration

```rust
#[derive(Debug, Clone)]
pub struct BenchmarkConfig {
    /// Number of records to load
    pub record_count: u64,

    /// Number of operations to perform
    pub operation_count: u64,

    /// Number of concurrent threads
    pub thread_count: usize,

    /// Workload to run
    pub workload: YcsbWorkload,

    /// Key distribution
    pub key_distribution: KeyDistribution,

    /// Record size in bytes
    pub record_size: usize,

    /// Number of fields per record
    pub field_count: usize,

    /// Scan length for range queries
    pub scan_length: usize,

    /// Warmup operations (not counted)
    pub warmup_operations: u64,

    /// Target operations per second (0 = unlimited)
    pub target_ops_per_second: u64,
}

impl Default for BenchmarkConfig {
    fn default() -> Self {
        Self {
            record_count: 1_000_000,
            operation_count: 1_000_000,
            thread_count: num_cpus::get(),
            workload: YcsbWorkload::UpdateHeavy,
            key_distribution: KeyDistribution::Zipfian { theta: 0.99 },
            record_size: 1000,
            field_count: 10,
            scan_length: 100,
            warmup_operations: 10_000,
            target_ops_per_second: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub enum KeyDistribution {
    /// Uniform random distribution
    Uniform,

    /// Zipfian (skewed) distribution
    Zipfian { theta: f64 },

    /// Latest (favor recently inserted)
    Latest,

    /// Sequential
    Sequential,
}
```

### Benchmark Runner

```rust
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Benchmark runner
pub struct BenchmarkRunner {
    config: BenchmarkConfig,
    database: Arc<Database>,
    stats: Arc<BenchmarkStats>,
}

#[derive(Default)]
pub struct BenchmarkStats {
    operations_completed: AtomicU64,
    reads_completed: AtomicU64,
    writes_completed: AtomicU64,
    errors: AtomicU64,

    read_latencies: parking_lot::Mutex<Vec<Duration>>,
    write_latencies: parking_lot::Mutex<Vec<Duration>>,
}

impl BenchmarkRunner {
    pub fn new(config: BenchmarkConfig, database: Arc<Database>) -> Self {
        Self {
            config,
            database,
            stats: Arc::new(BenchmarkStats::default()),
        }
    }

    /// Run the benchmark
    pub async fn run(&self) -> BenchmarkResult {
        // Phase 1: Load data
        tracing::info!("Loading {} records...", self.config.record_count);
        let load_start = Instant::now();
        self.load_data().await;
        let load_duration = load_start.elapsed();

        tracing::info!("Load completed in {:?}", load_duration);

        // Phase 2: Warmup
        if self.config.warmup_operations > 0 {
            tracing::info!("Running {} warmup operations...", self.config.warmup_operations);
            self.run_operations(self.config.warmup_operations).await;
            self.stats.reset();
        }

        // Phase 3: Run benchmark
        tracing::info!("Running {} operations with {} threads...",
            self.config.operation_count,
            self.config.thread_count
        );

        let run_start = Instant::now();
        self.run_operations(self.config.operation_count).await;
        let run_duration = run_start.elapsed();

        // Calculate results
        self.calculate_results(load_duration, run_duration)
    }

    async fn load_data(&self) {
        let ops_per_thread = self.config.record_count / self.config.thread_count as u64;

        let handles: Vec<_> = (0..self.config.thread_count).map(|thread_id| {
            let db = self.database.clone();
            let config = self.config.clone();
            let start_key = thread_id as u64 * ops_per_thread;

            tokio::spawn(async move {
                for i in 0..ops_per_thread {
                    let key = start_key + i;
                    let value = generate_record(config.record_size, config.field_count);

                    if let Err(e) = db.insert(key, value).await {
                        tracing::warn!("Insert failed: {}", e);
                    }
                }
            })
        }).collect();

        for handle in handles {
            handle.await.unwrap();
        }
    }

    async fn run_operations(&self, operation_count: u64) {
        let ops_per_thread = operation_count / self.config.thread_count as u64;
        let proportions = self.config.workload.proportions();

        let handles: Vec<_> = (0..self.config.thread_count).map(|_| {
            let db = self.database.clone();
            let stats = self.stats.clone();
            let config = self.config.clone();
            let proportions = proportions.clone();

            tokio::spawn(async move {
                let mut key_gen = create_key_generator(&config.key_distribution, config.record_count);

                for _ in 0..ops_per_thread {
                    let op = select_operation(&proportions);
                    let key = key_gen.next_key();

                    let start = Instant::now();
                    let result = match op {
                        Operation::Read => db.read(key).await,
                        Operation::Update => db.update(key, generate_record(config.record_size, config.field_count)).await,
                        Operation::Insert => db.insert(key, generate_record(config.record_size, config.field_count)).await,
                        Operation::Scan => db.scan(key, config.scan_length).await,
                        Operation::ReadModifyWrite => db.read_modify_write(key, |v| modify_record(v)).await,
                    };
                    let latency = start.elapsed();

                    match result {
                        Ok(_) => {
                            stats.operations_completed.fetch_add(1, Ordering::Relaxed);
                            match op {
                                Operation::Read | Operation::Scan => {
                                    stats.reads_completed.fetch_add(1, Ordering::Relaxed);
                                    stats.read_latencies.lock().push(latency);
                                }
                                _ => {
                                    stats.writes_completed.fetch_add(1, Ordering::Relaxed);
                                    stats.write_latencies.lock().push(latency);
                                }
                            }
                        }
                        Err(_) => {
                            stats.errors.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            })
        }).collect();

        for handle in handles {
            handle.await.unwrap();
        }
    }

    fn calculate_results(&self, load_duration: Duration, run_duration: Duration) -> BenchmarkResult {
        let read_latencies = self.stats.read_latencies.lock().clone();
        let write_latencies = self.stats.write_latencies.lock().clone();

        let ops_completed = self.stats.operations_completed.load(Ordering::Relaxed);
        let throughput = ops_completed as f64 / run_duration.as_secs_f64();

        BenchmarkResult {
            config: self.config.clone(),
            load_duration,
            run_duration,
            operations_completed: ops_completed,
            reads_completed: self.stats.reads_completed.load(Ordering::Relaxed),
            writes_completed: self.stats.writes_completed.load(Ordering::Relaxed),
            errors: self.stats.errors.load(Ordering::Relaxed),
            throughput_ops_per_sec: throughput,
            read_latency: LatencyStats::from_samples(&read_latencies),
            write_latency: LatencyStats::from_samples(&write_latencies),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BenchmarkResult {
    pub config: BenchmarkConfig,
    pub load_duration: Duration,
    pub run_duration: Duration,
    pub operations_completed: u64,
    pub reads_completed: u64,
    pub writes_completed: u64,
    pub errors: u64,
    pub throughput_ops_per_sec: f64,
    pub read_latency: LatencyStats,
    pub write_latency: LatencyStats,
}

#[derive(Debug, Clone, Default)]
pub struct LatencyStats {
    pub min: Duration,
    pub max: Duration,
    pub avg: Duration,
    pub p50: Duration,
    pub p95: Duration,
    pub p99: Duration,
    pub p999: Duration,
}

impl LatencyStats {
    pub fn from_samples(samples: &[Duration]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }

        let mut sorted = samples.to_vec();
        sorted.sort();

        let len = sorted.len();
        let sum: Duration = sorted.iter().sum();

        Self {
            min: sorted[0],
            max: sorted[len - 1],
            avg: sum / len as u32,
            p50: sorted[len / 2],
            p95: sorted[(len as f64 * 0.95) as usize],
            p99: sorted[(len as f64 * 0.99) as usize],
            p999: sorted[(len as f64 * 0.999).min((len - 1) as f64) as usize],
        }
    }
}

impl BenchmarkResult {
    pub fn print_report(&self) {
        println!("=== Benchmark Results ===");
        println!("Workload: {:?}", self.config.workload);
        println!("Records: {}", self.config.record_count);
        println!("Operations: {}", self.config.operation_count);
        println!("Threads: {}", self.config.thread_count);
        println!();
        println!("Load time: {:?}", self.load_duration);
        println!("Run time: {:?}", self.run_duration);
        println!("Throughput: {:.2} ops/sec", self.throughput_ops_per_sec);
        println!();
        println!("Read latency:");
        println!("  avg: {:?}, p50: {:?}, p99: {:?}", self.read_latency.avg, self.read_latency.p50, self.read_latency.p99);
        println!("Write latency:");
        println!("  avg: {:?}, p50: {:?}, p99: {:?}", self.write_latency.avg, self.write_latency.p50, self.write_latency.p99);
        println!();
        println!("Errors: {}", self.errors);
    }
}
```

### ECS-Specific Benchmarks

```rust
/// ECS-specific benchmark suite
pub struct EcsBenchmarkSuite {
    database: Arc<Database>,
}

impl EcsBenchmarkSuite {
    /// Benchmark entity creation throughput
    pub async fn bench_entity_creation(&self, count: u64) -> BenchmarkResult {
        let start = Instant::now();

        for _ in 0..count {
            let _ = self.database.create_entity().await;
        }

        let duration = start.elapsed();
        let throughput = count as f64 / duration.as_secs_f64();

        println!("Entity creation: {:.2} entities/sec", throughput);

        // Return simplified result
        todo!()
    }

    /// Benchmark component add/remove
    pub async fn bench_component_operations(&self, entity_count: u64, operations: u64) -> BenchmarkResult {
        // Create entities first
        let entities: Vec<_> = (0..entity_count)
            .map(|_| self.database.create_entity())
            .collect();

        let start = Instant::now();

        for i in 0..operations {
            let entity = entities[(i % entity_count) as usize];
            if i % 2 == 0 {
                let _ = self.database.add_component(entity, Position { x: 0.0, y: 0.0, z: 0.0 }).await;
            } else {
                let _ = self.database.remove_component::<Position>(entity).await;
            }
        }

        let duration = start.elapsed();
        let throughput = operations as f64 / duration.as_secs_f64();

        println!("Component ops: {:.2} ops/sec", throughput);

        todo!()
    }

    /// Benchmark archetype query
    pub async fn bench_archetype_query(&self, entity_count: u64, query_count: u64) -> BenchmarkResult {
        // Setup: create entities with components
        for _ in 0..entity_count {
            let entity = self.database.create_entity().await.unwrap();
            self.database.add_component(entity, Position::random()).await.unwrap();
            self.database.add_component(entity, Velocity::random()).await.unwrap();
        }

        let start = Instant::now();

        for _ in 0..query_count {
            let _results: Vec<_> = self.database
                .query::<(Position, Velocity)>()
                .collect()
                .await;
        }

        let duration = start.elapsed();
        let throughput = query_count as f64 / duration.as_secs_f64();

        println!("Archetype query: {:.2} queries/sec", throughput);

        todo!()
    }
}
```

## Acceptance Criteria
- [ ] YCSB workload A-F implementations
- [ ] Configurable record count, operation count, thread count
- [ ] Key distribution options (uniform, zipfian, latest)
- [ ] Latency histogram with percentiles (p50, p95, p99, p99.9)
- [ ] Throughput measurement (ops/sec)
- [ ] Load phase and run phase separation
- [ ] Warmup phase option
- [ ] ECS-specific benchmarks (entity creation, component ops, queries)
- [ ] JSON output for CI integration
- [ ] Comparison reports between runs
- [ ] Unit tests for benchmark utilities

## Dependencies
- Database implementation

## Blocked By
- None

## Notes
- YCSB provides standardized comparison with other databases
- Zipfian distribution simulates real-world hot spots
- Percentile latencies reveal tail behavior
- ECS benchmarks test game-specific patterns
