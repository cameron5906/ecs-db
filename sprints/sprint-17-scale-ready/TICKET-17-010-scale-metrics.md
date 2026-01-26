# TICKET-17-010: Scale Metrics

## Summary
Implement comprehensive scale metrics including entity count, throughput, latency, cache hit ratio, and a `needs_scale_out()` function to determine when horizontal scaling is needed.

## Priority
Medium

## Estimated Effort
3 story points

## Technical Details

### Core Metrics Types

```rust
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use parking_lot::RwLock;

/// Comprehensive scale metrics for monitoring and scaling decisions
pub struct ScaleMetrics {
    /// Entity metrics
    entities: EntityMetrics,

    /// Throughput metrics
    throughput: ThroughputMetrics,

    /// Latency metrics
    latency: LatencyMetrics,

    /// Cache metrics
    cache: CacheMetrics,

    /// Resource metrics
    resources: ResourceMetrics,

    /// Partition metrics
    partitions: PartitionMetrics,

    /// Configuration for scaling thresholds
    config: ScaleConfig,
}

/// Entity count metrics
pub struct EntityMetrics {
    /// Total entity count
    total_entities: AtomicU64,

    /// Entities created since start
    entities_created: AtomicU64,

    /// Entities deleted since start
    entities_deleted: AtomicU64,

    /// Peak entity count
    peak_entities: AtomicU64,

    /// Entity count per archetype
    archetype_counts: RwLock<HashMap<ArchetypeId, u64>>,
}

impl EntityMetrics {
    pub fn new() -> Self {
        Self {
            total_entities: AtomicU64::new(0),
            entities_created: AtomicU64::new(0),
            entities_deleted: AtomicU64::new(0),
            peak_entities: AtomicU64::new(0),
            archetype_counts: RwLock::new(HashMap::new()),
        }
    }

    pub fn record_create(&self, archetype_id: ArchetypeId) {
        let new_count = self.total_entities.fetch_add(1, Ordering::Relaxed) + 1;
        self.entities_created.fetch_add(1, Ordering::Relaxed);

        // Update peak
        loop {
            let peak = self.peak_entities.load(Ordering::Relaxed);
            if new_count <= peak {
                break;
            }
            if self.peak_entities.compare_exchange(
                peak, new_count, Ordering::Relaxed, Ordering::Relaxed
            ).is_ok() {
                break;
            }
        }

        // Update archetype count
        let mut counts = self.archetype_counts.write();
        *counts.entry(archetype_id).or_insert(0) += 1;
    }

    pub fn record_delete(&self, archetype_id: ArchetypeId) {
        self.total_entities.fetch_sub(1, Ordering::Relaxed);
        self.entities_deleted.fetch_add(1, Ordering::Relaxed);

        let mut counts = self.archetype_counts.write();
        if let Some(count) = counts.get_mut(&archetype_id) {
            *count = count.saturating_sub(1);
        }
    }

    pub fn total(&self) -> u64 {
        self.total_entities.load(Ordering::Relaxed)
    }

    pub fn peak(&self) -> u64 {
        self.peak_entities.load(Ordering::Relaxed)
    }
}
```

### Throughput Metrics

```rust
/// Throughput tracking with sliding window
pub struct ThroughputMetrics {
    /// Operations per window
    operations: [AtomicU64; 60],

    /// Current window index
    current_window: AtomicUsize,

    /// Window duration
    window_duration: Duration,

    /// Last window rotation time
    last_rotation: RwLock<Instant>,

    /// Operation breakdown
    reads: AtomicU64,
    writes: AtomicU64,
    queries: AtomicU64,
}

impl ThroughputMetrics {
    pub fn new() -> Self {
        Self {
            operations: std::array::from_fn(|_| AtomicU64::new(0)),
            current_window: AtomicUsize::new(0),
            window_duration: Duration::from_secs(1),
            last_rotation: RwLock::new(Instant::now()),
            reads: AtomicU64::new(0),
            writes: AtomicU64::new(0),
            queries: AtomicU64::new(0),
        }
    }

    pub fn record_read(&self) {
        self.maybe_rotate_window();
        let idx = self.current_window.load(Ordering::Relaxed) % 60;
        self.operations[idx].fetch_add(1, Ordering::Relaxed);
        self.reads.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_write(&self) {
        self.maybe_rotate_window();
        let idx = self.current_window.load(Ordering::Relaxed) % 60;
        self.operations[idx].fetch_add(1, Ordering::Relaxed);
        self.writes.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_query(&self) {
        self.maybe_rotate_window();
        let idx = self.current_window.load(Ordering::Relaxed) % 60;
        self.operations[idx].fetch_add(1, Ordering::Relaxed);
        self.queries.fetch_add(1, Ordering::Relaxed);
    }

    fn maybe_rotate_window(&self) {
        let mut last = self.last_rotation.write();
        if last.elapsed() >= self.window_duration {
            let idx = self.current_window.fetch_add(1, Ordering::Relaxed);
            let next_idx = (idx + 1) % 60;
            self.operations[next_idx].store(0, Ordering::Relaxed);
            *last = Instant::now();
        }
    }

    /// Get operations per second (average over last minute)
    pub fn ops_per_second(&self) -> f64 {
        let total: u64 = self.operations.iter()
            .map(|a| a.load(Ordering::Relaxed))
            .sum();
        total as f64 / 60.0
    }

    /// Get peak operations in any 1-second window
    pub fn peak_ops_per_second(&self) -> u64 {
        self.operations.iter()
            .map(|a| a.load(Ordering::Relaxed))
            .max()
            .unwrap_or(0)
    }
}
```

