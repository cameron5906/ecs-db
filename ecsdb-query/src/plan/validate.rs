//! Schema-aware plan validation.
//!
//! This module integrates the Schema Registry with the Query Planner to enable:
//! - Component name validation against registered schemas
//! - Property path validation for nested fields
//! - Type inference for expressions
//! - Deprecation handling
//! - Schema version tracking for temporal queries
//!
//! # Overview
//!
//! The [`SchemaAwarePlanner`] wraps a [`SchemaRegistry`] and provides methods
//! to validate query plans against the registered component schemas. It produces
//! a [`ValidatedPlan`] that includes resolved schema information.
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_query::plan::validate::{SchemaAwarePlanner, ValidatedPlan};
//! use ecsdb_query::plan::PlanSet;
//! use ecsdb_schema::SchemaRegistry;
//! use std::sync::Arc;
//!
//! async fn validate_plan(
//!     registry: Arc<dyn SchemaRegistry>,
//!     plan: &PlanSet,
//! ) -> Result<ValidatedPlan, SchemaValidationError> {
//!     let planner = SchemaAwarePlanner::new(registry)
//!         .reject_deprecated(true);
//!     planner.validate_plan(plan).await
//! }
//! ```

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use ecsdb_schema::{ComponentSchema, SchemaRegistry, SchemaVersion};
use thiserror::Error;

use crate::plan::expression::{IrExpression, PropertyAccess};
use crate::plan::schema::{get_property_type_from_schema, is_valid_property_path};
use crate::plan::PlanSet;
use crate::validation::PropertyType;

/// Errors that can occur during schema-aware plan validation.
#[derive(Debug, Error)]
pub enum SchemaValidationError {
    /// Referenced component is not registered in the schema registry.
    #[error("unknown component: {0}")]
    UnknownComponent(String),

    /// Property path does not exist in the component schema.
    #[error("unknown property: {component}.{property}")]
    UnknownProperty {
        /// Component name
        component: String,
        /// Property path that was not found
        property: String,
    },

    /// Type mismatch between expected and actual types.
    #[error("type mismatch in {component}.{property}: expected {expected}, got {actual}")]
    TypeMismatch {
        /// Component name
        component: String,
        /// Property path
        property: String,
        /// Expected type
        expected: PropertyType,
        /// Actual type found
        actual: PropertyType,
    },

    /// Invalid property path syntax or structure.
    #[error("invalid property path: {0}")]
    InvalidPropertyPath(String),

    /// Component schema is deprecated and rejection is enabled.
    #[error("component {0} is deprecated")]
    ComponentDeprecated(String),

    /// Requested schema version was not found.
    #[error("schema version not found: {component}@{version}")]
    SchemaVersionNotFound {
        /// Component name
        component: String,
        /// Version that was not found
        version: SchemaVersion,
    },

    /// Error from the underlying schema registry.
    #[error("schema registry error: {0}")]
    RegistryError(#[from] ecsdb_schema::SchemaError),
}

/// A query plan that has been validated against the schema registry.
///
/// Contains the original plan along with resolved schema information
/// that can be used by the query executor and optimizer.
#[derive(Debug, Clone)]
pub struct ValidatedPlan {
    /// The original query plan.
    pub plan: PlanSet,
    /// Schemas for all referenced components.
    pub component_schemas: HashMap<String, ComponentSchema>,
    /// Inferred types for property references (key: "Component.property.path").
    pub property_types: HashMap<String, PropertyType>,
}

impl ValidatedPlan {
    /// Creates a new validated plan with empty metadata.
    pub fn new(plan: PlanSet) -> Self {
        Self {
            plan,
            component_schemas: HashMap::new(),
            property_types: HashMap::new(),
        }
    }

    /// Gets the schema for a component.
    pub fn get_schema(&self, component: &str) -> Option<&ComponentSchema> {
        self.component_schemas.get(component)
    }

