# TICKET-16-009: Constraint Operations Client

## Metadata
- **Sprint:** 16
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-16-001, TICKET-16-002, TICKET-15-009
- **Blocks:** None

## Description
Implement the client-side constraint operations for managing unique constraints on component fields. This includes creating, dropping, retrieving, and listing constraints.

## Acceptance Criteria
- [ ] create() creates unique constraint
- [ ] drop() removes constraint
- [ ] get() retrieves constraint by name
- [ ] list() returns all constraints
- [ ] list_by_component() filters by component
- [ ] Compound constraint support
- [ ] Proper error handling for violations

## Technical Details

### Data Structures

```rust
// src/operations/constraint.rs
use chrono::{DateTime, Utc};

use ecsdb_proto::ecsdb::v1::{
    constraint_service_client::ConstraintServiceClient,
    UniqueConstraint as ProtoConstraint,
    CreateUniqueConstraintRequest, DropUniqueConstraintRequest,
    GetConstraintRequest, ListConstraintsRequest,
};
use crate::error::{ClientError, ClientResult};

type AuthChannel = tonic::service::interceptor::InterceptedService<
    tonic::transport::Channel,
    crate::client::AuthInterceptor,
>;

#[derive(Clone)]
pub struct ConstraintOperations {
    client: ConstraintServiceClient<AuthChannel>,
}

impl ConstraintOperations {
    pub(crate) fn new(client: ConstraintServiceClient<AuthChannel>) -> Self {
        Self { client }
    }

    pub async fn create(
        &self,
        name: impl Into<String>,
        component_name: impl Into<String>,
        field_paths: impl IntoIterator<Item = impl Into<String>>,
    ) -> ClientResult<UniqueConstraint> {
        let request = CreateUniqueConstraintRequest {
            name: name.into(),
            component_name: component_name.into(),
            field_paths: field_paths.into_iter().map(Into::into).collect(),
        };

        let mut client = self.client.clone();
        let response = client.create_unique_constraint(request).await?;

        proto_to_constraint(response.into_inner())
    }

    pub async fn create_single(
        &self,
        name: impl Into<String>,
        component_name: impl Into<String>,
        field_path: impl Into<String>,
    ) -> ClientResult<UniqueConstraint> {
        self.create(name, component_name, [field_path]).await
    }

    pub async fn drop(&self, name: impl Into<String>) -> ClientResult<()> {
        let request = DropUniqueConstraintRequest {
            name: name.into(),
        };

        let mut client = self.client.clone();
        client.drop_unique_constraint(request).await?;

        Ok(())
    }

    pub async fn get(&self, name: impl Into<String>) -> ClientResult<UniqueConstraint> {
        let request = GetConstraintRequest {
            name: name.into(),
        };

        let mut client = self.client.clone();
        let response = client.get_constraint(request).await?;

        proto_to_constraint(response.into_inner())
    }

    pub fn list(&self) -> ConstraintListQuery {
        ConstraintListQuery::new(self.client.clone())
    }

    pub async fn list_by_component(
        &self,
        component_name: impl Into<String>,
    ) -> ClientResult<Vec<UniqueConstraint>> {
        self.list()
            .component(component_name)
            .execute()
            .await
    }

    pub async fn exists(&self, name: impl Into<String>) -> ClientResult<bool> {
        match self.get(name).await {
            Ok(_) => Ok(true),
            Err(ClientError::ConstraintNotFound(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

#[derive(Debug, Clone)]
pub struct UniqueConstraint {
    pub name: String,
    pub component_name: String,
    pub field_paths: Vec<String>,
    pub created_at: DateTime<Utc>,
}

impl UniqueConstraint {
    pub fn is_compound(&self) -> bool {
        self.field_paths.len() > 1
    }

    pub fn covers_field(&self, field_path: &str) -> bool {
        self.field_paths.iter().any(|p| p == field_path)
    }
}

pub struct ConstraintListQuery {
    client: ConstraintServiceClient<AuthChannel>,
    component_name: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

impl ConstraintListQuery {
    fn new(client: ConstraintServiceClient<AuthChannel>) -> Self {
        Self {
            client,
            component_name: None,
            limit: None,
            offset: None,
        }
    }

    pub fn component(mut self, component_name: impl Into<String>) -> Self {
        self.component_name = Some(component_name.into());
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

    pub async fn execute(self) -> ClientResult<Vec<UniqueConstraint>> {
        let request = ListConstraintsRequest {
            component_name: self.component_name,
            limit: self.limit,
            offset: self.offset,
        };

        let mut client = self.client;
        let response = client.list_constraints(request).await?;

        response
            .into_inner()
            .constraints
            .into_iter()
            .map(proto_to_constraint)
            .collect()
    }

    pub async fn names(self) -> ClientResult<Vec<String>> {
        let constraints = self.execute().await?;
        Ok(constraints.into_iter().map(|c| c.name).collect())
    }

    pub async fn count(self) -> ClientResult<usize> {
        let constraints = self.execute().await?;
        Ok(constraints.len())
    }
}

pub struct ConstraintBuilder {
    name: String,
    component_name: String,
    field_paths: Vec<String>,
}

impl ConstraintBuilder {
    pub fn new(name: impl Into<String>, component_name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            component_name: component_name.into(),
            field_paths: Vec::new(),
        }
    }

    pub fn field(mut self, path: impl Into<String>) -> Self {
        self.field_paths.push(path.into());
        self
    }

    pub fn fields(mut self, paths: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.field_paths.extend(paths.into_iter().map(Into::into));
        self
    }

    pub async fn create(self, client: &crate::EcsDbClient) -> ClientResult<UniqueConstraint> {
        client.constraint()
            .create(self.name, self.component_name, self.field_paths)
            .await
    }
}

fn proto_to_constraint(proto: ProtoConstraint) -> ClientResult<UniqueConstraint> {
    let created_at = proto.created_at
        .map(|ts| timestamp_to_datetime(&ts))
        .ok_or_else(|| ClientError::Deserialization("Missing created_at".to_string()))?;

    Ok(UniqueConstraint {
        name: proto.name,
        component_name: proto.component_name,
        field_paths: proto.field_paths,
        created_at,
    })
}

fn timestamp_to_datetime(ts: &prost_types::Timestamp) -> DateTime<Utc> {
    DateTime::from_timestamp(ts.seconds, ts.nanos as u32)
        .unwrap_or_else(Utc::now)
}
```

