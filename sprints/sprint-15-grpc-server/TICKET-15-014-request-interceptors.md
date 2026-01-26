# TICKET-15-014: Request Interceptors

## Metadata
- **Sprint:** 15
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-15-002
- **Blocks:** TICKET-15-015

## Description
Implement request interceptor layers for cross-cutting concerns including request logging, metrics collection, and rate limiting. These interceptors integrate with Tonic's Tower middleware stack and provide observability and protection for the gRPC server.

## Acceptance Criteria
- [ ] Request/response logging with configurable levels
- [ ] Request metrics (latency, count, errors)
- [ ] Prometheus metrics endpoint
- [ ] Rate limiting per client/global
- [ ] Request tracing with trace IDs
- [ ] Error rate tracking
- [ ] Interceptors composable as Tower layers
- [ ] Minimal performance overhead

## Technical Details

### Logging Interceptor

```rust
// src/middleware/logging.rs
use std::task::{Context, Poll};
use std::time::Instant;
use tower::{Layer, Service};
use tracing::{info, warn, debug, Span};

#[derive(Clone)]
pub struct LoggingLayer {
    log_request_body: bool,
    log_response_body: bool,
}

impl LoggingLayer {
    pub fn new() -> Self {
        Self {
            log_request_body: false,
            log_response_body: false,
        }
    }

    pub fn with_request_body(mut self) -> Self {
        self.log_request_body = true;
        self
    }

    pub fn with_response_body(mut self) -> Self {
        self.log_response_body = true;
        self
    }
}

impl<S> Layer<S> for LoggingLayer {
    type Service = LoggingMiddleware<S>;

    fn layer(&self, inner: S) -> Self::Service {
        LoggingMiddleware {
            inner,
            log_request_body: self.log_request_body,
            log_response_body: self.log_response_body,
        }
    }
}

#[derive(Clone)]
pub struct LoggingMiddleware<S> {
    inner: S,
    log_request_body: bool,
    log_response_body: bool,
}

impl<S, B> Service<http::Request<B>> for LoggingMiddleware<S>
where
    S: Service<http::Request<B>, Response = http::Response<tonic::body::BoxBody>> + Clone + Send + 'static,
    S::Future: Send,
    B: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: http::Request<B>) -> Self::Future {
        let mut inner = self.inner.clone();
        let method = req.method().clone();
        let uri = req.uri().clone();
        let path = uri.path().to_string();

        let trace_id = req
            .headers()
            .get("x-trace-id")
            .and_then(|v| v.to_str().ok())
            .map(String::from)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

        let span = tracing::info_span!(
            "grpc_request",
            trace_id = %trace_id,
            method = %method,
            path = %path,
        );

        Box::pin(async move {
            let _guard = span.enter();
            let start = Instant::now();

            debug!("Request started");

            let result = inner.call(req).await;
            let duration = start.elapsed();

            match &result {
                Ok(response) => {
                    let status = response.status();
                    let grpc_status = response
                        .headers()
                        .get("grpc-status")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("0");

                    if grpc_status == "0" {
                        info!(
                            duration_ms = duration.as_millis() as u64,
                            status = %status,
                            grpc_status = %grpc_status,
                            "Request completed"
                        );
                    } else {
                        warn!(
                            duration_ms = duration.as_millis() as u64,
                            status = %status,
                            grpc_status = %grpc_status,
                            "Request failed"
                        );
                    }
                }
                Err(_) => {
                    warn!(
                        duration_ms = duration.as_millis() as u64,
                        "Request error"
                    );
                }
            }

            result
        })
    }
}
```

### Metrics Interceptor

