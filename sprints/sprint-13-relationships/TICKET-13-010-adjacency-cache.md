# TICKET-13-010: Adjacency Cache

## Metadata
- **Sprint:** 13
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-13-002, TICKET-13-003, TICKET-13-004
- **Blocks:** None

## Description
Implement a cache layer for frequently accessed adjacency information. The cache stores pre-computed neighbor lists to avoid repeated index lookups during graph traversals. It includes LRU eviction, TTL-based expiration, and cache invalidation on edge mutations. The cache significantly improves performance for read-heavy workloads with repeated traversal patterns.

## Acceptance Criteria
- [ ] `AdjacencyCache` with LRU eviction policy
- [ ] Configurable cache size and TTL
- [ ] Automatic invalidation on edge mutations
- [ ] Cache hit/miss statistics
- [ ] Thread-safe concurrent access
- [ ] Warm-up support for preloading hot entities
- [ ] Memory usage tracking and limits

## Technical Details

### Data Structures
```rust
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use parking_lot::RwLock;
use uuid::Uuid;

use crate::edge::{EdgeId, ForwardEdgeEntry, ReverseEdgeEntry};

/// Cached adjacency list for an entity
#[derive(Debug, Clone)]
pub struct CachedAdjacency {
    /// Outgoing edges (forward adjacency)
    pub outgoing: Vec<ForwardEdgeEntry>,
    /// Incoming edges (reverse adjacency)
    pub incoming: Vec<ReverseEdgeEntry>,
    /// When this entry was cached
    pub cached_at: Instant,
    /// Number of times this entry has been accessed
    pub access_count: u64,
}

impl CachedAdjacency {
    pub fn new(outgoing: Vec<ForwardEdgeEntry>, incoming: Vec<ReverseEdgeEntry>) -> Self {
        Self {
            outgoing,
            incoming,
            cached_at: Instant::now(),
            access_count: 0,
        }
    }

    /// Check if this entry has expired
    pub fn is_expired(&self, ttl: Duration) -> bool {
        self.cached_at.elapsed() > ttl
    }

    /// Record an access and return the new count
    pub fn record_access(&mut self) -> u64 {
        self.access_count += 1;
        self.access_count
    }
}

/// Cache configuration
#[derive(Debug, Clone)]
pub struct CacheConfig {
    /// Maximum number of entries to cache
    pub max_entries: usize,
    /// Time-to-live for cache entries
    pub ttl: Duration,
    /// Enable access count tracking for statistics
    pub track_access_counts: bool,
    /// Number of entries to evict when cache is full
    pub eviction_batch_size: usize,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            max_entries: 10_000,
            ttl: Duration::from_secs(60),
            track_access_counts: true,
            eviction_batch_size: 100,
        }
    }
}

impl CacheConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_max_entries(mut self, max: usize) -> Self {
        self.max_entries = max;
        self
    }

    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    pub fn with_eviction_batch(mut self, size: usize) -> Self {
        self.eviction_batch_size = size;
        self
    }
}

/// Cache statistics
#[derive(Debug, Default)]
pub struct CacheStats {
    pub hits: AtomicU64,
    pub misses: AtomicU64,
    pub evictions: AtomicU64,
    pub invalidations: AtomicU64,
    pub expirations: AtomicU64,
}

impl CacheStats {
    pub fn hit_rate(&self) -> f64 {
        let hits = self.hits.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);
        let total = hits + misses;
        if total == 0 {
            0.0
        } else {
            hits as f64 / total as f64
        }
    }

    pub fn total_requests(&self) -> u64 {
        self.hits.load(Ordering::Relaxed) + self.misses.load(Ordering::Relaxed)
    }

    pub fn record_hit(&self) {
        self.hits.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_miss(&self) {
        self.misses.fetch_add(1, Ordering::Relaxed);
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

    pub fn snapshot(&self) -> CacheStatsSnapshot {
        CacheStatsSnapshot {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            evictions: self.evictions.load(Ordering::Relaxed),
            invalidations: self.invalidations.load(Ordering::Relaxed),
            expirations: self.expirations.load(Ordering::Relaxed),
        }
    }
}

/// Point-in-time snapshot of cache statistics
#[derive(Debug, Clone)]
pub struct CacheStatsSnapshot {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub invalidations: u64,
    pub expirations: u64,
}

impl CacheStatsSnapshot {
    pub fn hit_rate(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }
}

/// LRU-based adjacency cache
pub struct AdjacencyCache {
    /// Cached entries by entity ID
    entries: RwLock<HashMap<Uuid, CachedAdjacency>>,
    /// LRU order tracking (most recent at back)
    lru_order: RwLock<VecDeque<Uuid>>,
    /// Configuration
    config: CacheConfig,
    /// Statistics
    stats: CacheStats,
}

impl AdjacencyCache {
    pub fn new(config: CacheConfig) -> Self {
        Self {
            entries: RwLock::new(HashMap::with_capacity(config.max_entries)),
            lru_order: RwLock::new(VecDeque::with_capacity(config.max_entries)),
            config,
            stats: CacheStats::default(),
        }
    }

    /// Get cached adjacency for an entity
    pub fn get(&self, entity: Uuid) -> Option<CachedAdjacency> {
        let mut entries = self.entries.write();

        if let Some(entry) = entries.get_mut(&entity) {
            if entry.is_expired(self.config.ttl) {
                entries.remove(&entity);
                self.remove_from_lru(entity);
                self.stats.record_expiration();
                self.stats.record_miss();
                return None;
            }

            if self.config.track_access_counts {
                entry.record_access();
            }

            self.promote_in_lru(entity);
            self.stats.record_hit();
            Some(entry.clone())
        } else {
            self.stats.record_miss();
            None
        }
    }

    /// Insert adjacency data into the cache
    pub fn insert(
        &self,
        entity: Uuid,
        outgoing: Vec<ForwardEdgeEntry>,
        incoming: Vec<ReverseEdgeEntry>,
    ) {
        self.ensure_capacity();

        let entry = CachedAdjacency::new(outgoing, incoming);

        {
            let mut entries = self.entries.write();
            entries.insert(entity, entry);
        }

        self.add_to_lru(entity);
    }

    /// Invalidate cache entry for an entity
    pub fn invalidate(&self, entity: Uuid) {
        let mut entries = self.entries.write();
        if entries.remove(&entity).is_some() {
            self.remove_from_lru(entity);
            self.stats.record_invalidation();
        }
    }

    /// Invalidate cache entries for multiple entities
    pub fn invalidate_many(&self, entities: &[Uuid]) {
        let mut entries = self.entries.write();
        for &entity in entities {
            if entries.remove(&entity).is_some() {
                self.stats.record_invalidation();
            }
        }
        drop(entries);

        let mut lru = self.lru_order.write();
        lru.retain(|e| !entities.contains(e));
    }

    /// Invalidate all entries involving a specific edge
    pub fn invalidate_for_edge(&self, source: Uuid, target: Uuid) {
        self.invalidate_many(&[source, target]);
    }

    /// Clear the entire cache
    pub fn clear(&self) {
        let mut entries = self.entries.write();
        let mut lru = self.lru_order.write();
        entries.clear();
        lru.clear();
    }

    /// Get current cache size
    pub fn size(&self) -> usize {
        self.entries.read().len()
    }

    /// Get cache statistics
    pub fn stats(&self) -> &CacheStats {
        &self.stats
    }

    /// Get configuration
    pub fn config(&self) -> &CacheConfig {
        &self.config
    }

    /// Warm up cache with a list of entities
    pub fn warm_up<F>(&self, entities: &[Uuid], loader: F)
    where
        F: Fn(Uuid) -> (Vec<ForwardEdgeEntry>, Vec<ReverseEdgeEntry>),
    {
        for &entity in entities {
            if self.get(entity).is_none() {
                let (outgoing, incoming) = loader(entity);
                self.insert(entity, outgoing, incoming);
            }
        }
    }

    /// Estimate memory usage in bytes
    pub fn estimated_memory_usage(&self) -> usize {
        let entries = self.entries.read();
        let mut total = 0;

        for (_, entry) in entries.iter() {
            total += std::mem::size_of::<Uuid>();
            total += std::mem::size_of::<CachedAdjacency>();
            total += entry.outgoing.len() * std::mem::size_of::<ForwardEdgeEntry>();
            total += entry.incoming.len() * std::mem::size_of::<ReverseEdgeEntry>();
        }

        total += self.lru_order.read().len() * std::mem::size_of::<Uuid>();
        total
    }

    fn ensure_capacity(&self) {
        let entries_len = self.entries.read().len();
        if entries_len >= self.config.max_entries {
            self.evict(self.config.eviction_batch_size);
        }
    }

    fn evict(&self, count: usize) {
        let mut entries = self.entries.write();
        let mut lru = self.lru_order.write();

        for _ in 0..count {
            if let Some(entity) = lru.pop_front() {
                entries.remove(&entity);
                self.stats.record_eviction();
            } else {
                break;
            }
        }
    }

    fn add_to_lru(&self, entity: Uuid) {
        let mut lru = self.lru_order.write();
        lru.retain(|&e| e != entity);
        lru.push_back(entity);
    }

    fn remove_from_lru(&self, entity: Uuid) {
        let mut lru = self.lru_order.write();
        lru.retain(|&e| e != entity);
    }

    fn promote_in_lru(&self, entity: Uuid) {
        let mut lru = self.lru_order.write();
        if let Some(pos) = lru.iter().position(|&e| e == entity) {
            lru.remove(pos);
            lru.push_back(entity);
        }
    }
}

impl Default for AdjacencyCache {
    fn default() -> Self {
        Self::new(CacheConfig::default())
    }
}

/// Cache-aware adjacency lookup
pub struct CachedAdjacencyLookup<'a> {
    cache: &'a AdjacencyCache,
    forward_index: &'a crate::edge::ForwardAdjacencyIndex,
    reverse_index: &'a crate::edge::ReverseAdjacencyIndex,
}

impl<'a> CachedAdjacencyLookup<'a> {
    pub fn new(
        cache: &'a AdjacencyCache,
        forward_index: &'a crate::edge::ForwardAdjacencyIndex,
        reverse_index: &'a crate::edge::ReverseAdjacencyIndex,
    ) -> Self {
        Self {
            cache,
            forward_index,
            reverse_index,
        }
    }

    /// Get adjacency with cache
    pub fn get_adjacency(&self, entity: Uuid) -> CachedAdjacency {
        if let Some(cached) = self.cache.get(entity) {
            return cached;
        }

        let outgoing = self.forward_index.get_outgoing(entity);
        let incoming = self.reverse_index.get_incoming(entity);

        self.cache.insert(entity, outgoing.clone(), incoming.clone());

        CachedAdjacency::new(outgoing, incoming)
    }

    /// Get outgoing edges with cache
    pub fn get_outgoing(&self, entity: Uuid) -> Vec<ForwardEdgeEntry> {
        self.get_adjacency(entity).outgoing
    }

    /// Get incoming edges with cache
    pub fn get_incoming(&self, entity: Uuid) -> Vec<ReverseEdgeEntry> {
        self.get_adjacency(entity).incoming
    }
}
```

### Implementation Notes
- LRU eviction removes least recently used entries first
- TTL prevents stale data from persisting indefinitely
- Batch eviction reduces lock contention
- Statistics help tune cache parameters
- Warm-up improves cold-start performance
- Memory estimation helps with capacity planning
- Consider using a concurrent hash map for better scalability
- Invalidation must be called on all edge mutations

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/edge/cache.rs` | Create | AdjacencyCache implementation |
| `ecsdb-core/src/edge/mod.rs` | Modify | Add cache module |

## Testing Requirements
- [ ] Unit tests for cache insertion and retrieval
- [ ] Unit tests for LRU eviction
- [ ] Unit tests for TTL expiration
- [ ] Unit tests for invalidation
- [ ] Unit tests for statistics tracking
- [ ] Unit tests for memory estimation
- [ ] Concurrent access tests
- [ ] Benchmark cache vs direct lookup performance

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
