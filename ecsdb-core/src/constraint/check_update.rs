//! Constraint checking for update operations.
//!
//! This module provides validation of uniqueness constraints before entity
//! component updates. When a component is modified, all applicable constraints
//! are checked and any violations are reported before mutations occur.

use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

use super::{
    ConstraintError, ConstraintId, ConstraintIndexManager, ConstraintManager,
    ConstraintViolation, ExtractedKey, KeyExtractor, UniqueConstraint,
};

/// Request to update a component.
#[derive(Debug, Clone)]
pub struct UpdateRequest {
    /// Entity to update.
    pub entity_id: Uuid,
    /// Component type name.
    pub component: String,
    /// Old component value (for comparison).
    pub old_value: Option<Vec<u8>>,
    /// New component value.
    pub new_value: Vec<u8>,
    /// Transaction ID.
    pub txn_id: u64,
}

impl UpdateRequest {
    /// Create a new update request.
    pub fn new(
        entity_id: Uuid,
        component: impl Into<String>,
        old_value: Option<Vec<u8>>,
        new_value: Vec<u8>,
        txn_id: u64,
    ) -> Self {
        Self {
            entity_id,
            component: component.into(),
            old_value,
            new_value,
            txn_id,
        }
    }

    /// Create an update request from JSON values.
    pub fn from_json(
        entity_id: Uuid,
        component: impl Into<String>,
        old_value: Option<&serde_json::Value>,
        new_value: &serde_json::Value,
        txn_id: u64,
    ) -> Result<Self, serde_json::Error> {
        let old_bytes = old_value.map(serde_json::to_vec).transpose()?;
        Ok(Self {
            entity_id,
            component: component.into(),
            old_value: old_bytes,
            new_value: serde_json::to_vec(new_value)?,
            txn_id,
        })
    }
}

/// Key change tracking.
#[derive(Debug, Clone)]
pub struct KeyChange {
    /// Constraint this change applies to.
    pub constraint_id: ConstraintId,
    /// Old key (if present).
    pub old_key: Option<ExtractedKey>,
    /// New key.
    pub new_key: ExtractedKey,
    /// Whether the key changed.
    pub changed: bool,
}

impl KeyChange {
    /// Create an unchanged key change.
    pub fn unchanged(constraint_id: ConstraintId, key: ExtractedKey) -> Self {
        Self {
            constraint_id,
            old_key: Some(key.clone()),
            new_key: key,
            changed: false,
        }
    }

    /// Create a changed key change.
    pub fn changed(
        constraint_id: ConstraintId,
        old_key: Option<ExtractedKey>,
        new_key: ExtractedKey,
    ) -> Self {
        Self {
            constraint_id,
            old_key,
            new_key,
            changed: true,
        }
    }
}

/// Result of update validation.
#[derive(Debug)]
pub struct UpdateValidation {
    /// Whether the update is valid.
    pub valid: bool,
    /// Violations found.
    pub violations: Vec<ConstraintViolation>,
    /// Key changes to apply.
    pub key_changes: Vec<KeyChange>,
}

impl UpdateValidation {
    /// Create a successful validation result.
    pub fn success(key_changes: Vec<KeyChange>) -> Self {
        Self {
            valid: true,
            violations: Vec::new(),
            key_changes,
        }
    }

    /// Create a failed validation result.
    pub fn failure(violations: Vec<ConstraintViolation>) -> Self {
        Self {
            valid: false,
            violations,
            key_changes: Vec::new(),
        }
    }

    /// Check if the validation passed.
    pub fn is_valid(&self) -> bool {
        self.valid && self.violations.is_empty()
    }

    /// Check if any keys changed.
    pub fn has_changes(&self) -> bool {
        self.key_changes.iter().any(|c| c.changed)
    }
}

/// Constraint checker for update operations.
pub struct UpdateConstraintChecker<'a> {
    index_manager: &'a ConstraintIndexManager,
    constraint_manager: &'a dyn ConstraintManager,
}

