# TICKET-10-013: Query Result Caching

## Overview

Implement an LRU-based query result cache with intelligent invalidation. The cache stores query results keyed by plan and options, enabling rapid response for repeated queries while ensuring correctness through proper invalidation on data changes.

## Goals

- Implement LRU cache for query results
- Support configurable cache size and eviction policies
- Invalidate cached results on relevant data changes
- Track cache statistics for monitoring
- Support partial result caching for large queries

## Technical Design

### Cache Key

```rust
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Cache key combining plan and relevant options
#[derive(Clone)]
pub struct CacheKey {
    /// Hash of the execution plan
    plan_hash: u64,

    /// Snapshot version
    snapshot_version: u64,

    /// Relevant query options (limit, offset affect results)
    options_hash: u64,
}

impl CacheKey {
    pub fn new(plan: &ExecutionPlan, options: &QueryOptions) -> Self {
        let mut hasher = DefaultHasher::new();
        plan.hash(&mut hasher);
        let plan_hash = hasher.finish();

        let mut hasher = DefaultHasher::new();
        options.limit.hash(&mut hasher);
        options.offset.hash(&mut hasher);
        let options_hash = hasher.finish();

        Self {
            plan_hash,
            snapshot_version: options.snapshot_version.unwrap_or(0),
            options_hash,
        }
    }
}

impl Hash for CacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.plan_hash.hash(state);
        self.snapshot_version.hash(state);
        self.options_hash.hash(state);
    }
}

impl PartialEq for CacheKey {
    fn eq(&self, other: &Self) -> bool {
        self.plan_hash == other.plan_hash
            && self.snapshot_version == other.snapshot_version
            && self.options_hash == other.options_hash
    }
}

impl Eq for CacheKey {}
```

### Cache Entry

```rust
use std::time::Instant;

/// Cached query result with metadata
#[derive(Clone)]
pub struct CacheEntry {
    /// The cached result
    pub result: QueryResult,

    /// When this entry was created
    pub created_at: Instant,

    /// When this entry was last accessed
    pub last_accessed: Instant,

    /// Size in bytes (estimated)
    pub size_bytes: usize,

    /// Component types involved in this query
    pub component_types: HashSet<ComponentTypeId>,

    /// Entity IDs in the result (for targeted invalidation)
    pub entity_ids: Option<HashSet<EntityId>>,

    /// Access count
    pub access_count: u64,
}

impl CacheEntry {
    pub fn new(result: QueryResult, component_types: HashSet<ComponentTypeId>) -> Self {
        let size_bytes = Self::estimate_size(&result);
        let entity_ids = if result.entities.len() < 10_000 {
            Some(result.entities.iter().map(|e| e.entity_id).collect())
        } else {
            None // Too large to track individual IDs
        };

        Self {
            result,
            created_at: Instant::now(),
            last_accessed: Instant::now(),
            size_bytes,
            component_types,
            entity_ids,
            access_count: 1,
        }
    }

    fn estimate_size(result: &QueryResult) -> usize {
        let base_size = std::mem::size_of::<QueryResult>();
        let entity_size = result.entities.len() * std::mem::size_of::<EntityResult>();
        // Rough estimate for component data
        let component_size = result.entities.iter()
            .map(|e| e.components.len() * 256) // Average 256 bytes per component
            .sum::<usize>();

        base_size + entity_size + component_size
    }

    pub fn age(&self) -> Duration {
        self.created_at.elapsed()
    }

    pub fn idle_time(&self) -> Duration {
        self.last_accessed.elapsed()
    }

    pub fn touch(&mut self) {
        self.last_accessed = Instant::now();
        self.access_count += 1;
    }
}
```

### Query Cache