```rust
// src/middleware/metrics.rs
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Instant;
use metrics::{counter, histogram, gauge};
use tower::{Layer, Service};

#[derive(Clone)]
pub struct MetricsLayer;

impl MetricsLayer {
    pub fn new() -> Self {
        Self
    }
}

impl<S> Layer<S> for MetricsLayer {
    type Service = MetricsMiddleware<S>;

    fn layer(&self, inner: S) -> Self::Service {
        MetricsMiddleware { inner }
    }
}

#[derive(Clone)]
pub struct MetricsMiddleware<S> {
    inner: S,
}

impl<S, B> Service<http::Request<B>> for MetricsMiddleware<S>
where
    S: Service<http::Request<B>, Response = http::Response<tonic::body::BoxBody>> + Clone + Send + 'static,
    S::Future: Send,
    B: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: http::Request<B>) -> Self::Future {
        let mut inner = self.inner.clone();
        let path = req.uri().path().to_string();

        let (service, method) = parse_grpc_path(&path);

        gauge!("grpc_requests_in_flight", "service" => service.clone(), "method" => method.clone())
            .increment(1.0);

        Box::pin(async move {
            let start = Instant::now();
            let result = inner.call(req).await;
            let duration = start.elapsed();

            gauge!("grpc_requests_in_flight", "service" => service.clone(), "method" => method.clone())
                .decrement(1.0);

            let status = match &result {
                Ok(response) => {
                    response
                        .headers()
                        .get("grpc-status")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("0")
                        .to_string()
                }
                Err(_) => "error".to_string(),
            };

            counter!(
                "grpc_requests_total",
                "service" => service.clone(),
                "method" => method.clone(),
                "status" => status.clone()
            ).increment(1);

            histogram!(
                "grpc_request_duration_seconds",
                "service" => service,
                "method" => method
            ).record(duration.as_secs_f64());

            result
        })
    }
}

fn parse_grpc_path(path: &str) -> (String, String) {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    if parts.len() >= 2 {
        (parts[0].to_string(), parts[1].to_string())
    } else {
        ("unknown".to_string(), "unknown".to_string())
    }
}

pub fn setup_metrics_server(addr: std::net::SocketAddr) {
    use metrics_exporter_prometheus::PrometheusBuilder;

    let builder = PrometheusBuilder::new();
    builder
        .with_http_listener(addr)
        .install()
        .expect("Failed to install Prometheus exporter");

    tracing::info!("Metrics server listening on {}", addr);
}
```

### Rate Limit Interceptor

