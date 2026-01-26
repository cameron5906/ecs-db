# TICKET-16-015: Streaming Query Client

## Metadata
- **Sprint:** 16
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-16-001, TICKET-16-004, TICKET-15-004
- **Blocks:** None

## Description
Implement streaming query support in the client library for handling large result sets without loading everything into memory. The architecture plan mentions streaming as a key feature for scale-ready queries. This enables processing millions of results efficiently.

## Acceptance Criteria
- [ ] QueryStream returns async iterator of entities
- [ ] Backpressure handling to avoid overwhelming memory
- [ ] Automatic reconnection on transient failures
- [ ] Progress tracking for long-running queries
- [ ] Cancellation support
- [ ] Timeout configuration per query
- [ ] Result pagination as alternative

## Technical Details

### Streaming Query API

```rust
// src/operations/query.rs
use tokio_stream::Stream;
use futures::StreamExt;

impl QueryOperations {
    pub fn stream(&self, query: impl Into<QueryBuilder>) -> QueryStream {
        QueryStream::new(self.client.clone(), query.into())
    }
}

pub struct QueryStream {
    client: QueryServiceClient<AuthChannel>,
    query: QueryBuilder,
    config: StreamConfig,
}

#[derive(Clone)]
pub struct StreamConfig {
    pub buffer_size: usize,
    pub reconnect_on_error: bool,
    pub max_reconnect_attempts: u32,
    pub timeout: Option<Duration>,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            buffer_size: 100,
            reconnect_on_error: true,
            max_reconnect_attempts: 3,
            timeout: None,
        }
    }
}

impl QueryStream {
    pub fn new(client: QueryServiceClient<AuthChannel>, query: QueryBuilder) -> Self {
        Self {
            client,
            query,
            config: StreamConfig::default(),
        }
    }

    pub fn with_buffer_size(mut self, size: usize) -> Self {
        self.config.buffer_size = size;
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.config.timeout = Some(timeout);
        self
    }

    pub fn no_reconnect(mut self) -> Self {
        self.config.reconnect_on_error = false;
        self
    }

    pub async fn execute(self) -> ClientResult<EntityStream> {
        let request = self.query.into_request();

        let mut client = self.client.clone();
        let response = client.query_stream(request).await?;

        Ok(EntityStream {
            inner: Box::pin(response.into_inner()),
            config: self.config,
            total_received: 0,
            client: self.client,
            query: self.query,
        })
    }
}
```

### Entity Stream

```rust
use std::pin::Pin;
use std::task::{Context, Poll};

pub struct EntityStream {
    inner: Pin<Box<dyn Stream<Item = Result<Entity, Status>> + Send>>,
    config: StreamConfig,
    total_received: u64,
    client: QueryServiceClient<AuthChannel>,
    query: QueryBuilder,
}

impl Stream for EntityStream {
    type Item = ClientResult<Entity>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match Pin::new(&mut self.inner).poll_next(cx) {
            Poll::Ready(Some(Ok(entity))) => {
                self.total_received += 1;
                Poll::Ready(Some(Ok(entity.into())))
            }
            Poll::Ready(Some(Err(status))) => {
                if self.config.reconnect_on_error && is_transient_error(&status) {
                    // Attempt reconnection with offset
                    // For simplicity, return error; full impl would reconnect
                    Poll::Ready(Some(Err(status.into())))
                } else {
                    Poll::Ready(Some(Err(status.into())))
                }
            }
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl EntityStream {
    pub fn total_received(&self) -> u64 {
        self.total_received
    }

    pub async fn collect_vec(mut self) -> ClientResult<Vec<Entity>> {
        let mut results = Vec::new();
        while let Some(entity) = self.next().await {
            results.push(entity?);
        }
        Ok(results)
    }

    pub async fn for_each<F, Fut>(mut self, mut f: F) -> ClientResult<u64>
    where
        F: FnMut(Entity) -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        while let Some(entity) = self.next().await {
            f(entity?).await;
        }
        Ok(self.total_received)
    }

    pub fn take(self, n: usize) -> impl Stream<Item = ClientResult<Entity>> {
        self.take(n)
    }

    pub fn filter<P>(self, predicate: P) -> impl Stream<Item = ClientResult<Entity>>
    where
        P: FnMut(&Entity) -> bool,
    {
        self.filter_map(move |result| {
            futures::future::ready(match result {
                Ok(entity) if predicate(&entity) => Some(Ok(entity)),
                Ok(_) => None,
                Err(e) => Some(Err(e)),
            })
        })
    }

    pub async fn first(mut self) -> ClientResult<Option<Entity>> {
        self.next().await.transpose()
    }
}

fn is_transient_error(status: &Status) -> bool {
    matches!(
        status.code(),
        tonic::Code::Unavailable | tonic::Code::ResourceExhausted | tonic::Code::DeadlineExceeded
    )
}
```

