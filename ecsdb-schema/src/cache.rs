//! Schema cache for in-memory caching of active schemas.
//!
//! This module provides a thread-safe, LRU-evicting cache for component schemas
//! to avoid repeated storage lookups. It supports caching both raw schemas and
//! compiled schemas for validation.
//!
//! # Overview
//!
//! The cache provides:
//! - Thread-safe concurrent access via `RwLock`
//! - LRU (Least Recently Used) eviction when capacity is reached
//! - Optional TTL (Time-To-Live) for cache entries
//! - Separate caches for raw and compiled schemas
//! - Latest version tracking for O(1) component lookups
//! - Statistics tracking for cache tuning
//!
//! # Example
//!
//! ```rust
//! use ecsdb_schema::cache::{SchemaCache, CacheConfig};
//! use ecsdb_schema::{ComponentSchema, SchemaId, SchemaVersion};
//! use serde_json::json;
//!
//! // Create a cache with default configuration
//! let cache = SchemaCache::with_defaults();
//!
//! // Create and cache a schema
//! let schema = ComponentSchema::new("Position", json!({
//!     "type": "object",
//!     "properties": {
//!         "x": { "type": "number" },
//!         "y": { "type": "number" }
//!     }
//! }));
//!
//! cache.insert(schema.clone()).unwrap();
//!
//! // Retrieve by ID
//! let id = SchemaId::new("Position", SchemaVersion::initial());
//! assert!(cache.get(&id).is_some());
//!
//! // Retrieve latest version by component name
//! assert!(cache.get_latest("Position").is_some());
//!
//! // Check statistics
//! let stats = cache.stats();
//! assert_eq!(stats.hits, 2);
//! ```

use crate::component::{ComponentSchema, SchemaId, SchemaVersion};
use crate::error::SchemaError;
use crate::validator::CompiledSchema;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

// ============================================================================
// CacheConfig
// ============================================================================

/// Configuration for the schema cache.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::cache::CacheConfig;
/// use std::time::Duration;
///
/// let config = CacheConfig::default()
///     .with_max_entries(500)
///     .with_ttl(Duration::from_secs(3600))
///     .with_compiled(true);
///
/// assert_eq!(config.max_entries, 500);
/// ```
#[derive(Debug, Clone)]
pub struct CacheConfig {
    /// Maximum number of schemas to cache.
    pub max_entries: usize,
    /// Time-to-live for cached entries (None = no expiry).
    pub ttl: Option<Duration>,
    /// Whether to cache compiled schemas (vs just raw schemas).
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

impl CacheConfig {
    /// Creates a new configuration with specified max entries.
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries,
            ..Default::default()
        }
    }

    /// Sets the maximum number of entries.
    pub fn with_max_entries(mut self, max: usize) -> Self {
        self.max_entries = max;
        self
    }

    /// Sets the TTL for cache entries.
    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = Some(ttl);
        self
    }

    /// Sets whether to cache compiled schemas.
    pub fn with_compiled(mut self, cache_compiled: bool) -> Self {
        self.cache_compiled = cache_compiled;
        self
    }
}

// ============================================================================
// CacheEntry
// ============================================================================

/// Cache entry with metadata for LRU tracking.
#[derive(Debug)]
struct CacheEntry<T> {
    /// Cached value.
    value: T,
    /// When this entry was created.
    created_at: Instant,
    /// Last access time (for LRU eviction).
    last_accessed: Instant,
    /// Number of times this entry has been accessed.
    access_count: u64,
}

impl<T> CacheEntry<T> {
    /// Creates a new cache entry.
    fn new(value: T) -> Self {
        let now = Instant::now();
        Self {
            value,
            created_at: now,
            last_accessed: now,
            access_count: 0,
        }
    }

    /// Checks if this entry has expired based on TTL.
    fn is_expired(&self, ttl: Option<Duration>) -> bool {
        ttl.map(|d| self.created_at.elapsed() > d).unwrap_or(false)
    }
}

impl<T: Clone> CacheEntry<T> {
    /// Records an access and returns a clone of the value.
    fn access_clone(&mut self) -> T {
        self.last_accessed = Instant::now();
        self.access_count += 1;
        self.value.clone()
    }
}

// ============================================================================
// CacheStats
// ============================================================================

