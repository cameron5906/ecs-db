//! Schema storage implementation for persistent schema management.
//!
//! This module provides the storage layer for schemas using the internal `_schemas`
//! column family. It supports efficient lookups by name and version while maintaining
//! complete version history.
//!
//! # Architecture
//!
//! Schemas are stored in the `_schemas` column family with the following key format:
//! - Schema records: `{name}:{major}.{minor}.{patch}` -> SchemaRecord
//! - Latest version index: `_index` -> LatestVersionIndex
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_schema::storage::{SchemaStorage, LsmSchemaStorage, SchemaKey, SchemaRecord};
//! use ecsdb_schema::{ComponentSchema, SchemaVersion};
//!
//! async fn example<S: StorageEngine>(engine: Arc<S>) {
//!     let storage = LsmSchemaStorage::new(engine);
//!     storage.initialize().await?;
//!
//!     let schema = ComponentSchema::new("Position", json!({
//!         "type": "object",
//!         "properties": { "x": { "type": "number" } }
//!     }));
//!
//!     let key = SchemaKey::from_schema(&schema);
//!     let record = SchemaRecord::new(schema);
//!     storage.put(key, record).await?;
//! }
//! ```

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::component::{ComponentSchema, SchemaVersion};
use crate::error::SchemaError;
use ecsdb_storage::engine::{ScanIterator, ScanOptions, StorageEngine, WriteBatch};

/// The column family name for schema storage.
pub const SCHEMA_CF: &str = "_schemas";

/// The key used to store the latest version index.
const INDEX_KEY: &[u8] = b"_index";

/// Key format for schema storage.
///
/// Keys are encoded as `{name}:{version}` where version is in semver format.
/// This allows efficient prefix scanning for all versions of a schema.
///
/// # Example
///
/// ```
/// use ecsdb_schema::{SchemaKey, SchemaVersion};
///
/// let key = SchemaKey::new("Position", SchemaVersion::new(1, 2, 3));
/// assert_eq!(key.encode(), b"Position:1.2.3");
///
/// let decoded = SchemaKey::decode(b"Position:1.2.3").unwrap();
/// assert_eq!(decoded.name, "Position");
/// assert_eq!(decoded.version, SchemaVersion::new(1, 2, 3));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SchemaKey {
    /// Component name.
    pub name: String,
    /// Schema version.
    pub version: SchemaVersion,
}

impl SchemaKey {
    /// Creates a new schema key.
    pub fn new(name: impl Into<String>, version: SchemaVersion) -> Self {
        Self {
            name: name.into(),
            version,
        }
    }

    /// Creates a schema key from a ComponentSchema.
    pub fn from_schema(schema: &ComponentSchema) -> Self {
        Self {
            name: schema.name.clone(),
            version: schema.version.clone(),
        }
    }

    /// Encodes the key for storage.
    ///
    /// Format: `{name}:{major}.{minor}.{patch}`
    pub fn encode(&self) -> Vec<u8> {
        format!("{}:{}", self.name, self.version).into_bytes()
    }

    /// Decodes a key from storage bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, SchemaError> {
        let s = std::str::from_utf8(bytes)
            .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;

        let colon_pos = s
            .rfind(':')
            .ok_or_else(|| SchemaError::InvalidSchema("Invalid schema key format".to_string()))?;

        let name = &s[..colon_pos];
        let version_str = &s[colon_pos + 1..];

        if name.is_empty() {
            return Err(SchemaError::InvalidSchema(
                "Empty schema name in key".to_string(),
            ));
        }

        let version: SchemaVersion = version_str.parse()?;

        Ok(Self {
            name: name.to_string(),
            version,
        })
    }

    /// Creates a prefix for scanning all versions of a schema.
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_schema::SchemaKey;
    ///
    /// let prefix = SchemaKey::prefix("Position");
    /// assert_eq!(prefix, b"Position:");
    /// ```
    pub fn prefix(name: &str) -> Vec<u8> {
        format!("{}:", name).into_bytes()
    }

    /// Creates a prefix for scanning all schemas.
    ///
    /// Note: This returns an empty prefix since we're using a dedicated
    /// column family. The prefix scan will return all schema keys but
    /// not the index key (which starts with `_`).
    pub fn all_prefix() -> Vec<u8> {
        Vec::new()
    }
}