impl<'a> UpdateConstraintChecker<'a> {
    /// Create a new update constraint checker.
    pub fn new(
        index_manager: &'a ConstraintIndexManager,
        constraint_manager: &'a dyn ConstraintManager,
    ) -> Self {
        Self {
            index_manager,
            constraint_manager,
        }
    }

    /// Validate an update request.
    pub fn validate(&self, request: &UpdateRequest) -> UpdateValidation {
        let constraints = match self
            .constraint_manager
            .get_constraints_for_component(&request.component)
        {
            Ok(c) => c,
            Err(_) => return UpdateValidation::success(Vec::new()),
        };

        let active_constraints: Vec<_> =
            constraints.into_iter().filter(|c| c.is_active()).collect();

        if active_constraints.is_empty() {
            return UpdateValidation::success(Vec::new());
        }

        let new_value: serde_json::Value = match serde_json::from_slice(&request.new_value) {
            Ok(v) => v,
            Err(e) => {
                return UpdateValidation::failure(vec![ConstraintViolation {
                    constraint_id: ConstraintId::new(),
                    constraint_name: "parse_error".to_string(),
                    entity_id: request.entity_id,
                    conflicting_entity: None,
                    duplicate_key: Vec::new(),
                    message: format!("Failed to parse new component value: {}", e),
                }]);
            }
        };

        let old_value: Option<serde_json::Value> =
            request.old_value.as_ref().and_then(|v| serde_json::from_slice(v).ok());

        let mut violations = Vec::new();
        let mut key_changes = Vec::new();

        for constraint in &active_constraints {
            match self.check_constraint_update(
                constraint,
                request.entity_id,
                old_value.as_ref(),
                &new_value,
            ) {
                Ok(change) => {
                    key_changes.push(change);
                }
                Err(violation) => {
                    violations.push(violation);
                }
            }
        }

        if violations.is_empty() {
            UpdateValidation::success(key_changes)
        } else {
            UpdateValidation::failure(violations)
        }
    }

    /// Check a single constraint for update.
    #[allow(clippy::result_large_err)]
    fn check_constraint_update(
        &self,
        constraint: &UniqueConstraint,
        entity_id: Uuid,
        old_value: Option<&serde_json::Value>,
        new_value: &serde_json::Value,
    ) -> Result<KeyChange, ConstraintViolation> {
        let extractor = match self.index_manager.get_extractor(constraint.id) {
            Some(e) => e,
            None => Arc::new(KeyExtractor::new(constraint)),
        };

        let new_key = extractor.extract(new_value).map_err(|e| ConstraintViolation {
            constraint_id: constraint.id,
            constraint_name: constraint.name.clone(),
            entity_id,
            conflicting_entity: None,
            duplicate_key: Vec::new(),
            message: format!("Failed to extract new key: {}", e),
        })?;

        let old_key = old_value
            .map(|v| extractor.extract(v))
            .transpose()
            .map_err(|e| ConstraintViolation {
                constraint_id: constraint.id,
                constraint_name: constraint.name.clone(),
                entity_id,
                conflicting_entity: None,
                duplicate_key: Vec::new(),
                message: format!("Failed to extract old key: {}", e),
            })?;

        let key_changed = match &old_key {
            Some(old) => old.as_bytes() != new_key.as_bytes(),
            None => true,
        };

        if !key_changed {
            return Ok(KeyChange::unchanged(constraint.id, new_key));
        }

        if new_key.has_null() && !constraint.nulls_equal {
            return Ok(KeyChange::changed(constraint.id, old_key, new_key));
        }

        if let Some(index) = self.index_manager.get_index(constraint.id) {
            if let Some(conflicting) = index.lookup(&new_key) {
                if conflicting != entity_id {
                    return Err(ConstraintViolation::new(
                        constraint,
                        entity_id,
                        Some(conflicting),
                        new_key.as_bytes().to_vec(),
                    ));
                }
            }
        }

        Ok(KeyChange::changed(constraint.id, old_key, new_key))
    }

