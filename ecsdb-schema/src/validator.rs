//! JSON Schema validation for component data.
//!
//! This module provides validation logic using the `jsonschema` crate with
//! support for JSON Schema draft-07.
//!
//! # Overview
//!
//! - [`CompiledSchema`]: Compiled JSON Schema for efficient repeated validation
//! - [`SchemaValidator`]: Cache of compiled schemas for component validation
//! - [`EntityValidationResult`]: Result of validating an entire entity
//! - [`EntityValidator`]: Validates entity state against multiple schemas
//! - [`CustomValidator`]: Extension point for business logic validation
//! - [`ValidationPipeline`]: Combines JSON Schema + custom validators

use std::collections::HashMap;
use std::sync::Arc;

use jsonschema::{Draft, JSONSchema};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::component::{ComponentSchema, SchemaId, SchemaVersion};
use crate::error::SchemaError;
use crate::validation::{ValidationError, ValidationResult};

// ============================================================================
// CompiledSchema
// ============================================================================

/// Compiled JSON Schema for efficient repeated validation.
///
/// Compiling a JSON Schema is expensive, so this type caches the compiled
/// validator for repeated use.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::{ComponentSchema, CompiledSchema};
/// use serde_json::json;
///
/// let schema = ComponentSchema::new("Position", json!({
///     "type": "object",
///     "properties": {
///         "x": { "type": "number" },
///         "y": { "type": "number" }
///     },
///     "required": ["x", "y"]
/// }));
///
/// let compiled = CompiledSchema::compile(schema).unwrap();
///
/// // Valid data
/// assert!(compiled.is_valid(&json!({"x": 10, "y": 20})));
///
/// // Invalid data (missing required field)
/// assert!(!compiled.is_valid(&json!({"x": 10})));
/// ```
pub struct CompiledSchema {
    /// Original schema definition.
    pub source: ComponentSchema,
    /// Compiled validator (not serializable).
    validator: JSONSchema,
}

impl CompiledSchema {
    /// Compiles a component schema.
    ///
    /// Uses JSON Schema draft-07 for validation.
    pub fn compile(schema: ComponentSchema) -> Result<Self, SchemaError> {
        let validator = JSONSchema::options()
            .with_draft(Draft::Draft7)
            .compile(&schema.schema)
            .map_err(|e| SchemaError::InvalidSchema(e.to_string()))?;

        Ok(Self {
            source: schema,
            validator,
        })
    }

    /// Returns the schema ID.
    pub fn id(&self) -> SchemaId {
        self.source.id()
    }

    /// Returns the component name.
    pub fn name(&self) -> &str {
        &self.source.name
    }

    /// Returns the schema version.
    pub fn version(&self) -> &SchemaVersion {
        &self.source.version
    }

    /// Validates data against this compiled schema.
    ///
    /// Returns a `ValidationResult` with all validation errors.
    pub fn validate(&self, data: &JsonValue) -> ValidationResult {
        let schema_id = self.source.id();

        match self.validator.validate(data) {
            Ok(_) => ValidationResult::valid(schema_id),
            Err(errors) => {
                let validation_errors: Vec<ValidationError> = errors
                    .map(|error| {
                        let path = error.instance_path.to_string();
                        let path = if path.is_empty() {
                            "$".to_string()
                        } else {
                            path
                        };

                        ValidationError::new(path, error.to_string())
                    })
                    .collect();

                ValidationResult::invalid(schema_id, validation_errors)
            }
        }
    }

    /// Quick check if data is valid (no error details).
    ///
    /// This is faster than `validate()` when you don't need error details.
    pub fn is_valid(&self, data: &JsonValue) -> bool {
        self.validator.is_valid(data)
    }
}

impl std::fmt::Debug for CompiledSchema {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledSchema")
            .field("source", &self.source.id())
            .finish()
    }
}

// ============================================================================
// SchemaValidator
// ============================================================================

