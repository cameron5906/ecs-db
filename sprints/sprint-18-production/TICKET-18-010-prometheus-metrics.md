# TICKET-18-010: Prometheus Metrics

## Summary
Implement Prometheus-compatible metrics with counters, histograms, and gauges. This enables integration with standard monitoring infrastructure.

## Priority
High

## Estimated Effort
5 story points

## Technical Details

### Metrics Registry

```rust
use std::collections::HashMap;
use std::sync::Arc;
use parking_lot::RwLock;
use prometheus::{
    self, Counter, CounterVec, Gauge, GaugeVec,
    Histogram, HistogramVec, HistogramOpts,
    Opts, Registry, TextEncoder, Encoder,
};

/// Central metrics registry for the database
pub struct MetricsRegistry {
    /// Prometheus registry
    registry: Registry,

    /// Named metric collections
    collections: RwLock<HashMap<String, MetricCollection>>,

    /// Configuration
    config: MetricsConfig,
}

#[derive(Debug, Clone)]
pub struct MetricsConfig {
    /// Namespace prefix for all metrics
    pub namespace: String,

    /// Enable detailed histograms
    pub detailed_histograms: bool,

    /// Default histogram buckets
    pub histogram_buckets: Vec<f64>,

    /// Enable per-partition metrics
    pub per_partition_metrics: bool,
}

impl Default for MetricsConfig {
    fn default() -> Self {
        Self {
            namespace: "ecsdb".to_string(),
            detailed_histograms: true,
            histogram_buckets: vec![
                0.0001, 0.0005, 0.001, 0.005, 0.01, 0.025, 0.05,
                0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
            ],
            per_partition_metrics: false,
        }
    }
}

/// Collection of related metrics
pub struct MetricCollection {
    pub name: String,
    pub counters: HashMap<String, Counter>,
    pub counter_vecs: HashMap<String, CounterVec>,
    pub gauges: HashMap<String, Gauge>,
    pub gauge_vecs: HashMap<String, GaugeVec>,
    pub histograms: HashMap<String, Histogram>,
    pub histogram_vecs: HashMap<String, HistogramVec>,
}

impl MetricsRegistry {
    pub fn new(config: MetricsConfig) -> Self {
        Self {
            registry: Registry::new(),
            collections: RwLock::new(HashMap::new()),
            config,
        }
    }

    /// Get or create a metrics collection
    pub fn collection(&self, name: &str) -> MetricCollectionHandle {
        let mut collections = self.collections.write();

        if !collections.contains_key(name) {
            collections.insert(name.to_string(), MetricCollection {
                name: name.to_string(),
                counters: HashMap::new(),
                counter_vecs: HashMap::new(),
                gauges: HashMap::new(),
                gauge_vecs: HashMap::new(),
                histograms: HashMap::new(),
                histogram_vecs: HashMap::new(),
            });
        }

        MetricCollectionHandle {
            registry: self,
            collection_name: name.to_string(),
        }
    }

    /// Export metrics in Prometheus text format
    pub fn export(&self) -> Result<String, MetricsError> {
        let encoder = TextEncoder::new();
        let metric_families = self.registry.gather();
        let mut buffer = Vec::new();
        encoder.encode(&metric_families, &mut buffer)?;
        Ok(String::from_utf8(buffer)?)
    }
}

/// Handle for working with a metric collection
pub struct MetricCollectionHandle<'a> {
    registry: &'a MetricsRegistry,
    collection_name: String,
}

impl<'a> MetricCollectionHandle<'a> {
    /// Create a counter
    pub fn counter(&self, name: &str, help: &str) -> Counter {
        let full_name = format!("{}_{}", self.registry.config.namespace, name);

        let counter = Counter::with_opts(Opts::new(&full_name, help)).unwrap();
        self.registry.registry.register(Box::new(counter.clone())).ok();

        let mut collections = self.registry.collections.write();
        if let Some(collection) = collections.get_mut(&self.collection_name) {
            collection.counters.insert(name.to_string(), counter.clone());
        }

        counter
    }

    /// Create a counter with labels
    pub fn counter_vec(&self, name: &str, help: &str, labels: &[&str]) -> CounterVec {
        let full_name = format!("{}_{}", self.registry.config.namespace, name);

        let counter = CounterVec::new(Opts::new(&full_name, help), labels).unwrap();
        self.registry.registry.register(Box::new(counter.clone())).ok();

        let mut collections = self.registry.collections.write();
        if let Some(collection) = collections.get_mut(&self.collection_name) {
            collection.counter_vecs.insert(name.to_string(), counter.clone());
        }

        counter
    }

    /// Create a gauge
    pub fn gauge(&self, name: &str, help: &str) -> Gauge {
        let full_name = format!("{}_{}", self.registry.config.namespace, name);

        let gauge = Gauge::with_opts(Opts::new(&full_name, help)).unwrap();
        self.registry.registry.register(Box::new(gauge.clone())).ok();

        let mut collections = self.registry.collections.write();
        if let Some(collection) = collections.get_mut(&self.collection_name) {
            collection.gauges.insert(name.to_string(), gauge.clone());
        }

        gauge
    }

    /// Create a gauge with labels
    pub fn gauge_vec(&self, name: &str, help: &str, labels: &[&str]) -> GaugeVec {
        let full_name = format!("{}_{}", self.registry.config.namespace, name);

        let gauge = GaugeVec::new(Opts::new(&full_name, help), labels).unwrap();
        self.registry.registry.register(Box::new(gauge.clone())).ok();

        let mut collections = self.registry.collections.write();
        if let Some(collection) = collections.get_mut(&self.collection_name) {
            collection.gauge_vecs.insert(name.to_string(), gauge.clone());
        }

        gauge
    }

    /// Create a histogram
    pub fn histogram(&self, name: &str, help: &str) -> Histogram {
        let full_name = format!("{}_{}", self.registry.config.namespace, name);

        let histogram = Histogram::with_opts(
            HistogramOpts::new(&full_name, help)
                .buckets(self.registry.config.histogram_buckets.clone())
        ).unwrap();
        self.registry.registry.register(Box::new(histogram.clone())).ok();

        let mut collections = self.registry.collections.write();
        if let Some(collection) = collections.get_mut(&self.collection_name) {
            collection.histograms.insert(name.to_string(), histogram.clone());
        }

        histogram
    }

    /// Create a histogram with labels
    pub fn histogram_vec(&self, name: &str, help: &str, labels: &[&str]) -> HistogramVec {
        let full_name = format!("{}_{}", self.registry.config.namespace, name);

        let histogram = HistogramVec::new(
            HistogramOpts::new(&full_name, help)
                .buckets(self.registry.config.histogram_buckets.clone()),
            labels,
        ).unwrap();
        self.registry.registry.register(Box::new(histogram.clone())).ok();

        let mut collections = self.registry.collections.write();
        if let Some(collection) = collections.get_mut(&self.collection_name) {
            collection.histogram_vecs.insert(name.to_string(), histogram.clone());
        }

        histogram
    }
}
```