/// Stored schema record with metadata.
///
/// This wraps a `ComponentSchema` with additional storage metadata
/// including the storage timestamp and integrity checksum.
///
/// # Serialization
///
/// Records are serialized using bincode for efficient binary storage.
/// The checksum covers the schema content and is verified on read.
///
/// # Example
///
/// ```
/// use ecsdb_schema::{SchemaRecord, ComponentSchema};
/// use serde_json::json;
///
/// let schema = ComponentSchema::new("Health", json!({
///     "type": "object",
///     "properties": { "hp": { "type": "integer" } }
/// }));
///
/// let record = SchemaRecord::new(schema);
/// assert!(record.verify_checksum());
///
/// let bytes = record.encode().unwrap();
/// let restored = SchemaRecord::decode(&bytes).unwrap();
/// assert!(restored.verify_checksum());
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaRecord {
    /// The schema itself.
    pub schema: ComponentSchema,
    /// Timestamp when the schema was stored.
    pub stored_at: DateTime<Utc>,
    /// CRC32 checksum for integrity verification.
    pub checksum: u32,
}

impl SchemaRecord {
    /// Creates a new schema record with computed checksum.
    pub fn new(schema: ComponentSchema) -> Self {
        let checksum = Self::compute_checksum(&schema);
        Self {
            schema,
            stored_at: Utc::now(),
            checksum,
        }
    }

    /// Creates a schema record with a specific timestamp (for testing).
    #[cfg(test)]
    pub fn with_timestamp(schema: ComponentSchema, stored_at: DateTime<Utc>) -> Self {
        let checksum = Self::compute_checksum(&schema);
        Self {
            schema,
            stored_at,
            checksum,
        }
    }

    /// Computes the CRC32 checksum for a schema.
    fn compute_checksum(schema: &ComponentSchema) -> u32 {
        let bytes = schema.to_bytes().unwrap_or_default();
        crc32fast::hash(&bytes)
    }

    /// Verifies that the stored checksum matches the schema content.
    pub fn verify_checksum(&self) -> bool {
        self.checksum == Self::compute_checksum(&self.schema)
    }

    /// Encodes the record for storage using JSON.
    ///
    /// Note: We use JSON instead of bincode because ComponentSchema contains
    /// serde_json::Value which doesn't support bincode's deserialize_any.
    pub fn encode(&self) -> Result<Vec<u8>, SchemaError> {
        serde_json::to_vec(self).map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }

    /// Decodes a record from storage bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, SchemaError> {
        serde_json::from_slice(bytes).map_err(|e| SchemaError::DeserializationFailed(e.to_string()))
    }
}

/// Index tracking the latest version of each schema.
///
/// This is stored separately from schema records to enable O(1) lookups
/// of the latest version without scanning all versions.
///
/// # Example
///
/// ```
/// use ecsdb_schema::{LatestVersionIndex, SchemaVersion};
///
/// let mut index = LatestVersionIndex::new();
///
/// // First version
/// index.update("Position", SchemaVersion::new(1, 0, 0));
/// assert_eq!(index.get("Position"), Some(&SchemaVersion::new(1, 0, 0)));
///
/// // Higher version updates
/// index.update("Position", SchemaVersion::new(1, 1, 0));
/// assert_eq!(index.get("Position"), Some(&SchemaVersion::new(1, 1, 0)));
///
/// // Lower version doesn't update
/// index.update("Position", SchemaVersion::new(1, 0, 5));
/// assert_eq!(index.get("Position"), Some(&SchemaVersion::new(1, 1, 0)));
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LatestVersionIndex {
    /// Map of component name to latest version.
    versions: HashMap<String, SchemaVersion>,
}

impl LatestVersionIndex {
    /// Creates a new empty index.
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates the latest version for a component if the new version is higher.
    ///
    /// Returns `true` if the index was updated.
    pub fn update(&mut self, name: &str, version: SchemaVersion) -> bool {
        let should_update = self
            .versions
            .get(name)
            .map(|v| version > *v)
            .unwrap_or(true);

        if should_update {
            self.versions.insert(name.to_string(), version);
        }

        should_update
    }

