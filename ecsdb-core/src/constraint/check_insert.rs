//! Constraint checking for insert operations.
//!
//! This module provides validation of uniqueness constraints before entity
//! component inserts. All applicable constraints are checked and any violations
//! are reported before any mutations occur.

use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

use super::{
    ConstraintError, ConstraintId, ConstraintIndexManager, ConstraintManager,
    ConstraintViolation, ExtractedKey, KeyExtractor, UniqueConstraint,
};

/// Request to insert a component.
#[derive(Debug, Clone)]
pub struct InsertRequest {
    /// Entity to insert component for.
    pub entity_id: Uuid,
    /// Component type name.
    pub component: String,
    /// Component value (serialized as JSON).
    pub value: Vec<u8>,
    /// Transaction ID.
    pub txn_id: u64,
}

impl InsertRequest {
    /// Create a new insert request.
    pub fn new(
        entity_id: Uuid,
        component: impl Into<String>,
        value: Vec<u8>,
        txn_id: u64,
    ) -> Self {
        Self {
            entity_id,
            component: component.into(),
            value,
            txn_id,
        }
    }

    /// Create an insert request from a JSON value.
    pub fn from_json(
        entity_id: Uuid,
        component: impl Into<String>,
        value: &serde_json::Value,
        txn_id: u64,
    ) -> Result<Self, serde_json::Error> {
        Ok(Self {
            entity_id,
            component: component.into(),
            value: serde_json::to_vec(value)?,
            txn_id,
        })
    }
}

/// Result of insert validation.
#[derive(Debug)]
pub struct InsertValidation {
    /// Whether the insert is valid.
    pub valid: bool,
    /// Violations found.
    pub violations: Vec<ConstraintViolation>,
    /// Keys extracted for each constraint (to be inserted on success).
    pub extracted_keys: HashMap<ConstraintId, ExtractedKey>,
}

impl InsertValidation {
    /// Create a successful validation result.
    pub fn success(extracted_keys: HashMap<ConstraintId, ExtractedKey>) -> Self {
        Self {
            valid: true,
            violations: Vec::new(),
            extracted_keys,
        }
    }

    /// Create a failed validation result.
    pub fn failure(violations: Vec<ConstraintViolation>) -> Self {
        Self {
            valid: false,
            violations,
            extracted_keys: HashMap::new(),
        }
    }

    /// Check if the validation passed.
    pub fn is_valid(&self) -> bool {
        self.valid && self.violations.is_empty()
    }

    /// Convert to a Result type.
    pub fn into_result(
        self,
    ) -> Result<HashMap<ConstraintId, ExtractedKey>, Vec<ConstraintViolation>> {
        if self.is_valid() {
            Ok(self.extracted_keys)
        } else {
            Err(self.violations)
        }
    }
}

/// Constraint checker for insert operations.
pub struct InsertConstraintChecker<'a> {
    index_manager: &'a ConstraintIndexManager,
    constraint_manager: &'a dyn ConstraintManager,
}

impl<'a> InsertConstraintChecker<'a> {
    /// Create a new insert constraint checker.
    pub fn new(
        index_manager: &'a ConstraintIndexManager,
        constraint_manager: &'a dyn ConstraintManager,
    ) -> Self {
        Self {
            index_manager,
            constraint_manager,
        }
    }

