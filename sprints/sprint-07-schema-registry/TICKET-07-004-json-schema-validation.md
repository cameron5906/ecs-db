# TICKET-07-004: JSON Schema Validation

## Metadata
- **Sprint:** 07
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-07-001, TICKET-07-002
- **Blocks:** TICKET-07-008, TICKET-07-009

## Description
Implement JSON Schema validation for component data using the `jsonschema` crate. This module provides the core validation logic that checks entity component state against registered schemas. It must handle multiple validation errors gracefully and provide detailed, actionable error messages.

## Acceptance Criteria
- [ ] Wrapper around `jsonschema` crate for validation
- [ ] Support for JSON Schema draft-07
- [ ] Validate single component against schema
- [ ] Validate entire entity state against all component schemas
- [ ] Collect and return all validation errors (not just first)
- [ ] Detailed error messages with JSON path locations
- [ ] Compiled schema caching for performance

## Technical Details

### Data Structures
```rust
use crate::component::{ComponentSchema, SchemaError};
use crate::traits::{ValidationError, ValidationResult};
use jsonschema::{JSONSchema, Draft, ValidationOptions};
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::sync::Arc;

/// Compiled JSON Schema for efficient repeated validation
pub struct CompiledSchema {
    /// Original schema definition
    pub source: ComponentSchema,
    /// Compiled validator
    validator: JSONSchema,
}

impl CompiledSchema {
    /// Compile a component schema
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

    /// Validate data against this compiled schema
    pub fn validate(&self, data: &JsonValue) -> ValidationResult {
        let schema_id = self.source.id();

        match self.validator.validate(data) {
            Ok(_) => ValidationResult::valid(schema_id),
            Err(errors) => {
                let validation_errors: Vec<ValidationError> = errors
                    .map(|error| {
                        let path = error.instance_path.to_string();
                        let path = if path.is_empty() { "$".to_string() } else { path };

                        ValidationError::new(path, error.to_string())
                    })
                    .collect();

                ValidationResult::invalid(schema_id, validation_errors)
            }
        }
    }

    /// Quick check if data is valid (no error details)
    pub fn is_valid(&self, data: &JsonValue) -> bool {
        self.validator.is_valid(data)
    }
}

/// Validator for entity component data
pub struct SchemaValidator {
    /// Cache of compiled schemas by schema ID
    compiled_schemas: HashMap<String, Arc<CompiledSchema>>,
}

impl SchemaValidator {
    pub fn new() -> Self {
        Self {
            compiled_schemas: HashMap::new(),
        }
    }

    /// Add a schema to the validator
    pub fn add_schema(&mut self, schema: ComponentSchema) -> Result<(), SchemaError> {
        let compiled = CompiledSchema::compile(schema)?;
        let key = compiled.source.id().to_string();
        self.compiled_schemas.insert(key, Arc::new(compiled));
        Ok(())
    }

    /// Remove a schema from the validator
    pub fn remove_schema(&mut self, name: &str, version: &str) {
        let key = format!("{}@{}", name, version);
        self.compiled_schemas.remove(&key);
    }

    /// Get a compiled schema
    pub fn get_schema(&self, name: &str, version: &str) -> Option<Arc<CompiledSchema>> {
        let key = format!("{}@{}", name, version);
        self.compiled_schemas.get(&key).cloned()
    }

    /// Validate a single component
    pub fn validate_component(
        &self,
        component_name: &str,
        version: &str,
        data: &JsonValue,
    ) -> Result<ValidationResult, SchemaError> {
        let schema = self.get_schema(component_name, version)
            .ok_or_else(|| SchemaError::NotFound(
                format!("{}@{}", component_name, version)
            ))?;

        Ok(schema.validate(data))
    }
}

/// Result of validating an entire entity
#[derive(Debug, Clone)]
pub struct EntityValidationResult {
    /// Overall validity
    pub is_valid: bool,
    /// Results per component
    pub component_results: HashMap<String, ValidationResult>,
    /// Unknown components found (not in registry)
    pub unknown_components: Vec<String>,
}

impl EntityValidationResult {
    pub fn new() -> Self {
        Self {
            is_valid: true,
            component_results: HashMap::new(),
            unknown_components: Vec::new(),
        }
    }

    pub fn add_component_result(&mut self, component: String, result: ValidationResult) {
        if !result.is_valid {
            self.is_valid = false;
        }
        self.component_results.insert(component, result);
    }

    pub fn add_unknown_component(&mut self, component: String) {
        self.is_valid = false;
        self.unknown_components.push(component);
    }

    /// Get all errors across all components
    pub fn all_errors(&self) -> Vec<(String, &ValidationError)> {
        self.component_results
            .iter()
            .flat_map(|(name, result)| {
                result.errors.iter().map(move |e| (name.clone(), e))
            })
            .collect()
    }

    /// Format errors for display
    pub fn format_errors(&self) -> String {
        let mut output = String::new();

        for (component, error) in self.all_errors() {
            output.push_str(&format!("[{}] {}\n", component, error));
        }

        for unknown in &self.unknown_components {
            output.push_str(&format!("[{}] Unknown component\n", unknown));
        }

        output
    }
}

/// Entity validation with schema lookup
pub struct EntityValidator {
    /// Schema validator
    validator: SchemaValidator,
    /// Strict mode: reject unknown components
    strict_mode: bool,
}

impl EntityValidator {
    pub fn new(strict_mode: bool) -> Self {
        Self {
            validator: SchemaValidator::new(),
            strict_mode,
        }
    }

    pub fn add_schema(&mut self, schema: ComponentSchema) -> Result<(), SchemaError> {
        self.validator.add_schema(schema)
    }

    /// Validate an entity's component data
    ///
    /// The entity state is a map of component name to component data
    pub fn validate_entity(
        &self,
        components: &HashMap<String, JsonValue>,
        version_resolver: impl Fn(&str) -> Option<String>,
    ) -> EntityValidationResult {
        let mut result = EntityValidationResult::new();

        for (component_name, component_data) in components {
            match version_resolver(component_name) {
                Some(version) => {
                    match self.validator.validate_component(
                        component_name,
                        &version,
                        component_data,
                    ) {
                        Ok(validation_result) => {
                            result.add_component_result(
                                component_name.clone(),
                                validation_result,
                            );
                        }
                        Err(_) if !self.strict_mode => {
                            result.add_unknown_component(component_name.clone());
                        }
                        Err(e) => {
                            let schema_id = crate::component::SchemaId::new(
                                component_name.clone(),
                                crate::component::SchemaVersion::initial(),
                            );
                            let validation_result = ValidationResult::invalid(
                                schema_id,
                                vec![ValidationError::new("$", e.to_string())],
                            );
                            result.add_component_result(
                                component_name.clone(),
                                validation_result,
                            );
                        }
                    }
                }
                None => {
                    if self.strict_mode {
                        result.add_unknown_component(component_name.clone());
                    }
                }
            }
        }

        result
    }
}
```

