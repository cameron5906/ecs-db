# TICKET-15-019: Error Handling Standardization

## Metadata
- **Sprint:** 15
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-15-001, TICKET-15-002
- **Blocks:** TICKET-16-001

## Description
Implement standardized error handling across all gRPC services. This includes consistent error codes, detailed error messages, error metadata, and proper error chain propagation. Critical for client debugging and operational troubleshooting.

## Acceptance Criteria
- [ ] Consistent gRPC status codes for all error types
- [ ] Detailed error messages with context
- [ ] Error metadata for programmatic handling
- [ ] Error chain preservation from internal errors
- [ ] Request ID in all error responses
- [ ] Error logging with appropriate levels
- [ ] No sensitive information leaked in errors
- [ ] Client-friendly error format

## Technical Details

### Error Types

```rust
// src/error.rs
use tonic::{Code, Status};
use std::collections::HashMap;

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("Entity not found: {id}")]
    EntityNotFound { id: String },

    #[error("Entity already exists: {id}")]
    EntityAlreadyExists { id: String },

    #[error("Schema not found: {name}")]
    SchemaNotFound { name: String },

    #[error("Schema validation failed: {message}")]
    SchemaValidation { message: String, field: Option<String> },

    #[error("Constraint violation: {constraint}")]
    ConstraintViolation { constraint: String, details: String },

    #[error("Transaction not found: {id}")]
    TransactionNotFound { id: u64 },

    #[error("Transaction expired: {id}")]
    TransactionExpired { id: u64 },

    #[error("Transaction conflict: {message}")]
    TransactionConflict { message: String },

    #[error("Invalid argument: {field} - {message}")]
    InvalidArgument { field: String, message: String },

    #[error("Query error: {message}")]
    QueryError { message: String },

    #[error("Storage error: {message}")]
    Storage { message: String, recoverable: bool },

    #[error("Internal error: {message}")]
    Internal { message: String },

    #[error("Rate limited")]
    RateLimited { retry_after_secs: Option<u32> },

    #[error("Authentication required")]
    Unauthenticated { message: String },

    #[error("Permission denied: {permission}")]
    PermissionDenied { permission: String },

    #[error("Resource exhausted: {resource}")]
    ResourceExhausted { resource: String },
}

impl ServerError {
    pub fn grpc_code(&self) -> Code {
        match self {
            ServerError::EntityNotFound { .. } => Code::NotFound,
            ServerError::EntityAlreadyExists { .. } => Code::AlreadyExists,
            ServerError::SchemaNotFound { .. } => Code::NotFound,
            ServerError::SchemaValidation { .. } => Code::InvalidArgument,
            ServerError::ConstraintViolation { .. } => Code::FailedPrecondition,
            ServerError::TransactionNotFound { .. } => Code::NotFound,
            ServerError::TransactionExpired { .. } => Code::DeadlineExceeded,
            ServerError::TransactionConflict { .. } => Code::Aborted,
            ServerError::InvalidArgument { .. } => Code::InvalidArgument,
            ServerError::QueryError { .. } => Code::InvalidArgument,
            ServerError::Storage { recoverable: true, .. } => Code::Unavailable,
            ServerError::Storage { recoverable: false, .. } => Code::Internal,
            ServerError::Internal { .. } => Code::Internal,
            ServerError::RateLimited { .. } => Code::ResourceExhausted,
            ServerError::Unauthenticated { .. } => Code::Unauthenticated,
            ServerError::PermissionDenied { .. } => Code::PermissionDenied,
            ServerError::ResourceExhausted { .. } => Code::ResourceExhausted,
        }
    }

    pub fn error_type(&self) -> &'static str {
        match self {
            ServerError::EntityNotFound { .. } => "ENTITY_NOT_FOUND",
            ServerError::EntityAlreadyExists { .. } => "ENTITY_ALREADY_EXISTS",
            ServerError::SchemaNotFound { .. } => "SCHEMA_NOT_FOUND",
            ServerError::SchemaValidation { .. } => "SCHEMA_VALIDATION_FAILED",
            ServerError::ConstraintViolation { .. } => "CONSTRAINT_VIOLATION",
            ServerError::TransactionNotFound { .. } => "TRANSACTION_NOT_FOUND",
            ServerError::TransactionExpired { .. } => "TRANSACTION_EXPIRED",
            ServerError::TransactionConflict { .. } => "TRANSACTION_CONFLICT",
            ServerError::InvalidArgument { .. } => "INVALID_ARGUMENT",
            ServerError::QueryError { .. } => "QUERY_ERROR",
            ServerError::Storage { .. } => "STORAGE_ERROR",
            ServerError::Internal { .. } => "INTERNAL_ERROR",
            ServerError::RateLimited { .. } => "RATE_LIMITED",
            ServerError::Unauthenticated { .. } => "UNAUTHENTICATED",
            ServerError::PermissionDenied { .. } => "PERMISSION_DENIED",
            ServerError::ResourceExhausted { .. } => "RESOURCE_EXHAUSTED",
        }
    }

    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            ServerError::Storage { recoverable: true, .. }
                | ServerError::RateLimited { .. }
                | ServerError::TransactionConflict { .. }
        )
    }

    pub fn metadata(&self) -> HashMap<String, String> {
        let mut meta = HashMap::new();
        meta.insert("error_type".to_string(), self.error_type().to_string());
        meta.insert("retryable".to_string(), self.is_retryable().to_string());

        match self {
            ServerError::EntityNotFound { id } => {
                meta.insert("entity_id".to_string(), id.clone());
            }
            ServerError::SchemaValidation { field, .. } => {
                if let Some(f) = field {
                    meta.insert("field".to_string(), f.clone());
                }
            }
            ServerError::ConstraintViolation { constraint, .. } => {
                meta.insert("constraint".to_string(), constraint.clone());
            }
            ServerError::TransactionNotFound { id } | ServerError::TransactionExpired { id } => {
                meta.insert("transaction_id".to_string(), id.to_string());
            }
            ServerError::InvalidArgument { field, .. } => {
                meta.insert("field".to_string(), field.clone());
            }
            ServerError::RateLimited { retry_after_secs } => {
                if let Some(secs) = retry_after_secs {
                    meta.insert("retry_after_secs".to_string(), secs.to_string());
                }
            }
            ServerError::PermissionDenied { permission } => {
                meta.insert("required_permission".to_string(), permission.clone());
            }
            _ => {}
        }

        meta
    }
}
```

