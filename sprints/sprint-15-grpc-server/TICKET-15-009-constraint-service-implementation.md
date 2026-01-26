# TICKET-15-009: Constraint Service Implementation

## Metadata
- **Sprint:** 15
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-15-001, TICKET-15-002, TICKET-14-001
- **Blocks:** TICKET-16-009

## Description
Implement the ConstraintService gRPC service for managing unique constraints. This includes creating constraints on component fields, dropping constraints, retrieving constraint details, and listing constraints.

## Acceptance Criteria
- [ ] CreateUniqueConstraint creates constraint with validation
- [ ] Constraint supports single and compound field paths
- [ ] Existing data is validated on constraint creation
- [ ] DropUniqueConstraint removes constraint
- [ ] GetConstraint retrieves constraint by name
- [ ] ListConstraints returns all or filtered constraints
- [ ] ListConstraints supports pagination
- [ ] Proper error handling for duplicates and not found

## Technical Details

### Data Structures

```rust
// src/services/constraint.rs
use std::sync::Arc;
use tonic::{Request, Response, Status};
use chrono::Utc;

use ecsdb_proto::ecsdb::v1::{
    constraint_service_server::ConstraintService,
    UniqueConstraint as ProtoConstraint,
    CreateUniqueConstraintRequest, DropUniqueConstraintRequest,
    GetConstraintRequest, ListConstraintsRequest, ListConstraintsResponse,
};
use ecsdb_core::constraints::{UniqueConstraint, ConstraintManager};
use crate::server::ServerState;
use crate::error::{ServerError, ServerResult};

pub struct ConstraintServiceImpl {
    state: Arc<ServerState>,
}

impl ConstraintServiceImpl {
    pub fn new(state: Arc<ServerState>) -> Self {
        Self { state }
    }

    fn constraint_to_proto(constraint: &UniqueConstraint) -> ProtoConstraint {
        ProtoConstraint {
            name: constraint.name.clone(),
            component_name: constraint.component_name.clone(),
            field_paths: constraint.field_paths.clone(),
            created_at: Some(datetime_to_timestamp(constraint.created_at)),
        }
    }

    fn validate_constraint_name(name: &str) -> ServerResult<()> {
        if name.is_empty() {
            return Err(ServerError::ValidationFailed(
                "Constraint name cannot be empty".to_string()
            ));
        }

        if name.len() > 128 {
            return Err(ServerError::ValidationFailed(
                "Constraint name too long (max 128 chars)".to_string()
            ));
        }

        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(ServerError::ValidationFailed(
                "Constraint name must be alphanumeric with underscores".to_string()
            ));
        }

        Ok(())
    }

    fn validate_field_paths(paths: &[String]) -> ServerResult<()> {
        if paths.is_empty() {
            return Err(ServerError::ValidationFailed(
                "At least one field path required".to_string()
            ));
        }

        for path in paths {
            if path.is_empty() {
                return Err(ServerError::ValidationFailed(
                    "Field path cannot be empty".to_string()
                ));
            }

            let parts: Vec<&str> = path.split('.').collect();
            for part in parts {
                if part.is_empty() {
                    return Err(ServerError::ValidationFailed(
                        format!("Invalid field path: {}", path)
                    ));
                }
            }
        }

        Ok(())
    }

    async fn validate_existing_data(
        &self,
        component_name: &str,
        field_paths: &[String],
    ) -> ServerResult<()> {
        let violations = self.state.constraint_manager
            .check_existing_violations(component_name, field_paths)
            .await
            .map_err(ServerError::from)?;

        if !violations.is_empty() {
            let violation_details: Vec<String> = violations
                .iter()
                .take(5)
                .map(|(id, values)| format!("Entity {}: {:?}", id, values))
                .collect();

            let msg = format!(
                "Cannot create constraint: {} existing violations found. Examples: {}",
                violations.len(),
                violation_details.join(", ")
            );

            return Err(ServerError::ConstraintViolation(msg));
        }

        Ok(())
    }
}

#[tonic::async_trait]
impl ConstraintService for ConstraintServiceImpl {
    async fn create_unique_constraint(
        &self,
        request: Request<CreateUniqueConstraintRequest>,
    ) -> Result<Response<ProtoConstraint>, Status> {
        let req = request.into_inner();

        Self::validate_constraint_name(&req.name)?;
        Self::validate_field_paths(&req.field_paths)?;

        if req.component_name.is_empty() {
            return Err(Status::invalid_argument("Component name required"));
        }

        if self.state.constraint_manager.get(&req.name).await?.is_some() {
            return Err(Status::already_exists(
                format!("Constraint '{}' already exists", req.name)
            ));
        }

        if self.state.schema_registry.get_latest(&req.component_name).await?.is_none() {
            return Err(Status::failed_precondition(
                format!("Component '{}' not registered", req.component_name)
            ));
        }

        self.validate_existing_data(&req.component_name, &req.field_paths).await?;

        let constraint = UniqueConstraint {
            name: req.name.clone(),
            component_name: req.component_name.clone(),
            field_paths: req.field_paths.clone(),
            created_at: Utc::now(),
        };

        self.state.constraint_manager
            .create(constraint.clone())
            .await
            .map_err(ServerError::from)?;

        self.state.constraint_manager
            .build_index(&constraint)
            .await
            .map_err(ServerError::from)?;

        tracing::info!(
            "Created unique constraint '{}' on {}.{:?}",
            constraint.name,
            constraint.component_name,
            constraint.field_paths
        );

        Ok(Response::new(Self::constraint_to_proto(&constraint)))
    }

    async fn drop_unique_constraint(
        &self,
        request: Request<DropUniqueConstraintRequest>,
    ) -> Result<Response<()>, Status> {
        let req = request.into_inner();

        if req.name.is_empty() {
            return Err(Status::invalid_argument("Constraint name required"));
        }

        let constraint = self.state.constraint_manager
            .get(&req.name)
            .await
            .map_err(ServerError::from)?
            .ok_or_else(|| ServerError::ConstraintNotFound(req.name.clone()))?;

        self.state.constraint_manager
            .drop_index(&constraint)
            .await
            .map_err(ServerError::from)?;

        self.state.constraint_manager
            .delete(&req.name)
            .await
            .map_err(ServerError::from)?;

        tracing::info!("Dropped unique constraint '{}'", req.name);

        Ok(Response::new(()))
    }

    async fn get_constraint(
        &self,
        request: Request<GetConstraintRequest>,
    ) -> Result<Response<ProtoConstraint>, Status> {
        let req = request.into_inner();

        if req.name.is_empty() {
            return Err(Status::invalid_argument("Constraint name required"));
        }

        let constraint = self.state.constraint_manager
            .get(&req.name)
            .await
            .map_err(ServerError::from)?
            .ok_or_else(|| ServerError::ConstraintNotFound(req.name.clone()))?;

        Ok(Response::new(Self::constraint_to_proto(&constraint)))
    }

    async fn list_constraints(
        &self,
        request: Request<ListConstraintsRequest>,
    ) -> Result<Response<ListConstraintsResponse>, Status> {
        let req = request.into_inner();

        let limit = req.limit.map(|l| l as usize).unwrap_or(100);
        let offset = req.offset.map(|o| o as usize).unwrap_or(0);

        let all_constraints = match &req.component_name {
            Some(component) if !component.is_empty() => {
                self.state.constraint_manager
                    .list_by_component(component)
                    .await
                    .map_err(ServerError::from)?
            }
            _ => {
                self.state.constraint_manager
                    .list_all()
                    .await
                    .map_err(ServerError::from)?
            }
        };

        let constraints: Vec<ProtoConstraint> = all_constraints
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|c| Self::constraint_to_proto(&c))
            .collect();

        Ok(Response::new(ListConstraintsResponse { constraints }))
    }
}

fn datetime_to_timestamp(dt: chrono::DateTime<chrono::Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: dt.timestamp(),
        nanos: dt.timestamp_subsec_nanos() as i32,
    }
}
```

