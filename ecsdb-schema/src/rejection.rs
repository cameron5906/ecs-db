//! Unknown component rejection and validation.
//!
//! This module provides detection and rejection of unregistered components
//! during entity mutations. When an entity operation attempts to use a component
//! that is not registered in the schema registry, the operation fails with a
//! clear error indicating the unknown component.
//!
//! # Overview
//!
//! The component validator checks components against the schema registry:
//! - **Strict mode** (default): Rejects unknown/deprecated components
//! - **Lenient mode**: Allows unknown components with warnings
//! - **Fail-fast mode**: Stops on first error
//! - **Collect-all mode**: Gathers all errors before failing
//!
//! # Example
//!
//! ```rust,ignore
//! use ecsdb_schema::rejection::{ComponentValidator, ComponentValidationConfig};
//! use std::sync::Arc;
//!
//! async fn validate_entity(registry: Arc<dyn SchemaRegistry>) {
//!     let validator = ComponentValidator::strict(registry);
//!
//!     // Validate components for an entity insert
//!     let components = vec!["Position", "Velocity", "Health"];
//!     match validator.validate_components(&components).await {
//!         Ok(()) => println!("All components valid"),
//!         Err(e) => println!("Invalid components: {}", e),
//!     }
//! }
//! ```

use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::registry::SchemaRegistry;

// ============================================================================
// UnknownComponentError
// ============================================================================

/// Error types for unknown component rejection.
#[derive(Debug, Clone, Error)]
pub enum UnknownComponentError {
    /// A single unknown component was found.
    #[error("Unknown component: '{component}'. Register the schema before using this component.")]
    SingleUnknown {
        /// The name of the unknown component.
        component: String,
    },

    /// Multiple unknown components were found.
    #[error("Multiple unknown components: {components:?}")]
    MultipleUnknown {
        /// The names of unknown components.
        components: Vec<String>,
    },

    /// A deprecated component was used for a new entity.
    #[error("Component '{component}' is deprecated and cannot be used for new entities")]
    DeprecatedComponent {
        /// The name of the deprecated component.
        component: String,
    },

    /// Component validation failed due to a registry error.
    #[error("Component validation failed for '{component}': {reason}")]
    ValidationFailed {
        /// The component that failed validation.
        component: String,
        /// The reason for the failure.
        reason: String,
    },
}

impl UnknownComponentError {
    /// Creates an error for a single unknown component.
    pub fn single(component: impl Into<String>) -> Self {
        Self::SingleUnknown {
            component: component.into(),
        }
    }

    /// Creates an error for multiple unknown components.
    pub fn multiple(components: Vec<String>) -> Self {
        Self::MultipleUnknown { components }
    }

    /// Creates an error for a deprecated component.
    pub fn deprecated(component: impl Into<String>) -> Self {
        Self::DeprecatedComponent {
            component: component.into(),
        }
    }

    /// Creates a validation failure error.
    pub fn validation_failed(component: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::ValidationFailed {
            component: component.into(),
            reason: reason.into(),
        }
    }

    /// Gets the list of unknown component names.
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

    /// Returns true if this is a single unknown component error.
    pub fn is_single(&self) -> bool {
        matches!(self, Self::SingleUnknown { .. })
    }

    /// Returns true if this is a multiple unknown components error.
    pub fn is_multiple(&self) -> bool {
        matches!(self, Self::MultipleUnknown { .. })
    }

    /// Returns true if this is a deprecated component error.
    pub fn is_deprecated(&self) -> bool {
        matches!(self, Self::DeprecatedComponent { .. })
    }
}

// ============================================================================
// ComponentValidationConfig
// ============================================================================

/// Configuration for component validation.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::rejection::ComponentValidationConfig;
///
/// // Strict configuration (default)
/// let strict = ComponentValidationConfig::strict();
/// assert!(strict.reject_unknown);
/// assert!(strict.reject_deprecated);
///
/// // Lenient configuration
/// let lenient = ComponentValidationConfig::lenient();
/// assert!(!lenient.reject_unknown);
///
/// // Custom configuration
/// let custom = ComponentValidationConfig::strict()
///     .with_fail_fast(false)
///     .allow_component("SpecialComponent");
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentValidationConfig {
    /// Whether to reject unknown components (strict mode).
    pub reject_unknown: bool,
    /// Whether to reject deprecated components for new entities.
    pub reject_deprecated: bool,
    /// Whether to fail on first error or collect all errors.
    pub fail_fast: bool,
    /// Components that are always allowed (bypass validation).
    #[serde(default)]
    pub allowed_components: HashSet<String>,
    /// Whether to log warnings for unknown components (lenient mode).
    pub warn_on_unknown: bool,
}

