//! Constraint index structure for uniqueness checking.
//!
//! This module provides the index structure that maps extracted keys to entity IDs
//! for fast uniqueness checking. Each constraint has its own index tracking which
//! keys are currently in use.
//!
//! # Overview
//!
//! The constraint index maintains bidirectional mappings:
//! - Key → Entity: For checking if a key is already in use
//! - Entity → Key: For efficient updates (find old key to remove)
//!
//! # Example
//!
//! ```
//! use ecsdb_core::constraint::{ConstraintId, ConstraintIndex, ExtractedKey};
//! use uuid::Uuid;
//!
//! let index = ConstraintIndex::new(ConstraintId::new());
//!
//! let entity_id = Uuid::new_v4();
//! let key = ExtractedKey::new(b"unique_value".to_vec(), false);
//!
//! // Insert a key-entity mapping
//! index.insert(key.clone(), entity_id, 1).unwrap();
//!
//! // Check if key exists
//! assert_eq!(index.lookup(&key), Some(entity_id));
//! ```

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::RwLock;
use uuid::Uuid;

use super::{ConstraintError, ConstraintId, ExtractedKey, KeyExtractor, UniqueConstraint};

/// Entry in the constraint index.
///
/// Contains metadata about a key-entity mapping.
#[derive(Debug, Clone)]
pub struct IndexEntry {
    /// Entity that owns this key.
    pub entity_id: Uuid,
    /// When this entry was created (nanoseconds since epoch).
    pub created_at: u64,
    /// Transaction that created this entry.
    pub txn_id: u64,
}

impl IndexEntry {
    /// Create a new index entry.
    pub fn new(entity_id: Uuid, txn_id: u64) -> Self {
        Self {
            entity_id,
            created_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0),
            txn_id,
        }
    }

    /// Create an entry with a specific timestamp.
    pub fn with_timestamp(entity_id: Uuid, txn_id: u64, created_at: u64) -> Self {
        Self {
            entity_id,
            created_at,
            txn_id,
        }
    }
}

/// Statistics about the constraint index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexStats {
    /// Number of entries in the index.
    pub entry_count: usize,
    /// Number of unique keys (same as entry_count for unique constraints).
    pub key_count: usize,
    /// Approximate memory usage in bytes.
    pub memory_bytes: usize,
    /// Number of lookups performed.
    pub lookup_count: u64,
    /// Number of insertions performed.
    pub insert_count: u64,
    /// Number of deletions performed.
    pub delete_count: u64,
}

impl IndexStats {
    /// Create new empty stats.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get total operations performed.
    pub fn total_operations(&self) -> u64 {
        self.lookup_count + self.insert_count + self.delete_count
    }
}

/// Index for a single constraint.
///
/// Maintains bidirectional mappings between keys and entities for O(1) lookups
/// in both directions. Thread-safe with `RwLock` for concurrent reads.
pub struct ConstraintIndex {
    /// The constraint this index is for.
    constraint_id: ConstraintId,
    /// Key to entity mapping.
    keys: RwLock<HashMap<Vec<u8>, IndexEntry>>,
    /// Entity to key mapping (for reverse lookups during updates).
    entities: RwLock<HashMap<Uuid, Vec<u8>>>,
    /// Statistics.
    stats: RwLock<IndexStats>,
}

impl ConstraintIndex {
    /// Create a new empty index.
    pub fn new(constraint_id: ConstraintId) -> Self {
        Self {
            constraint_id,
            keys: RwLock::new(HashMap::new()),
            entities: RwLock::new(HashMap::new()),
            stats: RwLock::new(IndexStats::default()),
        }
    }

    /// Create with pre-allocated capacity.
    pub fn with_capacity(constraint_id: ConstraintId, capacity: usize) -> Self {
        Self {
            constraint_id,
            keys: RwLock::new(HashMap::with_capacity(capacity)),
            entities: RwLock::new(HashMap::with_capacity(capacity)),
            stats: RwLock::new(IndexStats::default()),
        }
    }

    /// Check if a key exists and return the owning entity.
    pub fn lookup(&self, key: &ExtractedKey) -> Option<Uuid> {
        self.stats.write().lookup_count += 1;
        self.keys
            .read()
            .get(key.as_bytes())
            .map(|entry| entry.entity_id)
    }

    /// Check if a key exists, excluding a specific entity.
    ///
    /// Useful for updates where the entity is allowed to keep its own key.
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