/// Validator for component data with compiled schema caching.
///
/// Caches compiled schemas by their ID (name@version) for efficient
/// repeated validation.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::{ComponentSchema, SchemaValidator};
/// use serde_json::json;
///
/// let mut validator = SchemaValidator::new();
///
/// let schema = ComponentSchema::new("Health", json!({
///     "type": "object",
///     "properties": {
///         "current": { "type": "integer", "minimum": 0 },
///         "max": { "type": "integer", "minimum": 1 }
///     },
///     "required": ["current", "max"]
/// }));
///
/// validator.add_schema(schema).unwrap();
///
/// let result = validator.validate_component("Health", "1.0.0", &json!({
///     "current": 100,
///     "max": 100
/// })).unwrap();
///
/// assert!(result.is_valid);
/// ```
#[derive(Default)]
pub struct SchemaValidator {
    /// Cache of compiled schemas by schema ID string.
    compiled_schemas: HashMap<String, Arc<CompiledSchema>>,
}

impl SchemaValidator {
    /// Creates a new empty validator.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a validator with pre-allocated capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            compiled_schemas: HashMap::with_capacity(capacity),
        }
    }

    /// Adds a schema to the validator.
    ///
    /// The schema is compiled and cached for efficient repeated validation.
    pub fn add_schema(&mut self, schema: ComponentSchema) -> Result<(), SchemaError> {
        let compiled = CompiledSchema::compile(schema)?;
        let key = compiled.source.id().to_string();
        self.compiled_schemas.insert(key, Arc::new(compiled));
        Ok(())
    }

    /// Adds multiple schemas to the validator.
    pub fn add_schemas(
        &mut self,
        schemas: impl IntoIterator<Item = ComponentSchema>,
    ) -> Result<(), SchemaError> {
        for schema in schemas {
            self.add_schema(schema)?;
        }
        Ok(())
    }

    /// Removes a schema from the validator.
    pub fn remove_schema(&mut self, name: &str, version: &SchemaVersion) -> bool {
        let key = format!("{}@{}", name, version);
        self.compiled_schemas.remove(&key).is_some()
    }

    /// Gets a compiled schema by name and version.
    pub fn get_schema(&self, name: &str, version: &SchemaVersion) -> Option<Arc<CompiledSchema>> {
        let key = format!("{}@{}", name, version);
        self.compiled_schemas.get(&key).cloned()
    }

    /// Gets a compiled schema by name and version string.
    pub fn get_schema_by_version_str(
        &self,
        name: &str,
        version: &str,
    ) -> Option<Arc<CompiledSchema>> {
        let key = format!("{}@{}", name, version);
        self.compiled_schemas.get(&key).cloned()
    }

    /// Checks if a schema is registered.
    pub fn has_schema(&self, name: &str, version: &SchemaVersion) -> bool {
        let key = format!("{}@{}", name, version);
        self.compiled_schemas.contains_key(&key)
    }

    /// Returns the number of registered schemas.
    pub fn schema_count(&self) -> usize {
        self.compiled_schemas.len()
    }

    /// Clears all registered schemas.
    pub fn clear(&mut self) {
        self.compiled_schemas.clear();
    }

    /// Validates a single component.
    pub fn validate_component(
        &self,
        component_name: &str,
        version: &str,
        data: &JsonValue,
    ) -> Result<ValidationResult, SchemaError> {
        let schema = self
            .get_schema_by_version_str(component_name, version)
            .ok_or_else(|| SchemaError::NotFound(format!("{}@{}", component_name, version)))?;

        Ok(schema.validate(data))
    }

    /// Validates a single component using SchemaVersion.
    pub fn validate_component_version(
        &self,
        component_name: &str,
        version: &SchemaVersion,
        data: &JsonValue,
    ) -> Result<ValidationResult, SchemaError> {
        let schema = self
            .get_schema(component_name, version)
            .ok_or_else(|| SchemaError::NotFound(format!("{}@{}", component_name, version)))?;

        Ok(schema.validate(data))
    }

    /// Quick check if component data is valid.
    pub fn is_valid(
        &self,
        component_name: &str,
        version: &str,
        data: &JsonValue,
    ) -> Result<bool, SchemaError> {
        let schema = self
            .get_schema_by_version_str(component_name, version)
            .ok_or_else(|| SchemaError::NotFound(format!("{}@{}", component_name, version)))?;

        Ok(schema.is_valid(data))
    }
}

