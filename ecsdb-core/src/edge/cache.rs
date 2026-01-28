//! Adjacency cache for frequently accessed edge data.
//!
//! This module provides a cache layer for adjacency information, storing
//! pre-computed neighbor lists to avoid repeated index lookups during
//! graph traversals.
//!
//! # Features
//!
//! - LRU eviction policy for bounded memory usage
//! - TTL-based expiration for data freshness
//! - Automatic invalidation on edge mutations
//! - Hit/miss statistics for monitoring
//! - Thread-safe concurrent access
//! - Warm-up support for preloading hot entities
//!
//! # Example
//!
//! ```
//! use ecsdb_core::edge::cache::{AdjacencyCache, CacheConfig};
//! use std::time::Duration;
//!
//! // Create cache with custom configuration
//! let config = CacheConfig::new()
//!     .with_max_entries(10_000)
//!     .with_ttl(Duration::from_secs(60));
//!
//! let cache = AdjacencyCache::new(config);
//!
//! // Check statistics
//! let stats = cache.stats().snapshot();
//! println!("Hit rate: {:.2}%", stats.hit_rate() * 100.0);
//! ```

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::RwLock;
use uuid::Uuid;

use super::{ForwardEdgeEntry, ReverseEdgeEntry};

/// Cached adjacency list for an entity.
///
/// Contains both outgoing and incoming edges along with cache metadata
/// for TTL expiration and access tracking.
#[derive(Debug, Clone)]
pub struct CachedAdjacency {
    /// Outgoing edges (forward adjacency).
    pub outgoing: Vec<ForwardEdgeEntry>,
    /// Incoming edges (reverse adjacency).
    pub incoming: Vec<ReverseEdgeEntry>,
    /// When this entry was cached.
    pub cached_at: Instant,
    /// Number of times this entry has been accessed.
    pub access_count: u64,
}

impl CachedAdjacency {
    /// Create a new cached adjacency entry.
    pub fn new(outgoing: Vec<ForwardEdgeEntry>, incoming: Vec<ReverseEdgeEntry>) -> Self {
        Self {
            outgoing,
            incoming,
            cached_at: Instant::now(),
            access_count: 0,
        }
    }

    /// Check if this entry has expired based on the given TTL.
    pub fn is_expired(&self, ttl: Duration) -> bool {
        self.cached_at.elapsed() > ttl
    }

    /// Record an access and return the new count.
    pub fn record_access(&mut self) -> u64 {
        self.access_count += 1;
        self.access_count
    }

    /// Get the age of this cache entry.
    pub fn age(&self) -> Duration {
        self.cached_at.elapsed()
    }

    /// Get the number of outgoing edges.
    pub fn outgoing_count(&self) -> usize {
        self.outgoing.len()
    }

    /// Get the number of incoming edges.
    pub fn incoming_count(&self) -> usize {
        self.incoming.len()
    }

    /// Get the total number of edges (outgoing + incoming).
    pub fn total_edges(&self) -> usize {
        self.outgoing.len() + self.incoming.len()
    }
}

/// Configuration for the adjacency cache.
#[derive(Debug, Clone)]
pub struct CacheConfig {
    /// Maximum number of entries to cache.
    pub max_entries: usize,
    /// Time-to-live for cache entries.
    pub ttl: Duration,
    /// Enable access count tracking for statistics.
    pub track_access_counts: bool,
    /// Number of entries to evict when cache is full.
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
    /// Create a new configuration with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the maximum number of cache entries.
    pub fn with_max_entries(mut self, max: usize) -> Self {
        self.max_entries = max;
        self
    }

    /// Set the time-to-live for cache entries.
    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// Set the eviction batch size.
    pub fn with_eviction_batch(mut self, size: usize) -> Self {
        self.eviction_batch_size = size;
        self
    }

    /// Enable or disable access count tracking.
    pub fn with_track_access_counts(mut self, track: bool) -> Self {
        self.track_access_counts = track;
        self
    }
}

/// Cache statistics with atomic counters.
///
/// All operations are thread-safe and use relaxed ordering for
/// performance (statistics don't need strict consistency).
#[derive(Debug, Default)]
pub struct CacheStats {
    /// Number of cache hits.
    pub hits: AtomicU64,
    /// Number of cache misses.
    pub misses: AtomicU64,
    /// Number of entries evicted due to capacity.
    pub evictions: AtomicU64,
    /// Number of entries invalidated explicitly.
    pub invalidations: AtomicU64,
    /// Number of entries expired due to TTL.
    pub expirations: AtomicU64,
}