    /// Insert a key-entity mapping.
    ///
    /// Returns an error if the key already exists for a different entity.
    /// If the same entity already has this key, this is a no-op.
    pub fn insert(
        &self,
        key: ExtractedKey,
        entity_id: Uuid,
        txn_id: u64,
    ) -> Result<(), ConstraintError> {
        let key_bytes = key.into_bytes();

        let mut keys = self.keys.write();
        let mut entities = self.entities.write();

        // Check for existing key
        if let Some(existing) = keys.get(&key_bytes) {
            if existing.entity_id != entity_id {
                return Err(ConstraintError::Violation(format!(
                    "Key already exists for entity {}",
                    existing.entity_id
                )));
            }
            // Same entity already has this key - no-op
            return Ok(());
        }

        // Remove old key for this entity if it exists
        if let Some(old_key) = entities.remove(&entity_id) {
            keys.remove(&old_key);
        }

        // Insert new mapping
        keys.insert(key_bytes.clone(), IndexEntry::new(entity_id, txn_id));
        entities.insert(entity_id, key_bytes);

        drop(keys);
        drop(entities);

        let mut stats = self.stats.write();
        stats.insert_count += 1;
        stats.entry_count = self.keys.read().len();
        stats.key_count = stats.entry_count;

        Ok(())
    }

    /// Remove a key-entity mapping by entity ID.
    ///
    /// Returns true if the entity was in the index.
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
            stats.key_count = stats.entry_count;

            true
        } else {
            false
        }
    }

    /// Remove by key.
    ///
    /// Returns the entity ID that was removed, if any.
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
            stats.key_count = stats.entry_count;

            Some(entry.entity_id)
        } else {
            None
        }
    }

    /// Update the key for an entity.
    ///
    /// Atomically removes the old key and inserts the new one.
    /// Returns an error if the new key already exists for a different entity.
    pub fn update(
        &self,
        entity_id: Uuid,
        new_key: ExtractedKey,
        txn_id: u64,
    ) -> Result<(), ConstraintError> {
        let new_key_bytes = new_key.as_bytes().to_vec();

        let mut keys = self.keys.write();
        let mut entities = self.entities.write();

        // Check if new key already exists for different entity
        if let Some(existing) = keys.get(&new_key_bytes) {
            if existing.entity_id != entity_id {
                return Err(ConstraintError::Violation(format!(
                    "Key already exists for entity {}",
                    existing.entity_id
                )));
            }
            // Same entity already has this key - no-op
            return Ok(());
        }

        // Remove old key for this entity
        if let Some(old_key) = entities.remove(&entity_id) {
            keys.remove(&old_key);
        }

        // Insert new mapping
        keys.insert(new_key_bytes.clone(), IndexEntry::new(entity_id, txn_id));
        entities.insert(entity_id, new_key_bytes);

        Ok(())
    }

    /// Check if entity has an entry in this index.
    pub fn contains_entity(&self, entity_id: Uuid) -> bool {
        self.entities.read().contains_key(&entity_id)
    }

    /// Check if a key exists in this index.
    pub fn contains_key(&self, key: &ExtractedKey) -> bool {
        self.keys.read().contains_key(key.as_bytes())
    }

    /// Get the key for an entity.
    pub fn get_key_for_entity(&self, entity_id: Uuid) -> Option<Vec<u8>> {
        self.entities.read().get(&entity_id).cloned()
    }

    /// Get the entry for a key.
    pub fn get_entry(&self, key: &ExtractedKey) -> Option<IndexEntry> {
        self.keys.read().get(key.as_bytes()).cloned()
    }

    /// Get current statistics.
    pub fn stats(&self) -> IndexStats {
        let stats = self.stats.read();
        let entry_count = self.keys.read().len();
        IndexStats {
            entry_count,
            key_count: entry_count,
            memory_bytes: self.estimate_memory(),
            lookup_count: stats.lookup_count,
            insert_count: stats.insert_count,
            delete_count: stats.delete_count,
        }
    }

    /// Estimate memory usage in bytes.
    fn estimate_memory(&self) -> usize {
        let keys = self.keys.read();
        let entities = self.entities.read();

        let key_mem: usize = keys
            .keys()
            .map(|k| k.len() + std::mem::size_of::<IndexEntry>())
            .sum();

        let entity_mem: usize = entities
            .values()
            .map(|k| std::mem::size_of::<Uuid>() + k.len())
            .sum();

        key_mem + entity_mem
    }

    /// Clear the entire index.
    pub fn clear(&self) {
        self.keys.write().clear();
        self.entities.write().clear();
        let mut stats = self.stats.write();
        stats.entry_count = 0;
        stats.key_count = 0;
    }

    /// Get the constraint ID.
    pub fn constraint_id(&self) -> ConstraintId {
        self.constraint_id
    }

    /// Get the number of entries.
    pub fn len(&self) -> usize {
        self.keys.read().len()
    }

    /// Check if the index is empty.
    pub fn is_empty(&self) -> bool {
        self.keys.read().is_empty()
    }

    /// Get all entity IDs in the index.
    pub fn entity_ids(&self) -> Vec<Uuid> {
        self.entities.read().keys().copied().collect()
    }

    /// Iterate over all entries (for persistence).
    pub fn entries(&self) -> Vec<(Vec<u8>, IndexEntry)> {
        self.keys
            .read()
            .iter()
            .map(|(k, e)| (k.clone(), e.clone()))
            .collect()
    }
}