    /// Gets the inferred type for a property reference.
    pub fn get_property_type(&self, component: &str, property: &str) -> Option<&PropertyType> {
        let key = format!("{}.{}", component, property);
        self.property_types.get(&key)
    }

    /// Checks if a component was validated.
    pub fn has_component(&self, component: &str) -> bool {
        self.component_schemas.contains_key(component)
    }
}

/// Schema-aware query plan validator.
///
/// Wraps a [`SchemaRegistry`] and provides validation of query plans
/// against registered component schemas.
pub struct SchemaAwarePlanner {
    registry: Arc<dyn SchemaRegistry>,
    reject_deprecated: bool,
    allow_dynamic: bool,
}

impl SchemaAwarePlanner {
    /// Creates a new schema-aware planner with the given registry.
    pub fn new(registry: Arc<dyn SchemaRegistry>) -> Self {
        Self {
            registry,
            reject_deprecated: false,
            allow_dynamic: false,
        }
    }

    /// Configure whether to reject deprecated schemas.
    ///
    /// When enabled, validation fails if a query references a deprecated
    /// component schema.
    pub fn reject_deprecated(mut self, reject: bool) -> Self {
        self.reject_deprecated = reject;
        self
    }

    /// Configure whether to allow dynamic (unregistered) components.
    ///
    /// When enabled, components not found in the registry are allowed
    /// and treated as having an "any" schema.
    pub fn allow_dynamic(mut self, allow: bool) -> Self {
        self.allow_dynamic = allow;
        self
    }

    /// Validates a query plan against the schema registry.
    ///
    /// This traverses the entire plan tree, validating each component
    /// reference and property access against the registered schemas.
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - A component is not registered (unless `allow_dynamic` is true)
    /// - A property path is invalid for its component
    /// - A deprecated component is referenced (if `reject_deprecated` is true)
    pub async fn validate_plan(
        &self,
        plan: &PlanSet,
    ) -> Result<ValidatedPlan, SchemaValidationError> {
        // Phase 1: Collect all component names and property paths (sync)
        let mut collector = ReferenceCollector::new();
        collector.collect_from_plan(plan);

        // Phase 2: Fetch all schemas at once (async)
        let mut resolved_schemas = HashMap::new();
        for component_name in &collector.components {
            let schema = self.get_component_schema(component_name).await?;
            match schema {
                Some(s) => {
                    resolved_schemas.insert(component_name.clone(), s);
                }
                None if self.allow_dynamic => {
                    // Dynamic component - allowed but not added to schemas
                }
                None => {
                    return Err(SchemaValidationError::UnknownComponent(
                        component_name.clone(),
                    ));
                }
            }
        }

        // Phase 3: Validate property paths and infer types (sync)
        let mut resolved_types = HashMap::new();
        for (component, property_path) in &collector.properties {
            let key = format!("{}.{}", component, property_path);

            if let Some(schema) = resolved_schemas.get(component) {
                let path: Vec<String> = property_path.split('.').map(String::from).collect();

                if !is_valid_property_path(&schema.schema, &path) {
                    return Err(SchemaValidationError::UnknownProperty {
                        component: component.clone(),
                        property: property_path.clone(),
                    });
                }

                let prop_type =
                    get_property_type_from_schema(&schema.schema, &path).unwrap_or(PropertyType::Any);
                resolved_types.insert(key, prop_type);
            } else if self.allow_dynamic {
                // Dynamic component - assume Any type for properties
                resolved_types.insert(key, PropertyType::Any);
            }
        }

        Ok(ValidatedPlan {
            plan: plan.clone(),
            component_schemas: resolved_schemas,
            property_types: resolved_types,
        })
    }

    /// Gets the latest schema for a component.
    ///
    /// Handles deprecation checking based on planner configuration.
    pub async fn get_component_schema(
        &self,
        name: &str,
    ) -> Result<Option<ComponentSchema>, SchemaValidationError> {
        let schema = self.registry.get(name).await?;

        if let Some(ref s) = schema {
            if self.reject_deprecated && s.is_deprecated() {
                return Err(SchemaValidationError::ComponentDeprecated(name.to_string()));
            }
        }

        Ok(schema)
    }

