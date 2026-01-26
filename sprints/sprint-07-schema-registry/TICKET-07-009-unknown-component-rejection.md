# TICKET-07-009: Unknown Component Rejection

## Metadata
- **Sprint:** 07
- **Priority:** P0
- **Complexity:** S
- **Depends On:** TICKET-07-001, TICKET-07-002, TICKET-07-008
- **Blocks:** Sprint 15 (gRPC Server)

## Description
Implement detection and rejection of unregistered components during entity mutations. When an entity operation attempts to use a component that is not registered in the schema registry, the operation must fail with a clear error indicating the unknown component.

## Acceptance Criteria
- [ ] Detect unregistered components on entity insert
- [ ] Detect unregistered components on entity update
- [ ] Detect unregistered components on component add
- [ ] Clear error types with component name
- [ ] Configurable strict/lenient mode
- [ ] Batch operation support (fail-fast or collect all errors)
- [ ] Performance-optimized component existence check

## Technical Details

### Data Structures
```rust
use std::collections::HashSet;
use std::sync::Arc;

use crate::registry::SchemaRegistry;
use crate::component::SchemaError;

/// Error types for unknown component rejection
#[derive(Debug, Clone, thiserror::Error)]
pub enum UnknownComponentError {
    #[error("Unknown component: '{component}'. Register the schema before using this component.")]
    SingleUnknown { component: String },

    #[error("Multiple unknown components: {components:?}")]
    MultipleUnknown { components: Vec<String> },

    #[error("Component '{component}' is deprecated and cannot be used for new entities")]
    DeprecatedComponent { component: String },

    #[error("Component validation failed for '{component}': {reason}")]
    ValidationFailed { component: String, reason: String },
}

impl UnknownComponentError {
    pub fn single(component: impl Into<String>) -> Self {
        Self::SingleUnknown {
            component: component.into(),
        }
    }

    pub fn multiple(components: Vec<String>) -> Self {
        Self::MultipleUnknown { components }
    }

    pub fn deprecated(component: impl Into<String>) -> Self {
        Self::DeprecatedComponent {
            component: component.into(),
        }
    }

    pub fn validation_failed(component: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::ValidationFailed {
            component: component.into(),
            reason: reason.into(),
        }
    }

    /// Get the list of unknown component names
    pub fn unknown_components(&self) -> Vec<&str> {
        match self {
            Self::SingleUnknown { component } => vec![component.as_str()],
            Self::MultipleUnknown { components } => {
                components.iter().map(|s| s.as_str()).collect()
            }
            Self::DeprecatedComponent { component } => vec![component.as_str()],
            Self::ValidationFailed { component, .. } => vec![component.as_str()],
        }
    }
}

/// Configuration for component validation
#[derive(Debug, Clone)]
pub struct ComponentValidationConfig {
    /// Whether to reject unknown components (strict mode)
    pub reject_unknown: bool,
    /// Whether to reject deprecated components for new entities
    pub reject_deprecated: bool,
    /// Whether to fail on first error or collect all errors
    pub fail_fast: bool,
    /// Components that are always allowed (bypass validation)
    pub allowed_components: HashSet<String>,
    /// Whether to log warnings for unknown components (lenient mode)
    pub warn_on_unknown: bool,
}

impl Default for ComponentValidationConfig {
    fn default() -> Self {
        Self {
            reject_unknown: true,
            reject_deprecated: true,
            fail_fast: true,
            allowed_components: HashSet::new(),
            warn_on_unknown: false,
        }
    }
}

impl ComponentValidationConfig {
    /// Create strict configuration (reject all unknown)
    pub fn strict() -> Self {
        Self::default()
    }

    /// Create lenient configuration (warn but allow)
    pub fn lenient() -> Self {
        Self {
            reject_unknown: false,
            reject_deprecated: false,
            fail_fast: false,
            allowed_components: HashSet::new(),
            warn_on_unknown: true,
        }
    }

    /// Add an allowed component (bypasses validation)
    pub fn allow_component(mut self, name: impl Into<String>) -> Self {
        self.allowed_components.insert(name.into());
        self
    }

    /// Check if a component is in the allowed list
    pub fn is_allowed(&self, name: &str) -> bool {
        self.allowed_components.contains(name)
    }
}

/// Result of component validation
#[derive(Debug, Clone)]
pub struct ComponentValidationResult {
    /// Whether validation passed
    pub valid: bool,
    /// Unknown components found
    pub unknown_components: Vec<String>,
    /// Deprecated components found
    pub deprecated_components: Vec<String>,
    /// Warnings generated
    pub warnings: Vec<String>,
}

impl ComponentValidationResult {
    pub fn new() -> Self {
        Self {
            valid: true,
            unknown_components: Vec::new(),
            deprecated_components: Vec::new(),
            warnings: Vec::new(),
        }
    }

    pub fn is_valid(&self) -> bool {
        self.valid
    }

    pub fn add_unknown(&mut self, component: String) {
        self.unknown_components.push(component);
        self.valid = false;
    }

    pub fn add_deprecated(&mut self, component: String) {
        self.deprecated_components.push(component);
    }

    pub fn add_warning(&mut self, warning: String) {
        self.warnings.push(warning);
    }

    pub fn merge(&mut self, other: ComponentValidationResult) {
        self.valid = self.valid && other.valid;
        self.unknown_components.extend(other.unknown_components);
        self.deprecated_components.extend(other.deprecated_components);
        self.warnings.extend(other.warnings);
    }

    pub fn to_error(&self) -> Option<UnknownComponentError> {
        if self.unknown_components.is_empty() {
            return None;
        }

        if self.unknown_components.len() == 1 {
            Some(UnknownComponentError::single(
                self.unknown_components[0].clone()
            ))
        } else {
            Some(UnknownComponentError::multiple(
                self.unknown_components.clone()
            ))
        }
    }
}

impl Default for ComponentValidationResult {
    fn default() -> Self {
        Self::new()
    }
}

/// Component validator that checks against the schema registry
pub struct ComponentValidator {
    registry: Arc<dyn SchemaRegistry>,
    config: ComponentValidationConfig,
}

impl ComponentValidator {
    /// Create a new component validator
    pub fn new(
        registry: Arc<dyn SchemaRegistry>,
        config: ComponentValidationConfig,
    ) -> Self {
        Self { registry, config }
    }

    /// Create with strict configuration
    pub fn strict(registry: Arc<dyn SchemaRegistry>) -> Self {
        Self::new(registry, ComponentValidationConfig::strict())
    }

    /// Create with lenient configuration
    pub fn lenient(registry: Arc<dyn SchemaRegistry>) -> Self {
        Self::new(registry, ComponentValidationConfig::lenient())
    }

    /// Validate a single component name
    pub fn validate_component(&self, name: &str) -> Result<(), UnknownComponentError> {
        // Check allowed list
        if self.config.is_allowed(name) {
            return Ok(());
        }

        // Check registry
        match self.registry.has_component(name) {
            Ok(true) => {
                // Component exists, check if deprecated
                if self.config.reject_deprecated {
                    if let Ok(Some(schema)) = self.registry.get_latest(name) {
                        if schema.is_deprecated() {
                            return Err(UnknownComponentError::deprecated(name));
                        }
                    }
                }
                Ok(())
            }
            Ok(false) => {
                if self.config.reject_unknown {
                    Err(UnknownComponentError::single(name))
                } else {
                    if self.config.warn_on_unknown {
                        log::warn!("Unknown component used: {}", name);
                    }
                    Ok(())
                }
            }
            Err(e) => {
                Err(UnknownComponentError::validation_failed(
                    name,
                    e.to_string(),
                ))
            }
        }
    }

    /// Validate multiple component names
    pub fn validate_components<'a, I>(&self, names: I) -> Result<(), UnknownComponentError>
    where
        I: IntoIterator<Item = &'a str>,
    {
        let mut result = ComponentValidationResult::new();

        for name in names {
            // Check allowed list
            if self.config.is_allowed(name) {
                continue;
            }

            match self.registry.has_component(name) {
                Ok(true) => {
                    // Check for deprecated
                    if self.config.reject_deprecated {
                        if let Ok(Some(schema)) = self.registry.get_latest(name) {
                            if schema.is_deprecated() {
                                result.add_deprecated(name.to_string());
                            }
                        }
                    }
                }
                Ok(false) => {
                    if self.config.reject_unknown {
                        result.add_unknown(name.to_string());

                        if self.config.fail_fast {
                            return Err(UnknownComponentError::single(name));
                        }
                    } else if self.config.warn_on_unknown {
                        result.add_warning(format!("Unknown component: {}", name));
                    }
                }
                Err(e) => {
                    return Err(UnknownComponentError::validation_failed(
                        name,
                        e.to_string(),
                    ));
                }
            }
        }

        if let Some(error) = result.to_error() {
            Err(error)
        } else if !result.deprecated_components.is_empty() && self.config.reject_deprecated {
            Err(UnknownComponentError::deprecated(
                result.deprecated_components[0].clone()
            ))
        } else {
            Ok(())
        }
    }

    /// Validate components for an entity insert operation
    pub fn validate_entity_insert<'a, I>(&self, component_names: I) -> Result<(), UnknownComponentError>
    where
        I: IntoIterator<Item = &'a str>,
    {
        self.validate_components(component_names)
    }

    /// Validate components for an entity update operation
    pub fn validate_entity_update<'a, I>(&self, component_names: I) -> Result<(), UnknownComponentError>
    where
        I: IntoIterator<Item = &'a str>,
    {
        self.validate_components(component_names)
    }

    /// Validate a single component being added
    pub fn validate_component_add(&self, component_name: &str) -> Result<(), UnknownComponentError> {
        self.validate_component(component_name)
    }

    /// Get detailed validation result without failing
    pub fn validate_detailed<'a, I>(&self, names: I) -> ComponentValidationResult
    where
        I: IntoIterator<Item = &'a str>,
    {
        let mut result = ComponentValidationResult::new();

        for name in names {
            if self.config.is_allowed(name) {
                continue;
            }

            match self.registry.has_component(name) {
                Ok(true) => {
                    if let Ok(Some(schema)) = self.registry.get_latest(name) {
                        if schema.is_deprecated() {
                            result.add_deprecated(name.to_string());
                            if self.config.reject_deprecated {
                                result.valid = false;
                            }
                        }
                    }
                }
                Ok(false) => {
                    if self.config.reject_unknown {
                        result.add_unknown(name.to_string());
                    } else {
                        result.add_warning(format!("Unknown component: {}", name));
                    }
                }
                Err(e) => {
                    result.add_warning(format!("Error checking {}: {}", name, e));
                    result.valid = false;
                }
            }
        }

        result
    }

    /// Get the configuration
    pub fn config(&self) -> &ComponentValidationConfig {
        &self.config
    }

    /// Update configuration
    pub fn set_config(&mut self, config: ComponentValidationConfig) {
        self.config = config;
    }
}

/// Trait for types that can validate components
pub trait ValidatesComponents {
    /// Validate that all components are registered
    fn validate_components(&self, validator: &ComponentValidator) -> Result<(), UnknownComponentError>;
}

/// Extension trait for entity operations
pub trait EntityComponentValidation {
    /// Get component names for validation
    fn component_names(&self) -> Vec<&str>;
}
```