/// Statistics for cache monitoring and tuning.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::cache::CacheStats;
///
/// let mut stats = CacheStats::default();
/// stats.hits = 90;
/// stats.misses = 10;
///
/// assert!((stats.hit_rate() - 0.9).abs() < 0.001);
/// ```
#[derive(Debug, Clone, Default)]
pub struct CacheStats {
    /// Total number of cache hits.
    pub hits: u64,
    /// Total number of cache misses.
    pub misses: u64,
    /// Number of entries evicted due to capacity limits.
    pub evictions: u64,
    /// Number of entries explicitly invalidated.
    pub invalidations: u64,
    /// Current number of entries in the cache.
    pub entry_count: usize,
}

impl CacheStats {
    /// Calculates the cache hit rate (0.0 to 1.0).
    pub fn hit_rate(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }

    /// Returns the total number of requests (hits + misses).
    pub fn total_requests(&self) -> u64 {
        self.hits + self.misses
    }

    /// Resets all statistics to zero.
    pub fn reset(&mut self) {
        self.hits = 0;
        self.misses = 0;
        self.evictions = 0;
        self.invalidations = 0;
    }
}

// ============================================================================
// SchemaCache
// ============================================================================

/// Thread-safe in-memory cache for component schemas.
///
/// The cache stores both raw schemas and optionally compiled schemas for
/// efficient validation. It supports LRU eviction and optional TTL expiration.
///
/// # Thread Safety
///
/// All operations are thread-safe and can be called concurrently from
/// multiple threads. The cache uses `RwLock` for interior mutability,
/// allowing multiple concurrent readers or exclusive writers.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::cache::{SchemaCache, CacheConfig};
/// use ecsdb_schema::{ComponentSchema, SchemaId, SchemaVersion};
/// use serde_json::json;
/// use std::sync::Arc;
/// use std::thread;
///
/// let cache = Arc::new(SchemaCache::with_defaults());
///
/// // Insert from one thread
/// let cache_clone = Arc::clone(&cache);
/// let handle = thread::spawn(move || {
///     let schema = ComponentSchema::new("Health", json!({"type": "object"}));
///     cache_clone.insert(schema).unwrap();
/// });
///
/// handle.join().unwrap();
///
/// // Read from main thread
/// assert!(cache.get_latest("Health").is_some());
/// ```
pub struct SchemaCache {
    /// Cache configuration.
    config: CacheConfig,
    /// Cached raw schemas by ID.
    schemas: RwLock<HashMap<SchemaId, CacheEntry<ComponentSchema>>>,
    /// Cached compiled schemas by ID.
    compiled: RwLock<HashMap<SchemaId, CacheEntry<Arc<CompiledSchema>>>>,
    /// Latest version mapping: component name -> version.
    latest_versions: RwLock<HashMap<String, SchemaVersion>>,
    /// Cache statistics.
    stats: RwLock<CacheStats>,
}

impl SchemaCache {
    /// Creates a new cache with the given configuration.
    pub fn new(config: CacheConfig) -> Self {
        Self {
            config,
            schemas: RwLock::new(HashMap::new()),
            compiled: RwLock::new(HashMap::new()),
            latest_versions: RwLock::new(HashMap::new()),
            stats: RwLock::new(CacheStats::default()),
        }
    }

    /// Creates a new cache with default configuration.
    pub fn with_defaults() -> Self {
        Self::new(CacheConfig::default())
    }

    /// Creates a new cache with a specific capacity.
    pub fn with_capacity(max_entries: usize) -> Self {
        Self::new(CacheConfig::new(max_entries))
    }

    /// Returns the cache configuration.
    pub fn config(&self) -> &CacheConfig {
        &self.config
    }

    /// Inserts a schema into the cache.
    ///
    /// If caching compiled schemas is enabled, this will also compile and
    /// cache the compiled schema. If the cache is full, the least recently
    /// used entry will be evicted.
    pub fn insert(&self, schema: ComponentSchema) -> Result<(), SchemaError> {
        let id = schema.id();

        // Evict if necessary
        self.maybe_evict();

        // Insert raw schema
        {
            let mut schemas = self.schemas.write().unwrap();
            schemas.insert(id.clone(), CacheEntry::new(schema.clone()));
        }

        // Insert compiled schema if enabled
        if self.config.cache_compiled {
            let compiled = CompiledSchema::compile(schema.clone())?;
            let mut compiled_cache = self.compiled.write().unwrap();
            compiled_cache.insert(id.clone(), CacheEntry::new(Arc::new(compiled)));
        }

        // Update latest version tracking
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

        // Update stats
        self.update_entry_count();

        Ok(())
    }

