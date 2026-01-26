# TICKET-16-016: Client-Side Caching

## Metadata
- **Sprint:** 16
- **Priority:** P2
- **Complexity:** M
- **Depends On:** TICKET-16-001, TICKET-16-002, TICKET-16-003
- **Blocks:** None

## Description
Implement optional client-side caching for frequently accessed entities. This reduces server round-trips for hot data and improves read performance for applications with repeated access patterns. Cache invalidation is handled via TTL and explicit invalidation.

## Acceptance Criteria
- [ ] LRU cache for entities by ID
- [ ] Configurable cache size and TTL
- [ ] Automatic cache population on reads
- [ ] Cache invalidation on writes
- [ ] Cache bypass option for consistency-critical reads
- [ ] Cache statistics (hits, misses, evictions)
- [ ] Thread-safe implementation
- [ ] Optional query result caching

## Technical Details

### Cache Configuration

```rust
// src/cache.rs
use std::sync::Arc;
use std::time::{Duration, Instant};
use parking_lot::RwLock;
use lru::LruCache;

#[derive(Clone)]
pub struct CacheConfig {
    pub enabled: bool,
    pub max_entities: usize,
    pub entity_ttl: Duration,
    pub cache_queries: bool,
    pub query_cache_size: usize,
    pub query_ttl: Duration,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_entities: 10_000,
            entity_ttl: Duration::from_secs(60),
            cache_queries: false,
            query_cache_size: 100,
            query_ttl: Duration::from_secs(30),
        }
    }
}

impl CacheConfig {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Default::default()
        }
    }

    pub fn with_size(mut self, max_entities: usize) -> Self {
        self.max_entities = max_entities;
        self
    }

    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.entity_ttl = ttl;
        self
    }
}
```

### Entity Cache

```rust
pub struct EntityCache {
    config: CacheConfig,
    entities: RwLock<LruCache<EntityId, CachedEntity>>,
    queries: RwLock<LruCache<String, CachedQueryResult>>,
    stats: CacheStats,
}

struct CachedEntity {
    entity: Entity,
    cached_at: Instant,
    version: u64,
}

struct CachedQueryResult {
    results: Vec<Entity>,
    cached_at: Instant,
    query_hash: String,
}

#[derive(Default)]
pub struct CacheStats {
    hits: AtomicU64,
    misses: AtomicU64,
    evictions: AtomicU64,
    invalidations: AtomicU64,
}

impl EntityCache {
    pub fn new(config: CacheConfig) -> Self {
        let entities = if config.enabled {
            LruCache::new(std::num::NonZeroUsize::new(config.max_entities).unwrap())
        } else {
            LruCache::new(std::num::NonZeroUsize::new(1).unwrap())
        };

        let queries = LruCache::new(
            std::num::NonZeroUsize::new(config.query_cache_size.max(1)).unwrap()
        );

        Self {
            config,
            entities: RwLock::new(entities),
            queries: RwLock::new(queries),
            stats: CacheStats::default(),
        }
    }

    pub fn get(&self, id: &EntityId) -> Option<Entity> {
        if !self.config.enabled {
            return None;
        }

        let mut cache = self.entities.write();
        if let Some(cached) = cache.get(id) {
            if cached.cached_at.elapsed() < self.config.entity_ttl {
                self.stats.hits.fetch_add(1, Ordering::Relaxed);
                return Some(cached.entity.clone());
            } else {
                cache.pop(id);
                self.stats.evictions.fetch_add(1, Ordering::Relaxed);
            }
        }

        self.stats.misses.fetch_add(1, Ordering::Relaxed);
        None
    }

    pub fn put(&self, entity: Entity) {
        if !self.config.enabled {
            return;
        }

        let mut cache = self.entities.write();
        cache.put(entity.id, CachedEntity {
            entity,
            cached_at: Instant::now(),
            version: 0, // Would come from entity metadata
        });
    }

    pub fn put_many(&self, entities: impl IntoIterator<Item = Entity>) {
        if !self.config.enabled {
            return;
        }

        let mut cache = self.entities.write();
        for entity in entities {
            cache.put(entity.id, CachedEntity {
                entity,
                cached_at: Instant::now(),
                version: 0,
            });
        }
    }

    pub fn invalidate(&self, id: &EntityId) {
        let mut cache = self.entities.write();
        if cache.pop(id).is_some() {
            self.stats.invalidations.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn invalidate_many(&self, ids: impl IntoIterator<Item = EntityId>) {
        let mut cache = self.entities.write();
        for id in ids {
            if cache.pop(&id).is_some() {
                self.stats.invalidations.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub fn clear(&self) {
        let mut entities = self.entities.write();
        entities.clear();
        let mut queries = self.queries.write();
        queries.clear();
    }

    pub fn stats(&self) -> CacheStatistics {
        CacheStatistics {
            hits: self.stats.hits.load(Ordering::Relaxed),
            misses: self.stats.misses.load(Ordering::Relaxed),
            evictions: self.stats.evictions.load(Ordering::Relaxed),
            invalidations: self.stats.invalidations.load(Ordering::Relaxed),
            size: self.entities.read().len(),
            max_size: self.config.max_entities,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CacheStatistics {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub invalidations: u64,
    pub size: usize,
    pub max_size: usize,
}

impl CacheStatistics {
    pub fn hit_rate(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }
}
```