### Latency Metrics

```rust
/// Latency tracking with histograms
pub struct LatencyMetrics {
    /// Histogram buckets (microseconds)
    /// [<100, <500, <1000, <5000, <10000, <50000, <100000, >=100000]
    read_histogram: [AtomicU64; 8],
    write_histogram: [AtomicU64; 8],
    query_histogram: [AtomicU64; 8],

    /// Running statistics
    read_total_us: AtomicU64,
    read_count: AtomicU64,
    write_total_us: AtomicU64,
    write_count: AtomicU64,
    query_total_us: AtomicU64,
    query_count: AtomicU64,

    /// Max latencies
    read_max_us: AtomicU64,
    write_max_us: AtomicU64,
    query_max_us: AtomicU64,
}

impl LatencyMetrics {
    const BUCKET_BOUNDS: [u64; 7] = [100, 500, 1000, 5000, 10000, 50000, 100000];

    pub fn new() -> Self {
        Self {
            read_histogram: std::array::from_fn(|_| AtomicU64::new(0)),
            write_histogram: std::array::from_fn(|_| AtomicU64::new(0)),
            query_histogram: std::array::from_fn(|_| AtomicU64::new(0)),
            read_total_us: AtomicU64::new(0),
            read_count: AtomicU64::new(0),
            write_total_us: AtomicU64::new(0),
            write_count: AtomicU64::new(0),
            query_total_us: AtomicU64::new(0),
            query_count: AtomicU64::new(0),
            read_max_us: AtomicU64::new(0),
            write_max_us: AtomicU64::new(0),
            query_max_us: AtomicU64::new(0),
        }
    }

    fn bucket_index(latency_us: u64) -> usize {
        for (i, &bound) in Self::BUCKET_BOUNDS.iter().enumerate() {
            if latency_us < bound {
                return i;
            }
        }
        7 // >= 100ms
    }

    fn update_max(current: &AtomicU64, new_value: u64) {
        loop {
            let max = current.load(Ordering::Relaxed);
            if new_value <= max {
                break;
            }
            if current.compare_exchange(
                max, new_value, Ordering::Relaxed, Ordering::Relaxed
            ).is_ok() {
                break;
            }
        }
    }

    pub fn record_read(&self, latency: Duration) {
        let us = latency.as_micros() as u64;
        self.read_histogram[Self::bucket_index(us)].fetch_add(1, Ordering::Relaxed);
        self.read_total_us.fetch_add(us, Ordering::Relaxed);
        self.read_count.fetch_add(1, Ordering::Relaxed);
        Self::update_max(&self.read_max_us, us);
    }

    pub fn record_write(&self, latency: Duration) {
        let us = latency.as_micros() as u64;
        self.write_histogram[Self::bucket_index(us)].fetch_add(1, Ordering::Relaxed);
        self.write_total_us.fetch_add(us, Ordering::Relaxed);
        self.write_count.fetch_add(1, Ordering::Relaxed);
        Self::update_max(&self.write_max_us, us);
    }

    pub fn record_query(&self, latency: Duration) {
        let us = latency.as_micros() as u64;
        self.query_histogram[Self::bucket_index(us)].fetch_add(1, Ordering::Relaxed);
        self.query_total_us.fetch_add(us, Ordering::Relaxed);
        self.query_count.fetch_add(1, Ordering::Relaxed);
        Self::update_max(&self.query_max_us, us);
    }

    pub fn avg_read_latency(&self) -> Duration {
        let count = self.read_count.load(Ordering::Relaxed);
        if count == 0 {
            return Duration::ZERO;
        }
        Duration::from_micros(self.read_total_us.load(Ordering::Relaxed) / count)
    }

    pub fn avg_write_latency(&self) -> Duration {
        let count = self.write_count.load(Ordering::Relaxed);
        if count == 0 {
            return Duration::ZERO;
        }
        Duration::from_micros(self.write_total_us.load(Ordering::Relaxed) / count)
    }

    /// Get p99 latency estimate from histogram
    pub fn p99_read_latency(&self) -> Duration {
        self.percentile_from_histogram(&self.read_histogram, 0.99)
    }

    fn percentile_from_histogram(&self, histogram: &[AtomicU64; 8], percentile: f64) -> Duration {
        let total: u64 = histogram.iter()
            .map(|a| a.load(Ordering::Relaxed))
            .sum();

        if total == 0 {
            return Duration::ZERO;
        }

        let target = (total as f64 * percentile) as u64;
        let mut cumulative = 0u64;

        for (i, count) in histogram.iter().enumerate() {
            cumulative += count.load(Ordering::Relaxed);
            if cumulative >= target {
                let bound = if i < Self::BUCKET_BOUNDS.len() {
                    Self::BUCKET_BOUNDS[i]
                } else {
                    100000
                };
                return Duration::from_micros(bound);
            }
        }

        Duration::from_micros(100000)
    }
}
```

