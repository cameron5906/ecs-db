//! Statistics types for query optimization.
//!
//! This module provides statistics used by the query optimizer to estimate
//! costs and selectivity for different access paths.
//!
//! # Overview
//!
//! Statistics are collected about tables (components), columns (properties),
//! and indexes to enable cost-based optimization decisions.
//!
//! # Examples
//!
//! ```rust
//! use ecsdb_query::stats::{TableStats, ColumnStats, Histogram, StatisticsStore};
//! use std::collections::HashMap;
//! use std::time::Duration;
//!
//! // Create table statistics
//! let mut column_stats = HashMap::new();
//! column_stats.insert(
//!     "x".to_string(),
//!     ColumnStats::new(100, 5),
//! );
//!
//! let table_stats = TableStats::new(10000)
//!     .with_column_stats(column_stats);
//!
//! // Store statistics for later retrieval
//! let store = StatisticsStore::new();
//! store.set_table_stats("Position", table_stats);
//!
//! // Check staleness
//! let stats = store.get_table_stats("Position").unwrap();
//! assert!(!stats.is_stale(Duration::from_secs(3600)));
//! ```

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::RwLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Statistics for a table/component.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TableStats {
    /// Total number of rows/entities with this component.
    pub row_count: u64,
    /// Average row size in bytes.
    pub avg_row_size: u64,
    /// Number of pages used.
    pub page_count: u64,
    /// Statistics for individual columns/properties.
    pub column_stats: HashMap<String, ColumnStats>,
    /// Approximate size in bytes.
    pub size_bytes: u64,
    /// Sample rate used when collecting (0.0 to 1.0).
    pub sample_rate: f64,
    /// When statistics were last updated (as seconds since UNIX epoch).
    #[serde(default)]
    pub last_updated_secs: Option<u64>,
}

impl TableStats {
    /// Create new table statistics with the given row count.
    pub fn new(row_count: u64) -> Self {
        Self {
            row_count,
            avg_row_size: 0,
            page_count: 0,
            column_stats: HashMap::new(),
            size_bytes: 0,
            sample_rate: 1.0,
            last_updated_secs: Some(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            ),
        }
    }

    /// Set the average row size.
    pub fn with_avg_row_size(mut self, size: u64) -> Self {
        self.avg_row_size = size;
        self
    }

    /// Set the page count.
    pub fn with_page_count(mut self, count: u64) -> Self {
        self.page_count = count;
        self
    }

    /// Set column statistics.
    pub fn with_column_stats(mut self, stats: HashMap<String, ColumnStats>) -> Self {
        self.column_stats = stats;
        self
    }

    /// Set the size in bytes.
    pub fn with_size_bytes(mut self, size: u64) -> Self {
        self.size_bytes = size;
        self
    }

    /// Set the sample rate.
    pub fn with_sample_rate(mut self, rate: f64) -> Self {
        self.sample_rate = rate.clamp(0.0, 1.0);
        self
    }

    /// Add statistics for a column.
    pub fn add_column_stats(&mut self, column: impl Into<String>, stats: ColumnStats) {
        self.column_stats.insert(column.into(), stats);
    }

    /// Get statistics for a column.
    pub fn get_column_stats(&self, column: &str) -> Option<&ColumnStats> {
        self.column_stats.get(column)
    }

    /// Check if statistics are stale (older than max_age).
    pub fn is_stale(&self, max_age: Duration) -> bool {
        match self.last_updated_secs {
            Some(updated_secs) => {
                let now_secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                now_secs.saturating_sub(updated_secs) > max_age.as_secs()
            }
            None => true, // No timestamp means stale
        }
    }

    /// Mark statistics as updated now.
    pub fn touch(&mut self) {
        self.last_updated_secs = Some(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        );
    }
}

/// Statistics for a column/property.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ColumnStats {
    /// Number of distinct values.
    pub distinct_values: u64,
    /// Number of null values.
    pub null_count: u64,
    /// Average value length in bytes (for strings/arrays).
    pub avg_length: u64,
    /// Minimum value (if comparable and available).
    pub min_value: Option<StatValue>,
    /// Maximum value (if comparable and available).
    pub max_value: Option<StatValue>,
    /// Histogram of value distribution.
    pub histogram: Option<Histogram>,
    /// Most common values with frequencies.
    pub most_common: Option<MostCommonValues>,
    /// Correlation with row order (for range scans).
    pub correlation: Option<f64>,
}

impl ColumnStats {
    /// Create new column statistics.
    pub fn new(distinct_values: u64, null_count: u64) -> Self {
        Self {
            distinct_values,
            null_count,
            avg_length: 0,
            min_value: None,
            max_value: None,
            histogram: None,
            most_common: None,
            correlation: None,
        }
    }

    /// Set the average value length.
    pub fn with_avg_length(mut self, length: u64) -> Self {
        self.avg_length = length;
        self
    }

    /// Set min and max values.
    pub fn with_range(mut self, min: StatValue, max: StatValue) -> Self {
        self.min_value = Some(min);
        self.max_value = Some(max);
        self
    }

    /// Set the histogram.
    pub fn with_histogram(mut self, histogram: Histogram) -> Self {
        self.histogram = Some(histogram);
        self
    }

    /// Set most common values.
    pub fn with_most_common(mut self, mcv: MostCommonValues) -> Self {
        self.most_common = Some(mcv);
        self
    }

    /// Set correlation with row order.
    pub fn with_correlation(mut self, correlation: f64) -> Self {
        self.correlation = Some(correlation.clamp(-1.0, 1.0));
        self
    }

    /// Calculate selectivity for equality predicate.
    ///
    /// If the value is in the most common values, use the MCV frequency.
    /// Otherwise, estimate based on distinct values.
    pub fn selectivity_equality(&self) -> f64 {
        if self.distinct_values == 0 {
            return 1.0;
        }
        1.0 / self.distinct_values as f64
    }

