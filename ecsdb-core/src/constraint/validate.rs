//! Constraint creation validation.
//!
//! This module provides validation logic for constraint creation that ensures
//! a new constraint can be safely added to the system. This includes validating
//! field paths against the component schema, checking for conflicts with existing
//! constraints, and optionally validating existing data.

use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use super::{FieldPath, KeyExtractor, UniqueConstraint};

/// Mode for constraint validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ValidationMode {
    /// Only check if constraint would be valid (no side effects).
    CheckOnly,
    /// Validate and prepare for creation.
    PrepareCreate,
    /// Full validation including existing data scan.
    #[default]
    Full,
}

/// Options for constraint creation validation.
#[derive(Debug, Clone)]
pub struct ConstraintValidationOptions {
    /// Validation mode.
    pub mode: ValidationMode,
    /// Check existing data for violations.
    pub check_existing_data: bool,
    /// Maximum violations to report before stopping.
    pub max_violations: usize,
    /// Allow creation even if data violations exist.
    pub allow_with_violations: bool,
    /// Validate schema compatibility.
    pub validate_schema: bool,
}

impl Default for ConstraintValidationOptions {
    fn default() -> Self {
        Self {
            mode: ValidationMode::Full,
            check_existing_data: true,
            max_violations: 100,
            allow_with_violations: false,
            validate_schema: true,
        }
    }
}

impl ConstraintValidationOptions {
    /// Create options for check-only mode.
    pub fn check_only() -> Self {
        Self {
            mode: ValidationMode::CheckOnly,
            check_existing_data: false,
            max_violations: 10,
            allow_with_violations: false,
            validate_schema: true,
        }
    }

    /// Create options for prepare-create mode.
    pub fn prepare_create() -> Self {
        Self {
            mode: ValidationMode::PrepareCreate,
            check_existing_data: false,
            max_violations: 100,
            allow_with_violations: false,
            validate_schema: true,
        }
    }

    /// Skip data checking.
    pub fn skip_data_check(mut self) -> Self {
        self.check_existing_data = false;
        self
    }

    /// Allow violations during creation.
    pub fn allow_violations(mut self) -> Self {
        self.allow_with_violations = true;
        self
    }

    /// Set maximum violations to report.
    pub fn with_max_violations(mut self, max: usize) -> Self {
        self.max_violations = max;
        self
    }

    /// Skip schema validation.
    pub fn skip_schema_validation(mut self) -> Self {
        self.validate_schema = false;
        self
    }
}

/// Result of validating a single field path.
#[derive(Debug, Clone)]
pub struct FieldValidationResult {
    /// The field being validated.
    pub field: FieldPath,
    /// Whether the field is valid.
    pub valid: bool,
    /// Error message if invalid.
    pub error: Option<String>,
    /// Field type if valid.
    pub field_type: Option<String>,
}

impl FieldValidationResult {
    /// Create a valid field result.
    pub fn valid(field: FieldPath, field_type: String) -> Self {
        Self {
            field,
            valid: true,
            error: None,
            field_type: Some(field_type),
        }
    }

    /// Create an invalid field result.
    pub fn invalid(field: FieldPath, error: String) -> Self {
        Self {
            field,
            valid: false,
            error: Some(error),
            field_type: None,
        }
    }

    /// Check if the field is valid.
    pub fn is_valid(&self) -> bool {
        self.valid
    }
}

/// Data violation found during validation.
#[derive(Debug, Clone)]
pub struct DataViolation {
    /// Entity IDs with duplicate key.
    pub entity_ids: Vec<Uuid>,
    /// The duplicate key bytes.
    pub duplicate_key: Vec<u8>,
    /// Human-readable key display.
    pub key_display: String,
}

impl DataViolation {
    /// Create a new data violation.
    pub fn new(entity_ids: Vec<Uuid>, duplicate_key: Vec<u8>) -> Self {
        let key_display = format!("{:02x?}", duplicate_key);
        Self {
            entity_ids,
            duplicate_key,
            key_display,
        }
    }

    /// Get the number of entities involved.
    pub fn entity_count(&self) -> usize {
        self.entity_ids.len()
    }
}