    /// Gets the latest version for a component.
    pub fn get(&self, name: &str) -> Option<&SchemaVersion> {
        self.versions.get(name)
    }

    /// Removes a component from the index.
    pub fn remove(&mut self, name: &str) -> Option<SchemaVersion> {
        self.versions.remove(name)
    }

    /// Lists all components and their latest versions.
    pub fn list(&self) -> impl Iterator<Item = (&String, &SchemaVersion)> {
        self.versions.iter()
    }

    /// Returns the number of components in the index.
    pub fn len(&self) -> usize {
        self.versions.len()
    }

    /// Returns true if the index is empty.
    pub fn is_empty(&self) -> bool {
        self.versions.is_empty()
    }

    /// Encodes the index for storage.
    pub fn encode(&self) -> Result<Vec<u8>, SchemaError> {
        bincode::serialize(self).map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }

    /// Decodes an index from storage bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, SchemaError> {
        bincode::deserialize(bytes).map_err(|e| SchemaError::DeserializationFailed(e.to_string()))
    }
}

/// Low-level storage operations for schemas.
///
/// This trait abstracts the persistence layer for schemas, allowing
/// different implementations (e.g., in-memory for testing, LSM-based
/// for production).
#[async_trait]
pub trait SchemaStorage: Send + Sync {
    /// Stores a schema record.
    ///
    /// This also updates the latest version index if the new version
    /// is higher than the current latest.
    async fn put(&self, key: SchemaKey, record: SchemaRecord) -> Result<(), SchemaError>;

    /// Retrieves a schema record by key.
    ///
    /// Returns `None` if the schema doesn't exist.
    /// Returns an error if the checksum verification fails.
    async fn get(&self, key: &SchemaKey) -> Result<Option<SchemaRecord>, SchemaError>;

    /// Deletes a schema record.
    ///
    /// Note: This is for internal use only. Normally schemas should
    /// not be deleted to preserve history.
    async fn delete(&self, key: &SchemaKey) -> Result<(), SchemaError>;

    /// Scans all versions of a schema.
    ///
    /// Returns records sorted by version (ascending).
    async fn scan_versions(&self, name: &str) -> Result<Vec<SchemaRecord>, SchemaError>;

    /// Scans all schemas.
    ///
    /// Returns all schema records in the storage.
    async fn scan_all(&self) -> Result<Vec<SchemaRecord>, SchemaError>;

    /// Gets the latest version index.
    async fn get_latest_index(&self) -> Result<LatestVersionIndex, SchemaError>;

    /// Updates the latest version index.
    async fn put_latest_index(&self, index: LatestVersionIndex) -> Result<(), SchemaError>;

    /// Flushes pending writes to disk.
    async fn flush(&self) -> Result<(), SchemaError>;
}

/// Storage implementation using the LSM storage engine.
///
/// This implementation stores schemas in the `_schemas` column family
/// with efficient prefix scanning for version history lookups.
///
/// # Column Family
///
/// All data is stored in the `_schemas` column family:
/// - Schema records: `{name}:{version}` -> bincode-encoded SchemaRecord
/// - Latest index: `_index` -> bincode-encoded LatestVersionIndex
///
/// # Thread Safety
///
/// This implementation is thread-safe and can be shared across tasks.
pub struct LsmSchemaStorage<S: StorageEngine> {
    /// Reference to the storage engine.
    engine: Arc<S>,
}

impl<S: StorageEngine> LsmSchemaStorage<S> {
    /// Creates a new LSM schema storage.
    pub fn new(engine: Arc<S>) -> Self {
        Self { engine }
    }

    /// Initializes schema storage, creating the column family if needed.
    ///
    /// This should be called once at startup before any other operations.
    pub async fn initialize(&self) -> Result<(), SchemaError> {
        // Create column family if it doesn't exist
        if !self
            .engine
            .column_family_exists(SCHEMA_CF)
            .await
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))?
        {
            self.engine
                .create_column_family(SCHEMA_CF)
                .await
                .map_err(|e| SchemaError::SerializationFailed(e.to_string()))?;
        }

        // Initialize latest version index if it doesn't exist
        if self.get_latest_index().await.is_err() {
            self.put_latest_index(LatestVersionIndex::new()).await?;
        }

        Ok(())
    }

    /// Rebuilds the latest version index from stored schemas.
    ///
    /// This can be used for recovery if the index becomes corrupted.
    pub async fn rebuild_index(&self) -> Result<LatestVersionIndex, SchemaError> {
        let records = self.scan_all().await?;
        let mut index = LatestVersionIndex::new();

        for record in records {
            index.update(&record.schema.name, record.schema.version.clone());
        }

        self.put_latest_index(index.clone()).await?;
        Ok(index)
    }
}

