# TICKET-16-008: Schema Operations Client

## Metadata
- **Sprint:** 16
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-16-001, TICKET-16-002, TICKET-15-008
- **Blocks:** None

## Description
Implement the client-side schema operations for managing component schemas. This includes registering schemas, retrieving schemas, listing schemas, deprecating schemas, and validating data against schemas.

## Acceptance Criteria
- [ ] register() creates new schema
- [ ] get() retrieves schema by name
- [ ] get_version() retrieves specific version
- [ ] list() returns all schemas
- [ ] deprecate() marks schema deprecated
- [ ] validate() validates data against schema
- [ ] Version management support

## Technical Details

### Data Structures

```rust
// src/operations/schema.rs
use chrono::{DateTime, Utc};
use serde_json::Value as JsonValue;

use ecsdb_proto::ecsdb::v1::{
    schema_service_client::SchemaServiceClient,
    ComponentSchema as ProtoSchema, SchemaVersion as ProtoVersion,
    RegisterSchemaRequest, GetSchemaRequest, ListSchemasRequest,
    DeprecateSchemaRequest, ValidateDataRequest,
};
use crate::error::{ClientError, ClientResult};

type AuthChannel = tonic::service::interceptor::InterceptedService<
    tonic::transport::Channel,
    crate::client::AuthInterceptor,
>;

#[derive(Clone)]
pub struct SchemaOperations {
    client: SchemaServiceClient<AuthChannel>,
}

impl SchemaOperations {
    pub(crate) fn new(client: SchemaServiceClient<AuthChannel>) -> Self {
        Self { client }
    }

    pub async fn register(
        &self,
        name: impl Into<String>,
        json_schema: JsonValue,
    ) -> ClientResult<ComponentSchema> {
        self.register_with_options(name, json_schema, None, None).await
    }

    pub async fn register_with_description(
        &self,
        name: impl Into<String>,
        json_schema: JsonValue,
        description: impl Into<String>,
    ) -> ClientResult<ComponentSchema> {
        self.register_with_options(name, json_schema, Some(description.into()), None).await
    }

    pub async fn register_with_version(
        &self,
        name: impl Into<String>,
        json_schema: JsonValue,
        version: SchemaVersion,
    ) -> ClientResult<ComponentSchema> {
        self.register_with_options(name, json_schema, None, Some(version)).await
    }

    pub async fn register_with_options(
        &self,
        name: impl Into<String>,
        json_schema: JsonValue,
        description: Option<String>,
        version: Option<SchemaVersion>,
    ) -> ClientResult<ComponentSchema> {
        let schema_str = serde_json::to_string(&json_schema)
            .map_err(|e| ClientError::Serialization(e.to_string()))?;

        let request = RegisterSchemaRequest {
            name: name.into(),
            json_schema: schema_str,
            description,
            version: version.map(|v| v.into()),
        };

        let mut client = self.client.clone();
        let response = client.register_schema(request).await?;

        proto_to_schema(response.into_inner())
    }

    pub async fn get(&self, name: impl Into<String>) -> ClientResult<ComponentSchema> {
        let request = GetSchemaRequest {
            name: name.into(),
            version: None,
        };

        let mut client = self.client.clone();
        let response = client.get_schema(request).await?;

        proto_to_schema(response.into_inner())
    }

    pub async fn get_version(
        &self,
        name: impl Into<String>,
        version: SchemaVersion,
    ) -> ClientResult<ComponentSchema> {
        let request = GetSchemaRequest {
            name: name.into(),
            version: Some(version.into()),
        };

        let mut client = self.client.clone();
        let response = client.get_schema(request).await?;

        proto_to_schema(response.into_inner())
    }

    pub fn list(&self) -> SchemaListQuery {
        SchemaListQuery::new(self.client.clone())
    }

    pub async fn deprecate(
        &self,
        name: impl Into<String>,
        version: SchemaVersion,
    ) -> ClientResult<ComponentSchema> {
        let request = DeprecateSchemaRequest {
            name: name.into(),
            version: Some(version.into()),
        };

        let mut client = self.client.clone();
        let response = client.deprecate_schema(request).await?;

        proto_to_schema(response.into_inner())
    }

    pub async fn validate(
        &self,
        schema_name: impl Into<String>,
        data: JsonValue,
    ) -> ClientResult<ValidationResult> {
        self.validate_with_version(schema_name, data, None).await
    }

    pub async fn validate_with_version(
        &self,
        schema_name: impl Into<String>,
        data: JsonValue,
        version: Option<SchemaVersion>,
    ) -> ClientResult<ValidationResult> {
        let request = ValidateDataRequest {
            schema_name: schema_name.into(),
            data: Some(json_to_struct(&data)?),
            version: version.map(|v| v.into()),
        };

        let mut client = self.client.clone();
        let response = client.validate_data(request).await?;
        let result = response.into_inner();

        Ok(ValidationResult {
            valid: result.valid,
            errors: result.errors,
        })
    }
}

#[derive(Debug, Clone)]
pub struct ComponentSchema {
    pub name: String,
    pub version: SchemaVersion,
    pub json_schema: JsonValue,
    pub created_at: DateTime<Utc>,
    pub deprecated_at: Option<DateTime<Utc>>,
    pub description: Option<String>,
}

impl ComponentSchema {
    pub fn is_deprecated(&self) -> bool {
        self.deprecated_at.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SchemaVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl SchemaVersion {
    pub fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self { major, minor, patch }
    }

    pub fn initial() -> Self {
        Self::new(1, 0, 0)
    }
}

impl std::fmt::Display for SchemaVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl std::str::FromStr for SchemaVersion {
    type Err = ClientError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = s.split('.').collect();
        if parts.len() != 3 {
            return Err(ClientError::InvalidArgument(format!("Invalid version: {}", s)));
        }

        Ok(Self {
            major: parts[0].parse().map_err(|_| ClientError::InvalidArgument(format!("Invalid version: {}", s)))?,
            minor: parts[1].parse().map_err(|_| ClientError::InvalidArgument(format!("Invalid version: {}", s)))?,
            patch: parts[2].parse().map_err(|_| ClientError::InvalidArgument(format!("Invalid version: {}", s)))?,
        })
    }
}

impl From<SchemaVersion> for ProtoVersion {
    fn from(v: SchemaVersion) -> Self {
        ProtoVersion {
            major: v.major,
            minor: v.minor,
            patch: v.patch,
        }
    }
}

impl From<ProtoVersion> for SchemaVersion {
    fn from(v: ProtoVersion) -> Self {
        SchemaVersion {
            major: v.major,
            minor: v.minor,
            patch: v.patch,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ValidationResult {
    pub valid: bool,
    pub errors: Vec<String>,
}

impl ValidationResult {
    pub fn is_valid(&self) -> bool {
        self.valid
    }

    pub fn error_count(&self) -> usize {
        self.errors.len()
    }
}

pub struct SchemaListQuery {
    client: SchemaServiceClient<AuthChannel>,
    include_deprecated: bool,
    limit: Option<u32>,
    offset: Option<u32>,
}

impl SchemaListQuery {
    fn new(client: SchemaServiceClient<AuthChannel>) -> Self {
        Self {
            client,
            include_deprecated: false,
            limit: None,
            offset: None,
        }
    }

    pub fn include_deprecated(mut self) -> Self {
        self.include_deprecated = true;
        self
    }

    pub fn limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    pub fn offset(mut self, offset: u32) -> Self {
        self.offset = Some(offset);
        self
    }

    pub async fn execute(self) -> ClientResult<Vec<ComponentSchema>> {
        let request = ListSchemasRequest {
            include_deprecated: Some(self.include_deprecated),
            limit: self.limit,
            offset: self.offset,
        };

        let mut client = self.client;
        let response = client.list_schemas(request).await?;

        response
            .into_inner()
            .schemas
            .into_iter()
            .map(proto_to_schema)
            .collect()
    }

    pub async fn names(self) -> ClientResult<Vec<String>> {
        let schemas = self.execute().await?;
        Ok(schemas.into_iter().map(|s| s.name).collect())
    }
}

fn proto_to_schema(proto: ProtoSchema) -> ClientResult<ComponentSchema> {
    let version = proto.version
        .map(SchemaVersion::from)
        .ok_or_else(|| ClientError::Deserialization("Missing schema version".to_string()))?;

    let json_schema: JsonValue = serde_json::from_str(&proto.json_schema)
        .map_err(|e| ClientError::Deserialization(format!("Invalid JSON schema: {}", e)))?;

    let created_at = proto.created_at
        .map(|ts| timestamp_to_datetime(&ts))
        .ok_or_else(|| ClientError::Deserialization("Missing created_at".to_string()))?;

    let deprecated_at = proto.deprecated_at.map(|ts| timestamp_to_datetime(&ts));

    Ok(ComponentSchema {
        name: proto.name,
        version,
        json_schema,
        created_at,
        deprecated_at,
        description: proto.description,
    })
}

fn json_to_struct(value: &JsonValue) -> ClientResult<prost_types::Struct> {
    crate::operations::entity::json_to_struct(value)
}

fn timestamp_to_datetime(ts: &prost_types::Timestamp) -> DateTime<Utc> {
    DateTime::from_timestamp(ts.seconds, ts.nanos as u32)
        .unwrap_or_else(Utc::now)
}
```

