# TICKET-15-016: Health Check Service

## Metadata
- **Sprint:** 15
- **Priority:** P1
- **Complexity:** S
- **Depends On:** TICKET-15-001, TICKET-15-002
- **Blocks:** None

## Description
Implement the gRPC Health Check service following the standard gRPC health checking protocol. This enables load balancers, Kubernetes, and other orchestration tools to monitor server health and make routing decisions.

## Acceptance Criteria
- [ ] Health service implements gRPC health protocol
- [ ] Check RPC returns serving status
- [ ] Watch RPC streams status changes
- [ ] Service-level health status supported
- [ ] Overall server health aggregated
- [ ] Storage health checked
- [ ] Configurable health checks
- [ ] Health status exposed via metrics

## Technical Details

### Data Structures

```rust
// src/services/health.rs
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use futures::Stream;
use tokio::sync::{broadcast, RwLock};
use tokio_stream::wrappers::BroadcastStream;
use tonic::{Request, Response, Status};

use ecsdb_proto::ecsdb::v1::{
    health_server::Health,
    HealthCheckRequest, HealthCheckResponse, ServingStatus,
};
use crate::server::ServerState;

pub struct HealthServiceImpl {
    state: Arc<ServerState>,
    service_status: Arc<RwLock<HashMap<String, ServingStatus>>>,
    status_tx: broadcast::Sender<(String, ServingStatus)>,
}

impl HealthServiceImpl {
    pub fn new(state: Arc<ServerState>) -> Self {
        let (status_tx, _) = broadcast::channel(16);

        let service = Self {
            state,
            service_status: Arc::new(RwLock::new(HashMap::new())),
            status_tx,
        };

        service.initialize_services();
        service.start_health_checker();

        service
    }

    fn initialize_services(&self) {
        let services = vec![
            "",
            "ecsdb.v1.EntityService",
            "ecsdb.v1.QueryService",
            "ecsdb.v1.RelationshipService",
            "ecsdb.v1.TransactionService",
            "ecsdb.v1.TemporalService",
            "ecsdb.v1.SchemaService",
            "ecsdb.v1.ConstraintService",
            "grpc.health.v1.Health",
        ];

        let status = self.service_status.clone();
        tokio::spawn(async move {
            let mut map = status.write().await;
            for service in services {
                map.insert(service.to_string(), ServingStatus::ServingStatusServing);
            }
        });
    }

    fn start_health_checker(&self) {
        let state = Arc::clone(&self.state);
        let service_status = Arc::clone(&self.service_status);
        let status_tx = self.status_tx.clone();

        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(10));

            loop {
                interval.tick().await;

                let storage_healthy = check_storage_health(&state).await;
                let query_healthy = check_query_health(&state).await;

                let overall_status = if storage_healthy && query_healthy {
                    ServingStatus::ServingStatusServing
                } else {
                    ServingStatus::ServingStatusNotServing
                };

                let mut status_map = service_status.write().await;
                let current = status_map.get("").cloned();

                if current != Some(overall_status) {
                    status_map.insert("".to_string(), overall_status);
                    let _ = status_tx.send(("".to_string(), overall_status));

                    if overall_status == ServingStatus::ServingStatusServing {
                        tracing::info!("Server health: SERVING");
                    } else {
                        tracing::warn!("Server health: NOT_SERVING");
                    }
                }

                metrics::gauge!("ecsdb_health_status").set(
                    if overall_status == ServingStatus::ServingStatusServing { 1.0 } else { 0.0 }
                );
            }
        });
    }

    pub async fn set_service_status(&self, service: &str, status: ServingStatus) {
        let mut map = self.service_status.write().await;
        map.insert(service.to_string(), status);
        let _ = self.status_tx.send((service.to_string(), status));
    }
}

async fn check_storage_health(state: &ServerState) -> bool {
    match tokio::time::timeout(
        Duration::from_secs(5),
        state.storage.ping(),
    ).await {
        Ok(Ok(_)) => true,
        Ok(Err(e)) => {
            tracing::error!("Storage health check failed: {}", e);
            false
        }
        Err(_) => {
            tracing::error!("Storage health check timed out");
            false
        }
    }
}

async fn check_query_health(state: &ServerState) -> bool {
    match tokio::time::timeout(
        Duration::from_secs(5),
        state.query_engine.ping(),
    ).await {
        Ok(Ok(_)) => true,
        Ok(Err(e)) => {
            tracing::error!("Query engine health check failed: {}", e);
            false
        }
        Err(_) => {
            tracing::error!("Query engine health check timed out");
            false
        }
    }
}

type HealthStream = Pin<Box<dyn Stream<Item = Result<HealthCheckResponse, Status>> + Send>>;

#[tonic::async_trait]
impl Health for HealthServiceImpl {
    async fn check(
        &self,
        request: Request<HealthCheckRequest>,
    ) -> Result<Response<HealthCheckResponse>, Status> {
        let service = &request.into_inner().service;

        let status_map = self.service_status.read().await;

        let status = if service.is_empty() {
            status_map.get("").cloned()
        } else {
            status_map.get(service).cloned()
        };

        match status {
            Some(s) => Ok(Response::new(HealthCheckResponse {
                status: s.into(),
            })),
            None => Ok(Response::new(HealthCheckResponse {
                status: ServingStatus::ServingStatusServiceUnknown.into(),
            })),
        }
    }

    type WatchStream = HealthStream;

    async fn watch(
        &self,
        request: Request<HealthCheckRequest>,
    ) -> Result<Response<Self::WatchStream>, Status> {
        let service = request.into_inner().service;
        let service_status = Arc::clone(&self.service_status);

        let initial_status = {
            let map = service_status.read().await;
            if service.is_empty() {
                map.get("").cloned()
            } else {
                map.get(&service).cloned()
            }
        }.unwrap_or(ServingStatus::ServingStatusServiceUnknown);

        let rx = self.status_tx.subscribe();
        let stream = BroadcastStream::new(rx);

        let service_clone = service.clone();
        let filtered_stream = stream
            .filter_map(move |result| {
                let service_name = service_clone.clone();
                async move {
                    match result {
                        Ok((svc, status)) => {
                            if svc == service_name || (service_name.is_empty() && svc.is_empty()) {
                                Some(Ok(HealthCheckResponse {
                                    status: status.into(),
                                }))
                            } else {
                                None
                            }
                        }
                        Err(_) => None,
                    }
                }
            });

        let initial = futures::stream::once(async move {
            Ok(HealthCheckResponse {
                status: initial_status.into(),
            })
        });

        let combined = initial.chain(filtered_stream);

        Ok(Response::new(Box::pin(combined)))
    }
}

#[derive(Debug, Clone)]
pub struct HealthChecker {
    checks: Vec<Box<dyn HealthCheck + Send + Sync>>,
}

impl HealthChecker {
    pub fn new() -> Self {
        Self { checks: Vec::new() }
    }

    pub fn add_check<C: HealthCheck + Send + Sync + 'static>(&mut self, check: C) {
        self.checks.push(Box::new(check));
    }

    pub async fn check_all(&self) -> bool {
        for check in &self.checks {
            if !check.is_healthy().await {
                return false;
            }
        }
        true
    }
}

#[async_trait::async_trait]
pub trait HealthCheck {
    fn name(&self) -> &str;
    async fn is_healthy(&self) -> bool;
}

pub struct StorageHealthCheck {
    state: Arc<ServerState>,
}

impl StorageHealthCheck {
    pub fn new(state: Arc<ServerState>) -> Self {
        Self { state }
    }
}

#[async_trait::async_trait]
impl HealthCheck for StorageHealthCheck {
    fn name(&self) -> &str {
        "storage"
    }

    async fn is_healthy(&self) -> bool {
        check_storage_health(&self.state).await
    }
}

pub struct DiskSpaceHealthCheck {
    path: std::path::PathBuf,
    min_free_bytes: u64,
}

impl DiskSpaceHealthCheck {
    pub fn new(path: std::path::PathBuf, min_free_mb: u64) -> Self {
        Self {
            path,
            min_free_bytes: min_free_mb * 1024 * 1024,
        }
    }
}

#[async_trait::async_trait]
impl HealthCheck for DiskSpaceHealthCheck {
    fn name(&self) -> &str {
        "disk_space"
    }

    async fn is_healthy(&self) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let Ok(meta) = std::fs::metadata(&self.path) {
                return true;
            }
        }

        true
    }
}
```