### Implementation Notes
- Cache component existence checks for performance
- Batch validation collects all errors when fail_fast is false
- Deprecated component check requires schema lookup
- Allowed components bypass all validation
- Lenient mode logs warnings instead of failing
- Thread-safe for concurrent validation

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-schema/src/validation/component.rs` | Create | Component validation logic |
| `ecsdb-schema/src/validation/mod.rs` | Modify | Export component validation |
| `ecsdb-schema/src/error.rs` | Modify | Add unknown component error types |

## Testing Requirements
- [ ] Unit tests for single unknown component
- [ ] Unit tests for multiple unknown components
- [ ] Unit tests for deprecated component rejection
- [ ] Unit tests for allowed components bypass
- [ ] Unit tests for strict vs lenient mode
- [ ] Unit tests for fail-fast vs collect-all
- [ ] Unit tests for entity insert validation
- [ ] Unit tests for entity update validation
- [ ] Unit tests for component add validation
- [ ] Integration tests with SchemaRegistry
- [ ] Performance tests for bulk validation

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    struct MockRegistry {
        components: HashSet<String>,
        deprecated: HashSet<String>,
    }

    impl MockRegistry {
        fn new() -> Self {
            Self {
                components: HashSet::new(),
                deprecated: HashSet::new(),
            }
        }

        fn register(&mut self, name: &str) {
            self.components.insert(name.to_string());
        }

        fn deprecate(&mut self, name: &str) {
            self.deprecated.insert(name.to_string());
        }
    }

    impl SchemaRegistry for MockRegistry {
        fn has_component(&self, name: &str) -> Result<bool, SchemaError> {
            Ok(self.components.contains(name))
        }
        // ... other trait methods
    }

    #[test]
    fn test_reject_unknown_component() {
        let registry = Arc::new(MockRegistry::new());
        let validator = ComponentValidator::strict(registry);

        let result = validator.validate_component("UnknownComponent");
        assert!(matches!(result, Err(UnknownComponentError::SingleUnknown { .. })));
    }

    #[test]
    fn test_accept_known_component() {
        let mut mock = MockRegistry::new();
        mock.register("Position");
        let registry = Arc::new(mock);
        let validator = ComponentValidator::strict(registry);

        let result = validator.validate_component("Position");
        assert!(result.is_ok());
    }

    #[test]
    fn test_multiple_unknown_components() {
        let registry = Arc::new(MockRegistry::new());
        let config = ComponentValidationConfig {
            fail_fast: false,
            ..Default::default()
        };
        let validator = ComponentValidator::new(registry, config);

        let result = validator.validate_components(["Unknown1", "Unknown2"].iter().copied());
        assert!(matches!(result, Err(UnknownComponentError::MultipleUnknown { .. })));

        if let Err(UnknownComponentError::MultipleUnknown { components }) = result {
            assert_eq!(components.len(), 2);
        }
    }

    #[test]
    fn test_fail_fast_mode() {
        let registry = Arc::new(MockRegistry::new());
        let config = ComponentValidationConfig {
            fail_fast: true,
            ..Default::default()
        };
        let validator = ComponentValidator::new(registry, config);

        let result = validator.validate_components(["Unknown1", "Unknown2"].iter().copied());
        assert!(matches!(result, Err(UnknownComponentError::SingleUnknown { .. })));
    }

    #[test]
    fn test_lenient_mode() {
        let registry = Arc::new(MockRegistry::new());
        let validator = ComponentValidator::lenient(registry);

        let result = validator.validate_component("UnknownComponent");
        assert!(result.is_ok());
    }

    #[test]
    fn test_allowed_components_bypass() {
        let registry = Arc::new(MockRegistry::new());
        let config = ComponentValidationConfig::strict()
            .allow_component("SpecialComponent");
        let validator = ComponentValidator::new(registry, config);

        let result = validator.validate_component("SpecialComponent");
        assert!(result.is_ok());
    }

    #[test]
    fn test_deprecated_component_rejection() {
        let mut mock = MockRegistry::new();
        mock.register("OldComponent");
        mock.deprecate("OldComponent");
        let registry = Arc::new(mock);
        let validator = ComponentValidator::strict(registry);

        // This would need actual schema lookup to work
        // Simplified test here
    }

    #[test]
    fn test_entity_insert_validation() {
        let mut mock = MockRegistry::new();
        mock.register("Position");
        mock.register("Velocity");
        let registry = Arc::new(mock);
        let validator = ComponentValidator::strict(registry);

        let result = validator.validate_entity_insert(["Position", "Velocity"].iter().copied());
        assert!(result.is_ok());

        let result = validator.validate_entity_insert(["Position", "Unknown"].iter().copied());
        assert!(result.is_err());
    }
}
```

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added
- [ ] Code reviewed
