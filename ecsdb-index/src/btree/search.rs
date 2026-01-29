//! B-Tree search and range scan operations.
//!
//! This module implements point lookup and range scan operations for B-Tree indexes.
//! Range scans efficiently traverse leaf-to-leaf using sibling links.
//!
//! # Operations
//!
//! - **Point lookup**: Find a specific key in O(log n) time
//! - **Range scan**: Find all keys in a range in O(log n + k) time
//! - **Full scan**: Iterate all entries in sorted order
//!
//! # Implementation: TICKET-06-005

use std::ops::{Bound, RangeBounds};

use ecsdb_storage::buffer::BufferPoolManager;
use ecsdb_storage::page::PageId;

use crate::btree::node::{BTreeNode, LeafValue};
use crate::IndexError;

/// Result of a point lookup containing the key, value, and location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupResult {
    /// The key that was found.
    pub key: Vec<u8>,
    /// The value associated with the key.
    pub value: Vec<u8>,
    /// The page ID of the leaf containing this entry.
    pub page_id: PageId,
    /// The slot index within the leaf.
    pub slot: usize,
}

/// Range bound for iteration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeBound {
    /// Include the bound value.
    Inclusive(Vec<u8>),
    /// Exclude the bound value.
    Exclusive(Vec<u8>),
    /// No bound (unbounded).
    Unbounded,
}

impl RangeBound {
    /// Check if a key is within the upper bound.
    fn within_upper(&self, key: &[u8]) -> bool {
        match self {
            RangeBound::Inclusive(bound) => key <= bound.as_slice(),
            RangeBound::Exclusive(bound) => key < bound.as_slice(),
            RangeBound::Unbounded => true,
        }
    }

    /// Check if a key is past the lower bound (should be included).
    fn past_lower(&self, key: &[u8]) -> bool {
        match self {
            RangeBound::Inclusive(bound) => key >= bound.as_slice(),
            RangeBound::Exclusive(bound) => key > bound.as_slice(),
            RangeBound::Unbounded => true,
        }
    }
}

/// B-Tree search operations.
///
/// Provides methods for point lookup and range scans on a B-Tree index.
pub struct BTreeSearcher<'a> {
    /// Reference to the buffer pool for page access.
    buffer_pool: &'a BufferPoolManager,
    /// The root page ID of the B-Tree.
    root_page_id: PageId,
}

impl<'a> BTreeSearcher<'a> {
    /// Create a new B-Tree searcher.
    pub fn new(buffer_pool: &'a BufferPoolManager, root_page_id: PageId) -> Self {
        Self {
            buffer_pool,
            root_page_id,
        }
    }

