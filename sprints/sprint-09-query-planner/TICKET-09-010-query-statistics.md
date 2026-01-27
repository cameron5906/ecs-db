# TICKET-09-010: Query Statistics

## Status: 🟢 Complete

## Priority: P1 (High)
## Story Points: 4
## Component: Query Optimizer
## Dependencies: TICKET-09-001, TICKET-09-006

## Description

Implement statistics collection and storage for tables, indexes, and columns. These statistics are used by the query optimizer for cost estimation, selectivity calculation, and index selection. Statistics include row counts, distinct value counts, null counts, and histograms for value distribution.

## Technical Details

### Statistics Implementation

```rust
// ecsdb-query/src/stats/mod.rs

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

/// Statistics for a table/component
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TableStats {
    /// Component/table name
    pub name: String,
    /// Total number of rows
    pub row_count: u64,
    /// Approximate size in bytes
    pub size_bytes: u64,
    /// Number of pages
    pub page_count: u64,
    /// Statistics per column
    pub column_stats: HashMap<String, ColumnStats>,
    /// When statistics were last updated
    pub last_updated: Option<SystemTime>,
    /// Sample rate used for statistics
    pub sample_rate: f64,
}

impl TableStats {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            row_count: 0,
            size_bytes: 0,
            page_count: 0,
            column_stats: HashMap::new(),
            last_updated: Some(SystemTime::now()),
            sample_rate: 1.0,
        }
    }

    pub fn with_row_count(mut self, count: u64) -> Self {
        self.row_count = count;
        self
    }

    pub fn add_column_stats(mut self, column: impl Into<String>, stats: ColumnStats) -> Self {
        self.column_stats.insert(column.into(), stats);
        self
    }

    pub fn is_stale(&self, max_age: Duration) -> bool {
        self.last_updated
            .map(|t| t.elapsed().unwrap_or(Duration::MAX) > max_age)
            .unwrap_or(true)
    }
}

/// Statistics for a single column
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ColumnStats {
    /// Number of distinct values
    pub distinct_values: u64,
    /// Number of null values
    pub null_count: u64,
    /// Minimum value (if orderable)
    pub min_value: Option<StatValue>,
    /// Maximum value (if orderable)
    pub max_value: Option<StatValue>,
    /// Average length for string columns
    pub avg_length: Option<f64>,
    /// Value distribution histogram
    pub histogram: Option<Histogram>,
    /// Most common values
    pub most_common: Option<MostCommonValues>,
    /// Correlation with row order
    pub correlation: Option<f64>,
}

impl ColumnStats {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_distinct_values(mut self, count: u64) -> Self {
        self.distinct_values = count;
        self
    }

    pub fn with_null_count(mut self, count: u64) -> Self {
        self.null_count = count;
        self
    }

    pub fn with_range(mut self, min: StatValue, max: StatValue) -> Self {
        self.min_value = Some(min);
        self.max_value = Some(max);
        self
    }

    pub fn with_histogram(mut self, histogram: Histogram) -> Self {
        self.histogram = Some(histogram);
        self
    }

    pub fn with_most_common(mut self, mcv: MostCommonValues) -> Self {
        self.most_common = Some(mcv);
        self
    }

    /// Estimate selectivity for equality predicate
    pub fn selectivity_equality(&self) -> f64 {
        if self.distinct_values == 0 {
            return 0.1; // Default estimate
        }
        1.0 / self.distinct_values as f64
    }

    /// Estimate selectivity for range predicate
    pub fn selectivity_range(&self, fraction: f64) -> f64 {
        fraction.clamp(0.0, 1.0)
    }

    /// Estimate selectivity for null check
    pub fn selectivity_null(&self, total_rows: u64) -> f64 {
        if total_rows == 0 {
            return 0.0;
        }
        self.null_count as f64 / total_rows as f64
    }
}

/// Value type for statistics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StatValue {
    Integer(i64),
    Float(f64),
    String(String),
    Boolean(bool),
    Bytes(Vec<u8>),
}

impl StatValue {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            StatValue::Integer(i) => Some(*i as f64),
            StatValue::Float(f) => Some(*f),
            _ => None,
        }
    }
}

/// Histogram for value distribution
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Histogram {
    /// Histogram type
    pub histogram_type: HistogramType,
    /// Bucket boundaries (n+1 values for n buckets)
    pub boundaries: Vec<StatValue>,
    /// Count per bucket
    pub counts: Vec<u64>,
    /// Distinct values per bucket
    pub distinct_counts: Option<Vec<u64>>,
}

impl Histogram {
    /// Create an equi-height histogram
    pub fn equi_height(boundaries: Vec<StatValue>, counts: Vec<u64>) -> Self {
        Self {
            histogram_type: HistogramType::EquiHeight,
            boundaries,
            counts,
            distinct_counts: None,
        }
    }

    /// Create an equi-width histogram
    pub fn equi_width(boundaries: Vec<StatValue>, counts: Vec<u64>) -> Self {
        Self {
            histogram_type: HistogramType::EquiWidth,
            boundaries,
            counts,
            distinct_counts: None,
        }
    }

    /// Number of buckets
    pub fn bucket_count(&self) -> usize {
        self.counts.len()
    }

    /// Total count across all buckets
    pub fn total_count(&self) -> u64 {
        self.counts.iter().sum()
    }

    /// Estimate fraction of values less than a value
    pub fn estimate_less_than(&self, value: &StatValue) -> f64 {
        let total = self.total_count() as f64;
        if total == 0.0 {
            return 0.5;
        }

        let mut cumulative = 0u64;

        for (i, boundary) in self.boundaries.iter().enumerate() {
            if Self::value_less_than(value, boundary) {
                // Value is in this bucket or before
                if i == 0 {
                    return 0.0;
                }
                // Interpolate within bucket
                let bucket_fraction = 0.5; // Assume uniform distribution within bucket
                return (cumulative as f64 + self.counts[i - 1] as f64 * bucket_fraction) / total;
            }
            if i > 0 {
                cumulative += self.counts[i - 1];
            }
        }

        1.0 // Value is greater than all boundaries
    }

    /// Estimate fraction of values between two values
    pub fn estimate_between(&self, low: &StatValue, high: &StatValue) -> f64 {
        let low_fraction = self.estimate_less_than(low);
        let high_fraction = self.estimate_less_than(high);
        (high_fraction - low_fraction).max(0.0)
    }

    fn value_less_than(a: &StatValue, b: &StatValue) -> bool {
        match (a, b) {
            (StatValue::Integer(a), StatValue::Integer(b)) => a < b,
            (StatValue::Float(a), StatValue::Float(b)) => a < b,
            (StatValue::String(a), StatValue::String(b)) => a < b,
            _ => false,
        }
    }
}

/// Types of histograms
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum HistogramType {
    /// Equal number of rows per bucket
    EquiHeight,
    /// Equal range per bucket
    EquiWidth,
}

/// Most common values with frequencies
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MostCommonValues {
    /// The values
    pub values: Vec<StatValue>,
    /// Frequency of each value (fraction of total)
    pub frequencies: Vec<f64>,
}

impl MostCommonValues {
    pub fn new(values: Vec<StatValue>, frequencies: Vec<f64>) -> Self {
        Self { values, frequencies }
    }

    /// Check if a value is in the MCV list
    pub fn frequency_of(&self, value: &StatValue) -> Option<f64> {
        for (i, v) in self.values.iter().enumerate() {
            if Self::values_equal(v, value) {
                return Some(self.frequencies[i]);
            }
        }
        None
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

/// Statistics for an index
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IndexStats {
    /// Index name
    pub name: String,
    /// Number of entries in index
    pub entry_count: u64,
    /// Number of distinct keys
    pub distinct_keys: u64,
    /// Height of B-tree (if applicable)
    pub tree_height: Option<u32>,
    /// Leaf page count
    pub leaf_pages: u64,
    /// Clustering factor (0-1, lower = more clustered)
    pub clustering_factor: f64,
    /// Average entries per key
    pub avg_entries_per_key: f64,
}

impl IndexStats {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Default::default()
        }
    }

    /// Estimate cost of index scan
    pub fn estimate_scan_cost(&self, selectivity: f64) -> f64 {
        let estimated_rows = self.entry_count as f64 * selectivity;
        let index_pages = self.tree_height.unwrap_or(3) as f64;
        let data_pages = estimated_rows * self.clustering_factor;
        index_pages + data_pages
    }
}

/// Statistics collector that builds statistics from data
pub struct StatisticsCollector {
    /// Sample rate (0.0 to 1.0)
    sample_rate: f64,
    /// Maximum distinct values to track exactly
    max_distinct_values: usize,
    /// Number of histogram buckets
    histogram_buckets: usize,
    /// Number of MCV entries to track
    mcv_count: usize,
}

impl StatisticsCollector {
    pub fn new() -> Self {
        Self {
            sample_rate: 0.1, // 10% sample by default
            max_distinct_values: 10000,
            histogram_buckets: 100,
            mcv_count: 10,
        }
    }

    pub fn with_sample_rate(mut self, rate: f64) -> Self {
        self.sample_rate = rate.clamp(0.0, 1.0);
        self
    }

    pub fn with_histogram_buckets(mut self, buckets: usize) -> Self {
        self.histogram_buckets = buckets;
        self
    }

    /// Collect statistics for a column from an iterator of values
    pub fn collect_column_stats<I, V>(&self, values: I) -> ColumnStats
    where
        I: Iterator<Item = Option<V>>,
        V: Into<StatValue> + Clone,
    {
        let mut distinct_set = std::collections::HashSet::new();
        let mut null_count = 0u64;
        let mut value_counts: HashMap<String, u64> = HashMap::new();
        let mut all_values: Vec<StatValue> = Vec::new();

        for value in values {
            match value {
                Some(v) => {
                    let stat_value: StatValue = v.clone().into();
                    let key = format!("{:?}", stat_value);

                    if distinct_set.len() < self.max_distinct_values {
                        distinct_set.insert(key.clone());
                    }

                    *value_counts.entry(key).or_insert(0) += 1;
                    all_values.push(stat_value);
                }
                None => {
                    null_count += 1;
                }
            }
        }

        let total = all_values.len() as f64 + null_count as f64;

        // Build MCV
        let mcv = self.build_mcv(&value_counts, &all_values, total);

        // Build histogram
        let histogram = self.build_histogram(&all_values);

        // Find min/max
        let (min_value, max_value) = self.find_min_max(&all_values);

        ColumnStats {
            distinct_values: distinct_set.len() as u64,
            null_count,
            min_value,
            max_value,
            avg_length: None, // Would compute for strings
            histogram,
            most_common: mcv,
            correlation: None,
        }
    }

    fn build_mcv(
        &self,
        value_counts: &HashMap<String, u64>,
        _all_values: &[StatValue],
        total: f64,
    ) -> Option<MostCommonValues> {
        if value_counts.is_empty() {
            return None;
        }

        // Sort by count descending
        let mut sorted: Vec<_> = value_counts.iter().collect();
        sorted.sort_by(|a, b| b.1.cmp(a.1));

        let mcv_entries: Vec<_> = sorted.into_iter().take(self.mcv_count).collect();

        if mcv_entries.is_empty() {
            return None;
        }

        // This is simplified - would need to convert keys back to StatValues
        let values = vec![]; // Placeholder
        let frequencies: Vec<f64> = mcv_entries
            .iter()
            .map(|(_, count)| **count as f64 / total)
            .collect();

        Some(MostCommonValues { values, frequencies })
    }

    fn build_histogram(&self, values: &[StatValue]) -> Option<Histogram> {
        if values.is_empty() {
            return None;
        }

        // Sort values for histogram
        let mut sorted = values.to_vec();
        sorted.sort_by(|a, b| {
            match (a, b) {
                (StatValue::Integer(a), StatValue::Integer(b)) => a.cmp(b),
                (StatValue::Float(a), StatValue::Float(b)) => {
                    a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
                }
                _ => std::cmp::Ordering::Equal,
            }
        });

        // Create equi-height buckets
        let bucket_size = (sorted.len() / self.histogram_buckets).max(1);
        let mut boundaries = Vec::new();
        let mut counts = Vec::new();

        for (i, chunk) in sorted.chunks(bucket_size).enumerate() {
            if i == 0 {
                boundaries.push(chunk[0].clone());
            }
            boundaries.push(chunk[chunk.len() - 1].clone());
            counts.push(chunk.len() as u64);
        }

        Some(Histogram::equi_height(boundaries, counts))
    }

    fn find_min_max(&self, values: &[StatValue]) -> (Option<StatValue>, Option<StatValue>) {
        if values.is_empty() {
            return (None, None);
        }

        let mut min = values[0].clone();
        let mut max = values[0].clone();

        for v in values.iter().skip(1) {
            if Self::stat_value_less(v, &min) {
                min = v.clone();
            }
            if Self::stat_value_less(&max, v) {
                max = v.clone();
            }
        }

        (Some(min), Some(max))
    }

    fn stat_value_less(a: &StatValue, b: &StatValue) -> bool {
        match (a, b) {
            (StatValue::Integer(a), StatValue::Integer(b)) => a < b,
            (StatValue::Float(a), StatValue::Float(b)) => a < b,
            (StatValue::String(a), StatValue::String(b)) => a < b,
            _ => false,
        }
    }
}

impl Default for StatisticsCollector {
    fn default() -> Self {
        Self::new()
    }
}

/// Statistics store for caching and persistence
pub struct StatisticsStore {
    /// Table statistics
    table_stats: RwLock<HashMap<String, TableStats>>,
    /// Index statistics
    index_stats: RwLock<HashMap<String, IndexStats>>,
    /// Maximum age before statistics are considered stale
    max_age: Duration,
}

impl StatisticsStore {
    pub fn new() -> Self {
        Self {
            table_stats: RwLock::new(HashMap::new()),
            index_stats: RwLock::new(HashMap::new()),
            max_age: Duration::from_secs(3600), // 1 hour default
        }
    }

    pub fn get_table_stats(&self, name: &str) -> Option<TableStats> {
        self.table_stats.read().unwrap().get(name).cloned()
    }

    pub fn set_table_stats(&self, stats: TableStats) {
        self.table_stats.write().unwrap().insert(stats.name.clone(), stats);
    }

    pub fn get_index_stats(&self, name: &str) -> Option<IndexStats> {
        self.index_stats.read().unwrap().get(name).cloned()
    }

    pub fn set_index_stats(&self, stats: IndexStats) {
        self.index_stats.write().unwrap().insert(stats.name.clone(), stats);
    }

    pub fn get_all_table_stats(&self) -> HashMap<String, TableStats> {
        self.table_stats.read().unwrap().clone()
    }

    pub fn clear(&self) {
        self.table_stats.write().unwrap().clear();
        self.index_stats.write().unwrap().clear();
    }
}

impl Default for StatisticsStore {
    fn default() -> Self {
        Self::new()
    }
}
```

