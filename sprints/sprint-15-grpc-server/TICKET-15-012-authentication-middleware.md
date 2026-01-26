# TICKET-15-012: Authentication Middleware

## Metadata
- **Sprint:** 15
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-15-002, TICKET-15-010
- **Blocks:** TICKET-15-015

## Description
Implement optional authentication middleware for the gRPC server. When enabled, validates bearer tokens from request metadata, supports token-based authentication with permissions, and provides authentication context to service handlers.

## Acceptance Criteria
- [ ] Authentication can be enabled/disabled via config
- [ ] Bearer token extraction from gRPC metadata
- [ ] Token validation against configured tokens
- [ ] Permission checking per RPC method
- [ ] Authentication context available to handlers
- [ ] Proper error responses (UNAUTHENTICATED, PERMISSION_DENIED)
- [ ] Token refresh/reload without restart
- [ ] Audit logging of auth events

## Technical Details

### Data Structures

```rust
// src/middleware/auth.rs
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::sync::RwLock;
use tonic::{Request, Status};
use tower::{Layer, Service};

#[derive(Debug, Clone)]
pub struct AuthToken {
    pub token_hash: String,
    pub name: String,
    pub permissions: HashSet<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub expires_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl AuthToken {
    pub fn new(token: &str, name: &str, permissions: Vec<String>) -> Self {
        use sha2::{Sha256, Digest};
        let mut hasher = Sha256::new();
        hasher.update(token.as_bytes());
        let hash = format!("{:x}", hasher.finalize());

        Self {
            token_hash: hash,
            name: name.to_string(),
            permissions: permissions.into_iter().collect(),
            created_at: chrono::Utc::now(),
            expires_at: None,
        }
    }

    pub fn is_expired(&self) -> bool {
        self.expires_at
            .map(|exp| chrono::Utc::now() > exp)
            .unwrap_or(false)
    }

    pub fn has_permission(&self, permission: &str) -> bool {
        self.permissions.contains("*") || self.permissions.contains(permission)
    }
}

#[derive(Debug, Clone)]
pub struct AuthContext {
    pub token_name: String,
    pub permissions: HashSet<String>,
    pub authenticated_at: chrono::DateTime<chrono::Utc>,
}

pub struct TokenStore {
    tokens: RwLock<HashMap<String, AuthToken>>,
}

impl TokenStore {
    pub fn new() -> Self {
        Self {
            tokens: RwLock::new(HashMap::new()),
        }
    }

    pub async fn add_token(&self, token: &str, name: &str, permissions: Vec<String>) {
        let auth_token = AuthToken::new(token, name, permissions);
        let mut tokens = self.tokens.write().await;
        tokens.insert(auth_token.token_hash.clone(), auth_token);
    }

    pub async fn validate(&self, token: &str) -> Option<AuthToken> {
        use sha2::{Sha256, Digest};
        let mut hasher = Sha256::new();
        hasher.update(token.as_bytes());
        let hash = format!("{:x}", hasher.finalize());

        let tokens = self.tokens.read().await;
        tokens.get(&hash).filter(|t| !t.is_expired()).cloned()
    }

    pub async fn remove_token(&self, token_hash: &str) {
        let mut tokens = self.tokens.write().await;
        tokens.remove(token_hash);
    }

    pub async fn load_from_file(&self, path: &std::path::Path) -> Result<usize, AuthError> {
        let contents = std::fs::read_to_string(path)
            .map_err(|e| AuthError::TokenFileRead(e.to_string()))?;

        #[derive(serde::Deserialize)]
        struct TokenEntry {
            token: String,
            name: String,
            permissions: Vec<String>,
        }

        let entries: Vec<TokenEntry> = serde_json::from_str(&contents)
            .map_err(|e| AuthError::TokenFileParse(e.to_string()))?;

        let count = entries.len();
        for entry in entries {
            self.add_token(&entry.token, &entry.name, entry.permissions).await;
        }

        Ok(count)
    }

    pub async fn reload_from_file(&self, path: &std::path::Path) -> Result<usize, AuthError> {
        {
            let mut tokens = self.tokens.write().await;
            tokens.clear();
        }
        self.load_from_file(path).await
    }
}

#[derive(Clone)]
pub struct AuthLayer {
    enabled: bool,
    token_store: Arc<TokenStore>,
    method_permissions: Arc<HashMap<String, String>>,
}

impl AuthLayer {
    pub fn new(enabled: bool, token_store: Arc<TokenStore>) -> Self {
        Self {
            enabled,
            token_store,
            method_permissions: Arc::new(Self::default_permissions()),
        }
    }

    fn default_permissions() -> HashMap<String, String> {
        let mut perms = HashMap::new();

        perms.insert("/ecsdb.v1.EntityService/GetEntity".to_string(), "entity:read".to_string());
        perms.insert("/ecsdb.v1.EntityService/CreateEntity".to_string(), "entity:write".to_string());
        perms.insert("/ecsdb.v1.EntityService/UpdateEntity".to_string(), "entity:write".to_string());
        perms.insert("/ecsdb.v1.EntityService/DeleteEntity".to_string(), "entity:delete".to_string());

        perms.insert("/ecsdb.v1.QueryService/Query".to_string(), "query:read".to_string());
        perms.insert("/ecsdb.v1.QueryService/QueryCount".to_string(), "query:read".to_string());
        perms.insert("/ecsdb.v1.QueryService/QueryExists".to_string(), "query:read".to_string());

        perms.insert("/ecsdb.v1.SchemaService/RegisterSchema".to_string(), "schema:write".to_string());
        perms.insert("/ecsdb.v1.SchemaService/GetSchema".to_string(), "schema:read".to_string());
        perms.insert("/ecsdb.v1.SchemaService/ListSchemas".to_string(), "schema:read".to_string());
        perms.insert("/ecsdb.v1.SchemaService/DeprecateSchema".to_string(), "schema:write".to_string());

        perms.insert("/ecsdb.v1.TransactionService/BeginTransaction".to_string(), "transaction:write".to_string());
        perms.insert("/ecsdb.v1.TransactionService/Commit".to_string(), "transaction:write".to_string());
        perms.insert("/ecsdb.v1.TransactionService/Rollback".to_string(), "transaction:write".to_string());

        perms.insert("/grpc.health.v1.Health/Check".to_string(), "health:read".to_string());
        perms.insert("/grpc.health.v1.Health/Watch".to_string(), "health:read".to_string());

        perms
    }
}

impl<S> Layer<S> for AuthLayer {
    type Service = AuthMiddleware<S>;

    fn layer(&self, inner: S) -> Self::Service {
        AuthMiddleware {
            inner,
            enabled: self.enabled,
            token_store: Arc::clone(&self.token_store),
            method_permissions: Arc::clone(&self.method_permissions),
        }
    }
}

#[derive(Clone)]
pub struct AuthMiddleware<S> {
    inner: S,
    enabled: bool,
    token_store: Arc<TokenStore>,
    method_permissions: Arc<HashMap<String, String>>,
}

impl<S, B> Service<http::Request<B>> for AuthMiddleware<S>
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
        if !self.enabled {
            let mut inner = self.inner.clone();
            return Box::pin(async move { inner.call(req).await });
        }

        let mut inner = self.inner.clone();
        let token_store = Arc::clone(&self.token_store);
        let method_permissions = Arc::clone(&self.method_permissions);
        let path = req.uri().path().to_string();

        Box::pin(async move {
            let token = extract_bearer_token(&req);

            let auth_result = match token {
                Some(t) => token_store.validate(&t).await,
                None => None,
            };

            let auth_token = match auth_result {
                Some(t) => t,
                None => {
                    tracing::warn!("Authentication failed for {}", path);
                    return Ok(Status::unauthenticated("Invalid or missing authentication token")
                        .into_http());
                }
            };

            if let Some(required_permission) = method_permissions.get(&path) {
                if !auth_token.has_permission(required_permission) {
                    tracing::warn!(
                        "Permission denied for {} calling {} (needs {})",
                        auth_token.name,
                        path,
                        required_permission
                    );
                    return Ok(Status::permission_denied(
                        format!("Missing permission: {}", required_permission)
                    ).into_http());
                }
            }

            tracing::debug!("Authenticated {} for {}", auth_token.name, path);

            inner.call(req).await
        })
    }
}

fn extract_bearer_token<B>(req: &http::Request<B>) -> Option<String> {
    let auth_header = req.headers().get("authorization")?;
    let auth_str = auth_header.to_str().ok()?;

    if auth_str.starts_with("Bearer ") {
        Some(auth_str[7..].to_string())
    } else {
        None
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("Failed to read token file: {0}")]
    TokenFileRead(String),

    #[error("Failed to parse token file: {0}")]
    TokenFileParse(String),

    #[error("Token validation failed")]
    ValidationFailed,

    #[error("Permission denied: {0}")]
    PermissionDenied(String),
}

trait StatusExt {
    fn into_http(self) -> http::Response<tonic::body::BoxBody>;
}

impl StatusExt for Status {
    fn into_http(self) -> http::Response<tonic::body::BoxBody> {
        let (parts, _) = http::Response::new(()).into_parts();
        let body = tonic::body::BoxBody::default();
        let mut response = http::Response::from_parts(parts, body);
        *response.status_mut() = http::StatusCode::OK;
        response
    }
}
```