    /// Point lookup - find a specific key.
    ///
    /// Returns the value if found, None otherwise.
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, IndexError> {
        if self.root_page_id.is_null() {
            return Ok(None);
        }

        let leaf_id = self.find_leaf_for_key(key)?;

        let pinned = self
            .buffer_pool
            .fetch_page(leaf_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let node = {
            let guard = pinned.read();
            BTreeNode::from_page(leaf_id, *guard)?
        };

        let (found, pos) = node.search_key(key);
        if !found {
            return Ok(None);
        }

        if let Some(cell) = node.get_leaf_cell(pos) {
            match &cell.value {
                LeafValue::Inline(v) => Ok(Some(v.clone())),
                LeafValue::Overflow { .. } => {
                    // Overflow values not fully implemented yet
                    Ok(Some(Vec::new()))
                }
            }
        } else {
            Ok(None)
        }
    }

    /// Get a full lookup result including location.
    pub fn get_with_location(&self, key: &[u8]) -> Result<Option<LookupResult>, IndexError> {
        if self.root_page_id.is_null() {
            return Ok(None);
        }

        let leaf_id = self.find_leaf_for_key(key)?;

        let pinned = self
            .buffer_pool
            .fetch_page(leaf_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let node = {
            let guard = pinned.read();
            BTreeNode::from_page(leaf_id, *guard)?
        };

        let (found, pos) = node.search_key(key);
        if !found {
            return Ok(None);
        }

        if let Some(cell) = node.get_leaf_cell(pos) {
            let value = match &cell.value {
                LeafValue::Inline(v) => v.clone(),
                LeafValue::Overflow { .. } => Vec::new(),
            };
            Ok(Some(LookupResult {
                key: cell.key.clone(),
                value,
                page_id: leaf_id,
                slot: pos,
            }))
        } else {
            Ok(None)
        }
    }

    /// Check if a key exists in the tree.
    pub fn contains(&self, key: &[u8]) -> Result<bool, IndexError> {
        Ok(self.get(key)?.is_some())
    }

    /// Get the minimum key in the tree.
    pub fn min(&self) -> Result<Option<Vec<u8>>, IndexError> {
        if self.root_page_id.is_null() {
            return Ok(None);
        }

        let leaf_id = self.find_leftmost_leaf()?;

        let pinned = self
            .buffer_pool
            .fetch_page(leaf_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let node = {
            let guard = pinned.read();
            BTreeNode::from_page(leaf_id, *guard)?
        };

        if node.key_count() == 0 {
            return Ok(None);
        }

        Ok(node.get_key(0).map(|k| k.to_vec()))
    }

    /// Get the maximum key in the tree.
    pub fn max(&self) -> Result<Option<Vec<u8>>, IndexError> {
        if self.root_page_id.is_null() {
            return Ok(None);
        }

        let leaf_id = self.find_rightmost_leaf()?;

        let pinned = self
            .buffer_pool
            .fetch_page(leaf_id)
            .map_err(|e| IndexError::IoError(e.to_string()))?;

        let node = {
            let guard = pinned.read();
            BTreeNode::from_page(leaf_id, *guard)?
        };

        let key_count = node.key_count();
        if key_count == 0 {
            return Ok(None);
        }

        Ok(node.get_key(key_count - 1).map(|k| k.to_vec()))
    }

    /// Range scan with bounds.
    ///
    /// Returns an iterator over entries in the specified range.
    pub fn range<R>(&self, range: R) -> Result<BTreeRangeIterator<'a>, IndexError>
    where
        R: RangeBounds<Vec<u8>>,
    {
        if self.root_page_id.is_null() {
            return Ok(BTreeRangeIterator::empty(self.buffer_pool));
        }

        // Find starting position based on lower bound
        let (start_leaf, start_slot) = match range.start_bound() {
            Bound::Included(key) | Bound::Excluded(key) => {
                let leaf_id = self.find_leaf_for_key(key)?;
                let pinned = self
                    .buffer_pool
                    .fetch_page(leaf_id)
                    .map_err(|e| IndexError::IoError(e.to_string()))?;
                let node = {
                    let guard = pinned.read();
                    BTreeNode::from_page(leaf_id, *guard)?
                };
                let (_, pos) = node.search_key(key);
                (leaf_id, pos)
            }
            Bound::Unbounded => {
                let leaf = self.find_leftmost_leaf()?;
                (leaf, 0)
            }
        };

        // Convert bounds
        let lower = match range.start_bound() {
            Bound::Included(k) => RangeBound::Inclusive(k.clone()),
            Bound::Excluded(k) => RangeBound::Exclusive(k.clone()),
            Bound::Unbounded => RangeBound::Unbounded,
        };

        let upper = match range.end_bound() {
            Bound::Included(k) => RangeBound::Inclusive(k.clone()),
            Bound::Excluded(k) => RangeBound::Exclusive(k.clone()),
            Bound::Unbounded => RangeBound::Unbounded,
        };

        Ok(BTreeRangeIterator::new(
            self.buffer_pool,
            start_leaf,
            start_slot,
            lower,
            upper,
        ))
    }

    /// Full scan of all entries in sorted order.
    pub fn scan(&self) -> Result<BTreeRangeIterator<'a>, IndexError> {
        self.range::<std::ops::RangeFull>(..)
    }

    /// Count entries in a range.
    pub fn count_range<R>(&self, range: R) -> Result<usize, IndexError>
    where
        R: RangeBounds<Vec<u8>>,
    {
        let iter = self.range(range)?;
        Ok(iter.count())
    }

    // =========================================================================
    // Helper methods
    // =========================================================================

    /// Find the leaf node containing (or where) a key should be.
    fn find_leaf_for_key(&self, key: &[u8]) -> Result<PageId, IndexError> {
        let mut page_id = self.root_page_id;

        loop {
            let pinned = self
                .buffer_pool
                .fetch_page(page_id)
                .map_err(|e| IndexError::IoError(e.to_string()))?;

            let node = {
                let guard = pinned.read();
                BTreeNode::from_page(page_id, *guard)?
            };

            if node.is_leaf() {
                return Ok(page_id);
            }

            // Find child to descend into
            let (_, pos) = node.search_key(key);
            page_id = self.get_child_at(&node, pos)?;
        }
    }

    /// Find the leftmost leaf node.
    fn find_leftmost_leaf(&self) -> Result<PageId, IndexError> {
        let mut page_id = self.root_page_id;

        loop {
            let pinned = self
                .buffer_pool
                .fetch_page(page_id)
                .map_err(|e| IndexError::IoError(e.to_string()))?;

            let node = {
                let guard = pinned.read();
                BTreeNode::from_page(page_id, *guard)?
            };

            if node.is_leaf() {
                return Ok(page_id);
            }

            // Go to leftmost child
            page_id = self.get_child_at(&node, 0)?;
        }
    }

    /// Find the rightmost leaf node.
    fn find_rightmost_leaf(&self) -> Result<PageId, IndexError> {
        let mut page_id = self.root_page_id;

        loop {
            let pinned = self
                .buffer_pool
                .fetch_page(page_id)
                .map_err(|e| IndexError::IoError(e.to_string()))?;

            let node = {
                let guard = pinned.read();
                BTreeNode::from_page(page_id, *guard)?
            };

            if node.is_leaf() {
                return Ok(page_id);
            }

            // Go to rightmost child
            let key_count = node.key_count();
            page_id = self.get_child_at(&node, key_count)?;
        }
    }

    /// Get child page ID at position.
    fn get_child_at(&self, node: &BTreeNode, pos: usize) -> Result<PageId, IndexError> {
        if pos == 0 {
            node.get_leftmost_child()
                .ok_or_else(|| IndexError::Corruption("Missing leftmost child".into()))
        } else {
            node.get_internal_cell(pos - 1)
                .map(|c| c.child_id)
                .ok_or_else(|| IndexError::Corruption("Missing child pointer".into()))
        }
    }
}

/// Iterator over a range of B-Tree entries.
pub struct BTreeRangeIterator<'a> {
    buffer_pool: &'a BufferPoolManager,
    current_leaf: Option<PageId>,
    current_slot: usize,
    lower: RangeBound,
    upper: RangeBound,
    exhausted: bool,
}

impl<'a> BTreeRangeIterator<'a> {
    /// Create a new range iterator.
    pub fn new(
        buffer_pool: &'a BufferPoolManager,
        start_leaf: PageId,
        start_slot: usize,
        lower: RangeBound,
        upper: RangeBound,
    ) -> Self {
        Self {
            buffer_pool,
            current_leaf: Some(start_leaf),
            current_slot: start_slot,
            lower,
            upper,
            exhausted: false,
        }
    }