impl Default for ComponentValidationConfig {
    fn default() -> Self {
        Self::strict()
    }
}

impl ComponentValidationConfig {
    /// Creates strict configuration (reject all unknown).
    pub fn strict() -> Self {
        Self {
            reject_unknown: true,
            reject_deprecated: true,
            fail_fast: true,
            allowed_components: HashSet::new(),
            warn_on_unknown: false,
        }
    }

    /// Creates lenient configuration (warn but allow).
    pub fn lenient() -> Self {
        Self {
            reject_unknown: false,
            reject_deprecated: false,
            fail_fast: false,
            allowed_components: HashSet::new(),
            warn_on_unknown: true,
        }
    }

    /// Sets whether to fail on first error.
    pub fn with_fail_fast(mut self, fail_fast: bool) -> Self {
        self.fail_fast = fail_fast;
        self
    }

    /// Sets whether to reject unknown components.
    pub fn with_reject_unknown(mut self, reject: bool) -> Self {
        self.reject_unknown = reject;
        self
    }

    /// Sets whether to reject deprecated components.
    pub fn with_reject_deprecated(mut self, reject: bool) -> Self {
        self.reject_deprecated = reject;
        self
    }

    /// Enables warnings for unknown components.
    pub fn with_warnings(mut self) -> Self {
        self.warn_on_unknown = true;
        self
    }

    /// Disables warnings for unknown components.
    pub fn without_warnings(mut self) -> Self {
        self.warn_on_unknown = false;
        self
    }

    /// Adds an allowed component (bypasses validation).
    pub fn allow_component(mut self, name: impl Into<String>) -> Self {
        self.allowed_components.insert(name.into());
        self
    }

    /// Adds multiple allowed components.
    pub fn allow_components<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for name in names {
            self.allowed_components.insert(name.into());
        }
        self
    }

    /// Checks if a component is in the allowed list.
    pub fn is_allowed(&self, name: &str) -> bool {
        self.allowed_components.contains(name)
    }
}

// ============================================================================
// ComponentValidationResult
// ============================================================================

/// Result of component validation.
///
/// Contains detailed information about validation including unknown components,
/// deprecated components, and warnings.
#[derive(Debug, Clone, Default)]
pub struct ComponentValidationResult {
    /// Whether validation passed.
    pub valid: bool,
    /// Unknown components found.
    pub unknown_components: Vec<String>,
    /// Deprecated components found.
    pub deprecated_components: Vec<String>,
    /// Warnings generated.
    pub warnings: Vec<String>,
}