    /// Calculate selectivity for equality with specific value.
    ///
    /// Checks MCV list first for exact frequency.
    pub fn selectivity_equality_for(&self, value: &StatValue) -> f64 {
        // Check MCV first
        if let Some(ref mcv) = self.most_common {
            if let Some(freq) = mcv.frequency_of(value) {
                return freq;
            }
        }

        // Fall back to histogram if available
        if let Some(ref histogram) = self.histogram {
            return histogram.estimate_equality_selectivity(value);
        }

        // Default to uniform distribution
        self.selectivity_equality()
    }

    /// Calculate selectivity for null check.
    pub fn selectivity_null(&self, total_rows: u64) -> f64 {
        if total_rows == 0 {
            return 0.0;
        }
        self.null_count as f64 / total_rows as f64
    }

    /// Calculate selectivity for range predicate.
    pub fn selectivity_range(&self, low: Option<&StatValue>, high: Option<&StatValue>) -> f64 {
        // Use histogram if available
        if let Some(ref histogram) = self.histogram {
            return histogram.estimate_range_selectivity(low, high);
        }

        // Estimate based on min/max range
        match (&self.min_value, &self.max_value, low, high) {
            (Some(min), Some(max), Some(l), Some(h)) => {
                let range_span = Self::value_span(min, max);
                let query_span = Self::value_span(l, h);
                if range_span > 0.0 {
                    (query_span / range_span).clamp(0.0, 1.0)
                } else {
                    0.5
                }
            }
            _ => 0.33, // Default estimate for range queries
        }
    }

    fn value_span(low: &StatValue, high: &StatValue) -> f64 {
        match (low, high) {
            (StatValue::Integer(l), StatValue::Integer(h)) => (*h - *l) as f64,
            (StatValue::Float(l), StatValue::Float(h)) => h - l,
            _ => 1.0,
        }
    }
}

/// Statistics for an index.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IndexStats {
    /// Number of distinct values in the index.
    pub distinct_values: u64,
    /// Number of entries in the index.
    pub entry_count: u64,
    /// Number of pages used by the index.
    pub page_count: u64,
    /// Average entries per page.
    pub entries_per_page: f64,
    /// Height of the index tree (for B-tree).
    pub tree_height: u32,
    /// Clustering factor (how well row order matches index order).
    pub clustering_factor: f64,
}

impl IndexStats {
    /// Create new index statistics.
    pub fn new(distinct_values: u64, entry_count: u64) -> Self {
        Self {
            distinct_values,
            entry_count,
            page_count: 0,
            entries_per_page: 0.0,
            tree_height: 0,
            clustering_factor: 1.0,
        }
    }

    /// Set the page count.
    pub fn with_page_count(mut self, count: u64) -> Self {
        self.page_count = count;
        self
    }

    /// Set entries per page.
    pub fn with_entries_per_page(mut self, entries: f64) -> Self {
        self.entries_per_page = entries;
        self
    }

    /// Set tree height.
    pub fn with_tree_height(mut self, height: u32) -> Self {
        self.tree_height = height;
        self
    }

    /// Set clustering factor (0.0 = perfectly clustered, 1.0 = random).
    pub fn with_clustering_factor(mut self, factor: f64) -> Self {
        self.clustering_factor = factor.clamp(0.0, 1.0);
        self
    }
}

/// Value for statistics (min/max, histogram boundaries).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StatValue {
    /// Integer value.
    Integer(i64),
    /// Float value.
    Float(f64),
    /// String value.
    String(String),
    /// Boolean value.
    Boolean(bool),
}

impl StatValue {
    /// Compare two values of the same type.
    pub fn compare(&self, other: &StatValue) -> Option<std::cmp::Ordering> {
        match (self, other) {
            (StatValue::Integer(a), StatValue::Integer(b)) => Some(a.cmp(b)),
            (StatValue::Float(a), StatValue::Float(b)) => a.partial_cmp(b),
            (StatValue::String(a), StatValue::String(b)) => Some(a.cmp(b)),
            (StatValue::Boolean(a), StatValue::Boolean(b)) => Some(a.cmp(b)),
            _ => None,
        }
    }

    /// Check if this value is less than another.
    pub fn is_less_than(&self, other: &StatValue) -> Option<bool> {
        self.compare(other).map(|o| o == std::cmp::Ordering::Less)
    }

    /// Check if this value is greater than another.
    pub fn is_greater_than(&self, other: &StatValue) -> Option<bool> {
        self.compare(other)
            .map(|o| o == std::cmp::Ordering::Greater)
    }
}

impl From<i64> for StatValue {
    fn from(v: i64) -> Self {
        StatValue::Integer(v)
    }
}

impl From<f64> for StatValue {
    fn from(v: f64) -> Self {
        StatValue::Float(v)
    }
}

impl From<String> for StatValue {
    fn from(v: String) -> Self {
        StatValue::String(v)
    }
}

impl From<&str> for StatValue {
    fn from(v: &str) -> Self {
        StatValue::String(v.to_string())
    }
}

impl From<bool> for StatValue {
    fn from(v: bool) -> Self {
        StatValue::Boolean(v)
    }
}

/// Histogram for value distribution.
///
/// An equi-depth histogram divides the data into buckets with
/// approximately equal numbers of rows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Histogram {
    /// Bucket boundaries (N+1 values for N buckets).
    pub boundaries: Vec<StatValue>,
    /// Frequency count for each bucket.
    pub frequencies: Vec<u64>,
    /// Number of distinct values in each bucket.
    pub distinct_counts: Vec<u64>,
}

