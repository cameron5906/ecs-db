# TICKET-05-008: Buffer Pool Statistics

## Summary
Implement comprehensive statistics collection for buffer pool monitoring including hit ratio, eviction counts, dirty page tracking, and performance metrics.

## Priority
**High** - Essential for monitoring and tuning

## Estimated Effort
**3 Story Points** (1-2 days)

## Dependencies
- TICKET-05-004 (Buffer Pool Manager)
- TICKET-05-005 (Clock-Sweep Eviction)

## Description

Buffer pool statistics are essential for:
- Monitoring system health
- Tuning buffer pool size
- Identifying performance bottlenecks
- Capacity planning

This ticket implements a comprehensive statistics collection system that tracks:
- Cache hit/miss ratios
- Eviction counts (clean vs dirty)
- Page access patterns
- Frame utilization
- I/O latency histograms

### Key Metrics

| Metric | Description | Target |
|--------|-------------|--------|
| Hit Ratio | Cache hits / total accesses | >90% |
| Dirty Ratio | Dirty pages / used pages | <30% |
| Eviction Rate | Evictions / second | Stable |
| Pin Wait Time | Time waiting for pin | <1ms p99 |

## Technical Specification

### File Location
`ecsdb-storage/src/buffer/stats.rs`

### Data Structures