impl ComponentValidationResult {
    /// Creates a new valid result.
    pub fn new() -> Self {
        Self {
            valid: true,
            unknown_components: Vec::new(),
            deprecated_components: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// Returns true if validation passed.
    pub fn is_valid(&self) -> bool {
        self.valid
    }

    /// Adds an unknown component.
    pub fn add_unknown(&mut self, component: String) {
        self.unknown_components.push(component);
        self.valid = false;
    }

    /// Adds a deprecated component.
    pub fn add_deprecated(&mut self, component: String) {
        self.deprecated_components.push(component);
    }

    /// Marks result as invalid due to deprecated component.
    pub fn mark_deprecated_invalid(&mut self) {
        self.valid = false;
    }

    /// Adds a warning.
    pub fn add_warning(&mut self, warning: String) {
        self.warnings.push(warning);
    }

    /// Merges another result into this one.
    pub fn merge(&mut self, other: ComponentValidationResult) {
        self.valid = self.valid && other.valid;
        self.unknown_components.extend(other.unknown_components);
        self.deprecated_components.extend(other.deprecated_components);
        self.warnings.extend(other.warnings);
    }

    /// Converts to an error if validation failed.
    pub fn to_error(&self) -> Option<UnknownComponentError> {
        if self.unknown_components.is_empty() {
            return None;
        }

        if self.unknown_components.len() == 1 {
            Some(UnknownComponentError::single(
                self.unknown_components[0].clone(),
            ))
        } else {
            Some(UnknownComponentError::multiple(
                self.unknown_components.clone(),
            ))
        }
    }

    /// Returns the total number of issues found.
    pub fn issue_count(&self) -> usize {
        self.unknown_components.len() + self.deprecated_components.len()
    }

    /// Returns true if there are any warnings.
    pub fn has_warnings(&self) -> bool {
        !self.warnings.is_empty()
    }
}

// ============================================================================
// ComponentValidator
// ============================================================================

/// Component validator that checks against the schema registry.
///
/// Validates component names against a schema registry to ensure all
/// components are registered before use.
///
/// # Example
///
/// ```rust,ignore
/// use ecsdb_schema::rejection::{ComponentValidator, ComponentValidationConfig};
/// use std::sync::Arc;
///
/// async fn example(registry: Arc<dyn SchemaRegistry>) {
///     // Create a strict validator
///     let validator = ComponentValidator::strict(registry);
///
///     // Validate a single component
///     validator.validate_component("Position").await?;
///
///     // Validate multiple components
///     validator.validate_components(&["Position", "Velocity"]).await?;
///
///     // Get detailed results
///     let result = validator.validate_detailed(&["Position", "Unknown"]).await;
///     if !result.is_valid() {
///         println!("Unknown: {:?}", result.unknown_components);
///     }
/// }
/// ```
pub struct ComponentValidator<R: SchemaRegistry> {
    registry: Arc<R>,
    config: ComponentValidationConfig,
}

impl<R: SchemaRegistry> ComponentValidator<R> {
    /// Creates a new component validator.
    pub fn new(registry: Arc<R>, config: ComponentValidationConfig) -> Self {
        Self { registry, config }
    }

    /// Creates with strict configuration.
    pub fn strict(registry: Arc<R>) -> Self {
        Self::new(registry, ComponentValidationConfig::strict())
    }

    /// Creates with lenient configuration.
    pub fn lenient(registry: Arc<R>) -> Self {
        Self::new(registry, ComponentValidationConfig::lenient())
    }

    /// Validates a single component name.
    pub async fn validate_component(&self, name: &str) -> Result<(), UnknownComponentError> {
        // Check allowed list
        if self.config.is_allowed(name) {
            return Ok(());
        }

        // Check registry
        match self.registry.exists(name).await {
            Ok(true) => {
                // Component exists, check if deprecated
                if self.config.reject_deprecated {
                    if let Ok(Some(schema)) = self.registry.get(name).await {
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
                    Ok(())
                }
            }
            Err(e) => Err(UnknownComponentError::validation_failed(name, e.to_string())),
        }
    }

    /// Validates multiple component names.
    pub async fn validate_components(&self, names: &[&str]) -> Result<(), UnknownComponentError> {
        let mut result = ComponentValidationResult::new();

        for name in names {
            // Check allowed list
            if self.config.is_allowed(name) {
                continue;
            }

            match self.registry.exists(name).await {
                Ok(true) => {
                    // Check for deprecated
                    if self.config.reject_deprecated {
                        if let Ok(Some(schema)) = self.registry.get(name).await {
                            if schema.is_deprecated() {
                                result.add_deprecated(name.to_string());
                                result.mark_deprecated_invalid();
                            }
                        }
                    }
                }
                Ok(false) => {
                    if self.config.reject_unknown {
                        result.add_unknown(name.to_string());

                        if self.config.fail_fast {
                            return Err(UnknownComponentError::single(*name));
                        }
                    } else if self.config.warn_on_unknown {
                        result.add_warning(format!("Unknown component: {}", name));
                    }
                }
                Err(e) => {
                    return Err(UnknownComponentError::validation_failed(*name, e.to_string()));
                }
            }
        }

        // Check for errors
        if let Some(error) = result.to_error() {
            return Err(error);
        }

        // Check for deprecated components
        if !result.deprecated_components.is_empty() && self.config.reject_deprecated {
            return Err(UnknownComponentError::deprecated(
                result.deprecated_components[0].clone(),
            ));
        }

        Ok(())
    }

    /// Validates components for an entity insert operation.
    pub async fn validate_entity_insert(
        &self,
        component_names: &[&str],
    ) -> Result<(), UnknownComponentError> {
        self.validate_components(component_names).await
    }

    /// Validates components for an entity update operation.
    pub async fn validate_entity_update(
        &self,
        component_names: &[&str],
    ) -> Result<(), UnknownComponentError> {
        self.validate_components(component_names).await
    }

    /// Validates a single component being added.
    pub async fn validate_component_add(
        &self,
        component_name: &str,
    ) -> Result<(), UnknownComponentError> {
        self.validate_component(component_name).await
    }

    /// Gets detailed validation result without failing.
    pub async fn validate_detailed(&self, names: &[&str]) -> ComponentValidationResult {
        let mut result = ComponentValidationResult::new();

        for name in names {
            if self.config.is_allowed(name) {
                continue;
            }

            match self.registry.exists(name).await {
                Ok(true) => {
                    if let Ok(Some(schema)) = self.registry.get(name).await {
                        if schema.is_deprecated() {
                            result.add_deprecated(name.to_string());
                            if self.config.reject_deprecated {
                                result.mark_deprecated_invalid();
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

    /// Gets the configuration.
    pub fn config(&self) -> &ComponentValidationConfig {
        &self.config
    }

    /// Updates the configuration.
    pub fn set_config(&mut self, config: ComponentValidationConfig) {
        self.config = config;
    }

    /// Returns a reference to the registry.
    pub fn registry(&self) -> &Arc<R> {
        &self.registry
    }
}

impl<R: SchemaRegistry> std::fmt::Debug for ComponentValidator<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComponentValidator")
            .field("config", &self.config)
            .finish()
    }
}

// ============================================================================
// Traits
// ============================================================================

/// Trait for types that can validate their components.
pub trait ValidatesComponents {
    /// Gets the component names to validate.
    fn component_names(&self) -> Vec<&str>;
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{ComponentSchema, SchemaVersion};
    use crate::error::SchemaError;
    use crate::registry::{ListOptions, SchemaInfo};
    use crate::validation::ValidationResult;
    use crate::SchemaId;
    use async_trait::async_trait;
    use serde_json::Value as JsonValue;
    use std::collections::HashMap;
    use std::sync::RwLock;

    // Mock registry for testing
    struct MockRegistry {
        components: RwLock<HashMap<String, ComponentSchema>>,
    }

    impl MockRegistry {
        fn new() -> Self {
            Self {
                components: RwLock::new(HashMap::new()),
            }
        }

        fn register(&self, name: &str) {
            let schema = ComponentSchema::new(name, serde_json::json!({}));
            self.components
                .write()
                .unwrap()
                .insert(name.to_string(), schema);
        }

        fn register_deprecated(&self, name: &str) {
            let mut schema = ComponentSchema::new(name, serde_json::json!({}));
            schema.deprecate();
            self.components
                .write()
                .unwrap()
                .insert(name.to_string(), schema);
        }
    }

    #[async_trait]
    impl SchemaRegistry for MockRegistry {
        async fn register(&self, schema: ComponentSchema) -> Result<SchemaId, SchemaError> {
            let id = schema.id();
            self.components
                .write()
                .unwrap()
                .insert(schema.name.clone(), schema);
            Ok(id)
        }

        async fn get(&self, name: &str) -> Result<Option<ComponentSchema>, SchemaError> {
            Ok(self.components.read().unwrap().get(name).cloned())
        }

        async fn get_version(
            &self,
            name: &str,
            _version: &SchemaVersion,
        ) -> Result<Option<ComponentSchema>, SchemaError> {
            self.get(name).await
        }

        async fn list(&self, _options: ListOptions) -> Result<Vec<SchemaInfo>, SchemaError> {
            Ok(self
                .components
                .read()
                .unwrap()
                .values()
                .map(SchemaInfo::from_schema)
                .collect())
        }

        async fn list_versions(&self, _name: &str) -> Result<Vec<SchemaVersion>, SchemaError> {
            Ok(vec![SchemaVersion::initial()])
        }

        async fn deprecate(&self, name: &str, _version: &SchemaVersion) -> Result<(), SchemaError> {
            if let Some(schema) = self.components.write().unwrap().get_mut(name) {
                schema.deprecate();
            }
            Ok(())
        }

        async fn validate(
            &self,
            _name: &str,
            _data: &JsonValue,
        ) -> Result<ValidationResult, SchemaError> {
            Ok(ValidationResult::default())
        }

        async fn validate_version(
            &self,
            _name: &str,
            _version: &SchemaVersion,
            _data: &JsonValue,
        ) -> Result<ValidationResult, SchemaError> {
            Ok(ValidationResult::default())
        }
    }

    // ========================================================================
    // UnknownComponentError tests
    // ========================================================================

    #[test]
    fn test_error_single() {
        let err = UnknownComponentError::single("Position");
        assert!(err.is_single());
        assert!(!err.is_multiple());
        assert_eq!(err.unknown_components(), vec!["Position"]);
        assert!(err.to_string().contains("Position"));
    }

    #[test]
    fn test_error_multiple() {
        let err = UnknownComponentError::multiple(vec!["A".into(), "B".into()]);
        assert!(err.is_multiple());
        assert!(!err.is_single());
        assert_eq!(err.unknown_components().len(), 2);
    }

    #[test]
    fn test_error_deprecated() {
        let err = UnknownComponentError::deprecated("OldComponent");
        assert!(err.is_deprecated());
        assert!(err.to_string().contains("deprecated"));
    }

    #[test]
    fn test_error_validation_failed() {
        let err = UnknownComponentError::validation_failed("Test", "registry error");
        assert!(err.to_string().contains("registry error"));
    }

    // ========================================================================
    // ComponentValidationConfig tests
    // ========================================================================

    #[test]
    fn test_config_strict() {
        let config = ComponentValidationConfig::strict();
        assert!(config.reject_unknown);
        assert!(config.reject_deprecated);
        assert!(config.fail_fast);
        assert!(!config.warn_on_unknown);
    }

    #[test]
    fn test_config_lenient() {
        let config = ComponentValidationConfig::lenient();
        assert!(!config.reject_unknown);
        assert!(!config.reject_deprecated);
        assert!(!config.fail_fast);
        assert!(config.warn_on_unknown);
    }

    #[test]
    fn test_config_builder() {
        let config = ComponentValidationConfig::strict()
            .with_fail_fast(false)
            .with_reject_deprecated(false)
            .with_warnings()
            .allow_component("Special");

        assert!(config.reject_unknown);
        assert!(!config.reject_deprecated);
        assert!(!config.fail_fast);
        assert!(config.warn_on_unknown);
        assert!(config.is_allowed("Special"));
        assert!(!config.is_allowed("Other"));
    }

    #[test]
    fn test_config_allow_multiple() {
        let config =
            ComponentValidationConfig::strict().allow_components(["A", "B", "C"].iter().copied());

        assert!(config.is_allowed("A"));
        assert!(config.is_allowed("B"));
        assert!(config.is_allowed("C"));
        assert!(!config.is_allowed("D"));
    }

    #[test]
    fn test_config_serialization() {
        let config = ComponentValidationConfig::strict().allow_component("Test");
        let json = serde_json::to_string(&config).unwrap();
        let restored: ComponentValidationConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(config.reject_unknown, restored.reject_unknown);
        assert!(restored.is_allowed("Test"));
    }

    // ========================================================================
    // ComponentValidationResult tests
    // ========================================================================

    #[test]
    fn test_result_new() {
        let result = ComponentValidationResult::new();
        assert!(result.is_valid());
        assert!(result.unknown_components.is_empty());
        assert!(result.deprecated_components.is_empty());
        assert!(!result.has_warnings());
    }

    #[test]
    fn test_result_add_unknown() {
        let mut result = ComponentValidationResult::new();
        result.add_unknown("Unknown".to_string());

        assert!(!result.is_valid());
        assert_eq!(result.unknown_components, vec!["Unknown"]);
    }

    #[test]
    fn test_result_add_deprecated() {
        let mut result = ComponentValidationResult::new();
        result.add_deprecated("Old".to_string());

        assert!(result.is_valid()); // Deprecated alone doesn't invalidate
        assert_eq!(result.deprecated_components, vec!["Old"]);
    }

    #[test]
    fn test_result_add_warning() {
        let mut result = ComponentValidationResult::new();
        result.add_warning("Something happened".to_string());

        assert!(result.is_valid());
        assert!(result.has_warnings());
        assert_eq!(result.warnings.len(), 1);
    }

    #[test]
    fn test_result_merge() {
        let mut result1 = ComponentValidationResult::new();
        result1.add_unknown("A".to_string());

        let mut result2 = ComponentValidationResult::new();
        result2.add_unknown("B".to_string());
        result2.add_deprecated("C".to_string());

        result1.merge(result2);

        assert!(!result1.is_valid());
        assert_eq!(result1.unknown_components, vec!["A", "B"]);
        assert_eq!(result1.deprecated_components, vec!["C"]);
    }

    #[test]
    fn test_result_to_error_none() {
        let result = ComponentValidationResult::new();
        assert!(result.to_error().is_none());
    }

    #[test]
    fn test_result_to_error_single() {
        let mut result = ComponentValidationResult::new();
        result.add_unknown("Test".to_string());

        let error = result.to_error().unwrap();
        assert!(error.is_single());
    }

    #[test]
    fn test_result_to_error_multiple() {
        let mut result = ComponentValidationResult::new();
        result.add_unknown("A".to_string());
        result.add_unknown("B".to_string());

        let error = result.to_error().unwrap();
        assert!(error.is_multiple());
    }

    #[test]
    fn test_result_issue_count() {
        let mut result = ComponentValidationResult::new();
        result.add_unknown("A".to_string());
        result.add_unknown("B".to_string());
        result.add_deprecated("C".to_string());

        assert_eq!(result.issue_count(), 3);
    }

    // ========================================================================
    // ComponentValidator tests
    // ========================================================================

    #[tokio::test]
    async fn test_validator_accept_known() {
        let registry = Arc::new(MockRegistry::new());
        registry.register("Position");

        let validator = ComponentValidator::strict(registry);
        let result = validator.validate_component("Position").await;

        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_validator_reject_unknown() {
        let registry = Arc::new(MockRegistry::new());
        let validator = ComponentValidator::strict(registry);

        let result = validator.validate_component("Unknown").await;

        assert!(result.is_err());
        assert!(matches!(
            result.unwrap_err(),
            UnknownComponentError::SingleUnknown { .. }
        ));
    }

    #[tokio::test]
    async fn test_validator_multiple_unknown() {
        let registry = Arc::new(MockRegistry::new());
        let config = ComponentValidationConfig::strict().with_fail_fast(false);
        let validator = ComponentValidator::new(registry, config);

        let result = validator
            .validate_components(&["Unknown1", "Unknown2"])
            .await;

        assert!(result.is_err());
        if let Err(UnknownComponentError::MultipleUnknown { components }) = result {
            assert_eq!(components.len(), 2);
        } else {
            panic!("Expected MultipleUnknown error");
        }
    }

    #[tokio::test]
    async fn test_validator_fail_fast() {
        let registry = Arc::new(MockRegistry::new());
        let validator = ComponentValidator::strict(registry);

        let result = validator
            .validate_components(&["Unknown1", "Unknown2"])
            .await;

        assert!(result.is_err());
        // Should be single error due to fail-fast
        assert!(matches!(
            result.unwrap_err(),
            UnknownComponentError::SingleUnknown { .. }
        ));
    }

    #[tokio::test]
    async fn test_validator_lenient_mode() {
        let registry = Arc::new(MockRegistry::new());
        let validator = ComponentValidator::lenient(registry);

        let result = validator.validate_component("Unknown").await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_validator_allowed_bypass() {
        let registry = Arc::new(MockRegistry::new());
        let config = ComponentValidationConfig::strict().allow_component("Special");
        let validator = ComponentValidator::new(registry, config);

        let result = validator.validate_component("Special").await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_validator_deprecated_rejection() {
        let registry = Arc::new(MockRegistry::new());
        registry.register_deprecated("OldComponent");

        let validator = ComponentValidator::strict(registry);
        let result = validator.validate_component("OldComponent").await;

        assert!(result.is_err());
        assert!(matches!(
            result.unwrap_err(),
            UnknownComponentError::DeprecatedComponent { .. }
        ));
    }

    #[tokio::test]
    async fn test_validator_deprecated_allowed() {
        let registry = Arc::new(MockRegistry::new());
        registry.register_deprecated("OldComponent");

        let config = ComponentValidationConfig::strict().with_reject_deprecated(false);
        let validator = ComponentValidator::new(registry, config);

        let result = validator.validate_component("OldComponent").await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_validator_entity_insert() {
        let registry = Arc::new(MockRegistry::new());
        registry.register("Position");
        registry.register("Velocity");

        let validator = ComponentValidator::strict(registry);

        let result = validator
            .validate_entity_insert(&["Position", "Velocity"])
            .await;
        assert!(result.is_ok());

        let result = validator
            .validate_entity_insert(&["Position", "Unknown"])
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_validator_entity_update() {
        let registry = Arc::new(MockRegistry::new());
        registry.register("Health");

        let validator = ComponentValidator::strict(registry);

        let result = validator.validate_entity_update(&["Health"]).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_validator_component_add() {
        let registry = Arc::new(MockRegistry::new());
        registry.register("Armor");

        let validator = ComponentValidator::strict(registry);

        let result = validator.validate_component_add("Armor").await;
        assert!(result.is_ok());

        let result = validator.validate_component_add("Shield").await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_validator_detailed_result() {
        let registry = Arc::new(MockRegistry::new());
        registry.register("Position");
        registry.register_deprecated("OldComponent");

        let validator = ComponentValidator::strict(registry);
        let result = validator
            .validate_detailed(&["Position", "Unknown", "OldComponent"])
            .await;

        assert!(!result.is_valid());
        assert_eq!(result.unknown_components, vec!["Unknown"]);
        assert_eq!(result.deprecated_components, vec!["OldComponent"]);
    }

    #[tokio::test]
    async fn test_validator_detailed_lenient() {
        let registry = Arc::new(MockRegistry::new());
        let validator = ComponentValidator::lenient(registry);

        let result = validator.validate_detailed(&["Unknown1", "Unknown2"]).await;

        assert!(result.is_valid()); // Lenient mode
        assert!(result.has_warnings());
        assert_eq!(result.warnings.len(), 2);
    }

    #[tokio::test]
    async fn test_validator_config_access() {
        let registry = Arc::new(MockRegistry::new());
        let mut validator = ComponentValidator::strict(registry);

        assert!(validator.config().reject_unknown);

        validator.set_config(ComponentValidationConfig::lenient());
        assert!(!validator.config().reject_unknown);
    }

    #[tokio::test]
    async fn test_validator_debug() {
        let registry = Arc::new(MockRegistry::new());
        let validator = ComponentValidator::strict(registry);

        let debug = format!("{:?}", validator);
        assert!(debug.contains("ComponentValidator"));
    }

    #[tokio::test]
    async fn test_validator_mixed_known_unknown() {
        let registry = Arc::new(MockRegistry::new());
        registry.register("Position");
        registry.register("Velocity");

        let config = ComponentValidationConfig::strict().with_fail_fast(false);
        let validator = ComponentValidator::new(registry, config);

        let result = validator
            .validate_components(&["Position", "Unknown", "Velocity", "AlsoUnknown"])
            .await;

        assert!(result.is_err());
        if let Err(UnknownComponentError::MultipleUnknown { components }) = result {
            assert_eq!(components, vec!["Unknown", "AlsoUnknown"]);
        } else {
            panic!("Expected MultipleUnknown error");
        }
    }

    #[tokio::test]
    async fn test_validator_empty_components() {
        let registry = Arc::new(MockRegistry::new());
        let validator = ComponentValidator::strict(registry);

        let result = validator.validate_components(&[]).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_validator_all_allowed() {
        let registry = Arc::new(MockRegistry::new());
        let config =
            ComponentValidationConfig::strict().allow_components(["A", "B", "C"].iter().copied());
        let validator = ComponentValidator::new(registry, config);

        let result = validator.validate_components(&["A", "B", "C"]).await;
        assert!(result.is_ok());
    }
}