    /// Validate an insert request.
    pub fn validate(&self, request: &InsertRequest) -> InsertValidation {
        let constraints = match self
            .constraint_manager
            .get_constraints_for_component(&request.component)
        {
            Ok(c) => c,
            Err(_) => return InsertValidation::success(HashMap::new()),
        };

        let active_constraints: Vec<_> =
            constraints.into_iter().filter(|c| c.is_active()).collect();

        if active_constraints.is_empty() {
            return InsertValidation::success(HashMap::new());
        }

        let value: serde_json::Value = match serde_json::from_slice(&request.value) {
            Ok(v) => v,
            Err(e) => {
                return InsertValidation::failure(vec![ConstraintViolation {
                    constraint_id: ConstraintId::new(),
                    constraint_name: "parse_error".to_string(),
                    entity_id: request.entity_id,
                    conflicting_entity: None,
                    duplicate_key: Vec::new(),
                    message: format!("Failed to parse component value: {}", e),
                }]);
            }
        };

        let mut violations = Vec::new();
        let mut extracted_keys = HashMap::new();

        for constraint in &active_constraints {
            match self.check_constraint(constraint, request.entity_id, &value) {
                Ok(key) => {
                    extracted_keys.insert(constraint.id, key);
                }
                Err(violation) => {
                    violations.push(violation);
                }
            }
        }

        if violations.is_empty() {
            InsertValidation::success(extracted_keys)
        } else {
            InsertValidation::failure(violations)
        }
    }

    /// Check a single constraint.
    #[allow(clippy::result_large_err)]
    fn check_constraint(
        &self,
        constraint: &UniqueConstraint,
        entity_id: Uuid,
        value: &serde_json::Value,
    ) -> Result<ExtractedKey, ConstraintViolation> {
        let extractor = match self.index_manager.get_extractor(constraint.id) {
            Some(e) => e,
            None => {
                let e = KeyExtractor::new(constraint);
                Arc::new(e)
            }
        };

        let key = extractor.extract(value).map_err(|e| ConstraintViolation {
            constraint_id: constraint.id,
            constraint_name: constraint.name.clone(),
            entity_id,
            conflicting_entity: None,
            duplicate_key: Vec::new(),
            message: format!("Failed to extract key: {}", e),
        })?;

        if key.has_null() && !constraint.nulls_equal {
            return Ok(key);
        }

        if let Some(index) = self.index_manager.get_index(constraint.id) {
            if let Some(conflicting) = index.lookup(&key) {
                if conflicting != entity_id {
                    return Err(ConstraintViolation::new(
                        constraint,
                        entity_id,
                        Some(conflicting),
                        key.as_bytes().to_vec(),
                    ));
                }
            }
        }

        Ok(key)
    }

    /// Validate and apply an insert (update indices).
    pub fn validate_and_apply(&self, request: &InsertRequest) -> Result<(), ConstraintError> {
        let validation = self.validate(request);

        if !validation.is_valid() {
            let first_violation = validation.violations.into_iter().next().unwrap();
            return Err(ConstraintError::Violation(first_violation.message));
        }

        for (constraint_id, key) in validation.extracted_keys {
            if let Some(index) = self.index_manager.get_index(constraint_id) {
                index.insert(key, request.entity_id, request.txn_id)?;
            }
        }

        Ok(())
    }
}

/// Batch insert validation.
pub struct BatchInsertValidator<'a> {
    checker: InsertConstraintChecker<'a>,
}

impl<'a> BatchInsertValidator<'a> {
    /// Create a new batch insert validator.
    pub fn new(
        index_manager: &'a ConstraintIndexManager,
        constraint_manager: &'a dyn ConstraintManager,
    ) -> Self {
        Self {
            checker: InsertConstraintChecker::new(index_manager, constraint_manager),
        }
    }

