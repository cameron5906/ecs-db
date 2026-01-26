# TICKET-04-015: MemTable and SSTable Iterator Integration

## Metadata
- **Sprint:** 04
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-04-002 (SkipList MemTable), TICKET-04-009 (SSTable Reader), TICKET-04-013 (LSM Level Metadata)
- **Blocks:** Sprint 09 Query Planner, Sprint 10 Query Executor

## Description

Implement a unified iterator that merges results from the active MemTable, immutable MemTables, and all SSTable levels. This is the core read path for point lookups and range scans in the LSM tree.

The merge iterator must:
1. Return entries in sorted key order
2. Handle multiple versions of the same key (MVCC)
3. Filter deleted/tombstoned entries
4. Efficiently merge streams from different sources

## Acceptance Criteria

- [ ] Merged iterator over all data sources
- [ ] Correct handling of tombstones (deletions)
- [ ] MVCC version filtering (see only visible versions)
- [ ] Efficient merge using heap-based approach
- [ ] Support for both point lookup and range scan
- [ ] Bloom filter checked before SSTable access

## Technical Details

### File Location
`ecsdb-storage/src/lsm/iterator.rs`

### Entry Types

```rust
use std::cmp::Ordering;

/// A key-value entry that may be a value or a tombstone
#[derive(Debug, Clone)]
pub enum EntryValue {
    /// Actual value
    Value(Vec<u8>),
    /// Tombstone (deletion marker)
    Tombstone,
}

impl EntryValue {
    pub fn is_tombstone(&self) -> bool {
        matches!(self, EntryValue::Tombstone)
    }

    pub fn as_value(&self) -> Option<&[u8]> {
        match self {
            EntryValue::Value(v) => Some(v),
            EntryValue::Tombstone => None,
        }
    }
}

/// A versioned entry from any data source
#[derive(Debug, Clone)]
pub struct VersionedEntry {
    pub key: Vec<u8>,
    pub value: EntryValue,
    pub sequence: u64,
}

impl VersionedEntry {
    pub fn new(key: Vec<u8>, value: Vec<u8>, sequence: u64) -> Self {
        Self {
            key,
            value: EntryValue::Value(value),
            sequence,
        }
    }

    pub fn tombstone(key: Vec<u8>, sequence: u64) -> Self {
        Self {
            key,
            value: EntryValue::Tombstone,
            sequence,
        }
    }
}

impl PartialEq for VersionedEntry {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.sequence == other.sequence
    }
}

impl Eq for VersionedEntry {}

impl PartialOrd for VersionedEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for VersionedEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Primary: key ascending
        // Secondary: sequence descending (newer first)
        match self.key.cmp(&other.key) {
            Ordering::Equal => other.sequence.cmp(&self.sequence),
            other => other,
        }
    }
}
```

### Individual Source Iterators