/// Complete validation report.
#[derive(Debug, Clone)]
pub struct ConstraintValidationReport {
    /// Whether the constraint is valid to create.
    pub valid: bool,
    /// The constraint being validated.
    pub constraint_name: String,
    /// Field validation results.
    pub field_validations: Vec<FieldValidationResult>,
    /// Conflicts with existing constraints.
    pub conflicting_constraints: Vec<String>,
    /// Data violations found.
    pub data_violations: Vec<DataViolation>,
    /// Total entities scanned.
    pub entities_scanned: usize,
    /// Whether data check was truncated.
    pub data_check_truncated: bool,
    /// Warnings (non-blocking issues).
    pub warnings: Vec<String>,
    /// Recommendations.
    pub recommendations: Vec<String>,
}

impl ConstraintValidationReport {
    /// Create a new validation report.
    pub fn new(constraint_name: String) -> Self {
        Self {
            valid: true,
            constraint_name,
            field_validations: Vec::new(),
            conflicting_constraints: Vec::new(),
            data_violations: Vec::new(),
            entities_scanned: 0,
            data_check_truncated: false,
            warnings: Vec::new(),
            recommendations: Vec::new(),
        }
    }

    /// Add a field validation result.
    pub fn add_field_validation(&mut self, result: FieldValidationResult) {
        if !result.valid {
            self.valid = false;
        }
        self.field_validations.push(result);
    }

    /// Add a conflicting constraint.
    pub fn add_conflict(&mut self, constraint_name: String) {
        self.valid = false;
        self.conflicting_constraints.push(constraint_name);
    }

    /// Add a data violation.
    pub fn add_violation(&mut self, violation: DataViolation) {
        self.valid = false;
        self.data_violations.push(violation);
    }

    /// Add a warning.
    pub fn add_warning(&mut self, warning: String) {
        self.warnings.push(warning);
    }

    /// Add a recommendation.
    pub fn add_recommendation(&mut self, recommendation: String) {
        self.recommendations.push(recommendation);
    }

    /// Get total number of entity violations.
    pub fn total_violations(&self) -> usize {
        self.data_violations.iter().map(|v| v.entity_ids.len()).sum()
    }

    /// Check if the constraint is valid.
    pub fn is_valid(&self) -> bool {
        self.valid
    }

    /// Check if there are warnings.
    pub fn has_warnings(&self) -> bool {
        !self.warnings.is_empty()
    }

    /// Check if there are data violations.
    pub fn has_data_violations(&self) -> bool {
        !self.data_violations.is_empty()
    }

    /// Check if there are conflicting constraints.
    pub fn has_conflicts(&self) -> bool {
        !self.conflicting_constraints.is_empty()
    }

    /// Get failed field validations.
    pub fn failed_fields(&self) -> Vec<&FieldValidationResult> {
        self.field_validations.iter().filter(|f| !f.valid).collect()
    }
}

/// Trait for schema validation.
pub trait SchemaValidator: Send + Sync {
    /// Check if a field path exists in the component schema.
    fn field_exists(&self, component: &str, path: &FieldPath) -> bool;

    /// Get the type of a field.
    fn field_type(&self, component: &str, path: &FieldPath) -> Option<String>;

    /// Check if a component exists.
    fn component_exists(&self, component: &str) -> bool;
}

/// Trait for data scanning.
pub trait DataScanner: Send + Sync {
    /// Scan component values and return entity ID + value pairs.
    fn scan_component(
        &self,
        component: &str,
        limit: Option<usize>,
    ) -> Box<dyn Iterator<Item = (Uuid, serde_json::Value)> + '_>;

    /// Get count of entities with component.
    fn count_entities(&self, component: &str) -> usize;
}

/// Trait for constraint lookup.
pub trait ConstraintLookup: Send + Sync {
    /// Get existing constraints for a component.
    fn get_constraints(&self, component: &str) -> Vec<UniqueConstraint>;

    /// Check if a constraint with this name exists.
    fn name_exists(&self, name: &str) -> bool;
}

/// Constraint creation validator.
pub struct ConstraintCreationValidator<'a> {
    schema_validator: Option<&'a dyn SchemaValidator>,
    data_scanner: Option<&'a dyn DataScanner>,
    constraint_lookup: &'a dyn ConstraintLookup,
}

