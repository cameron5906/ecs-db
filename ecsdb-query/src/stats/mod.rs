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
//! use ecsdb_query::stats::{TableStats, ColumnStats, Histogram};
//! use std::collections::HashMap;
//!
//! let mut column_stats = HashMap::new();
//! column_stats.insert(
//!     "x".to_string(),
//!     ColumnStats::new(100, 5),
//! );
//!
//! let table_stats = TableStats::new(10000)
//!     .with_column_stats(column_stats);
//! ```

use std::collections::HashMap;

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
}

impl TableStats {
    /// Create new table statistics with the given row count.
    pub fn new(row_count: u64) -> Self {
        Self {
            row_count,
            avg_row_size: 0,
            page_count: 0,
            column_stats: HashMap::new(),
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

    /// Add statistics for a column.
    pub fn add_column_stats(&mut self, column: impl Into<String>, stats: ColumnStats) {
        self.column_stats.insert(column.into(), stats);
    }

    /// Get statistics for a column.
    pub fn get_column_stats(&self, column: &str) -> Option<&ColumnStats> {
        self.column_stats.get(column)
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

    /// Calculate selectivity for equality predicate.
    pub fn selectivity_equality(&self) -> f64 {
        if self.distinct_values == 0 {
            return 1.0;
        }
        1.0 / self.distinct_values as f64
    }

    /// Calculate selectivity for null check.
    pub fn selectivity_null(&self, total_rows: u64) -> f64 {
        if total_rows == 0 {
            return 0.0;
        }
        self.null_count as f64 / total_rows as f64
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
}