    /// Create an empty iterator.
    pub fn empty(buffer_pool: &'a BufferPoolManager) -> Self {
        Self {
            buffer_pool,
            current_leaf: None,
            current_slot: 0,
            lower: RangeBound::Unbounded,
            upper: RangeBound::Unbounded,
            exhausted: true,
        }
    }
}

impl<'a> Iterator for BTreeRangeIterator<'a> {
    type Item = (Vec<u8>, Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.exhausted {
            return None;
        }

        loop {
            let leaf_id = self.current_leaf?;

            let pinned = self.buffer_pool.fetch_page(leaf_id).ok()?;
            let node = {
                let guard = pinned.read();
                BTreeNode::from_page(leaf_id, *guard).ok()?
            };

            // Check if we have more slots in current leaf
            if self.current_slot < node.key_count() {
                let cell = node.get_leaf_cell(self.current_slot)?;

                // Check lower bound
                if !self.lower.past_lower(&cell.key) {
                    self.current_slot += 1;
                    continue;
                }

                // Check upper bound
                if !self.upper.within_upper(&cell.key) {
                    self.exhausted = true;
                    return None;
                }

                self.current_slot += 1;

                let value = match &cell.value {
                    LeafValue::Inline(v) => v.clone(),
                    LeafValue::Overflow { .. } => Vec::new(),
                };

                return Some((cell.key.clone(), value));
            }

            // Move to next leaf via sibling link
            let next_leaf = node.header().next_sibling;
            if next_leaf.is_null() {
                self.exhausted = true;
                return None;
            }

            self.current_leaf = Some(next_leaf);
            self.current_slot = 0;
        }
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::btree::insert::BTreeInserter;
    use ecsdb_storage::buffer::{BufferPoolConfig, ClockSweep};
    use ecsdb_storage::disk::DiskManager;
    use std::sync::Arc;
    use tempfile::tempdir;

    fn create_test_pool(num_frames: usize) -> (BufferPoolManager, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let disk_manager = Arc::new(DiskManager::new(dir.path()).unwrap());
        let config = BufferPoolConfig::with_frames(num_frames);
        let eviction = Box::new(ClockSweep::new(num_frames));
        let pool = BufferPoolManager::new(config, disk_manager, eviction).unwrap();
        (pool, dir)
    }

    fn insert_key(pool: &BufferPoolManager, root: &mut PageId, key: &[u8], value: &[u8]) {
        let mut inserter = BTreeInserter::new(pool, root, true);
        inserter.insert(key.to_vec(), value.to_vec()).unwrap();
    }

    // =========================================================================
    // Point Lookup Tests
    // =========================================================================

    #[test]
    fn test_get_existing_key() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        insert_key(&pool, &mut root_id, b"key1", b"value1");
        insert_key(&pool, &mut root_id, b"key2", b"value2");
        insert_key(&pool, &mut root_id, b"key3", b"value3");

        let searcher = BTreeSearcher::new(&pool, root_id);

        assert_eq!(searcher.get(b"key1").unwrap(), Some(b"value1".to_vec()));
        assert_eq!(searcher.get(b"key2").unwrap(), Some(b"value2".to_vec()));
        assert_eq!(searcher.get(b"key3").unwrap(), Some(b"value3".to_vec()));
    }