    /// Validate a batch of inserts.
    pub fn validate_batch(&self, requests: &[InsertRequest]) -> BatchValidationResult {
        let mut results = Vec::with_capacity(requests.len());
        let mut pending_keys: HashMap<ConstraintId, HashMap<Vec<u8>, Uuid>> = HashMap::new();

        for request in requests {
            let validation = self.checker.validate(request);

            if validation.is_valid() {
                let mut cross_conflict = None;
                for (constraint_id, key) in &validation.extracted_keys {
                    let key_bytes = key.as_bytes().to_vec();
                    if let Some(keys) = pending_keys.get(constraint_id) {
                        if let Some(&other_entity) = keys.get(&key_bytes) {
                            if other_entity != request.entity_id {
                                cross_conflict = Some(ConstraintViolation {
                                    constraint_id: *constraint_id,
                                    constraint_name: format!("constraint_{}", constraint_id),
                                    entity_id: request.entity_id,
                                    conflicting_entity: Some(other_entity),
                                    duplicate_key: key_bytes.clone(),
                                    message: format!(
                                        "Batch conflict: duplicate key with entity {}",
                                        other_entity
                                    ),
                                });
                                break;
                            }
                        }
                    }
                }

                if let Some(violation) = cross_conflict {
                    results.push((request.entity_id, Err(vec![violation])));
                } else {
                    for (constraint_id, key) in &validation.extracted_keys {
                        pending_keys
                            .entry(*constraint_id)
                            .or_default()
                            .insert(key.as_bytes().to_vec(), request.entity_id);
                    }
                    results.push((request.entity_id, Ok(validation.extracted_keys)));
                }
            } else {
                results.push((request.entity_id, Err(validation.violations)));
            }
        }

        BatchValidationResult { results }
    }

    /// Validate and apply a batch of inserts.
    pub fn validate_and_apply_batch(
        &self,
        requests: &[InsertRequest],
    ) -> Result<(), BatchInsertError> {
        let validation = self.validate_batch(requests);

        if !validation.is_all_valid() {
            return Err(BatchInsertError {
                failed_entities: validation
                    .results
                    .into_iter()
                    .filter_map(|(id, result)| result.err().map(|v| (id, v)))
                    .collect(),
            });
        }

        for (entity_id, result) in validation.results {
            if let Ok(keys) = result {
                let request = requests.iter().find(|r| r.entity_id == entity_id).unwrap();
                for (constraint_id, key) in keys {
                    if let Some(index) = self.checker.index_manager.get_index(constraint_id) {
                        index.insert(key, entity_id, request.txn_id)?;
                    }
                }
            }
        }

        Ok(())
    }
}

/// Type alias for the result of validating a single entity in a batch.
pub type EntityValidationResult = Result<HashMap<ConstraintId, ExtractedKey>, Vec<ConstraintViolation>>;

/// Result of batch validation.
pub struct BatchValidationResult {
    /// Results for each entity (entity_id, result).
    pub results: Vec<(Uuid, EntityValidationResult)>,
}

impl BatchValidationResult {
    /// Check if all inserts are valid.
    pub fn is_all_valid(&self) -> bool {
        self.results.iter().all(|(_, r)| r.is_ok())
    }

    /// Get count of valid inserts.
    pub fn valid_count(&self) -> usize {
        self.results.iter().filter(|(_, r)| r.is_ok()).count()
    }

    /// Get count of invalid inserts.
    pub fn invalid_count(&self) -> usize {
        self.results.iter().filter(|(_, r)| r.is_err()).count()
    }

    /// Get all violations.
    pub fn get_violations(&self) -> Vec<(Uuid, Vec<ConstraintViolation>)> {
        self.results
            .iter()
            .filter_map(|(id, r)| r.as_ref().err().map(|v| (*id, v.clone())))
            .collect()
    }
}

/// Error from batch insert.
#[derive(Debug)]
pub struct BatchInsertError {
    /// Failed entities with their violations.
    pub failed_entities: Vec<(Uuid, Vec<ConstraintViolation>)>,
}

impl std::fmt::Display for BatchInsertError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Batch insert failed for {} entities",
            self.failed_entities.len()
        )
    }
}

impl std::error::Error for BatchInsertError {}