/// Manager for multiple constraint indices.
///
/// Coordinates indices for all active constraints, storing both the index
/// and the key extractor for each constraint.
pub struct ConstraintIndexManager {
    /// Indices by constraint ID.
    indices: RwLock<HashMap<ConstraintId, Arc<ConstraintIndex>>>,
    /// Key extractors by constraint ID.
    extractors: RwLock<HashMap<ConstraintId, Arc<KeyExtractor>>>,
}

impl ConstraintIndexManager {
    /// Create a new index manager.
    pub fn new() -> Self {
        Self {
            indices: RwLock::new(HashMap::new()),
            extractors: RwLock::new(HashMap::new()),
        }
    }

    /// Create an index for a constraint.
    pub fn create_index(&self, constraint: &UniqueConstraint) -> Arc<ConstraintIndex> {
        let index = Arc::new(ConstraintIndex::new(constraint.id));
        let extractor = Arc::new(KeyExtractor::new(constraint));

        self.indices
            .write()
            .insert(constraint.id, Arc::clone(&index));
        self.extractors.write().insert(constraint.id, extractor);

        index
    }

    /// Create an index with pre-allocated capacity.
    pub fn create_index_with_capacity(
        &self,
        constraint: &UniqueConstraint,
        capacity: usize,
    ) -> Arc<ConstraintIndex> {
        let index = Arc::new(ConstraintIndex::with_capacity(constraint.id, capacity));
        let extractor = Arc::new(KeyExtractor::new(constraint));

        self.indices
            .write()
            .insert(constraint.id, Arc::clone(&index));
        self.extractors.write().insert(constraint.id, extractor);

        index
    }

    /// Get an index by constraint ID.
    pub fn get_index(&self, constraint_id: ConstraintId) -> Option<Arc<ConstraintIndex>> {
        self.indices.read().get(&constraint_id).cloned()
    }

    /// Get a key extractor by constraint ID.
    pub fn get_extractor(&self, constraint_id: ConstraintId) -> Option<Arc<KeyExtractor>> {
        self.extractors.read().get(&constraint_id).cloned()
    }

    /// Remove an index.
    pub fn remove_index(&self, constraint_id: ConstraintId) -> bool {
        let removed = self.indices.write().remove(&constraint_id).is_some();
        self.extractors.write().remove(&constraint_id);
        removed
    }

    /// Get all constraint IDs with indices.
    pub fn constraint_ids(&self) -> Vec<ConstraintId> {
        self.indices.read().keys().copied().collect()
    }

    /// Get the number of indices.
    pub fn len(&self) -> usize {
        self.indices.read().len()
    }

    /// Check if there are no indices.
    pub fn is_empty(&self) -> bool {
        self.indices.read().is_empty()
    }

    /// Check a value against all constraints for a component.
    ///
    /// Returns results for each applicable constraint.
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

            let result =
                match (self.get_index(constraint.id), self.get_extractor(constraint.id)) {
                    (Some(index), Some(extractor)) => match extractor.extract(value) {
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
                    },
                    _ => Err(ConstraintError::NotFound(constraint.id)),
                };

