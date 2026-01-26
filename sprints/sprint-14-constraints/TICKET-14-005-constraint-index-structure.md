# TICKET-14-005: Constraint Index Structure

## Metadata
- **Sprint:** 14
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-14-001, TICKET-14-003, TICKET-14-004
- **Blocks:** TICKET-14-006, TICKET-14-007, TICKET-14-011

## Description
Implement the index structure that maps extracted keys to entity IDs for fast uniqueness checking. Each constraint has its own index that tracks which keys are currently in use. The index must support efficient lookup, insertion, and deletion while maintaining consistency with the entity data.

## Acceptance Criteria
- [ ] `ConstraintIndex` for key-to-entity mapping
- [ ] O(1) average lookup time
- [ ] Efficient batch operations
- [ ] Memory-efficient key storage
- [ ] Persistence support
- [ ] Recovery from storage
- [ ] Index statistics and monitoring

## Technical Details

### Data Structures
```rust
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use parking_lot::RwLock;
use uuid::Uuid;

use crate::constraint::{
    ConstraintError, ConstraintId, ExtractedKey, KeyExtractor, UniqueConstraint,
};

/// Entry in the constraint index
#[derive(Debug, Clone)]
pub struct IndexEntry {
    /// Entity that owns this key
    pub entity_id: Uuid,
    /// When this entry was created
    pub created_at: u64,
    /// Transaction that created this entry
    pub txn_id: u64,
}

impl IndexEntry {
    pub fn new(entity_id: Uuid, txn_id: u64) -> Self {
        Self {
            entity_id,
            created_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos() as u64,
            txn_id,
        }
    }
}

/// Statistics about the constraint index
#[derive(Debug, Clone, Default)]
pub struct IndexStats {
    /// Number of entries in the index
    pub entry_count: usize,
    /// Number of unique keys
    pub key_count: usize,
    /// Approximate memory usage in bytes
    pub memory_bytes: usize,
    /// Number of lookups performed
    pub lookup_count: u64,
    /// Number of insertions performed
    pub insert_count: u64,
    /// Number of deletions performed
    pub delete_count: u64,
}

/// Index for a single constraint
pub struct ConstraintIndex {
    /// The constraint this index is for
    constraint_id: ConstraintId,
    /// Key to entity mapping
    keys: RwLock<HashMap<Vec<u8>, IndexEntry>>,
    /// Entity to key mapping (for reverse lookups during updates)
    entities: RwLock<HashMap<Uuid, Vec<u8>>>,
    /// Statistics
    stats: RwLock<IndexStats>,
}

impl ConstraintIndex {
    pub fn new(constraint_id: ConstraintId) -> Self {
        Self {
            constraint_id,
            keys: RwLock::new(HashMap::new()),
            entities: RwLock::new(HashMap::new()),
            stats: RwLock::new(IndexStats::default()),
        }
    }

    /// Create with pre-allocated capacity
    pub fn with_capacity(constraint_id: ConstraintId, capacity: usize) -> Self {
        Self {
            constraint_id,
            keys: RwLock::new(HashMap::with_capacity(capacity)),
            entities: RwLock::new(HashMap::with_capacity(capacity)),
            stats: RwLock::new(IndexStats::default()),
        }
    }

    /// Check if a key exists (returns the owning entity if it does)
    pub fn lookup(&self, key: &ExtractedKey) -> Option<Uuid> {
        self.stats.write().lookup_count += 1;
        self.keys
            .read()
            .get(key.as_bytes())
            .map(|entry| entry.entity_id)
    }

    /// Check if a key exists, excluding a specific entity
    pub fn lookup_excluding(&self, key: &ExtractedKey, exclude: Uuid) -> Option<Uuid> {
        self.stats.write().lookup_count += 1;
        self.keys.read().get(key.as_bytes()).and_then(|entry| {
            if entry.entity_id != exclude {
                Some(entry.entity_id)
            } else {
                None
            }
        })
    }

    /// Insert a key-entity mapping
    pub fn insert(
        &self,
        key: ExtractedKey,
        entity_id: Uuid,
        txn_id: u64,
    ) -> Result<(), ConstraintError> {
        let key_bytes = key.into_bytes();

        let mut keys = self.keys.write();
        let mut entities = self.entities.write();

        if let Some(existing) = keys.get(&key_bytes) {
            if existing.entity_id != entity_id {
                return Err(ConstraintError::Violation(format!(
                    "Key already exists for entity {}",
                    existing.entity_id
                )));
            }
            return Ok(());
        }

        keys.insert(key_bytes.clone(), IndexEntry::new(entity_id, txn_id));
        entities.insert(entity_id, key_bytes);

        drop(keys);
        drop(entities);

        let mut stats = self.stats.write();
        stats.insert_count += 1;
        stats.entry_count += 1;
        stats.key_count += 1;

        Ok(())
    }

    /// Remove a key-entity mapping
    pub fn remove(&self, entity_id: Uuid) -> bool {
        let mut keys = self.keys.write();
        let mut entities = self.entities.write();

        if let Some(key_bytes) = entities.remove(&entity_id) {
            keys.remove(&key_bytes);

            drop(keys);
            drop(entities);

            let mut stats = self.stats.write();
            stats.delete_count += 1;
            stats.entry_count = stats.entry_count.saturating_sub(1);
            stats.key_count = stats.key_count.saturating_sub(1);

            true
        } else {
            false
        }
    }

    /// Remove by key
    pub fn remove_by_key(&self, key: &ExtractedKey) -> Option<Uuid> {
        let mut keys = self.keys.write();
        let mut entities = self.entities.write();

        if let Some(entry) = keys.remove(key.as_bytes()) {
            entities.remove(&entry.entity_id);

            drop(keys);
            drop(entities);

            let mut stats = self.stats.write();
            stats.delete_count += 1;
            stats.entry_count = stats.entry_count.saturating_sub(1);
            stats.key_count = stats.key_count.saturating_sub(1);

            Some(entry.entity_id)
        } else {
            None
        }
    }

    /// Update the key for an entity
    pub fn update(
        &self,
        entity_id: Uuid,
        new_key: ExtractedKey,
        txn_id: u64,
    ) -> Result<(), ConstraintError> {
        let new_key_bytes = new_key.as_bytes().to_vec();

        let mut keys = self.keys.write();
        let mut entities = self.entities.write();

        if let Some(existing) = keys.get(&new_key_bytes) {
            if existing.entity_id != entity_id {
                return Err(ConstraintError::Violation(format!(
                    "Key already exists for entity {}",
                    existing.entity_id
                )));
            }
            return Ok(());
        }

        if let Some(old_key) = entities.remove(&entity_id) {
            keys.remove(&old_key);
        }

        keys.insert(new_key_bytes.clone(), IndexEntry::new(entity_id, txn_id));
        entities.insert(entity_id, new_key_bytes);

        Ok(())
    }

    /// Check if entity has an entry in this index
    pub fn contains_entity(&self, entity_id: Uuid) -> bool {
        self.entities.read().contains_key(&entity_id)
    }

    /// Get the key for an entity
    pub fn get_key_for_entity(&self, entity_id: Uuid) -> Option<Vec<u8>> {
        self.entities.read().get(&entity_id).cloned()
    }

    /// Get current statistics
    pub fn stats(&self) -> IndexStats {
        let stats = self.stats.read();
        IndexStats {
            entry_count: self.keys.read().len(),
            key_count: self.keys.read().len(),
            memory_bytes: self.estimate_memory(),
            lookup_count: stats.lookup_count,
            insert_count: stats.insert_count,
            delete_count: stats.delete_count,
        }
    }

    /// Estimate memory usage
    fn estimate_memory(&self) -> usize {
        let keys = self.keys.read();
        let entities = self.entities.read();

        let key_mem: usize = keys
            .iter()
            .map(|(k, _)| k.len() + std::mem::size_of::<IndexEntry>())
            .sum();

        let entity_mem: usize = entities
            .iter()
            .map(|(_, k)| std::mem::size_of::<Uuid>() + k.len())
            .sum();

        key_mem + entity_mem
    }

    /// Clear the entire index
    pub fn clear(&self) {
        self.keys.write().clear();
        self.entities.write().clear();
        let mut stats = self.stats.write();
        stats.entry_count = 0;
        stats.key_count = 0;
    }

    /// Get the constraint ID
    pub fn constraint_id(&self) -> ConstraintId {
        self.constraint_id
    }
}

/// Manager for multiple constraint indices
pub struct ConstraintIndexManager {
    /// Indices by constraint ID
    indices: RwLock<HashMap<ConstraintId, Arc<ConstraintIndex>>>,
    /// Key extractors by constraint ID
    extractors: RwLock<HashMap<ConstraintId, Arc<KeyExtractor>>>,
}

impl ConstraintIndexManager {
    pub fn new() -> Self {
        Self {
            indices: RwLock::new(HashMap::new()),
            extractors: RwLock::new(HashMap::new()),
        }
    }

    /// Create an index for a constraint
    pub fn create_index(&self, constraint: &UniqueConstraint) -> Arc<ConstraintIndex> {
        let index = Arc::new(ConstraintIndex::new(constraint.id));
        let extractor = Arc::new(KeyExtractor::new(constraint));

        self.indices.write().insert(constraint.id, Arc::clone(&index));
        self.extractors.write().insert(constraint.id, extractor);

        index
    }

    /// Get an index by constraint ID
    pub fn get_index(&self, constraint_id: ConstraintId) -> Option<Arc<ConstraintIndex>> {
        self.indices.read().get(&constraint_id).cloned()
    }

    /// Get a key extractor by constraint ID
    pub fn get_extractor(&self, constraint_id: ConstraintId) -> Option<Arc<KeyExtractor>> {
        self.extractors.read().get(&constraint_id).cloned()
    }

    /// Remove an index
    pub fn remove_index(&self, constraint_id: ConstraintId) {
        self.indices.write().remove(&constraint_id);
        self.extractors.write().remove(&constraint_id);
    }

    /// Get all constraint IDs with indices
    pub fn constraint_ids(&self) -> Vec<ConstraintId> {
        self.indices.read().keys().copied().collect()
    }

    /// Check a value against all constraints for a component
    pub fn check_all(
        &self,
        component: &str,
        entity_id: Uuid,
        value: &serde_json::Value,
        constraints: &[UniqueConstraint],
    ) -> Vec<(ConstraintId, Result<(), ConstraintError>)> {
        let mut results = Vec::new();

        for constraint in constraints {
            if constraint.component != component || !constraint.is_active() {
                continue;
            }

            let result = match (self.get_index(constraint.id), self.get_extractor(constraint.id)) {
                (Some(index), Some(extractor)) => {
                    match extractor.extract(value) {
                        Ok(key) => {
                            if let Some(existing) = index.lookup_excluding(&key, entity_id) {
                                Err(ConstraintError::Violation(format!(
                                    "Duplicate key for constraint '{}', conflicts with entity {}",
                                    constraint.name, existing
                                )))
                            } else {
                                Ok(())
                            }
                        }
                        Err(e) => Err(e),
                    }
                }
                _ => Err(ConstraintError::NotFound(constraint.id)),
            };

            results.push((constraint.id, result));
        }

        results
    }
}

impl Default for ConstraintIndexManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Persistent index storage (for recovery)
pub struct IndexPersistence {
    /// Directory for index files
    data_dir: std::path::PathBuf,
}

impl IndexPersistence {
    pub fn new(data_dir: impl Into<std::path::PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    /// Save an index to disk
    pub fn save(&self, index: &ConstraintIndex) -> Result<(), ConstraintError> {
        let path = self
            .data_dir
            .join(format!("index_{}.dat", index.constraint_id.0));

        let keys = index.keys.read();
        let mut data = Vec::new();

        data.extend_from_slice(&(keys.len() as u64).to_le_bytes());

        for (key, entry) in keys.iter() {
            data.extend_from_slice(&(key.len() as u32).to_le_bytes());
            data.extend_from_slice(key);
            data.extend_from_slice(entry.entity_id.as_bytes());
            data.extend_from_slice(&entry.txn_id.to_le_bytes());
        }

        std::fs::write(&path, &data)
            .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

        Ok(())
    }

    /// Load an index from disk
    pub fn load(&self, constraint_id: ConstraintId) -> Result<ConstraintIndex, ConstraintError> {
        let path = self
            .data_dir
            .join(format!("index_{}.dat", constraint_id.0));

        let data = std::fs::read(&path)
            .map_err(|e| ConstraintError::DeserializationFailed(e.to_string()))?;

        let index = ConstraintIndex::new(constraint_id);
        let mut offset = 0;

        let count = u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap());
        offset += 8;

        for _ in 0..count {
            let key_len = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
            offset += 4;

            let key = data[offset..offset + key_len].to_vec();
            offset += key_len;

            let entity_id = Uuid::from_bytes(data[offset..offset + 16].try_into().unwrap());
            offset += 16;

            let txn_id = u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap());
            offset += 8;

            index.keys.write().insert(key.clone(), IndexEntry::new(entity_id, txn_id));
            index.entities.write().insert(entity_id, key);
        }

        Ok(index)
    }
}
```

### Implementation Notes
- Bidirectional mapping for efficient updates
- Arc-wrapped indices for safe sharing
- RwLock enables concurrent reads
- Statistics help monitor performance
- Memory estimation assists capacity planning
- Persistence enables crash recovery
- Manager coordinates multiple indices
- Consider using a B-tree for range queries on keys

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/constraint/index.rs` | Create | ConstraintIndex implementation |
| `ecsdb-core/src/constraint/mod.rs` | Modify | Add index module |

## Testing Requirements
- [ ] Unit tests for lookup operations
- [ ] Unit tests for insert operations
- [ ] Unit tests for remove operations
- [ ] Unit tests for update operations
- [ ] Unit tests for duplicate detection
- [ ] Unit tests for persistence save/load
- [ ] Concurrent access tests
- [ ] Memory usage tests
- [ ] Benchmark for large indices

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