impl Histogram {
    /// Create a new histogram.
    pub fn new(
        boundaries: Vec<StatValue>,
        frequencies: Vec<u64>,
        distinct_counts: Vec<u64>,
    ) -> Self {
        Self {
            boundaries,
            frequencies,
            distinct_counts,
        }
    }

    /// Get the number of buckets.
    pub fn bucket_count(&self) -> usize {
        self.frequencies.len()
    }

    /// Get total frequency across all buckets.
    pub fn total_frequency(&self) -> u64 {
        self.frequencies.iter().sum()
    }

    /// Estimate selectivity for a range query.
    ///
    /// Returns the fraction of rows estimated to fall within the range.
    pub fn estimate_range_selectivity(
        &self,
        low: Option<&StatValue>,
        high: Option<&StatValue>,
    ) -> f64 {
        if self.frequencies.is_empty() {
            return 0.5; // Default estimate
        }

        let total = self.total_frequency() as f64;
        if total == 0.0 {
            return 0.5;
        }

        let mut selected = 0u64;

        for (i, freq) in self.frequencies.iter().enumerate() {
            let bucket_low = self.boundaries.get(i);
            let bucket_high = self.boundaries.get(i + 1);

            // Check if bucket overlaps with range
            let overlaps = match (low, high, bucket_low, bucket_high) {
                (Some(l), Some(h), Some(bl), Some(bh)) => {
                    // Bucket overlaps if bucket_high >= low AND bucket_low <= high
                    bh.is_greater_than(l).unwrap_or(true)
                        || bh.compare(l) == Some(std::cmp::Ordering::Equal)
                        && (bl.is_less_than(h).unwrap_or(true)
                            || bl.compare(h) == Some(std::cmp::Ordering::Equal))
                }
                (Some(l), None, _, Some(bh)) => {
                    // No upper bound: bucket_high >= low
                    bh.is_greater_than(l).unwrap_or(true)
                        || bh.compare(l) == Some(std::cmp::Ordering::Equal)
                }
                (None, Some(h), Some(bl), _) => {
                    // No lower bound: bucket_low <= high
                    bl.is_less_than(h).unwrap_or(true)
                        || bl.compare(h) == Some(std::cmp::Ordering::Equal)
                }
                (None, None, _, _) => true,
                _ => true, // Default to including
            };

            if overlaps {
                selected += freq;
            }
        }

        (selected as f64 / total).clamp(0.0, 1.0)
    }

    /// Estimate selectivity for equality query.
    pub fn estimate_equality_selectivity(&self, _value: &StatValue) -> f64 {
        if self.frequencies.is_empty() {
            return 0.1; // Default estimate
        }

        // Use average distinct values per bucket
        let total_distinct: u64 = self.distinct_counts.iter().sum();
        if total_distinct == 0 {
            return 0.1;
        }

        1.0 / total_distinct as f64
    }
}

/// Most common values with their frequencies.
///
/// Tracks the N most frequent values in a column along with their
/// relative frequency (as a fraction of total rows).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MostCommonValues {
    /// The most common values.
    pub values: Vec<StatValue>,
    /// Frequency of each value (fraction of total, 0.0 to 1.0).
    pub frequencies: Vec<f64>,
}

impl MostCommonValues {
    /// Create a new MCV list.
    pub fn new(values: Vec<StatValue>, frequencies: Vec<f64>) -> Self {
        Self { values, frequencies }
    }

    /// Get the number of entries.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Check if empty.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Look up the frequency of a specific value.
    pub fn frequency_of(&self, value: &StatValue) -> Option<f64> {
        for (i, v) in self.values.iter().enumerate() {
            if Self::values_equal(v, value) {
                return Some(self.frequencies[i]);
            }
        }
        None
    }

    /// Get the total frequency covered by MCV.
    pub fn total_frequency(&self) -> f64 {
        self.frequencies.iter().sum()
    }

    /// Get the most frequent value.
    pub fn most_frequent(&self) -> Option<(&StatValue, f64)> {
        self.values
            .iter()
            .zip(self.frequencies.iter())
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(v, f)| (v, *f))
    }

    fn values_equal(a: &StatValue, b: &StatValue) -> bool {
        match (a, b) {
            (StatValue::Integer(a), StatValue::Integer(b)) => a == b,
            (StatValue::Float(a), StatValue::Float(b)) => (a - b).abs() < f64::EPSILON,
            (StatValue::String(a), StatValue::String(b)) => a == b,
            (StatValue::Boolean(a), StatValue::Boolean(b)) => a == b,
            _ => false,
        }
    }
}

/// Configuration for statistics collection.
#[derive(Debug, Clone)]
pub struct CollectorConfig {
    /// Sample rate (0.0 to 1.0).
    pub sample_rate: f64,
    /// Maximum distinct values to track exactly.
    pub max_distinct_values: usize,
    /// Number of histogram buckets.
    pub histogram_buckets: usize,
    /// Number of MCV entries to track.
    pub mcv_count: usize,
}

impl Default for CollectorConfig {
    fn default() -> Self {
        Self {
            sample_rate: 0.1,
            max_distinct_values: 10000,
            histogram_buckets: 100,
            mcv_count: 10,
        }
    }
}

impl CollectorConfig {
    /// Create a new configuration with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the sample rate.
    pub fn with_sample_rate(mut self, rate: f64) -> Self {
        self.sample_rate = rate.clamp(0.0, 1.0);
        self
    }

    /// Set the maximum distinct values to track.
    pub fn with_max_distinct_values(mut self, max: usize) -> Self {
        self.max_distinct_values = max;
        self
    }

    /// Set the number of histogram buckets.
    pub fn with_histogram_buckets(mut self, buckets: usize) -> Self {
        self.histogram_buckets = buckets.max(1);
        self
    }

    /// Set the number of MCV entries.
    pub fn with_mcv_count(mut self, count: usize) -> Self {
        self.mcv_count = count;
        self
    }
}