            results.push((constraint.id, result));
        }

        results
    }

    /// Insert a value into all applicable constraint indices.
    pub fn insert_all(
        &self,
        component: &str,
        entity_id: Uuid,
        value: &serde_json::Value,
        txn_id: u64,
        constraints: &[UniqueConstraint],
    ) -> Vec<(ConstraintId, Result<(), ConstraintError>)> {
        let mut results = Vec::new();

        for constraint in constraints {
            if constraint.component != component || !constraint.is_active() {
                continue;
            }

            let result =
                match (self.get_index(constraint.id), self.get_extractor(constraint.id)) {
                    (Some(index), Some(extractor)) => match extractor.extract(value) {
                        Ok(key) => index.insert(key, entity_id, txn_id),
                        Err(e) => Err(e),
                    },
                    _ => Err(ConstraintError::NotFound(constraint.id)),
                };

            results.push((constraint.id, result));
        }

        results
    }

    /// Remove an entity from all indices.
    pub fn remove_all(&self, entity_id: Uuid) -> usize {
        let indices = self.indices.read();
        let mut removed = 0;
        for index in indices.values() {
            if index.remove(entity_id) {
                removed += 1;
            }
        }
        removed
    }
}

impl Default for ConstraintIndexManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Persistent index storage for crash recovery.
///
/// Saves and loads constraint indices to/from disk using a simple binary format.
pub struct IndexPersistence {
    /// Directory for index files.
    data_dir: PathBuf,
}

impl IndexPersistence {
    /// Create a new persistence handler.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    /// Get the file path for a constraint's index.
    fn index_path(&self, constraint_id: ConstraintId) -> PathBuf {
        self.data_dir.join(format!("index_{}.dat", constraint_id.0))
    }

    /// Save an index to disk.
    pub fn save(&self, index: &ConstraintIndex) -> Result<(), ConstraintError> {
        std::fs::create_dir_all(&self.data_dir)
            .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

        let path = self.index_path(index.constraint_id());
        let entries = index.entries();

        let mut data = Vec::new();

        // Write entry count
        data.extend_from_slice(&(entries.len() as u64).to_le_bytes());

        // Write each entry
        for (key, entry) in &entries {
            // Key length and data
            data.extend_from_slice(&(key.len() as u32).to_le_bytes());
            data.extend_from_slice(key);

            // Entity ID (16 bytes)
            data.extend_from_slice(entry.entity_id.as_bytes());

            // Created at timestamp
            data.extend_from_slice(&entry.created_at.to_le_bytes());

            // Transaction ID
            data.extend_from_slice(&entry.txn_id.to_le_bytes());
        }

        std::fs::write(&path, &data)
            .map_err(|e| ConstraintError::SerializationFailed(e.to_string()))?;

        Ok(())
    }

    /// Load an index from disk.
    pub fn load(&self, constraint_id: ConstraintId) -> Result<ConstraintIndex, ConstraintError> {
        let path = self.index_path(constraint_id);

        let data = std::fs::read(&path)
            .map_err(|e| ConstraintError::DeserializationFailed(e.to_string()))?;

        if data.len() < 8 {
            return Err(ConstraintError::DeserializationFailed(
                "File too small".to_string(),
            ));
        }

        let index = ConstraintIndex::new(constraint_id);
        let mut offset = 0;

        // Read entry count
        let count = u64::from_le_bytes(
            data[offset..offset + 8]
                .try_into()
                .map_err(|_| ConstraintError::DeserializationFailed("Invalid count".to_string()))?,
        );
        offset += 8;

        for _ in 0..count {
            // Key length
            if offset + 4 > data.len() {
                return Err(ConstraintError::DeserializationFailed(
                    "Unexpected end of file".to_string(),
                ));
            }
            let key_len = u32::from_le_bytes(
                data[offset..offset + 4]
                    .try_into()
                    .map_err(|_| ConstraintError::DeserializationFailed("Invalid key length".to_string()))?,
            ) as usize;
            offset += 4;

            // Key data
            if offset + key_len > data.len() {
                return Err(ConstraintError::DeserializationFailed(
                    "Unexpected end of file".to_string(),
                ));
            }
            let key = data[offset..offset + key_len].to_vec();
            offset += key_len;

            // Entity ID (16 bytes)
            if offset + 16 > data.len() {
                return Err(ConstraintError::DeserializationFailed(
                    "Unexpected end of file".to_string(),
                ));
            }
            let entity_id = Uuid::from_bytes(
                data[offset..offset + 16]
                    .try_into()
                    .map_err(|_| ConstraintError::DeserializationFailed("Invalid entity ID".to_string()))?,
            );
            offset += 16;

            // Created at timestamp
            if offset + 8 > data.len() {
                return Err(ConstraintError::DeserializationFailed(
                    "Unexpected end of file".to_string(),
                ));
            }
            let created_at = u64::from_le_bytes(
                data[offset..offset + 8]
                    .try_into()
                    .map_err(|_| ConstraintError::DeserializationFailed("Invalid timestamp".to_string()))?,
            );
            offset += 8;

            // Transaction ID
            if offset + 8 > data.len() {
                return Err(ConstraintError::DeserializationFailed(
                    "Unexpected end of file".to_string(),
                ));
            }
            let txn_id = u64::from_le_bytes(
                data[offset..offset + 8]
                    .try_into()
                    .map_err(|_| ConstraintError::DeserializationFailed("Invalid txn ID".to_string()))?,
            );
            offset += 8;

            // Insert into index
            index
                .keys
                .write()
                .insert(key.clone(), IndexEntry::with_timestamp(entity_id, txn_id, created_at));
            index.entities.write().insert(entity_id, key);
        }

        Ok(index)
    }

