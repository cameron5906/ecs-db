# TICKET-15-011: Connection Pool Management

## Metadata
- **Sprint:** 15
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-15-002, TICKET-15-010
- **Blocks:** TICKET-15-015

## Description
Implement server-side connection pool management for handling multiple client connections efficiently. This includes connection tracking, idle connection cleanup, connection limits enforcement, and connection health monitoring.

## Acceptance Criteria
- [ ] Track active connections with metadata
- [ ] Enforce max_connections limit
- [ ] Graceful rejection when at capacity
- [ ] Idle connection timeout and cleanup
- [ ] Connection health monitoring
- [ ] Per-connection metrics (requests, bytes, errors)
- [ ] Connection draining for graceful shutdown
- [ ] Thread-safe connection registry

## Technical Details

### Data Structures

```rust
// src/connection.rs
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct ConnectionInfo {
    pub id: Uuid,
    pub remote_addr: SocketAddr,
    pub connected_at: Instant,
    pub last_activity: Instant,
    pub requests_count: u64,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub errors_count: u64,
    pub authenticated: bool,
    pub client_name: Option<String>,
}

impl ConnectionInfo {
    pub fn new(remote_addr: SocketAddr) -> Self {
        let now = Instant::now();
        Self {
            id: Uuid::new_v4(),
            remote_addr,
            connected_at: now,
            last_activity: now,
            requests_count: 0,
            bytes_sent: 0,
            bytes_received: 0,
            errors_count: 0,
            authenticated: false,
            client_name: None,
        }
    }

    pub fn duration(&self) -> Duration {
        self.connected_at.elapsed()
    }

    pub fn idle_duration(&self) -> Duration {
        self.last_activity.elapsed()
    }

    pub fn record_request(&mut self, bytes_in: u64, bytes_out: u64) {
        self.last_activity = Instant::now();
        self.requests_count += 1;
        self.bytes_received += bytes_in;
        self.bytes_sent += bytes_out;
    }

    pub fn record_error(&mut self) {
        self.errors_count += 1;
    }
}

pub struct ConnectionPool {
    connections: RwLock<HashMap<Uuid, ConnectionInfo>>,
    max_connections: usize,
    idle_timeout: Duration,
    draining: RwLock<bool>,
}

impl ConnectionPool {
    pub fn new(max_connections: usize, idle_timeout_secs: u64) -> Self {
        Self {
            connections: RwLock::new(HashMap::new()),
            max_connections,
            idle_timeout: Duration::from_secs(idle_timeout_secs),
            draining: RwLock::new(false),
        }
    }

    pub async fn accept(&self, remote_addr: SocketAddr) -> Result<ConnectionInfo, ConnectionError> {
        if *self.draining.read().await {
            return Err(ConnectionError::ServerDraining);
        }

        let mut conns = self.connections.write().await;

        if conns.len() >= self.max_connections {
            return Err(ConnectionError::PoolExhausted {
                max: self.max_connections,
                current: conns.len(),
            });
        }

        let info = ConnectionInfo::new(remote_addr);
        conns.insert(info.id, info.clone());

        tracing::debug!(
            "Accepted connection {} from {} ({}/{})",
            info.id,
            remote_addr,
            conns.len(),
            self.max_connections
        );

        Ok(info)
    }

    pub async fn release(&self, id: Uuid) {
        let mut conns = self.connections.write().await;

        if let Some(info) = conns.remove(&id) {
            tracing::debug!(
                "Released connection {} from {} after {:?}, {} requests",
                id,
                info.remote_addr,
                info.duration(),
                info.requests_count
            );
        }
    }

    pub async fn get(&self, id: Uuid) -> Option<ConnectionInfo> {
        let conns = self.connections.read().await;
        conns.get(&id).cloned()
    }

    pub async fn update<F>(&self, id: Uuid, f: F)
    where
        F: FnOnce(&mut ConnectionInfo),
    {
        let mut conns = self.connections.write().await;
        if let Some(info) = conns.get_mut(&id) {
            f(info);
        }
    }

    pub async fn active_count(&self) -> usize {
        self.connections.read().await.len()
    }

    pub async fn cleanup_idle(&self) -> usize {
        let mut conns = self.connections.write().await;
        let before = conns.len();

        conns.retain(|id, info| {
            let keep = info.idle_duration() < self.idle_timeout;
            if !keep {
                tracing::info!(
                    "Closing idle connection {} from {} (idle {:?})",
                    id,
                    info.remote_addr,
                    info.idle_duration()
                );
            }
            keep
        });

        before - conns.len()
    }

    pub async fn start_draining(&self) {
        let mut draining = self.draining.write().await;
        *draining = true;
        tracing::info!("Connection pool entering drain mode");
    }

    pub async fn is_draining(&self) -> bool {
        *self.draining.read().await
    }

    pub async fn wait_for_drain(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;

        while Instant::now() < deadline {
            if self.active_count().await == 0 {
                tracing::info!("All connections drained");
                return true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let remaining = self.active_count().await;
        tracing::warn!("Drain timeout with {} connections remaining", remaining);
        false
    }

    pub async fn get_stats(&self) -> PoolStats {
        let conns = self.connections.read().await;

        let mut total_requests = 0u64;
        let mut total_bytes_sent = 0u64;
        let mut total_bytes_received = 0u64;
        let mut total_errors = 0u64;

        for info in conns.values() {
            total_requests += info.requests_count;
            total_bytes_sent += info.bytes_sent;
            total_bytes_received += info.bytes_received;
            total_errors += info.errors_count;
        }

        PoolStats {
            active_connections: conns.len(),
            max_connections: self.max_connections,
            total_requests,
            total_bytes_sent,
            total_bytes_received,
            total_errors,
        }
    }

    pub async fn list_connections(&self) -> Vec<ConnectionInfo> {
        let conns = self.connections.read().await;
        conns.values().cloned().collect()
    }
}

#[derive(Debug, Clone)]
pub struct PoolStats {
    pub active_connections: usize,
    pub max_connections: usize,
    pub total_requests: u64,
    pub total_bytes_sent: u64,
    pub total_bytes_received: u64,
    pub total_errors: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectionError {
    #[error("Connection pool exhausted: {current}/{max} connections")]
    PoolExhausted { max: usize, current: usize },

    #[error("Server is draining connections")]
    ServerDraining,

    #[error("Connection not found: {0}")]
    NotFound(Uuid),

    #[error("Connection timeout")]
    Timeout,
}

pub fn start_cleanup_task(pool: Arc<ConnectionPool>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(30));

        loop {
            interval.tick().await;

            if pool.is_draining().await {
                break;
            }

            let cleaned = pool.cleanup_idle().await;
            if cleaned > 0 {
                tracing::info!("Cleaned up {} idle connections", cleaned);
            }
        }
    });
}
```

