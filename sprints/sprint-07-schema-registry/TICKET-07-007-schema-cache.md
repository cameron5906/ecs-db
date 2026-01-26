# TICKET-07-007: Schema Cache

## Metadata
- **Sprint:** 07
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-07-001, TICKET-07-003, TICKET-07-004
- **Blocks:** TICKET-07-008

## Description
Implement an in-memory cache for active schemas to avoid repeated storage lookups. The cache must be thread-safe, support cache invalidation on schema changes, and provide efficient lookups by both component name (latest version) and specific version.

## Acceptance Criteria
- [ ] In-memory cache of compiled schemas
- [ ] Thread-safe concurrent access
- [ ] Cache invalidation on schema registration
- [ ] Cache invalidation on schema deprecation
- [ ] LRU eviction for memory management
- [ ] Cache statistics tracking
- [ ] Configurable cache size

## Technical Details

### Data Structures
```rust
use crate::component::{ComponentSchema, SchemaId, SchemaVersion, SchemaError};
use crate::validation::CompiledSchema;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

/// Configuration for the schema cache
#[derive(Debug, Clone)]
pub struct CacheConfig {
    /// Maximum number of schemas to cache
    pub max_entries: usize,
    /// Time-to-live for cached entries (None = no expiry)
    pub ttl: Option<Duration>,
    /// Whether to cache compiled schemas (vs just raw schemas)
    pub cache_compiled: bool,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            max_entries: 1000,
            ttl: None,
            cache_compiled: true,
        }
    }
}

/// Cache entry with metadata
#[derive(Debug)]
struct CacheEntry<T> {
    /// Cached value
    value: T,
    /// When this entry was created
    created_at: Instant,
    /// Last access time (for LRU)
    last_accessed: Instant,
    /// Access count
    access_count: u64,
}

impl<T> CacheEntry<T> {
    fn new(value: T) -> Self {
        let now = Instant::now();
        Self {
            value,
            created_at: now,
            last_accessed: now,
            access_count: 0,
        }
    }

    fn access(&mut self) -> &T {
        self.last_accessed = Instant::now();
        self.access_count += 1;
        &self.value
    }

    fn is_expired(&self, ttl: Option<Duration>) -> bool {
        ttl.map(|d| self.created_at.elapsed() > d).unwrap_or(false)
    }
}

/// Statistics for cache monitoring
#[derive(Debug, Clone, Default)]
pub struct CacheStats {
    /// Total cache hits
    pub hits: u64,
    /// Total cache misses
    pub misses: u64,
    /// Number of evictions
    pub evictions: u64,
    /// Number of invalidations
    pub invalidations: u64,
    /// Current entry count
    pub entry_count: usize,
}

impl CacheStats {
    pub fn hit_rate(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }
}

/// Thread-safe schema cache
pub struct SchemaCache {
    /// Cache configuration
    config: CacheConfig,
    /// Cached raw schemas by ID
    schemas: RwLock<HashMap<SchemaId, CacheEntry<ComponentSchema>>>,
    /// Cached compiled schemas by ID
    compiled: RwLock<HashMap<SchemaId, CacheEntry<Arc<CompiledSchema>>>>,
    /// Latest version mapping: component name -> version
    latest_versions: RwLock<HashMap<String, SchemaVersion>>,
    /// Cache statistics
    stats: RwLock<CacheStats>,
}

impl SchemaCache {
    pub fn new(config: CacheConfig) -> Self {
        Self {
            config,
            schemas: RwLock::new(HashMap::new()),
            compiled: RwLock::new(HashMap::new()),
            latest_versions: RwLock::new(HashMap::new()),
            stats: RwLock::new(CacheStats::default()),
        }
    }

    pub fn with_defaults() -> Self {
        Self::new(CacheConfig::default())
    }

    /// Insert a schema into the cache
    pub fn insert(&self, schema: ComponentSchema) -> Result<(), SchemaError> {
        let id = schema.id();

        self.maybe_evict();

        {
            let mut schemas = self.schemas.write().unwrap();
            schemas.insert(id.clone(), CacheEntry::new(schema.clone()));
        }

        if self.config.cache_compiled {
            let compiled = CompiledSchema::compile(schema.clone())?;
            let mut compiled_cache = self.compiled.write().unwrap();
            compiled_cache.insert(id.clone(), CacheEntry::new(Arc::new(compiled)));
        }

        {
            let mut latest = self.latest_versions.write().unwrap();
            let should_update = latest
                .get(&id.name)
                .map(|v| id.version > *v)
                .unwrap_or(true);

            if should_update {
                latest.insert(id.name.clone(), id.version.clone());
            }
        }

        {
            let mut stats = self.stats.write().unwrap();
            stats.entry_count = self.schemas.read().unwrap().len();
        }

        Ok(())
    }

    /// Get a schema by ID
    pub fn get(&self, id: &SchemaId) -> Option<ComponentSchema> {
        let mut schemas = self.schemas.write().unwrap();

        if let Some(entry) = schemas.get_mut(id) {
            if entry.is_expired(self.config.ttl) {
                schemas.remove(id);
                let mut stats = self.stats.write().unwrap();
                stats.misses += 1;
                stats.entry_count = schemas.len();
                return None;
            }

            let mut stats = self.stats.write().unwrap();
            stats.hits += 1;
            return Some(entry.access().clone());
        }

        let mut stats = self.stats.write().unwrap();
        stats.misses += 1;
        None
    }

    /// Get the latest version of a schema by component name
    pub fn get_latest(&self, name: &str) -> Option<ComponentSchema> {
        let latest = self.latest_versions.read().unwrap();
        let version = latest.get(name)?;

        let id = SchemaId::new(name, version.clone());
        self.get(&id)
    }

    /// Get a compiled schema by ID
    pub fn get_compiled(&self, id: &SchemaId) -> Option<Arc<CompiledSchema>> {
        if !self.config.cache_compiled {
            return None;
        }

        let mut compiled = self.compiled.write().unwrap();

        if let Some(entry) = compiled.get_mut(id) {
            if entry.is_expired(self.config.ttl) {
                compiled.remove(id);
                return None;
            }
            return Some(entry.access().clone());
        }

        None
    }

    /// Get the latest compiled schema by component name
    pub fn get_latest_compiled(&self, name: &str) -> Option<Arc<CompiledSchema>> {
        let latest = self.latest_versions.read().unwrap();
        let version = latest.get(name)?;

        let id = SchemaId::new(name, version.clone());
        self.get_compiled(&id)
    }

    /// Invalidate a specific schema
    pub fn invalidate(&self, id: &SchemaId) {
        {
            let mut schemas = self.schemas.write().unwrap();
            schemas.remove(id);
        }

        {
            let mut compiled = self.compiled.write().unwrap();
            compiled.remove(id);
        }

        let mut stats = self.stats.write().unwrap();
        stats.invalidations += 1;
        stats.entry_count = self.schemas.read().unwrap().len();
    }

    /// Invalidate all versions of a component
    pub fn invalidate_component(&self, name: &str) {
        {
            let mut schemas = self.schemas.write().unwrap();
            schemas.retain(|id, _| id.name != name);
        }

        {
            let mut compiled = self.compiled.write().unwrap();
            compiled.retain(|id, _| id.name != name);
        }

        {
            let mut latest = self.latest_versions.write().unwrap();
            latest.remove(name);
        }

        let mut stats = self.stats.write().unwrap();
        stats.invalidations += 1;
        stats.entry_count = self.schemas.read().unwrap().len();
    }

    /// Clear the entire cache
    pub fn clear(&self) {
        {
            let mut schemas = self.schemas.write().unwrap();
            schemas.clear();
        }

        {
            let mut compiled = self.compiled.write().unwrap();
            compiled.clear();
        }

        {
            let mut latest = self.latest_versions.write().unwrap();
            latest.clear();
        }

        let mut stats = self.stats.write().unwrap();
        stats.entry_count = 0;
    }

    /// Check if a schema is cached
    pub fn contains(&self, id: &SchemaId) -> bool {
        let schemas = self.schemas.read().unwrap();
        schemas.contains_key(id)
    }

    /// Get cache statistics
    pub fn stats(&self) -> CacheStats {
        self.stats.read().unwrap().clone()
    }

    /// Evict entries if cache is full (LRU eviction)
    fn maybe_evict(&self) {
        let schemas = self.schemas.read().unwrap();
        if schemas.len() < self.config.max_entries {
            return;
        }
        drop(schemas);

        let lru_id = {
            let schemas = self.schemas.read().unwrap();
            schemas
                .iter()
                .min_by_key(|(_, entry)| entry.last_accessed)
                .map(|(id, _)| id.clone())
        };

        if let Some(id) = lru_id {
            self.invalidate(&id);
            let mut stats = self.stats.write().unwrap();
            stats.evictions += 1;
        }
    }

    /// Remove expired entries
    pub fn cleanup_expired(&self) {
        if self.config.ttl.is_none() {
            return;
        }

        let expired_ids: Vec<SchemaId> = {
            let schemas = self.schemas.read().unwrap();
            schemas
                .iter()
                .filter(|(_, entry)| entry.is_expired(self.config.ttl))
                .map(|(id, _)| id.clone())
                .collect()
        };

        for id in expired_ids {
            self.invalidate(&id);
        }
    }
}

impl Default for SchemaCache {
    fn default() -> Self {
        Self::with_defaults()
    }
}
```