impl std::fmt::Debug for SchemaValidator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SchemaValidator")
            .field("schema_count", &self.compiled_schemas.len())
            .finish()
    }
}

// ============================================================================
// EntityValidationResult
// ============================================================================

/// Result of validating an entire entity.
///
/// Aggregates validation results for all components in an entity,
/// including tracking of unknown components.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EntityValidationResult {
    /// Overall validity (false if any component invalid or unknown).
    pub is_valid: bool,
    /// Results per component (keyed by component name).
    pub component_results: HashMap<String, ValidationResult>,
    /// Unknown components found (not in registry).
    pub unknown_components: Vec<String>,
}

impl EntityValidationResult {
    /// Creates a new valid (empty) result.
    pub fn new() -> Self {
        Self {
            is_valid: true,
            component_results: HashMap::new(),
            unknown_components: Vec::new(),
        }
    }

    /// Adds a component validation result.
    pub fn add_component_result(&mut self, component: String, result: ValidationResult) {
        if !result.is_valid {
            self.is_valid = false;
        }
        self.component_results.insert(component, result);
    }

    /// Marks a component as unknown.
    pub fn add_unknown_component(&mut self, component: String) {
        self.is_valid = false;
        self.unknown_components.push(component);
    }

    /// Returns the total number of validation errors.
    pub fn error_count(&self) -> usize {
        let component_errors: usize = self
            .component_results
            .values()
            .map(|r| r.error_count())
            .sum();
        component_errors + self.unknown_components.len()
    }

    /// Returns all errors across all components.
    pub fn all_errors(&self) -> Vec<(String, &ValidationError)> {
        self.component_results
            .iter()
            .flat_map(|(name, result)| result.errors.iter().map(move |e| (name.clone(), e)))
            .collect()
    }

    /// Formats all errors for display.
    pub fn format_errors(&self) -> String {
        let mut output = String::new();

        for (component, error) in self.all_errors() {
            output.push_str(&format!("[{}] {}\n", component, error));
        }

        for unknown in &self.unknown_components {
            output.push_str(&format!("[{}] Unknown component\n", unknown));
        }

        output.trim_end().to_string()
    }

    /// Merges another result into this one.
    pub fn merge(&mut self, other: EntityValidationResult) {
        if !other.is_valid {
            self.is_valid = false;
        }

        for (name, result) in other.component_results {
            if let Some(existing) = self.component_results.get_mut(&name) {
                *existing = existing.clone().merge(result);
            } else {
                self.component_results.insert(name, result);
            }
        }

        self.unknown_components.extend(other.unknown_components);
    }
}

// ============================================================================
// EntityValidator
// ============================================================================

/// Validates entity state against component schemas.
///
/// Supports strict mode where unknown components are rejected.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::{ComponentSchema, EntityValidator};
/// use serde_json::json;
/// use std::collections::HashMap;
///
/// let mut validator = EntityValidator::new(true); // strict mode
///
/// validator.add_schema(ComponentSchema::new("Position", json!({
///     "type": "object",
///     "properties": {
///         "x": { "type": "number" },
///         "y": { "type": "number" }
///     },
///     "required": ["x", "y"]
/// }))).unwrap();
///
/// let mut components = HashMap::new();
/// components.insert("Position".to_string(), json!({"x": 10, "y": 20}));
///
/// let result = validator.validate_entity(&components, |name| {
///     if name == "Position" { Some("1.0.0".to_string()) } else { None }
/// });
///
/// assert!(result.is_valid);
/// ```
pub struct EntityValidator {
    /// Schema validator with compiled schemas.
    validator: SchemaValidator,
    /// Strict mode: reject unknown components.
    strict_mode: bool,
}

