# TICKET-09-012: Schema Registry Integration for Query Planner

## Metadata
- **Sprint:** 09
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-09-001, TICKET-09-003, Sprint 07 (Schema Registry)
- **Blocks:** TICKET-10-001 (Query Executor)

## Description
Integrate the Schema Registry with the Query Planner to enable component type validation, property type checking, and schema-aware optimizations. The planner must validate that queried components exist, verify property paths are valid, and use schema information to optimize execution.

This is a critical integration point between Sprint 07 (Schema Registry) and Sprint 09 (Query Planner) that wasn't explicitly defined in either sprint.

## Status: COMPLETE

## Acceptance Criteria
- [x] Validate component names against registered schemas
- [x] Validate property paths against component schemas
- [x] Type inference for expressions based on schema
- [x] Error messages for unregistered components
- [x] Error messages for invalid property references
- [x] Schema-based predicate type validation
- [x] Support for optional/nullable property handling
- [x] Schema version consideration for temporal queries

## Technical Details

### Schema Integration Layer
```rust
use crate::schema::{SchemaRegistry, ComponentSchema, PropertyType, SchemaVersion};
use crate::plan::{PlanSet, ComponentRef, Predicate, IrExpression};
use std::sync::Arc;

#[derive(Debug)]
pub enum SchemaValidationError {
    UnknownComponent(String),
    UnknownProperty { component: String, property: String },
    TypeMismatch {
        component: String,
        property: String,
        expected: PropertyType,
        actual: PropertyType,
    },
    InvalidPropertyPath(String),
    SchemaVersionNotFound {
        component: String,
        version: SchemaVersion,
    },
    ComponentDeprecated(String),
}

/// Validates and enriches query plans with schema information
pub struct SchemaAwarePlanner {
    registry: Arc<dyn SchemaRegistry>,
    /// Whether to reject queries on deprecated schemas
    reject_deprecated: bool,
    /// Whether to allow queries on unregistered components
    allow_dynamic: bool,
}

impl SchemaAwarePlanner {
    pub fn new(registry: Arc<dyn SchemaRegistry>) -> Self {
        Self {
            registry,
            reject_deprecated: false,
            allow_dynamic: false,
        }
    }

    pub fn reject_deprecated(mut self, reject: bool) -> Self {
        self.reject_deprecated = reject;
        self
    }

    pub fn allow_dynamic(mut self, allow: bool) -> Self {
        self.allow_dynamic = allow;
        self
    }

    /// Validate and enrich a plan with schema information
    pub fn validate_plan(&self, plan: &PlanSet) -> Result<ValidatedPlan, SchemaValidationError> {
        let mut validator = PlanValidator::new(self);
        validator.validate(plan)?;
        Ok(ValidatedPlan {
            plan: plan.clone(),
            component_schemas: validator.resolved_schemas,
            property_types: validator.resolved_types,
        })
    }

    /// Get schema for a component
    pub fn get_component_schema(&self, name: &str) -> Result<Option<ComponentSchema>, SchemaValidationError> {
        match self.registry.get_by_name(name) {
            Ok(Some(schema)) => {
                if self.reject_deprecated && schema.is_deprecated() {
                    Err(SchemaValidationError::ComponentDeprecated(name.to_string()))
                } else {
                    Ok(Some(schema))
                }
            }
            Ok(None) => {
                if self.allow_dynamic {
                    Ok(None)
                } else {
                    Err(SchemaValidationError::UnknownComponent(name.to_string()))
                }
            }
            Err(e) => Err(SchemaValidationError::UnknownComponent(e.to_string())),
        }
    }

    /// Get schema at a specific version (for temporal queries)
    pub fn get_component_schema_version(
        &self,
        name: &str,
        version: &SchemaVersion,
    ) -> Result<ComponentSchema, SchemaValidationError> {
        self.registry
            .get_version(name, version)
            .map_err(|_| SchemaValidationError::SchemaVersionNotFound {
                component: name.to_string(),
                version: version.clone(),
            })?
            .ok_or_else(|| SchemaValidationError::SchemaVersionNotFound {
                component: name.to_string(),
                version: version.clone(),
            })
    }

    /// Validate a property path against a component schema
    pub fn validate_property(
        &self,
        component: &str,
        property_path: &str,
    ) -> Result<PropertyType, SchemaValidationError> {
        let schema = self.get_component_schema(component)?
            .ok_or_else(|| SchemaValidationError::UnknownComponent(component.to_string()))?;

        self.resolve_property_path(&schema, property_path)
    }

    fn resolve_property_path(
        &self,
        schema: &ComponentSchema,
        path: &str,
    ) -> Result<PropertyType, SchemaValidationError> {
        let parts: Vec<&str> = path.split('.').collect();
        let mut current_type = None;
        let mut current_schema = schema;

        for (i, part) in parts.iter().enumerate() {
            match current_schema.get_property(part) {
                Some(prop) => {
                    current_type = Some(prop.property_type.clone());
                    if i < parts.len() - 1 {
                        if let PropertyType::Object(nested) = &prop.property_type {
                            current_schema = nested;
                        } else {
                            return Err(SchemaValidationError::InvalidPropertyPath(
                                format!("Cannot access property '{}' on non-object type", parts[i + 1])
                            ));
                        }
                    }
                }
                None => {
                    return Err(SchemaValidationError::UnknownProperty {
                        component: schema.name.clone(),
                        property: part.to_string(),
                    });
                }
            }
        }

        current_type.ok_or_else(|| SchemaValidationError::InvalidPropertyPath(path.to_string()))
    }
}

/// Plan that has been validated against schemas
#[derive(Debug, Clone)]
pub struct ValidatedPlan {
    pub plan: PlanSet,
    pub component_schemas: HashMap<String, ComponentSchema>,
    pub property_types: HashMap<String, PropertyType>,
}

impl ValidatedPlan {
    pub fn get_property_type(&self, component: &str, property: &str) -> Option<&PropertyType> {
        let key = format!("{}.{}", component, property);
        self.property_types.get(&key)
    }
}

struct PlanValidator<'a> {
    planner: &'a SchemaAwarePlanner,
    resolved_schemas: HashMap<String, ComponentSchema>,
    resolved_types: HashMap<String, PropertyType>,
}

impl<'a> PlanValidator<'a> {
    fn new(planner: &'a SchemaAwarePlanner) -> Self {
        Self {
            planner,
            resolved_schemas: HashMap::new(),
            resolved_types: HashMap::new(),
        }
    }

    fn validate(&mut self, plan: &PlanSet) -> Result<(), SchemaValidationError> {
        match plan {
            PlanSet::ComponentFilter { component, predicates } => {
                self.validate_component(component)?;
                for pred in predicates {
                    self.validate_predicate(&component.name, pred)?;
                }
            }
            PlanSet::Union(sets) | PlanSet::Intersect(sets) => {
                for set in sets {
                    self.validate(set)?;
                }
            }
            PlanSet::Except { left, right } => {
                self.validate(left)?;
                self.validate(right)?;
            }
            PlanSet::HasRelationship { child_set, .. } => {
                self.validate(child_set)?;
            }
            PlanSet::AsOf { inner, .. } | PlanSet::During { inner, .. } => {
                self.validate(inner)?;
            }
            PlanSet::Aggregate { source, selections, .. } => {
                self.validate(source)?;
                for sel in selections {
                    self.validate_expression(&sel.expr)?;
                }
            }
            PlanSet::Base | PlanSet::IdScan(_) => {}
        }
        Ok(())
    }

    fn validate_component(&mut self, component: &ComponentRef) -> Result<(), SchemaValidationError> {
        if !self.resolved_schemas.contains_key(&component.name) {
            if let Some(schema) = self.planner.get_component_schema(&component.name)? {
                self.resolved_schemas.insert(component.name.clone(), schema);
            }
        }
        Ok(())
    }

    fn validate_predicate(
        &mut self,
        component: &str,
        predicate: &Predicate,
    ) -> Result<(), SchemaValidationError> {
        self.validate_expression_for_component(component, &predicate.expr)
    }

    fn validate_expression(&mut self, expr: &IrExpression) -> Result<(), SchemaValidationError> {
        match expr {
            IrExpression::PropertyRef { component, property } => {
                let prop_type = self.planner.validate_property(component, property)?;
                let key = format!("{}.{}", component, property);
                self.resolved_types.insert(key, prop_type);
            }
            IrExpression::Comparison { left, right, .. } => {
                self.validate_expression(left)?;
                self.validate_expression(right)?;
            }
            IrExpression::Logical { operands, .. } => {
                for op in operands {
                    self.validate_expression(op)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn validate_expression_for_component(
        &mut self,
        component: &str,
        expr: &IrExpression,
    ) -> Result<(), SchemaValidationError> {
        match expr {
            IrExpression::PropertyRef { component: comp, property } => {
                let comp_name = if comp.is_empty() { component } else { comp };
                let prop_type = self.planner.validate_property(comp_name, property)?;
                let key = format!("{}.{}", comp_name, property);
                self.resolved_types.insert(key, prop_type);
            }
            IrExpression::Comparison { left, right, .. } => {
                self.validate_expression_for_component(component, left)?;
                self.validate_expression_for_component(component, right)?;
            }
            _ => {}
        }
        Ok(())
    }
}
```