### Interfaces/Traits
```rust
/// Cache operations trait for abstraction
pub trait Cache<K, V>: Send + Sync {
    fn get(&self, key: &K) -> Option<V>;
    fn insert(&self, key: K, value: V);
    fn remove(&self, key: &K);
    fn clear(&self);
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Wrapper that combines cache with loader function
pub struct CachedLoader<K, V, F>
where
    F: Fn(&K) -> Option<V>,
{
    cache: SchemaCache,
    loader: F,
    _phantom: std::marker::PhantomData<(K, V)>,
}

impl<F> CachedLoader<SchemaId, ComponentSchema, F>
where
    F: Fn(&SchemaId) -> Option<ComponentSchema> + Send + Sync,
{
    pub fn new(cache: SchemaCache, loader: F) -> Self {
        Self {
            cache,
            loader,
            _phantom: std::marker::PhantomData,
        }
    }

    pub fn get_or_load(&self, id: &SchemaId) -> Option<ComponentSchema> {
        if let Some(schema) = self.cache.get(id) {
            return Some(schema);
        }

        if let Some(schema) = (self.loader)(id) {
            let _ = self.cache.insert(schema.clone());
            return Some(schema);
        }

        None
    }
}

/// Background cache maintenance
pub struct CacheMaintenance {
    cache: Arc<SchemaCache>,
    cleanup_interval: Duration,
}

impl CacheMaintenance {
    pub fn new(cache: Arc<SchemaCache>, cleanup_interval: Duration) -> Self {
        Self {
            cache,
            cleanup_interval,
        }
    }

    pub async fn run(&self) {
        loop {
            tokio::time::sleep(self.cleanup_interval).await;
            self.cache.cleanup_expired();
        }
    }
}
```

### Implementation Notes
- Use `RwLock` for concurrent read access, exclusive write access
- LRU eviction based on last access time
- Separate caches for raw and compiled schemas
- Latest version mapping for O(1) component lookups
- Statistics help with cache tuning
- Background task for TTL-based expiration cleanup
- Consider using `dashmap` for better concurrent performance

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-schema/src/cache.rs` | Create | Schema cache implementation |
| `ecsdb-schema/src/lib.rs` | Modify | Export cache module |

## Testing Requirements
- [ ] Unit tests for cache insert/get
- [ ] Unit tests for cache invalidation
- [ ] Unit tests for LRU eviction
- [ ] Unit tests for TTL expiration
- [ ] Unit tests for latest version tracking
- [ ] Concurrent access tests
- [ ] Cache statistics tests
- [ ] Performance benchmarks

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added
- [ ] Code reviewed
