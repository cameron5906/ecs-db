# TICKET-16-011: Error Handling

## Metadata
- **Sprint:** 16
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-16-001, TICKET-16-010
- **Blocks:** TICKET-16-012

## Description
Implement comprehensive error handling for the client library including the ClientError enum, retry logic based on error types, and proper error context propagation. This provides a solid foundation for reliable client operations.

## Acceptance Criteria
- [ ] ClientError enum covers all error cases
- [ ] Errors map from gRPC Status correctly
- [ ] is_retryable() identifies transient errors
- [ ] Retry logic with exponential backoff
- [ ] Error context preserved through call stack
- [ ] User-friendly error messages
- [ ] Error categorization helpers

## Technical Details

### Data Structures

```rust
// src/error.rs
use std::time::Duration;
use thiserror::Error;
use tonic::{Code, Status};

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("Connection failed: {message}")]
    ConnectionFailed {
        message: String,
        #[source]
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    #[error("Connection closed unexpectedly")]
    ConnectionClosed,

    #[error("Request timed out after {duration:?}")]
    Timeout { duration: Duration },

    #[error("Entity not found: {id}")]
    EntityNotFound { id: String },

    #[error("Schema not found: {name}")]
    SchemaNotFound { name: String },

    #[error("Constraint not found: {name}")]
    ConstraintNotFound { name: String },

    #[error("Transaction {id} not found")]
    TransactionNotFound { id: u64 },

    #[error("Transaction {id} has expired")]
    TransactionExpired { id: u64 },

    #[error("Validation failed: {message}")]
    ValidationFailed { message: String },

    #[error("Constraint violation: {message}")]
    ConstraintViolation { message: String },

    #[error("Authentication failed: {message}")]
    AuthenticationFailed { message: String },

    #[error("Permission denied: {message}")]
    PermissionDenied { message: String },

    #[error("Rate limit exceeded, retry after {retry_after:?}")]
    RateLimited { retry_after: Option<Duration> },

    #[error("Server error: {message}")]
    ServerError { message: String, code: Option<String> },

    #[error("Invalid argument: {message}")]
    InvalidArgument { message: String },

    #[error("Serialization error: {message}")]
    Serialization { message: String },

    #[error("Deserialization error: {message}")]
    Deserialization { message: String },

    #[error("gRPC error: {status}")]
    Grpc {
        status: Status,
        retryable: bool,
    },

    #[error("Transport error: {0}")]
    Transport(#[from] tonic::transport::Error),

    #[error("Cancelled by client")]
    Cancelled,

    #[error("Max retries ({max_retries}) exceeded")]
    MaxRetriesExceeded {
        max_retries: u32,
        last_error: Box<ClientError>,
    },
}

impl ClientError {
    pub fn is_retryable(&self) -> bool {
        match self {
            ClientError::ConnectionFailed { .. } => true,
            ClientError::ConnectionClosed => true,
            ClientError::Timeout { .. } => true,
            ClientError::RateLimited { .. } => true,
            ClientError::Grpc { retryable, .. } => *retryable,
            ClientError::Transport(_) => true,
            _ => false,
        }
    }

    pub fn is_not_found(&self) -> bool {
        matches!(
            self,
            ClientError::EntityNotFound { .. }
                | ClientError::SchemaNotFound { .. }
                | ClientError::ConstraintNotFound { .. }
                | ClientError::TransactionNotFound { .. }
        )
    }

    pub fn is_auth_error(&self) -> bool {
        matches!(
            self,
            ClientError::AuthenticationFailed { .. }
                | ClientError::PermissionDenied { .. }
        )
    }

    pub fn is_client_error(&self) -> bool {
        matches!(
            self,
            ClientError::ValidationFailed { .. }
                | ClientError::InvalidArgument { .. }
                | ClientError::ConstraintViolation { .. }
        )
    }

    pub fn is_server_error(&self) -> bool {
        matches!(self, ClientError::ServerError { .. })
    }

    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            ClientError::RateLimited { retry_after } => *retry_after,
            _ => None,
        }
    }

    pub fn code(&self) -> Option<&str> {
        match self {
            ClientError::ServerError { code, .. } => code.as_deref(),
            ClientError::Grpc { status, .. } => Some(status.code().description()),
            _ => None,
        }
    }

    pub fn connection_failed(message: impl Into<String>) -> Self {
        ClientError::ConnectionFailed {
            message: message.into(),
            source: None,
        }
    }

    pub fn entity_not_found(id: impl Into<String>) -> Self {
        ClientError::EntityNotFound { id: id.into() }
    }

    pub fn schema_not_found(name: impl Into<String>) -> Self {
        ClientError::SchemaNotFound { name: name.into() }
    }

    pub fn constraint_not_found(name: impl Into<String>) -> Self {
        ClientError::ConstraintNotFound { name: name.into() }
    }

    pub fn validation_failed(message: impl Into<String>) -> Self {
        ClientError::ValidationFailed { message: message.into() }
    }

    pub fn invalid_argument(message: impl Into<String>) -> Self {
        ClientError::InvalidArgument { message: message.into() }
    }
}

impl From<Status> for ClientError {
    fn from(status: Status) -> Self {
        let message = status.message().to_string();
        let retryable = matches!(
            status.code(),
            Code::Unavailable | Code::DeadlineExceeded | Code::ResourceExhausted
        );

        match status.code() {
            Code::NotFound => {
                if message.contains("Entity") {
                    ClientError::EntityNotFound { id: message }
                } else if message.contains("Schema") {
                    ClientError::SchemaNotFound { name: message }
                } else if message.contains("Constraint") {
                    ClientError::ConstraintNotFound { name: message }
                } else if message.contains("Transaction") {
                    ClientError::TransactionNotFound { id: 0 }
                } else {
                    ClientError::EntityNotFound { id: message }
                }
            }
            Code::InvalidArgument => ClientError::InvalidArgument { message },
            Code::AlreadyExists => ClientError::ConstraintViolation { message },
            Code::Unauthenticated => ClientError::AuthenticationFailed { message },
            Code::PermissionDenied => ClientError::PermissionDenied { message },
            Code::ResourceExhausted => ClientError::RateLimited {
                retry_after: extract_retry_after(&status),
            },
            Code::DeadlineExceeded => ClientError::Timeout {
                duration: Duration::from_secs(0),
            },
            Code::Unavailable => ClientError::ConnectionFailed {
                message,
                source: None,
            },
            Code::Cancelled => ClientError::Cancelled,
            Code::FailedPrecondition => {
                if message.contains("expired") {
                    ClientError::TransactionExpired { id: 0 }
                } else {
                    ClientError::ValidationFailed { message }
                }
            }
            _ => ClientError::Grpc { status, retryable },
        }
    }
}

fn extract_retry_after(status: &Status) -> Option<Duration> {
    status
        .metadata()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .map(Duration::from_secs)
}

pub type ClientResult<T> = Result<T, ClientError>;

pub struct RetryPolicy {
    max_retries: u32,
    initial_backoff: Duration,
    max_backoff: Duration,
    multiplier: f64,
}

impl RetryPolicy {
    pub fn new(max_retries: u32) -> Self {
        Self {
            max_retries,
            initial_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_secs(10),
            multiplier: 2.0,
        }
    }

    pub fn with_backoff(mut self, initial: Duration, max: Duration, multiplier: f64) -> Self {
        self.initial_backoff = initial;
        self.max_backoff = max;
        self.multiplier = multiplier;
        self
    }

    pub async fn execute<F, Fut, T>(&self, mut f: F) -> ClientResult<T>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = ClientResult<T>>,
    {
        let mut attempt = 0;
        let mut last_error: Option<ClientError> = None;

        loop {
            match f().await {
                Ok(result) => return Ok(result),
                Err(e) => {
                    if !e.is_retryable() || attempt >= self.max_retries {
                        return Err(if attempt >= self.max_retries {
                            ClientError::MaxRetriesExceeded {
                                max_retries: self.max_retries,
                                last_error: Box::new(e),
                            }
                        } else {
                            e
                        });
                    }

                    let backoff = self.calculate_backoff(attempt, &e);
                    tracing::debug!(
                        "Retry attempt {} after {:?}, error: {}",
                        attempt + 1,
                        backoff,
                        e
                    );

                    tokio::time::sleep(backoff).await;
                    last_error = Some(e);
                    attempt += 1;
                }
            }
        }
    }

    fn calculate_backoff(&self, attempt: u32, error: &ClientError) -> Duration {
        if let Some(retry_after) = error.retry_after() {
            return retry_after;
        }

        let backoff_ms = self.initial_backoff.as_millis() as f64
            * self.multiplier.powi(attempt as i32);
        let capped_ms = backoff_ms.min(self.max_backoff.as_millis() as f64);

        let jitter = rand::random::<f64>() * 0.3 * capped_ms;
        Duration::from_millis((capped_ms + jitter) as u64)
    }
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self::new(3)
    }
}
```