### Cache Metrics

```rust
/// Cache hit/miss tracking
pub struct CacheMetrics {
    hits: AtomicU64,
    misses: AtomicU64,
    evictions: AtomicU64,
    bytes_cached: AtomicU64,
    bytes_evicted: AtomicU64,
}

impl CacheMetrics {
    pub fn new() -> Self {
        Self {
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
            bytes_cached: AtomicU64::new(0),
            bytes_evicted: AtomicU64::new(0),
        }
    }

    pub fn record_hit(&self) {
        self.hits.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_miss(&self) {
        self.misses.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_cache(&self, bytes: u64) {
        self.bytes_cached.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn record_eviction(&self, bytes: u64) {
        self.evictions.fetch_add(1, Ordering::Relaxed);
        self.bytes_evicted.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Get hit ratio (0.0 to 1.0)
    pub fn hit_ratio(&self) -> f64 {
        let hits = self.hits.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);
        let total = hits + misses;

        if total == 0 {
            return 1.0; // No operations = perfect cache
        }

        hits as f64 / total as f64
    }
}
```

### Resource and Partition Metrics

```rust
/// System resource metrics
pub struct ResourceMetrics {
    memory_used_bytes: AtomicU64,
    memory_limit_bytes: AtomicU64,
    disk_used_bytes: AtomicU64,
    disk_limit_bytes: AtomicU64,
    cpu_usage_percent: AtomicU64, // Stored as percent * 100
}

/// Per-partition metrics
pub struct PartitionMetrics {
    partition_sizes: RwLock<HashMap<PartitionId, u64>>,
    partition_entity_counts: RwLock<HashMap<PartitionId, u64>>,
    hot_partitions: RwLock<Vec<PartitionId>>,
}
```

### Scale Decision Logic

