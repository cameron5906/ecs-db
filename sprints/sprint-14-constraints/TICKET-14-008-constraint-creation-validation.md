# TICKET-14-008: Constraint Creation Validation

## Metadata
- **Sprint:** 14
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-14-001, TICKET-14-004
- **Blocks:** TICKET-14-011

## Description
Implement validation logic for constraint creation that ensures a new constraint can be safely added to the system. This includes validating field paths against the component schema, checking for conflicts with existing constraints, and optionally validating existing data to ensure no violations would occur. The validation can operate in "check-only" mode for planning or "enforce" mode for actual creation.

## Acceptance Criteria
- [ ] Field path validation against component schema
- [ ] Existing data validation for violations
- [ ] Duplicate constraint detection
- [ ] Conflicting constraint detection
- [ ] Schema compatibility checking
- [ ] Validation mode selection (check vs enforce)
- [ ] Detailed validation report generation

## Technical Details

### Data Structures
```rust
use std::collections::HashSet;
use uuid::Uuid;

use crate::constraint::{
    ConstraintError, ConstraintId, FieldPath, UniqueConstraint, UniqueFields,
    KeyExtractor, ExtractedKey,
};

/// Mode for constraint validation
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationMode {
    /// Only check if constraint would be valid (no side effects)
    CheckOnly,
    /// Validate and prepare for creation
    PrepareCreate,
    /// Full validation including existing data scan
    Full,
}

/// Options for constraint creation validation
#[derive(Debug, Clone)]
pub struct ConstraintValidationOptions {
    /// Validation mode
    pub mode: ValidationMode,
    /// Check existing data for violations
    pub check_existing_data: bool,
    /// Maximum violations to report before stopping
    pub max_violations: usize,
    /// Allow creation even if data violations exist
    pub allow_with_violations: bool,
    /// Validate schema compatibility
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
    pub fn check_only() -> Self {
        Self {
            mode: ValidationMode::CheckOnly,
            check_existing_data: false,
            max_violations: 10,
            allow_with_violations: false,
            validate_schema: true,
        }
    }

    pub fn skip_data_check(mut self) -> Self {
        self.check_existing_data = false;
        self
    }

    pub fn allow_violations(mut self) -> Self {
        self.allow_with_violations = true;
        self
    }
}

/// Result of validating a single field path
#[derive(Debug, Clone)]
pub struct FieldValidationResult {
    pub field: FieldPath,
    pub valid: bool,
    pub error: Option<String>,
    pub field_type: Option<String>,
}

impl FieldValidationResult {
    pub fn valid(field: FieldPath, field_type: String) -> Self {
        Self {
            field,
            valid: true,
            error: None,
            field_type: Some(field_type),
        }
    }

    pub fn invalid(field: FieldPath, error: String) -> Self {
        Self {
            field,
            valid: false,
            error: Some(error),
            field_type: None,
        }
    }
}

/// Data violation found during validation
#[derive(Debug, Clone)]
pub struct DataViolation {
    pub entity_ids: Vec<Uuid>,
    pub duplicate_key: Vec<u8>,
    pub key_display: String,
}

/// Complete validation report
#[derive(Debug, Clone)]
pub struct ConstraintValidationReport {
    /// Whether the constraint is valid to create
    pub valid: bool,
    /// The constraint being validated
    pub constraint_name: String,
    /// Field validation results
    pub field_validations: Vec<FieldValidationResult>,
    /// Conflicts with existing constraints
    pub conflicting_constraints: Vec<String>,
    /// Data violations found
    pub data_violations: Vec<DataViolation>,
    /// Total entities scanned
    pub entities_scanned: usize,
    /// Whether data check was truncated
    pub data_check_truncated: bool,
    /// Warnings (non-blocking issues)
    pub warnings: Vec<String>,
    /// Recommendations
    pub recommendations: Vec<String>,
}

impl ConstraintValidationReport {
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

    pub fn add_field_validation(&mut self, result: FieldValidationResult) {
        if !result.valid {
            self.valid = false;
        }
        self.field_validations.push(result);
    }

    pub fn add_conflict(&mut self, constraint_name: String) {
        self.valid = false;
        self.conflicting_constraints.push(constraint_name);
    }

    pub fn add_violation(&mut self, violation: DataViolation) {
        self.valid = false;
        self.data_violations.push(violation);
    }

    pub fn add_warning(&mut self, warning: String) {
        self.warnings.push(warning);
    }

    pub fn add_recommendation(&mut self, recommendation: String) {
        self.recommendations.push(recommendation);
    }

    pub fn total_violations(&self) -> usize {
        self.data_violations.iter().map(|v| v.entity_ids.len()).sum()
    }

    pub fn is_valid(&self) -> bool {
        self.valid
    }

    pub fn has_warnings(&self) -> bool {
        !self.warnings.is_empty()
    }
}

/// Trait for schema validation
pub trait SchemaValidator: Send + Sync {
    /// Check if a field path exists in the component schema
    fn field_exists(&self, component: &str, path: &FieldPath) -> bool;

    /// Get the type of a field
    fn field_type(&self, component: &str, path: &FieldPath) -> Option<String>;

    /// Check if a component exists
    fn component_exists(&self, component: &str) -> bool;
}

/// Trait for data scanning
pub trait DataScanner: Send + Sync {
    /// Scan component values and return entity ID + value pairs
    fn scan_component(
        &self,
        component: &str,
        limit: Option<usize>,
    ) -> Box<dyn Iterator<Item = (Uuid, serde_json::Value)> + '_>;

    /// Get count of entities with component
    fn count_entities(&self, component: &str) -> usize;
}

/// Trait for constraint lookup
pub trait ConstraintLookup: Send + Sync {
    /// Get existing constraints for a component
    fn get_constraints(&self, component: &str) -> Vec<UniqueConstraint>;

    /// Check if a constraint with this name exists
    fn name_exists(&self, name: &str) -> bool;
}

/// Constraint creation validator
pub struct ConstraintCreationValidator<'a> {
    schema_validator: Option<&'a dyn SchemaValidator>,
    data_scanner: Option<&'a dyn DataScanner>,
    constraint_lookup: &'a dyn ConstraintLookup,
}

impl<'a> ConstraintCreationValidator<'a> {
    pub fn new(constraint_lookup: &'a dyn ConstraintLookup) -> Self {
        Self {
            schema_validator: None,
            data_scanner: None,
            constraint_lookup,
        }
    }

    pub fn with_schema_validator(mut self, validator: &'a dyn SchemaValidator) -> Self {
        self.schema_validator = Some(validator);
        self
    }

    pub fn with_data_scanner(mut self, scanner: &'a dyn DataScanner) -> Self {
        self.data_scanner = Some(scanner);
        self
    }

    /// Validate a constraint for creation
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

    /// Validate field paths against schema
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
                report.add_field_validation(FieldValidationResult::valid(field.clone(), field_type));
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

    /// Check for conflicts with existing constraints
    fn check_constraint_conflicts(
        &self,
        constraint: &UniqueConstraint,
        report: &mut ConstraintValidationReport,
    ) {
        let existing = self.constraint_lookup.get_constraints(&constraint.component);

        for existing_constraint in existing {
            if self.constraints_overlap(constraint, &existing_constraint) {
                report.add_warning(format!(
                    "New constraint overlaps with existing constraint '{}'",
                    existing_constraint.name
                ));
            }

            if self.constraints_identical(constraint, &existing_constraint) {
                report.add_conflict(format!(
                    "Identical constraint already exists: '{}'",
                    existing_constraint.name
                ));
            }
        }
    }

    /// Check if two constraints have overlapping fields
    fn constraints_overlap(&self, a: &UniqueConstraint, b: &UniqueConstraint) -> bool {
        let a_fields: HashSet<_> = a.fields.fields.iter().collect();
        let b_fields: HashSet<_> = b.fields.fields.iter().collect();
        !a_fields.is_disjoint(&b_fields)
    }

    /// Check if two constraints are functionally identical
    fn constraints_identical(&self, a: &UniqueConstraint, b: &UniqueConstraint) -> bool {
        a.fields.fields == b.fields.fields && a.scope == b.scope
    }

    /// Validate existing data for violations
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
        let mut key_map: std::collections::HashMap<Vec<u8>, Vec<Uuid>> =
            std::collections::HashMap::new();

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
                        .or_insert_with(Vec::new)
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
                report.add_violation(DataViolation {
                    entity_ids: entities,
                    duplicate_key: key_bytes.clone(),
                    key_display: format!("{:?}", key_bytes),
                });
            }
        }
    }

    /// Generate recommendations based on validation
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
```

### Implementation Notes
- Schema validation optional but recommended
- Data scanning can be expensive for large datasets
- Truncation prevents runaway validation
- Conflict detection helps prevent confusion
- Warnings don't block creation
- Recommendations help users make informed decisions
- Consider async validation for large datasets

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/constraint/validate.rs` | Create | Constraint creation validation |
| `ecsdb-core/src/constraint/mod.rs` | Modify | Add validate module |

## Testing Requirements
- [ ] Unit tests for field path validation
- [ ] Unit tests for schema validation
- [ ] Unit tests for conflict detection
- [ ] Unit tests for data violation detection
- [ ] Unit tests for validation options
- [ ] Unit tests for report generation
- [ ] Integration tests with mock validators
- [ ] Performance tests for large data sets

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