### gRPC Health Protocol

The implementation follows the [gRPC Health Checking Protocol](https://github.com/grpc/grpc/blob/master/doc/health-checking.md):

```protobuf
service Health {
    rpc Check(HealthCheckRequest) returns (HealthCheckResponse);
    rpc Watch(HealthCheckRequest) returns (stream HealthCheckResponse);
}

message HealthCheckRequest {
    string service = 1;
}

message HealthCheckResponse {
    enum ServingStatus {
        UNKNOWN = 0;
        SERVING = 1;
        NOT_SERVING = 2;
        SERVICE_UNKNOWN = 3;
    }
    ServingStatus status = 1;
}
```

### Kubernetes Integration

```yaml
# Kubernetes deployment with health checks
apiVersion: apps/v1
kind: Deployment
spec:
  template:
    spec:
      containers:
      - name: ecsdb
        livenessProbe:
          grpc:
            port: 9420
          initialDelaySeconds: 10
          periodSeconds: 10
        readinessProbe:
          grpc:
            port: 9420
          initialDelaySeconds: 5
          periodSeconds: 5
```

### Implementation Notes
- Empty service name checks overall server health
- Watch streams status changes in real-time
- Background checker runs every 10 seconds
- Storage and query engine health verified
- Status changes broadcast to all watchers
- Metrics exposed for monitoring
- Extensible health check interface

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/services/health.rs` | Create | Health service implementation |
| `ecsdb-server/src/services/mod.rs` | Modify | Export HealthServiceImpl |

## Testing Requirements
- [ ] Unit tests for status management
- [ ] Tests for Check RPC
- [ ] Tests for Watch streaming
- [ ] Tests for service-specific status
- [ ] Tests for health checker
- [ ] Integration tests with gRPC client
- [ ] Tests for unhealthy transitions

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Health checks work correctly
- [ ] Watch streaming works
- [ ] Metrics exposed
- [ ] Documentation added
- [ ] Code reviewed