    /// Gets a schema by its ID.
    ///
    /// Returns `None` if the schema is not in the cache or has expired.
    pub fn get(&self, id: &SchemaId) -> Option<ComponentSchema> {
        let mut schemas = self.schemas.write().unwrap();

        if let Some(entry) = schemas.get_mut(id) {
            if entry.is_expired(self.config.ttl) {
                schemas.remove(id);
                self.record_miss();
                self.update_entry_count();
                return None;
            }

            self.record_hit();
            return Some(entry.access_clone());
        }

        self.record_miss();
        None
    }

    /// Gets the latest version of a schema by component name.
    ///
    /// This is an O(1) operation using the latest version index.
    pub fn get_latest(&self, name: &str) -> Option<ComponentSchema> {
        let latest = self.latest_versions.read().unwrap();
        let version = latest.get(name)?;
        let id = SchemaId::new(name, version.clone());
        drop(latest); // Release lock before calling get()
        self.get(&id)
    }

    /// Gets a compiled schema by its ID.
    ///
    /// Returns `None` if compiled caching is disabled, or if the schema
    /// is not in the cache or has expired.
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
            return Some(entry.access_clone());
        }

        None
    }

    /// Gets the latest compiled schema by component name.
    pub fn get_latest_compiled(&self, name: &str) -> Option<Arc<CompiledSchema>> {
        let latest = self.latest_versions.read().unwrap();
        let version = latest.get(name)?;
        let id = SchemaId::new(name, version.clone());
        drop(latest);
        self.get_compiled(&id)
    }

    /// Invalidates a specific schema, removing it from the cache.
    pub fn invalidate(&self, id: &SchemaId) {
        {
            let mut schemas = self.schemas.write().unwrap();
            schemas.remove(id);
        }

        {
            let mut compiled = self.compiled.write().unwrap();
            compiled.remove(id);
        }

        self.record_invalidation();
        self.update_entry_count();
    }

    /// Invalidates all versions of a component.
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

        self.record_invalidation();
        self.update_entry_count();
    }

    /// Clears all entries from the cache.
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

        self.update_entry_count();
    }

    /// Checks if a schema is in the cache.
    pub fn contains(&self, id: &SchemaId) -> bool {
        let schemas = self.schemas.read().unwrap();
        schemas.contains_key(id)
    }

    /// Returns the number of cached schemas.
    pub fn len(&self) -> usize {
        let schemas = self.schemas.read().unwrap();
        schemas.len()
    }

    /// Returns true if the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns cache statistics.
    pub fn stats(&self) -> CacheStats {
        self.stats.read().unwrap().clone()
    }

    /// Resets cache statistics.
    pub fn reset_stats(&self) {
        let mut stats = self.stats.write().unwrap();
        stats.reset();
        stats.entry_count = self.schemas.read().unwrap().len();
    }

    /// Removes expired entries from the cache.
    ///
    /// This is a no-op if TTL is not configured.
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

    /// Lists all cached component names.
    pub fn list_components(&self) -> Vec<String> {
        let latest = self.latest_versions.read().unwrap();
        latest.keys().cloned().collect()
    }

    /// Lists all cached schema IDs.
    pub fn list_ids(&self) -> Vec<SchemaId> {
        let schemas = self.schemas.read().unwrap();
        schemas.keys().cloned().collect()
    }

    // Private helpers

    fn maybe_evict(&self) {
        let schemas = self.schemas.read().unwrap();
        if schemas.len() < self.config.max_entries {
            return;
        }
        drop(schemas);

        // Find LRU entry
        let lru_id = {
            let schemas = self.schemas.read().unwrap();
            schemas
                .iter()
                .min_by_key(|(_, entry)| entry.last_accessed)
                .map(|(id, _)| id.clone())
        };

        if let Some(id) = lru_id {
            // Remove from all caches
            {
                let mut schemas = self.schemas.write().unwrap();
                schemas.remove(&id);
            }
            {
                let mut compiled = self.compiled.write().unwrap();
                compiled.remove(&id);
            }

            self.record_eviction();
            self.update_entry_count();
        }
    }

    fn record_hit(&self) {
        let mut stats = self.stats.write().unwrap();
        stats.hits += 1;
    }

    fn record_miss(&self) {
        let mut stats = self.stats.write().unwrap();
        stats.misses += 1;
    }

    fn record_eviction(&self) {
        let mut stats = self.stats.write().unwrap();
        stats.evictions += 1;
    }

    fn record_invalidation(&self) {
        let mut stats = self.stats.write().unwrap();
        stats.invalidations += 1;
    }

    fn update_entry_count(&self) {
        let count = self.schemas.read().unwrap().len();
        let mut stats = self.stats.write().unwrap();
        stats.entry_count = count;
    }
}

