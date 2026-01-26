# TICKET-07-003: Schema Storage (_schemas table)

## Metadata
- **Sprint:** 07
- **Priority:** P0
- **Complexity:** L
- **Depends On:** TICKET-07-001, TICKET-06-001
- **Blocks:** TICKET-07-008

## Description
Implement persistent storage for schemas using an internal `_schemas` table. This provides durable schema storage that survives restarts and allows schema history to be preserved. The storage layer must support efficient lookups by name and version while maintaining the complete version history for each component.

## Acceptance Criteria
- [ ] Internal `_schemas` table created on initialization
- [ ] Schemas serialized to efficient binary format
- [ ] Primary key on (name, version)
- [ ] Secondary index on name for latest version lookups
- [ ] Version history preserved (no deletions)
- [ ] Atomic writes for schema registration
- [ ] Recovery from WAL on startup

## Technical Details

### Data Structures
```rust
use crate::component::{ComponentSchema, SchemaId, SchemaVersion, SchemaError};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Key format for schema storage
/// Format: "_schema:{name}:{version}"
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SchemaKey {
    pub name: String,
    pub version: SchemaVersion,
}

impl SchemaKey {
    pub fn new(name: impl Into<String>, version: SchemaVersion) -> Self {
        Self {
            name: name.into(),
            version,
        }
    }

    pub fn from_schema(schema: &ComponentSchema) -> Self {
        Self {
            name: schema.name.clone(),
            version: schema.version.clone(),
        }
    }

    /// Encode key for storage
    pub fn encode(&self) -> Vec<u8> {
        format!("_schema:{}:{}", self.name, self.version).into_bytes()
    }

    /// Decode key from storage
    pub fn decode(bytes: &[u8]) -> Result<Self, SchemaError> {
        let s = std::str::from_utf8(bytes)
            .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;

        let parts: Vec<&str> = s.splitn(3, ':').collect();
        if parts.len() != 3 || parts[0] != "_schema" {
            return Err(SchemaError::InvalidSchema("Invalid schema key format".to_string()));
        }

        let version: SchemaVersion = parts[2].parse()?;

        Ok(Self {
            name: parts[1].to_string(),
            version,
        })
    }

    /// Create a prefix key for scanning all versions of a schema
    pub fn prefix(name: &str) -> Vec<u8> {
        format!("_schema:{}:", name).into_bytes()
    }

    /// Create a prefix for scanning all schemas
    pub fn all_prefix() -> Vec<u8> {
        b"_schema:".to_vec()
    }
}

/// Stored schema record with metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaRecord {
    /// The schema itself
    pub schema: ComponentSchema,
    /// Storage timestamp (may differ from schema.created_at)
    pub stored_at: DateTime<Utc>,
    /// Checksum for integrity verification
    pub checksum: u32,
}

impl SchemaRecord {
    pub fn new(schema: ComponentSchema) -> Self {
        let checksum = Self::compute_checksum(&schema);
        Self {
            schema,
            stored_at: Utc::now(),
            checksum,
        }
    }

    fn compute_checksum(schema: &ComponentSchema) -> u32 {
        let bytes = schema.to_bytes().unwrap_or_default();
        crc32fast::hash(&bytes)
    }

    pub fn verify_checksum(&self) -> bool {
        self.checksum == Self::compute_checksum(&self.schema)
    }

    pub fn encode(&self) -> Result<Vec<u8>, SchemaError> {
        bincode::serialize(self)
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, SchemaError> {
        bincode::deserialize(bytes)
            .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))
    }
}

/// Index entry for tracking latest version
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LatestVersionIndex {
    /// Map of component name to latest version
    versions: std::collections::HashMap<String, SchemaVersion>,
}

impl LatestVersionIndex {
    pub fn new() -> Self {
        Self {
            versions: std::collections::HashMap::new(),
        }
    }

    pub fn update(&mut self, name: &str, version: SchemaVersion) {
        let should_update = self.versions
            .get(name)
            .map(|v| version > *v)
            .unwrap_or(true);

        if should_update {
            self.versions.insert(name.to_string(), version);
        }
    }

    pub fn get(&self, name: &str) -> Option<&SchemaVersion> {
        self.versions.get(name)
    }

    pub fn list(&self) -> Vec<(&String, &SchemaVersion)> {
        self.versions.iter().collect()
    }

    pub fn encode(&self) -> Result<Vec<u8>, SchemaError> {
        bincode::serialize(self)
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, SchemaError> {
        bincode::deserialize(bytes)
            .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))
    }
}
```