```rust
// src/middleware/rate_limit.rs
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use parking_lot::Mutex;
use tower::{Layer, Service};
use tonic::Status;

#[derive(Clone)]
pub struct RateLimitLayer {
    limiter: Arc<RateLimiter>,
}

impl RateLimitLayer {
    pub fn new(requests_per_second: u32) -> Self {
        Self {
            limiter: Arc::new(RateLimiter::new(requests_per_second)),
        }
    }

    pub fn with_burst(requests_per_second: u32, burst_size: u32) -> Self {
        Self {
            limiter: Arc::new(RateLimiter::with_burst(requests_per_second, burst_size)),
        }
    }
}

impl<S> Layer<S> for RateLimitLayer {
    type Service = RateLimitMiddleware<S>;

    fn layer(&self, inner: S) -> Self::Service {
        RateLimitMiddleware {
            inner,
            limiter: Arc::clone(&self.limiter),
        }
    }
}

#[derive(Clone)]
pub struct RateLimitMiddleware<S> {
    inner: S,
    limiter: Arc<RateLimiter>,
}

impl<S, B> Service<http::Request<B>> for RateLimitMiddleware<S>
where
    S: Service<http::Request<B>, Response = http::Response<tonic::body::BoxBody>> + Clone + Send + 'static,
    S::Future: Send,
    B: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: http::Request<B>) -> Self::Future {
        let client_ip = extract_client_ip(&req);
        let limiter = Arc::clone(&self.limiter);

        if !limiter.check(client_ip) {
            return Box::pin(async move {
                Ok(Status::resource_exhausted("Rate limit exceeded").into_http())
            });
        }

        let mut inner = self.inner.clone();
        Box::pin(async move { inner.call(req).await })
    }
}

pub struct RateLimiter {
    requests_per_second: u32,
    burst_size: u32,
    buckets: Mutex<HashMap<Option<IpAddr>, TokenBucket>>,
    global_bucket: Mutex<TokenBucket>,
}

impl RateLimiter {
    pub fn new(requests_per_second: u32) -> Self {
        Self::with_burst(requests_per_second, requests_per_second * 2)
    }

    pub fn with_burst(requests_per_second: u32, burst_size: u32) -> Self {
        Self {
            requests_per_second,
            burst_size,
            buckets: Mutex::new(HashMap::new()),
            global_bucket: Mutex::new(TokenBucket::new(
                requests_per_second * 10,
                burst_size * 10,
            )),
        }
    }

    pub fn check(&self, client_ip: Option<IpAddr>) -> bool {
        {
            let mut global = self.global_bucket.lock();
            if !global.take() {
                return false;
            }
        }

        let mut buckets = self.buckets.lock();
        let bucket = buckets
            .entry(client_ip)
            .or_insert_with(|| TokenBucket::new(self.requests_per_second, self.burst_size));

        bucket.take()
    }

    pub fn cleanup_stale(&self, max_age: Duration) {
        let mut buckets = self.buckets.lock();
        buckets.retain(|_, bucket| bucket.last_update.elapsed() < max_age);
    }
}

struct TokenBucket {
    tokens: f64,
    capacity: u32,
    refill_rate: u32,
    last_update: Instant,
}

impl TokenBucket {
    fn new(refill_rate: u32, capacity: u32) -> Self {
        Self {
            tokens: capacity as f64,
            capacity,
            refill_rate,
            last_update: Instant::now(),
        }
    }

    fn take(&mut self) -> bool {
        self.refill();

        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    fn refill(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_update);
        let tokens_to_add = elapsed.as_secs_f64() * self.refill_rate as f64;

        self.tokens = (self.tokens + tokens_to_add).min(self.capacity as f64);
        self.last_update = now;
    }
}

fn extract_client_ip<B>(req: &http::Request<B>) -> Option<IpAddr> {
    req.headers()
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .and_then(|s| s.trim().parse().ok())
        .or_else(|| {
            req.headers()
                .get("x-real-ip")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse().ok())
        })
}

trait StatusExt {
    fn into_http(self) -> http::Response<tonic::body::BoxBody>;
}

impl StatusExt for Status {
    fn into_http(self) -> http::Response<tonic::body::BoxBody> {
        let (parts, _) = http::Response::new(()).into_parts();
        let body = tonic::body::BoxBody::default();
        http::Response::from_parts(parts, body)
    }
}

pub fn start_cleanup_task(limiter: Arc<RateLimiter>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));

        loop {
            interval.tick().await;
            limiter.cleanup_stale(Duration::from_secs(300));
        }
    });
}
```

### Metrics Exposed

| Metric | Type | Labels | Description |
|--------|------|--------|-------------|
| `grpc_requests_total` | Counter | service, method, status | Total requests |
| `grpc_request_duration_seconds` | Histogram | service, method | Request latency |
| `grpc_requests_in_flight` | Gauge | service, method | Active requests |

### Implementation Notes
- Logging uses `tracing` crate for structured logging
- Metrics use `metrics` crate with Prometheus exporter
- Rate limiting uses token bucket algorithm
- Per-client rate limits prevent single client DoS
- Global rate limit provides overall protection
- Client IP extracted from X-Forwarded-For or X-Real-IP headers
- Stale rate limit buckets cleaned up periodically

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/middleware/logging.rs` | Create | Logging interceptor |
| `ecsdb-server/src/middleware/metrics.rs` | Create | Metrics interceptor |
| `ecsdb-server/src/middleware/rate_limit.rs` | Create | Rate limit interceptor |
| `ecsdb-server/src/middleware/mod.rs` | Modify | Export layers |

## Testing Requirements
- [ ] Unit tests for logging formatting
- [ ] Unit tests for metrics recording
- [ ] Unit tests for token bucket algorithm
- [ ] Tests for rate limit enforcement
- [ ] Tests for client IP extraction
- [ ] Integration tests with full stack
- [ ] Load tests for rate limiting

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Logging provides useful information
- [ ] Metrics are accurate
- [ ] Rate limiting works correctly
- [ ] Documentation added
- [ ] Code reviewed