    /// Gets a specific version of a component schema.
    ///
    /// Used for temporal queries that need historical schema versions.
    pub async fn get_component_schema_version(
        &self,
        name: &str,
        version: &SchemaVersion,
    ) -> Result<ComponentSchema, SchemaValidationError> {
        let schema = self.registry.get_version(name, version).await?;

        schema.ok_or_else(|| SchemaValidationError::SchemaVersionNotFound {
            component: name.to_string(),
            version: version.clone(),
        })
    }

    /// Validates a property path against a component schema.
    ///
    /// Returns the inferred type of the property.
    pub async fn validate_property(
        &self,
        component: &str,
        property_path: &str,
    ) -> Result<PropertyType, SchemaValidationError> {
        let schema = self.get_component_schema(component).await?;

        match schema {
            Some(s) => {
                let path: Vec<String> = property_path.split('.').map(String::from).collect();

                if !is_valid_property_path(&s.schema, &path) {
                    return Err(SchemaValidationError::UnknownProperty {
                        component: component.to_string(),
                        property: property_path.to_string(),
                    });
                }

                Ok(get_property_type_from_schema(&s.schema, &path).unwrap_or(PropertyType::Any))
            }
            None if self.allow_dynamic => Ok(PropertyType::Any),
            None => Err(SchemaValidationError::UnknownComponent(
                component.to_string(),
            )),
        }
    }
}

/// Collects component and property references from a plan tree.
///
/// This performs a synchronous traversal using a worklist to avoid
/// recursive async issues.
struct ReferenceCollector {
    /// Set of component names referenced.
    components: HashSet<String>,
    /// Set of (component, property_path) pairs referenced.
    properties: HashSet<(String, String)>,
}

impl ReferenceCollector {
    fn new() -> Self {
        Self {
            components: HashSet::new(),
            properties: HashSet::new(),
        }
    }

    fn collect_from_plan(&mut self, plan: &PlanSet) {
        let mut worklist = vec![plan];

        while let Some(current) = worklist.pop() {
            match current {
                PlanSet::Base | PlanSet::IdScan(_) => {}

                PlanSet::ComponentFilter {
                    component,
                    predicates,
                } => {
                    self.components.insert(component.name.clone());
                    for pred in predicates {
                        let property_path = pred.path.to_dotted();
                        self.properties
                            .insert((component.name.clone(), property_path));
                    }
                }

                PlanSet::Union(sets) | PlanSet::Intersect(sets) => {
                    for set in sets {
                        worklist.push(set);
                    }
                }

                PlanSet::Except { left, right } => {
                    worklist.push(left);
                    worklist.push(right);
                }

                PlanSet::HasRelationship { child_set, .. } => {
                    worklist.push(child_set);
                }

                PlanSet::AsOf { inner, .. } | PlanSet::During { inner, .. } => {
                    worklist.push(inner);
                }

                PlanSet::OwnedBy { inner, .. } | PlanSet::CreatedBy { inner, .. } => {
                    worklist.push(inner);
                }

                PlanSet::Changed { components, .. } => {
                    if let Some(component_names) = components {
                        for name in component_names {
                            self.components.insert(name.clone());
                        }
                    }
                }

                PlanSet::Aggregate {
                    source,
                    selections,
                    group_by,
                } => {
                    worklist.push(source);

                    for sel in selections {
                        if !sel.component.is_empty() {
                            self.components.insert(sel.component.clone());
                            if !sel.property.is_empty() {
                                let property_path = sel.property.to_dotted();
                                self.properties
                                    .insert((sel.component.clone(), property_path));
                            }
                        }
                    }

                    for group in group_by {
                        self.components.insert(group.component.clone());
                        let property_path = group.property.to_dotted();
                        self.properties
                            .insert((group.component.clone(), property_path));
                    }
                }

                PlanSet::Filter { source, condition } => {
                    worklist.push(source);
                    self.collect_from_expression(condition);
                }

                PlanSet::IndexScan {
                    component,
                    index_predicates,
                    residual_predicates,
                    ..
                } => {
                    self.components.insert(component.name.clone());
                    for pred in index_predicates {
                        let property_path = pred.path.to_dotted();
                        self.properties
                            .insert((component.name.clone(), property_path));
                    }
                    for pred in residual_predicates {
                        let property_path = pred.path.to_dotted();
                        self.properties
                            .insert((component.name.clone(), property_path));
                    }
                }
            }
        }
    }