### Usage Example

```rust
use ecsdb_client::{ClientError, RetryPolicy, ClientResult};

async fn example() -> ClientResult<()> {
    let result: ClientResult<Entity> = client.entity().get(id).await;

    match result {
        Ok(entity) => println!("Found: {:?}", entity),
        Err(ClientError::EntityNotFound { id }) => {
            println!("Entity {} not found", id);
        }
        Err(e) if e.is_retryable() => {
            println!("Transient error, will retry: {}", e);
        }
        Err(e) if e.is_auth_error() => {
            println!("Auth error, check credentials: {}", e);
        }
        Err(e) => {
            println!("Unexpected error: {}", e);
        }
    }

    let policy = RetryPolicy::new(5)
        .with_backoff(
            Duration::from_millis(100),
            Duration::from_secs(30),
            2.0,
        );

    let entity = policy.execute(|| async {
        client.entity().get(id).await
    }).await?;

    Ok(())
}
```

### Implementation Notes
- Error types are strongly typed for pattern matching
- is_retryable() enables automatic retry decisions
- Status conversion extracts meaningful error types
- RetryPolicy provides configurable retry with backoff
- Jitter prevents thundering herd on retries
- retry_after respects server-specified delays
- MaxRetriesExceeded preserves last error for debugging

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/error.rs` | Modify | Enhanced error types |
| `ecsdb-client/src/retry.rs` | Create | Retry policy implementation |
| `ecsdb-client/src/lib.rs` | Modify | Export RetryPolicy |
| `ecsdb-client/Cargo.toml` | Modify | Add rand dependency |

## Testing Requirements
- [ ] Unit tests for error categorization
- [ ] Unit tests for Status conversion
- [ ] Tests for is_retryable()
- [ ] Tests for backoff calculation
- [ ] Tests for retry policy execution
- [ ] Tests for jitter
- [ ] Integration tests with actual errors

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Error messages are helpful
- [ ] Retry logic works correctly
- [ ] Documentation added
- [ ] Code reviewed