#[async_trait]
impl<S: StorageEngine> SchemaStorage for LsmSchemaStorage<S> {
    async fn put(&self, key: SchemaKey, record: SchemaRecord) -> Result<(), SchemaError> {
        let key_bytes = key.encode();
        let value_bytes = record.encode()?;

        // Write schema record
        self.engine
            .put(SCHEMA_CF, &key_bytes, &value_bytes)
            .await
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))?;

        // Update latest version index
        let mut index = self.get_latest_index().await.unwrap_or_default();
        if index.update(&key.name, key.version) {
            self.put_latest_index(index).await?;
        }

        Ok(())
    }

    async fn get(&self, key: &SchemaKey) -> Result<Option<SchemaRecord>, SchemaError> {
        let key_bytes = key.encode();

        match self.engine.get(SCHEMA_CF, &key_bytes).await {
            Ok(Some(bytes)) => {
                let record = SchemaRecord::decode(&bytes)?;
                if !record.verify_checksum() {
                    return Err(SchemaError::InvalidSchema(
                        "Checksum mismatch - data may be corrupted".to_string(),
                    ));
                }
                Ok(Some(record))
            }
            Ok(None) => Ok(None),
            Err(e) => Err(SchemaError::DeserializationFailed(e.to_string())),
        }
    }

    async fn delete(&self, key: &SchemaKey) -> Result<(), SchemaError> {
        let key_bytes = key.encode();
        self.engine
            .delete(SCHEMA_CF, &key_bytes)
            .await
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }

    async fn scan_versions(&self, name: &str) -> Result<Vec<SchemaRecord>, SchemaError> {
        let prefix = SchemaKey::prefix(name);

        let mut iter = self
            .engine
            .scan_prefix(SCHEMA_CF, &prefix, ScanOptions::new())
            .await
            .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;

        let mut records = Vec::new();
        while let Some(result) = iter.next() {
            let (_, value) = result.map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;
            let record = SchemaRecord::decode(&value)?;
            if record.verify_checksum() {
                records.push(record);
            }
        }

        // Sort by version
        records.sort_by(|a, b| a.schema.version.cmp(&b.schema.version));

        Ok(records)
    }

    async fn scan_all(&self) -> Result<Vec<SchemaRecord>, SchemaError> {
        // Scan with empty prefix gets all keys
        let mut iter = self
            .engine
            .scan_prefix(SCHEMA_CF, &[], ScanOptions::new())
            .await
            .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;

        let mut records = Vec::new();
        while let Some(result) = iter.next() {
            let (key, value) =
                result.map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;

            // Skip the index key
            if key == INDEX_KEY {
                continue;
            }

            let record = SchemaRecord::decode(&value)?;
            if record.verify_checksum() {
                records.push(record);
            }
        }

        Ok(records)
    }

    async fn get_latest_index(&self) -> Result<LatestVersionIndex, SchemaError> {
        match self.engine.get(SCHEMA_CF, INDEX_KEY).await {
            Ok(Some(bytes)) => LatestVersionIndex::decode(&bytes),
            Ok(None) => Ok(LatestVersionIndex::new()),
            Err(e) => Err(SchemaError::DeserializationFailed(e.to_string())),
        }
    }

    async fn put_latest_index(&self, index: LatestVersionIndex) -> Result<(), SchemaError> {
        let bytes = index.encode()?;
        self.engine
            .put(SCHEMA_CF, INDEX_KEY, &bytes)
            .await
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }

    async fn flush(&self) -> Result<(), SchemaError> {
        self.engine
            .flush()
            .await
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }
}