    /// Validate and apply an update (update indices).
    pub fn validate_and_apply(&self, request: &UpdateRequest) -> Result<(), ConstraintError> {
        let validation = self.validate(request);

        if !validation.is_valid() {
            let first_violation = validation.violations.into_iter().next().unwrap();
            return Err(ConstraintError::Violation(first_violation.message));
        }

        for change in validation.key_changes {
            if !change.changed {
                continue;
            }

            if let Some(index) = self.index_manager.get_index(change.constraint_id) {
                index.update(request.entity_id, change.new_key, request.txn_id)?;
            }
        }

        Ok(())
    }

    /// Check if update would affect any constrained fields.
    pub fn would_affect_constraints(
        &self,
        component: &str,
        old_value: &serde_json::Value,
        new_value: &serde_json::Value,
    ) -> bool {
        let constraints = match self
            .constraint_manager
            .get_constraints_for_component(component)
        {
            Ok(c) => c,
            Err(_) => return false,
        };

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            let extractor = match self.index_manager.get_extractor(constraint.id) {
                Some(e) => e,
                None => continue,
            };

            let old_key = extractor.extract(old_value);
            let new_key = extractor.extract(new_value);

            match (old_key, new_key) {
                (Ok(old), Ok(new)) if old.as_bytes() != new.as_bytes() => return true,
                (Err(_), Ok(_)) | (Ok(_), Err(_)) => return true,
                _ => continue,
            }
        }

        false
    }
}

/// Batch update validation.
pub struct BatchUpdateValidator<'a> {
    checker: UpdateConstraintChecker<'a>,
}

impl<'a> BatchUpdateValidator<'a> {
    /// Create a new batch update validator.
    pub fn new(
        index_manager: &'a ConstraintIndexManager,
        constraint_manager: &'a dyn ConstraintManager,
    ) -> Self {
        Self {
            checker: UpdateConstraintChecker::new(index_manager, constraint_manager),
        }
    }

