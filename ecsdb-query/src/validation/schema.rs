//! Schema-aware query validator.
//!
//! This module provides the [`SchemaValidator`] which validates queries
//! against a known schema, checking that component names exist and
//! property types are compatible with operators.

use std::collections::HashMap;

use super::{
    validate_structure, PropertyType, QueryValidator, ValidationResult, ValidationWarning,
    WarningCode,
};
use crate::ast::{
    AggregateOp, AggregateSpec, ComponentPredicate, PropertyPath, PropertyPredicate, QueryAst,
    Selection,
};
use crate::error::{Location, ValidationError};

/// Information about a registered component.
#[derive(Debug)]
struct ComponentInfo {
    /// Known properties and their types.
    properties: HashMap<String, PropertyType>,
    /// Whether this component is deprecated.
    deprecated: bool,
}

/// Schema-aware query validator.
///
/// Validates queries against a known schema, checking:
/// - Component names exist
/// - Property paths are valid
/// - Property types match operator requirements
/// - Aggregate functions have valid targets
///
/// # Example
///
/// ```rust
/// use ecsdb_query::validation::{SchemaValidator, QueryValidator, PropertyType};
/// use ecsdb_query::parse;
/// use std::collections::HashMap;
///
/// let mut validator = SchemaValidator::new();
///
/// // Register a Position component with x, y, z properties
/// validator.register_component("Position", HashMap::from([
///     ("x".to_string(), PropertyType::Float),
///     ("y".to_string(), PropertyType::Float),
///     ("z".to_string(), PropertyType::Float),
/// ]));
///
/// // Register a Health component
/// validator.register_component("Health", HashMap::from([
///     ("current".to_string(), PropertyType::Integer),
///     ("max".to_string(), PropertyType::Integer),
/// ]));
///
/// // Validate a query
/// let ast = parse(r#"{"Position": {"x": {"$gt": 0}}}"#).unwrap();
/// let result = validator.validate(&ast);
/// assert!(result.is_valid());
///
/// // Invalid query - unknown component
/// let ast = parse(r#"{"Unknown": {}}"#).unwrap();
/// let result = validator.validate(&ast);
/// assert!(!result.is_valid());
/// ```
#[derive(Debug, Default)]
pub struct SchemaValidator {
    /// Known components and their schemas.
    components: HashMap<String, ComponentInfo>,
}

impl SchemaValidator {
    /// Create a new empty schema validator.
    pub fn new() -> Self {
        Self {
            components: HashMap::new(),
        }
    }

    /// Register a component with its properties.
    ///
    /// # Arguments
    ///
    /// * `name` - The component type name
    /// * `properties` - Map of property names to their types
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

    /// Mark a component as deprecated.
    ///
    /// Queries using deprecated components will generate warnings.
    pub fn mark_deprecated(&mut self, name: &str) {
        if let Some(info) = self.components.get_mut(name) {
            info.deprecated = true;
        }
    }

