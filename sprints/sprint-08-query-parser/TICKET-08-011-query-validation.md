# TICKET-08-011: Query Validation

## Metadata
- **Sprint:** 08
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-08-002, TICKET-08-010, TICKET-07-002
- **Blocks:** TICKET-09-003

## Description
Implement semantic validation for parsed `QueryAst` against the schema registry. While the parser ensures syntactic correctness, validation ensures the query makes semantic sense: component names exist, property paths are valid, types match operator requirements, and aggregate expressions are well-formed.

## Acceptance Criteria
- [ ] Validate component names exist in schema registry
- [ ] Validate property paths exist on referenced components
- [ ] Validate property types match operator requirements
- [ ] Validate aggregate function arguments (numeric for sum/avg)
- [ ] Validate groupBy expressions match non-aggregated selections
- [ ] Collect and report all validation errors (not just first)
- [ ] Provide helpful suggestions for common mistakes

## Technical Details

### Data Structures
```rust
// ecsdb-query/src/validation/mod.rs

mod schema;

pub use schema::SchemaValidator;

use crate::ast::{QueryAst, ComponentPredicate, PropertyPath, PropertyPredicate};
use crate::ast::aggregate::{AggregateSpec, Selection, SelectionExpr, AggregateOp, PropertyRef};
use crate::error::{Location, ValidationError, ValidationErrorCode};

/// Result of query validation
#[derive(Debug, Clone)]
pub struct ValidationResult {
    /// Validation errors found
    pub errors: Vec<ValidationError>,
    /// Validation warnings (non-fatal issues)
    pub warnings: Vec<ValidationWarning>,
}

impl ValidationResult {
    pub fn new() -> Self {
        Self {
            errors: Vec::new(),
            warnings: Vec::new(),
        }
    }

    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }

    pub fn has_warnings(&self) -> bool {
        !self.warnings.is_empty()
    }

    pub fn add_error(&mut self, error: ValidationError) {
        self.errors.push(error);
    }

    pub fn add_warning(&mut self, warning: ValidationWarning) {
        self.warnings.push(warning);
    }

    pub fn merge(&mut self, other: ValidationResult) {
        self.errors.extend(other.errors);
        self.warnings.extend(other.warnings);
    }
}

impl Default for ValidationResult {
    fn default() -> Self {
        Self::new()
    }
}

/// Non-fatal validation warning
#[derive(Debug, Clone)]
pub struct ValidationWarning {
    pub message: String,
    pub location: Location,
    pub code: WarningCode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarningCode {
    DeprecatedComponent,
    IneffectiveFilter,
    RedundantCondition,
    PerformanceHint,
}

/// Trait for schema-aware validation
pub trait QueryValidator {
    /// Validate a query against the schema
    fn validate(&self, query: &QueryAst) -> ValidationResult;

    /// Check if a component exists
    fn component_exists(&self, name: &str) -> bool;

    /// Get property type for a component's property path
    fn property_type(&self, component: &str, path: &PropertyPath) -> Option<PropertyType>;
}

/// Property types for validation
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropertyType {
    String,
    Integer,
    Float,
    Boolean,
    Array(Box<PropertyType>),
    Object,
    Any,
}

impl PropertyType {
    pub fn is_numeric(&self) -> bool {
        matches!(self, PropertyType::Integer | PropertyType::Float)
    }

    pub fn is_comparable(&self) -> bool {
        matches!(
            self,
            PropertyType::String | PropertyType::Integer | PropertyType::Float
        )
    }
}

/// Validate a query without schema (structural validation only)
pub fn validate_structure(query: &QueryAst) -> ValidationResult {
    let mut result = ValidationResult::new();
    validate_ast_structure(query, &mut result, Location::json_path(""));
    result
}

fn validate_ast_structure(
    query: &QueryAst,
    result: &mut ValidationResult,
    location: Location,
) {
    match query {
        QueryAst::And(children) => {
            if children.is_empty() {
                result.add_warning(ValidationWarning {
                    message: "empty $and condition always matches".to_string(),
                    location: location.clone(),
                    code: WarningCode::IneffectiveFilter,
                });
            }
            for (i, child) in children.iter().enumerate() {
                let child_loc = Location::json_path(format!("$and[{}]", i));
                validate_ast_structure(child, result, child_loc);
            }
        }
        QueryAst::Or(children) => {
            if children.is_empty() {
                result.add_warning(ValidationWarning {
                    message: "empty $or condition never matches".to_string(),
                    location: location.clone(),
                    code: WarningCode::IneffectiveFilter,
                });
            }
            for (i, child) in children.iter().enumerate() {
                let child_loc = Location::json_path(format!("$or[{}]", i));
                validate_ast_structure(child, result, child_loc);
            }
        }
        QueryAst::Not(inner) => {
            validate_ast_structure(inner, result, Location::json_path("$not"));
        }
        QueryAst::Component { name, predicates } => {
            validate_component_predicates(name, predicates, result, &location);
        }
        QueryAst::HasChild { query, .. } => {
            validate_ast_structure(query, result, Location::json_path("$child"));
        }
        QueryAst::HasParent { query, .. } => {
            validate_ast_structure(query, result, Location::json_path("$parent"));
        }
        QueryAst::AsOf { query, .. } => {
            validate_ast_structure(query, result, Location::json_path("$asOf"));
        }
        QueryAst::During { query, .. } => {
            validate_ast_structure(query, result, Location::json_path("$during"));
        }
        QueryAst::Aggregate { source, spec } => {
            validate_ast_structure(source, result, location.clone());
            validate_aggregate_spec(spec, result, &location);
        }
        _ => {}
    }
}

fn validate_component_predicates(
    component: &str,
    predicates: &[ComponentPredicate],
    result: &mut ValidationResult,
    location: &Location,
) {
    for predicate in predicates {
        validate_predicate_structure(&predicate.predicate, result, location);
    }
}

fn validate_predicate_structure(
    predicate: &PropertyPredicate,
    result: &mut ValidationResult,
    location: &Location,
) {
    match predicate {
        PropertyPredicate::And(predicates) => {
            for p in predicates {
                validate_predicate_structure(p, result, location);
            }
        }
        PropertyPredicate::In(values) | PropertyPredicate::Nin(values) => {
            if values.is_empty() {
                result.add_warning(ValidationWarning {
                    message: "empty array in $in/$nin always matches/never matches".to_string(),
                    location: location.clone(),
                    code: WarningCode::IneffectiveFilter,
                });
            }
        }
        _ => {}
    }
}

fn validate_aggregate_spec(
    spec: &AggregateSpec,
    result: &mut ValidationResult,
    location: &Location,
) {
    if spec.selections.is_empty() {
        result.add_error(ValidationError {
            message: "aggregate query must have at least one selection".to_string(),
            location: location.clone(),
            code: ValidationErrorCode::InvalidAggregateTarget,
        });
    }

    let has_aggregates = spec.selections.iter().any(|s| {
        matches!(s.expr, SelectionExpr::Aggregate(_))
    });

    let has_non_aggregates = spec.selections.iter().any(|s| {
        matches!(s.expr, SelectionExpr::Property { .. })
    });

    if has_aggregates && has_non_aggregates && spec.group_by.is_empty() {
        result.add_error(ValidationError {
            message: "non-aggregated selections require groupBy".to_string(),
            location: location.clone(),
            code: ValidationErrorCode::MissingGroupBy,
        });
    }
}
```