### Compound Constraint Example

```rust
let constraint = UniqueConstraint {
    name: "department_employee_id".to_string(),
    component_name: "Employee".to_string(),
    field_paths: vec!["department".to_string(), "employee_id".to_string()],
    created_at: Utc::now(),
};
```

### Field Path Format
- Simple: `"email"`
- Nested: `"address.postal_code"`
- Multiple for compound: `["department", "employee_id"]`

### Implementation Notes
- Constraint names use snake_case convention
- Existing data validation prevents constraint creation with violations
- Index is built after constraint is persisted
- Dropping constraint removes both metadata and index
- Component must be registered before constraint creation
- Field paths support nested object access

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-server/src/services/constraint.rs` | Create | ConstraintService implementation |
| `ecsdb-server/src/services/mod.rs` | Modify | Export ConstraintServiceImpl |

## Testing Requirements
- [ ] Unit tests for name validation
- [ ] Unit tests for field path validation
- [ ] Integration tests for create/drop
- [ ] Tests for existing data validation
- [ ] Tests for compound constraints
- [ ] Tests for nested field paths
- [ ] Tests for listing and filtering
- [ ] Tests for pagination

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Constraint validation is thorough
- [ ] Index management works correctly
- [ ] Documentation added
- [ ] Code reviewed