    fn collect_from_expression(&mut self, expr: &IrExpression) {
        let mut expr_worklist = vec![expr];

        while let Some(current) = expr_worklist.pop() {
            match current {
                IrExpression::Property(prop) => {
                    self.collect_from_property_access(prop);
                }

                IrExpression::Comparison { left, right, .. } => {
                    expr_worklist.push(left);
                    expr_worklist.push(right);
                }

                IrExpression::Logical { operands, .. } => {
                    for operand in operands {
                        expr_worklist.push(operand);
                    }
                }

                IrExpression::Arithmetic { left, right, .. } => {
                    expr_worklist.push(left);
                    expr_worklist.push(right);
                }

                IrExpression::Function { args, .. } => {
                    for arg in args {
                        expr_worklist.push(arg);
                    }
                }

                IrExpression::Aggregate { arg, .. } => {
                    if let Some(a) = arg {
                        expr_worklist.push(a);
                    }
                }

                IrExpression::Case {
                    operand,
                    branches,
                    else_result,
                } => {
                    if let Some(op) = operand {
                        expr_worklist.push(op);
                    }
                    for branch in branches {
                        expr_worklist.push(&branch.condition);
                        expr_worklist.push(&branch.result);
                    }
                    if let Some(e) = else_result {
                        expr_worklist.push(e);
                    }
                }

                IrExpression::IsNull { expr, .. } | IrExpression::Cast { expr, .. } => {
                    expr_worklist.push(expr);
                }

                IrExpression::InList { expr, list, .. } => {
                    expr_worklist.push(expr);
                    for item in list {
                        expr_worklist.push(item);
                    }
                }

                IrExpression::Between {
                    expr, low, high, ..
                } => {
                    expr_worklist.push(expr);
                    expr_worklist.push(low);
                    expr_worklist.push(high);
                }

                IrExpression::Like { expr, .. } => {
                    expr_worklist.push(expr);
                }

                IrExpression::Subquery { plan, .. } => {
                    self.collect_from_plan(plan);
                }

                IrExpression::Literal(_) | IrExpression::EntityId | IrExpression::Parameter { .. } => {
                }
            }
        }
    }