### Type Inference
```rust
/// Infer the result type of an expression
pub fn infer_expression_type(
    expr: &IrExpression,
    schemas: &HashMap<String, ComponentSchema>,
) -> Result<PropertyType, SchemaValidationError> {
    match expr {
        IrExpression::Literal(lit) => Ok(lit.property_type()),

        IrExpression::PropertyRef { component, property } => {
            let schema = schemas.get(component)
                .ok_or_else(|| SchemaValidationError::UnknownComponent(component.clone()))?;
            schema.get_property(property)
                .map(|p| p.property_type.clone())
                .ok_or_else(|| SchemaValidationError::UnknownProperty {
                    component: component.clone(),
                    property: property.clone(),
                })
        }

        IrExpression::Comparison { .. } => Ok(PropertyType::Boolean),

        IrExpression::Logical { .. } => Ok(PropertyType::Boolean),

        IrExpression::Aggregate { func, .. } => {
            match func {
                AggregateFunc::Count => Ok(PropertyType::Integer),
                AggregateFunc::Sum | AggregateFunc::Avg => Ok(PropertyType::Float),
                AggregateFunc::Min | AggregateFunc::Max => {
                    Ok(PropertyType::Any)
                }
            }
        }

        IrExpression::Arithmetic { left, .. } => {
            infer_expression_type(left, schemas)
        }

        _ => Ok(PropertyType::Any),
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/plan/schema.rs` | Create | Schema integration for planner |
| `ecsdb-query/src/plan/validate.rs` | Create | Plan validation logic |
| `ecsdb-query/src/plan/types.rs` | Create | Type inference |
| `ecsdb-query/src/plan/mod.rs` | Modify | Export new modules |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn setup_test_registry() -> Arc<MockSchemaRegistry> {
        let mut registry = MockSchemaRegistry::new();
        registry.register("Position", ComponentSchema::builder()
            .property("x", PropertyType::Float)
            .property("y", PropertyType::Float)
            .property("z", PropertyType::Float)
            .build());
        Arc::new(registry)
    }

    #[test]
    fn test_valid_component() {
        let registry = setup_test_registry();
        let planner = SchemaAwarePlanner::new(registry);

        let plan = PlanSet::component_filter(
            ComponentRef::new("Position"),
            vec![],
        );

        assert!(planner.validate_plan(&plan).is_ok());
    }

    #[test]
    fn test_unknown_component() {
        let registry = setup_test_registry();
        let planner = SchemaAwarePlanner::new(registry);

        let plan = PlanSet::component_filter(
            ComponentRef::new("NonExistent"),
            vec![],
        );

        assert!(matches!(
            planner.validate_plan(&plan),
            Err(SchemaValidationError::UnknownComponent(_))
        ));
    }

    #[test]
    fn test_valid_property() {
        let registry = setup_test_registry();
        let planner = SchemaAwarePlanner::new(registry);

        let prop_type = planner.validate_property("Position", "x").unwrap();
        assert!(matches!(prop_type, PropertyType::Float));
    }

    #[test]
    fn test_unknown_property() {
        let registry = setup_test_registry();
        let planner = SchemaAwarePlanner::new(registry);

        assert!(matches!(
            planner.validate_property("Position", "invalid"),
            Err(SchemaValidationError::UnknownProperty { .. })
        ));
    }
}
```

## Definition of Done
- [x] Code compiles with no warnings
- [x] All tests pass
- [x] Component validation working
- [x] Property validation working
- [x] Type inference implemented
- [x] Documentation added for public types

## Implementation Notes (2026-01-26)

### Files Created/Modified
- `ecsdb-query/src/plan/schema.rs` - Type mapping between JSON Schema and PropertyType
- `ecsdb-query/src/plan/validate.rs` - SchemaAwarePlanner, ValidatedPlan, PlanSchemaValidator
- `ecsdb-query/src/plan/mod.rs` - Module exports
- `ecsdb-query/src/lib.rs` - Public exports
- `ecsdb-query/Cargo.toml` - Added async-trait and ecsdb-schema dependencies

### Key Design Decisions
1. **Worklist pattern for traversal**: Used non-recursive worklist instead of async recursion to avoid `Box::pin` complexity
2. **Two-phase validation**: First collects all references (sync), then fetches schemas (async), then validates (sync)
3. **Type mapping layer**: Bridges JSON Schema (complex) with PropertyType (simplified) for query validation
4. **Configurable behavior**: `reject_deprecated` and `allow_dynamic` flags for flexible validation policies

### Test Coverage
- 39 tests in `plan::schema` module
- 19 tests in `plan::validate` module
- All tests pass, no clippy warnings