```rust
/// Trait for iterators over a single data source
pub trait SourceIterator: Send {
    /// Advance to the next entry
    fn next(&mut self) -> Option<VersionedEntry>;

    /// Peek at the next entry without advancing
    fn peek(&self) -> Option<&VersionedEntry>;

    /// Check if the iterator is valid
    fn valid(&self) -> bool;

    /// Seek to the first entry >= target
    fn seek(&mut self, target: &[u8]);

    /// Seek to the first entry
    fn seek_to_first(&mut self);
}

/// Iterator over a MemTable
pub struct MemTableIterator {
    // Internal skiplist iterator
    inner: SkipListIterator,
    current: Option<VersionedEntry>,
}

impl MemTableIterator {
    pub fn new(memtable: &MemTable) -> Self {
        let mut inner = memtable.iter();
        let current = inner.next().map(|(k, v, seq)| {
            if v.is_empty() {
                VersionedEntry::tombstone(k, seq)
            } else {
                VersionedEntry::new(k, v, seq)
            }
        });
        Self { inner, current }
    }
}

impl SourceIterator for MemTableIterator {
    fn next(&mut self) -> Option<VersionedEntry> {
        let result = self.current.take();
        self.current = self.inner.next().map(|(k, v, seq)| {
            if v.is_empty() {
                VersionedEntry::tombstone(k, seq)
            } else {
                VersionedEntry::new(k, v, seq)
            }
        });
        result
    }

    fn peek(&self) -> Option<&VersionedEntry> {
        self.current.as_ref()
    }

    fn valid(&self) -> bool {
        self.current.is_some()
    }

    fn seek(&mut self, target: &[u8]) {
        self.inner.seek(target);
        self.current = self.inner.next().map(|(k, v, seq)| {
            if v.is_empty() {
                VersionedEntry::tombstone(k, seq)
            } else {
                VersionedEntry::new(k, v, seq)
            }
        });
    }

    fn seek_to_first(&mut self) {
        self.inner.seek_to_first();
        self.current = self.inner.next().map(|(k, v, seq)| {
            if v.is_empty() {
                VersionedEntry::tombstone(k, seq)
            } else {
                VersionedEntry::new(k, v, seq)
            }
        });
    }
}

/// Iterator over an SSTable
pub struct SSTableIterator {
    reader: SSTableReader,
    block_iter: Option<BlockIterator>,
    current: Option<VersionedEntry>,
}

impl SSTableIterator {
    pub fn new(reader: SSTableReader) -> Self {
        let mut iter = Self {
            reader,
            block_iter: None,
            current: None,
        };
        iter.seek_to_first();
        iter
    }

    fn advance_block(&mut self) -> bool {
        if let Some(next_block) = self.reader.next_block() {
            self.block_iter = Some(next_block.iter());
            true
        } else {
            self.block_iter = None;
            false
        }
    }
}

impl SourceIterator for SSTableIterator {
    fn next(&mut self) -> Option<VersionedEntry> {
        let result = self.current.take();

        loop {
            if let Some(ref mut block_iter) = self.block_iter {
                if let Some((key, value)) = block_iter.next() {
                    // Parse sequence from key suffix
                    let (user_key, sequence) = parse_internal_key(&key);
                    self.current = Some(if value.is_empty() {
                        VersionedEntry::tombstone(user_key.to_vec(), sequence)
                    } else {
                        VersionedEntry::new(user_key.to_vec(), value, sequence)
                    });
                    break;
                }
            }

            if !self.advance_block() {
                self.current = None;
                break;
            }
        }

        result
    }

    fn peek(&self) -> Option<&VersionedEntry> {
        self.current.as_ref()
    }

    fn valid(&self) -> bool {
        self.current.is_some()
    }

    fn seek(&mut self, target: &[u8]) {
        // Use SSTable index to find starting block
        self.reader.seek_to_block_containing(target);
        self.block_iter = self.reader.current_block().map(|b| b.iter());

        // Seek within block
        if let Some(ref mut block_iter) = self.block_iter {
            while let Some((key, _)) = block_iter.peek() {
                let (user_key, _) = parse_internal_key(key);
                if user_key >= target {
                    break;
                }
                block_iter.next();
            }
        }

        // Load current entry
        self.next();
    }

    fn seek_to_first(&mut self) {
        self.reader.seek_to_first_block();
        self.block_iter = self.reader.current_block().map(|b| b.iter());
        self.next();
    }
}
```

### Merge Iterator