impl CacheStats {
    /// Calculate the cache hit rate (0.0 to 1.0).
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

    /// Get total number of requests (hits + misses).
    pub fn total_requests(&self) -> u64 {
        self.hits.load(Ordering::Relaxed) + self.misses.load(Ordering::Relaxed)
    }

    /// Record a cache hit.
    pub fn record_hit(&self) {
        self.hits.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a cache miss.
    pub fn record_miss(&self) {
        self.misses.fetch_add(1, Ordering::Relaxed);
    }

    /// Record an eviction.
    pub fn record_eviction(&self) {
        self.evictions.fetch_add(1, Ordering::Relaxed);
    }

    /// Record an invalidation.
    pub fn record_invalidation(&self) {
        self.invalidations.fetch_add(1, Ordering::Relaxed);
    }

    /// Record an expiration.
    pub fn record_expiration(&self) {
        self.expirations.fetch_add(1, Ordering::Relaxed);
    }

    /// Create a point-in-time snapshot of the statistics.
    pub fn snapshot(&self) -> CacheStatsSnapshot {
        CacheStatsSnapshot {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            evictions: self.evictions.load(Ordering::Relaxed),
            invalidations: self.invalidations.load(Ordering::Relaxed),
            expirations: self.expirations.load(Ordering::Relaxed),
        }
    }

    /// Reset all statistics to zero.
    pub fn reset(&self) {
        self.hits.store(0, Ordering::Relaxed);
        self.misses.store(0, Ordering::Relaxed);
        self.evictions.store(0, Ordering::Relaxed);
        self.invalidations.store(0, Ordering::Relaxed);
        self.expirations.store(0, Ordering::Relaxed);
    }
}

/// Point-in-time snapshot of cache statistics.
///
/// This is a copy of the statistics at a specific moment,
/// useful for logging and monitoring.
#[derive(Debug, Clone, Default)]
pub struct CacheStatsSnapshot {
    /// Number of cache hits.
    pub hits: u64,
    /// Number of cache misses.
    pub misses: u64,
    /// Number of entries evicted due to capacity.
    pub evictions: u64,
    /// Number of entries invalidated explicitly.
    pub invalidations: u64,
    /// Number of entries expired due to TTL.
    pub expirations: u64,
}

impl CacheStatsSnapshot {
    /// Calculate the cache hit rate (0.0 to 1.0).
    pub fn hit_rate(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }

    /// Get total number of requests (hits + misses).
    pub fn total_requests(&self) -> u64 {
        self.hits + self.misses
    }
}

impl std::fmt::Display for CacheStatsSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "hits={}, misses={}, hit_rate={:.2}%, evictions={}, invalidations={}, expirations={}",
            self.hits,
            self.misses,
            self.hit_rate() * 100.0,
            self.evictions,
            self.invalidations,
            self.expirations
        )
    }
}

/// LRU-based adjacency cache.
///
/// Provides fast lookups for entity adjacency information with automatic
/// eviction of least recently used entries when capacity is reached.
///
/// # Thread Safety
///
/// The cache is thread-safe and can be accessed concurrently from multiple
/// threads. All operations use interior mutability with `RwLock`.
///
/// # Example
///
/// ```
/// use ecsdb_core::edge::cache::{AdjacencyCache, CacheConfig};
/// use uuid::Uuid;
///
/// let cache = AdjacencyCache::default();
/// let entity = Uuid::new_v4();
///
/// // Insert adjacency data
/// cache.insert(entity, vec![], vec![]);
///
/// // Retrieve (promotes in LRU)
/// if let Some(adj) = cache.get(entity) {
///     println!("Found {} outgoing edges", adj.outgoing.len());
/// }
///
/// // Invalidate on mutation
/// cache.invalidate(entity);
/// ```
pub struct AdjacencyCache {
    /// Cached entries by entity ID.
    entries: RwLock<HashMap<Uuid, CachedAdjacency>>,
    /// LRU order tracking (most recent at back).
    lru_order: RwLock<VecDeque<Uuid>>,
    /// Configuration.
    config: CacheConfig,
    /// Statistics.
    stats: CacheStats,
}