impl<'a> ConstraintCreationValidator<'a> {
    /// Create a new constraint creation validator.
    pub fn new(constraint_lookup: &'a dyn ConstraintLookup) -> Self {
        Self {
            schema_validator: None,
            data_scanner: None,
            constraint_lookup,
        }
    }

    /// Add a schema validator.
    pub fn with_schema_validator(mut self, validator: &'a dyn SchemaValidator) -> Self {
        self.schema_validator = Some(validator);
        self
    }

    /// Add a data scanner.
    pub fn with_data_scanner(mut self, scanner: &'a dyn DataScanner) -> Self {
        self.data_scanner = Some(scanner);
        self
    }

    /// Validate a constraint for creation.
    pub fn validate(
        &self,
        constraint: &UniqueConstraint,
        options: &ConstraintValidationOptions,
    ) -> ConstraintValidationReport {
        let mut report = ConstraintValidationReport::new(constraint.name.clone());

        if self.constraint_lookup.name_exists(&constraint.name) {
            report.add_conflict(format!(
                "Constraint with name '{}' already exists",
                constraint.name
            ));
            return report;
        }

        if options.validate_schema {
            self.validate_schema(constraint, &mut report);
        }

        self.check_constraint_conflicts(constraint, &mut report);

        if options.check_existing_data && report.valid {
            self.validate_existing_data(constraint, options, &mut report);
        }

        self.generate_recommendations(constraint, &mut report);

        report
    }

    /// Validate field paths against schema.
    fn validate_schema(
        &self,
        constraint: &UniqueConstraint,
        report: &mut ConstraintValidationReport,
    ) {
        let Some(validator) = self.schema_validator else {
            report.add_warning("Schema validation skipped (no validator provided)".to_string());
            return;
        };

        if !validator.component_exists(&constraint.component) {
            report.add_field_validation(FieldValidationResult::invalid(
                FieldPath::new(&constraint.component),
                format!("Component '{}' does not exist", constraint.component),
            ));
            return;
        }

        for field in &constraint.fields.fields {
            if validator.field_exists(&constraint.component, field) {
                let field_type = validator
                    .field_type(&constraint.component, field)
                    .unwrap_or_else(|| "unknown".to_string());
                report.add_field_validation(FieldValidationResult::valid(
                    field.clone(),
                    field_type,
                ));
            } else {
                report.add_field_validation(FieldValidationResult::invalid(
                    field.clone(),
                    format!(
                        "Field '{}' does not exist in component '{}'",
                        field, constraint.component
                    ),
                ));
            }
        }
    }

    /// Check for conflicts with existing constraints.
    fn check_constraint_conflicts(
        &self,
        constraint: &UniqueConstraint,
        report: &mut ConstraintValidationReport,
    ) {
        let existing = self.constraint_lookup.get_constraints(&constraint.component);

        for existing_constraint in existing {
            if self.constraints_identical(constraint, &existing_constraint) {
                report.add_conflict(format!(
                    "Identical constraint already exists: '{}'",
                    existing_constraint.name
                ));
            } else if self.constraints_overlap(constraint, &existing_constraint) {
                report.add_warning(format!(
                    "New constraint overlaps with existing constraint '{}'",
                    existing_constraint.name
                ));
            }
        }
    }

    /// Check if two constraints have overlapping fields.
    fn constraints_overlap(&self, a: &UniqueConstraint, b: &UniqueConstraint) -> bool {
        let a_fields: HashSet<_> = a.fields.fields.iter().collect();
        let b_fields: HashSet<_> = b.fields.fields.iter().collect();
        !a_fields.is_disjoint(&b_fields)
    }

    /// Check if two constraints are functionally identical.
    fn constraints_identical(&self, a: &UniqueConstraint, b: &UniqueConstraint) -> bool {
        a.fields.fields == b.fields.fields && a.scope == b.scope
    }