```rust
use std::collections::BinaryHeap;
use std::cmp::Reverse;

/// Wrapper for heap ordering
struct HeapEntry {
    entry: VersionedEntry,
    source_idx: usize,
}

impl PartialEq for HeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.entry == other.entry
    }
}

impl Eq for HeapEntry {}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse for min-heap behavior
        other.entry.cmp(&self.entry)
    }
}

/// Merging iterator over multiple sources
pub struct MergeIterator {
    sources: Vec<Box<dyn SourceIterator>>,
    heap: BinaryHeap<HeapEntry>,
    current: Option<VersionedEntry>,
}

impl MergeIterator {
    pub fn new(sources: Vec<Box<dyn SourceIterator>>) -> Self {
        let mut iter = Self {
            sources,
            heap: BinaryHeap::new(),
            current: None,
        };
        iter.rebuild_heap();
        iter.advance();
        iter
    }

    fn rebuild_heap(&mut self) {
        self.heap.clear();
        for (idx, source) in self.sources.iter().enumerate() {
            if let Some(entry) = source.peek() {
                self.heap.push(HeapEntry {
                    entry: entry.clone(),
                    source_idx: idx,
                });
            }
        }
    }

    fn advance(&mut self) {
        // Skip duplicate keys, keeping only the newest version
        let mut last_key: Option<Vec<u8>> = None;

        loop {
            let entry = match self.heap.pop() {
                Some(heap_entry) => {
                    // Advance the source we took from
                    self.sources[heap_entry.source_idx].next();

                    // Re-add source to heap if it has more entries
                    if let Some(next) = self.sources[heap_entry.source_idx].peek() {
                        self.heap.push(HeapEntry {
                            entry: next.clone(),
                            source_idx: heap_entry.source_idx,
                        });
                    }

                    heap_entry.entry
                }
                None => {
                    self.current = None;
                    return;
                }
            };

            // Skip if this is a duplicate key (we already have newer version)
            if let Some(ref last) = last_key {
                if &entry.key == last {
                    continue;
                }
            }

            last_key = Some(entry.key.clone());
            self.current = Some(entry);
            return;
        }
    }
}

impl Iterator for MergeIterator {
    type Item = VersionedEntry;

    fn next(&mut self) -> Option<VersionedEntry> {
        let result = self.current.take();
        if result.is_some() {
            self.advance();
        }
        result
    }
}

impl MergeIterator {
    /// Seek all sources to the target key
    pub fn seek(&mut self, target: &[u8]) {
        for source in &mut self.sources {
            source.seek(target);
        }
        self.rebuild_heap();
        self.advance();
    }

    /// Check if the iterator has more entries
    pub fn valid(&self) -> bool {
        self.current.is_some()
    }

    /// Peek at the current entry
    pub fn peek(&self) -> Option<&VersionedEntry> {
        self.current.as_ref()
    }
}
```

### MVCC Filtering Iterator

```rust
/// Iterator that filters entries based on MVCC visibility
pub struct MvccIterator {
    inner: MergeIterator,
    read_sequence: u64,
    current: Option<(Vec<u8>, Vec<u8>)>, // Only visible, non-tombstone entries
}

impl MvccIterator {
    pub fn new(inner: MergeIterator, read_sequence: u64) -> Self {
        let mut iter = Self {
            inner,
            read_sequence,
            current: None,
        };
        iter.advance();
        iter
    }

    fn advance(&mut self) {
        loop {
            match self.inner.next() {
                Some(entry) => {
                    // Check visibility
                    if entry.sequence > self.read_sequence {
                        // Too new, skip
                        continue;
                    }

                    // Check for tombstone
                    if entry.value.is_tombstone() {
                        // Skip tombstones (and skip any older versions of this key)
                        continue;
                    }

                    // Found a visible value
                    if let EntryValue::Value(v) = entry.value {
                        self.current = Some((entry.key, v));
                        return;
                    }
                }
                None => {
                    self.current = None;
                    return;
                }
            }
        }
    }
}

impl Iterator for MvccIterator {
    type Item = (Vec<u8>, Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        let result = self.current.take();
        if result.is_some() {
            self.advance();
        }
        result
    }
}
```

### LSM Read Path