impl From<ConstraintError> for BatchInsertError {
    fn from(e: ConstraintError) -> Self {
        Self {
            failed_entities: vec![(
                Uuid::nil(),
                vec![ConstraintViolation {
                    constraint_id: ConstraintId::new(),
                    constraint_name: "unknown".to_string(),
                    entity_id: Uuid::nil(),
                    conflicting_entity: None,
                    duplicate_key: Vec::new(),
                    message: e.to_string(),
                }],
            )],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constraint::{
        ConstraintError, ConstraintFilter, ConstraintResult, ConstraintStats, ConstraintUpdates,
        CreateConstraintRequest, UniqueConstraint, ValidationResult,
    };
    use std::sync::RwLock;

    struct MockConstraintManager {
        constraints: RwLock<Vec<UniqueConstraint>>,
    }

    impl MockConstraintManager {
        fn new() -> Self {
            Self {
                constraints: RwLock::new(Vec::new()),
            }
        }

        fn add_constraint(&self, constraint: UniqueConstraint) {
            self.constraints.write().unwrap().push(constraint);
        }
    }

    impl ConstraintManager for MockConstraintManager {
        fn create_constraint(
            &self,
            _request: CreateConstraintRequest,
        ) -> ConstraintResult<UniqueConstraint> {
            unimplemented!()
        }

        fn get_constraint(&self, _id: ConstraintId) -> ConstraintResult<UniqueConstraint> {
            unimplemented!()
        }

        fn get_constraint_by_name(&self, _name: &str) -> ConstraintResult<Option<UniqueConstraint>> {
            Ok(None)
        }

        fn list_constraints(
            &self,
            _filter: ConstraintFilter,
        ) -> ConstraintResult<Vec<UniqueConstraint>> {
            Ok(self.constraints.read().unwrap().clone())
        }

        fn get_constraints_for_component(
            &self,
            component: &str,
        ) -> ConstraintResult<Vec<UniqueConstraint>> {
            let all = self.constraints.read().unwrap();
            Ok(all
                .iter()
                .filter(|c| c.component == component)
                .cloned()
                .collect())
        }

        fn update_constraint(
            &self,
            _id: ConstraintId,
            _updates: ConstraintUpdates,
        ) -> ConstraintResult<UniqueConstraint> {
            unimplemented!()
        }

        fn delete_constraint(&self, _id: ConstraintId) -> ConstraintResult<()> {
            unimplemented!()
        }

        fn enable_constraint(&self, _id: ConstraintId) -> ConstraintResult<()> {
            unimplemented!()
        }

        fn disable_constraint(&self, _id: ConstraintId) -> ConstraintResult<()> {
            unimplemented!()
        }

        fn validate_value(
            &self,
            _constraint_id: ConstraintId,
            _entity_id: Uuid,
            _key: &[u8],
        ) -> ConstraintResult<ValidationResult> {
            Ok(ValidationResult::success())
        }

        fn check_constraints(
            &self,
            _component: &str,
            _entity_id: Uuid,
            _value: &[u8],
        ) -> ConstraintResult<ValidationResult> {
            Ok(ValidationResult::success())
        }

        fn validate_existing_data(
            &self,
            _constraint: &UniqueConstraint,
        ) -> ConstraintResult<ValidationResult> {
            Ok(ValidationResult::success())
        }

        fn constraint_exists(&self, id: ConstraintId) -> bool {
            self.constraints.read().unwrap().iter().any(|c| c.id == id)
        }

        fn constraint_name_exists(&self, name: &str) -> bool {
            self.constraints.read().unwrap().iter().any(|c| c.name == name)
        }

        fn get_stats(&self) -> ConstraintResult<ConstraintStats> {
            Ok(ConstraintStats::new())
        }
    }

    #[test]
    fn test_insert_request_new() {
        let entity_id = Uuid::new_v4();
        let request = InsertRequest::new(entity_id, "User", vec![1, 2, 3], 100);

        assert_eq!(request.entity_id, entity_id);
        assert_eq!(request.component, "User");
        assert_eq!(request.value, vec![1, 2, 3]);
        assert_eq!(request.txn_id, 100);
    }

    #[test]
    fn test_insert_request_from_json() {
        let entity_id = Uuid::new_v4();
        let value = serde_json::json!({"email": "test@example.com"});
        let request = InsertRequest::from_json(entity_id, "User", &value, 100).unwrap();

        assert_eq!(request.entity_id, entity_id);
        assert_eq!(request.component, "User");
        assert_eq!(request.txn_id, 100);

        let parsed: serde_json::Value = serde_json::from_slice(&request.value).unwrap();
        assert_eq!(parsed["email"], "test@example.com");
    }

    #[test]
    fn test_insert_validation_success() {
        let mut keys = HashMap::new();
        keys.insert(ConstraintId::new(), ExtractedKey::empty());

        let validation = InsertValidation::success(keys);
        assert!(validation.is_valid());
        assert!(validation.violations.is_empty());
        assert_eq!(validation.extracted_keys.len(), 1);
    }

    #[test]
    fn test_insert_validation_failure() {
        let violation = ConstraintViolation {
            constraint_id: ConstraintId::new(),
            constraint_name: "test".to_string(),
            entity_id: Uuid::new_v4(),
            conflicting_entity: None,
            duplicate_key: Vec::new(),
            message: "test error".to_string(),
        };

        let validation = InsertValidation::failure(vec![violation]);
        assert!(!validation.is_valid());
        assert_eq!(validation.violations.len(), 1);
        assert!(validation.extracted_keys.is_empty());
    }

    #[test]
    fn test_insert_validation_into_result() {
        let mut keys = HashMap::new();
        keys.insert(ConstraintId::new(), ExtractedKey::empty());

        let validation = InsertValidation::success(keys);
        let result = validation.into_result();
        assert!(result.is_ok());
        assert_eq!(result.unwrap().len(), 1);

        let violation = ConstraintViolation {
            constraint_id: ConstraintId::new(),
            constraint_name: "test".to_string(),
            entity_id: Uuid::new_v4(),
            conflicting_entity: None,
            duplicate_key: Vec::new(),
            message: "test error".to_string(),
        };

        let validation = InsertValidation::failure(vec![violation]);
        let result = validation.into_result();
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().len(), 1);
    }

    #[test]
    fn test_checker_no_constraints() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let checker = InsertConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let value = serde_json::json!({"email": "test@example.com"});
        let request = InsertRequest::from_json(entity_id, "User", &value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
        assert!(validation.extracted_keys.is_empty());
    }

    #[test]
    fn test_checker_with_constraint_no_conflict() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let checker = InsertConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let value = serde_json::json!({"email": "test@example.com"});
        let request = InsertRequest::from_json(entity_id, "User", &value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
        assert_eq!(validation.extracted_keys.len(), 1);
    }

    #[test]
    fn test_checker_with_constraint_violation() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        let index = index_manager.create_index(&constraint);

        let existing_entity = Uuid::new_v4();
        let value = serde_json::json!({"email": "test@example.com"});
        let extractor = KeyExtractor::new(&constraint);
        let key = extractor.extract(&value).unwrap();
        index.insert(key, existing_entity, 1).unwrap();

        let checker = InsertConstraintChecker::new(&index_manager, &constraint_manager);

        let new_entity = Uuid::new_v4();
        let request = InsertRequest::from_json(new_entity, "User", &value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(!validation.is_valid());
        assert_eq!(validation.violations.len(), 1);
        assert_eq!(
            validation.violations[0].conflicting_entity,
            Some(existing_entity)
        );
    }

    #[test]
    fn test_checker_same_entity_no_conflict() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        let index = index_manager.create_index(&constraint);

        let entity_id = Uuid::new_v4();
        let value = serde_json::json!({"email": "test@example.com"});
        let extractor = KeyExtractor::new(&constraint);
        let key = extractor.extract(&value).unwrap();
        index.insert(key, entity_id, 1).unwrap();

        let checker = InsertConstraintChecker::new(&index_manager, &constraint_manager);

        let request = InsertRequest::from_json(entity_id, "User", &value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
    }

    #[test]
    fn test_checker_null_value_nulls_distinct() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let checker = InsertConstraintChecker::new(&index_manager, &constraint_manager);

        let entity1 = Uuid::new_v4();
        let value1 = serde_json::json!({"email": null});
        let request1 = InsertRequest::from_json(entity1, "User", &value1, 100).unwrap();

        let validation1 = checker.validate(&request1);
        assert!(validation1.is_valid());

        let entity2 = Uuid::new_v4();
        let value2 = serde_json::json!({"email": null});
        let request2 = InsertRequest::from_json(entity2, "User", &value2, 101).unwrap();

        let validation2 = checker.validate(&request2);
        assert!(validation2.is_valid());
    }