impl std::fmt::Debug for AdjacencyCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdjacencyCache")
            .field("size", &self.size())
            .field("config", &self.config)
            .field("stats", &self.stats.snapshot())
            .finish()
    }
}

impl AdjacencyCache {
    /// Create a new cache with the given configuration.
    pub fn new(config: CacheConfig) -> Self {
        Self {
            entries: RwLock::new(HashMap::with_capacity(config.max_entries)),
            lru_order: RwLock::new(VecDeque::with_capacity(config.max_entries)),
            config,
            stats: CacheStats::default(),
        }
    }

    /// Get cached adjacency for an entity.
    ///
    /// Returns `None` if the entity is not cached or has expired.
    /// On hit, the entry is promoted to the most recently used position.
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

    /// Check if an entity is in the cache (without updating LRU).
    pub fn contains(&self, entity: Uuid) -> bool {
        let entries = self.entries.read();
        if let Some(entry) = entries.get(&entity) {
            !entry.is_expired(self.config.ttl)
        } else {
            false
        }
    }

    /// Insert adjacency data into the cache.
    ///
    /// If the cache is at capacity, least recently used entries will
    /// be evicted first.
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

    /// Invalidate cache entry for an entity.
    ///
    /// Call this when an entity's edges are modified.
    pub fn invalidate(&self, entity: Uuid) {
        let mut entries = self.entries.write();
        if entries.remove(&entity).is_some() {
            self.remove_from_lru(entity);
            self.stats.record_invalidation();
        }
    }

    /// Invalidate cache entries for multiple entities.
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

    /// Invalidate all entries involving a specific edge.
    ///
    /// This invalidates both the source and target entities.
    pub fn invalidate_for_edge(&self, source: Uuid, target: Uuid) {
        self.invalidate_many(&[source, target]);
    }

    /// Clear the entire cache.
    pub fn clear(&self) {
        let mut entries = self.entries.write();
        let mut lru = self.lru_order.write();
        entries.clear();
        lru.clear();
    }

    /// Get current number of cached entries.
    pub fn size(&self) -> usize {
        self.entries.read().len()
    }

    /// Check if the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.read().is_empty()
    }

    /// Get cache statistics.
    pub fn stats(&self) -> &CacheStats {
        &self.stats
    }

    /// Get cache configuration.
    pub fn config(&self) -> &CacheConfig {
        &self.config
    }

    /// Warm up cache with a list of entities.
    ///
    /// The loader function is called for each entity not already in cache
    /// to fetch its adjacency data.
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

    /// Estimate memory usage in bytes.
    ///
    /// This is a rough estimate based on the size of stored data structures.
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

    /// Remove expired entries from the cache.
    ///
    /// Returns the number of entries removed.
    pub fn evict_expired(&self) -> usize {
        let mut entries = self.entries.write();
        let mut lru = self.lru_order.write();

        let expired: Vec<Uuid> = entries
            .iter()
            .filter(|(_, entry)| entry.is_expired(self.config.ttl))
            .map(|(id, _)| *id)
            .collect();

        let count = expired.len();
        for entity in &expired {
            entries.remove(entity);
            self.stats.record_expiration();
        }

        lru.retain(|e| !expired.contains(e));
        count
    }

    /// Get all cached entity IDs.
    pub fn cached_entities(&self) -> Vec<Uuid> {
        self.entries.read().keys().copied().collect()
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

/// Cache-aware adjacency lookup.
///
/// Combines the cache with the underlying indexes for transparent
/// caching of adjacency data.
pub struct CachedAdjacencyLookup<'a> {
    cache: &'a AdjacencyCache,
    forward_index: &'a super::ForwardAdjacencyIndex,
    reverse_index: &'a super::ReverseAdjacencyIndex,
}

impl<'a> CachedAdjacencyLookup<'a> {
    /// Create a new cached lookup.
    pub fn new(
        cache: &'a AdjacencyCache,
        forward_index: &'a super::ForwardAdjacencyIndex,
        reverse_index: &'a super::ReverseAdjacencyIndex,
    ) -> Self {
        Self {
            cache,
            forward_index,
            reverse_index,
        }
    }

    /// Get adjacency with cache.
    ///
    /// Returns cached data if available, otherwise fetches from indexes
    /// and populates the cache.
    pub fn get_adjacency(&self, entity: Uuid) -> CachedAdjacency {
        if let Some(cached) = self.cache.get(entity) {
            return cached;
        }

        let outgoing = self.forward_index.get_outgoing(entity);
        let incoming = self.reverse_index.get_incoming(entity);

        self.cache.insert(entity, outgoing.clone(), incoming.clone());

        CachedAdjacency::new(outgoing, incoming)
    }