impl Default for SchemaCache {
    fn default() -> Self {
        Self::with_defaults()
    }
}

impl std::fmt::Debug for SchemaCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let stats = self.stats();
        f.debug_struct("SchemaCache")
            .field("config", &self.config)
            .field("entry_count", &stats.entry_count)
            .field("hit_rate", &stats.hit_rate())
            .finish()
    }
}

// ============================================================================
// CachedLoader
// ============================================================================

/// A wrapper that combines a cache with a loader function.
///
/// This provides transparent cache-through semantics: if a schema is not
/// in the cache, it will be loaded using the provided function and then
/// cached for future access.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::cache::{SchemaCache, CachedLoader};
/// use ecsdb_schema::{ComponentSchema, SchemaId, SchemaVersion};
/// use serde_json::json;
///
/// let cache = SchemaCache::with_defaults();
///
/// // Create a loader that returns a schema for "Position"
/// let loader = CachedLoader::new(cache, |id: &SchemaId| {
///     if id.name == "Position" {
///         Some(ComponentSchema::new("Position", json!({"type": "object"})))
///     } else {
///         None
///     }
/// });
///
/// // First call loads and caches
/// let id = SchemaId::new("Position", SchemaVersion::initial());
/// assert!(loader.get_or_load(&id).is_some());
///
/// // Second call returns from cache
/// assert!(loader.get_or_load(&id).is_some());
/// ```
pub struct CachedLoader<F>
where
    F: Fn(&SchemaId) -> Option<ComponentSchema>,
{
    cache: SchemaCache,
    loader: F,
}

impl<F> CachedLoader<F>
where
    F: Fn(&SchemaId) -> Option<ComponentSchema>,
{
    /// Creates a new cached loader.
    pub fn new(cache: SchemaCache, loader: F) -> Self {
        Self { cache, loader }
    }

    /// Gets a schema from cache or loads it.
    ///
    /// If the schema is in the cache, it is returned directly. Otherwise,
    /// the loader function is called, and if it returns a schema, that
    /// schema is cached and returned.
    pub fn get_or_load(&self, id: &SchemaId) -> Option<ComponentSchema> {
        // Try cache first
        if let Some(schema) = self.cache.get(id) {
            return Some(schema);
        }

        // Load and cache
        if let Some(schema) = (self.loader)(id) {
            let _ = self.cache.insert(schema.clone());
            return Some(schema);
        }

        None
    }

    /// Returns a reference to the underlying cache.
    pub fn cache(&self) -> &SchemaCache {
        &self.cache
    }

    /// Returns cache statistics.
    pub fn stats(&self) -> CacheStats {
        self.cache.stats()
    }
}

// ============================================================================
// CacheMaintenance
// ============================================================================

/// Background maintenance task for schema cache.
///
/// This can be used to periodically clean up expired entries from the cache.
///
/// # Example
///
/// ```rust,ignore
/// use ecsdb_schema::cache::{SchemaCache, CacheMaintenance, CacheConfig};
/// use std::sync::Arc;
/// use std::time::Duration;
///
/// let config = CacheConfig::default().with_ttl(Duration::from_secs(3600));
/// let cache = Arc::new(SchemaCache::new(config));
///
/// let maintenance = CacheMaintenance::new(Arc::clone(&cache), Duration::from_secs(60));
///
/// // Run in a background task
/// tokio::spawn(async move {
///     maintenance.run().await;
/// });
/// ```
pub struct CacheMaintenance {
    cache: Arc<SchemaCache>,
    cleanup_interval: Duration,
}