    /// Validate a batch of updates.
    pub fn validate_batch(&self, requests: &[UpdateRequest]) -> Vec<(Uuid, UpdateValidation)> {
        let mut results = Vec::with_capacity(requests.len());
        let mut pending_new_keys: HashMap<ConstraintId, HashMap<Vec<u8>, Uuid>> = HashMap::new();

        for request in requests {
            let mut validation = self.checker.validate(request);

            if validation.is_valid() {
                let mut cross_conflict = None;

                for change in &validation.key_changes {
                    if !change.changed {
                        continue;
                    }

                    let key_bytes = change.new_key.as_bytes().to_vec();

                    if let Some(keys) = pending_new_keys.get(&change.constraint_id) {
                        if let Some(&other_entity) = keys.get(&key_bytes) {
                            if other_entity != request.entity_id {
                                cross_conflict = Some(ConstraintViolation {
                                    constraint_id: change.constraint_id,
                                    constraint_name: format!("constraint_{}", change.constraint_id),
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
                    validation = UpdateValidation::failure(vec![violation]);
                } else {
                    for change in &validation.key_changes {
                        if change.changed {
                            pending_new_keys
                                .entry(change.constraint_id)
                                .or_default()
                                .insert(change.new_key.as_bytes().to_vec(), request.entity_id);
                        }
                    }
                }
            }

            results.push((request.entity_id, validation));
        }

        results
    }

    /// Validate and apply a batch of updates.
    pub fn validate_and_apply_batch(
        &self,
        requests: &[UpdateRequest],
    ) -> Result<(), BatchUpdateError> {
        let validations = self.validate_batch(requests);

        let failures: Vec<_> = validations
            .iter()
            .filter(|(_, v)| !v.is_valid())
            .map(|(id, v)| (*id, v.violations.clone()))
            .collect();

        if !failures.is_empty() {
            return Err(BatchUpdateError {
                failed_entities: failures,
            });
        }

        for (entity_id, validation) in validations {
            let request = requests.iter().find(|r| r.entity_id == entity_id).unwrap();

            for change in validation.key_changes {
                if !change.changed {
                    continue;
                }

                if let Some(index) = self.checker.index_manager.get_index(change.constraint_id) {
                    index.update(entity_id, change.new_key, request.txn_id)?;
                }
            }
        }

        Ok(())
    }
}

/// Error from batch update.
#[derive(Debug)]
pub struct BatchUpdateError {
    /// Failed entities with their violations.
    pub failed_entities: Vec<(Uuid, Vec<ConstraintViolation>)>,
}

impl std::fmt::Display for BatchUpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Batch update failed for {} entities",
            self.failed_entities.len()
        )
    }
}

impl std::error::Error for BatchUpdateError {}

impl From<ConstraintError> for BatchUpdateError {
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
        ConstraintFilter, ConstraintResult, ConstraintStats, ConstraintUpdates,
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

        fn get_constraint_by_name(
            &self,
            _name: &str,
        ) -> ConstraintResult<Option<UniqueConstraint>> {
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
            self.constraints
                .read()
                .unwrap()
                .iter()
                .any(|c| c.name == name)
        }

        fn get_stats(&self) -> ConstraintResult<ConstraintStats> {
            Ok(ConstraintStats::new())
        }
    }

    #[test]
    fn test_update_request_new() {
        let entity_id = Uuid::new_v4();
        let request = UpdateRequest::new(
            entity_id,
            "User",
            Some(vec![1, 2, 3]),
            vec![4, 5, 6],
            100,
        );

        assert_eq!(request.entity_id, entity_id);
        assert_eq!(request.component, "User");
        assert_eq!(request.old_value, Some(vec![1, 2, 3]));
        assert_eq!(request.new_value, vec![4, 5, 6]);
        assert_eq!(request.txn_id, 100);
    }

    #[test]
    fn test_update_request_from_json() {
        let entity_id = Uuid::new_v4();
        let old_value = serde_json::json!({"email": "old@example.com"});
        let new_value = serde_json::json!({"email": "new@example.com"});
        let request =
            UpdateRequest::from_json(entity_id, "User", Some(&old_value), &new_value, 100).unwrap();

        assert_eq!(request.entity_id, entity_id);
        assert_eq!(request.component, "User");
        assert!(request.old_value.is_some());
        assert_eq!(request.txn_id, 100);
    }

    #[test]
    fn test_update_request_from_json_no_old() {
        let entity_id = Uuid::new_v4();
        let new_value = serde_json::json!({"email": "new@example.com"});
        let request = UpdateRequest::from_json(entity_id, "User", None, &new_value, 100).unwrap();

        assert!(request.old_value.is_none());
    }

    #[test]
    fn test_key_change_unchanged() {
        let constraint_id = ConstraintId::new();
        let key = ExtractedKey::empty();
        let change = KeyChange::unchanged(constraint_id, key);

        assert!(!change.changed);
        assert!(change.old_key.is_some());
    }

    #[test]
    fn test_key_change_changed() {
        let constraint_id = ConstraintId::new();
        let old_key = ExtractedKey::empty();
        let new_key = ExtractedKey::empty();
        let change = KeyChange::changed(constraint_id, Some(old_key), new_key);

        assert!(change.changed);
        assert!(change.old_key.is_some());
    }

    #[test]
    fn test_update_validation_success() {
        let changes = vec![KeyChange::unchanged(ConstraintId::new(), ExtractedKey::empty())];
        let validation = UpdateValidation::success(changes);

        assert!(validation.is_valid());
        assert!(validation.violations.is_empty());
        assert_eq!(validation.key_changes.len(), 1);
    }

    #[test]
    fn test_update_validation_failure() {
        let violation = ConstraintViolation {
            constraint_id: ConstraintId::new(),
            constraint_name: "test".to_string(),
            entity_id: Uuid::new_v4(),
            conflicting_entity: None,
            duplicate_key: Vec::new(),
            message: "test error".to_string(),
        };

        let validation = UpdateValidation::failure(vec![violation]);
        assert!(!validation.is_valid());
        assert_eq!(validation.violations.len(), 1);
        assert!(validation.key_changes.is_empty());
    }

    #[test]
    fn test_update_validation_has_changes() {
        let changes = vec![
            KeyChange::unchanged(ConstraintId::new(), ExtractedKey::empty()),
            KeyChange::changed(ConstraintId::new(), None, ExtractedKey::empty()),
        ];
        let validation = UpdateValidation::success(changes);

        assert!(validation.has_changes());

        let no_changes = vec![KeyChange::unchanged(ConstraintId::new(), ExtractedKey::empty())];
        let validation2 = UpdateValidation::success(no_changes);

        assert!(!validation2.has_changes());
    }

    #[test]
    fn test_checker_no_constraints() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let checker = UpdateConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let old_value = serde_json::json!({"email": "old@example.com"});
        let new_value = serde_json::json!({"email": "new@example.com"});
        let request =
            UpdateRequest::from_json(entity_id, "User", Some(&old_value), &new_value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
        assert!(validation.key_changes.is_empty());
    }

    #[test]
    fn test_checker_unchanged_key() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let checker = UpdateConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let old_value = serde_json::json!({"email": "same@example.com", "name": "Old"});
        let new_value = serde_json::json!({"email": "same@example.com", "name": "New"});
        let request =
            UpdateRequest::from_json(entity_id, "User", Some(&old_value), &new_value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
        assert!(!validation.has_changes());
    }

    #[test]
    fn test_checker_changed_key_no_conflict() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let checker = UpdateConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let old_value = serde_json::json!({"email": "old@example.com"});
        let new_value = serde_json::json!({"email": "new@example.com"});
        let request =
            UpdateRequest::from_json(entity_id, "User", Some(&old_value), &new_value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
        assert!(validation.has_changes());
    }

    #[test]
    fn test_checker_changed_key_with_conflict() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        let index = index_manager.create_index(&constraint);

        let existing_entity = Uuid::new_v4();
        let existing_value = serde_json::json!({"email": "taken@example.com"});
        let extractor = KeyExtractor::new(&constraint);
        let key = extractor.extract(&existing_value).unwrap();
        index.insert(key, existing_entity, 1).unwrap();

        let checker = UpdateConstraintChecker::new(&index_manager, &constraint_manager);

        let new_entity = Uuid::new_v4();
        let old_value = serde_json::json!({"email": "old@example.com"});
        let new_value = serde_json::json!({"email": "taken@example.com"});
        let request =
            UpdateRequest::from_json(new_entity, "User", Some(&old_value), &new_value, 100)
                .unwrap();

        let validation = checker.validate(&request);
        assert!(!validation.is_valid());
        assert_eq!(validation.violations.len(), 1);
        assert_eq!(
            validation.violations[0].conflicting_entity,
            Some(existing_entity)
        );
    }