    /// Validate existing data for violations.
    fn validate_existing_data(
        &self,
        constraint: &UniqueConstraint,
        options: &ConstraintValidationOptions,
        report: &mut ConstraintValidationReport,
    ) {
        let Some(scanner) = self.data_scanner else {
            report.add_warning("Data validation skipped (no scanner provided)".to_string());
            return;
        };

        let extractor = KeyExtractor::new(constraint);
        let mut key_map: HashMap<Vec<u8>, Vec<Uuid>> = HashMap::new();

        let mut scanned = 0;
        for (entity_id, value) in scanner.scan_component(&constraint.component, None) {
            scanned += 1;

            match extractor.extract(&value) {
                Ok(key) => {
                    if key.has_null() && !constraint.nulls_equal {
                        continue;
                    }
                    key_map
                        .entry(key.into_bytes())
                        .or_default()
                        .push(entity_id);
                }
                Err(e) => {
                    report.add_warning(format!(
                        "Failed to extract key for entity {}: {}",
                        entity_id, e
                    ));
                }
            }

            if report.data_violations.len() >= options.max_violations {
                report.data_check_truncated = true;
                break;
            }
        }

        report.entities_scanned = scanned;

        for (key_bytes, entities) in key_map {
            if entities.len() > 1 {
                report.add_violation(DataViolation::new(entities, key_bytes));
            }
        }
    }