    /// Validate a query against the schema.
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
                    let op = if matches!(query, QueryAst::And(_)) {
                        "$and"
                    } else {
                        "$or"
                    };
                    let child_loc = location.push(format!("{}[{}]", op, i));
                    self.validate_against_schema(child, result, child_loc);
                }
            }
            QueryAst::Not(inner) => {
                self.validate_against_schema(inner, result, location.push("$not"));
            }
            QueryAst::HasChild { query, .. } => {
                self.validate_against_schema(query, result, location.push("$child"));
            }
            QueryAst::HasParent { query, .. } => {
                self.validate_against_schema(query, result, location.push("$parent"));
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
            QueryAst::Changed { components: Some(comps), .. } => {
                for comp in comps {
                    if !self.component_exists(comp) {
                        result.add_error(ValidationError::unknown_component(
                            comp,
                            location.clone(),
                        ));
                    }
                }
            }
            _ => {}
        }
    }

    /// Validate a component reference and its predicates.
    fn validate_component(
        &self,
        name: &str,
        predicates: &[ComponentPredicate],
        result: &mut ValidationResult,
        location: &Location,
    ) {
        // Check component exists
        if !self.component_exists(name) {
            result.add_error(ValidationError::unknown_component(name, location.clone()));
            // Check for similar component names to provide hints
            if let Some(suggestion) = self.find_similar_component(name) {
                result.errors.last_mut().unwrap().message =
                    format!("unknown component: '{}'. Did you mean '{}'?", name, suggestion);
            }
            return;
        }

        // Check for deprecation
        if let Some(info) = self.components.get(name) {
            if info.deprecated {
                result.add_warning(ValidationWarning {
                    message: format!("component '{}' is deprecated", name),
                    location: location.clone(),
                    code: WarningCode::DeprecatedComponent,
                });
            }
        }

        // Validate each predicate
        for pred in predicates {
            self.validate_property_predicate(name, &pred.path, &pred.predicate, result, location);
        }
    }

    /// Validate a property predicate against the schema.
    fn validate_property_predicate(
        &self,
        component: &str,
        path: &PropertyPath,
        predicate: &PropertyPredicate,
        result: &mut ValidationResult,
        location: &Location,
    ) {
        // Get the property type
        let prop_type = match self.property_type(component, path) {
            Some(t) => t,
            None => {
                result.add_error(ValidationError::unknown_property(
                    component,
                    &path.to_dotted(),
                    location.clone(),
                ));
                // Check for similar property names
                if let Some(suggestion) = self.find_similar_property(component, &path.to_dotted()) {
                    result.errors.last_mut().unwrap().message = format!(
                        "unknown property '{}' on component '{}'. Did you mean '{}'?",
                        path.to_dotted(),
                        component,
                        suggestion
                    );
                }
                return;
            }
        };

        // Validate operator compatibility
        match predicate {
            PropertyPredicate::GreaterThan(_)
            | PropertyPredicate::GreaterThanOrEqual(_)
            | PropertyPredicate::LessThan(_)
            | PropertyPredicate::LessThanOrEqual(_)
            | PropertyPredicate::Between { .. } => {
                if !prop_type.is_comparable() {
                    result.add_error(ValidationError::type_mismatch(
                        "comparable type (string, integer, or float)",
                        &format!("{}", prop_type),
                        location.clone(),
                    ));
                }
            }
            PropertyPredicate::ILike(_) | PropertyPredicate::Regex(_) => {
                if prop_type != PropertyType::String {
                    result.add_error(ValidationError::type_mismatch(
                        "string",
                        &format!("{}", prop_type),
                        location.clone(),
                    ));
                }
            }
            PropertyPredicate::Contains(_)
            | PropertyPredicate::ContainsAll(_)
            | PropertyPredicate::ContainsAny(_)
            | PropertyPredicate::Size(_) => {
                if !prop_type.is_array() && prop_type != PropertyType::String {
                    result.add_error(ValidationError::type_mismatch(
                        "array or string",
                        &format!("{}", prop_type),
                        location.clone(),
                    ));
                }
            }
            PropertyPredicate::And(preds) => {
                for p in preds {
                    self.validate_property_predicate(component, path, p, result, location);
                }
            }
            PropertyPredicate::Or(preds) => {
                for p in preds {
                    self.validate_property_predicate(component, path, p, result, location);
                }
            }
            PropertyPredicate::Not(inner) => {
                self.validate_property_predicate(component, path, inner, result, location);
            }
            _ => {}
        }
    }

    /// Validate aggregate specification against schema.
    fn validate_aggregate_schema(
        &self,
        spec: &AggregateSpec,
        result: &mut ValidationResult,
        location: &Location,
    ) {
        // Validate each selection
        for selection in &spec.select {
            self.validate_selection(selection, result, location);
        }

        // Validate group-by expressions
        for group in &spec.group_by {
            if !self.component_exists(&group.component) {
                result.add_error(ValidationError::unknown_component(
                    &group.component,
                    location.clone(),
                ));
            } else if self.property_type(&group.component, &group.property).is_none() {
                result.add_error(ValidationError::unknown_property(
                    &group.component,
                    &group.property.to_dotted(),
                    location.clone(),
                ));
            }
        }
    }

    /// Validate a selection expression.
    fn validate_selection(
        &self,
        selection: &Selection,
        result: &mut ValidationResult,
        location: &Location,
    ) {
        // Check component exists
        if !self.component_exists(&selection.component) {
            result.add_error(ValidationError::unknown_component(
                &selection.component,
                location.clone(),
            ));
            return;
        }

        // For count without property, no further validation needed
        if matches!(selection.op, AggregateOp::Count) && selection.property.is_empty() {
            return;
        }

        // Check property exists
        let prop_type = match self.property_type(&selection.component, &selection.property) {
            Some(t) => t,
            None => {
                result.add_error(ValidationError::unknown_property(
                    &selection.component,
                    &selection.property.to_dotted(),
                    location.clone(),
                ));
                return;
            }
        };

        // Validate aggregate function compatibility
        match selection.op {
            AggregateOp::Sum | AggregateOp::Avg => {
                if !prop_type.is_numeric() {
                    result.add_error(ValidationError::type_mismatch(
                        "numeric type (integer or float)",
                        &format!("{}", prop_type),
                        location.clone(),
                    ));
                }
            }
            AggregateOp::Min | AggregateOp::Max => {
                if !prop_type.is_comparable() {
                    result.add_error(ValidationError::type_mismatch(
                        "comparable type",
                        &format!("{}", prop_type),
                        location.clone(),
                    ));
                }
            }
            _ => {}
        }
    }

    /// Find a similar component name for suggestions.
    fn find_similar_component(&self, name: &str) -> Option<String> {
        let name_lower = name.to_lowercase();
        self.components
            .keys()
            .find(|k| {
                let k_lower = k.to_lowercase();
                // Check for case-insensitive match or prefix match
                k_lower == name_lower
                    || k_lower.starts_with(&name_lower)
                    || name_lower.starts_with(&k_lower)
                    || levenshtein_distance(&k_lower, &name_lower) <= 2
            })
            .cloned()
    }

    /// Find a similar property name for suggestions.
    fn find_similar_property(&self, component: &str, property: &str) -> Option<String> {
        let info = self.components.get(component)?;
        let prop_lower = property.to_lowercase();

        info.properties
            .keys()
            .find(|k| {
                let k_lower = k.to_lowercase();
                k_lower == prop_lower
                    || k_lower.starts_with(&prop_lower)
                    || prop_lower.starts_with(&k_lower)
                    || levenshtein_distance(&k_lower, &prop_lower) <= 2
            })
            .cloned()
    }
}