### Client Integration

```rust
// src/client.rs
impl EcsDbClient {
    pub fn with_cache(mut self, config: CacheConfig) -> Self {
        self.cache = Arc::new(EntityCache::new(config));
        self
    }

    pub fn cache_stats(&self) -> CacheStatistics {
        self.cache.stats()
    }

    pub fn clear_cache(&self) {
        self.cache.clear();
    }
}

// src/operations/entity.rs
impl EntityOperations {
    pub async fn get(&self, id: EntityId) -> ClientResult<Option<Entity>> {
        // Check cache first
        if let Some(entity) = self.cache.get(&id) {
            return Ok(Some(entity));
        }

        // Fetch from server
        let entity = self.get_from_server(id).await?;

        // Cache the result
        if let Some(ref e) = entity {
            self.cache.put(e.clone());
        }

        Ok(entity)
    }

    pub async fn get_uncached(&self, id: EntityId) -> ClientResult<Option<Entity>> {
        self.get_from_server(id).await
    }

    pub async fn update(&self, id: EntityId, state: Value) -> ClientResult<Entity> {
        // Invalidate cache before update
        self.cache.invalidate(&id);

        let entity = self.update_on_server(id, state).await?;

        // Cache the new version
        self.cache.put(entity.clone());

        Ok(entity)
    }

    pub async fn delete(&self, id: EntityId) -> ClientResult<()> {
        self.cache.invalidate(&id);
        self.delete_on_server(id).await
    }
}
```

### Read-Through Cache Pattern

```rust
impl EntityOperations {
    pub async fn get_many(&self, ids: Vec<EntityId>) -> ClientResult<Vec<Entity>> {
        let mut results = Vec::with_capacity(ids.len());
        let mut missing_ids = Vec::new();

        // Check cache for each ID
        for id in &ids {
            if let Some(entity) = self.cache.get(id) {
                results.push(entity);
            } else {
                missing_ids.push(*id);
            }
        }

        // Fetch missing from server
        if !missing_ids.is_empty() {
            let fetched = self.get_many_from_server(missing_ids).await?;

            // Cache fetched entities
            self.cache.put_many(fetched.clone());

            results.extend(fetched);
        }

        Ok(results)
    }
}
```

### Usage Examples

```rust
// Enable caching with custom config
let client = EcsDbClient::connect("http://localhost:9420")
    .await?
    .with_cache(CacheConfig::default()
        .with_size(50_000)
        .with_ttl(Duration::from_secs(300)));

// Reads use cache automatically
let entity = client.entity().get(id).await?;  // Server fetch
let entity = client.entity().get(id).await?;  // Cache hit!

// Bypass cache when needed
let fresh = client.entity().get_uncached(id).await?;

// Check cache performance
let stats = client.cache_stats();
println!("Cache hit rate: {:.1}%", stats.hit_rate() * 100.0);

// Clear cache
client.clear_cache();

// Disable caching
let client = EcsDbClient::connect("http://localhost:9420")
    .await?
    .with_cache(CacheConfig::disabled());
```

### Implementation Notes
- LRU eviction prevents unbounded growth
- TTL ensures data freshness
- Write operations invalidate cache entries
- get_uncached bypasses cache for consistency
- Bulk operations use read-through pattern
- Thread-safe via RwLock

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/cache.rs` | Create | Cache implementation |
| `ecsdb-client/src/client.rs` | Modify | Add cache integration |
| `ecsdb-client/src/operations/entity.rs` | Modify | Add cache usage |
| `ecsdb-client/Cargo.toml` | Modify | Add lru dependency |

## Testing Requirements
- [ ] Unit tests for cache operations
- [ ] Tests for TTL expiration
- [ ] Tests for LRU eviction
- [ ] Tests for cache invalidation
- [ ] Tests for concurrent access
- [ ] Performance benchmarks

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Cache reduces server load
- [ ] Thread-safe under load
- [ ] Documentation added
- [ ] Code reviewed
