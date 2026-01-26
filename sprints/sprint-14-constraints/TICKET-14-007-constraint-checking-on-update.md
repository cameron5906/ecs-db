# TICKET-14-007: Constraint Checking on Update

## Metadata
- **Sprint:** 14
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-14-002, TICKET-14-004, TICKET-14-005
- **Blocks:** TICKET-14-010, TICKET-14-012

## Description
Implement constraint checking for entity update operations. When a component is modified, all applicable uniqueness constraints must be re-validated. The system must detect when a constrained field changes and verify the new value doesn't conflict with existing entities. The old key must be removed and the new key inserted atomically.

## Acceptance Criteria
- [ ] Pre-update validation hook
- [ ] Detect which constrained fields changed
- [ ] Validate only affected constraints
- [ ] Atomic key swap (remove old, insert new)
- [ ] Handle no-op updates efficiently
- [ ] Clear violation error messages
- [ ] Transaction integration

## Technical Details

### Data Structures
```rust
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

use crate::constraint::{
    ConstraintError, ConstraintId, ConstraintIndex, ConstraintIndexManager,
    ConstraintManager, ConstraintViolation, ExtractedKey, KeyExtractor,
    UniqueConstraint, ValidationResult,
};

/// Request to update a component
#[derive(Debug, Clone)]
pub struct UpdateRequest {
    /// Entity to update
    pub entity_id: Uuid,
    /// Component type name
    pub component: String,
    /// Old component value (for comparison)
    pub old_value: Option<Vec<u8>>,
    /// New component value
    pub new_value: Vec<u8>,
    /// Transaction ID
    pub txn_id: u64,
}

impl UpdateRequest {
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
}

/// Key change tracking
#[derive(Debug, Clone)]
pub struct KeyChange {
    pub constraint_id: ConstraintId,
    pub old_key: Option<ExtractedKey>,
    pub new_key: ExtractedKey,
    pub changed: bool,
}

impl KeyChange {
    pub fn unchanged(constraint_id: ConstraintId, key: ExtractedKey) -> Self {
        Self {
            constraint_id,
            old_key: Some(key.clone()),
            new_key: key,
            changed: false,
        }
    }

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

/// Result of update validation
#[derive(Debug)]
pub struct UpdateValidation {
    /// Whether the update is valid
    pub valid: bool,
    /// Violations found
    pub violations: Vec<ConstraintViolation>,
    /// Key changes to apply
    pub key_changes: Vec<KeyChange>,
}

impl UpdateValidation {
    pub fn success(key_changes: Vec<KeyChange>) -> Self {
        Self {
            valid: true,
            violations: Vec::new(),
            key_changes,
        }
    }

    pub fn failure(violations: Vec<ConstraintViolation>) -> Self {
        Self {
            valid: false,
            violations,
            key_changes: Vec::new(),
        }
    }

    pub fn is_valid(&self) -> bool {
        self.valid && self.violations.is_empty()
    }

    pub fn has_changes(&self) -> bool {
        self.key_changes.iter().any(|c| c.changed)
    }
}

/// Constraint checker for update operations
pub struct UpdateConstraintChecker<'a> {
    index_manager: &'a ConstraintIndexManager,
    constraint_manager: &'a dyn ConstraintManager,
}

impl<'a> UpdateConstraintChecker<'a> {
    pub fn new(
        index_manager: &'a ConstraintIndexManager,
        constraint_manager: &'a dyn ConstraintManager,
    ) -> Self {
        Self {
            index_manager,
            constraint_manager,
        }
    }

    /// Validate an update request
    pub fn validate(&self, request: &UpdateRequest) -> UpdateValidation {
        let constraints = match self
            .constraint_manager
            .get_constraints_for_component(&request.component)
        {
            Ok(c) => c,
            Err(_) => return UpdateValidation::success(Vec::new()),
        };

        let active_constraints: Vec<_> = constraints
            .into_iter()
            .filter(|c| c.is_active())
            .collect();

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

        let old_value: Option<serde_json::Value> = request.old_value.as_ref().and_then(|v| {
            serde_json::from_slice(v).ok()
        });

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

    /// Check a single constraint for update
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

    /// Validate and apply an update (update indices)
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

    /// Check if update would affect any constrained fields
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

/// Batch update validation
pub struct BatchUpdateValidator<'a> {
    checker: UpdateConstraintChecker<'a>,
}

impl<'a> BatchUpdateValidator<'a> {
    pub fn new(
        index_manager: &'a ConstraintIndexManager,
        constraint_manager: &'a dyn ConstraintManager,
    ) -> Self {
        Self {
            checker: UpdateConstraintChecker::new(index_manager, constraint_manager),
        }
    }

    /// Validate a batch of updates
    pub fn validate_batch(
        &self,
        requests: &[UpdateRequest],
    ) -> Vec<(Uuid, UpdateValidation)> {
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
                                .or_insert_with(HashMap::new)
                                .insert(
                                    change.new_key.as_bytes().to_vec(),
                                    request.entity_id,
                                );
                        }
                    }
                }
            }

            results.push((request.entity_id, validation));
        }

        results
    }

    /// Validate and apply a batch of updates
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

/// Error from batch update
#[derive(Debug)]
pub struct BatchUpdateError {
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
```

### Implementation Notes
- Compare old and new keys to detect changes
- Skip validation for unchanged keys
- Index update operation handles swap atomically
- Old value needed for proper key removal
- Batch validation detects cross-update conflicts
- Consider partial update support (field-level)
- Transaction ID enables rollback

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/constraint/check_update.rs` | Create | Update constraint checking |
| `ecsdb-core/src/constraint/mod.rs` | Modify | Add check_update module |

## Testing Requirements
- [ ] Unit tests for unchanged key detection
- [ ] Unit tests for changed key validation
- [ ] Unit tests for violation detection
- [ ] Unit tests for missing old value handling
- [ ] Unit tests for batch validation
- [ ] Unit tests for cross-batch conflict detection
- [ ] Integration tests with constraint manager
- [ ] Performance tests for bulk updates

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