### Interfaces/Traits
```rust
/// Custom validation extensions
pub trait CustomValidator: Send + Sync {
    /// Validate component data with custom logic
    fn validate(&self, component: &str, data: &JsonValue) -> ValidationResult;

    /// Name of this validator for error messages
    fn name(&self) -> &str;
}

/// Validation pipeline that combines JSON Schema with custom validators
pub struct ValidationPipeline {
    schema_validator: EntityValidator,
    custom_validators: Vec<Box<dyn CustomValidator>>,
}

impl ValidationPipeline {
    pub fn new(strict_mode: bool) -> Self {
        Self {
            schema_validator: EntityValidator::new(strict_mode),
            custom_validators: Vec::new(),
        }
    }

    pub fn add_custom_validator(&mut self, validator: Box<dyn CustomValidator>) {
        self.custom_validators.push(validator);
    }

    pub fn validate_entity(
        &self,
        components: &HashMap<String, JsonValue>,
        version_resolver: impl Fn(&str) -> Option<String>,
    ) -> EntityValidationResult {
        let mut result = self.schema_validator.validate_entity(
            components,
            version_resolver,
        );

        for validator in &self.custom_validators {
            for (component_name, component_data) in components {
                let custom_result = validator.validate(component_name, component_data);
                if !custom_result.is_valid {
                    if let Some(existing) = result.component_results.get_mut(component_name) {
                        *existing = existing.clone().merge(custom_result);
                    }
                }
            }
        }

        result
    }
}
```

### Implementation Notes
- Use `jsonschema` crate with Draft-07 support
- Compile schemas once and cache for repeated validation
- Collect all errors, not just the first one
- JSON paths use JSONPointer format (e.g., `/properties/name`)
- Strict mode rejects unknown components
- Custom validators can add business logic validation
- Thread-safe compiled schemas using Arc

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-schema/src/validation.rs` | Create | JSON Schema validation logic |
| `ecsdb-schema/src/lib.rs` | Modify | Export validation module |
| `ecsdb-schema/Cargo.toml` | Modify | Add jsonschema dependency |

## Testing Requirements
- [ ] Unit tests for schema compilation
- [ ] Unit tests for single component validation
- [ ] Unit tests for entity validation
- [ ] Tests for multiple validation errors
- [ ] Tests for unknown component handling
- [ ] Tests for custom validators
- [ ] Tests for strict vs non-strict mode
- [ ] Performance tests for compiled schema caching

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added
- [ ] Code reviewed
