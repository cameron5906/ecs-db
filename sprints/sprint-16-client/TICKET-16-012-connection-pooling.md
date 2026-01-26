# TICKET-16-012: Connection Pooling

## Metadata
- **Sprint:** 16
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-16-001, TICKET-16-010, TICKET-16-011
- **Blocks:** None

## Description
Implement connection pooling for the client library with support for multiple server endpoints, load balancing, health checking, and automatic reconnection. This enables efficient connection reuse and high availability.

## Acceptance Criteria
- [ ] Connection pool manages multiple connections
- [ ] Configurable min/max pool size
- [ ] Connection health checking
- [ ] Automatic reconnection on failure
- [ ] Load balancing across endpoints
- [ ] Connection reuse
- [ ] Idle connection timeout
- [ ] Connection lifetime limits

## Technical Details

### Data Structures

```rust
// src/pool/mod.rs
mod channel;

pub use channel::{PooledChannel, ChannelPool};

use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{RwLock, Semaphore};

use crate::config::PoolConfig;
use crate::error::{ClientError, ClientResult};

pub struct ConnectionPool {
    config: PoolConfig,
    endpoints: Vec<String>,
    connections: RwLock<Vec<PooledConnection>>,
    semaphore: Arc<Semaphore>,
    next_endpoint: RwLock<usize>,
}

struct PooledConnection {
    channel: tonic::transport::Channel,
    endpoint: String,
    created_at: Instant,
    last_used: RwLock<Instant>,
    health: RwLock<ConnectionHealth>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectionHealth {
    Healthy,
    Unhealthy,
    Unknown,
}

impl ConnectionPool {
    pub async fn new(endpoints: Vec<String>, config: PoolConfig) -> ClientResult<Self> {
        if endpoints.is_empty() {
            return Err(ClientError::invalid_argument("At least one endpoint required"));
        }

        let pool = Self {
            config: config.clone(),
            endpoints,
            connections: RwLock::new(Vec::new()),
            semaphore: Arc::new(Semaphore::new(config.max_connections)),
            next_endpoint: RwLock::new(0),
        };

        for _ in 0..config.min_connections {
            if let Err(e) = pool.create_connection().await {
                tracing::warn!("Failed to create initial connection: {}", e);
            }
        }

        pool.start_health_checker();
        pool.start_idle_closer();

        Ok(pool)
    }

    pub async fn get(&self) -> ClientResult<PooledChannel> {
        let permit = self.semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| ClientError::connection_failed("Pool closed"))?;

        let mut connections = self.connections.write().await;

        for conn in connections.iter() {
            if *conn.health.read().await == ConnectionHealth::Healthy {
                *conn.last_used.write().await = Instant::now();
                return Ok(PooledChannel {
                    channel: conn.channel.clone(),
                    _permit: permit,
                });
            }
        }

        drop(connections);

        let channel = self.create_connection().await?;
        Ok(PooledChannel {
            channel,
            _permit: permit,
        })
    }

    async fn create_connection(&self) -> ClientResult<tonic::transport::Channel> {
        let endpoint = self.next_endpoint().await;

        let channel = tonic::transport::Endpoint::from_shared(endpoint.clone())
            .map_err(|e| ClientError::connection_failed(e.to_string()))?
            .connect_timeout(Duration::from_secs(self.config.connection_timeout_secs))
            .connect()
            .await?;

        let conn = PooledConnection {
            channel: channel.clone(),
            endpoint,
            created_at: Instant::now(),
            last_used: RwLock::new(Instant::now()),
            health: RwLock::new(ConnectionHealth::Healthy),
        };

        self.connections.write().await.push(conn);

        Ok(channel)
    }

    async fn next_endpoint(&self) -> String {
        let mut idx = self.next_endpoint.write().await;
        let endpoint = self.endpoints[*idx].clone();
        *idx = (*idx + 1) % self.endpoints.len();
        endpoint
    }

    fn start_health_checker(&self) {
        let connections = Arc::new(self.connections.clone());
        let endpoints = self.endpoints.clone();

        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));

            loop {
                interval.tick().await;

                let conns = connections.read().await;
                for conn in conns.iter() {
                    let healthy = check_connection_health(&conn.channel).await;
                    *conn.health.write().await = if healthy {
                        ConnectionHealth::Healthy
                    } else {
                        ConnectionHealth::Unhealthy
                    };
                }
            }
        });
    }

    fn start_idle_closer(&self) {
        let connections = Arc::new(self.connections.clone());
        let idle_timeout = Duration::from_secs(self.config.idle_timeout_secs);
        let max_lifetime = Duration::from_secs(self.config.max_lifetime_secs);
        let min_connections = self.config.min_connections;

        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(60));

            loop {
                interval.tick().await;

                let mut conns = connections.write().await;
                let now = Instant::now();

                conns.retain(|conn| {
                    if conns.len() <= min_connections {
                        return true;
                    }

                    let last_used = *conn.last_used.blocking_read();
                    let idle_time = now.duration_since(last_used);
                    let lifetime = now.duration_since(conn.created_at);

                    if idle_time > idle_timeout {
                        tracing::debug!("Closing idle connection to {}", conn.endpoint);
                        return false;
                    }

                    if lifetime > max_lifetime {
                        tracing::debug!("Closing expired connection to {}", conn.endpoint);
                        return false;
                    }

                    true
                });
            }
        });
    }

    pub async fn size(&self) -> usize {
        self.connections.read().await.len()
    }

    pub async fn healthy_count(&self) -> usize {
        let conns = self.connections.read().await;
        let mut count = 0;
        for conn in conns.iter() {
            if *conn.health.read().await == ConnectionHealth::Healthy {
                count += 1;
            }
        }
        count
    }

    pub async fn close(&self) {
        let mut conns = self.connections.write().await;
        conns.clear();
    }
}

async fn check_connection_health(channel: &tonic::transport::Channel) -> bool {
    use ecsdb_proto::ecsdb::v1::{health_client::HealthClient, HealthCheckRequest};

    let mut client = HealthClient::new(channel.clone());

    match tokio::time::timeout(
        Duration::from_secs(5),
        client.check(HealthCheckRequest { service: String::new() }),
    ).await {
        Ok(Ok(response)) => {
            response.into_inner().status == 1
        }
        _ => false,
    }
}

pub struct PooledChannel {
    channel: tonic::transport::Channel,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl std::ops::Deref for PooledChannel {
    type Target = tonic::transport::Channel;

    fn deref(&self) -> &Self::Target {
        &self.channel
    }
}

impl Clone for PooledChannel {
    fn clone(&self) -> Self {
        panic!("PooledChannel should not be cloned, use pool.get() instead");
    }
}

pub struct LoadBalancer {
    endpoints: Vec<String>,
    strategy: LoadBalanceStrategy,
    health: RwLock<Vec<bool>>,
    current: RwLock<usize>,
}

#[derive(Debug, Clone, Copy)]
pub enum LoadBalanceStrategy {
    RoundRobin,
    Random,
    LeastConnections,
}

impl LoadBalancer {
    pub fn new(endpoints: Vec<String>, strategy: LoadBalanceStrategy) -> Self {
        let health = vec![true; endpoints.len()];
        Self {
            endpoints,
            strategy,
            health: RwLock::new(health),
            current: RwLock::new(0),
        }
    }

    pub async fn next(&self) -> Option<&str> {
        let health = self.health.read().await;

        match self.strategy {
            LoadBalanceStrategy::RoundRobin => {
                let mut current = self.current.write().await;
                for _ in 0..self.endpoints.len() {
                    let idx = *current;
                    *current = (*current + 1) % self.endpoints.len();
                    if health[idx] {
                        return Some(&self.endpoints[idx]);
                    }
                }
                None
            }
            LoadBalanceStrategy::Random => {
                use rand::seq::SliceRandom;
                let healthy: Vec<_> = self.endpoints
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| health[*i])
                    .map(|(_, e)| e.as_str())
                    .collect();
                healthy.choose(&mut rand::thread_rng()).copied()
            }
            LoadBalanceStrategy::LeastConnections => {
                None
            }
        }
    }

    pub async fn mark_unhealthy(&self, endpoint: &str) {
        let mut health = self.health.write().await;
        if let Some(idx) = self.endpoints.iter().position(|e| e == endpoint) {
            health[idx] = false;
        }
    }

    pub async fn mark_healthy(&self, endpoint: &str) {
        let mut health = self.health.write().await;
        if let Some(idx) = self.endpoints.iter().position(|e| e == endpoint) {
            health[idx] = true;
        }
    }
}
```