### Database Metrics

```rust
/// All database metrics
pub struct DatabaseMetrics {
    // Query metrics
    pub query_total: CounterVec,
    pub query_duration_seconds: HistogramVec,
    pub query_errors_total: CounterVec,

    // Transaction metrics
    pub transactions_total: CounterVec,
    pub transaction_duration_seconds: HistogramVec,
    pub transactions_active: Gauge,

    // Entity metrics
    pub entities_total: Gauge,
    pub entities_created_total: Counter,
    pub entities_deleted_total: Counter,

    // Storage metrics
    pub storage_bytes: GaugeVec,
    pub wal_bytes: Gauge,
    pub cache_hits_total: Counter,
    pub cache_misses_total: Counter,
    pub cache_size_bytes: Gauge,

    // Compaction metrics
    pub compaction_total: CounterVec,
    pub compaction_duration_seconds: HistogramVec,
    pub compaction_bytes_read: Counter,
    pub compaction_bytes_written: Counter,
    pub pending_compaction_bytes: Gauge,

    // Recovery metrics
    pub recovery_duration_seconds: Gauge,
    pub recovery_records_redone: Gauge,
    pub recovery_transactions_undone: Gauge,
}

impl DatabaseMetrics {
    pub fn new(registry: &MetricsRegistry) -> Self {
        let queries = registry.collection("queries");
        let transactions = registry.collection("transactions");
        let entities = registry.collection("entities");
        let storage = registry.collection("storage");
        let compaction = registry.collection("compaction");
        let recovery = registry.collection("recovery");

        Self {
            // Queries
            query_total: queries.counter_vec(
                "query_total",
                "Total number of queries executed",
                &["type", "status"],
            ),
            query_duration_seconds: queries.histogram_vec(
                "query_duration_seconds",
                "Query execution duration in seconds",
                &["type"],
            ),
            query_errors_total: queries.counter_vec(
                "query_errors_total",
                "Total number of query errors",
                &["type", "error_type"],
            ),

            // Transactions
            transactions_total: transactions.counter_vec(
                "transactions_total",
                "Total number of transactions",
                &["status"],
            ),
            transaction_duration_seconds: transactions.histogram_vec(
                "transaction_duration_seconds",
                "Transaction duration in seconds",
                &["status"],
            ),
            transactions_active: transactions.gauge(
                "transactions_active",
                "Number of currently active transactions",
            ),

            // Entities
            entities_total: entities.gauge(
                "entities_total",
                "Total number of entities in the database",
            ),
            entities_created_total: entities.counter(
                "entities_created_total",
                "Total number of entities created",
            ),
            entities_deleted_total: entities.counter(
                "entities_deleted_total",
                "Total number of entities deleted",
            ),

            // Storage
            storage_bytes: storage.gauge_vec(
                "storage_bytes",
                "Storage size in bytes",
                &["type"],
            ),
            wal_bytes: storage.gauge(
                "wal_bytes",
                "WAL size in bytes",
            ),
            cache_hits_total: storage.counter(
                "cache_hits_total",
                "Total cache hits",
            ),
            cache_misses_total: storage.counter(
                "cache_misses_total",
                "Total cache misses",
            ),
            cache_size_bytes: storage.gauge(
                "cache_size_bytes",
                "Current cache size in bytes",
            ),

            // Compaction
            compaction_total: compaction.counter_vec(
                "compaction_total",
                "Total number of compactions",
                &["type", "level"],
            ),
            compaction_duration_seconds: compaction.histogram_vec(
                "compaction_duration_seconds",
                "Compaction duration in seconds",
                &["type"],
            ),
            compaction_bytes_read: compaction.counter(
                "compaction_bytes_read_total",
                "Total bytes read during compaction",
            ),
            compaction_bytes_written: compaction.counter(
                "compaction_bytes_written_total",
                "Total bytes written during compaction",
            ),
            pending_compaction_bytes: compaction.gauge(
                "pending_compaction_bytes",
                "Bytes pending compaction",
            ),

            // Recovery
            recovery_duration_seconds: recovery.gauge(
                "recovery_duration_seconds",
                "Last recovery duration in seconds",
            ),
            recovery_records_redone: recovery.gauge(
                "recovery_records_redone",
                "Records redone in last recovery",
            ),
            recovery_transactions_undone: recovery.gauge(
                "recovery_transactions_undone",
                "Transactions undone in last recovery",
            ),
        }
    }
}
```