impl EntityValidator {
    /// Creates a new entity validator.
    ///
    /// If `strict_mode` is true, unknown components will cause validation to fail.
    pub fn new(strict_mode: bool) -> Self {
        Self {
            validator: SchemaValidator::new(),
            strict_mode,
        }
    }

    /// Creates a non-strict validator (unknown components ignored).
    pub fn permissive() -> Self {
        Self::new(false)
    }

    /// Creates a strict validator (unknown components rejected).
    pub fn strict() -> Self {
        Self::new(true)
    }

    /// Returns whether strict mode is enabled.
    pub fn is_strict(&self) -> bool {
        self.strict_mode
    }

    /// Sets strict mode.
    pub fn set_strict_mode(&mut self, strict: bool) {
        self.strict_mode = strict;
    }

    /// Adds a schema to the validator.
    pub fn add_schema(&mut self, schema: ComponentSchema) -> Result<(), SchemaError> {
        self.validator.add_schema(schema)
    }

    /// Adds multiple schemas.
    pub fn add_schemas(
        &mut self,
        schemas: impl IntoIterator<Item = ComponentSchema>,
    ) -> Result<(), SchemaError> {
        self.validator.add_schemas(schemas)
    }

    /// Gets the underlying schema validator.
    pub fn schema_validator(&self) -> &SchemaValidator {
        &self.validator
    }

    /// Gets a mutable reference to the underlying schema validator.
    pub fn schema_validator_mut(&mut self) -> &mut SchemaValidator {
        &mut self.validator
    }

    /// Validates an entity's component data.
    ///
    /// The `version_resolver` function maps component names to version strings.
    pub fn validate_entity(
        &self,
        components: &HashMap<String, JsonValue>,
        version_resolver: impl Fn(&str) -> Option<String>,
    ) -> EntityValidationResult {
        let mut result = EntityValidationResult::new();

        for (component_name, component_data) in components {
            match version_resolver(component_name) {
                Some(version) => {
                    match self
                        .validator
                        .validate_component(component_name, &version, component_data)
                    {
                        Ok(validation_result) => {
                            result.add_component_result(component_name.clone(), validation_result);
                        }
                        Err(e) => {
                            if self.strict_mode {
                                // In strict mode, schema not found is an error
                                let schema_id =
                                    SchemaId::new(component_name.clone(), SchemaVersion::initial());
                                let validation_result = ValidationResult::with_error(
                                    schema_id,
                                    ValidationError::new("$", e.to_string()),
                                );
                                result.add_component_result(component_name.clone(), validation_result);
                            } else {
                                result.add_unknown_component(component_name.clone());
                            }
                        }
                    }
                }
                None => {
                    if self.strict_mode {
                        result.add_unknown_component(component_name.clone());
                    }
                    // In non-strict mode, ignore components without version mapping
                }
            }
        }

        result
    }

    /// Validates an entity with a fixed version for all components.
    pub fn validate_entity_fixed_version(
        &self,
        components: &HashMap<String, JsonValue>,
        version: &str,
    ) -> EntityValidationResult {
        self.validate_entity(components, |_| Some(version.to_string()))
    }
}

impl Default for EntityValidator {
    fn default() -> Self {
        Self::permissive()
    }
}

impl std::fmt::Debug for EntityValidator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EntityValidator")
            .field("strict_mode", &self.strict_mode)
            .field("validator", &self.validator)
            .finish()
    }
}

// ============================================================================
// CustomValidator
// ============================================================================

/// Custom validation extension for business logic.
///
/// Implement this trait to add validation rules beyond JSON Schema,
/// such as cross-field validation or external data checks.
pub trait CustomValidator: Send + Sync {
    /// Validates component data with custom logic.
    ///
    /// The `component` parameter is the component name being validated.
    fn validate(&self, component: &str, data: &JsonValue) -> ValidationResult;