```rust
use std::sync::atomic::{AtomicU64, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use parking_lot::RwLock;

/// Comprehensive buffer pool statistics
pub struct BufferPoolStatistics {
    /// Core counters
    counters: StatCounters,
    /// Latency histograms
    latencies: LatencyStats,
    /// Time-series data for trending
    history: RwLock<StatsHistory>,
    /// Start time for rate calculations
    start_time: Instant,
}

/// Atomic counters for core metrics
pub struct StatCounters {
    /// Total page fetch requests
    pub fetches: AtomicU64,
    /// Cache hits (page found in buffer pool)
    pub hits: AtomicU64,
    /// Cache misses (page loaded from disk)
    pub misses: AtomicU64,
    /// Clean page evictions
    pub evictions_clean: AtomicU64,
    /// Dirty page evictions (required write)
    pub evictions_dirty: AtomicU64,
    /// Page flushes (explicit or checkpoint)
    pub flushes: AtomicU64,
    /// New page allocations
    pub allocations: AtomicU64,
    /// Page deallocations
    pub deallocations: AtomicU64,
    /// Pin operations
    pub pins: AtomicU64,
    /// Unpin operations
    pub unpins: AtomicU64,
    /// Pin waits (contention)
    pub pin_waits: AtomicU64,
    /// Bytes read from disk
    pub bytes_read: AtomicU64,
    /// Bytes written to disk
    pub bytes_written: AtomicU64,
}

impl StatCounters {
    pub fn new() -> Self {
        Self {
            fetches: AtomicU64::new(0),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            evictions_clean: AtomicU64::new(0),
            evictions_dirty: AtomicU64::new(0),
            flushes: AtomicU64::new(0),
            allocations: AtomicU64::new(0),
            deallocations: AtomicU64::new(0),
            pins: AtomicU64::new(0),
            unpins: AtomicU64::new(0),
            pin_waits: AtomicU64::new(0),
            bytes_read: AtomicU64::new(0),
            bytes_written: AtomicU64::new(0),
        }
    }

    pub fn record_hit(&self) {
        self.fetches.fetch_add(1, Ordering::Relaxed);
        self.hits.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_miss(&self) {
        self.fetches.fetch_add(1, Ordering::Relaxed);
        self.misses.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_eviction(&self, dirty: bool) {
        if dirty {
            self.evictions_dirty.fetch_add(1, Ordering::Relaxed);
        } else {
            self.evictions_clean.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn record_flush(&self) {
        self.flushes.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_allocation(&self) {
        self.allocations.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_deallocation(&self) {
        self.deallocations.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_pin(&self) {
        self.pins.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_unpin(&self) {
        self.unpins.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_pin_wait(&self) {
        self.pin_waits.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_read(&self, bytes: u64) {
        self.bytes_read.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn record_write(&self, bytes: u64) {
        self.bytes_written.fetch_add(bytes, Ordering::Relaxed);
    }
}

impl Default for StatCounters {
    fn default() -> Self {
        Self::new()
    }
}

/// Latency histogram using HDR histogram approach
pub struct LatencyStats {
    /// Fetch latency buckets (microseconds)
    fetch_latencies: LatencyHistogram,
    /// Eviction latency buckets
    eviction_latencies: LatencyHistogram,
    /// Flush latency buckets
    flush_latencies: LatencyHistogram,
}

impl LatencyStats {
    pub fn new() -> Self {
        Self {
            fetch_latencies: LatencyHistogram::new(),
            eviction_latencies: LatencyHistogram::new(),
            flush_latencies: LatencyHistogram::new(),
        }
    }

    pub fn record_fetch(&self, latency: Duration) {
        self.fetch_latencies.record(latency);
    }

    pub fn record_eviction(&self, latency: Duration) {
        self.eviction_latencies.record(latency);
    }

    pub fn record_flush(&self, latency: Duration) {
        self.flush_latencies.record(latency);
    }
}

impl Default for LatencyStats {
    fn default() -> Self {
        Self::new()
    }
}

/// Simple histogram for latency tracking
pub struct LatencyHistogram {
    /// Bucket boundaries in microseconds: [0-10), [10-100), [100-1000), [1000-10000), [10000+)
    buckets: [AtomicU64; 6],
    /// Total count
    count: AtomicU64,
    /// Sum of all values (for average)
    sum_us: AtomicU64,
    /// Maximum observed value
    max_us: AtomicU64,
}

impl LatencyHistogram {
    const BUCKET_BOUNDS: [u64; 5] = [10, 100, 1000, 10000, 100000];

    pub fn new() -> Self {
        Self {
            buckets: Default::default(),
            count: AtomicU64::new(0),
            sum_us: AtomicU64::new(0),
            max_us: AtomicU64::new(0),
        }
    }

    pub fn record(&self, latency: Duration) {
        let us = latency.as_micros() as u64;

        // Find bucket
        let bucket = Self::BUCKET_BOUNDS
            .iter()
            .position(|&bound| us < bound)
            .unwrap_or(5);

        self.buckets[bucket].fetch_add(1, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
        self.sum_us.fetch_add(us, Ordering::Relaxed);

        // Update max (relaxed is fine, we don't need perfect accuracy)
        let mut current_max = self.max_us.load(Ordering::Relaxed);
        while us > current_max {
            match self.max_us.compare_exchange_weak(
                current_max,
                us,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => current_max = actual,
            }
        }
    }

    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    pub fn average_us(&self) -> f64 {
        let count = self.count.load(Ordering::Relaxed);
        if count == 0 {
            return 0.0;
        }
        self.sum_us.load(Ordering::Relaxed) as f64 / count as f64
    }

    pub fn max_us(&self) -> u64 {
        self.max_us.load(Ordering::Relaxed)
    }

    /// Estimate percentile (approximate)
    pub fn percentile(&self, p: f64) -> u64 {
        let total = self.count.load(Ordering::Relaxed);
        if total == 0 {
            return 0;
        }

        let target = (total as f64 * p / 100.0) as u64;
        let mut cumulative = 0u64;

        for (i, bucket) in self.buckets.iter().enumerate() {
            cumulative += bucket.load(Ordering::Relaxed);
            if cumulative >= target {
                // Return the upper bound of this bucket
                return if i < 5 {
                    Self::BUCKET_BOUNDS[i]
                } else {
                    self.max_us.load(Ordering::Relaxed)
                };
            }
        }

        self.max_us.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> LatencySnapshot {
        LatencySnapshot {
            count: self.count(),
            average_us: self.average_us(),
            max_us: self.max_us(),
            p50_us: self.percentile(50.0),
            p90_us: self.percentile(90.0),
            p99_us: self.percentile(99.0),
        }
    }
}

impl Default for LatencyHistogram {
    fn default() -> Self {
        Self::new()
    }
}

/// Snapshot of latency statistics
#[derive(Debug, Clone)]
pub struct LatencySnapshot {
    pub count: u64,
    pub average_us: f64,
    pub max_us: u64,
    pub p50_us: u64,
    pub p90_us: u64,
    pub p99_us: u64,
}

/// Historical statistics for trending
pub struct StatsHistory {
    /// Samples collected over time
    samples: Vec<StatsSample>,
    /// Maximum samples to keep
    max_samples: usize,
    /// Sample interval
    interval: Duration,
    /// Last sample time
    last_sample: Instant,
}

impl StatsHistory {
    pub fn new(max_samples: usize, interval: Duration) -> Self {
        Self {
            samples: Vec::with_capacity(max_samples),
            max_samples,
            interval,
            last_sample: Instant::now(),
        }
    }

    pub fn should_sample(&self) -> bool {
        self.last_sample.elapsed() >= self.interval
    }

    pub fn add_sample(&mut self, sample: StatsSample) {
        if self.samples.len() >= self.max_samples {
            self.samples.remove(0);
        }
        self.samples.push(sample);
        self.last_sample = Instant::now();
    }

    pub fn samples(&self) -> &[StatsSample] {
        &self.samples
    }

    /// Calculate trend (positive = increasing, negative = decreasing)
    pub fn hit_ratio_trend(&self) -> f64 {
        if self.samples.len() < 2 {
            return 0.0;
        }

        let n = self.samples.len();
        let recent = &self.samples[n - 1];
        let old = &self.samples[0];

        recent.hit_ratio - old.hit_ratio
    }
}

impl Default for StatsHistory {
    fn default() -> Self {
        Self::new(60, Duration::from_secs(60)) // 1 hour of minute samples
    }
}

/// A single statistics sample
#[derive(Debug, Clone)]
pub struct StatsSample {
    pub timestamp: Instant,
    pub hit_ratio: f64,
    pub used_frames: usize,
    pub dirty_frames: usize,
    pub eviction_rate: f64,
}

impl BufferPoolStatistics {
    pub fn new() -> Self {
        Self {
            counters: StatCounters::new(),
            latencies: LatencyStats::new(),
            history: RwLock::new(StatsHistory::default()),
            start_time: Instant::now(),
        }
    }

    /// Get reference to counters for recording
    pub fn counters(&self) -> &StatCounters {
        &self.counters
    }

    /// Get reference to latency stats for recording
    pub fn latencies(&self) -> &LatencyStats {
        &self.latencies
    }

    /// Calculate current hit ratio
    pub fn hit_ratio(&self) -> f64 {
        let hits = self.counters.hits.load(Ordering::Relaxed);
        let fetches = self.counters.fetches.load(Ordering::Relaxed);

        if fetches == 0 {
            return 1.0; // No fetches yet, assume perfect
        }

        hits as f64 / fetches as f64
    }

    /// Calculate eviction rate (evictions per second)
    pub fn eviction_rate(&self) -> f64 {
        let total_evictions = self.counters.evictions_clean.load(Ordering::Relaxed)
            + self.counters.evictions_dirty.load(Ordering::Relaxed);
        let elapsed = self.start_time.elapsed().as_secs_f64();

        if elapsed == 0.0 {
            return 0.0;
        }

        total_evictions as f64 / elapsed
    }

    /// Calculate dirty eviction ratio
    pub fn dirty_eviction_ratio(&self) -> f64 {
        let dirty = self.counters.evictions_dirty.load(Ordering::Relaxed);
        let clean = self.counters.evictions_clean.load(Ordering::Relaxed);
        let total = dirty + clean;

        if total == 0 {
            return 0.0;
        }

        dirty as f64 / total as f64
    }

    /// Add a sample to history if interval has passed
    pub fn maybe_sample(&self, used_frames: usize, dirty_frames: usize) {
        let mut history = self.history.write();

        if history.should_sample() {
            let sample = StatsSample {
                timestamp: Instant::now(),
                hit_ratio: self.hit_ratio(),
                used_frames,
                dirty_frames,
                eviction_rate: self.eviction_rate(),
            };
            history.add_sample(sample);
        }
    }

    /// Create a full statistics snapshot
    pub fn snapshot(&self, total_frames: usize, used_frames: usize, dirty_frames: usize) -> StatsSnapshot {
        let counters = CountersSnapshot {
            fetches: self.counters.fetches.load(Ordering::Relaxed),
            hits: self.counters.hits.load(Ordering::Relaxed),
            misses: self.counters.misses.load(Ordering::Relaxed),
            evictions_clean: self.counters.evictions_clean.load(Ordering::Relaxed),
            evictions_dirty: self.counters.evictions_dirty.load(Ordering::Relaxed),
            flushes: self.counters.flushes.load(Ordering::Relaxed),
            allocations: self.counters.allocations.load(Ordering::Relaxed),
            deallocations: self.counters.deallocations.load(Ordering::Relaxed),
            pins: self.counters.pins.load(Ordering::Relaxed),
            unpins: self.counters.unpins.load(Ordering::Relaxed),
            pin_waits: self.counters.pin_waits.load(Ordering::Relaxed),
            bytes_read: self.counters.bytes_read.load(Ordering::Relaxed),
            bytes_written: self.counters.bytes_written.load(Ordering::Relaxed),
        };

        let latencies = LatenciesSnapshot {
            fetch: self.latencies.fetch_latencies.snapshot(),
            eviction: self.latencies.eviction_latencies.snapshot(),
            flush: self.latencies.flush_latencies.snapshot(),
        };

        StatsSnapshot {
            timestamp: Instant::now(),
            uptime: self.start_time.elapsed(),
            total_frames,
            used_frames,
            free_frames: total_frames - used_frames,
            dirty_frames,
            hit_ratio: self.hit_ratio(),
            dirty_ratio: if used_frames > 0 { dirty_frames as f64 / used_frames as f64 } else { 0.0 },
            eviction_rate: self.eviction_rate(),
            dirty_eviction_ratio: self.dirty_eviction_ratio(),
            counters,
            latencies,
        }
    }

    /// Reset all statistics
    pub fn reset(&self) {
        self.counters.fetches.store(0, Ordering::Relaxed);
        self.counters.hits.store(0, Ordering::Relaxed);
        self.counters.misses.store(0, Ordering::Relaxed);
        self.counters.evictions_clean.store(0, Ordering::Relaxed);
        self.counters.evictions_dirty.store(0, Ordering::Relaxed);
        self.counters.flushes.store(0, Ordering::Relaxed);
        self.counters.allocations.store(0, Ordering::Relaxed);
        self.counters.deallocations.store(0, Ordering::Relaxed);
        self.counters.pins.store(0, Ordering::Relaxed);
        self.counters.unpins.store(0, Ordering::Relaxed);
        self.counters.pin_waits.store(0, Ordering::Relaxed);
        self.counters.bytes_read.store(0, Ordering::Relaxed);
        self.counters.bytes_written.store(0, Ordering::Relaxed);
    }
}

impl Default for BufferPoolStatistics {
    fn default() -> Self {
        Self::new()
    }
}

/// Complete statistics snapshot
#[derive(Debug, Clone)]
pub struct StatsSnapshot {
    pub timestamp: Instant,
    pub uptime: Duration,
    pub total_frames: usize,
    pub used_frames: usize,
    pub free_frames: usize,
    pub dirty_frames: usize,
    pub hit_ratio: f64,
    pub dirty_ratio: f64,
    pub eviction_rate: f64,
    pub dirty_eviction_ratio: f64,
    pub counters: CountersSnapshot,
    pub latencies: LatenciesSnapshot,
}

/// Snapshot of counter values
#[derive(Debug, Clone)]
pub struct CountersSnapshot {
    pub fetches: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions_clean: u64,
    pub evictions_dirty: u64,
    pub flushes: u64,
    pub allocations: u64,
    pub deallocations: u64,
    pub pins: u64,
    pub unpins: u64,
    pub pin_waits: u64,
    pub bytes_read: u64,
    pub bytes_written: u64,
}

/// Snapshot of latency statistics
#[derive(Debug, Clone)]
pub struct LatenciesSnapshot {
    pub fetch: LatencySnapshot,
    pub eviction: LatencySnapshot,
    pub flush: LatencySnapshot,
}

/// RAII timer for measuring operation latency
pub struct LatencyTimer<'a> {
    start: Instant,
    histogram: &'a LatencyHistogram,
}

impl<'a> LatencyTimer<'a> {
    pub fn new(histogram: &'a LatencyHistogram) -> Self {
        Self {
            start: Instant::now(),
            histogram,
        }
    }
}

impl<'a> Drop for LatencyTimer<'a> {
    fn drop(&mut self) {
        self.histogram.record(self.start.elapsed());
    }
}
```