```rust
use parking_lot::RwLock;
use std::collections::{HashMap, VecDeque};

/// LRU cache configuration
#[derive(Debug, Clone)]
pub struct CacheConfig {
    /// Maximum number of entries
    pub max_entries: usize,

    /// Maximum total size in bytes
    pub max_size_bytes: usize,

    /// Maximum age for entries
    pub max_age: Duration,

    /// Whether to cache negative results (empty)
    pub cache_empty_results: bool,

    /// Minimum result size to cache
    pub min_result_size: usize,

    /// Maximum result size to cache
    pub max_result_size: usize,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            max_entries: 10_000,
            max_size_bytes: 512 * 1024 * 1024, // 512MB
            max_age: Duration::from_secs(300), // 5 minutes
            cache_empty_results: true,
            min_result_size: 0,
            max_result_size: 100_000,
        }
    }
}

/// LRU query result cache
pub struct QueryCache {
    /// Cache storage
    cache: RwLock<LruCacheInner>,

    /// Configuration
    config: CacheConfig,

    /// Cache statistics
    stats: CacheStatistics,

    /// Invalidation subscriptions
    invalidation_rx: Option<crossbeam_channel::Receiver<InvalidationEvent>>,
}

struct LruCacheInner {
    /// Map from key to entry
    entries: HashMap<CacheKey, CacheEntry>,

    /// LRU order tracking
    lru_order: VecDeque<CacheKey>,

    /// Current total size
    total_size: usize,

    /// Version for detecting concurrent modifications
    version: u64,
}

impl QueryCache {
    pub fn new(config: CacheConfig) -> Self {
        Self {
            cache: RwLock::new(LruCacheInner {
                entries: HashMap::new(),
                lru_order: VecDeque::new(),
                total_size: 0,
                version: 0,
            }),
            config,
            stats: CacheStatistics::new(),
            invalidation_rx: None,
        }
    }

    /// Subscribe to invalidation events
    pub fn with_invalidation_channel(
        mut self,
        rx: crossbeam_channel::Receiver<InvalidationEvent>,
    ) -> Self {
        self.invalidation_rx = Some(rx);
        self
    }

    /// Get cached result if available
    pub fn get(&self, plan: &ExecutionPlan, options: &QueryOptions) -> Option<QueryResult> {
        let key = CacheKey::new(plan, options);

        // Process any pending invalidations first
        self.process_invalidations();

        let mut cache = self.cache.write();

        if let Some(entry) = cache.entries.get_mut(&key) {
            // Check if entry is still valid
            if entry.age() > self.config.max_age {
                self.stats.record_expiration();
                cache.remove_entry(&key);
                return None;
            }

            entry.touch();
            self.move_to_front(&mut cache, &key);
            self.stats.record_hit();

            return Some(entry.result.clone());
        }

        self.stats.record_miss();
        None
    }

    /// Insert result into cache
    pub fn insert(
        &self,
        plan: ExecutionPlan,
        options: QueryOptions,
        result: QueryResult,
    ) {
        // Check if result should be cached
        if !self.should_cache(&result) {
            return;
        }

        let key = CacheKey::new(&plan, &options);
        let component_types = self.extract_component_types(&plan);
        let entry = CacheEntry::new(result, component_types);

        let mut cache = self.cache.write();

        // Evict if necessary
        while self.needs_eviction(&cache, entry.size_bytes) {
            self.evict_one(&mut cache);
        }

        cache.total_size += entry.size_bytes;
        cache.entries.insert(key.clone(), entry);
        cache.lru_order.push_front(key);
        cache.version += 1;

        self.stats.record_insert();
    }

    fn should_cache(&self, result: &QueryResult) -> bool {
        let size = result.entities.len();

        if !self.config.cache_empty_results && result.entities.is_empty() {
            return false;
        }

        size >= self.config.min_result_size && size <= self.config.max_result_size
    }

    fn needs_eviction(&self, cache: &LruCacheInner, new_size: usize) -> bool {
        cache.entries.len() >= self.config.max_entries
            || cache.total_size + new_size > self.config.max_size_bytes
    }

    fn evict_one(&self, cache: &mut LruCacheInner) {
        if let Some(key) = cache.lru_order.pop_back() {
            if let Some(entry) = cache.entries.remove(&key) {
                cache.total_size -= entry.size_bytes;
                self.stats.record_eviction();
            }
        }
    }

    fn move_to_front(&self, cache: &mut LruCacheInner, key: &CacheKey) {
        cache.lru_order.retain(|k| k != key);
        cache.lru_order.push_front(key.clone());
    }

    fn extract_component_types(&self, plan: &ExecutionPlan) -> HashSet<ComponentTypeId> {
        let mut types = HashSet::new();
        self.collect_component_types(plan, &mut types);
        types
    }

    fn collect_component_types(&self, plan: &ExecutionPlan, types: &mut HashSet<ComponentTypeId>) {
        match plan {
            ExecutionPlan::Filter { source, predicate } => {
                self.collect_component_types(source, types);
                self.collect_predicate_types(predicate, types);
            }
            ExecutionPlan::Union(plans) | ExecutionPlan::Intersect(plans) => {
                for p in plans {
                    self.collect_component_types(p, types);
                }
            }
            ExecutionPlan::FullScan { component_type } => {
                types.insert(*component_type);
            }
            _ => {}
        }
    }

    fn collect_predicate_types(&self, predicate: &ComponentPredicate, types: &mut HashSet<ComponentTypeId>) {
        match predicate {
            ComponentPredicate::HasComponent(t) => {
                types.insert(*t);
            }
            ComponentPredicate::ValueCondition { component_type, .. } => {
                types.insert(*component_type);
            }
            ComponentPredicate::And(preds) | ComponentPredicate::Or(preds) => {
                for p in preds {
                    self.collect_predicate_types(p, types);
                }
            }
            _ => {}
        }
    }

    /// Invalidate cache entries for a component type
    pub fn invalidate_component(&self, component_type: ComponentTypeId) {
        let mut cache = self.cache.write();

        let keys_to_remove: Vec<CacheKey> = cache.entries
            .iter()
            .filter(|(_, entry)| entry.component_types.contains(&component_type))
            .map(|(k, _)| k.clone())
            .collect();

        for key in keys_to_remove {
            cache.remove_entry(&key);
            self.stats.record_invalidation();
        }
    }

    /// Invalidate cache entries for specific entities
    pub fn invalidate_entities(&self, entity_ids: &[EntityId]) {
        let entity_set: HashSet<EntityId> = entity_ids.iter().copied().collect();

        let mut cache = self.cache.write();

        let keys_to_remove: Vec<CacheKey> = cache.entries
            .iter()
            .filter(|(_, entry)| {
                match &entry.entity_ids {
                    Some(ids) => ids.intersection(&entity_set).count() > 0,
                    None => true, // Conservative: invalidate if we don't track IDs
                }
            })
            .map(|(k, _)| k.clone())
            .collect();

        for key in keys_to_remove {
            cache.remove_entry(&key);
            self.stats.record_invalidation();
        }
    }

    /// Invalidate all entries for a specific version
    pub fn invalidate_version(&self, version: u64) {
        let mut cache = self.cache.write();

        let keys_to_remove: Vec<CacheKey> = cache.entries
            .keys()
            .filter(|k| k.snapshot_version == version)
            .cloned()
            .collect();

        for key in keys_to_remove {
            cache.remove_entry(&key);
            self.stats.record_invalidation();
        }
    }

    /// Clear all cached entries
    pub fn clear(&self) {
        let mut cache = self.cache.write();
        let count = cache.entries.len();
        cache.entries.clear();
        cache.lru_order.clear();
        cache.total_size = 0;
        cache.version += 1;

        self.stats.record_clear(count);
    }

    /// Process pending invalidation events
    fn process_invalidations(&self) {
        if let Some(ref rx) = self.invalidation_rx {
            while let Ok(event) = rx.try_recv() {
                match event {
                    InvalidationEvent::Component(type_id) => {
                        self.invalidate_component(type_id);
                    }
                    InvalidationEvent::Entities(ids) => {
                        self.invalidate_entities(&ids);
                    }
                    InvalidationEvent::Version(version) => {
                        self.invalidate_version(version);
                    }
                    InvalidationEvent::All => {
                        self.clear();
                    }
                }
            }
        }
    }

    /// Get cache statistics
    pub fn stats(&self) -> CacheStats {
        self.stats.snapshot()
    }

    /// Get current cache size
    pub fn size(&self) -> (usize, usize) {
        let cache = self.cache.read();
        (cache.entries.len(), cache.total_size)
    }
}

impl LruCacheInner {
    fn remove_entry(&mut self, key: &CacheKey) {
        if let Some(entry) = self.entries.remove(key) {
            self.total_size -= entry.size_bytes;
            self.lru_order.retain(|k| k != key);
        }
    }
}
```