    fn collect_from_property_access(&mut self, prop: &PropertyAccess) {
        self.components.insert(prop.component.clone());
        if !prop.path.is_empty() {
            let property_path = prop.path.join(".");
            self.properties
                .insert((prop.component.clone(), property_path));
        }
    }
}

/// Trait for objects that can provide schema validation.
///
/// This allows different validation strategies to be plugged in.
#[async_trait]
pub trait PlanSchemaValidator: Send + Sync {
    /// Validates a plan and returns a validated plan with metadata.
    async fn validate(&self, plan: &PlanSet) -> Result<ValidatedPlan, SchemaValidationError>;
}

#[async_trait]
impl PlanSchemaValidator for SchemaAwarePlanner {
    async fn validate(&self, plan: &PlanSet) -> Result<ValidatedPlan, SchemaValidationError> {
        self.validate_plan(plan).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::expression::{ComparisonOp, IrExpression};
    use crate::plan::{ComponentRef, Predicate, PredicateOp, PredicateValue, PropertyPath};
    use ecsdb_schema::{ListOptions, SchemaError, SchemaId, SchemaInfo, ValidationResult};
    use serde_json::{json, Value as JsonValue};
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// Mock schema registry for testing.
    struct MockSchemaRegistry {
        schemas: Mutex<HashMap<String, ComponentSchema>>,
    }

    impl MockSchemaRegistry {
        fn new() -> Self {
            Self {
                schemas: Mutex::new(HashMap::new()),
            }
        }

        fn with_schema(self, name: &str, schema_json: JsonValue) -> Self {
            let schema = ComponentSchema::new(name, schema_json);
            self.schemas
                .lock()
                .unwrap()
                .insert(name.to_string(), schema);
            self
        }

        fn with_deprecated_schema(self, name: &str, schema_json: JsonValue) -> Self {
            let mut schema = ComponentSchema::new(name, schema_json);
            schema.deprecate();
            self.schemas
                .lock()
                .unwrap()
                .insert(name.to_string(), schema);
            self
        }
    }

    #[async_trait]
    impl SchemaRegistry for MockSchemaRegistry {
        async fn register(&self, schema: ComponentSchema) -> Result<SchemaId, SchemaError> {
            let id = schema.id();
            self.schemas
                .lock()
                .unwrap()
                .insert(schema.name.clone(), schema);
            Ok(id)
        }

        async fn get(&self, name: &str) -> Result<Option<ComponentSchema>, SchemaError> {
            Ok(self.schemas.lock().unwrap().get(name).cloned())
        }

        async fn get_version(
            &self,
            name: &str,
            version: &SchemaVersion,
        ) -> Result<Option<ComponentSchema>, SchemaError> {
            let schemas = self.schemas.lock().unwrap();
            let schema = schemas.get(name);
            Ok(schema.filter(|s| &s.version == version).cloned())
        }

        async fn list(&self, _options: ListOptions) -> Result<Vec<SchemaInfo>, SchemaError> {
            let schemas = self.schemas.lock().unwrap();
            Ok(schemas
                .values()
                .map(|s| SchemaInfo::from_schema(s))
                .collect())
        }

        async fn list_versions(&self, name: &str) -> Result<Vec<SchemaVersion>, SchemaError> {
            let schemas = self.schemas.lock().unwrap();
            Ok(schemas
                .get(name)
                .map(|s| vec![s.version.clone()])
                .unwrap_or_default())
        }

        async fn deprecate(&self, name: &str, _version: &SchemaVersion) -> Result<(), SchemaError> {
            let mut schemas = self.schemas.lock().unwrap();
            if let Some(schema) = schemas.get_mut(name) {
                schema.deprecate();
            }
            Ok(())
        }

        async fn validate(
            &self,
            name: &str,
            _data: &JsonValue,
        ) -> Result<ValidationResult, SchemaError> {
            let schema_id = SchemaId::initial(name);
            Ok(ValidationResult::valid(schema_id))
        }

        async fn validate_version(
            &self,
            name: &str,
            version: &SchemaVersion,
            _data: &JsonValue,
        ) -> Result<ValidationResult, SchemaError> {
            let schema_id = SchemaId::new(name, version.clone());
            Ok(ValidationResult::valid(schema_id))
        }
    }

    fn position_schema() -> JsonValue {
        json!({
            "type": "object",
            "properties": {
                "x": {"type": "number"},
                "y": {"type": "number"},
                "z": {"type": "number"}
            },
            "required": ["x", "y"]
        })
    }

    fn health_schema() -> JsonValue {
        json!({
            "type": "object",
            "properties": {
                "current": {"type": "integer"},
                "max": {"type": "integer"}
            },
            "required": ["current", "max"]
        })
    }

    fn nested_schema() -> JsonValue {
        json!({
            "type": "object",
            "properties": {
                "metadata": {
                    "type": "object",
                    "properties": {
                        "tags": {
                            "type": "array",
                            "items": {"type": "string"}
                        },
                        "priority": {"type": "integer"}
                    }
                }
            }
        })
    }

    #[tokio::test]
    async fn test_validate_plan_valid_component() {
        let registry = Arc::new(
            MockSchemaRegistry::new().with_schema("Position", position_schema()),
        );

        let planner = SchemaAwarePlanner::new(registry);
        let plan = PlanSet::component_filter(ComponentRef::new("Position"), vec![]);

        let result = planner.validate_plan(&plan).await;
        assert!(result.is_ok());

        let validated = result.unwrap();
        assert!(validated.has_component("Position"));
    }

    #[tokio::test]
    async fn test_validate_plan_unknown_component() {
        let registry = Arc::new(MockSchemaRegistry::new());
        let planner = SchemaAwarePlanner::new(registry);
        let plan = PlanSet::component_filter(ComponentRef::new("Unknown"), vec![]);

        let result = planner.validate_plan(&plan).await;
        assert!(result.is_err());

        match result.unwrap_err() {
            SchemaValidationError::UnknownComponent(name) => {
                assert_eq!(name, "Unknown");
            }
            e => panic!("Expected UnknownComponent, got {:?}", e),
        }
    }

    #[tokio::test]
    async fn test_validate_plan_with_predicate() {
        let registry = Arc::new(
            MockSchemaRegistry::new().with_schema("Position", position_schema()),
        );

        let planner = SchemaAwarePlanner::new(registry);
        let plan = PlanSet::component_filter(
            ComponentRef::new("Position"),
            vec![Predicate::gt("x", 0i64)],
        );

        let result = planner.validate_plan(&plan).await;
        assert!(result.is_ok());

        let validated = result.unwrap();
        assert!(validated.property_types.contains_key("Position.x"));
    }

    #[tokio::test]
    async fn test_validate_plan_unknown_property() {
        let registry = Arc::new(
            MockSchemaRegistry::new().with_schema(
                "Position",
                json!({
                    "type": "object",
                    "properties": {
                        "x": {"type": "number"}
                    },
                    "additionalProperties": false
                }),
            ),
        );

        let planner = SchemaAwarePlanner::new(registry);
        let plan = PlanSet::component_filter(
            ComponentRef::new("Position"),
            vec![Predicate::gt("unknown_field", 0i64)],
        );

        let result = planner.validate_plan(&plan).await;
        assert!(result.is_err());

        match result.unwrap_err() {
            SchemaValidationError::UnknownProperty {
                component,
                property,
            } => {
                assert_eq!(component, "Position");
                assert_eq!(property, "unknown_field");
            }
            e => panic!("Expected UnknownProperty, got {:?}", e),
        }
    }

    #[tokio::test]
    async fn test_validate_plan_nested_property() {
        let registry =
            Arc::new(MockSchemaRegistry::new().with_schema("Complex", nested_schema()));

        let planner = SchemaAwarePlanner::new(registry);
        let plan = PlanSet::component_filter(
            ComponentRef::new("Complex"),
            vec![Predicate::new(
                PropertyPath::from_dotted("metadata.priority"),
                PredicateOp::Gt,
                PredicateValue::Integer(5),
            )],
        );

        let result = planner.validate_plan(&plan).await;
        assert!(result.is_ok());

        let validated = result.unwrap();
        assert!(validated
            .property_types
            .contains_key("Complex.metadata.priority"));
        assert_eq!(
            validated.property_types.get("Complex.metadata.priority"),
            Some(&PropertyType::Integer)
        );
    }

    #[tokio::test]
    async fn test_validate_expression_property_ref() {
        let registry = Arc::new(
            MockSchemaRegistry::new()
                .with_schema("Position", position_schema())
                .with_schema("Health", health_schema()),
        );

        let planner = SchemaAwarePlanner::new(registry);
        let condition = IrExpression::compare(
            IrExpression::field("Position", "x"),
            ComparisonOp::GreaterThan,
            IrExpression::literal(0i64),
        );
        let plan = PlanSet::filter(
            PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
            condition,
        );

        let result = planner.validate_plan(&plan).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_validate_expression_comparison() {
        let registry = Arc::new(
            MockSchemaRegistry::new().with_schema("Health", health_schema()),
        );

        let planner = SchemaAwarePlanner::new(registry);
        let condition = IrExpression::and(vec![
            IrExpression::gt(
                IrExpression::field("Health", "current"),
                IrExpression::literal(0i64),
            ),
            IrExpression::lte(
                IrExpression::field("Health", "current"),
                IrExpression::field("Health", "max"),
            ),
        ]);
        let plan = PlanSet::filter(
            PlanSet::component_filter(ComponentRef::new("Health"), vec![]),
            condition,
        );

        let result = planner.validate_plan(&plan).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_validate_plan_with_deprecated() {
        let registry = Arc::new(
            MockSchemaRegistry::new()
                .with_deprecated_schema("OldComponent", json!({"type": "object"})),
        );

        // Without reject_deprecated (default)
        let planner = SchemaAwarePlanner::new(registry.clone());
        let plan = PlanSet::component_filter(ComponentRef::new("OldComponent"), vec![]);
        assert!(planner.validate_plan(&plan).await.is_ok());

        // With reject_deprecated
        let planner = SchemaAwarePlanner::new(registry).reject_deprecated(true);
        let result = planner.validate_plan(&plan).await;
        assert!(result.is_err());

        match result.unwrap_err() {
            SchemaValidationError::ComponentDeprecated(name) => {
                assert_eq!(name, "OldComponent");
            }
            e => panic!("Expected ComponentDeprecated, got {:?}", e),
        }
    }

    #[tokio::test]
    async fn test_validate_plan_dynamic_mode() {
        let registry = Arc::new(MockSchemaRegistry::new());

        // Without allow_dynamic (default)
        let planner = SchemaAwarePlanner::new(registry.clone());
        let plan = PlanSet::component_filter(ComponentRef::new("Dynamic"), vec![]);
        assert!(planner.validate_plan(&plan).await.is_err());

        // With allow_dynamic
        let planner = SchemaAwarePlanner::new(registry).allow_dynamic(true);
        assert!(planner.validate_plan(&plan).await.is_ok());
    }

    #[tokio::test]
    async fn test_validate_plan_union() {
        let registry = Arc::new(
            MockSchemaRegistry::new()
                .with_schema("Position", position_schema())
                .with_schema("Health", health_schema()),
        );

        let planner = SchemaAwarePlanner::new(registry);
        let plan = PlanSet::union(vec![
            PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
            PlanSet::component_filter(ComponentRef::new("Health"), vec![]),
        ]);

        let result = planner.validate_plan(&plan).await;
        assert!(result.is_ok());

        let validated = result.unwrap();
        assert!(validated.has_component("Position"));
        assert!(validated.has_component("Health"));
    }

    #[tokio::test]
    async fn test_validate_plan_intersect() {
        let registry = Arc::new(
            MockSchemaRegistry::new()
                .with_schema("Position", position_schema())
                .with_schema("Health", health_schema()),
        );

        let planner = SchemaAwarePlanner::new(registry);
        let plan = PlanSet::intersect(vec![
            PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
            PlanSet::component_filter(ComponentRef::new("Health"), vec![]),
        ]);

        let result = planner.validate_plan(&plan).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_validate_plan_except() {
        let registry = Arc::new(
            MockSchemaRegistry::new()
                .with_schema("Entity", json!({"type": "object"}))
                .with_schema("Dead", json!({"type": "object"})),
        );

        let planner = SchemaAwarePlanner::new(registry);
        let plan = PlanSet::except(
            PlanSet::component_filter(ComponentRef::new("Entity"), vec![]),
            PlanSet::component_filter(ComponentRef::new("Dead"), vec![]),
        );

        let result = planner.validate_plan(&plan).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_validate_plan_temporal() {
        let registry = Arc::new(
            MockSchemaRegistry::new().with_schema("Position", position_schema()),
        );

        let planner = SchemaAwarePlanner::new(registry);
        let plan = PlanSet::as_of(
            1000,
            PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
        );

        let result = planner.validate_plan(&plan).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_validate_expression_nested() {
        let registry =
            Arc::new(MockSchemaRegistry::new().with_schema("Complex", nested_schema()));

        let planner = SchemaAwarePlanner::new(registry);
        let condition = IrExpression::gt(
            IrExpression::property("Complex", vec!["metadata".into(), "priority".into()]),
            IrExpression::literal(5i64),
        );
        let plan = PlanSet::filter(
            PlanSet::component_filter(ComponentRef::new("Complex"), vec![]),
            condition,
        );

        let result = planner.validate_plan(&plan).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_validated_plan_get_property_type() {
        let registry = Arc::new(
            MockSchemaRegistry::new().with_schema("Position", position_schema()),
        );

        let planner = SchemaAwarePlanner::new(registry);
        let plan = PlanSet::component_filter(
            ComponentRef::new("Position"),
            vec![Predicate::gt("x", 0i64)],
        );

        let validated = planner.validate_plan(&plan).await.unwrap();
        assert_eq!(
            validated.get_property_type("Position", "x"),
            Some(&PropertyType::Float)
        );
        assert_eq!(validated.get_property_type("Position", "unknown"), None);
    }

    #[tokio::test]
    async fn test_validate_plan_aggregate() {
        let registry = Arc::new(
            MockSchemaRegistry::new()
                .with_schema("Score", json!({
                    "type": "object",
                    "properties": {
                        "points": {"type": "integer"},
                        "team": {"type": "string"}
                    }
                })),
        );

        let planner = SchemaAwarePlanner::new(registry);
        let plan = PlanSet::aggregate(
            PlanSet::component_filter(ComponentRef::new("Score"), vec![]),
            vec![crate::plan::Selection::sum("Score", "points")],
            vec![crate::plan::GroupByExpr::new("Score", "team")],
        );

        let result = planner.validate_plan(&plan).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_validate_schema_version_not_found() {
        let registry = Arc::new(
            MockSchemaRegistry::new().with_schema("Position", position_schema()),
        );

        let planner = SchemaAwarePlanner::new(registry);
        let result = planner
            .get_component_schema_version("Position", &SchemaVersion::new(99, 0, 0))
            .await;

        assert!(result.is_err());
        match result.unwrap_err() {
            SchemaValidationError::SchemaVersionNotFound { component, version } => {
                assert_eq!(component, "Position");
                assert_eq!(version, SchemaVersion::new(99, 0, 0));
            }
            e => panic!("Expected SchemaVersionNotFound, got {:?}", e),
        }
    }

    #[test]
    fn test_reference_collector_basic() {
        let plan = PlanSet::component_filter(
            ComponentRef::new("Position"),
            vec![Predicate::gt("x", 0i64)],
        );

        let mut collector = ReferenceCollector::new();
        collector.collect_from_plan(&plan);

        assert!(collector.components.contains("Position"));
        assert!(collector.properties.contains(&("Position".to_string(), "x".to_string())));
    }

    #[test]
    fn test_reference_collector_complex() {
        let condition = IrExpression::and(vec![
            IrExpression::field("Health", "current"),
            IrExpression::field("Position", "x"),
        ]);
        let plan = PlanSet::filter(
            PlanSet::union(vec![
                PlanSet::component_filter(ComponentRef::new("Position"), vec![]),
                PlanSet::component_filter(ComponentRef::new("Health"), vec![]),
            ]),
            condition,
        );

        let mut collector = ReferenceCollector::new();
        collector.collect_from_plan(&plan);

        assert!(collector.components.contains("Position"));
        assert!(collector.components.contains("Health"));
        assert!(collector.properties.contains(&("Position".to_string(), "x".to_string())));
        assert!(collector.properties.contains(&("Health".to_string(), "current".to_string())));
    }
}