/// Batch operations for schema storage.
///
/// This extension trait provides batch write capabilities for
/// registering multiple schemas atomically.
#[async_trait]
pub trait SchemaStorageBatch: SchemaStorage {
    /// Stores multiple schema records atomically.
    async fn put_batch(&self, entries: Vec<(SchemaKey, SchemaRecord)>) -> Result<(), SchemaError>;
}

#[async_trait]
impl<S: StorageEngine> SchemaStorageBatch for LsmSchemaStorage<S> {
    async fn put_batch(&self, entries: Vec<(SchemaKey, SchemaRecord)>) -> Result<(), SchemaError> {
        if entries.is_empty() {
            return Ok(());
        }

        let mut batch = WriteBatch::with_capacity(entries.len() + 1);
        let mut index = self.get_latest_index().await.unwrap_or_default();

        for (key, record) in &entries {
            let key_bytes = key.encode();
            let value_bytes = record.encode()?;
            batch.put(SCHEMA_CF, key_bytes, value_bytes);
            index.update(&key.name, key.version.clone());
        }

        // Include index update in batch
        let index_bytes = index.encode()?;
        batch.put(SCHEMA_CF, INDEX_KEY.to_vec(), index_bytes);

        self.engine
            .write_batch(batch)
            .await
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // ==================== SchemaKey Tests ====================

    #[test]
    fn test_schema_key_new() {
        let key = SchemaKey::new("Position", SchemaVersion::new(1, 2, 3));
        assert_eq!(key.name, "Position");
        assert_eq!(key.version, SchemaVersion::new(1, 2, 3));
    }

    #[test]
    fn test_schema_key_from_schema() {
        let schema = ComponentSchema::new(
            "Velocity",
            json!({
                "type": "object",
                "properties": { "dx": { "type": "number" } }
            }),
        );
        let key = SchemaKey::from_schema(&schema);
        assert_eq!(key.name, "Velocity");
        assert_eq!(key.version, SchemaVersion::initial());
    }

    #[test]
    fn test_schema_key_encode() {
        let key = SchemaKey::new("Position", SchemaVersion::new(1, 2, 3));
        assert_eq!(key.encode(), b"Position:1.2.3");
    }

    #[test]
    fn test_schema_key_encode_with_special_chars() {
        let key = SchemaKey::new("My_Component", SchemaVersion::new(10, 20, 30));
        assert_eq!(key.encode(), b"My_Component:10.20.30");
    }

    #[test]
    fn test_schema_key_decode() {
        let decoded = SchemaKey::decode(b"Position:1.2.3").unwrap();
        assert_eq!(decoded.name, "Position");
        assert_eq!(decoded.version, SchemaVersion::new(1, 2, 3));
    }

    #[test]
    fn test_schema_key_decode_with_colon_in_name() {
        // Component names shouldn't have colons, but let's handle edge cases
        // The rfind(':') approach handles this by finding the last colon
        let decoded = SchemaKey::decode(b"My:Component:1.2.3").unwrap();
        assert_eq!(decoded.name, "My:Component");
        assert_eq!(decoded.version, SchemaVersion::new(1, 2, 3));
    }

    #[test]
    fn test_schema_key_decode_invalid_format() {
        let result = SchemaKey::decode(b"NoVersion");
        assert!(result.is_err());
    }

    #[test]
    fn test_schema_key_decode_empty_name() {
        let result = SchemaKey::decode(b":1.2.3");
        assert!(result.is_err());
    }

    #[test]
    fn test_schema_key_decode_invalid_version() {
        let result = SchemaKey::decode(b"Position:invalid");
        assert!(result.is_err());
    }

    #[test]
    fn test_schema_key_roundtrip() {
        let original = SchemaKey::new("TestComponent", SchemaVersion::new(5, 10, 15));
        let encoded = original.encode();
        let decoded = SchemaKey::decode(&encoded).unwrap();
        assert_eq!(original, decoded);
    }

    #[test]
    fn test_schema_key_prefix() {
        let prefix = SchemaKey::prefix("Position");
        assert_eq!(prefix, b"Position:");
    }

    #[test]
    fn test_schema_key_all_prefix() {
        let prefix = SchemaKey::all_prefix();
        assert!(prefix.is_empty());
    }

    #[test]
    fn test_schema_key_equality() {
        let key1 = SchemaKey::new("Position", SchemaVersion::new(1, 0, 0));
        let key2 = SchemaKey::new("Position", SchemaVersion::new(1, 0, 0));
        let key3 = SchemaKey::new("Position", SchemaVersion::new(1, 0, 1));
        assert_eq!(key1, key2);
        assert_ne!(key1, key3);
    }

    #[test]
    fn test_schema_key_hash() {
        use std::collections::HashSet;
        let mut set = HashSet::new();
        set.insert(SchemaKey::new("Position", SchemaVersion::new(1, 0, 0)));
        set.insert(SchemaKey::new("Position", SchemaVersion::new(1, 0, 0)));
        set.insert(SchemaKey::new("Velocity", SchemaVersion::new(1, 0, 0)));
        assert_eq!(set.len(), 2);
    }

    // ==================== SchemaRecord Tests ====================

    #[test]
    fn test_schema_record_new() {
        let schema = ComponentSchema::new(
            "Health",
            json!({
                "type": "object",
                "properties": { "hp": { "type": "integer" } }
            }),
        );
        let record = SchemaRecord::new(schema.clone());

        assert_eq!(record.schema.name, "Health");
        assert!(record.checksum > 0);
        assert!(record.verify_checksum());
    }

    #[test]
    fn test_schema_record_checksum_verification() {
        let schema = ComponentSchema::new("Test", json!({"type": "object"}));
        let record = SchemaRecord::new(schema);

        assert!(record.verify_checksum());
    }

    #[test]
    fn test_schema_record_checksum_detects_corruption() {
        let schema = ComponentSchema::new("Test", json!({"type": "object"}));
        let mut record = SchemaRecord::new(schema);

        // Corrupt the checksum
        record.checksum = record.checksum.wrapping_add(1);

        assert!(!record.verify_checksum());
    }

    #[test]
    fn test_schema_record_encode_decode() {
        let schema = ComponentSchema::new(
            "Position",
            json!({
                "type": "object",
                "properties": {
                    "x": { "type": "number" },
                    "y": { "type": "number" }
                },
                "required": ["x", "y"]
            }),
        )
        .with_description("2D position");

        let original = SchemaRecord::new(schema);
        let encoded = original.encode().unwrap();
        let decoded = SchemaRecord::decode(&encoded).unwrap();

        assert_eq!(original.schema.name, decoded.schema.name);
        assert_eq!(original.schema.version, decoded.schema.version);
        assert_eq!(original.checksum, decoded.checksum);
        assert!(decoded.verify_checksum());
    }

    #[test]
    fn test_schema_record_decode_invalid() {
        let result = SchemaRecord::decode(&[0, 1, 2, 3]);
        assert!(result.is_err());
    }

    // ==================== LatestVersionIndex Tests ====================

    #[test]
    fn test_latest_version_index_new() {
        let index = LatestVersionIndex::new();
        assert!(index.is_empty());
        assert_eq!(index.len(), 0);
    }

    #[test]
    fn test_latest_version_index_update_new_component() {
        let mut index = LatestVersionIndex::new();
        let updated = index.update("Position", SchemaVersion::new(1, 0, 0));

        assert!(updated);
        assert_eq!(index.get("Position"), Some(&SchemaVersion::new(1, 0, 0)));
    }

    #[test]
    fn test_latest_version_index_update_higher_version() {
        let mut index = LatestVersionIndex::new();
        index.update("Position", SchemaVersion::new(1, 0, 0));
        let updated = index.update("Position", SchemaVersion::new(1, 1, 0));

        assert!(updated);
        assert_eq!(index.get("Position"), Some(&SchemaVersion::new(1, 1, 0)));
    }

    #[test]
    fn test_latest_version_index_no_update_lower_version() {
        let mut index = LatestVersionIndex::new();
        index.update("Position", SchemaVersion::new(2, 0, 0));
        let updated = index.update("Position", SchemaVersion::new(1, 5, 0));

        assert!(!updated);
        assert_eq!(index.get("Position"), Some(&SchemaVersion::new(2, 0, 0)));
    }

    #[test]
    fn test_latest_version_index_no_update_same_version() {
        let mut index = LatestVersionIndex::new();
        index.update("Position", SchemaVersion::new(1, 0, 0));
        let updated = index.update("Position", SchemaVersion::new(1, 0, 0));

        assert!(!updated);
    }

    #[test]
    fn test_latest_version_index_get_missing() {
        let index = LatestVersionIndex::new();
        assert_eq!(index.get("NonExistent"), None);
    }

    #[test]
    fn test_latest_version_index_remove() {
        let mut index = LatestVersionIndex::new();
        index.update("Position", SchemaVersion::new(1, 0, 0));

        let removed = index.remove("Position");
        assert_eq!(removed, Some(SchemaVersion::new(1, 0, 0)));
        assert_eq!(index.get("Position"), None);
    }

    #[test]
    fn test_latest_version_index_remove_missing() {
        let mut index = LatestVersionIndex::new();
        let removed = index.remove("NonExistent");
        assert_eq!(removed, None);
    }

    #[test]
    fn test_latest_version_index_list() {
        let mut index = LatestVersionIndex::new();
        index.update("Position", SchemaVersion::new(1, 0, 0));
        index.update("Velocity", SchemaVersion::new(2, 0, 0));
        index.update("Health", SchemaVersion::new(3, 0, 0));

        let list: Vec<_> = index.list().collect();
        assert_eq!(list.len(), 3);
    }

    #[test]
    fn test_latest_version_index_len() {
        let mut index = LatestVersionIndex::new();
        assert_eq!(index.len(), 0);

        index.update("A", SchemaVersion::new(1, 0, 0));
        assert_eq!(index.len(), 1);

        index.update("B", SchemaVersion::new(1, 0, 0));
        assert_eq!(index.len(), 2);

        // Same component, different version - should not increase len
        index.update("A", SchemaVersion::new(2, 0, 0));
        assert_eq!(index.len(), 2);
    }

    #[test]
    fn test_latest_version_index_encode_decode() {
        let mut original = LatestVersionIndex::new();
        original.update("Position", SchemaVersion::new(1, 2, 3));
        original.update("Velocity", SchemaVersion::new(4, 5, 6));

        let encoded = original.encode().unwrap();
        let decoded = LatestVersionIndex::decode(&encoded).unwrap();

        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded.get("Position"), Some(&SchemaVersion::new(1, 2, 3)));
        assert_eq!(decoded.get("Velocity"), Some(&SchemaVersion::new(4, 5, 6)));
    }