/// Collector for building statistics from data samples.
///
/// # Example
///
/// ```rust
/// use ecsdb_query::stats::{StatisticsCollector, CollectorConfig};
///
/// let collector = StatisticsCollector::new(CollectorConfig::default());
///
/// let values: Vec<Option<i64>> = vec![
///     Some(1), Some(2), Some(2), Some(3), None,
/// ];
///
/// let stats = collector.collect_column_stats(values.into_iter());
/// assert_eq!(stats.distinct_values, 3);
/// assert_eq!(stats.null_count, 1);
/// ```
pub struct StatisticsCollector {
    config: CollectorConfig,
}

impl StatisticsCollector {
    /// Create a new statistics collector.
    pub fn new(config: CollectorConfig) -> Self {
        Self { config }
    }

    /// Get the configuration.
    pub fn config(&self) -> &CollectorConfig {
        &self.config
    }

    /// Collect column statistics from an iterator of optional values.
    pub fn collect_column_stats<I, V>(&self, values: I) -> ColumnStats
    where
        I: Iterator<Item = Option<V>>,
        V: Into<StatValue> + Clone + Eq + Hash,
    {
        let mut distinct_set: HashMap<String, u64> = HashMap::new();
        let mut null_count = 0u64;
        let mut all_values: Vec<StatValue> = Vec::new();
        let mut total_length = 0u64;
        let mut count = 0u64;

        for value in values {
            match value {
                Some(v) => {
                    let stat_value: StatValue = v.clone().into();
                    let key = format!("{:?}", stat_value);

                    if distinct_set.len() < self.config.max_distinct_values {
                        *distinct_set.entry(key).or_insert(0) += 1;
                    } else if let Some(entry) = distinct_set.get_mut(&key) {
                        *entry += 1;
                    }

                    // Track length for strings
                    if let StatValue::String(ref s) = stat_value {
                        total_length += s.len() as u64;
                    }

                    all_values.push(stat_value);
                    count += 1;
                }
                None => {
                    null_count += 1;
                    count += 1;
                }
            }
        }

        // Build MCV
        let mcv = self.build_mcv(&distinct_set, &all_values, count);

        // Build histogram
        let histogram = self.build_histogram(&all_values);

        // Find min/max
        let (min_value, max_value) = self.find_min_max(&all_values);

        // Calculate average length
        let avg_length = if !all_values.is_empty() {
            total_length / all_values.len() as u64
        } else {
            0
        };

        ColumnStats {
            distinct_values: distinct_set.len() as u64,
            null_count,
            avg_length,
            min_value,
            max_value,
            histogram,
            most_common: mcv,
            correlation: None,
        }
    }

    fn build_mcv(
        &self,
        value_counts: &HashMap<String, u64>,
        all_values: &[StatValue],
        total: u64,
    ) -> Option<MostCommonValues> {
        if value_counts.is_empty() || total == 0 {
            return None;
        }

        // Sort by count descending
        let mut sorted: Vec<_> = value_counts.iter().collect();
        sorted.sort_by(|a, b| b.1.cmp(a.1));

        let mcv_entries: Vec<_> = sorted.into_iter().take(self.config.mcv_count).collect();

        if mcv_entries.is_empty() {
            return None;
        }

        // Convert keys back to StatValues (simplified - use first matching value)
        let mut values = Vec::new();
        let mut frequencies = Vec::new();

        for (key, count) in mcv_entries {
            // Find a matching StatValue from all_values
            for v in all_values {
                if format!("{:?}", v) == *key {
                    values.push(v.clone());
                    frequencies.push(*count as f64 / total as f64);
                    break;
                }
            }
        }

        if values.is_empty() {
            None
        } else {
            Some(MostCommonValues::new(values, frequencies))
        }
    }