    /// Generate recommendations based on validation.
    fn generate_recommendations(
        &self,
        constraint: &UniqueConstraint,
        report: &mut ConstraintValidationReport,
    ) {
        if !report.data_violations.is_empty() {
            report.add_recommendation(format!(
                "Resolve {} duplicate value(s) before creating this constraint",
                report.data_violations.len()
            ));
        }

        if constraint.fields.len() > 3 {
            report.add_recommendation(
                "Consider reducing the number of fields in the compound key for better performance"
                    .to_string(),
            );
        }

        for field in &constraint.fields.fields {
            if !field.is_simple() {
                report.add_recommendation(format!(
                    "Nested field path '{}' may have performance implications",
                    field
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::RwLock;

    struct MockSchemaValidator {
        components: RwLock<HashMap<String, HashMap<String, String>>>,
    }

    impl MockSchemaValidator {
        fn new() -> Self {
            Self {
                components: RwLock::new(HashMap::new()),
            }
        }

        fn add_component(&self, name: &str) {
            self.components
                .write()
                .unwrap()
                .insert(name.to_string(), HashMap::new());
        }

        fn add_field(&self, component: &str, field: &str, field_type: &str) {
            self.components
                .write()
                .unwrap()
                .entry(component.to_string())
                .or_default()
                .insert(field.to_string(), field_type.to_string());
        }
    }

    impl SchemaValidator for MockSchemaValidator {
        fn field_exists(&self, component: &str, path: &FieldPath) -> bool {
            self.components
                .read()
                .unwrap()
                .get(component)
                .map(|c| c.contains_key(&path.as_string()))
                .unwrap_or(false)
        }

        fn field_type(&self, component: &str, path: &FieldPath) -> Option<String> {
            self.components
                .read()
                .unwrap()
                .get(component)
                .and_then(|c| c.get(&path.as_string()).cloned())
        }

        fn component_exists(&self, component: &str) -> bool {
            self.components.read().unwrap().contains_key(component)
        }
    }

    struct MockDataScanner {
        data: RwLock<HashMap<String, Vec<(Uuid, serde_json::Value)>>>,
    }

    impl MockDataScanner {
        fn new() -> Self {
            Self {
                data: RwLock::new(HashMap::new()),
            }
        }

        fn add_entity(&self, component: &str, entity_id: Uuid, value: serde_json::Value) {
            self.data
                .write()
                .unwrap()
                .entry(component.to_string())
                .or_default()
                .push((entity_id, value));
        }
    }

    impl DataScanner for MockDataScanner {
        fn scan_component(
            &self,
            component: &str,
            _limit: Option<usize>,
        ) -> Box<dyn Iterator<Item = (Uuid, serde_json::Value)> + '_> {
            let data = self.data.read().unwrap();
            let items: Vec<_> = data
                .get(component)
                .cloned()
                .unwrap_or_default();
            Box::new(items.into_iter())
        }

        fn count_entities(&self, component: &str) -> usize {
            self.data
                .read()
                .unwrap()
                .get(component)
                .map(|v| v.len())
                .unwrap_or(0)
        }
    }

    struct MockConstraintLookup {
        constraints: RwLock<Vec<UniqueConstraint>>,
    }

    impl MockConstraintLookup {
        fn new() -> Self {
            Self {
                constraints: RwLock::new(Vec::new()),
            }
        }

        fn add_constraint(&self, constraint: UniqueConstraint) {
            self.constraints.write().unwrap().push(constraint);
        }
    }

    impl ConstraintLookup for MockConstraintLookup {
        fn get_constraints(&self, component: &str) -> Vec<UniqueConstraint> {
            self.constraints
                .read()
                .unwrap()
                .iter()
                .filter(|c| c.component == component)
                .cloned()
                .collect()
        }

        fn name_exists(&self, name: &str) -> bool {
            self.constraints
                .read()
                .unwrap()
                .iter()
                .any(|c| c.name == name)
        }
    }

    #[test]
    fn test_validation_mode_default() {
        assert_eq!(ValidationMode::default(), ValidationMode::Full);
    }

    #[test]
    fn test_validation_options_default() {
        let options = ConstraintValidationOptions::default();
        assert_eq!(options.mode, ValidationMode::Full);
        assert!(options.check_existing_data);
        assert_eq!(options.max_violations, 100);
        assert!(!options.allow_with_violations);
        assert!(options.validate_schema);
    }

    #[test]
    fn test_validation_options_check_only() {
        let options = ConstraintValidationOptions::check_only();
        assert_eq!(options.mode, ValidationMode::CheckOnly);
        assert!(!options.check_existing_data);
    }

    #[test]
    fn test_validation_options_builders() {
        let options = ConstraintValidationOptions::default()
            .skip_data_check()
            .allow_violations()
            .with_max_violations(50)
            .skip_schema_validation();

        assert!(!options.check_existing_data);
        assert!(options.allow_with_violations);
        assert_eq!(options.max_violations, 50);
        assert!(!options.validate_schema);
    }

    #[test]
    fn test_field_validation_result_valid() {
        let result = FieldValidationResult::valid(FieldPath::new("email"), "string".to_string());
        assert!(result.is_valid());
        assert!(result.error.is_none());
        assert_eq!(result.field_type, Some("string".to_string()));
    }

    #[test]
    fn test_field_validation_result_invalid() {
        let result = FieldValidationResult::invalid(FieldPath::new("email"), "not found".to_string());
        assert!(!result.is_valid());
        assert_eq!(result.error, Some("not found".to_string()));
        assert!(result.field_type.is_none());
    }

    #[test]
    fn test_data_violation_new() {
        let ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        let violation = DataViolation::new(ids.clone(), vec![1, 2, 3]);

        assert_eq!(violation.entity_count(), 2);
        assert_eq!(violation.entity_ids, ids);
        assert_eq!(violation.duplicate_key, vec![1, 2, 3]);
    }

    #[test]
    fn test_validation_report_new() {
        let report = ConstraintValidationReport::new("test_constraint".to_string());
        assert!(report.is_valid());
        assert!(!report.has_warnings());
        assert!(!report.has_data_violations());
        assert!(!report.has_conflicts());
        assert_eq!(report.entities_scanned, 0);
    }

    #[test]
    fn test_validation_report_add_field_validation() {
        let mut report = ConstraintValidationReport::new("test".to_string());

        report.add_field_validation(FieldValidationResult::valid(
            FieldPath::new("email"),
            "string".to_string(),
        ));
        assert!(report.is_valid());

        report.add_field_validation(FieldValidationResult::invalid(
            FieldPath::new("bad"),
            "error".to_string(),
        ));
        assert!(!report.is_valid());
        assert_eq!(report.failed_fields().len(), 1);
    }

    #[test]
    fn test_validation_report_add_conflict() {
        let mut report = ConstraintValidationReport::new("test".to_string());
        assert!(report.is_valid());

        report.add_conflict("existing_constraint".to_string());
        assert!(!report.is_valid());
        assert!(report.has_conflicts());
    }

    #[test]
    fn test_validation_report_add_violation() {
        let mut report = ConstraintValidationReport::new("test".to_string());

        let violation = DataViolation::new(vec![Uuid::new_v4(), Uuid::new_v4()], vec![1, 2, 3]);
        report.add_violation(violation);

        assert!(!report.is_valid());
        assert!(report.has_data_violations());
        assert_eq!(report.total_violations(), 2);
    }

    #[test]
    fn test_validation_report_warnings() {
        let mut report = ConstraintValidationReport::new("test".to_string());
        assert!(!report.has_warnings());

        report.add_warning("test warning".to_string());
        assert!(report.has_warnings());
        assert!(report.is_valid()); // Warnings don't invalidate
    }

    #[test]
    fn test_validator_name_already_exists() {
        let lookup = MockConstraintLookup::new();
        lookup.add_constraint(UniqueConstraint::on_field("User", "email"));

        let validator = ConstraintCreationValidator::new(&lookup);
        let constraint = UniqueConstraint::on_field("User", "email");
        let options = ConstraintValidationOptions::default().skip_data_check();

        let report = validator.validate(&constraint, &options);

        assert!(!report.is_valid());
        assert!(report.has_conflicts());
    }

    #[test]
    fn test_validator_no_schema_validator() {
        let lookup = MockConstraintLookup::new();
        let validator = ConstraintCreationValidator::new(&lookup);

        let constraint = UniqueConstraint::on_field("User", "email");
        let options = ConstraintValidationOptions::default().skip_data_check();

        let report = validator.validate(&constraint, &options);

        assert!(report.is_valid());
        assert!(report.has_warnings());
        assert!(report.warnings[0].contains("Schema validation skipped"));
    }

    #[test]
    fn test_validator_component_not_found() {
        let lookup = MockConstraintLookup::new();
        let schema_validator = MockSchemaValidator::new();

        let validator = ConstraintCreationValidator::new(&lookup)
            .with_schema_validator(&schema_validator);

        let constraint = UniqueConstraint::on_field("User", "email");
        let options = ConstraintValidationOptions::default().skip_data_check();

        let report = validator.validate(&constraint, &options);

        assert!(!report.is_valid());
        assert!(!report.failed_fields().is_empty());
    }

    #[test]
    fn test_validator_field_not_found() {
        let lookup = MockConstraintLookup::new();
        let schema_validator = MockSchemaValidator::new();
        schema_validator.add_component("User");

        let validator = ConstraintCreationValidator::new(&lookup)
            .with_schema_validator(&schema_validator);

        let constraint = UniqueConstraint::on_field("User", "email");
        let options = ConstraintValidationOptions::default().skip_data_check();

        let report = validator.validate(&constraint, &options);

        assert!(!report.is_valid());
        assert_eq!(report.failed_fields().len(), 1);
    }

    #[test]
    fn test_validator_field_valid() {
        let lookup = MockConstraintLookup::new();
        let schema_validator = MockSchemaValidator::new();
        schema_validator.add_component("User");
        schema_validator.add_field("User", "email", "string");

        let validator = ConstraintCreationValidator::new(&lookup)
            .with_schema_validator(&schema_validator);

        let constraint = UniqueConstraint::on_field("User", "email");
        let options = ConstraintValidationOptions::default().skip_data_check();

        let report = validator.validate(&constraint, &options);

        assert!(report.is_valid());
        assert!(report.failed_fields().is_empty());
    }

    #[test]
    fn test_validator_identical_constraint_conflict() {
        let lookup = MockConstraintLookup::new();
        let existing = UniqueConstraint::on_field("User", "email");
        lookup.add_constraint(existing);

        let schema_validator = MockSchemaValidator::new();
        schema_validator.add_component("User");
        schema_validator.add_field("User", "email", "string");

        let validator = ConstraintCreationValidator::new(&lookup)
            .with_schema_validator(&schema_validator);

        let mut new_constraint = UniqueConstraint::on_field("User", "email");
        new_constraint.name = "different_name".to_string();
        let options = ConstraintValidationOptions::default().skip_data_check();

        let report = validator.validate(&new_constraint, &options);

        assert!(!report.is_valid());
        assert!(report.has_conflicts());
    }

    #[test]
    fn test_validator_overlapping_constraint_warning() {
        let lookup = MockConstraintLookup::new();
        let existing = UniqueConstraint::on_fields("User", vec!["email".to_string(), "name".to_string()]);
        lookup.add_constraint(existing);

        let schema_validator = MockSchemaValidator::new();
        schema_validator.add_component("User");
        schema_validator.add_field("User", "email", "string");

        let validator = ConstraintCreationValidator::new(&lookup)
            .with_schema_validator(&schema_validator);

        let new_constraint = UniqueConstraint::on_field("User", "email");
        let options = ConstraintValidationOptions::default().skip_data_check();

        let report = validator.validate(&new_constraint, &options);

        assert!(report.is_valid()); // Overlap is just a warning
        assert!(report.has_warnings());
    }

    #[test]
    fn test_validator_data_violations() {
        let lookup = MockConstraintLookup::new();
        let schema_validator = MockSchemaValidator::new();
        schema_validator.add_component("User");
        schema_validator.add_field("User", "email", "string");

        let data_scanner = MockDataScanner::new();
        data_scanner.add_entity(
            "User",
            Uuid::new_v4(),
            serde_json::json!({"email": "duplicate@example.com"}),
        );
        data_scanner.add_entity(
            "User",
            Uuid::new_v4(),
            serde_json::json!({"email": "duplicate@example.com"}),
        );
        data_scanner.add_entity(
            "User",
            Uuid::new_v4(),
            serde_json::json!({"email": "unique@example.com"}),
        );

        let validator = ConstraintCreationValidator::new(&lookup)
            .with_schema_validator(&schema_validator)
            .with_data_scanner(&data_scanner);

        let constraint = UniqueConstraint::on_field("User", "email");
        let options = ConstraintValidationOptions::default();

        let report = validator.validate(&constraint, &options);

        assert!(!report.is_valid());
        assert!(report.has_data_violations());
        assert_eq!(report.data_violations.len(), 1);
        assert_eq!(report.data_violations[0].entity_count(), 2);
        assert_eq!(report.entities_scanned, 3);
    }

    #[test]
    fn test_validator_no_data_violations() {
        let lookup = MockConstraintLookup::new();
        let schema_validator = MockSchemaValidator::new();
        schema_validator.add_component("User");
        schema_validator.add_field("User", "email", "string");

        let data_scanner = MockDataScanner::new();
        data_scanner.add_entity(
            "User",
            Uuid::new_v4(),
            serde_json::json!({"email": "user1@example.com"}),
        );
        data_scanner.add_entity(
            "User",
            Uuid::new_v4(),
            serde_json::json!({"email": "user2@example.com"}),
        );

        let validator = ConstraintCreationValidator::new(&lookup)
            .with_schema_validator(&schema_validator)
            .with_data_scanner(&data_scanner);

        let constraint = UniqueConstraint::on_field("User", "email");
        let options = ConstraintValidationOptions::default();

        let report = validator.validate(&constraint, &options);

        assert!(report.is_valid());
        assert!(!report.has_data_violations());
        assert_eq!(report.entities_scanned, 2);
    }

    #[test]
    fn test_validator_null_values_distinct() {
        let lookup = MockConstraintLookup::new();
        let schema_validator = MockSchemaValidator::new();
        schema_validator.add_component("User");
        schema_validator.add_field("User", "email", "string");

        let data_scanner = MockDataScanner::new();
        data_scanner.add_entity("User", Uuid::new_v4(), serde_json::json!({"email": null}));
        data_scanner.add_entity("User", Uuid::new_v4(), serde_json::json!({"email": null}));

        let validator = ConstraintCreationValidator::new(&lookup)
            .with_schema_validator(&schema_validator)
            .with_data_scanner(&data_scanner);

        let constraint = UniqueConstraint::on_field("User", "email");
        let options = ConstraintValidationOptions::default();

        let report = validator.validate(&constraint, &options);

        assert!(report.is_valid()); // Nulls are distinct by default
    }

    #[test]
    fn test_validator_skip_data_check() {
        let lookup = MockConstraintLookup::new();
        let schema_validator = MockSchemaValidator::new();
        schema_validator.add_component("User");
        schema_validator.add_field("User", "email", "string");

        let data_scanner = MockDataScanner::new();
        data_scanner.add_entity(
            "User",
            Uuid::new_v4(),
            serde_json::json!({"email": "duplicate@example.com"}),
        );
        data_scanner.add_entity(
            "User",
            Uuid::new_v4(),
            serde_json::json!({"email": "duplicate@example.com"}),
        );

        let validator = ConstraintCreationValidator::new(&lookup)
            .with_schema_validator(&schema_validator)
            .with_data_scanner(&data_scanner);

        let constraint = UniqueConstraint::on_field("User", "email");
        let options = ConstraintValidationOptions::default().skip_data_check();

        let report = validator.validate(&constraint, &options);

        assert!(report.is_valid()); // Data check skipped
        assert_eq!(report.entities_scanned, 0);
    }

    #[test]
    fn test_validator_recommendations_for_duplicates() {
        let lookup = MockConstraintLookup::new();
        let schema_validator = MockSchemaValidator::new();
        schema_validator.add_component("User");
        schema_validator.add_field("User", "email", "string");

        let data_scanner = MockDataScanner::new();
        data_scanner.add_entity(
            "User",
            Uuid::new_v4(),
            serde_json::json!({"email": "dup@example.com"}),
        );
        data_scanner.add_entity(
            "User",
            Uuid::new_v4(),
            serde_json::json!({"email": "dup@example.com"}),
        );

        let validator = ConstraintCreationValidator::new(&lookup)
            .with_schema_validator(&schema_validator)
            .with_data_scanner(&data_scanner);

        let constraint = UniqueConstraint::on_field("User", "email");
        let options = ConstraintValidationOptions::default();

        let report = validator.validate(&constraint, &options);

        assert!(!report.recommendations.is_empty());
        assert!(report.recommendations[0].contains("Resolve"));
    }

    #[test]
    fn test_validator_recommendations_for_many_fields() {
        let lookup = MockConstraintLookup::new();
        let schema_validator = MockSchemaValidator::new();
        schema_validator.add_component("User");
        schema_validator.add_field("User", "f1", "string");
        schema_validator.add_field("User", "f2", "string");
        schema_validator.add_field("User", "f3", "string");
        schema_validator.add_field("User", "f4", "string");

        let validator = ConstraintCreationValidator::new(&lookup)
            .with_schema_validator(&schema_validator);

        let constraint = UniqueConstraint::on_fields(
            "User",
            vec!["f1".to_string(), "f2".to_string(), "f3".to_string(), "f4".to_string()],
        );
        let options = ConstraintValidationOptions::default().skip_data_check();

        let report = validator.validate(&constraint, &options);

        assert!(report.recommendations.iter().any(|r| r.contains("reducing")));
    }

    #[test]
    fn test_validator_recommendations_for_nested_fields() {
        let lookup = MockConstraintLookup::new();
        let schema_validator = MockSchemaValidator::new();
        schema_validator.add_component("User");
        schema_validator.add_field("User", "address.city", "string");

        let validator = ConstraintCreationValidator::new(&lookup)
            .with_schema_validator(&schema_validator);

        let constraint = UniqueConstraint::on_field("User", "address.city");
        let options = ConstraintValidationOptions::default().skip_data_check();

        let report = validator.validate(&constraint, &options);

        assert!(report.recommendations.iter().any(|r| r.contains("Nested")));
    }

    #[test]
    fn test_validator_no_data_scanner() {
        let lookup = MockConstraintLookup::new();
        let schema_validator = MockSchemaValidator::new();
        schema_validator.add_component("User");
        schema_validator.add_field("User", "email", "string");

        let validator = ConstraintCreationValidator::new(&lookup)
            .with_schema_validator(&schema_validator);

        let constraint = UniqueConstraint::on_field("User", "email");
        let options = ConstraintValidationOptions::default(); // Data check enabled but no scanner

        let report = validator.validate(&constraint, &options);

        assert!(report.is_valid());
        assert!(report.has_warnings());
        assert!(report.warnings.iter().any(|w| w.contains("Data validation skipped")));
    }

    #[test]
    fn test_validation_options_prepare_create() {
        let options = ConstraintValidationOptions::prepare_create();
        assert_eq!(options.mode, ValidationMode::PrepareCreate);
        assert!(!options.check_existing_data);
    }
}