impl CacheMaintenance {
    /// Creates a new maintenance task.
    pub fn new(cache: Arc<SchemaCache>, cleanup_interval: Duration) -> Self {
        Self {
            cache,
            cleanup_interval,
        }
    }

    /// Runs the maintenance loop.
    ///
    /// This will periodically call `cleanup_expired()` on the cache.
    /// The loop runs indefinitely until the task is cancelled.
    pub async fn run(&self) {
        loop {
            tokio::time::sleep(self.cleanup_interval).await;
            self.cache.cleanup_expired();
        }
    }

    /// Performs a single cleanup cycle.
    pub fn cleanup_once(&self) {
        self.cache.cleanup_expired();
    }

    /// Returns a reference to the cache.
    pub fn cache(&self) -> &SchemaCache {
        &self.cache
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::thread;

    fn sample_schema(name: &str) -> ComponentSchema {
        ComponentSchema::new(
            name,
            json!({
                "type": "object",
                "properties": {
                    "value": { "type": "number" }
                }
            }),
        )
    }

    fn sample_schema_v2(name: &str) -> ComponentSchema {
        ComponentSchema::new(name, json!({"type": "object"}))
            .with_version(SchemaVersion::new(2, 0, 0))
    }

    // ========================================================================
    // CacheConfig tests
    // ========================================================================

    #[test]
    fn test_cache_config_default() {
        let config = CacheConfig::default();
        assert_eq!(config.max_entries, 1000);
        assert!(config.ttl.is_none());
        assert!(config.cache_compiled);
    }

    #[test]
    fn test_cache_config_builder() {
        let config = CacheConfig::default()
            .with_max_entries(500)
            .with_ttl(Duration::from_secs(60))
            .with_compiled(false);

        assert_eq!(config.max_entries, 500);
        assert_eq!(config.ttl, Some(Duration::from_secs(60)));
        assert!(!config.cache_compiled);
    }

    #[test]
    fn test_cache_config_new() {
        let config = CacheConfig::new(100);
        assert_eq!(config.max_entries, 100);
    }

    // ========================================================================
    // CacheStats tests
    // ========================================================================

    #[test]
    fn test_cache_stats_default() {
        let stats = CacheStats::default();
        assert_eq!(stats.hits, 0);
        assert_eq!(stats.misses, 0);
        assert_eq!(stats.evictions, 0);
        assert_eq!(stats.invalidations, 0);
        assert_eq!(stats.entry_count, 0);
    }

    #[test]
    fn test_cache_stats_hit_rate() {
        let mut stats = CacheStats::default();
        assert_eq!(stats.hit_rate(), 0.0);

        stats.hits = 80;
        stats.misses = 20;
        assert!((stats.hit_rate() - 0.8).abs() < 0.001);
    }

    #[test]
    fn test_cache_stats_total_requests() {
        let mut stats = CacheStats::default();
        stats.hits = 50;
        stats.misses = 30;
        assert_eq!(stats.total_requests(), 80);
    }

    #[test]
    fn test_cache_stats_reset() {
        let mut stats = CacheStats::default();
        stats.hits = 100;
        stats.misses = 50;
        stats.evictions = 10;
        stats.invalidations = 5;

        stats.reset();

        assert_eq!(stats.hits, 0);
        assert_eq!(stats.misses, 0);
        assert_eq!(stats.evictions, 0);
        assert_eq!(stats.invalidations, 0);
    }

    // ========================================================================
    // SchemaCache basic tests
    // ========================================================================

    #[test]
    fn test_cache_new() {
        let cache = SchemaCache::with_defaults();
        assert!(cache.is_empty());
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn test_cache_with_capacity() {
        let cache = SchemaCache::with_capacity(100);
        assert_eq!(cache.config().max_entries, 100);
    }

    #[test]
    fn test_cache_insert_and_get() {
        let cache = SchemaCache::with_defaults();
        let schema = sample_schema("Position");
        let id = schema.id();

        cache.insert(schema.clone()).unwrap();

        let retrieved = cache.get(&id);
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().name, "Position");
    }

    #[test]
    fn test_cache_get_nonexistent() {
        let cache = SchemaCache::with_defaults();
        let id = SchemaId::new("Unknown", SchemaVersion::initial());

        assert!(cache.get(&id).is_none());
    }

    #[test]
    fn test_cache_get_latest() {
        let cache = SchemaCache::with_defaults();

        // Insert v1
        let schema_v1 = sample_schema("Position");
        cache.insert(schema_v1).unwrap();

        // Insert v2
        let schema_v2 = sample_schema_v2("Position");
        cache.insert(schema_v2).unwrap();

        // get_latest should return v2
        let latest = cache.get_latest("Position");
        assert!(latest.is_some());
        assert_eq!(latest.unwrap().version, SchemaVersion::new(2, 0, 0));
    }

    #[test]
    fn test_cache_get_latest_nonexistent() {
        let cache = SchemaCache::with_defaults();
        assert!(cache.get_latest("Unknown").is_none());
    }

    #[test]
    fn test_cache_contains() {
        let cache = SchemaCache::with_defaults();
        let schema = sample_schema("Position");
        let id = schema.id();

        assert!(!cache.contains(&id));

        cache.insert(schema).unwrap();

        assert!(cache.contains(&id));
    }

    #[test]
    fn test_cache_len() {
        let cache = SchemaCache::with_defaults();

        cache.insert(sample_schema("A")).unwrap();
        cache.insert(sample_schema("B")).unwrap();
        cache.insert(sample_schema("C")).unwrap();

        assert_eq!(cache.len(), 3);
    }

    // ========================================================================
    // Compiled schema tests
    // ========================================================================

    #[test]
    fn test_cache_get_compiled() {
        let cache = SchemaCache::with_defaults();
        let schema = sample_schema("Position");
        let id = schema.id();

        cache.insert(schema).unwrap();

        let compiled = cache.get_compiled(&id);
        assert!(compiled.is_some());
    }

    #[test]
    fn test_cache_get_latest_compiled() {
        let cache = SchemaCache::with_defaults();
        cache.insert(sample_schema("Position")).unwrap();

        let compiled = cache.get_latest_compiled("Position");
        assert!(compiled.is_some());
    }

    #[test]
    fn test_cache_compiled_disabled() {
        let config = CacheConfig::default().with_compiled(false);
        let cache = SchemaCache::new(config);

        let schema = sample_schema("Position");
        let id = schema.id();
        cache.insert(schema).unwrap();

        // Raw schema should be cached
        assert!(cache.get(&id).is_some());

        // Compiled should not be cached
        assert!(cache.get_compiled(&id).is_none());
    }

    // ========================================================================
    // Invalidation tests
    // ========================================================================

    #[test]
    fn test_cache_invalidate() {
        let cache = SchemaCache::with_defaults();
        let schema = sample_schema("Position");
        let id = schema.id();

        cache.insert(schema).unwrap();
        assert!(cache.contains(&id));

        cache.invalidate(&id);
        assert!(!cache.contains(&id));
    }

    #[test]
    fn test_cache_invalidate_component() {
        let cache = SchemaCache::with_defaults();

        // Insert multiple versions
        cache.insert(sample_schema("Position")).unwrap();
        cache.insert(sample_schema_v2("Position")).unwrap();
        cache.insert(sample_schema("Health")).unwrap();

        assert_eq!(cache.len(), 3);

        cache.invalidate_component("Position");

        assert_eq!(cache.len(), 1);
        assert!(cache.get_latest("Health").is_some());
        assert!(cache.get_latest("Position").is_none());
    }

    #[test]
    fn test_cache_clear() {
        let cache = SchemaCache::with_defaults();

        cache.insert(sample_schema("A")).unwrap();
        cache.insert(sample_schema("B")).unwrap();

        assert_eq!(cache.len(), 2);

        cache.clear();

        assert!(cache.is_empty());
    }

    // ========================================================================
    // LRU eviction tests
    // ========================================================================

    #[test]
    fn test_cache_lru_eviction() {
        let config = CacheConfig::new(3);
        let cache = SchemaCache::new(config);

        // Insert 3 schemas (at capacity)
        cache.insert(sample_schema("A")).unwrap();
        cache.insert(sample_schema("B")).unwrap();
        cache.insert(sample_schema("C")).unwrap();

        // Access A and C to make B the LRU
        cache.get(&SchemaId::initial("A"));
        cache.get(&SchemaId::initial("C"));

        // Insert a 4th schema - should evict B
        cache.insert(sample_schema("D")).unwrap();

        assert_eq!(cache.len(), 3);
        assert!(cache.contains(&SchemaId::initial("A")));
        assert!(!cache.contains(&SchemaId::initial("B"))); // Evicted
        assert!(cache.contains(&SchemaId::initial("C")));
        assert!(cache.contains(&SchemaId::initial("D")));
    }

    #[test]
    fn test_cache_eviction_stats() {
        let config = CacheConfig::new(2);
        let cache = SchemaCache::new(config);

        cache.insert(sample_schema("A")).unwrap();
        cache.insert(sample_schema("B")).unwrap();
        cache.insert(sample_schema("C")).unwrap();

        let stats = cache.stats();
        assert_eq!(stats.evictions, 1);
    }

    // ========================================================================
    // TTL tests
    // ========================================================================

    #[test]
    fn test_cache_ttl_not_expired() {
        let config = CacheConfig::default().with_ttl(Duration::from_secs(60));
        let cache = SchemaCache::new(config);

        cache.insert(sample_schema("Position")).unwrap();

        // Should not be expired yet
        assert!(cache.get_latest("Position").is_some());
    }

    #[test]
    fn test_cache_cleanup_expired() {
        let config = CacheConfig::default().with_ttl(Duration::from_millis(1));
        let cache = SchemaCache::new(config);

        cache.insert(sample_schema("Position")).unwrap();

        // Wait for expiration
        thread::sleep(Duration::from_millis(10));

        // Manual cleanup
        cache.cleanup_expired();

        assert!(cache.is_empty());
    }

    #[test]
    fn test_cache_cleanup_no_ttl() {
        let cache = SchemaCache::with_defaults();
        cache.insert(sample_schema("Position")).unwrap();

        // Should be a no-op
        cache.cleanup_expired();

        assert!(!cache.is_empty());
    }

    // ========================================================================
    // Statistics tests
    // ========================================================================

    #[test]
    fn test_cache_stats_hits_misses() {
        let cache = SchemaCache::with_defaults();
        cache.insert(sample_schema("Position")).unwrap();

        // Hit
        cache.get(&SchemaId::initial("Position"));
        // Miss
        cache.get(&SchemaId::initial("Unknown"));

        let stats = cache.stats();
        assert_eq!(stats.hits, 1);
        assert_eq!(stats.misses, 1);
    }

    #[test]
    fn test_cache_stats_invalidations() {
        let cache = SchemaCache::with_defaults();
        cache.insert(sample_schema("Position")).unwrap();

        cache.invalidate(&SchemaId::initial("Position"));

        let stats = cache.stats();
        assert_eq!(stats.invalidations, 1);
    }

    #[test]
    fn test_cache_stats_entry_count() {
        let cache = SchemaCache::with_defaults();

        cache.insert(sample_schema("A")).unwrap();
        cache.insert(sample_schema("B")).unwrap();

        let stats = cache.stats();
        assert_eq!(stats.entry_count, 2);
    }

    #[test]
    fn test_cache_reset_stats() {
        let cache = SchemaCache::with_defaults();
        cache.insert(sample_schema("Position")).unwrap();
        cache.get(&SchemaId::initial("Position"));

        cache.reset_stats();

        let stats = cache.stats();
        assert_eq!(stats.hits, 0);
        assert_eq!(stats.misses, 0);
        assert_eq!(stats.entry_count, 1); // Entry count preserved
    }

    // ========================================================================
    // Listing tests
    // ========================================================================

    #[test]
    fn test_cache_list_components() {
        let cache = SchemaCache::with_defaults();
        cache.insert(sample_schema("Position")).unwrap();
        cache.insert(sample_schema("Health")).unwrap();
        cache.insert(sample_schema("Velocity")).unwrap();

        let components = cache.list_components();
        assert_eq!(components.len(), 3);
        assert!(components.contains(&"Position".to_string()));
        assert!(components.contains(&"Health".to_string()));
        assert!(components.contains(&"Velocity".to_string()));
    }

    #[test]
    fn test_cache_list_ids() {
        let cache = SchemaCache::with_defaults();
        cache.insert(sample_schema("Position")).unwrap();
        cache.insert(sample_schema_v2("Position")).unwrap();

        let ids = cache.list_ids();
        assert_eq!(ids.len(), 2);
    }

    // ========================================================================
    // Concurrent access tests
    // ========================================================================

    #[test]
    fn test_cache_concurrent_reads() {
        let cache = Arc::new(SchemaCache::with_defaults());
        cache.insert(sample_schema("Position")).unwrap();

        let mut handles = vec![];

        for _ in 0..10 {
            let cache_clone = Arc::clone(&cache);
            handles.push(thread::spawn(move || {
                for _ in 0..100 {
                    cache_clone.get_latest("Position");
                }
            }));
        }

        for handle in handles {
            handle.join().unwrap();
        }

        let stats = cache.stats();
        assert_eq!(stats.hits, 1000);
    }

    #[test]
    fn test_cache_concurrent_writes() {
        let cache = Arc::new(SchemaCache::with_defaults());

        let mut handles = vec![];

        for i in 0..10 {
            let cache_clone = Arc::clone(&cache);
            handles.push(thread::spawn(move || {
                let name = format!("Component{}", i);
                cache_clone.insert(sample_schema(&name)).unwrap();
            }));
        }

        for handle in handles {
            handle.join().unwrap();
        }

        assert_eq!(cache.len(), 10);
    }

    #[test]
    fn test_cache_concurrent_read_write() {
        let cache = Arc::new(SchemaCache::with_defaults());

        // Writer thread
        let cache_writer = Arc::clone(&cache);
        let writer = thread::spawn(move || {
            for i in 0..100 {
                let name = format!("Schema{}", i);
                let _ = cache_writer.insert(sample_schema(&name));
            }
        });

        // Reader thread
        let cache_reader = Arc::clone(&cache);
        let reader = thread::spawn(move || {
            for i in 0..100 {
                let name = format!("Schema{}", i);
                cache_reader.get_latest(&name);
            }
        });

        writer.join().unwrap();
        reader.join().unwrap();

        // Should have inserted all schemas
        assert_eq!(cache.len(), 100);
    }

    // ========================================================================
    // CachedLoader tests
    // ========================================================================

    #[test]
    fn test_cached_loader_cache_hit() {
        let cache = SchemaCache::with_defaults();
        cache.insert(sample_schema("Position")).unwrap();

        let loader = CachedLoader::new(cache, |_id: &SchemaId| {
            panic!("Loader should not be called on cache hit");
        });

        let result = loader.get_or_load(&SchemaId::initial("Position"));
        assert!(result.is_some());
    }

    #[test]
    fn test_cached_loader_cache_miss_then_load() {
        let cache = SchemaCache::with_defaults();

        let loader = CachedLoader::new(cache, |id: &SchemaId| {
            if id.name == "Position" {
                Some(sample_schema("Position"))
            } else {
                None
            }
        });

        // First call - loads
        let result = loader.get_or_load(&SchemaId::initial("Position"));
        assert!(result.is_some());

        // Second call - from cache
        let stats = loader.stats();
        assert_eq!(stats.misses, 1);

        let result = loader.get_or_load(&SchemaId::initial("Position"));
        assert!(result.is_some());

        let stats = loader.stats();
        assert_eq!(stats.hits, 1);
    }

    #[test]
    fn test_cached_loader_load_returns_none() {
        let cache = SchemaCache::with_defaults();

        let loader = CachedLoader::new(cache, |_id: &SchemaId| None);

        let result = loader.get_or_load(&SchemaId::initial("Unknown"));
        assert!(result.is_none());
    }

    // ========================================================================
    // Debug formatting tests
    // ========================================================================

    #[test]
    fn test_cache_debug() {
        let cache = SchemaCache::with_defaults();
        cache.insert(sample_schema("Position")).unwrap();

        let debug = format!("{:?}", cache);
        assert!(debug.contains("SchemaCache"));
        assert!(debug.contains("entry_count"));
    }
}