### Usage Example

```rust
use ecsdb_client::{ConnectionPool, PoolConfig, LoadBalancer, LoadBalanceStrategy};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = PoolConfig {
        min_connections: 2,
        max_connections: 10,
        connection_timeout_secs: 10,
        idle_timeout_secs: 300,
        max_lifetime_secs: 1800,
    };

    let endpoints = vec![
        "http://ecsdb1:9420".to_string(),
        "http://ecsdb2:9420".to_string(),
        "http://ecsdb3:9420".to_string(),
    ];

    let pool = ConnectionPool::new(endpoints, config).await?;

    let channel = pool.get().await?;

    println!("Pool size: {}", pool.size().await);
    println!("Healthy connections: {}", pool.healthy_count().await);

    let lb = LoadBalancer::new(
        vec!["http://server1:9420".to_string(), "http://server2:9420".to_string()],
        LoadBalanceStrategy::RoundRobin,
    );

    let endpoint = lb.next().await;

    pool.close().await;

    Ok(())
}
```

### Implementation Notes
- Semaphore limits concurrent connection usage
- Health checker runs in background every 30 seconds
- Idle connections closed after configurable timeout
- Connection lifetime limits prevent stale connections
- Round-robin load balancing across endpoints
- PooledChannel returns permit on drop
- Connection reuse reduces latency

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/pool/mod.rs` | Create | Connection pool |
| `ecsdb-client/src/pool/channel.rs` | Create | Channel management |
| `ecsdb-client/src/lib.rs` | Modify | Export pool types |
| `ecsdb-client/Cargo.toml` | Modify | Add rand dependency |

## Testing Requirements
- [ ] Unit tests for pool creation
- [ ] Tests for connection acquisition
- [ ] Tests for health checking
- [ ] Tests for idle timeout
- [ ] Tests for lifetime limits
- [ ] Tests for load balancing strategies
- [ ] Integration tests with multiple endpoints

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Pooling improves performance
- [ ] Health checking works
- [ ] Load balancing distributes load
- [ ] Documentation added
- [ ] Code reviewed