    /// Returns the name of this validator for error messages.
    fn name(&self) -> &str;
}

// ============================================================================
// ValidationPipeline
// ============================================================================

/// Validation pipeline combining JSON Schema and custom validators.
///
/// Runs JSON Schema validation first, then applies custom validators.
pub struct ValidationPipeline {
    /// Entity validator for JSON Schema validation.
    entity_validator: EntityValidator,
    /// Custom validators to apply after JSON Schema.
    custom_validators: Vec<Box<dyn CustomValidator>>,
}

impl ValidationPipeline {
    /// Creates a new validation pipeline.
    pub fn new(strict_mode: bool) -> Self {
        Self {
            entity_validator: EntityValidator::new(strict_mode),
            custom_validators: Vec::new(),
        }
    }

    /// Creates a permissive pipeline.
    pub fn permissive() -> Self {
        Self::new(false)
    }

    /// Creates a strict pipeline.
    pub fn strict() -> Self {
        Self::new(true)
    }

    /// Adds a schema to the pipeline.
    pub fn add_schema(&mut self, schema: ComponentSchema) -> Result<(), SchemaError> {
        self.entity_validator.add_schema(schema)
    }

    /// Adds a custom validator to the pipeline.
    pub fn add_custom_validator(&mut self, validator: Box<dyn CustomValidator>) {
        self.custom_validators.push(validator);
    }

    /// Returns the number of custom validators.
    pub fn custom_validator_count(&self) -> usize {
        self.custom_validators.len()
    }

    /// Validates an entity through the full pipeline.
    pub fn validate_entity(
        &self,
        components: &HashMap<String, JsonValue>,
        version_resolver: impl Fn(&str) -> Option<String>,
    ) -> EntityValidationResult {
        // First, run JSON Schema validation
        let mut result = self.entity_validator.validate_entity(components, version_resolver);

        // Then, run custom validators
        for validator in &self.custom_validators {
            for (component_name, component_data) in components {
                let custom_result = validator.validate(component_name, component_data);
                if !custom_result.is_valid {
                    if let Some(existing) = result.component_results.get_mut(component_name) {
                        *existing = existing.clone().merge(custom_result);
                        result.is_valid = false;
                    } else {
                        result.add_component_result(component_name.clone(), custom_result);
                    }
                }
            }
        }

        result
    }
}

impl Default for ValidationPipeline {
    fn default() -> Self {
        Self::permissive()
    }
}