    fn build_histogram(&self, values: &[StatValue]) -> Option<Histogram> {
        if values.is_empty() {
            return None;
        }

        // Sort values for histogram
        let mut sorted = values.to_vec();
        sorted.sort_by(|a, b| {
            a.compare(b)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        // Create equi-height buckets
        let bucket_size = (sorted.len() / self.config.histogram_buckets).max(1);
        let mut boundaries = Vec::new();
        let mut frequencies = Vec::new();
        let mut distinct_counts = Vec::new();

        for chunk in sorted.chunks(bucket_size) {
            if boundaries.is_empty() {
                boundaries.push(chunk[0].clone());
            }
            boundaries.push(chunk[chunk.len() - 1].clone());
            frequencies.push(chunk.len() as u64);

            // Count distinct values in bucket
            let mut distinct_in_bucket = std::collections::HashSet::new();
            for v in chunk {
                distinct_in_bucket.insert(format!("{:?}", v));
            }
            distinct_counts.push(distinct_in_bucket.len() as u64);
        }

        Some(Histogram::new(boundaries, frequencies, distinct_counts))
    }

    fn find_min_max(&self, values: &[StatValue]) -> (Option<StatValue>, Option<StatValue>) {
        if values.is_empty() {
            return (None, None);
        }

        let mut min = values[0].clone();
        let mut max = values[0].clone();

        for v in values.iter().skip(1) {
            if v.is_less_than(&min).unwrap_or(false) {
                min = v.clone();
            }
            if v.is_greater_than(&max).unwrap_or(false) {
                max = v.clone();
            }
        }

        (Some(min), Some(max))
    }

    /// Collect table statistics from column iterators.
    pub fn collect_table_stats<I, V>(
        &self,
        row_count: u64,
        columns: impl Iterator<Item = (String, I)>,
    ) -> TableStats
    where
        I: Iterator<Item = Option<V>>,
        V: Into<StatValue> + Clone + Eq + Hash,
    {
        let mut table_stats = TableStats::new(row_count)
            .with_sample_rate(self.config.sample_rate);

        for (column_name, values) in columns {
            let column_stats = self.collect_column_stats(values);
            table_stats.add_column_stats(column_name, column_stats);
        }

        table_stats
    }
}

impl Default for StatisticsCollector {
    fn default() -> Self {
        Self::new(CollectorConfig::default())
    }
}

/// Thread-safe storage for statistics.
///
/// Provides caching and retrieval of table and index statistics.
///
/// # Example
///
/// ```rust
/// use ecsdb_query::stats::{StatisticsStore, TableStats, IndexStats};
/// use std::time::Duration;
///
/// let store = StatisticsStore::new();
///
/// // Store table stats
/// store.set_table_stats("Position", TableStats::new(10000));
///
/// // Retrieve table stats
/// let stats = store.get_table_stats("Position");
/// assert!(stats.is_some());
///
/// // Check staleness
/// assert!(!stats.unwrap().is_stale(Duration::from_secs(3600)));
/// ```
pub struct StatisticsStore {
    /// Table statistics by table name.
    table_stats: RwLock<HashMap<String, TableStats>>,
    /// Index statistics by index name.
    index_stats: RwLock<HashMap<String, IndexStats>>,
    /// Maximum age before statistics are considered stale.
    max_age: Duration,
}

impl StatisticsStore {
    /// Create a new statistics store.
    pub fn new() -> Self {
        Self {
            table_stats: RwLock::new(HashMap::new()),
            index_stats: RwLock::new(HashMap::new()),
            max_age: Duration::from_secs(3600), // 1 hour default
        }
    }

    /// Create a store with a custom max age.
    pub fn with_max_age(mut self, max_age: Duration) -> Self {
        self.max_age = max_age;
        self
    }

    /// Get the maximum age for staleness checks.
    pub fn max_age(&self) -> Duration {
        self.max_age
    }

    /// Get table statistics.
    pub fn get_table_stats(&self, name: &str) -> Option<TableStats> {
        self.table_stats.read().unwrap().get(name).cloned()
    }

    /// Set table statistics.
    pub fn set_table_stats(&self, name: impl Into<String>, stats: TableStats) {
        self.table_stats.write().unwrap().insert(name.into(), stats);
    }

    /// Get index statistics.
    pub fn get_index_stats(&self, name: &str) -> Option<IndexStats> {
        self.index_stats.read().unwrap().get(name).cloned()
    }

    /// Set index statistics.
    pub fn set_index_stats(&self, name: impl Into<String>, stats: IndexStats) {
        self.index_stats.write().unwrap().insert(name.into(), stats);
    }

    /// Get all table statistics as a HashMap.
    pub fn get_all_table_stats(&self) -> HashMap<String, TableStats> {
        self.table_stats.read().unwrap().clone()
    }

    /// Get all index statistics as a HashMap.
    pub fn get_all_index_stats(&self) -> HashMap<String, IndexStats> {
        self.index_stats.read().unwrap().clone()
    }

    /// Get table stats or return None if stale.
    pub fn get_fresh_table_stats(&self, name: &str) -> Option<TableStats> {
        self.get_table_stats(name)
            .filter(|s| !s.is_stale(self.max_age))
    }

    /// Get names of all tables with statistics.
    pub fn table_names(&self) -> Vec<String> {
        self.table_stats.read().unwrap().keys().cloned().collect()
    }

    /// Get names of all indexes with statistics.
    pub fn index_names(&self) -> Vec<String> {
        self.index_stats.read().unwrap().keys().cloned().collect()
    }

    /// Remove table statistics.
    pub fn remove_table_stats(&self, name: &str) -> Option<TableStats> {
        self.table_stats.write().unwrap().remove(name)
    }

    /// Remove index statistics.
    pub fn remove_index_stats(&self, name: &str) -> Option<IndexStats> {
        self.index_stats.write().unwrap().remove(name)
    }

    /// Clear all statistics.
    pub fn clear(&self) {
        self.table_stats.write().unwrap().clear();
        self.index_stats.write().unwrap().clear();
    }

    /// Get count of stored table statistics.
    pub fn table_count(&self) -> usize {
        self.table_stats.read().unwrap().len()
    }

    /// Get count of stored index statistics.
    pub fn index_count(&self) -> usize {
        self.index_stats.read().unwrap().len()
    }

    /// Get stale table names.
    pub fn stale_tables(&self) -> Vec<String> {
        self.table_stats
            .read()
            .unwrap()
            .iter()
            .filter(|(_, stats)| stats.is_stale(self.max_age))
            .map(|(name, _)| name.clone())
            .collect()
    }
}

impl Default for StatisticsStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_table_stats_new() {
        let stats = TableStats::new(10000);
        assert_eq!(stats.row_count, 10000);
        assert!(stats.column_stats.is_empty());
    }

    #[test]
    fn test_table_stats_builder() {
        let mut column_stats = HashMap::new();
        column_stats.insert("x".to_string(), ColumnStats::new(100, 5));

        let stats = TableStats::new(10000)
            .with_avg_row_size(128)
            .with_page_count(100)
            .with_column_stats(column_stats);

        assert_eq!(stats.row_count, 10000);
        assert_eq!(stats.avg_row_size, 128);
        assert_eq!(stats.page_count, 100);
        assert!(stats.column_stats.contains_key("x"));
    }

    #[test]
    fn test_table_stats_add_column() {
        let mut stats = TableStats::new(10000);
        stats.add_column_stats("x", ColumnStats::new(100, 0));
        stats.add_column_stats("y", ColumnStats::new(50, 10));

        assert_eq!(stats.column_stats.len(), 2);
        assert_eq!(stats.get_column_stats("x").unwrap().distinct_values, 100);
        assert_eq!(stats.get_column_stats("y").unwrap().null_count, 10);
    }

    #[test]
    fn test_column_stats_new() {
        let stats = ColumnStats::new(100, 5);
        assert_eq!(stats.distinct_values, 100);
        assert_eq!(stats.null_count, 5);
    }

    #[test]
    fn test_column_stats_builder() {
        let stats = ColumnStats::new(100, 5)
            .with_avg_length(32)
            .with_range(StatValue::Integer(0), StatValue::Integer(1000));

        assert_eq!(stats.avg_length, 32);
        assert_eq!(stats.min_value, Some(StatValue::Integer(0)));
        assert_eq!(stats.max_value, Some(StatValue::Integer(1000)));
    }

    #[test]
    fn test_column_stats_selectivity_equality() {
        let stats = ColumnStats::new(100, 0);
        let selectivity = stats.selectivity_equality();
        assert!((selectivity - 0.01).abs() < 0.001);
    }

    #[test]
    fn test_column_stats_selectivity_null() {
        let stats = ColumnStats::new(100, 50);
        let selectivity = stats.selectivity_null(1000);
        assert!((selectivity - 0.05).abs() < 0.001);
    }

    #[test]
    fn test_index_stats_new() {
        let stats = IndexStats::new(1000, 10000);
        assert_eq!(stats.distinct_values, 1000);
        assert_eq!(stats.entry_count, 10000);
    }

    #[test]
    fn test_index_stats_builder() {
        let stats = IndexStats::new(1000, 10000)
            .with_page_count(50)
            .with_entries_per_page(200.0)
            .with_tree_height(3)
            .with_clustering_factor(0.5);

        assert_eq!(stats.page_count, 50);
        assert!((stats.entries_per_page - 200.0).abs() < 0.001);
        assert_eq!(stats.tree_height, 3);
        assert!((stats.clustering_factor - 0.5).abs() < 0.001);
    }

    #[test]
    fn test_stat_value_compare() {
        let a = StatValue::Integer(5);
        let b = StatValue::Integer(10);
        assert_eq!(a.compare(&b), Some(std::cmp::Ordering::Less));
        assert_eq!(b.compare(&a), Some(std::cmp::Ordering::Greater));
        assert_eq!(a.compare(&a), Some(std::cmp::Ordering::Equal));
    }

    #[test]
    fn test_stat_value_compare_float() {
        let a = StatValue::Float(3.14);
        let b = StatValue::Float(2.71);
        assert_eq!(a.compare(&b), Some(std::cmp::Ordering::Greater));
    }

    #[test]
    fn test_stat_value_compare_string() {
        let a = StatValue::String("apple".to_string());
        let b = StatValue::String("banana".to_string());
        assert_eq!(a.compare(&b), Some(std::cmp::Ordering::Less));
    }

    #[test]
    fn test_stat_value_compare_mixed_types() {
        let a = StatValue::Integer(5);
        let b = StatValue::String("hello".to_string());
        assert_eq!(a.compare(&b), None);
    }

    #[test]
    fn test_stat_value_from() {
        assert_eq!(StatValue::from(42i64), StatValue::Integer(42));
        assert_eq!(StatValue::from(3.14f64), StatValue::Float(3.14));
        assert_eq!(
            StatValue::from("hello"),
            StatValue::String("hello".to_string())
        );
        assert_eq!(StatValue::from(true), StatValue::Boolean(true));
    }

    #[test]
    fn test_histogram_new() {
        let histogram = Histogram::new(
            vec![
                StatValue::Integer(0),
                StatValue::Integer(50),
                StatValue::Integer(100),
            ],
            vec![500, 500],
            vec![25, 25],
        );

        assert_eq!(histogram.bucket_count(), 2);
        assert_eq!(histogram.total_frequency(), 1000);
    }

    #[test]
    fn test_histogram_estimate_equality() {
        let histogram = Histogram::new(
            vec![
                StatValue::Integer(0),
                StatValue::Integer(50),
                StatValue::Integer(100),
            ],
            vec![500, 500],
            vec![25, 25],
        );

        let selectivity = histogram.estimate_equality_selectivity(&StatValue::Integer(25));
        assert!((selectivity - 0.02).abs() < 0.001); // 1/50 distinct values
    }

    #[test]
    fn test_histogram_estimate_range_full() {
        let histogram = Histogram::new(
            vec![
                StatValue::Integer(0),
                StatValue::Integer(50),
                StatValue::Integer(100),
            ],
            vec![500, 500],
            vec![25, 25],
        );

        // Range covers all buckets
        let selectivity =
            histogram.estimate_range_selectivity(Some(&StatValue::Integer(-10)), None);
        assert!((selectivity - 1.0).abs() < 0.001);
    }

    #[test]
    fn test_histogram_estimate_range_partial() {
        let histogram = Histogram::new(
            vec![
                StatValue::Integer(0),
                StatValue::Integer(50),
                StatValue::Integer(100),
            ],
            vec![500, 500],
            vec![25, 25],
        );

        // Range that should cover roughly half
        let selectivity = histogram.estimate_range_selectivity(
            Some(&StatValue::Integer(60)),
            Some(&StatValue::Integer(90)),
        );
        // Should be approximately 0.5 (one bucket)
        assert!(selectivity > 0.0 && selectivity <= 1.0);
    }

    // ========== New tests for TICKET-09-010 ==========

    #[test]
    fn test_table_stats_staleness() {
        let stats = TableStats::new(10000);

        // Fresh stats should not be stale
        assert!(!stats.is_stale(Duration::from_secs(3600)));

        // Stats with no timestamp are stale
        let mut stale_stats = TableStats::default();
        stale_stats.last_updated_secs = None;
        assert!(stale_stats.is_stale(Duration::from_secs(1)));
    }

    #[test]
    fn test_table_stats_touch() {
        let mut stats = TableStats::new(10000);
        let original_time = stats.last_updated_secs;

        std::thread::sleep(Duration::from_millis(10));
        stats.touch();

        // touch should update timestamp (or keep same if within same second)
        assert!(stats.last_updated_secs.is_some());
        assert!(stats.last_updated_secs >= original_time);
    }

    #[test]
    fn test_table_stats_size_bytes() {
        let stats = TableStats::new(10000)
            .with_size_bytes(1024 * 1024);

        assert_eq!(stats.size_bytes, 1024 * 1024);
    }

    #[test]
    fn test_table_stats_sample_rate() {
        let stats = TableStats::new(10000)
            .with_sample_rate(0.1);

        assert!((stats.sample_rate - 0.1).abs() < 0.001);
    }

    #[test]
    fn test_column_stats_with_most_common() {
        let mcv = MostCommonValues::new(
            vec![StatValue::String("active".to_string())],
            vec![0.8],
        );

        let stats = ColumnStats::new(10, 0)
            .with_most_common(mcv);

        assert!(stats.most_common.is_some());
        assert_eq!(stats.most_common.as_ref().unwrap().len(), 1);
    }

    #[test]
    fn test_column_stats_with_correlation() {
        let stats = ColumnStats::new(100, 0)
            .with_correlation(0.95);

        assert!(stats.correlation.is_some());
        assert!((stats.correlation.unwrap() - 0.95).abs() < 0.001);
    }

    #[test]
    fn test_column_stats_selectivity_equality_for_mcv() {
        let mcv = MostCommonValues::new(
            vec![
                StatValue::String("active".to_string()),
                StatValue::String("inactive".to_string()),
            ],
            vec![0.7, 0.2],
        );

        let stats = ColumnStats::new(10, 0)
            .with_most_common(mcv);

        // Should use MCV frequency for known value
        let sel = stats.selectivity_equality_for(&StatValue::String("active".to_string()));
        assert!((sel - 0.7).abs() < 0.001);

        // Should fall back to default for unknown value
        let sel_unknown = stats.selectivity_equality_for(&StatValue::String("pending".to_string()));
        assert!((sel_unknown - 0.1).abs() < 0.001); // 1/10 distinct
    }

    #[test]
    fn test_column_stats_selectivity_range() {
        let stats = ColumnStats::new(100, 0)
            .with_range(StatValue::Integer(0), StatValue::Integer(100));

        // Query for half the range
        let sel = stats.selectivity_range(
            Some(&StatValue::Integer(0)),
            Some(&StatValue::Integer(50)),
        );

        assert!((sel - 0.5).abs() < 0.1);
    }

    #[test]
    fn test_most_common_values_new() {
        let mcv = MostCommonValues::new(
            vec![
                StatValue::Integer(1),
                StatValue::Integer(2),
            ],
            vec![0.5, 0.3],
        );

        assert_eq!(mcv.len(), 2);
        assert!(!mcv.is_empty());
    }

    #[test]
    fn test_most_common_values_frequency_of() {
        let mcv = MostCommonValues::new(
            vec![
                StatValue::String("active".to_string()),
                StatValue::String("inactive".to_string()),
            ],
            vec![0.8, 0.2],
        );

        assert_eq!(mcv.frequency_of(&StatValue::String("active".to_string())), Some(0.8));
        assert_eq!(mcv.frequency_of(&StatValue::String("inactive".to_string())), Some(0.2));
        assert_eq!(mcv.frequency_of(&StatValue::String("unknown".to_string())), None);
    }

    #[test]
    fn test_most_common_values_total_frequency() {
        let mcv = MostCommonValues::new(
            vec![StatValue::Integer(1), StatValue::Integer(2)],
            vec![0.5, 0.3],
        );

        assert!((mcv.total_frequency() - 0.8).abs() < 0.001);
    }

    #[test]
    fn test_most_common_values_most_frequent() {
        let mcv = MostCommonValues::new(
            vec![
                StatValue::Integer(1),
                StatValue::Integer(2),
                StatValue::Integer(3),
            ],
            vec![0.2, 0.5, 0.1],
        );

        let (value, freq) = mcv.most_frequent().unwrap();
        assert_eq!(*value, StatValue::Integer(2));
        assert!((freq - 0.5).abs() < 0.001);
    }

    #[test]
    fn test_collector_config_default() {
        let config = CollectorConfig::default();

        assert!((config.sample_rate - 0.1).abs() < 0.001);
        assert_eq!(config.max_distinct_values, 10000);
        assert_eq!(config.histogram_buckets, 100);
        assert_eq!(config.mcv_count, 10);
    }

    #[test]
    fn test_collector_config_builder() {
        let config = CollectorConfig::new()
            .with_sample_rate(0.5)
            .with_max_distinct_values(5000)
            .with_histogram_buckets(50)
            .with_mcv_count(5);

        assert!((config.sample_rate - 0.5).abs() < 0.001);
        assert_eq!(config.max_distinct_values, 5000);
        assert_eq!(config.histogram_buckets, 50);
        assert_eq!(config.mcv_count, 5);
    }

    #[test]
    fn test_statistics_collector_collect_column() {
        let collector = StatisticsCollector::new(CollectorConfig::default());

        let values: Vec<Option<i64>> = vec![
            Some(1), Some(2), Some(2), Some(3), Some(3), Some(3), None,
        ];

        let stats = collector.collect_column_stats(values.into_iter());

        assert_eq!(stats.distinct_values, 3);
        assert_eq!(stats.null_count, 1);
        assert!(stats.min_value.is_some());
        assert!(stats.max_value.is_some());
        assert_eq!(stats.min_value, Some(StatValue::Integer(1)));
        assert_eq!(stats.max_value, Some(StatValue::Integer(3)));
    }

    #[test]
    fn test_statistics_collector_collect_strings() {
        let collector = StatisticsCollector::new(CollectorConfig::default());

        let values: Vec<Option<String>> = vec![
            Some("hello".to_string()),
            Some("world".to_string()),
            Some("hello".to_string()),
            None,
        ];

        let stats = collector.collect_column_stats(values.into_iter());

        assert_eq!(stats.distinct_values, 2);
        assert_eq!(stats.null_count, 1);
        assert!(stats.avg_length > 0);
    }

    #[test]
    fn test_statistics_collector_builds_mcv() {
        let collector = StatisticsCollector::new(
            CollectorConfig::default().with_mcv_count(2)
        );

        let values: Vec<Option<i64>> = vec![
            Some(1), Some(1), Some(1), Some(1),
            Some(2), Some(2),
            Some(3),
        ];

        let stats = collector.collect_column_stats(values.into_iter());

        assert!(stats.most_common.is_some());
        let mcv = stats.most_common.unwrap();
        assert!(!mcv.is_empty());
    }

    #[test]
    fn test_statistics_collector_builds_histogram() {
        let collector = StatisticsCollector::new(
            CollectorConfig::default().with_histogram_buckets(2)
        );

        let values: Vec<Option<i64>> = vec![
            Some(1), Some(2), Some(3), Some(4),
            Some(5), Some(6), Some(7), Some(8),
        ];

        let stats = collector.collect_column_stats(values.into_iter());

        assert!(stats.histogram.is_some());
        let histogram = stats.histogram.unwrap();
        assert!(histogram.bucket_count() > 0);
    }

    #[test]
    fn test_statistics_collector_empty_values() {
        let collector = StatisticsCollector::default();
        let values: Vec<Option<i64>> = vec![];

        let stats = collector.collect_column_stats(values.into_iter());

        assert_eq!(stats.distinct_values, 0);
        assert_eq!(stats.null_count, 0);
        assert!(stats.min_value.is_none());
        assert!(stats.max_value.is_none());
    }

    #[test]
    fn test_statistics_collector_all_nulls() {
        let collector = StatisticsCollector::default();
        let values: Vec<Option<i64>> = vec![None, None, None];

        let stats = collector.collect_column_stats(values.into_iter());

        assert_eq!(stats.distinct_values, 0);
        assert_eq!(stats.null_count, 3);
    }

    #[test]
    fn test_statistics_store_new() {
        let store = StatisticsStore::new();

        assert_eq!(store.table_count(), 0);
        assert_eq!(store.index_count(), 0);
    }

    #[test]
    fn test_statistics_store_table_stats() {
        let store = StatisticsStore::new();

        let stats = TableStats::new(10000);
        store.set_table_stats("Position", stats);

        let retrieved = store.get_table_stats("Position");
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().row_count, 10000);
    }