### Interfaces/Traits
```rust
use async_trait::async_trait;

/// Low-level storage operations for schemas
#[async_trait]
pub trait SchemaStorage: Send + Sync {
    /// Store a schema record
    async fn put(&self, key: SchemaKey, record: SchemaRecord) -> Result<(), SchemaError>;

    /// Retrieve a schema record by key
    async fn get(&self, key: &SchemaKey) -> Result<Option<SchemaRecord>, SchemaError>;

    /// Delete a schema record (for internal use only)
    async fn delete(&self, key: &SchemaKey) -> Result<(), SchemaError>;

    /// Scan all versions of a schema
    async fn scan_versions(&self, name: &str) -> Result<Vec<SchemaRecord>, SchemaError>;

    /// Scan all schemas
    async fn scan_all(&self) -> Result<Vec<SchemaRecord>, SchemaError>;

    /// Get the latest version index
    async fn get_latest_index(&self) -> Result<LatestVersionIndex, SchemaError>;

    /// Update the latest version index
    async fn put_latest_index(&self, index: LatestVersionIndex) -> Result<(), SchemaError>;

    /// Flush pending writes to disk
    async fn flush(&self) -> Result<(), SchemaError>;
}

/// Storage implementation using the LSM engine
pub struct LsmSchemaStorage {
    /// Reference to the storage engine
    engine: Arc<dyn StorageEngine>,
    /// Latest version index key
    index_key: Vec<u8>,
}

impl LsmSchemaStorage {
    pub fn new(engine: Arc<dyn StorageEngine>) -> Self {
        Self {
            engine,
            index_key: b"_schema_index".to_vec(),
        }
    }

    /// Initialize schema storage, creating internal structures if needed
    pub async fn initialize(&self) -> Result<(), SchemaError> {
        if self.get_latest_index().await.is_err() {
            self.put_latest_index(LatestVersionIndex::new()).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl SchemaStorage for LsmSchemaStorage {
    async fn put(&self, key: SchemaKey, record: SchemaRecord) -> Result<(), SchemaError> {
        let key_bytes = key.encode();
        let value_bytes = record.encode()?;

        self.engine.put(&key_bytes, &value_bytes)
            .await
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))?;

        let mut index = self.get_latest_index().await?;
        index.update(&key.name, key.version);
        self.put_latest_index(index).await?;

        Ok(())
    }

    async fn get(&self, key: &SchemaKey) -> Result<Option<SchemaRecord>, SchemaError> {
        let key_bytes = key.encode();

        match self.engine.get(&key_bytes).await {
            Ok(Some(bytes)) => {
                let record = SchemaRecord::decode(&bytes)?;
                if !record.verify_checksum() {
                    return Err(SchemaError::InvalidSchema("Checksum mismatch".to_string()));
                }
                Ok(Some(record))
            }
            Ok(None) => Ok(None),
            Err(e) => Err(SchemaError::DeserializationFailed(e.to_string())),
        }
    }

    async fn delete(&self, key: &SchemaKey) -> Result<(), SchemaError> {
        let key_bytes = key.encode();
        self.engine.delete(&key_bytes)
            .await
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }

    async fn scan_versions(&self, name: &str) -> Result<Vec<SchemaRecord>, SchemaError> {
        let prefix = SchemaKey::prefix(name);
        let entries = self.engine.scan_prefix(&prefix)
            .await
            .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;

        entries.into_iter()
            .map(|(_, v)| SchemaRecord::decode(&v))
            .collect()
    }

    async fn scan_all(&self) -> Result<Vec<SchemaRecord>, SchemaError> {
        let prefix = SchemaKey::all_prefix();
        let entries = self.engine.scan_prefix(&prefix)
            .await
            .map_err(|e| SchemaError::DeserializationFailed(e.to_string()))?;

        entries.into_iter()
            .map(|(_, v)| SchemaRecord::decode(&v))
            .collect()
    }

    async fn get_latest_index(&self) -> Result<LatestVersionIndex, SchemaError> {
        match self.engine.get(&self.index_key).await {
            Ok(Some(bytes)) => LatestVersionIndex::decode(&bytes),
            Ok(None) => Ok(LatestVersionIndex::new()),
            Err(e) => Err(SchemaError::DeserializationFailed(e.to_string())),
        }
    }

    async fn put_latest_index(&self, index: LatestVersionIndex) -> Result<(), SchemaError> {
        let bytes = index.encode()?;
        self.engine.put(&self.index_key, &bytes)
            .await
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }

    async fn flush(&self) -> Result<(), SchemaError> {
        self.engine.flush()
            .await
            .map_err(|e| SchemaError::SerializationFailed(e.to_string()))
    }
}
```

### Implementation Notes
- Schema key format enables efficient prefix scanning
- Checksum verification protects against corruption
- Latest version index is maintained separately for O(1) lookups
- Index updates are atomic with schema writes
- Scan operations return sorted by version
- Internal table prefix `_schema:` separates from user data
- Recovery rebuilds index from stored schemas if corrupted

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-schema/src/storage.rs` | Create | Schema storage implementation |
| `ecsdb-schema/src/lib.rs` | Modify | Export storage module |
| `ecsdb-schema/Cargo.toml` | Modify | Add crc32fast dependency |

## Testing Requirements
- [ ] Unit tests for SchemaKey encoding/decoding
- [ ] Unit tests for SchemaRecord serialization
- [ ] Unit tests for checksum verification
- [ ] Unit tests for LatestVersionIndex updates
- [ ] Integration tests with mock storage engine
- [ ] Tests for prefix scanning
- [ ] Tests for index consistency

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added
- [ ] Code reviewed
