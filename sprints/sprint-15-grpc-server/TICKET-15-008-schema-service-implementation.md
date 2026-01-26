# TICKET-15-008: Schema Service Implementation

## Metadata
- **Sprint:** 15
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-15-001, TICKET-15-002, TICKET-07-001, TICKET-07-002
- **Blocks:** TICKET-16-008

## Description
Implement the SchemaService gRPC service for managing component schemas. This includes registering new schemas, retrieving schemas by name/version, listing all schemas, deprecating schemas, and validating data against schemas.

## Acceptance Criteria
- [ ] RegisterSchema creates new schema with auto-versioning
- [ ] RegisterSchema validates JSON Schema syntax
- [ ] GetSchema retrieves schema by name (latest) or name+version
- [ ] ListSchemas returns all schemas with pagination
- [ ] ListSchemas can filter deprecated schemas
- [ ] DeprecateSchema marks schema as deprecated
- [ ] ValidateData validates JSON against schema
- [ ] Schema versioning follows semver rules
- [ ] Proper error handling for conflicts and not found

## Technical Details

### Data Structures

```rust
// src/services/schema.rs
use std::sync::Arc;
use tonic::{Request, Response, Status};
use chrono::Utc;

use ecsdb_proto::ecsdb::v1::{
    schema_service_server::SchemaService,
    ComponentSchema as ProtoSchema, SchemaVersion as ProtoVersion,
    RegisterSchemaRequest, GetSchemaRequest, ListSchemasRequest,
    ListSchemasResponse, DeprecateSchemaRequest,
    ValidateDataRequest, ValidationResult,
};
use ecsdb_schema::{ComponentSchema, SchemaVersion, SchemaRegistry};
use crate::server::ServerState;
use crate::error::{ServerError, ServerResult};

pub struct SchemaServiceImpl {
    state: Arc<ServerState>,
}

impl SchemaServiceImpl {
    pub fn new(state: Arc<ServerState>) -> Self {
        Self { state }
    }

    fn schema_to_proto(schema: &ComponentSchema) -> ProtoSchema {
        ProtoSchema {
            name: schema.name.clone(),
            version: Some(ProtoVersion {
                major: schema.version.major,
                minor: schema.version.minor,
                patch: schema.version.patch,
            }),
            json_schema: schema.schema.to_string(),
            created_at: Some(datetime_to_timestamp(schema.created_at)),
            deprecated_at: schema.deprecated_at.map(datetime_to_timestamp),
            description: schema.description.clone(),
        }
    }

    fn proto_to_version(v: &ProtoVersion) -> SchemaVersion {
        SchemaVersion::new(v.major, v.minor, v.patch)
    }

    fn validate_json_schema(json_schema: &str) -> ServerResult<serde_json::Value> {
        let schema: serde_json::Value = serde_json::from_str(json_schema)
            .map_err(|e| ServerError::ValidationFailed(
                format!("Invalid JSON: {}", e)
            ))?;

        if !schema.is_object() {
            return Err(ServerError::ValidationFailed(
                "JSON Schema must be an object".to_string()
            ));
        }

        jsonschema::JSONSchema::compile(&schema)
            .map_err(|e| ServerError::ValidationFailed(
                format!("Invalid JSON Schema: {}", e)
            ))?;

        Ok(schema)
    }
}

#[tonic::async_trait]
impl SchemaService for SchemaServiceImpl {
    async fn register_schema(
        &self,
        request: Request<RegisterSchemaRequest>,
    ) -> Result<Response<ProtoSchema>, Status> {
        let req = request.into_inner();

        if req.name.is_empty() {
            return Err(Status::invalid_argument("Schema name required"));
        }

        if !is_valid_component_name(&req.name) {
            return Err(Status::invalid_argument(
                "Schema name must be PascalCase alphanumeric"
            ));
        }

        let json_schema = Self::validate_json_schema(&req.json_schema)?;

        let version = match req.version {
            Some(v) => Self::proto_to_version(&v),
            None => {
                match self.state.schema_registry.get_latest(&req.name).await? {
                    Some(existing) => existing.version.bump_minor(),
                    None => SchemaVersion::initial(),
                }
            }
        };

        if let Some(_existing) = self.state.schema_registry
            .get(&req.name, &version)
            .await?
        {
            return Err(Status::already_exists(
                format!("Schema {}@{} already exists", req.name, version)
            ));
        }

        let schema = ComponentSchema::new(&req.name, json_schema)
            .with_version(version)
            .with_description(req.description.unwrap_or_default());

        self.state.schema_registry
            .register(schema.clone())
            .await
            .map_err(ServerError::from)?;

        tracing::info!("Registered schema: {}@{}", schema.name, schema.version);

        Ok(Response::new(Self::schema_to_proto(&schema)))
    }

    async fn get_schema(
        &self,
        request: Request<GetSchemaRequest>,
    ) -> Result<Response<ProtoSchema>, Status> {
        let req = request.into_inner();

        if req.name.is_empty() {
            return Err(Status::invalid_argument("Schema name required"));
        }

        let schema = match req.version {
            Some(v) => {
                let version = Self::proto_to_version(&v);
                self.state.schema_registry
                    .get(&req.name, &version)
                    .await
                    .map_err(ServerError::from)?
            }
            None => {
                self.state.schema_registry
                    .get_latest(&req.name)
                    .await
                    .map_err(ServerError::from)?
            }
        };

        let schema = schema.ok_or_else(|| {
            ServerError::SchemaNotFound(req.name.clone())
        })?;

        Ok(Response::new(Self::schema_to_proto(&schema)))
    }

    async fn list_schemas(
        &self,
        request: Request<ListSchemasRequest>,
    ) -> Result<Response<ListSchemasResponse>, Status> {
        let req = request.into_inner();

        let include_deprecated = req.include_deprecated.unwrap_or(false);
        let limit = req.limit.map(|l| l as usize).unwrap_or(100);
        let offset = req.offset.map(|o| o as usize).unwrap_or(0);

        let all_schemas = self.state.schema_registry
            .list_all()
            .await
            .map_err(ServerError::from)?;

        let schemas: Vec<ProtoSchema> = all_schemas
            .into_iter()
            .filter(|s| include_deprecated || !s.is_deprecated())
            .skip(offset)
            .take(limit)
            .map(|s| Self::schema_to_proto(&s))
            .collect();

        Ok(Response::new(ListSchemasResponse { schemas }))
    }

    async fn deprecate_schema(
        &self,
        request: Request<DeprecateSchemaRequest>,
    ) -> Result<Response<ProtoSchema>, Status> {
        let req = request.into_inner();

        if req.name.is_empty() {
            return Err(Status::invalid_argument("Schema name required"));
        }

        let version = req.version
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Schema version required"))?;
        let version = Self::proto_to_version(version);

        let mut schema = self.state.schema_registry
            .get(&req.name, &version)
            .await
            .map_err(ServerError::from)?
            .ok_or_else(|| ServerError::SchemaNotFound(
                format!("{}@{}", req.name, version)
            ))?;

        if schema.is_deprecated() {
            return Err(Status::failed_precondition(
                format!("Schema {}@{} is already deprecated", req.name, version)
            ));
        }

        schema.deprecated_at = Some(Utc::now());

        self.state.schema_registry
            .update(schema.clone())
            .await
            .map_err(ServerError::from)?;

        tracing::info!("Deprecated schema: {}@{}", schema.name, schema.version);

        Ok(Response::new(Self::schema_to_proto(&schema)))
    }

    async fn validate_data(
        &self,
        request: Request<ValidateDataRequest>,
    ) -> Result<Response<ValidationResult>, Status> {
        let req = request.into_inner();

        if req.schema_name.is_empty() {
            return Err(Status::invalid_argument("Schema name required"));
        }

        let schema = match req.version {
            Some(v) => {
                let version = Self::proto_to_version(&v);
                self.state.schema_registry
                    .get(&req.schema_name, &version)
                    .await
                    .map_err(ServerError::from)?
            }
            None => {
                self.state.schema_registry
                    .get_latest(&req.schema_name)
                    .await
                    .map_err(ServerError::from)?
            }
        };

        let schema = schema.ok_or_else(|| {
            ServerError::SchemaNotFound(req.schema_name.clone())
        })?;

        let data = req.data
            .ok_or_else(|| Status::invalid_argument("Data required"))?;
        let data_json = struct_to_json(&data);

        let compiled = jsonschema::JSONSchema::compile(&schema.schema)
            .map_err(|e| Status::internal(format!("Failed to compile schema: {}", e)))?;

        let result = compiled.validate(&data_json);

        match result {
            Ok(_) => {
                Ok(Response::new(ValidationResult {
                    valid: true,
                    errors: vec![],
                }))
            }
            Err(errors) => {
                let error_messages: Vec<String> = errors
                    .map(|e| format!("{}: {}", e.instance_path, e))
                    .collect();

                Ok(Response::new(ValidationResult {
                    valid: false,
                    errors: error_messages,
                }))
            }
        }
    }
}

fn is_valid_component_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }

    let first_char = name.chars().next().unwrap();
    if !first_char.is_ascii_uppercase() {
        return false;
    }

    name.chars().all(|c| c.is_ascii_alphanumeric())
}

fn datetime_to_timestamp(dt: chrono::DateTime<chrono::Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: dt.timestamp(),
        nanos: dt.timestamp_subsec_nanos() as i32,
    }
}

fn struct_to_json(s: &prost_types::Struct) -> serde_json::Value {
    serde_json::to_value(s).unwrap()
}
```

### Schema Naming Convention
- Schema names must be PascalCase (e.g., `Position`, `PlayerInventory`)
- Names must start with uppercase letter
- Only alphanumeric characters allowed

### Version Auto-Increment Logic
1. If version not specified and schema is new: `1.0.0`
2. If version not specified and schema exists: bump minor version
3. If version specified: use exactly that version

### Implementation Notes
- JSON Schema draft-07 compatibility
- Uses `jsonschema` crate for validation
- Schema validation happens before registration
- Deprecation is soft-delete (schema remains queryable)
- Pagination supports large schema lists
- Component names enforce PascalCase convention

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/services/schema.rs` | Create | SchemaService implementation |
| `ecsdb-server/src/services/mod.rs` | Modify | Export SchemaServiceImpl |

## Testing Requirements
- [ ] Unit tests for schema name validation
- [ ] Unit tests for JSON Schema validation
- [ ] Integration tests for register/get/list
- [ ] Tests for version auto-increment
- [ ] Tests for deprecation
- [ ] Tests for data validation
- [ ] Tests for validation error messages
- [ ] Tests for pagination

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Schema validation is thorough
- [ ] Version management works correctly
- [ ] Documentation added
- [ ] Code reviewed