### Token File Format

```json
[
  {
    "token": "secret-token-1",
    "name": "admin",
    "permissions": ["*"]
  },
  {
    "token": "secret-token-2",
    "name": "reader",
    "permissions": ["entity:read", "query:read", "schema:read", "health:read"]
  },
  {
    "token": "secret-token-3",
    "name": "writer",
    "permissions": ["entity:read", "entity:write", "query:read", "transaction:write"]
  }
]
```

### Permission Model

| Permission | Description |
|------------|-------------|
| `*` | Superuser - all permissions |
| `entity:read` | Read entities |
| `entity:write` | Create/update entities |
| `entity:delete` | Delete entities |
| `query:read` | Execute queries |
| `schema:read` | Read schemas |
| `schema:write` | Register/deprecate schemas |
| `transaction:write` | Manage transactions |
| `health:read` | Health checks |

### Implementation Notes
- Tokens are hashed with SHA-256 for secure storage
- Bearer token extracted from `authorization` header
- Method permissions map gRPC method to required permission
- Wildcard permission (`*`) grants all access
- Token expiration is optional
- Token store can be reloaded without restart
- All auth events are logged for audit

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/middleware/auth.rs` | Create | Auth middleware implementation |
| `ecsdb-server/src/middleware/mod.rs` | Modify | Export AuthLayer |
| `ecsdb-server/Cargo.toml` | Modify | Add sha2 dependency |

## Testing Requirements
- [ ] Unit tests for token hashing
- [ ] Unit tests for token validation
- [ ] Unit tests for permission checking
- [ ] Tests for bearer token extraction
- [ ] Tests for token expiration
- [ ] Integration tests with gRPC calls
- [ ] Tests for token file loading

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Authentication works correctly
- [ ] Permission checking works
- [ ] Audit logging in place
- [ ] Documentation added
- [ ] Code reviewed