### Connection Interceptor

```rust
// src/middleware/connection.rs
use std::sync::Arc;
use std::task::{Context, Poll};
use tower::Service;
use tonic::body::BoxBody;
use http::{Request, Response};
use hyper::Body;

use crate::connection::{ConnectionPool, ConnectionInfo};

#[derive(Clone)]
pub struct ConnectionInterceptor<S> {
    inner: S,
    pool: Arc<ConnectionPool>,
    connection_id: Option<uuid::Uuid>,
}

impl<S> ConnectionInterceptor<S> {
    pub fn new(inner: S, pool: Arc<ConnectionPool>) -> Self {
        Self {
            inner,
            pool,
            connection_id: None,
        }
    }

    pub fn with_connection(mut self, conn: &ConnectionInfo) -> Self {
        self.connection_id = Some(conn.id);
        self
    }
}

impl<S, ReqBody> Service<Request<ReqBody>> for ConnectionInterceptor<S>
where
    S: Service<Request<ReqBody>, Response = Response<BoxBody>> + Clone + Send + 'static,
    S::Future: Send,
    ReqBody: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request<ReqBody>) -> Self::Future {
        let mut inner = self.inner.clone();
        let pool = Arc::clone(&self.pool);
        let conn_id = self.connection_id;

        Box::pin(async move {
            let response = inner.call(req).await?;

            if let Some(id) = conn_id {
                let body_size = response.body().size_hint().exact().unwrap_or(0);
                pool.update(id, |info| {
                    info.record_request(0, body_size);
                }).await;
            }

            Ok(response)
        })
    }
}
```

### Implementation Notes
- Connection pool is thread-safe using `RwLock`
- Idle cleanup runs periodically in background task
- Draining mode rejects new connections but allows existing to complete
- Per-connection metrics enable observability
- Connection IDs use UUID for uniqueness across restarts
- Cleanup task stops when pool enters drain mode

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/connection.rs` | Create | ConnectionPool implementation |
| `ecsdb-server/src/middleware/connection.rs` | Create | Connection interceptor |
| `ecsdb-server/src/lib.rs` | Modify | Export connection module |

## Testing Requirements
- [ ] Unit tests for accept/release
- [ ] Tests for max_connections enforcement
- [ ] Tests for idle timeout cleanup
- [ ] Tests for drain mode
- [ ] Tests for concurrent access
- [ ] Tests for pool stats
- [ ] Integration tests with actual connections

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Connection limits enforced
- [ ] Graceful draining works
- [ ] Documentation added
- [ ] Code reviewed