### Invalidation Events

```rust
/// Events that trigger cache invalidation
#[derive(Debug, Clone)]
pub enum InvalidationEvent {
    /// A component type was modified
    Component(ComponentTypeId),

    /// Specific entities were modified
    Entities(Vec<EntityId>),

    /// A specific version is no longer valid
    Version(u64),

    /// All cache should be cleared
    All,
}

/// Publishes invalidation events
pub struct InvalidationPublisher {
    tx: crossbeam_channel::Sender<InvalidationEvent>,
}

impl InvalidationPublisher {
    pub fn new() -> (Self, crossbeam_channel::Receiver<InvalidationEvent>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        (Self { tx }, rx)
    }

    pub fn publish(&self, event: InvalidationEvent) {
        let _ = self.tx.send(event);
    }

    pub fn component_modified(&self, type_id: ComponentTypeId) {
        self.publish(InvalidationEvent::Component(type_id));
    }

    pub fn entities_modified(&self, ids: Vec<EntityId>) {
        self.publish(InvalidationEvent::Entities(ids));
    }

    pub fn version_invalidated(&self, version: u64) {
        self.publish(InvalidationEvent::Version(version));
    }
}
```

### Cache Statistics

```rust
use std::sync::atomic::{AtomicU64, Ordering};

/// Thread-safe cache statistics
pub struct CacheStatistics {
    hits: AtomicU64,
    misses: AtomicU64,
    inserts: AtomicU64,
    evictions: AtomicU64,
    invalidations: AtomicU64,
    expirations: AtomicU64,
    clears: AtomicU64,
}

impl CacheStatistics {
    pub fn new() -> Self {
        Self {
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            inserts: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
            invalidations: AtomicU64::new(0),
            expirations: AtomicU64::new(0),
            clears: AtomicU64::new(0),
        }
    }

    pub fn record_hit(&self) {
        self.hits.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_miss(&self) {
        self.misses.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_insert(&self) {
        self.inserts.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_eviction(&self) {
        self.evictions.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_invalidation(&self) {
        self.invalidations.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_expiration(&self) {
        self.expirations.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_clear(&self, count: usize) {
        self.clears.fetch_add(count as u64, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> CacheStats {
        let hits = self.hits.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);

        CacheStats {
            hits: hits as usize,
            misses: misses as usize,
            evictions: self.evictions.load(Ordering::Relaxed) as usize,
            hit_rate: if hits + misses > 0 {
                hits as f64 / (hits + misses) as f64
            } else {
                0.0
            },
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CacheStats {
    pub hits: usize,
    pub misses: usize,
    pub evictions: usize,
    pub hit_rate: f64,
}
```