    #[test]
    fn test_checker_update_to_own_value() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        let index = index_manager.create_index(&constraint);

        let entity_id = Uuid::new_v4();
        let value = serde_json::json!({"email": "my@example.com"});
        let extractor = KeyExtractor::new(&constraint);
        let key = extractor.extract(&value).unwrap();
        index.insert(key, entity_id, 1).unwrap();

        let checker = UpdateConstraintChecker::new(&index_manager, &constraint_manager);

        let old_value = serde_json::json!({"email": "old@example.com"});
        let new_value = serde_json::json!({"email": "my@example.com"});
        let request =
            UpdateRequest::from_json(entity_id, "User", Some(&old_value), &new_value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
    }

    #[test]
    fn test_checker_no_old_value() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let checker = UpdateConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let new_value = serde_json::json!({"email": "new@example.com"});
        let request = UpdateRequest::from_json(entity_id, "User", None, &new_value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
        assert!(validation.has_changes());
    }

    #[test]
    fn test_checker_null_value_nulls_distinct() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let checker = UpdateConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let old_value = serde_json::json!({"email": "old@example.com"});
        let new_value = serde_json::json!({"email": null});
        let request =
            UpdateRequest::from_json(entity_id, "User", Some(&old_value), &new_value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
        assert!(validation.has_changes());
    }