    #[test]
    fn test_latest_version_index_decode_invalid() {
        let result = LatestVersionIndex::decode(&[0, 1, 2, 3]);
        assert!(result.is_err());
    }

    #[test]
    fn test_latest_version_index_default() {
        let index: LatestVersionIndex = Default::default();
        assert!(index.is_empty());
    }

    // ==================== Integration with ComponentSchema ====================

    #[test]
    fn test_full_schema_key_record_flow() {
        let schema = ComponentSchema::new(
            "Player",
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "score": { "type": "integer" }
                }
            }),
        )
        .with_description("Player data");

        // Create key from schema
        let key = SchemaKey::from_schema(&schema);
        assert_eq!(key.name, "Player");

        // Create record
        let record = SchemaRecord::new(schema);
        assert!(record.verify_checksum());

        // Encode/decode
        let encoded = record.encode().unwrap();
        let decoded = SchemaRecord::decode(&encoded).unwrap();
        assert!(decoded.verify_checksum());
        assert_eq!(decoded.schema.name, "Player");
    }

    #[test]
    fn test_versioned_schema_keys() {
        let v1 = SchemaKey::new("Position", SchemaVersion::new(1, 0, 0));
        let v2 = SchemaKey::new("Position", SchemaVersion::new(1, 1, 0));
        let v3 = SchemaKey::new("Position", SchemaVersion::new(2, 0, 0));

        // All start with same prefix
        let prefix = SchemaKey::prefix("Position");
        assert!(v1.encode().starts_with(&prefix));
        assert!(v2.encode().starts_with(&prefix));
        assert!(v3.encode().starts_with(&prefix));

        // But are distinct keys
        assert_ne!(v1.encode(), v2.encode());
        assert_ne!(v2.encode(), v3.encode());
    }
}