```rust
use crate::lsm::levels::{LevelManager, SSTableMeta};
use crate::memtable::MemTable;

/// Builder for LSM read iterators
pub struct LsmIteratorBuilder {
    active_memtable: Option<Arc<MemTable>>,
    immutable_memtables: Vec<Arc<MemTable>>,
    level_manager: Arc<LevelManager>,
    read_sequence: u64,
}

impl LsmIteratorBuilder {
    pub fn new(level_manager: Arc<LevelManager>, read_sequence: u64) -> Self {
        Self {
            active_memtable: None,
            immutable_memtables: Vec::new(),
            level_manager,
            read_sequence,
        }
    }

    pub fn with_active_memtable(mut self, memtable: Arc<MemTable>) -> Self {
        self.active_memtable = Some(memtable);
        self
    }

    pub fn with_immutable_memtables(mut self, memtables: Vec<Arc<MemTable>>) -> Self {
        self.immutable_memtables = memtables;
        self
    }

    /// Build an iterator for point lookup (optimized for single key)
    pub fn build_point_lookup(&self, key: &[u8]) -> Option<Vec<u8>> {
        // Check active memtable first
        if let Some(ref memtable) = self.active_memtable {
            if let Some((value, seq)) = memtable.get(key) {
                if seq <= self.read_sequence {
                    if value.is_empty() {
                        return None; // Tombstone
                    }
                    return Some(value);
                }
            }
        }

        // Check immutable memtables (newest first)
        for memtable in &self.immutable_memtables {
            if let Some((value, seq)) = memtable.get(key) {
                if seq <= self.read_sequence {
                    if value.is_empty() {
                        return None; // Tombstone
                    }
                    return Some(value);
                }
            }
        }

        // Check SSTables (L0 first, then L1+)
        let version = self.level_manager.current();

        for level in &version.levels {
            let candidates = level.find_sstables_for_key(key);

            for sst_meta in candidates {
                // Check bloom filter first
                if !self.bloom_filter_may_contain(sst_meta, key) {
                    continue;
                }

                // Read from SSTable
                if let Some((value, seq)) = self.read_from_sstable(sst_meta, key) {
                    if seq <= self.read_sequence {
                        if value.is_empty() {
                            return None; // Tombstone
                        }
                        return Some(value);
                    }
                }
            }
        }

        None
    }

    /// Build an iterator for range scan
    pub fn build_range_scan(&self) -> MvccIterator {
        let mut sources: Vec<Box<dyn SourceIterator>> = Vec::new();

        // Add active memtable
        if let Some(ref memtable) = self.active_memtable {
            sources.push(Box::new(MemTableIterator::new(memtable)));
        }

        // Add immutable memtables
        for memtable in &self.immutable_memtables {
            sources.push(Box::new(MemTableIterator::new(memtable)));
        }

        // Add SSTable iterators from all levels
        let version = self.level_manager.current();
        for level in &version.levels {
            for sst_meta in &level.sstables {
                let reader = self.open_sstable(sst_meta);
                sources.push(Box::new(SSTableIterator::new(reader)));
            }
        }

        let merge_iter = MergeIterator::new(sources);
        MvccIterator::new(merge_iter, self.read_sequence)
    }

    fn bloom_filter_may_contain(&self, sst_meta: &SSTableMeta, key: &[u8]) -> bool {
        // Load and check bloom filter
        true // Placeholder
    }

    fn read_from_sstable(&self, sst_meta: &SSTableMeta, key: &[u8]) -> Option<(Vec<u8>, u64)> {
        // Open SSTable and do point lookup
        None // Placeholder
    }

    fn open_sstable(&self, sst_meta: &SSTableMeta) -> SSTableReader {
        // Open SSTable reader
        unimplemented!()
    }
}

// Utility function to parse internal key
fn parse_internal_key(internal_key: &[u8]) -> (&[u8], u64) {
    let key_len = internal_key.len() - 8;
    let user_key = &internal_key[..key_len];
    let sequence = u64::from_le_bytes(internal_key[key_len..].try_into().unwrap());
    (user_key, sequence)
}
```

## Files to Create/Modify

| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-storage/src/lsm/iterator.rs` | Create | LSM iterator implementations |
| `ecsdb-storage/src/lsm/mod.rs` | Modify | Export iterator module |

## Testing Requirements

- [ ] Unit tests for MergeIterator ordering
- [ ] Unit tests for MVCC filtering
- [ ] Unit tests for tombstone handling
- [ ] Unit tests for point lookup optimization
- [ ] Integration test with real MemTable and SSTable
- [ ] Benchmark merge performance

## Definition of Done

- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Correct merge ordering
- [ ] MVCC correctly filters entries
- [ ] Documentation complete
- [ ] Code reviewed and approved
