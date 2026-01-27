//! Version chain management for MVCC.
//!
//! This module provides types and utilities for managing version chains
//! of entity/component data in the MVCC system.

use crate::id::TransactionId;

/// A version in the MVCC version chain.
///
/// Each modification creates a new version linked to the previous one.
#[derive(Debug, Clone)]
pub struct Version<T> {
    /// Transaction that created this version.
    pub xmin: TransactionId,
    /// Transaction that deleted/superseded this version.
    pub xmax: TransactionId,
    /// The actual data for this version.
    pub data: T,
    /// Link to the previous version (if any).
    pub prev: Option<Box<Version<T>>>,
}

impl<T> Version<T> {
    /// Create a new version.
    pub fn new(xmin: TransactionId, data: T) -> Self {
        Self {
            xmin,
            xmax: TransactionId::INVALID,
            data,
            prev: None,
        }
    }

    /// Create a new version with a link to the previous version.
    pub fn with_prev(xmin: TransactionId, data: T, prev: Version<T>) -> Self {
        Self {
            xmin,
            xmax: TransactionId::INVALID,
            data,
            prev: Some(Box::new(prev)),
        }
    }

    /// Mark this version as deleted/superseded.
    pub fn mark_deleted(&mut self, xmax: TransactionId) {
        self.xmax = xmax;
    }

    /// Check if this version is still live (not deleted).
    pub fn is_live(&self) -> bool {
        !self.xmax.is_valid()
    }

    /// Get the depth of the version chain.
    pub fn chain_depth(&self) -> usize {
        let mut depth = 1;
        let mut current = self.prev.as_ref();
        while let Some(prev) = current {
            depth += 1;
            current = prev.prev.as_ref();
        }
        depth
    }
}

/// Statistics about version chains for garbage collection decisions.
#[derive(Debug, Clone, Default)]
pub struct VersionChainStats {
    /// Total number of version chains.
    pub total_chains: u64,
    /// Total number of versions across all chains.
    pub total_versions: u64,
    /// Maximum chain depth encountered.
    pub max_depth: usize,
    /// Number of chains exceeding depth threshold.
    pub deep_chains: u64,
}

impl VersionChainStats {
    /// Create new empty statistics.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a version chain with the given depth.
    pub fn record_chain(&mut self, depth: usize) {
        self.total_chains += 1;
        self.total_versions += depth as u64;
        if depth > self.max_depth {
            self.max_depth = depth;
        }
        if depth > 10 {
            self.deep_chains += 1;
        }
    }

    /// Get the average chain depth.
    pub fn average_depth(&self) -> f64 {
        if self.total_chains == 0 {
            0.0
        } else {
            self.total_versions as f64 / self.total_chains as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_version_new() {
        let version = Version::new(TransactionId::new(5), "data");
        assert_eq!(version.xmin, TransactionId::new(5));
        assert_eq!(version.xmax, TransactionId::INVALID);
        assert_eq!(version.data, "data");
        assert!(version.prev.is_none());
    }

    #[test]
    fn test_version_with_prev() {
        let v1 = Version::new(TransactionId::new(5), "v1");
        let v2 = Version::with_prev(TransactionId::new(10), "v2", v1);

        assert_eq!(v2.xmin, TransactionId::new(10));
        assert_eq!(v2.data, "v2");
        assert!(v2.prev.is_some());
        assert_eq!(v2.prev.as_ref().unwrap().data, "v1");
    }

    #[test]
    fn test_version_mark_deleted() {
        let mut version = Version::new(TransactionId::new(5), "data");
        assert!(version.is_live());

        version.mark_deleted(TransactionId::new(10));
        assert!(!version.is_live());
        assert_eq!(version.xmax, TransactionId::new(10));
    }

    #[test]
    fn test_version_chain_depth() {
        let v1 = Version::new(TransactionId::new(5), 1);
        assert_eq!(v1.chain_depth(), 1);

        let v2 = Version::with_prev(TransactionId::new(10), 2, v1);
        assert_eq!(v2.chain_depth(), 2);

        let v3 = Version::with_prev(TransactionId::new(15), 3, v2);
        assert_eq!(v3.chain_depth(), 3);
    }

    #[test]
    fn test_version_chain_stats_new() {
        let stats = VersionChainStats::new();
        assert_eq!(stats.total_chains, 0);
        assert_eq!(stats.total_versions, 0);
        assert_eq!(stats.max_depth, 0);
        assert_eq!(stats.deep_chains, 0);
    }

    #[test]
    fn test_version_chain_stats_record_chain() {
        let mut stats = VersionChainStats::new();

        stats.record_chain(5);
        assert_eq!(stats.total_chains, 1);
        assert_eq!(stats.total_versions, 5);
        assert_eq!(stats.max_depth, 5);
        assert_eq!(stats.deep_chains, 0);

        stats.record_chain(15);
        assert_eq!(stats.total_chains, 2);
        assert_eq!(stats.total_versions, 20);
        assert_eq!(stats.max_depth, 15);
        assert_eq!(stats.deep_chains, 1);
    }

    #[test]
    fn test_version_chain_stats_average_depth() {
        let mut stats = VersionChainStats::new();
        assert_eq!(stats.average_depth(), 0.0);

        stats.record_chain(4);
        stats.record_chain(6);
        assert_eq!(stats.average_depth(), 5.0);
    }
}