## Acceptance Criteria

1. **Counter Collection**
   - [ ] Hit/miss tracking accurate
   - [ ] Eviction counts (clean/dirty) accurate
   - [ ] I/O byte counts accurate
   - [ ] Pin/unpin tracking accurate

2. **Latency Histograms**
   - [ ] Fetch latency recorded
   - [ ] Eviction latency recorded
   - [ ] Percentile calculations work
   - [ ] Average/max calculations correct

3. **Derived Metrics**
   - [ ] Hit ratio calculated correctly
   - [ ] Eviction rate calculated correctly
   - [ ] Dirty ratio tracked

4. **Historical Data**
   - [ ] Periodic samples collected
   - [ ] Old samples evicted (memory bounded)
   - [ ] Trend calculation works

5. **Snapshot**
   - [ ] Complete snapshot available
   - [ ] All metrics included
   - [ ] Thread-safe access

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_counter_operations() {
        let counters = StatCounters::new();

        counters.record_hit();
        counters.record_hit();
        counters.record_miss();

        assert_eq!(counters.fetches.load(Ordering::Relaxed), 3);
        assert_eq!(counters.hits.load(Ordering::Relaxed), 2);
        assert_eq!(counters.misses.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn test_hit_ratio() {
        let stats = BufferPoolStatistics::new();

        // 80% hit ratio
        for _ in 0..80 {
            stats.counters().record_hit();
        }
        for _ in 0..20 {
            stats.counters().record_miss();
        }

        let ratio = stats.hit_ratio();
        assert!((ratio - 0.8).abs() < 0.01);
    }

    #[test]
    fn test_latency_histogram() {
        let histogram = LatencyHistogram::new();

        histogram.record(Duration::from_micros(5));
        histogram.record(Duration::from_micros(50));
        histogram.record(Duration::from_micros(500));
        histogram.record(Duration::from_micros(5000));

        assert_eq!(histogram.count(), 4);
        assert!(histogram.average_us() > 0.0);
        assert_eq!(histogram.max_us(), 5000);
    }

    #[test]
    fn test_snapshot() {
        let stats = BufferPoolStatistics::new();

        stats.counters().record_hit();
        stats.counters().record_miss();
        stats.counters().record_eviction(true);

        let snapshot = stats.snapshot(100, 50, 10);

        assert_eq!(snapshot.total_frames, 100);
        assert_eq!(snapshot.used_frames, 50);
        assert_eq!(snapshot.dirty_frames, 10);
        assert_eq!(snapshot.counters.hits, 1);
        assert_eq!(snapshot.counters.misses, 1);
        assert_eq!(snapshot.counters.evictions_dirty, 1);
    }

    #[test]
    fn test_latency_timer() {
        let histogram = LatencyHistogram::new();

        {
            let _timer = LatencyTimer::new(&histogram);
            std::thread::sleep(Duration::from_micros(100));
        }

        assert_eq!(histogram.count(), 1);
        assert!(histogram.average_us() >= 100.0);
    }

    #[test]
    fn test_dirty_eviction_ratio() {
        let stats = BufferPoolStatistics::new();

        stats.counters().record_eviction(true);
        stats.counters().record_eviction(true);
        stats.counters().record_eviction(false);

        let ratio = stats.dirty_eviction_ratio();
        assert!((ratio - 0.666).abs() < 0.01);
    }
}
```

## Notes

- All counters use relaxed ordering for performance (exact accuracy not required)
- Latency histograms use bucket approximation (not full HDR histogram)
- Historical data is memory-bounded with configurable retention
- LatencyTimer RAII pattern ensures measurements are always recorded
- Statistics designed for export to Prometheus or similar monitoring systems