### Partial Result Cache

```rust
/// Cache for partial/incremental results
pub struct PartialResultCache {
    /// Underlying cache
    inner: QueryCache,

    /// Maximum chunk size to cache
    chunk_size: usize,
}

impl PartialResultCache {
    pub fn new(config: CacheConfig, chunk_size: usize) -> Self {
        Self {
            inner: QueryCache::new(config),
            chunk_size,
        }
    }

    /// Get cached chunk for offset/limit query
    pub fn get_chunk(
        &self,
        plan: &ExecutionPlan,
        offset: usize,
        limit: usize,
    ) -> Option<Vec<EntityResult>> {
        let chunk_start = (offset / self.chunk_size) * self.chunk_size;

        let mut options = QueryOptions::default();
        options.offset = chunk_start;
        options.limit = Some(self.chunk_size);

        self.inner.get(plan, &options).map(|result| {
            let local_offset = offset - chunk_start;
            result.entities
                .into_iter()
                .skip(local_offset)
                .take(limit)
                .collect()
        })
    }

    /// Cache a chunk of results
    pub fn insert_chunk(
        &self,
        plan: ExecutionPlan,
        offset: usize,
        entities: Vec<EntityResult>,
    ) {
        let chunk_start = (offset / self.chunk_size) * self.chunk_size;

        let mut options = QueryOptions::default();
        options.offset = chunk_start;
        options.limit = Some(self.chunk_size);

        let result = QueryResult {
            entities,
            total_count: None,
            has_more: true,
            stats: None,
            snapshot_version: 0,
        };

        self.inner.insert(plan, options, result);
    }
}
```

## Implementation Tasks

1. **Cache Core** (3 hours)
   - Implement LRU eviction
   - Add size-based eviction
   - Handle concurrent access

2. **Cache Key & Entry** (2 hours)
   - Implement plan hashing
   - Track component types
   - Estimate entry size

3. **Invalidation** (3 hours)
   - Implement component invalidation
   - Add entity-level invalidation
   - Support version invalidation

4. **Statistics** (1 hour)
   - Track hit/miss rates
   - Add eviction counters
   - Expose metrics

5. **Partial Caching** (2 hours)
   - Implement chunk-based caching
   - Handle offset/limit queries

6. **Testing** (2 hours)
   - Test LRU eviction
   - Test invalidation scenarios
   - Performance benchmarks

## Acceptance Criteria

- [ ] LRU eviction works correctly
- [ ] Cache respects size limits
- [ ] Component changes invalidate correctly
- [ ] Entity changes invalidate correctly
- [ ] Statistics are accurate
- [ ] All tests pass with >90% coverage

## Dependencies

- TICKET-10-001: QueryExecutor Trait
- TICKET-10-012: Query Execution Manager

## Estimated Effort

**Total: 13 hours**

## Labels

`sprint-10` `query-executor` `cache` `lru` `invalidation`