impl QueryValidator for SchemaValidator {
    fn validate(&self, query: &QueryAst) -> ValidationResult {
        // First do structural validation
        let mut result = validate_structure(query);

        // Then do schema-aware validation
        self.validate_against_schema(query, &mut result, Location::root());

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

/// Calculate Levenshtein distance between two strings.
fn levenshtein_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();

    let m = a_chars.len();
    let n = b_chars.len();

    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }

    let mut prev = (0..=n).collect::<Vec<_>>();
    let mut curr = vec![0; n + 1];

    for i in 1..=m {
        curr[0] = i;
        for j in 1..=n {
            let cost = if a_chars[i - 1] == b_chars[j - 1] { 0 } else { 1 };
            curr[j] = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    prev[n]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{ComponentPredicate, PropertyPredicate};
    use crate::error::ValidationErrorCode;
    use crate::parse;

    fn create_test_validator() -> SchemaValidator {
        let mut validator = SchemaValidator::new();

        validator.register_component(
            "Position",
            HashMap::from([
                ("x".to_string(), PropertyType::Float),
                ("y".to_string(), PropertyType::Float),
                ("z".to_string(), PropertyType::Float),
            ]),
        );

        validator.register_component(
            "Health",
            HashMap::from([
                ("current".to_string(), PropertyType::Integer),
                ("max".to_string(), PropertyType::Integer),
            ]),
        );

        validator.register_component(
            "Name",
            HashMap::from([("value".to_string(), PropertyType::String)]),
        );

        validator.register_component(
            "Tags",
            HashMap::from([(
                "items".to_string(),
                PropertyType::Array(Box::new(PropertyType::String)),
            )]),
        );

        validator
    }

    #[test]
    fn test_schema_validator_new() {
        let validator = SchemaValidator::new();
        assert!(!validator.component_exists("Position"));
    }

    #[test]
    fn test_register_component() {
        let mut validator = SchemaValidator::new();
        validator.register_component(
            "Position",
            HashMap::from([("x".to_string(), PropertyType::Float)]),
        );
        assert!(validator.component_exists("Position"));
    }

    #[test]
    fn test_mark_deprecated() {
        let mut validator = SchemaValidator::new();
        validator.register_component("OldComponent", HashMap::new());
        validator.mark_deprecated("OldComponent");

        let ast = parse(r#"{"OldComponent": {}}"#).unwrap();
        let result = validator.validate(&ast);
        assert!(result.is_valid());
        assert!(result.has_warnings());
        assert_eq!(result.warnings[0].code, WarningCode::DeprecatedComponent);
    }

    #[test]
    fn test_validate_known_component() {
        let validator = create_test_validator();
        let ast = parse(r#"{"Position": {}}"#).unwrap();
        let result = validator.validate(&ast);
        assert!(result.is_valid());
    }

    #[test]
    fn test_validate_unknown_component() {
        let validator = create_test_validator();
        let ast = parse(r#"{"Unknown": {}}"#).unwrap();
        let result = validator.validate(&ast);
        assert!(!result.is_valid());
        assert_eq!(result.errors[0].code, ValidationErrorCode::UnknownComponent);
    }

    #[test]
    fn test_validate_known_property() {
        let validator = create_test_validator();
        let ast = parse(r#"{"Position": {"x": {"$gt": 0}}}"#).unwrap();
        let result = validator.validate(&ast);
        assert!(result.is_valid());
    }

    #[test]
    fn test_validate_unknown_property() {
        let validator = create_test_validator();
        let ast = parse(r#"{"Position": {"unknown": {"$gt": 0}}}"#).unwrap();
        let result = validator.validate(&ast);
        assert!(!result.is_valid());
        assert_eq!(result.errors[0].code, ValidationErrorCode::UnknownProperty);
    }

    #[test]
    fn test_validate_comparison_on_non_comparable() {
        let mut validator = SchemaValidator::new();
        validator.register_component(
            "Flag",
            HashMap::from([("active".to_string(), PropertyType::Boolean)]),
        );

        // Build AST directly since parser rejects $gt on boolean
        let ast = QueryAst::Component {
            name: "Flag".to_string(),
            predicates: vec![ComponentPredicate::simple(
                "active",
                PropertyPredicate::GreaterThan(serde_json::json!(1)),
            )],
        };
        let result = validator.validate(&ast);
        assert!(!result.is_valid());
        assert_eq!(result.errors[0].code, ValidationErrorCode::TypeMismatch);
    }

    #[test]
    fn test_validate_ilike_on_string() {
        let validator = create_test_validator();
        let ast = parse(r#"{"Name": {"value": {"$ilike": "John%"}}}"#).unwrap();
        let result = validator.validate(&ast);
        assert!(result.is_valid());
    }

    #[test]
    fn test_validate_ilike_on_non_string() {
        let validator = create_test_validator();
        let ast = parse(r#"{"Position": {"x": {"$ilike": "test%"}}}"#).unwrap();
        let result = validator.validate(&ast);
        assert!(!result.is_valid());
        assert_eq!(result.errors[0].code, ValidationErrorCode::TypeMismatch);
    }

    #[test]
    fn test_validate_contains_on_array() {
        let validator = create_test_validator();
        let ast = parse(r#"{"Tags": {"items": {"$contains": "important"}}}"#).unwrap();
        let result = validator.validate(&ast);
        assert!(result.is_valid());
    }

    #[test]
    fn test_validate_contains_on_non_array() {
        let validator = create_test_validator();
        let ast = parse(r#"{"Health": {"current": {"$contains": 50}}}"#).unwrap();
        let result = validator.validate(&ast);
        assert!(!result.is_valid());
    }

    #[test]
    fn test_validate_nested_and_or() {
        let validator = create_test_validator();
        let ast =
            parse(r#"{"$and": [{"Position": {}}, {"$or": [{"Health": {}}, {"Name": {}}]}]}"#)
                .unwrap();
        let result = validator.validate(&ast);
        assert!(result.is_valid());
    }

    #[test]
    fn test_validate_child_query() {
        let validator = create_test_validator();
        let ast = parse(r#"{"$child": {"Position": {}}}"#).unwrap();
        let result = validator.validate(&ast);
        assert!(result.is_valid());
    }

    #[test]
    fn test_validate_changed_with_known_components() {
        let validator = create_test_validator();
        let ast = parse(
            r#"{"$changed": {"from": "2024-01-01T00:00:00Z", "to": "2024-01-02T00:00:00Z", "components": ["Position"]}}"#,
        )
        .unwrap();
        let result = validator.validate(&ast);
        assert!(result.is_valid());
    }

    #[test]
    fn test_validate_changed_with_unknown_components() {
        let validator = create_test_validator();
        let ast = parse(
            r#"{"$changed": {"from": "2024-01-01T00:00:00Z", "to": "2024-01-02T00:00:00Z", "components": ["Unknown"]}}"#,
        )
        .unwrap();
        let result = validator.validate(&ast);
        assert!(!result.is_valid());
    }

    #[test]
    fn test_component_exists() {
        let validator = create_test_validator();
        assert!(validator.component_exists("Position"));
        assert!(validator.component_exists("Health"));
        assert!(!validator.component_exists("Unknown"));
    }

    #[test]
    fn test_property_type() {
        let validator = create_test_validator();

        let x_type = validator.property_type("Position", &PropertyPath::single("x"));
        assert_eq!(x_type, Some(PropertyType::Float));

        let current_type = validator.property_type("Health", &PropertyPath::single("current"));
        assert_eq!(current_type, Some(PropertyType::Integer));

        let unknown_type = validator.property_type("Position", &PropertyPath::single("unknown"));
        assert_eq!(unknown_type, None);
    }

    #[test]
    fn test_levenshtein_distance() {
        assert_eq!(levenshtein_distance("", ""), 0);
        assert_eq!(levenshtein_distance("a", ""), 1);
        assert_eq!(levenshtein_distance("", "a"), 1);
        assert_eq!(levenshtein_distance("abc", "abc"), 0);
        assert_eq!(levenshtein_distance("abc", "abd"), 1);
        assert_eq!(levenshtein_distance("kitten", "sitting"), 3);
    }

    #[test]
    fn test_suggestion_for_similar_component() {
        let validator = create_test_validator();
        // "Positon" is close to "Position"
        let ast = parse(r#"{"Positon": {}}"#).unwrap();
        let result = validator.validate(&ast);
        assert!(!result.is_valid());
        assert!(result.errors[0].message.contains("Did you mean"));
    }

    #[test]
    fn test_collect_all_errors() {
        let validator = create_test_validator();
        let ast = parse(r#"{"$and": [{"Unknown1": {}}, {"Unknown2": {}}]}"#).unwrap();
        let result = validator.validate(&ast);
        assert!(!result.is_valid());
        assert_eq!(result.errors.len(), 2);
    }
}