    #[test]
    fn test_checker_invalid_json() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        let checker = UpdateConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let request = UpdateRequest::new(entity_id, "User", None, b"not json".to_vec(), 100);

        let validation = checker.validate(&request);
        assert!(!validation.is_valid());
        assert!(validation.violations[0]
            .message
            .contains("Failed to parse"));
    }

    #[test]
    fn test_validate_and_apply_success() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        let index = index_manager.create_index(&constraint);

        let entity_id = Uuid::new_v4();
        let old_value = serde_json::json!({"email": "old@example.com"});
        let extractor = KeyExtractor::new(&constraint);
        let old_key = extractor.extract(&old_value).unwrap();
        index.insert(old_key, entity_id, 1).unwrap();

        let checker = UpdateConstraintChecker::new(&index_manager, &constraint_manager);

        let new_value = serde_json::json!({"email": "new@example.com"});
        let request =
            UpdateRequest::from_json(entity_id, "User", Some(&old_value), &new_value, 100).unwrap();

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
        let existing_value = serde_json::json!({"email": "taken@example.com"});
        let extractor = KeyExtractor::new(&constraint);
        let key = extractor.extract(&existing_value).unwrap();
        index.insert(key, existing_entity, 1).unwrap();

        let checker = UpdateConstraintChecker::new(&index_manager, &constraint_manager);

        let new_entity = Uuid::new_v4();
        let old_value = serde_json::json!({"email": "old@example.com"});
        let new_value = serde_json::json!({"email": "taken@example.com"});
        let request =
            UpdateRequest::from_json(new_entity, "User", Some(&old_value), &new_value, 100)
                .unwrap();

        let result = checker.validate_and_apply(&request);
        assert!(result.is_err());
    }

    #[test]
    fn test_would_affect_constraints() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let checker = UpdateConstraintChecker::new(&index_manager, &constraint_manager);

        let old_value = serde_json::json!({"email": "old@example.com", "name": "Test"});
        let new_value_email_changed =
            serde_json::json!({"email": "new@example.com", "name": "Test"});
        let new_value_name_changed =
            serde_json::json!({"email": "old@example.com", "name": "Changed"});

        assert!(checker.would_affect_constraints("User", &old_value, &new_value_email_changed));

        assert!(!checker.would_affect_constraints("User", &old_value, &new_value_name_changed));
    }

    #[test]
    fn test_batch_validation_all_success() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let validator = BatchUpdateValidator::new(&index_manager, &constraint_manager);

        let requests = vec![
            UpdateRequest::from_json(
                Uuid::new_v4(),
                "User",
                Some(&serde_json::json!({"email": "old1@example.com"})),
                &serde_json::json!({"email": "new1@example.com"}),
                100,
            )
            .unwrap(),
            UpdateRequest::from_json(
                Uuid::new_v4(),
                "User",
                Some(&serde_json::json!({"email": "old2@example.com"})),
                &serde_json::json!({"email": "new2@example.com"}),
                101,
            )
            .unwrap(),
        ];

        let results = validator.validate_batch(&requests);
        assert!(results.iter().all(|(_, v)| v.is_valid()));
    }

    #[test]
    fn test_batch_validation_cross_conflict() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let validator = BatchUpdateValidator::new(&index_manager, &constraint_manager);

        let requests = vec![
            UpdateRequest::from_json(
                Uuid::new_v4(),
                "User",
                Some(&serde_json::json!({"email": "old1@example.com"})),
                &serde_json::json!({"email": "conflict@example.com"}),
                100,
            )
            .unwrap(),
            UpdateRequest::from_json(
                Uuid::new_v4(),
                "User",
                Some(&serde_json::json!({"email": "old2@example.com"})),
                &serde_json::json!({"email": "conflict@example.com"}),
                101,
            )
            .unwrap(),
        ];

        let results = validator.validate_batch(&requests);

        let valid_count = results.iter().filter(|(_, v)| v.is_valid()).count();
        let invalid_count = results.iter().filter(|(_, v)| !v.is_valid()).count();

        assert_eq!(valid_count, 1);
        assert_eq!(invalid_count, 1);
    }

    #[test]
    fn test_batch_validate_and_apply_success() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        let index = index_manager.create_index(&constraint);

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        let extractor = KeyExtractor::new(&constraint);
        let key1 = extractor
            .extract(&serde_json::json!({"email": "old1@example.com"}))
            .unwrap();
        let key2 = extractor
            .extract(&serde_json::json!({"email": "old2@example.com"}))
            .unwrap();
        index.insert(key1, entity1, 1).unwrap();
        index.insert(key2, entity2, 2).unwrap();

        let validator = BatchUpdateValidator::new(&index_manager, &constraint_manager);

        let requests = vec![
            UpdateRequest::from_json(
                entity1,
                "User",
                Some(&serde_json::json!({"email": "old1@example.com"})),
                &serde_json::json!({"email": "new1@example.com"}),
                100,
            )
            .unwrap(),
            UpdateRequest::from_json(
                entity2,
                "User",
                Some(&serde_json::json!({"email": "old2@example.com"})),
                &serde_json::json!({"email": "new2@example.com"}),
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

        let validator = BatchUpdateValidator::new(&index_manager, &constraint_manager);

        let requests = vec![
            UpdateRequest::from_json(
                Uuid::new_v4(),
                "User",
                Some(&serde_json::json!({"email": "old1@example.com"})),
                &serde_json::json!({"email": "conflict@example.com"}),
                100,
            )
            .unwrap(),
            UpdateRequest::from_json(
                Uuid::new_v4(),
                "User",
                Some(&serde_json::json!({"email": "old2@example.com"})),
                &serde_json::json!({"email": "conflict@example.com"}),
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
    fn test_batch_update_error_display() {
        let error = BatchUpdateError {
            failed_entities: vec![(Uuid::new_v4(), Vec::new())],
        };

        assert!(error.to_string().contains("1 entities"));
    }

    #[test]
    fn test_batch_update_error_from_constraint_error() {
        let constraint_error = ConstraintError::Violation("test violation".to_string());
        let batch_error: BatchUpdateError = constraint_error.into();

        assert_eq!(batch_error.failed_entities.len(), 1);
    }

    #[test]
    fn test_disabled_constraint_skipped() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let mut constraint = UniqueConstraint::on_field("User", "email");
        constraint.disable();
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let checker = UpdateConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let old_value = serde_json::json!({"email": "old@example.com"});
        let new_value = serde_json::json!({"email": "new@example.com"});
        let request =
            UpdateRequest::from_json(entity_id, "User", Some(&old_value), &new_value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
        assert!(validation.key_changes.is_empty());
    }

    #[test]
    fn test_different_component_no_constraint() {
        let index_manager = ConstraintIndexManager::new();
        let constraint_manager = MockConstraintManager::new();

        let constraint = UniqueConstraint::on_field("User", "email");
        constraint_manager.add_constraint(constraint.clone());

        index_manager.create_index(&constraint);

        let checker = UpdateConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let old_value = serde_json::json!({"name": "Old"});
        let new_value = serde_json::json!({"name": "New"});
        let request =
            UpdateRequest::from_json(entity_id, "Profile", Some(&old_value), &new_value, 100)
                .unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
        assert!(validation.key_changes.is_empty());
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

        let checker = UpdateConstraintChecker::new(&index_manager, &constraint_manager);

        let entity_id = Uuid::new_v4();
        let old_value = serde_json::json!({"email": "old@example.com", "username": "olduser"});
        let new_value = serde_json::json!({"email": "new@example.com", "username": "newuser"});
        let request =
            UpdateRequest::from_json(entity_id, "User", Some(&old_value), &new_value, 100).unwrap();

        let validation = checker.validate(&request);
        assert!(validation.is_valid());
        assert_eq!(validation.key_changes.len(), 2);
        assert!(validation.has_changes());
    }
}