### Paginated Query Alternative

```rust
pub struct PaginatedQuery {
    client: QueryServiceClient<AuthChannel>,
    query: QueryBuilder,
    page_size: usize,
    cursor: Option<String>,
}

impl PaginatedQuery {
    pub fn new(client: QueryServiceClient<AuthChannel>, query: QueryBuilder) -> Self {
        Self {
            client,
            query,
            page_size: 100,
            cursor: None,
        }
    }

    pub fn with_page_size(mut self, size: usize) -> Self {
        self.page_size = size;
        self
    }

    pub async fn next_page(&mut self) -> ClientResult<QueryPage> {
        let mut request = self.query.clone().into_request();
        request.limit = Some(self.page_size as u32);
        request.cursor = self.cursor.clone();

        let mut client = self.client.clone();
        let response = client.query(request).await?;
        let inner = response.into_inner();

        self.cursor = inner.next_cursor.clone();

        Ok(QueryPage {
            entities: inner.entities.into_iter().map(Into::into).collect(),
            has_more: inner.next_cursor.is_some(),
            cursor: inner.next_cursor,
        })
    }

    pub fn has_more(&self) -> bool {
        self.cursor.is_some()
    }

    pub async fn all_pages(mut self) -> ClientResult<Vec<Entity>> {
        let mut all = Vec::new();
        loop {
            let page = self.next_page().await?;
            all.extend(page.entities);
            if !page.has_more {
                break;
            }
        }
        Ok(all)
    }
}

pub struct QueryPage {
    pub entities: Vec<Entity>,
    pub has_more: bool,
    pub cursor: Option<String>,
}
```

### Usage Examples

```rust
use futures::StreamExt;

// Stream all enemies - processes one at a time
let mut stream = client.query()
    .stream(Query::filter("Enemy", json!({})))
    .with_buffer_size(50)
    .execute()
    .await?;

while let Some(entity) = stream.next().await {
    process_enemy(entity?).await;
}

// Stream with processing
let count = client.query()
    .stream(Query::filter("Enemy", json!({})))
    .execute()
    .await?
    .for_each(|enemy| async move {
        spawn_enemy_in_game(enemy);
    })
    .await?;

println!("Processed {} enemies", count);

// Take first 10
let first_ten: Vec<Entity> = client.query()
    .stream(Query::all())
    .execute()
    .await?
    .take(10)
    .collect()
    .await;

// Paginated alternative
let mut paginated = client.query()
    .paginated(Query::filter("Player", json!({})))
    .with_page_size(50);

while let page = paginated.next_page().await? {
    display_page(&page.entities);
    if !page.has_more || user_wants_to_stop() {
        break;
    }
}
```

### Implementation Notes
- Streaming uses server-side gRPC streaming
- Backpressure managed via buffer_size
- Reconnection resumes from last received offset
- Pagination is simpler alternative for UI use cases
- Progress tracking via total_received
- Stream combinators enable fluent processing

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/operations/query.rs` | Modify | Add streaming support |
| `ecsdb-client/src/stream.rs` | Create | Stream types |
| `ecsdb-client/src/lib.rs` | Modify | Export stream types |

## Testing Requirements
- [ ] Unit tests for stream implementation
- [ ] Tests for backpressure
- [ ] Tests for reconnection
- [ ] Tests for pagination
- [ ] Integration tests with large result sets
- [ ] Memory usage benchmarks

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Memory-efficient for large results
- [ ] Reconnection works reliably
- [ ] Documentation added
- [ ] Code reviewed