### Metrics HTTP Endpoint

```rust
use axum::{routing::get, Router, response::IntoResponse};

/// Create metrics HTTP router
pub fn metrics_router(registry: Arc<MetricsRegistry>) -> Router {
    Router::new()
        .route("/metrics", get(move || {
            let registry = registry.clone();
            async move {
                match registry.export() {
                    Ok(metrics) => (
                        [(axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                        metrics,
                    ).into_response(),
                    Err(e) => (
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        format!("Failed to export metrics: {}", e),
                    ).into_response(),
                }
            }
        }))
}

/// Start metrics HTTP server
pub async fn start_metrics_server(
    registry: Arc<MetricsRegistry>,
    addr: std::net::SocketAddr,
) -> Result<(), std::io::Error> {
    let app = metrics_router(registry);

    tracing::info!("Metrics server listening on {}", addr);

    axum::Server::bind(&addr)
        .serve(app.into_make_service())
        .await?;

    Ok(())
}
```

### Metric Recording Helpers

```rust
/// Helper for recording query metrics
pub struct QueryMetrics<'a> {
    metrics: &'a DatabaseMetrics,
    query_type: String,
    start_time: Instant,
}

impl<'a> QueryMetrics<'a> {
    pub fn new(metrics: &'a DatabaseMetrics, query_type: &str) -> Self {
        Self {
            metrics,
            query_type: query_type.to_string(),
            start_time: Instant::now(),
        }
    }

    pub fn success(self) {
        let duration = self.start_time.elapsed().as_secs_f64();
        self.metrics.query_total
            .with_label_values(&[&self.query_type, "success"])
            .inc();
        self.metrics.query_duration_seconds
            .with_label_values(&[&self.query_type])
            .observe(duration);
    }

    pub fn error(self, error_type: &str) {
        self.metrics.query_total
            .with_label_values(&[&self.query_type, "error"])
            .inc();
        self.metrics.query_errors_total
            .with_label_values(&[&self.query_type, error_type])
            .inc();
    }
}

/// Helper for recording transaction metrics
pub struct TransactionMetrics<'a> {
    metrics: &'a DatabaseMetrics,
    start_time: Instant,
}

impl<'a> TransactionMetrics<'a> {
    pub fn new(metrics: &'a DatabaseMetrics) -> Self {
        metrics.transactions_active.inc();
        Self {
            metrics,
            start_time: Instant::now(),
        }
    }

    pub fn commit(self) {
        self.finish("committed");
    }

    pub fn abort(self) {
        self.finish("aborted");
    }

    fn finish(self, status: &str) {
        let duration = self.start_time.elapsed().as_secs_f64();
        self.metrics.transactions_active.dec();
        self.metrics.transactions_total
            .with_label_values(&[status])
            .inc();
        self.metrics.transaction_duration_seconds
            .with_label_values(&[status])
            .observe(duration);
    }
}

impl<'a> Drop for TransactionMetrics<'a> {
    fn drop(&mut self) {
        // If not explicitly finished, count as aborted
        self.metrics.transactions_active.dec();
    }
}
```

## Acceptance Criteria
- [ ] `MetricsRegistry` manages all Prometheus metrics
- [ ] Counter, CounterVec, Gauge, GaugeVec, Histogram, HistogramVec support
- [ ] `DatabaseMetrics` covers queries, transactions, storage, compaction
- [ ] Metrics exported in Prometheus text format
- [ ] HTTP endpoint at `/metrics`
- [ ] Query and transaction metric helpers
- [ ] Configurable histogram buckets
- [ ] Namespace prefix for all metrics
- [ ] Integration with database components
- [ ] Unit tests for metric recording

## Dependencies
- prometheus crate
- axum for HTTP endpoint

## Blocked By
- None

## Notes
- Prometheus is the de facto standard for observability
- Histogram buckets tuned for database latencies
- Labels enable dimensional analysis
- HTTP endpoint enables scraping by Prometheus