### Usage Example

```rust
use ecsdb_client::{EcsDbClient, ConstraintBuilder};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = EcsDbClient::connect("http://localhost:9420").await?;

    let constraint = client.constraint()
        .create_single("user_email_unique", "User", "email")
        .await?;
    println!("Created: {}", constraint.name);

    let constraint = client.constraint()
        .create(
            "dept_employee_unique",
            "Employee",
            ["department", "employee_id"],
        )
        .await?;
    println!("Created compound constraint: {}", constraint.name);

    let constraint = ConstraintBuilder::new("inventory_slot_unique", "Inventory")
        .field("slot_id")
        .field("container_id")
        .create(&client)
        .await?;

    let constraint = client.constraint().get("user_email_unique").await?;
    println!("Constraint: {} on {}.{:?}",
        constraint.name,
        constraint.component_name,
        constraint.field_paths
    );

    let constraints = client.constraint()
        .list()
        .execute()
        .await?;

    for c in constraints {
        println!("{}: {}.{:?} (compound: {})",
            c.name,
            c.component_name,
            c.field_paths,
            c.is_compound()
        );
    }

    let user_constraints = client.constraint()
        .list_by_component("User")
        .await?;

    if client.constraint().exists("old_constraint").await? {
        client.constraint().drop("old_constraint").await?;
    }

    Ok(())
}
```

### Implementation Notes
- create_single() convenience for single-field constraints
- ConstraintBuilder provides fluent API for compound constraints
- is_compound() helper for multi-field constraints
- list_by_component() filters constraints by component
- exists() helper avoids NotFound errors
- Field paths support nested fields with dot notation

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-client/src/operations/constraint.rs` | Create | Constraint operations |
| `ecsdb-client/src/operations/mod.rs` | Modify | Export ConstraintOperations |
| `ecsdb-client/src/lib.rs` | Modify | Export ConstraintBuilder |

## Testing Requirements
- [ ] Unit tests for constraint helper methods
- [ ] Integration tests for create/drop
- [ ] Tests for single-field constraints
- [ ] Tests for compound constraints
- [ ] Tests for list filtering
- [ ] Tests for exists()

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Constraint management works correctly
- [ ] Builder API is ergonomic
- [ ] Documentation added
- [ ] Code reviewed