```rust
/// Configuration for scaling thresholds
#[derive(Debug, Clone)]
pub struct ScaleConfig {
    /// Entity count threshold for scale-out
    pub entity_threshold: u64,

    /// Throughput threshold (ops/sec) for scale-out
    pub throughput_threshold: u64,

    /// Latency threshold (p99) for scale-out
    pub latency_threshold: Duration,

    /// Cache hit ratio threshold (scale out if below)
    pub hit_ratio_threshold: f64,

    /// Memory usage threshold (0.0-1.0)
    pub memory_threshold: f64,

    /// Partition size threshold (bytes)
    pub partition_size_threshold: u64,
}

impl Default for ScaleConfig {
    fn default() -> Self {
        Self {
            entity_threshold: 10_000_000,      // 10M entities
            throughput_threshold: 100_000,      // 100K ops/sec
            latency_threshold: Duration::from_millis(50), // 50ms p99
            hit_ratio_threshold: 0.8,           // 80% cache hit ratio
            memory_threshold: 0.85,             // 85% memory usage
            partition_size_threshold: 1024 * 1024 * 1024, // 1GB per partition
        }
    }
}

impl ScaleMetrics {
    pub fn new(config: ScaleConfig) -> Self {
        Self {
            entities: EntityMetrics::new(),
            throughput: ThroughputMetrics::new(),
            latency: LatencyMetrics::new(),
            cache: CacheMetrics::new(),
            resources: ResourceMetrics::new(),
            partitions: PartitionMetrics::new(),
            config,
        }
    }

    /// Determine if scale-out is needed
    pub fn needs_scale_out(&self) -> ScaleDecision {
        let mut reasons = Vec::new();

        // Check entity count
        if self.entities.total() > self.config.entity_threshold {
            reasons.push(ScaleReason::EntityCount {
                current: self.entities.total(),
                threshold: self.config.entity_threshold,
            });
        }

        // Check throughput
        let ops = self.throughput.ops_per_second() as u64;
        if ops > self.config.throughput_threshold {
            reasons.push(ScaleReason::Throughput {
                current: ops,
                threshold: self.config.throughput_threshold,
            });
        }

        // Check latency
        let p99 = self.latency.p99_read_latency();
        if p99 > self.config.latency_threshold {
            reasons.push(ScaleReason::Latency {
                current: p99,
                threshold: self.config.latency_threshold,
            });
        }

        // Check cache hit ratio
        let hit_ratio = self.cache.hit_ratio();
        if hit_ratio < self.config.hit_ratio_threshold {
            reasons.push(ScaleReason::CacheHitRatio {
                current: hit_ratio,
                threshold: self.config.hit_ratio_threshold,
            });
        }

        // Check memory usage
        let memory_usage = self.resources.memory_usage();
        if memory_usage > self.config.memory_threshold {
            reasons.push(ScaleReason::MemoryPressure {
                current: memory_usage,
                threshold: self.config.memory_threshold,
            });
        }

        if reasons.is_empty() {
            ScaleDecision::NoScaleNeeded
        } else {
            ScaleDecision::ScaleOut { reasons }
        }
    }

    /// Get comprehensive metrics snapshot
    pub fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            entity_count: self.entities.total(),
            peak_entities: self.entities.peak(),
            ops_per_second: self.throughput.ops_per_second(),
            peak_ops: self.throughput.peak_ops_per_second(),
            avg_read_latency: self.latency.avg_read_latency(),
            avg_write_latency: self.latency.avg_write_latency(),
            p99_read_latency: self.latency.p99_read_latency(),
            cache_hit_ratio: self.cache.hit_ratio(),
            memory_usage: self.resources.memory_usage(),
            disk_usage: self.resources.disk_usage(),
            scale_decision: self.needs_scale_out(),
        }
    }
}

/// Result of scale-out decision
#[derive(Debug, Clone)]
pub enum ScaleDecision {
    NoScaleNeeded,
    ScaleOut { reasons: Vec<ScaleReason> },
}

#[derive(Debug, Clone)]
pub enum ScaleReason {
    EntityCount { current: u64, threshold: u64 },
    Throughput { current: u64, threshold: u64 },
    Latency { current: Duration, threshold: Duration },
    CacheHitRatio { current: f64, threshold: f64 },
    MemoryPressure { current: f64, threshold: f64 },
    PartitionSize { partition: PartitionId, current: u64, threshold: u64 },
}

#[derive(Debug, Clone)]
pub struct MetricsSnapshot {
    pub entity_count: u64,
    pub peak_entities: u64,
    pub ops_per_second: f64,
    pub peak_ops: u64,
    pub avg_read_latency: Duration,
    pub avg_write_latency: Duration,
    pub p99_read_latency: Duration,
    pub cache_hit_ratio: f64,
    pub memory_usage: f64,
    pub disk_usage: f64,
    pub scale_decision: ScaleDecision,
}
```

## Acceptance Criteria
- [ ] Entity metrics track total, created, deleted, and peak counts
- [ ] Throughput metrics use sliding window for ops/second
- [ ] Latency metrics include histograms and percentile calculations
- [ ] Cache metrics track hit/miss ratio
- [ ] Resource metrics track memory and disk usage
- [ ] Partition metrics track per-partition statistics
- [ ] `needs_scale_out()` evaluates all thresholds
- [ ] `ScaleDecision` provides detailed reasons for scaling
- [ ] `MetricsSnapshot` provides complete metrics view
- [ ] All metrics are thread-safe (atomic operations)
- [ ] Unit tests for all metric calculations

## Dependencies
- TICKET-17-001: PartitionMap Structure

## Blocked By
- None

## Notes
- Metrics use atomic operations for lock-free updates
- Sliding window provides accurate recent throughput
- Histogram-based percentiles are approximations but efficient
- Scale decision logic can be extended with custom thresholds