    /// Get outgoing edges with cache.
    pub fn get_outgoing(&self, entity: Uuid) -> Vec<ForwardEdgeEntry> {
        self.get_adjacency(entity).outgoing
    }

    /// Get incoming edges with cache.
    pub fn get_incoming(&self, entity: Uuid) -> Vec<ReverseEdgeEntry> {
        self.get_adjacency(entity).incoming
    }

    /// Get the cache being used.
    pub fn cache(&self) -> &AdjacencyCache {
        self.cache
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edge::{EdgeId, RelationshipType};
    use std::thread;

    fn make_forward_entry(target: Uuid) -> ForwardEdgeEntry {
        ForwardEdgeEntry {
            edge_id: EdgeId::new(),
            target,
            relationship_type: "test".to_string(),
        }
    }

    fn make_reverse_entry(source: Uuid) -> ReverseEdgeEntry {
        ReverseEdgeEntry {
            edge_id: EdgeId::new(),
            source,
            relationship_type: "test".to_string(),
        }
    }

    #[test]
    fn test_cached_adjacency_new() {
        let outgoing = vec![make_forward_entry(Uuid::new_v4())];
        let incoming = vec![make_reverse_entry(Uuid::new_v4())];

        let adj = CachedAdjacency::new(outgoing.clone(), incoming.clone());

        assert_eq!(adj.outgoing.len(), 1);
        assert_eq!(adj.incoming.len(), 1);
        assert_eq!(adj.access_count, 0);
        assert!(!adj.is_expired(Duration::from_secs(60)));
    }

    #[test]
    fn test_cached_adjacency_record_access() {
        let mut adj = CachedAdjacency::new(vec![], vec![]);

        assert_eq!(adj.record_access(), 1);
        assert_eq!(adj.record_access(), 2);
        assert_eq!(adj.access_count, 2);
    }

    #[test]
    fn test_cached_adjacency_counts() {
        let outgoing = vec![
            make_forward_entry(Uuid::new_v4()),
            make_forward_entry(Uuid::new_v4()),
        ];
        let incoming = vec![make_reverse_entry(Uuid::new_v4())];

        let adj = CachedAdjacency::new(outgoing, incoming);

        assert_eq!(adj.outgoing_count(), 2);
        assert_eq!(adj.incoming_count(), 1);
        assert_eq!(adj.total_edges(), 3);
    }

    #[test]
    fn test_cache_config_default() {
        let config = CacheConfig::default();

        assert_eq!(config.max_entries, 10_000);
        assert_eq!(config.ttl, Duration::from_secs(60));
        assert!(config.track_access_counts);
        assert_eq!(config.eviction_batch_size, 100);
    }

    #[test]
    fn test_cache_config_builder() {
        let config = CacheConfig::new()
            .with_max_entries(1000)
            .with_ttl(Duration::from_secs(30))
            .with_eviction_batch(50)
            .with_track_access_counts(false);

        assert_eq!(config.max_entries, 1000);
        assert_eq!(config.ttl, Duration::from_secs(30));
        assert_eq!(config.eviction_batch_size, 50);
        assert!(!config.track_access_counts);
    }

    #[test]
    fn test_cache_stats_hit_rate() {
        let stats = CacheStats::default();

        assert_eq!(stats.hit_rate(), 0.0);

        stats.record_hit();
        stats.record_hit();
        stats.record_miss();

        assert!((stats.hit_rate() - 0.6667).abs() < 0.01);
    }

    #[test]
    fn test_cache_stats_total_requests() {
        let stats = CacheStats::default();

        stats.record_hit();
        stats.record_hit();
        stats.record_miss();

        assert_eq!(stats.total_requests(), 3);
    }

    #[test]
    fn test_cache_stats_snapshot() {
        let stats = CacheStats::default();

        stats.record_hit();
        stats.record_miss();
        stats.record_eviction();
        stats.record_invalidation();
        stats.record_expiration();

        let snapshot = stats.snapshot();

        assert_eq!(snapshot.hits, 1);
        assert_eq!(snapshot.misses, 1);
        assert_eq!(snapshot.evictions, 1);
        assert_eq!(snapshot.invalidations, 1);
        assert_eq!(snapshot.expirations, 1);
    }

    #[test]
    fn test_cache_stats_reset() {
        let stats = CacheStats::default();

        stats.record_hit();
        stats.record_miss();
        stats.reset();

        assert_eq!(stats.total_requests(), 0);
    }

    #[test]
    fn test_cache_stats_snapshot_display() {
        let snapshot = CacheStatsSnapshot {
            hits: 80,
            misses: 20,
            evictions: 5,
            invalidations: 3,
            expirations: 2,
        };

        let display = format!("{}", snapshot);
        assert!(display.contains("hits=80"));
        assert!(display.contains("misses=20"));
        assert!(display.contains("80.00%"));
    }

    #[test]
    fn test_cache_insert_and_get() {
        let cache = AdjacencyCache::default();
        let entity = Uuid::new_v4();
        let target = Uuid::new_v4();

        cache.insert(entity, vec![make_forward_entry(target)], vec![]);

        let result = cache.get(entity);
        assert!(result.is_some());
        assert_eq!(result.unwrap().outgoing.len(), 1);
    }

    #[test]
    fn test_cache_get_miss() {
        let cache = AdjacencyCache::default();
        let entity = Uuid::new_v4();

        let result = cache.get(entity);
        assert!(result.is_none());
        assert_eq!(cache.stats().misses.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn test_cache_contains() {
        let cache = AdjacencyCache::default();
        let entity = Uuid::new_v4();

        assert!(!cache.contains(entity));

        cache.insert(entity, vec![], vec![]);

        assert!(cache.contains(entity));
    }

    #[test]
    fn test_cache_invalidate() {
        let cache = AdjacencyCache::default();
        let entity = Uuid::new_v4();

        cache.insert(entity, vec![], vec![]);
        assert!(cache.contains(entity));

        cache.invalidate(entity);
        assert!(!cache.contains(entity));
        assert_eq!(cache.stats().invalidations.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn test_cache_invalidate_many() {
        let cache = AdjacencyCache::default();
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();
        let e3 = Uuid::new_v4();

        cache.insert(e1, vec![], vec![]);
        cache.insert(e2, vec![], vec![]);
        cache.insert(e3, vec![], vec![]);

        cache.invalidate_many(&[e1, e2]);

        assert!(!cache.contains(e1));
        assert!(!cache.contains(e2));
        assert!(cache.contains(e3));
        assert_eq!(cache.stats().invalidations.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn test_cache_invalidate_for_edge() {
        let cache = AdjacencyCache::default();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let other = Uuid::new_v4();

        cache.insert(source, vec![], vec![]);
        cache.insert(target, vec![], vec![]);
        cache.insert(other, vec![], vec![]);

        cache.invalidate_for_edge(source, target);

        assert!(!cache.contains(source));
        assert!(!cache.contains(target));
        assert!(cache.contains(other));
    }

    #[test]
    fn test_cache_clear() {
        let cache = AdjacencyCache::default();

        cache.insert(Uuid::new_v4(), vec![], vec![]);
        cache.insert(Uuid::new_v4(), vec![], vec![]);
        cache.insert(Uuid::new_v4(), vec![], vec![]);

        assert_eq!(cache.size(), 3);

        cache.clear();

        assert_eq!(cache.size(), 0);
        assert!(cache.is_empty());
    }

    #[test]
    fn test_cache_lru_eviction() {
        let config = CacheConfig::new()
            .with_max_entries(3)
            .with_eviction_batch(1);
        let cache = AdjacencyCache::new(config);

        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();
        let e3 = Uuid::new_v4();
        let e4 = Uuid::new_v4();

        cache.insert(e1, vec![], vec![]);
        cache.insert(e2, vec![], vec![]);
        cache.insert(e3, vec![], vec![]);

        // Access e1 to make it recently used
        cache.get(e1);

        // Insert e4, should evict e2 (least recently used)
        cache.insert(e4, vec![], vec![]);

        assert!(cache.contains(e1));
        assert!(!cache.contains(e2));
        assert!(cache.contains(e3));
        assert!(cache.contains(e4));
    }

    #[test]
    fn test_cache_ttl_expiration() {
        let config = CacheConfig::new().with_ttl(Duration::from_millis(10));
        let cache = AdjacencyCache::new(config);

        let entity = Uuid::new_v4();
        cache.insert(entity, vec![], vec![]);

        // Should be in cache initially
        assert!(cache.contains(entity));

        // Wait for TTL to expire
        thread::sleep(Duration::from_millis(20));

        // Should be expired now
        let result = cache.get(entity);
        assert!(result.is_none());
        assert_eq!(cache.stats().expirations.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn test_cache_evict_expired() {
        let config = CacheConfig::new().with_ttl(Duration::from_millis(10));
        let cache = AdjacencyCache::new(config);

        cache.insert(Uuid::new_v4(), vec![], vec![]);
        cache.insert(Uuid::new_v4(), vec![], vec![]);

        thread::sleep(Duration::from_millis(20));

        let evicted = cache.evict_expired();
        assert_eq!(evicted, 2);
        assert!(cache.is_empty());
    }

    #[test]
    fn test_cache_warm_up() {
        let cache = AdjacencyCache::default();
        let entities = vec![Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];

        cache.warm_up(&entities, |_| (vec![], vec![]));

        assert_eq!(cache.size(), 3);
        for entity in &entities {
            assert!(cache.contains(*entity));
        }
    }

    #[test]
    fn test_cache_estimated_memory_usage() {
        let cache = AdjacencyCache::default();

        let initial = cache.estimated_memory_usage();
        assert_eq!(initial, 0);

        let entity = Uuid::new_v4();
        cache.insert(
            entity,
            vec![make_forward_entry(Uuid::new_v4())],
            vec![make_reverse_entry(Uuid::new_v4())],
        );

        let after = cache.estimated_memory_usage();
        assert!(after > initial);
    }

    #[test]
    fn test_cache_cached_entities() {
        let cache = AdjacencyCache::default();
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();

        cache.insert(e1, vec![], vec![]);
        cache.insert(e2, vec![], vec![]);

        let entities = cache.cached_entities();
        assert_eq!(entities.len(), 2);
        assert!(entities.contains(&e1));
        assert!(entities.contains(&e2));
    }

    #[test]
    fn test_cache_debug() {
        let cache = AdjacencyCache::default();
        let debug = format!("{:?}", cache);
        assert!(debug.contains("AdjacencyCache"));
    }

    #[test]
    fn test_cache_concurrent_access() {
        use std::sync::Arc;

        let cache = Arc::new(AdjacencyCache::default());
        let mut handles = vec![];

        for i in 0..10 {
            let cache_clone = Arc::clone(&cache);
            let handle = thread::spawn(move || {
                for j in 0..100 {
                    let entity = Uuid::from_u128((i * 100 + j) as u128);
                    cache_clone.insert(entity, vec![], vec![]);
                    cache_clone.get(entity);
                }
            });
            handles.push(handle);
        }

        for handle in handles {
            handle.join().unwrap();
        }

        assert!(cache.size() <= cache.config().max_entries);
    }

    #[test]
    fn test_cached_adjacency_lookup() {
        use super::super::{ForwardAdjacencyIndex, ReverseAdjacencyIndex};

        let cache = AdjacencyCache::default();
        let forward = ForwardAdjacencyIndex::new();
        let reverse = ReverseAdjacencyIndex::new();

        let lookup = CachedAdjacencyLookup::new(&cache, &forward, &reverse);

        let entity = Uuid::new_v4();
        let adj = lookup.get_adjacency(entity);

        assert!(adj.outgoing.is_empty());
        assert!(adj.incoming.is_empty());

        // Should be cached now
        assert!(cache.contains(entity));
        assert_eq!(cache.stats().misses.load(Ordering::Relaxed), 1);

        // Second access should be a hit
        let _ = lookup.get_adjacency(entity);
        assert_eq!(cache.stats().hits.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn test_cached_adjacency_lookup_with_data() {
        use super::super::{Edge, ForwardAdjacencyIndex, ReverseAdjacencyIndex};

        let cache = AdjacencyCache::default();
        let forward = ForwardAdjacencyIndex::new();
        let reverse = ReverseAdjacencyIndex::new();

        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let edge = Edge::new(source, target, RelationshipType::new("test"), 1);

        forward.insert(&edge);
        reverse.insert(&edge);

        let lookup = CachedAdjacencyLookup::new(&cache, &forward, &reverse);

        let outgoing = lookup.get_outgoing(source);
        assert_eq!(outgoing.len(), 1);
        assert_eq!(outgoing[0].target, target);

        let incoming = lookup.get_incoming(target);
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0].source, source);
    }
}