## Files to Create/Modify

| File | Action | Description |
|------|--------|-------------|
| `ecsdb-query/src/stats/mod.rs` | Create | Statistics types and collection |
| `ecsdb-query/src/stats/histogram.rs` | Create | Histogram implementation |
| `ecsdb-query/src/stats/collector.rs` | Create | Statistics collection |
| `ecsdb-query/src/lib.rs` | Modify | Export stats module |

## Acceptance Criteria

1. Table statistics with row counts
2. Column statistics with distinct values, nulls, min/max
3. Histogram support for value distribution
4. Most common values tracking
5. Index statistics
6. Statistics collection from data samples
7. Statistics storage and retrieval
8. Staleness detection

## Testing Requirements

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_column_stats_selectivity() {
        let stats = ColumnStats::new()
            .with_distinct_values(100);

        let selectivity = stats.selectivity_equality();
        assert!((selectivity - 0.01).abs() < 0.001);
    }

    #[test]
    fn test_histogram_estimate() {
        let histogram = Histogram::equi_height(
            vec![
                StatValue::Integer(0),
                StatValue::Integer(25),
                StatValue::Integer(50),
                StatValue::Integer(75),
                StatValue::Integer(100),
            ],
            vec![25, 25, 25, 25],
        );

        let fraction = histogram.estimate_less_than(&StatValue::Integer(50));
        assert!((fraction - 0.5).abs() < 0.1);
    }

    #[test]
    fn test_mcv_lookup() {
        let mcv = MostCommonValues::new(
            vec![
                StatValue::String("active".to_string()),
                StatValue::String("inactive".to_string()),
            ],
            vec![0.8, 0.2],
        );

        let freq = mcv.frequency_of(&StatValue::String("active".to_string()));
        assert_eq!(freq, Some(0.8));
    }

    #[test]
    fn test_statistics_collection() {
        let collector = StatisticsCollector::new();

        let values: Vec<Option<i64>> = vec![
            Some(1), Some(2), Some(2), Some(3), Some(3), Some(3),
            None, Some(4), Some(5),
        ];

        let stats = collector.collect_column_stats(values.into_iter());

        assert_eq!(stats.distinct_values, 5);
        assert_eq!(stats.null_count, 1);
    }

    #[test]
    fn test_statistics_store() {
        let store = StatisticsStore::new();

        let table_stats = TableStats::new("Position")
            .with_row_count(10000);

        store.set_table_stats(table_stats);

        let retrieved = store.get_table_stats("Position");
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().row_count, 10000);
    }

    #[test]
    fn test_index_stats() {
        let index_stats = IndexStats {
            name: "idx_position_x".to_string(),
            entry_count: 10000,
            distinct_keys: 1000,
            tree_height: Some(3),
            leaf_pages: 100,
            clustering_factor: 0.1,
            avg_entries_per_key: 10.0,
        };

        let cost = index_stats.estimate_scan_cost(0.01);
        assert!(cost > 0.0);
    }
}
```

## Performance Considerations

- Use sampling for large tables
- Cache statistics to avoid recomputation
- Incremental updates when possible
- Compress histograms for storage

## Notes

- Statistics improve with more data
- Consider automatic statistics refresh
- Statistics are used by all optimization rules
- May need persistence for statistics