```rust
// ecsdb-query/src/validation/schema.rs

use super::*;
use std::collections::HashMap;

/// Validator that checks queries against a schema registry
pub struct SchemaValidator {
    /// Known components and their schemas
    components: HashMap<String, ComponentInfo>,
}

struct ComponentInfo {
    properties: HashMap<String, PropertyType>,
    deprecated: bool,
}

impl SchemaValidator {
    pub fn new() -> Self {
        Self {
            components: HashMap::new(),
        }
    }

    pub fn register_component(
        &mut self,
        name: impl Into<String>,
        properties: HashMap<String, PropertyType>,
    ) {
        self.components.insert(
            name.into(),
            ComponentInfo {
                properties,
                deprecated: false,
            },
        );
    }

    pub fn mark_deprecated(&mut self, name: &str) {
        if let Some(info) = self.components.get_mut(name) {
            info.deprecated = true;
        }
    }
}

impl Default for SchemaValidator {
    fn default() -> Self {
        Self::new()
    }
}

impl QueryValidator for SchemaValidator {
    fn validate(&self, query: &QueryAst) -> ValidationResult {
        let mut result = validate_structure(query);
        self.validate_against_schema(query, &mut result, Location::json_path(""));
        result
    }

    fn component_exists(&self, name: &str) -> bool {
        self.components.contains_key(name)
    }

    fn property_type(&self, component: &str, path: &PropertyPath) -> Option<PropertyType> {
        let info = self.components.get(component)?;

        let key = path.to_dotted();
        info.properties.get(&key).cloned()
    }
}

impl SchemaValidator {
    fn validate_against_schema(
        &self,
        query: &QueryAst,
        result: &mut ValidationResult,
        location: Location,
    ) {
        match query {
            QueryAst::Component { name, predicates } => {
                self.validate_component(name, predicates, result, &location);
            }
            QueryAst::And(children) | QueryAst::Or(children) => {
                for (i, child) in children.iter().enumerate() {
                    let op = if matches!(query, QueryAst::And(_)) { "$and" } else { "$or" };
                    let child_loc = Location::json_path(format!("{}[{}]", op, i));
                    self.validate_against_schema(child, result, child_loc);
                }
            }
            QueryAst::Not(inner) => {
                self.validate_against_schema(inner, result, Location::json_path("$not"));
            }
            QueryAst::HasChild { query, .. } => {
                self.validate_against_schema(query, result, Location::json_path("$child"));
            }
            QueryAst::HasParent { query, .. } => {
                self.validate_against_schema(query, result, Location::json_path("$parent"));
            }
            QueryAst::AsOf { query, .. } => {
                self.validate_against_schema(query, result, location);
            }
            QueryAst::During { query, .. } => {
                self.validate_against_schema(query, result, location);
            }
            QueryAst::Aggregate { source, spec } => {
                self.validate_against_schema(source, result, location.clone());
                self.validate_aggregate_schema(spec, result, &location);
            }
            QueryAst::Changed { components, .. } => {
                if let Some(comps) = components {
                    for comp in comps {
                        if !self.component_exists(comp) {
                            result.add_error(ValidationError::unknown_component(
                                comp,
                                location.clone(),
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn validate_component(
        &self,
        name: &str,
        predicates: &[ComponentPredicate],
        result: &mut ValidationResult,
        location: &Location,
    ) {
        if !self.component_exists(name) {
            result.add_error(ValidationError::unknown_component(name, location.clone()));
            return;
        }

        if let Some(info) = self.components.get(name) {
            if info.deprecated {
                result.add_warning(ValidationWarning {
                    message: format!("component '{}' is deprecated", name),
                    location: location.clone(),
                    code: WarningCode::DeprecatedComponent,
                });
            }
        }

        for pred in predicates {
            self.validate_property_predicate(name, &pred.path, &pred.predicate, result, location);
        }
    }

    fn validate_property_predicate(
        &self,
        component: &str,
        path: &PropertyPath,
        predicate: &PropertyPredicate,
        result: &mut ValidationResult,
        location: &Location,
    ) {
        let prop_type = match self.property_type(component, path) {
            Some(t) => t,
            None => {
                result.add_error(ValidationError::unknown_property(
                    component,
                    &path.to_dotted(),
                    location.clone(),
                ));
                return;
            }
        };

        match predicate {
            PropertyPredicate::Gt(_)
            | PropertyPredicate::Gte(_)
            | PropertyPredicate::Lt(_)
            | PropertyPredicate::Lte(_) => {
                if !prop_type.is_comparable() {
                    result.add_error(ValidationError::type_mismatch(
                        "comparable type",
                        &format!("{:?}", prop_type),
                        location.clone(),
                    ));
                }
            }
            PropertyPredicate::Ilike(_) => {
                if prop_type != PropertyType::String {
                    result.add_error(ValidationError::type_mismatch(
                        "string",
                        &format!("{:?}", prop_type),
                        location.clone(),
                    ));
                }
            }
            PropertyPredicate::And(preds) => {
                for p in preds {
                    self.validate_property_predicate(component, path, p, result, location);
                }
            }
            _ => {}
        }
    }

    fn validate_aggregate_schema(
        &self,
        spec: &AggregateSpec,
        result: &mut ValidationResult,
        location: &Location,
    ) {
        for selection in &spec.selections {
            self.validate_selection(&selection.expr, result, location);
        }

        for group in &spec.group_by {
            self.validate_property_ref(&group.property, result, location);
        }
    }

    fn validate_selection(
        &self,
        expr: &SelectionExpr,
        result: &mut ValidationResult,
        location: &Location,
    ) {
        match expr {
            SelectionExpr::Aggregate(op) => {
                self.validate_aggregate_op(op, result, location);
            }
            SelectionExpr::Property { component, path } => {
                if !self.component_exists(component) {
                    result.add_error(ValidationError::unknown_component(component, location.clone()));
                } else if self.property_type(component, path).is_none() {
                    result.add_error(ValidationError::unknown_property(
                        component,
                        &path.to_dotted(),
                        location.clone(),
                    ));
                }
            }
            SelectionExpr::Literal(_) => {}
        }
    }

    fn validate_aggregate_op(
        &self,
        op: &AggregateOp,
        result: &mut ValidationResult,
        location: &Location,
    ) {
        match op {
            AggregateOp::Sum(prop) | AggregateOp::Avg(prop) => {
                self.validate_property_ref(prop, result, location);
                if let Some(prop_type) = self.property_type(&prop.component, &prop.path) {
                    if !prop_type.is_numeric() {
                        result.add_error(ValidationError::type_mismatch(
                            "numeric",
                            &format!("{:?}", prop_type),
                            location.clone(),
                        ));
                    }
                }
            }
            AggregateOp::Min(prop) | AggregateOp::Max(prop) => {
                self.validate_property_ref(prop, result, location);
            }
            AggregateOp::Count { distinct } => {
                if let Some(prop) = distinct {
                    self.validate_property_ref(prop, result, location);
                }
            }
            AggregateOp::Collect { property, .. } => {
                self.validate_property_ref(property, result, location);
            }
        }
    }

    fn validate_property_ref(
        &self,
        prop: &PropertyRef,
        result: &mut ValidationResult,
        location: &Location,
    ) {
        if !self.component_exists(&prop.component) {
            result.add_error(ValidationError::unknown_component(&prop.component, location.clone()));
        } else if self.property_type(&prop.component, &prop.path).is_none() {
            result.add_error(ValidationError::unknown_property(
                &prop.component,
                &prop.path.to_dotted(),
                location.clone(),
            ));
        }
    }
}
```

### Implementation Notes
- Validation is separate from parsing to allow queries against dynamic schemas
- All errors are collected, not just the first one
- Warnings don't prevent query execution but may indicate issues
- Schema validation is optional; structural validation is always available
- Property types are derived from JSON Schema definitions
- Aggregate validation ensures type safety for functions like sum/avg

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-query/src/validation/mod.rs` | Create | Validation entry point |
| `ecsdb-query/src/validation/schema.rs` | Create | Schema-aware validator |
| `ecsdb-query/src/lib.rs` | Modify | Export validation types |

## Testing Requirements
- [ ] Unit tests for structural validation
- [ ] Unit tests for schema validation
- [ ] Tests for unknown component detection
- [ ] Tests for unknown property detection
- [ ] Tests for type mismatch detection
- [ ] Tests for aggregate validation
- [ ] Tests for warning generation
- [ ] Integration tests with schema registry

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for public types
- [ ] Code reviewed