impl std::fmt::Debug for ValidationPipeline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ValidationPipeline")
            .field("entity_validator", &self.entity_validator)
            .field("custom_validators", &self.custom_validators.len())
            .finish()
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn position_schema() -> ComponentSchema {
        ComponentSchema::new(
            "Position",
            json!({
                "type": "object",
                "properties": {
                    "x": { "type": "number" },
                    "y": { "type": "number" },
                    "z": { "type": "number" }
                },
                "required": ["x", "y"]
            }),
        )
    }

    fn health_schema() -> ComponentSchema {
        ComponentSchema::new(
            "Health",
            json!({
                "type": "object",
                "properties": {
                    "current": { "type": "integer", "minimum": 0 },
                    "max": { "type": "integer", "minimum": 1 }
                },
                "required": ["current", "max"]
            }),
        )
    }

    // ========================================================================
    // CompiledSchema tests
    // ========================================================================

    #[test]
    fn test_compiled_schema_compile() {
        let schema = position_schema();
        let compiled = CompiledSchema::compile(schema).unwrap();
        assert_eq!(compiled.name(), "Position");
        assert_eq!(compiled.version(), &SchemaVersion::initial());
    }

    #[test]
    fn test_compiled_schema_compile_invalid() {
        let schema = ComponentSchema::new(
            "Invalid",
            json!({
                "type": "not_a_type"
            }),
        );
        let result = CompiledSchema::compile(schema);
        assert!(result.is_err());
    }

    #[test]
    fn test_compiled_schema_validate_valid() {
        let compiled = CompiledSchema::compile(position_schema()).unwrap();
        let result = compiled.validate(&json!({"x": 10, "y": 20}));
        assert!(result.is_valid);
        assert!(result.errors.is_empty());
    }

    #[test]
    fn test_compiled_schema_validate_missing_required() {
        let compiled = CompiledSchema::compile(position_schema()).unwrap();
        let result = compiled.validate(&json!({"x": 10}));
        assert!(!result.is_valid);
        assert!(!result.errors.is_empty());
    }

    #[test]
    fn test_compiled_schema_validate_wrong_type() {
        let compiled = CompiledSchema::compile(position_schema()).unwrap();
        let result = compiled.validate(&json!({"x": "not a number", "y": 20}));
        assert!(!result.is_valid);
    }

    #[test]
    fn test_compiled_schema_validate_multiple_errors() {
        let compiled = CompiledSchema::compile(health_schema()).unwrap();
        let result = compiled.validate(&json!({"current": -5, "max": 0}));
        assert!(!result.is_valid);
        assert!(result.error_count() >= 2);
    }

    #[test]
    fn test_compiled_schema_is_valid() {
        let compiled = CompiledSchema::compile(position_schema()).unwrap();
        assert!(compiled.is_valid(&json!({"x": 1, "y": 2})));
        assert!(!compiled.is_valid(&json!({"x": 1})));
    }

    #[test]
    fn test_compiled_schema_debug() {
        let compiled = CompiledSchema::compile(position_schema()).unwrap();
        let debug = format!("{:?}", compiled);
        assert!(debug.contains("CompiledSchema"));
    }

    // ========================================================================
    // SchemaValidator tests
    // ========================================================================

    #[test]
    fn test_schema_validator_new() {
        let validator = SchemaValidator::new();
        assert_eq!(validator.schema_count(), 0);
    }

    #[test]
    fn test_schema_validator_add_schema() {
        let mut validator = SchemaValidator::new();
        validator.add_schema(position_schema()).unwrap();
        assert_eq!(validator.schema_count(), 1);
        assert!(validator.has_schema("Position", &SchemaVersion::initial()));
    }

    #[test]
    fn test_schema_validator_add_schemas() {
        let mut validator = SchemaValidator::new();
        validator
            .add_schemas([position_schema(), health_schema()])
            .unwrap();
        assert_eq!(validator.schema_count(), 2);
    }

    #[test]
    fn test_schema_validator_remove_schema() {
        let mut validator = SchemaValidator::new();
        validator.add_schema(position_schema()).unwrap();
        assert!(validator.remove_schema("Position", &SchemaVersion::initial()));
        assert_eq!(validator.schema_count(), 0);
        assert!(!validator.remove_schema("Position", &SchemaVersion::initial()));
    }

    #[test]
    fn test_schema_validator_get_schema() {
        let mut validator = SchemaValidator::new();
        validator.add_schema(position_schema()).unwrap();

        let schema = validator.get_schema("Position", &SchemaVersion::initial());
        assert!(schema.is_some());
        assert_eq!(schema.unwrap().name(), "Position");

        assert!(validator
            .get_schema("NonExistent", &SchemaVersion::initial())
            .is_none());
    }

    #[test]
    fn test_schema_validator_validate_component() {
        let mut validator = SchemaValidator::new();
        validator.add_schema(position_schema()).unwrap();

        let result = validator
            .validate_component("Position", "1.0.0", &json!({"x": 1, "y": 2}))
            .unwrap();
        assert!(result.is_valid);

        let result = validator
            .validate_component("Position", "1.0.0", &json!({"x": 1}))
            .unwrap();
        assert!(!result.is_valid);
    }

    #[test]
    fn test_schema_validator_validate_component_not_found() {
        let validator = SchemaValidator::new();
        let result = validator.validate_component("NonExistent", "1.0.0", &json!({}));
        assert!(result.is_err());
    }

    #[test]
    fn test_schema_validator_is_valid() {
        let mut validator = SchemaValidator::new();
        validator.add_schema(position_schema()).unwrap();

        assert!(validator
            .is_valid("Position", "1.0.0", &json!({"x": 1, "y": 2}))
            .unwrap());
        assert!(!validator
            .is_valid("Position", "1.0.0", &json!({"x": 1}))
            .unwrap());
    }

    #[test]
    fn test_schema_validator_clear() {
        let mut validator = SchemaValidator::new();
        validator.add_schema(position_schema()).unwrap();
        validator.clear();
        assert_eq!(validator.schema_count(), 0);
    }

    // ========================================================================
    // EntityValidationResult tests
    // ========================================================================

    #[test]
    fn test_entity_validation_result_new() {
        let result = EntityValidationResult::new();
        assert!(result.is_valid);
        assert!(result.component_results.is_empty());
        assert!(result.unknown_components.is_empty());
    }

    #[test]
    fn test_entity_validation_result_add_component() {
        let mut result = EntityValidationResult::new();
        let schema_id = SchemaId::initial("Test");
        result.add_component_result("Test".to_string(), ValidationResult::valid(schema_id));
        assert!(result.is_valid);
        assert_eq!(result.component_results.len(), 1);
    }

    #[test]
    fn test_entity_validation_result_add_invalid_component() {
        let mut result = EntityValidationResult::new();
        let schema_id = SchemaId::initial("Test");
        let errors = vec![ValidationError::new("field", "error")];
        result.add_component_result("Test".to_string(), ValidationResult::invalid(schema_id, errors));
        assert!(!result.is_valid);
    }

    #[test]
    fn test_entity_validation_result_add_unknown() {
        let mut result = EntityValidationResult::new();
        result.add_unknown_component("Unknown".to_string());
        assert!(!result.is_valid);
        assert_eq!(result.unknown_components, vec!["Unknown"]);
    }

    #[test]
    fn test_entity_validation_result_error_count() {
        let mut result = EntityValidationResult::new();
        let schema_id = SchemaId::initial("Test");
        let errors = vec![
            ValidationError::new("a", "err1"),
            ValidationError::new("b", "err2"),
        ];
        result.add_component_result("Test".to_string(), ValidationResult::invalid(schema_id, errors));
        result.add_unknown_component("Unknown".to_string());
        assert_eq!(result.error_count(), 3);
    }

    #[test]
    fn test_entity_validation_result_format_errors() {
        let mut result = EntityValidationResult::new();
        let schema_id = SchemaId::initial("Test");
        let errors = vec![ValidationError::new("field", "error message")];
        result.add_component_result("Test".to_string(), ValidationResult::invalid(schema_id, errors));
        result.add_unknown_component("Unknown".to_string());

        let formatted = result.format_errors();
        assert!(formatted.contains("[Test]"));
        assert!(formatted.contains("[Unknown]"));
    }

    #[test]
    fn test_entity_validation_result_merge() {
        let mut result1 = EntityValidationResult::new();
        let mut result2 = EntityValidationResult::new();

        let schema_id = SchemaId::initial("A");
        result1.add_component_result("A".to_string(), ValidationResult::valid(schema_id.clone()));

        let errors = vec![ValidationError::new("x", "err")];
        result2.add_component_result("B".to_string(), ValidationResult::invalid(schema_id, errors));

        result1.merge(result2);
        assert!(!result1.is_valid);
        assert_eq!(result1.component_results.len(), 2);
    }

    // ========================================================================
    // EntityValidator tests
    // ========================================================================

    #[test]
    fn test_entity_validator_new() {
        let validator = EntityValidator::new(true);
        assert!(validator.is_strict());

        let validator = EntityValidator::permissive();
        assert!(!validator.is_strict());

        let validator = EntityValidator::strict();
        assert!(validator.is_strict());
    }

    #[test]
    fn test_entity_validator_validate_entity() {
        let mut validator = EntityValidator::permissive();
        validator.add_schema(position_schema()).unwrap();
        validator.add_schema(health_schema()).unwrap();

        let mut components = HashMap::new();
        components.insert("Position".to_string(), json!({"x": 1, "y": 2}));
        components.insert("Health".to_string(), json!({"current": 100, "max": 100}));

        let result = validator.validate_entity(&components, |name| {
            if name == "Position" || name == "Health" {
                Some("1.0.0".to_string())
            } else {
                None
            }
        });

        assert!(result.is_valid);
    }

    #[test]
    fn test_entity_validator_validate_entity_invalid() {
        let mut validator = EntityValidator::permissive();
        validator.add_schema(position_schema()).unwrap();

        let mut components = HashMap::new();
        components.insert("Position".to_string(), json!({"x": 1})); // Missing y

        let result = validator.validate_entity_fixed_version(&components, "1.0.0");

        assert!(!result.is_valid);
        assert!(result.component_results.contains_key("Position"));
    }

    #[test]
    fn test_entity_validator_strict_unknown() {
        let validator = EntityValidator::strict();

        let mut components = HashMap::new();
        components.insert("Unknown".to_string(), json!({}));

        let result = validator.validate_entity(&components, |_| Some("1.0.0".to_string()));

        assert!(!result.is_valid);
        assert!(result.unknown_components.contains(&"Unknown".to_string())
            || !result.component_results.get("Unknown").map_or(true, |r| r.is_valid));
    }

    #[test]
    fn test_entity_validator_permissive_unknown() {
        let validator = EntityValidator::permissive();

        let mut components = HashMap::new();
        components.insert("Unknown".to_string(), json!({}));

        let result = validator.validate_entity(&components, |_| None);

        // In permissive mode without version resolver, unknown components are ignored
        assert!(result.is_valid || result.unknown_components.is_empty());
    }

    // ========================================================================
    // ValidationPipeline tests
    // ========================================================================

    struct TestCustomValidator;

    impl CustomValidator for TestCustomValidator {
        fn validate(&self, component: &str, data: &JsonValue) -> ValidationResult {
            let schema_id = SchemaId::initial(component);
            if component == "Health" {
                if let Some(current) = data.get("current").and_then(|v| v.as_i64()) {
                    if let Some(max) = data.get("max").and_then(|v| v.as_i64()) {
                        if current > max {
                            return ValidationResult::with_error(
                                schema_id,
                                ValidationError::new("current", "current cannot exceed max"),
                            );
                        }
                    }
                }
            }
            ValidationResult::valid(schema_id)
        }

        fn name(&self) -> &str {
            "TestCustomValidator"
        }
    }

    #[test]
    fn test_validation_pipeline_schema_only() {
        let mut pipeline = ValidationPipeline::permissive();
        pipeline.add_schema(position_schema()).unwrap();

        let mut components = HashMap::new();
        components.insert("Position".to_string(), json!({"x": 1, "y": 2}));

        let result = pipeline.validate_entity(&components, |_| Some("1.0.0".to_string()));
        assert!(result.is_valid);
    }

    #[test]
    fn test_validation_pipeline_with_custom() {
        let mut pipeline = ValidationPipeline::permissive();
        pipeline.add_schema(health_schema()).unwrap();
        pipeline.add_custom_validator(Box::new(TestCustomValidator));

        let mut components = HashMap::new();
        // Valid according to JSON Schema but invalid according to custom validator
        components.insert("Health".to_string(), json!({"current": 150, "max": 100}));

        let result = pipeline.validate_entity(&components, |_| Some("1.0.0".to_string()));
        assert!(!result.is_valid);
    }

    #[test]
    fn test_validation_pipeline_custom_validator_count() {
        let mut pipeline = ValidationPipeline::permissive();
        assert_eq!(pipeline.custom_validator_count(), 0);
        pipeline.add_custom_validator(Box::new(TestCustomValidator));
        assert_eq!(pipeline.custom_validator_count(), 1);
    }
}