### Usage Example

```rust
use ecsdb_client::{EcsDbClient, SchemaVersion};
use serde_json::json;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = EcsDbClient::connect("http://localhost:9420").await?;

    let schema = client.schema().register(
        "Position",
        json!({
            "type": "object",
            "properties": {
                "x": {"type": "number"},
                "y": {"type": "number"},
                "z": {"type": "number"}
            },
            "required": ["x", "y", "z"]
        }),
    ).await?;
    println!("Registered: {}@{}", schema.name, schema.version);

    let schema = client.schema().get("Position").await?;
    println!("Latest Position schema: {:?}", schema.json_schema);

    let v1 = SchemaVersion::new(1, 0, 0);
    let schema = client.schema().get_version("Position", v1).await?;

    let schemas = client.schema()
        .list()
        .include_deprecated()
        .execute()
        .await?;

    for schema in schemas {
        println!("{} v{} (deprecated: {})",
            schema.name,
            schema.version,
            schema.is_deprecated()
        );
    }

    let result = client.schema().validate(
        "Position",
        json!({"x": 1.0, "y": 2.0, "z": 3.0}),
    ).await?;

    if result.is_valid() {
        println!("Data is valid!");
    } else {
        for error in result.errors {
            println!("Validation error: {}", error);
        }
    }

    client.schema().deprecate("OldComponent", SchemaVersion::new(1, 0, 0)).await?;

    Ok(())
}
```

### Implementation Notes
- SchemaVersion uses semver format
- JSON Schema stored as serde_json::Value
- Validation returns detailed error messages
- List query supports filtering and pagination
- Deprecation is soft-delete (schema still queryable)
- Version auto-increment when not specified

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/operations/schema.rs` | Create | Schema operations |
| `ecsdb-client/src/operations/mod.rs` | Modify | Export SchemaOperations |
| `ecsdb-client/src/lib.rs` | Modify | Export SchemaVersion |

## Testing Requirements
- [ ] Unit tests for SchemaVersion parsing
- [ ] Integration tests for register
- [ ] Tests for get/get_version
- [ ] Tests for list with filters
- [ ] Tests for deprecate
- [ ] Tests for validate

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Schema management works correctly
- [ ] Validation returns useful errors
- [ ] Documentation added
- [ ] Code reviewed