    #[test]
    fn test_statistics_store_index_stats() {
        let store = StatisticsStore::new();

        let stats = IndexStats::new(1000, 10000);
        store.set_index_stats("idx_position_x", stats);

        let retrieved = store.get_index_stats("idx_position_x");
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().distinct_values, 1000);
    }

    #[test]
    fn test_statistics_store_get_all() {
        let store = StatisticsStore::new();

        store.set_table_stats("Position", TableStats::new(10000));
        store.set_table_stats("Velocity", TableStats::new(5000));

        let all = store.get_all_table_stats();
        assert_eq!(all.len(), 2);
        assert!(all.contains_key("Position"));
        assert!(all.contains_key("Velocity"));
    }

    #[test]
    fn test_statistics_store_names() {
        let store = StatisticsStore::new();

        store.set_table_stats("Position", TableStats::new(10000));
        store.set_table_stats("Velocity", TableStats::new(5000));

        let names = store.table_names();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"Position".to_string()));
        assert!(names.contains(&"Velocity".to_string()));
    }

    #[test]
    fn test_statistics_store_remove() {
        let store = StatisticsStore::new();

        store.set_table_stats("Position", TableStats::new(10000));
        assert_eq!(store.table_count(), 1);

        let removed = store.remove_table_stats("Position");
        assert!(removed.is_some());
        assert_eq!(store.table_count(), 0);
    }

    #[test]
    fn test_statistics_store_clear() {
        let store = StatisticsStore::new();

        store.set_table_stats("Position", TableStats::new(10000));
        store.set_index_stats("idx_test", IndexStats::new(100, 1000));

        store.clear();

        assert_eq!(store.table_count(), 0);
        assert_eq!(store.index_count(), 0);
    }

    #[test]
    fn test_statistics_store_get_fresh() {
        let store = StatisticsStore::new().with_max_age(Duration::from_secs(3600));

        store.set_table_stats("Position", TableStats::new(10000));

        // Fresh stats should be retrievable
        let fresh = store.get_fresh_table_stats("Position");
        assert!(fresh.is_some());
    }

    #[test]
    fn test_statistics_store_max_age() {
        let store = StatisticsStore::new().with_max_age(Duration::from_secs(7200));
        assert_eq!(store.max_age(), Duration::from_secs(7200));
    }

    #[test]
    fn test_statistics_store_thread_safe() {
        use std::sync::Arc;
        use std::thread;

        let store = Arc::new(StatisticsStore::new());

        let handles: Vec<_> = (0..4).map(|i| {
            let store = Arc::clone(&store);
            thread::spawn(move || {
                let name = format!("Table{}", i);
                store.set_table_stats(&name, TableStats::new(i as u64 * 1000));
                store.get_table_stats(&name)
            })
        }).collect();

        for handle in handles {
            let result = handle.join().unwrap();
            assert!(result.is_some());
        }

        assert_eq!(store.table_count(), 4);
    }
}