    #[test]
    fn test_get_nonexistent_key() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        insert_key(&pool, &mut root_id, b"a", b"1");
        insert_key(&pool, &mut root_id, b"c", b"3");

        let searcher = BTreeSearcher::new(&pool, root_id);

        assert_eq!(searcher.get(b"b").unwrap(), None);
        assert_eq!(searcher.get(b"d").unwrap(), None);
        assert_eq!(searcher.get(b"").unwrap(), None);
    }

    #[test]
    fn test_get_empty_tree() {
        let (pool, _dir) = create_test_pool(100);
        let root_id = PageId::null();

        let searcher = BTreeSearcher::new(&pool, root_id);

        assert_eq!(searcher.get(b"anything").unwrap(), None);
    }

    #[test]
    fn test_get_with_location() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        insert_key(&pool, &mut root_id, b"key", b"value");

        let searcher = BTreeSearcher::new(&pool, root_id);
        let result = searcher.get_with_location(b"key").unwrap().unwrap();

        assert_eq!(result.key, b"key".to_vec());
        assert_eq!(result.value, b"value".to_vec());
        assert!(!result.page_id.is_null());
    }

    // =========================================================================
    // Contains Tests
    // =========================================================================

    #[test]
    fn test_contains() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        insert_key(&pool, &mut root_id, b"exists", b"value");

        let searcher = BTreeSearcher::new(&pool, root_id);

        assert!(searcher.contains(b"exists").unwrap());
        assert!(!searcher.contains(b"not_exists").unwrap());
    }

    // =========================================================================
    // Min/Max Tests
    // =========================================================================

    #[test]
    fn test_min_max() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        insert_key(&pool, &mut root_id, b"b", b"2");
        insert_key(&pool, &mut root_id, b"d", b"4");
        insert_key(&pool, &mut root_id, b"a", b"1");
        insert_key(&pool, &mut root_id, b"c", b"3");

        let searcher = BTreeSearcher::new(&pool, root_id);

        assert_eq!(searcher.min().unwrap(), Some(b"a".to_vec()));
        assert_eq!(searcher.max().unwrap(), Some(b"d".to_vec()));
    }

    #[test]
    fn test_min_max_empty() {
        let (pool, _dir) = create_test_pool(100);
        let root_id = PageId::null();

        let searcher = BTreeSearcher::new(&pool, root_id);

        assert_eq!(searcher.min().unwrap(), None);
        assert_eq!(searcher.max().unwrap(), None);
    }

    #[test]
    fn test_min_max_single_key() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        insert_key(&pool, &mut root_id, b"only", b"one");

        let searcher = BTreeSearcher::new(&pool, root_id);

        assert_eq!(searcher.min().unwrap(), Some(b"only".to_vec()));
        assert_eq!(searcher.max().unwrap(), Some(b"only".to_vec()));
    }

    // =========================================================================
    // Full Scan Tests
    // =========================================================================

    #[test]
    fn test_scan() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        // Insert out of order
        insert_key(&pool, &mut root_id, b"c", b"3");
        insert_key(&pool, &mut root_id, b"a", b"1");
        insert_key(&pool, &mut root_id, b"b", b"2");

        let searcher = BTreeSearcher::new(&pool, root_id);
        let results: Vec<_> = searcher.scan().unwrap().collect();

        assert_eq!(results.len(), 3);
        assert_eq!(results[0], (b"a".to_vec(), b"1".to_vec()));
        assert_eq!(results[1], (b"b".to_vec(), b"2".to_vec()));
        assert_eq!(results[2], (b"c".to_vec(), b"3".to_vec()));
    }

    #[test]
    fn test_scan_empty() {
        let (pool, _dir) = create_test_pool(100);
        let root_id = PageId::null();

        let searcher = BTreeSearcher::new(&pool, root_id);
        let results: Vec<_> = searcher.scan().unwrap().collect();

        assert!(results.is_empty());
    }

    // =========================================================================
    // Range Tests
    // =========================================================================

    #[test]
    fn test_range_full() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        for i in 0..10 {
            let key = format!("key{:02}", i);
            insert_key(&pool, &mut root_id, key.as_bytes(), b"v");
        }

        let searcher = BTreeSearcher::new(&pool, root_id);
        let results: Vec<_> = searcher.range(..).unwrap().collect();

        assert_eq!(results.len(), 10);
    }

    #[test]
    fn test_range_inclusive_both() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        for c in b'a'..=b'z' {
            insert_key(&pool, &mut root_id, &[c], b"v");
        }

        let searcher = BTreeSearcher::new(&pool, root_id);
        let results: Vec<_> = searcher
            .range(b"d".to_vec()..=b"g".to_vec())
            .unwrap()
            .collect();

        assert_eq!(results.len(), 4); // d, e, f, g
        assert_eq!(results[0].0, b"d".to_vec());
        assert_eq!(results[3].0, b"g".to_vec());
    }

    #[test]
    fn test_range_exclusive_end() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        for c in b'a'..=b'z' {
            insert_key(&pool, &mut root_id, &[c], b"v");
        }

        let searcher = BTreeSearcher::new(&pool, root_id);
        let results: Vec<_> = searcher
            .range(b"d".to_vec()..b"g".to_vec())
            .unwrap()
            .collect();

        assert_eq!(results.len(), 3); // d, e, f (g excluded)
        assert_eq!(results[0].0, b"d".to_vec());
        assert_eq!(results[2].0, b"f".to_vec());
    }

    #[test]
    fn test_range_unbounded_start() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        for c in b'a'..=b'e' {
            insert_key(&pool, &mut root_id, &[c], b"v");
        }

        let searcher = BTreeSearcher::new(&pool, root_id);
        let results: Vec<_> = searcher.range(..b"c".to_vec()).unwrap().collect();

        assert_eq!(results.len(), 2); // a, b
        assert_eq!(results[0].0, b"a".to_vec());
        assert_eq!(results[1].0, b"b".to_vec());
    }

    #[test]
    fn test_range_unbounded_end() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        for c in b'a'..=b'e' {
            insert_key(&pool, &mut root_id, &[c], b"v");
        }

        let searcher = BTreeSearcher::new(&pool, root_id);
        let results: Vec<_> = searcher.range(b"c".to_vec()..).unwrap().collect();

        assert_eq!(results.len(), 3); // c, d, e
        assert_eq!(results[0].0, b"c".to_vec());
        assert_eq!(results[2].0, b"e".to_vec());
    }

    #[test]
    fn test_range_empty_result() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        insert_key(&pool, &mut root_id, b"a", b"1");
        insert_key(&pool, &mut root_id, b"z", b"26");

        let searcher = BTreeSearcher::new(&pool, root_id);
        let results: Vec<_> = searcher
            .range(b"m".to_vec()..b"n".to_vec())
            .unwrap()
            .collect();

        assert!(results.is_empty());
    }

    #[test]
    fn test_range_single_key() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        for c in b'a'..=b'e' {
            insert_key(&pool, &mut root_id, &[c], b"v");
        }

        let searcher = BTreeSearcher::new(&pool, root_id);
        let results: Vec<_> = searcher
            .range(b"c".to_vec()..=b"c".to_vec())
            .unwrap()
            .collect();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0, b"c".to_vec());
    }

    // =========================================================================
    // Count Range Tests
    // =========================================================================

    #[test]
    fn test_count_range() {
        let (pool, _dir) = create_test_pool(100);
        let mut root_id = PageId::null();

        for i in 0..100 {
            let key = format!("key{:03}", i);
            insert_key(&pool, &mut root_id, key.as_bytes(), b"v");
        }

        let searcher = BTreeSearcher::new(&pool, root_id);

        assert_eq!(searcher.count_range(..).unwrap(), 100);
        assert_eq!(
            searcher
                .count_range(b"key050".to_vec()..b"key060".to_vec())
                .unwrap(),
            10
        );
    }

    // =========================================================================
    // Multi-Level Tree Tests
    // =========================================================================

    #[test]
    fn test_search_multi_level_tree() {
        let (pool, _dir) = create_test_pool(200);
        let mut root_id = PageId::null();

        // Insert enough to cause splits
        for i in 0..100 {
            let key = format!("key_{:05}_{}", i, "x".repeat(80));
            let value = format!("val{:03}", i);
            insert_key(&pool, &mut root_id, key.as_bytes(), value.as_bytes());
        }

        let searcher = BTreeSearcher::new(&pool, root_id);

        // Test specific lookups
        let key50 = format!("key_{:05}_{}", 50, "x".repeat(80));
        let result = searcher.get(key50.as_bytes()).unwrap();
        assert_eq!(result, Some(b"val050".to_vec()));

        // Test min/max
        let min_key = format!("key_{:05}_{}", 0, "x".repeat(80));
        let max_key = format!("key_{:05}_{}", 99, "x".repeat(80));
        assert_eq!(searcher.min().unwrap(), Some(min_key.into_bytes()));
        assert_eq!(searcher.max().unwrap(), Some(max_key.into_bytes()));
    }

    #[test]
    fn test_range_across_leaves() {
        let (pool, _dir) = create_test_pool(200);
        let mut root_id = PageId::null();

        // Insert enough to span multiple leaves
        for i in 0..100 {
            let key = format!("key_{:05}_{}", i, "x".repeat(80));
            insert_key(&pool, &mut root_id, key.as_bytes(), b"v");
        }

        let searcher = BTreeSearcher::new(&pool, root_id);

        // Range should traverse sibling links
        let start = format!("key_{:05}_{}", 40, "x".repeat(80));
        let end = format!("key_{:05}_{}", 60, "x".repeat(80));

        let results: Vec<_> = searcher
            .range(start.into_bytes()..end.into_bytes())
            .unwrap()
            .collect();

        assert_eq!(results.len(), 20); // 40..60
    }

    // =========================================================================
    // RangeBound Tests
    // =========================================================================

    #[test]
    fn test_range_bound_debug() {
        let inclusive = RangeBound::Inclusive(b"key".to_vec());
        let exclusive = RangeBound::Exclusive(b"key".to_vec());
        let unbounded = RangeBound::Unbounded;

        assert!(format!("{:?}", inclusive).contains("Inclusive"));
        assert!(format!("{:?}", exclusive).contains("Exclusive"));
        assert!(format!("{:?}", unbounded).contains("Unbounded"));
    }

    #[test]
    fn test_range_bound_within_upper() {
        let bound = RangeBound::Inclusive(b"m".to_vec());
        assert!(bound.within_upper(b"a"));
        assert!(bound.within_upper(b"m"));
        assert!(!bound.within_upper(b"z"));

        let bound = RangeBound::Exclusive(b"m".to_vec());
        assert!(bound.within_upper(b"a"));
        assert!(!bound.within_upper(b"m"));
        assert!(!bound.within_upper(b"z"));

        let bound = RangeBound::Unbounded;
        assert!(bound.within_upper(b"anything"));
    }

    #[test]
    fn test_range_bound_past_lower() {
        let bound = RangeBound::Inclusive(b"m".to_vec());
        assert!(!bound.past_lower(b"a"));
        assert!(bound.past_lower(b"m"));
        assert!(bound.past_lower(b"z"));

        let bound = RangeBound::Exclusive(b"m".to_vec());
        assert!(!bound.past_lower(b"a"));
        assert!(!bound.past_lower(b"m"));
        assert!(bound.past_lower(b"z"));

        let bound = RangeBound::Unbounded;
        assert!(bound.past_lower(b"anything"));
    }

    // =========================================================================
    // LookupResult Tests
    // =========================================================================

    #[test]
    fn test_lookup_result_debug() {
        let result = LookupResult {
            key: b"key".to_vec(),
            value: b"value".to_vec(),
            page_id: PageId::new(0, 1),
            slot: 5,
        };

        assert!(format!("{:?}", result).contains("key"));
        assert!(format!("{:?}", result).contains("slot: 5"));
    }
}