    #[test]
    fn test_checker_invalid_json() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        let checker = InsertConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let request = InsertRequest::new(entity_id, "User", b"not json".to_vec(), 100);

        let validation = checker.validate(&request);
        assert!(!validation.is_valid());
        assert!(validation.violations[0]
            .message
            .contains("Failed to parse"));
    }

    #[test]
    fn test_checker_missing_field() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let checker = InsertConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let value = serde_json::json!({"name": "Test"});
        let request = InsertRequest::from_json(entity_id, "User", &value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(!validation.is_valid());
        assert!(validation.violations[0]
            .message
            .contains("Failed to extract key"));
    }

    #[test]
    fn test_validate_and_apply_success() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        let index = index_manager.create_index(&constraint);

        let checker = InsertConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let value = serde_json::json!({"email": "test@example.com"});
        let request = InsertRequest::from_json(entity_id, "User", &value, 100).unwrap();

        let result = checker.validate_and_apply(&request);
        assert!(result.is_ok());

        assert!(index.get_key_for_entity(entity_id).is_some());
    }

    #[test]
    fn test_validate_and_apply_failure() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        let index = index_manager.create_index(&constraint);

        let existing_entity = Uuid::new_v4();
        let value = serde_json::json!({"email": "test@example.com"});
        let extractor = KeyExtractor::new(&constraint);
        let key = extractor.extract(&value).unwrap();
        index.insert(key, existing_entity, 1).unwrap();

        let checker = InsertConstraintChecker::new(&index_manager, &constraint_manager);

        let new_entity = Uuid::new_v4();
        let request = InsertRequest::from_json(new_entity, "User", &value, 100).unwrap();

        let result = checker.validate_and_apply(&request);
        assert!(result.is_err());
    }

    #[test]
    fn test_batch_validation_all_success() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let validator = BatchInsertValidator::new(&index_manager, &constraint_manager);

        let requests = vec![
            InsertRequest::from_json(
                Uuid::new_v4(),
                "User",
                &serde_json::json!({"email": "user1@example.com"}),
                100,
            )
            .unwrap(),
            InsertRequest::from_json(
                Uuid::new_v4(),
                "User",
                &serde_json::json!({"email": "user2@example.com"}),
                101,
            )
            .unwrap(),
        ];

        let result = validator.validate_batch(&requests);
        assert!(result.is_all_valid());
        assert_eq!(result.valid_count(), 2);
        assert_eq!(result.invalid_count(), 0);
    }

    #[test]
    fn test_batch_validation_cross_conflict() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let validator = BatchInsertValidator::new(&index_manager, &constraint_manager);

        let requests = vec![
            InsertRequest::from_json(
                Uuid::new_v4(),
                "User",
                &serde_json::json!({"email": "duplicate@example.com"}),
                100,
            )
            .unwrap(),
            InsertRequest::from_json(
                Uuid::new_v4(),
                "User",
                &serde_json::json!({"email": "duplicate@example.com"}),
                101,
            )
            .unwrap(),
        ];

        let result = validator.validate_batch(&requests);
        assert!(!result.is_all_valid());
        assert_eq!(result.valid_count(), 1);
        assert_eq!(result.invalid_count(), 1);

        let violations = result.get_violations();
        assert_eq!(violations.len(), 1);
        assert!(violations[0].1[0].message.contains("Batch conflict"));
    }

    #[test]
    fn test_batch_validation_existing_conflict() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        let index = index_manager.create_index(&constraint);

        let existing_entity = Uuid::new_v4();
        let value = serde_json::json!({"email": "existing@example.com"});
        let extractor = KeyExtractor::new(&constraint);
        let key = extractor.extract(&value).unwrap();
        index.insert(key, existing_entity, 1).unwrap();

        let validator = BatchInsertValidator::new(&index_manager, &constraint_manager);

        let requests = vec![
            InsertRequest::from_json(
                Uuid::new_v4(),
                "User",
                &serde_json::json!({"email": "new@example.com"}),
                100,
            )
            .unwrap(),
            InsertRequest::from_json(
                Uuid::new_v4(),
                "User",
                &serde_json::json!({"email": "existing@example.com"}),
                101,
            )
            .unwrap(),
        ];

        let result = validator.validate_batch(&requests);
        assert!(!result.is_all_valid());
        assert_eq!(result.valid_count(), 1);
        assert_eq!(result.invalid_count(), 1);
    }

    #[test]
    fn test_batch_validate_and_apply_success() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        let index = index_manager.create_index(&constraint);

        let validator = BatchInsertValidator::new(&index_manager, &constraint_manager);

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        let requests = vec![
            InsertRequest::from_json(
                entity1,
                "User",
                &serde_json::json!({"email": "user1@example.com"}),
                100,
            )
            .unwrap(),
            InsertRequest::from_json(
                entity2,
                "User",
                &serde_json::json!({"email": "user2@example.com"}),
                101,
            )
            .unwrap(),
        ];

        let result = validator.validate_and_apply_batch(&requests);
        assert!(result.is_ok());

        assert!(index.get_key_for_entity(entity1).is_some());
        assert!(index.get_key_for_entity(entity2).is_some());
    }

    #[test]
    fn test_batch_validate_and_apply_failure() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let validator = BatchInsertValidator::new(&index_manager, &constraint_manager);

        let requests = vec![
            InsertRequest::from_json(
                Uuid::new_v4(),
                "User",
                &serde_json::json!({"email": "duplicate@example.com"}),
                100,
            )
            .unwrap(),
            InsertRequest::from_json(
                Uuid::new_v4(),
                "User",
                &serde_json::json!({"email": "duplicate@example.com"}),
                101,
            )
            .unwrap(),
        ];

        let result = validator.validate_and_apply_batch(&requests);
        assert!(result.is_err());

        let err = result.unwrap_err();
        assert_eq!(err.failed_entities.len(), 1);
    }

    #[test]
    fn test_batch_insert_error_display() {
        let error = BatchInsertError {
            failed_entities: vec![(Uuid::new_v4(), Vec::new())],
        };

        assert!(error.to_string().contains("1 entities"));
    }

    #[test]
    fn test_batch_insert_error_from_constraint_error() {
        let constraint_error = ConstraintError::Violation("test violation".to_string());
        let batch_error: BatchInsertError = constraint_error.into();

        assert_eq!(batch_error.failed_entities.len(), 1);
    }

    #[test]
    fn test_multiple_constraints() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let email_constraint = UniqueConstraint::on_field("User", "email");
        let username_constraint = UniqueConstraint::on_field("User", "username");
        constraint_manager.add_constraint(email_constraint.clone());
        constraint_manager.add_constraint(username_constraint.clone());

        index_manager.create_index(&email_constraint);
        index_manager.create_index(&username_constraint);

        let checker = InsertConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let value = serde_json::json!({"email": "test@example.com", "username": "testuser"});
        let request = InsertRequest::from_json(entity_id, "User", &value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
        assert_eq!(validation.extracted_keys.len(), 2);
    }

    #[test]
    fn test_disabled_constraint_skipped() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let mut constraint = UniqueConstraint::on_field("User", "email");
        constraint.disable();
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let checker = InsertConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let value = serde_json::json!({"email": "test@example.com"});
        let request = InsertRequest::from_json(entity_id, "User", &value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
        assert!(validation.extracted_keys.is_empty());
    }

    #[test]
    fn test_different_component_no_constraint() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let checker = InsertConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let value = serde_json::json!({"name": "test"});
        let request = InsertRequest::from_json(entity_id, "Profile", &value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
        assert!(validation.extracted_keys.is_empty());
    }
}