    /// Check if an index file exists.
    pub fn exists(&self, constraint_id: ConstraintId) -> bool {
        self.index_path(constraint_id).exists()
    }

    /// Delete an index file.
    pub fn delete(&self, constraint_id: ConstraintId) -> Result<(), ConstraintError> {
        let path = self.index_path(constraint_id);
        if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|e| ConstraintError::StorageError(e.to_string()))?;
        }
        Ok(())
    }

    /// List all persisted constraint IDs.
    pub fn list(&self) -> Result<Vec<ConstraintId>, ConstraintError> {
        if !self.data_dir.exists() {
            return Ok(Vec::new());
        }

        let mut ids = Vec::new();
        let entries = std::fs::read_dir(&self.data_dir)
            .map_err(|e| ConstraintError::StorageError(e.to_string()))?;

        for entry in entries {
            let entry = entry.map_err(|e| ConstraintError::StorageError(e.to_string()))?;
            let name = entry.file_name();
            let name_str = name.to_string_lossy();

            if name_str.starts_with("index_") && name_str.ends_with(".dat") {
                let uuid_str = &name_str[6..name_str.len() - 4];
                if let Ok(uuid) = Uuid::parse_str(uuid_str) {
                    ids.push(ConstraintId::from_uuid(uuid));
                }
            }
        }

        Ok(ids)
    }

    /// Get the data directory.
    pub fn data_dir(&self) -> &PathBuf {
        &self.data_dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn create_test_key(s: &str) -> ExtractedKey {
        ExtractedKey::new(s.as_bytes().to_vec(), false)
    }

    #[test]
    fn test_index_entry_new() {
        let entity_id = Uuid::new_v4();
        let entry = IndexEntry::new(entity_id, 42);

        assert_eq!(entry.entity_id, entity_id);
        assert_eq!(entry.txn_id, 42);
        assert!(entry.created_at > 0);
    }

    #[test]
    fn test_index_stats_default() {
        let stats = IndexStats::default();

        assert_eq!(stats.entry_count, 0);
        assert_eq!(stats.key_count, 0);
        assert_eq!(stats.memory_bytes, 0);
        assert_eq!(stats.lookup_count, 0);
        assert_eq!(stats.insert_count, 0);
        assert_eq!(stats.delete_count, 0);
    }

    #[test]
    fn test_index_stats_total_operations() {
        let stats = IndexStats {
            lookup_count: 10,
            insert_count: 5,
            delete_count: 3,
            ..Default::default()
        };

        assert_eq!(stats.total_operations(), 18);
    }

    #[test]
    fn test_constraint_index_new() {
        let id = ConstraintId::new();
        let index = ConstraintIndex::new(id);

        assert_eq!(index.constraint_id(), id);
        assert!(index.is_empty());
        assert_eq!(index.len(), 0);
    }

    #[test]
    fn test_constraint_index_insert_lookup() {
        let index = ConstraintIndex::new(ConstraintId::new());
        let entity_id = Uuid::new_v4();
        let key = create_test_key("test_key");

        index.insert(key.clone(), entity_id, 1).unwrap();

        assert_eq!(index.lookup(&key), Some(entity_id));
        assert!(index.contains_key(&key));
        assert!(index.contains_entity(entity_id));
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn test_constraint_index_insert_duplicate_same_entity() {
        let index = ConstraintIndex::new(ConstraintId::new());
        let entity_id = Uuid::new_v4();
        let key = create_test_key("test_key");

        index.insert(key.clone(), entity_id, 1).unwrap();
        // Same entity, same key - should succeed
        let result = index.insert(key.clone(), entity_id, 2);

        assert!(result.is_ok());
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn test_constraint_index_insert_duplicate_different_entity() {
        let index = ConstraintIndex::new(ConstraintId::new());
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();
        let key = create_test_key("test_key");

        index.insert(key.clone(), entity1, 1).unwrap();
        // Different entity, same key - should fail
        let result = index.insert(key, entity2, 2);

        assert!(result.is_err());
        assert!(matches!(result, Err(ConstraintError::Violation(_))));
    }

    #[test]
    fn test_constraint_index_lookup_excluding() {
        let index = ConstraintIndex::new(ConstraintId::new());
        let entity_id = Uuid::new_v4();
        let other_entity = Uuid::new_v4();
        let key = create_test_key("test_key");

        index.insert(key.clone(), entity_id, 1).unwrap();

        // Excluding the owner should return None
        assert_eq!(index.lookup_excluding(&key, entity_id), None);
        // Excluding a different entity should return the owner
        assert_eq!(index.lookup_excluding(&key, other_entity), Some(entity_id));
    }

    #[test]
    fn test_constraint_index_remove() {
        let index = ConstraintIndex::new(ConstraintId::new());
        let entity_id = Uuid::new_v4();
        let key = create_test_key("test_key");

        index.insert(key.clone(), entity_id, 1).unwrap();
        assert!(index.remove(entity_id));

        assert_eq!(index.lookup(&key), None);
        assert!(!index.contains_entity(entity_id));
        assert!(index.is_empty());
    }

    #[test]
    fn test_constraint_index_remove_nonexistent() {
        let index = ConstraintIndex::new(ConstraintId::new());
        let entity_id = Uuid::new_v4();

        assert!(!index.remove(entity_id));
    }

    #[test]
    fn test_constraint_index_remove_by_key() {
        let index = ConstraintIndex::new(ConstraintId::new());
        let entity_id = Uuid::new_v4();
        let key = create_test_key("test_key");

        index.insert(key.clone(), entity_id, 1).unwrap();
        let removed = index.remove_by_key(&key);

        assert_eq!(removed, Some(entity_id));
        assert!(index.is_empty());
    }

    #[test]
    fn test_constraint_index_update() {
        let index = ConstraintIndex::new(ConstraintId::new());
        let entity_id = Uuid::new_v4();
        let key1 = create_test_key("key1");
        let key2 = create_test_key("key2");

        index.insert(key1.clone(), entity_id, 1).unwrap();
        index.update(entity_id, key2.clone(), 2).unwrap();

        assert_eq!(index.lookup(&key1), None);
        assert_eq!(index.lookup(&key2), Some(entity_id));
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn test_constraint_index_update_conflict() {
        let index = ConstraintIndex::new(ConstraintId::new());
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();
        let key1 = create_test_key("key1");
        let key2 = create_test_key("key2");

        index.insert(key1.clone(), entity1, 1).unwrap();
        index.insert(key2.clone(), entity2, 2).unwrap();

        // Try to update entity1 to use entity2's key
        let result = index.update(entity1, key2, 3);

        assert!(result.is_err());
    }

    #[test]
    fn test_constraint_index_get_key_for_entity() {
        let index = ConstraintIndex::new(ConstraintId::new());
        let entity_id = Uuid::new_v4();
        let key = create_test_key("test_key");

        index.insert(key.clone(), entity_id, 1).unwrap();

        let stored_key = index.get_key_for_entity(entity_id);
        assert_eq!(stored_key, Some(key.as_bytes().to_vec()));
    }

    #[test]
    fn test_constraint_index_get_entry() {
        let index = ConstraintIndex::new(ConstraintId::new());
        let entity_id = Uuid::new_v4();
        let key = create_test_key("test_key");

        index.insert(key.clone(), entity_id, 42).unwrap();

        let entry = index.get_entry(&key).unwrap();
        assert_eq!(entry.entity_id, entity_id);
        assert_eq!(entry.txn_id, 42);
    }

    #[test]
    fn test_constraint_index_clear() {
        let index = ConstraintIndex::new(ConstraintId::new());

        for i in 0..5 {
            let entity_id = Uuid::new_v4();
            let key = create_test_key(&format!("key_{}", i));
            index.insert(key, entity_id, i as u64).unwrap();
        }

        assert_eq!(index.len(), 5);
        index.clear();
        assert!(index.is_empty());
    }

    #[test]
    fn test_constraint_index_stats() {
        let index = ConstraintIndex::new(ConstraintId::new());
        let entity_id = Uuid::new_v4();
        let key = create_test_key("test_key");

        index.insert(key.clone(), entity_id, 1).unwrap();
        index.lookup(&key);
        index.lookup(&key);

        let stats = index.stats();
        assert_eq!(stats.entry_count, 1);
        assert_eq!(stats.insert_count, 1);
        assert_eq!(stats.lookup_count, 2);
        assert!(stats.memory_bytes > 0);
    }

    #[test]
    fn test_constraint_index_entity_ids() {
        let index = ConstraintIndex::new(ConstraintId::new());
        let mut expected_ids = Vec::new();

        for i in 0..3 {
            let entity_id = Uuid::new_v4();
            expected_ids.push(entity_id);
            let key = create_test_key(&format!("key_{}", i));
            index.insert(key, entity_id, i as u64).unwrap();
        }

        let stored_ids = index.entity_ids();
        assert_eq!(stored_ids.len(), 3);
        for id in expected_ids {
            assert!(stored_ids.contains(&id));
        }
    }

    #[test]
    fn test_constraint_index_manager_new() {
        let manager = ConstraintIndexManager::new();
        assert!(manager.is_empty());
    }

    #[test]
    fn test_constraint_index_manager_create_index() {
        let manager = ConstraintIndexManager::new();
        let constraint = UniqueConstraint::on_field("User", "email");

        let index = manager.create_index(&constraint);

        assert_eq!(index.constraint_id(), constraint.id);
        assert!(manager.get_index(constraint.id).is_some());
        assert!(manager.get_extractor(constraint.id).is_some());
        assert_eq!(manager.len(), 1);
    }

    #[test]
    fn test_constraint_index_manager_remove_index() {
        let manager = ConstraintIndexManager::new();
        let constraint = UniqueConstraint::on_field("User", "email");

        manager.create_index(&constraint);
        assert!(manager.remove_index(constraint.id));
        assert!(manager.is_empty());
        assert!(manager.get_index(constraint.id).is_none());
    }

    #[test]
    fn test_constraint_index_manager_check_all() {
        let manager = ConstraintIndexManager::new();
        let constraint = UniqueConstraint::on_field("User", "email");
        let index = manager.create_index(&constraint);

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        // Insert first entity
        let value1 = json!({"email": "test@example.com"});
        let extractor = manager.get_extractor(constraint.id).unwrap();
        let key1 = extractor.extract(&value1).unwrap();
        index.insert(key1, entity1, 1).unwrap();

        // Check with different entity, same value - should fail
        let results = manager.check_all("User", entity2, &value1, &[constraint.clone()]);
        assert_eq!(results.len(), 1);
        assert!(results[0].1.is_err());

        // Check with same entity, same value - should pass
        let results = manager.check_all("User", entity1, &value1, &[constraint]);
        assert_eq!(results.len(), 1);
        assert!(results[0].1.is_ok());
    }

    #[test]
    fn test_constraint_index_manager_insert_all() {
        let manager = ConstraintIndexManager::new();
        let constraint = UniqueConstraint::on_field("User", "email");
        manager.create_index(&constraint);

        let entity_id = Uuid::new_v4();
        let value = json!({"email": "test@example.com"});

        let results = manager.insert_all("User", entity_id, &value, 1, &[constraint.clone()]);

        assert_eq!(results.len(), 1);
        assert!(results[0].1.is_ok());

        // Verify insertion
        let index = manager.get_index(constraint.id).unwrap();
        assert!(index.contains_entity(entity_id));
    }

    #[test]
    fn test_constraint_index_manager_remove_all() {
        let manager = ConstraintIndexManager::new();
        let c1 = UniqueConstraint::on_field("User", "email");
        let c2 = UniqueConstraint::on_field("User", "name");

        let idx1 = manager.create_index(&c1);
        let idx2 = manager.create_index(&c2);

        let entity_id = Uuid::new_v4();
        idx1.insert(create_test_key("email"), entity_id, 1).unwrap();
        idx2.insert(create_test_key("name"), entity_id, 1).unwrap();

        let removed = manager.remove_all(entity_id);

        assert_eq!(removed, 2);
        assert!(!idx1.contains_entity(entity_id));
        assert!(!idx2.contains_entity(entity_id));
    }

    #[test]
    fn test_index_persistence_save_load() {
        let temp_dir = TempDir::new().unwrap();
        let persistence = IndexPersistence::new(temp_dir.path());

        let constraint_id = ConstraintId::new();
        let index = ConstraintIndex::new(constraint_id);

        // Add some entries
        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();
        index
            .insert(create_test_key("key1"), entity1, 1)
            .unwrap();
        index
            .insert(create_test_key("key2"), entity2, 2)
            .unwrap();

        // Save
        persistence.save(&index).unwrap();

        // Load
        let loaded = persistence.load(constraint_id).unwrap();

        assert_eq!(loaded.len(), 2);
        assert!(loaded.contains_entity(entity1));
        assert!(loaded.contains_entity(entity2));
    }

    #[test]
    fn test_index_persistence_exists() {
        let temp_dir = TempDir::new().unwrap();
        let persistence = IndexPersistence::new(temp_dir.path());

        let constraint_id = ConstraintId::new();
        let index = ConstraintIndex::new(constraint_id);

        assert!(!persistence.exists(constraint_id));

        persistence.save(&index).unwrap();

        assert!(persistence.exists(constraint_id));
    }

    #[test]
    fn test_index_persistence_delete() {
        let temp_dir = TempDir::new().unwrap();
        let persistence = IndexPersistence::new(temp_dir.path());

        let constraint_id = ConstraintId::new();
        let index = ConstraintIndex::new(constraint_id);

        persistence.save(&index).unwrap();
        assert!(persistence.exists(constraint_id));

        persistence.delete(constraint_id).unwrap();
        assert!(!persistence.exists(constraint_id));
    }

    #[test]
    fn test_index_persistence_list() {
        let temp_dir = TempDir::new().unwrap();
        let persistence = IndexPersistence::new(temp_dir.path());

        let id1 = ConstraintId::new();
        let id2 = ConstraintId::new();

        persistence.save(&ConstraintIndex::new(id1)).unwrap();
        persistence.save(&ConstraintIndex::new(id2)).unwrap();

        let ids = persistence.list().unwrap();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&id1));
        assert!(ids.contains(&id2));
    }

    #[test]
    fn test_index_persistence_load_nonexistent() {
        let temp_dir = TempDir::new().unwrap();
        let persistence = IndexPersistence::new(temp_dir.path());

        let result = persistence.load(ConstraintId::new());
        assert!(result.is_err());
    }

    #[test]
    fn test_concurrent_index_reads() {
        use std::sync::Arc;
        use std::thread;

        let index = Arc::new(ConstraintIndex::new(ConstraintId::new()));

        // Insert some data
        for i in 0..100 {
            let entity_id = Uuid::new_v4();
            let key = create_test_key(&format!("key_{}", i));
            index.insert(key, entity_id, i as u64).unwrap();
        }

        // Spawn readers
        let handles: Vec<_> = (0..10)
            .map(|_| {
                let index = Arc::clone(&index);
                thread::spawn(move || {
                    for i in 0..100 {
                        let key = create_test_key(&format!("key_{}", i));
                        let _ = index.lookup(&key);
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().unwrap();
        }

        let stats = index.stats();
        assert_eq!(stats.lookup_count, 1000);
    }

    #[test]
    fn test_insert_replaces_old_key() {
        let index = ConstraintIndex::new(ConstraintId::new());
        let entity_id = Uuid::new_v4();
        let key1 = create_test_key("key1");
        let key2 = create_test_key("key2");

        index.insert(key1.clone(), entity_id, 1).unwrap();
        index.insert(key2.clone(), entity_id, 2).unwrap();

        // Old key should be gone
        assert_eq!(index.lookup(&key1), None);
        // New key should exist
        assert_eq!(index.lookup(&key2), Some(entity_id));
        // Only one entry
        assert_eq!(index.len(), 1);
    }
}