### Status Conversion

```rust
impl From<ServerError> for Status {
    fn from(error: ServerError) -> Self {
        let code = error.grpc_code();
        let message = error.to_string();

        let mut status = Status::new(code, message);

        // Add metadata
        for (key, value) in error.metadata() {
            if let Ok(meta_value) = tonic::metadata::MetadataValue::try_from(&value) {
                status.metadata_mut().insert(
                    format!("x-ecsdb-{}", key).parse().unwrap(),
                    meta_value,
                );
            }
        }

        status
    }
}

pub trait IntoStatus {
    fn into_status(self) -> Status;
    fn into_status_with_request_id(self, request_id: &str) -> Status;
}

impl<E: Into<ServerError>> IntoStatus for E {
    fn into_status(self) -> Status {
        self.into().into()
    }

    fn into_status_with_request_id(self, request_id: &str) -> Status {
        let mut status: Status = self.into().into();

        if let Ok(meta_value) = tonic::metadata::MetadataValue::try_from(request_id) {
            status.metadata_mut().insert(
                "x-ecsdb-request-id".parse().unwrap(),
                meta_value,
            );
        }

        status
    }
}
```

### Error Details Proto

```protobuf
// proto/error_details.proto
syntax = "proto3";
package ecsdb.v1;

message ErrorDetails {
    string error_type = 1;
    string message = 2;
    string request_id = 3;
    bool retryable = 4;
    map<string, string> metadata = 5;
    repeated FieldViolation field_violations = 6;
}

message FieldViolation {
    string field = 1;
    string description = 2;
}
```

### Error Logging

```rust
pub fn log_error(error: &ServerError, request_id: &str, method: &str) {
    match error.grpc_code() {
        Code::Internal | Code::Unknown => {
            tracing::error!(
                request_id = %request_id,
                method = %method,
                error_type = %error.error_type(),
                "Internal error: {}",
                error
            );
        }
        Code::Unauthenticated | Code::PermissionDenied => {
            tracing::warn!(
                request_id = %request_id,
                method = %method,
                error_type = %error.error_type(),
                "Security error: {}",
                error
            );
        }
        Code::NotFound | Code::AlreadyExists | Code::InvalidArgument => {
            tracing::debug!(
                request_id = %request_id,
                method = %method,
                error_type = %error.error_type(),
                "Client error: {}",
                error
            );
        }
        _ => {
            tracing::info!(
                request_id = %request_id,
                method = %method,
                error_type = %error.error_type(),
                "Request error: {}",
                error
            );
        }
    }
}
```

### Service Error Handling Pattern

```rust
impl EntityServiceImpl {
    async fn handle_request<T, F, Fut>(
        &self,
        request: Request<T>,
        handler: F,
    ) -> Result<Response<T::Output>, Status>
    where
        F: FnOnce(T, RequestContext) -> Fut,
        Fut: std::future::Future<Output = Result<T::Output, ServerError>>,
        T: RequestWithContext,
    {
        let request_id = extract_or_generate_request_id(&request);
        let method = std::any::type_name::<T>();
        let ctx = RequestContext::new(&request_id);

        match handler(request.into_inner(), ctx).await {
            Ok(response) => Ok(Response::new(response)),
            Err(error) => {
                log_error(&error, &request_id, method);
                Err(error.into_status_with_request_id(&request_id))
            }
        }
    }
}

fn extract_or_generate_request_id<T>(request: &Request<T>) -> String {
    request
        .metadata()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .map(String::from)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
}
```

### Error Recovery Helpers

```rust
impl ServerError {
    pub fn recovery_hint(&self) -> Option<&'static str> {
        match self {
            ServerError::TransactionConflict { .. } => {
                Some("Retry the transaction with fresh data")
            }
            ServerError::RateLimited { .. } => {
                Some("Wait and retry with exponential backoff")
            }
            ServerError::Storage { recoverable: true, .. } => {
                Some("Retry the operation")
            }
            ServerError::SchemaValidation { .. } => {
                Some("Check the entity state against the schema requirements")
            }
            ServerError::ConstraintViolation { .. } => {
                Some("Ensure unique constraints are satisfied")
            }
            _ => None,
        }
    }
}
```

### Implementation Notes
- Every error gets a unique request ID for tracing
- Error types map consistently to gRPC codes
- Metadata provides structured error information
- Internal errors are logged but sanitized for clients
- Retryable errors are clearly marked
- Recovery hints help clients handle errors

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/error.rs` | Create | Error types and handling |
| `ecsdb-proto/proto/error_details.proto` | Create | Error detail messages |
| `ecsdb-server/src/services/*.rs` | Modify | Use standardized errors |

## Testing Requirements
- [ ] Unit tests for error code mapping
- [ ] Unit tests for metadata generation
- [ ] Tests for error logging levels
- [ ] Tests for request ID propagation
- [ ] Integration tests for error responses
- [ ] Tests that no secrets leak in errors

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Errors are consistent across services
- [ ] Client can parse error metadata
- [ ] Documentation added
- [ ] Code reviewed
