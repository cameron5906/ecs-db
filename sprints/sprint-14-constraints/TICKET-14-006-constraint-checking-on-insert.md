# TICKET-14-006: Constraint Checking on Insert

## Metadata
- **Sprint:** 14
- **Priority:** P0
- **Complexity:** M
- **Depends On:** TICKET-14-002, TICKET-14-004, TICKET-14-005
- **Blocks:** TICKET-14-010, TICKET-14-012

## Description
Implement constraint checking for entity insert operations. Before a new component is added to an entity, all applicable uniqueness constraints must be validated. If any constraint would be violated, the insert must be rejected with a clear error message identifying the conflicting constraint and entity.

## Acceptance Criteria
- [ ] Pre-insert validation hook
- [ ] All applicable constraints checked
- [ ] Clear violation error messages
- [ ] Index updated on successful insert
- [ ] Batch insert validation support
- [ ] Transaction integration
- [ ] Performance optimization for bulk loads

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

/// Request to insert a component
#[derive(Debug, Clone)]
pub struct InsertRequest {
    /// Entity to insert component for
    pub entity_id: Uuid,
    /// Component type name
    pub component: String,
    /// Component value (serialized)
    pub value: Vec<u8>,
    /// Transaction ID
    pub txn_id: u64,
}

impl InsertRequest {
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
}

/// Result of insert validation
#[derive(Debug)]
pub struct InsertValidation {
    /// Whether the insert is valid
    pub valid: bool,
    /// Violations found
    pub violations: Vec<ConstraintViolation>,
    /// Keys extracted for each constraint (to be inserted on success)
    pub extracted_keys: HashMap<ConstraintId, ExtractedKey>,
}

impl InsertValidation {
    pub fn success(extracted_keys: HashMap<ConstraintId, ExtractedKey>) -> Self {
        Self {
            valid: true,
            violations: Vec::new(),
            extracted_keys,
        }
    }

    pub fn failure(violations: Vec<ConstraintViolation>) -> Self {
        Self {
            valid: false,
            violations,
            extracted_keys: HashMap::new(),
        }
    }

    pub fn is_valid(&self) -> bool {
        self.valid && self.violations.is_empty()
    }

    pub fn into_result(self) -> Result<HashMap<ConstraintId, ExtractedKey>, Vec<ConstraintViolation>> {
        if self.is_valid() {
            Ok(self.extracted_keys)
        } else {
            Err(self.violations)
        }
    }
}

/// Constraint checker for insert operations
pub struct InsertConstraintChecker<'a> {
    index_manager: &'a ConstraintIndexManager,
    constraint_manager: &'a dyn ConstraintManager,
}

impl<'a> InsertConstraintChecker<'a> {
    pub fn new(
        index_manager: &'a ConstraintIndexManager,
        constraint_manager: &'a dyn ConstraintManager,
    ) -> Self {
        Self {
            index_manager,
            constraint_manager,
        }
    }

    /// Validate an insert request
    pub fn validate(&self, request: &InsertRequest) -> InsertValidation {
        let constraints = match self
            .constraint_manager
            .get_constraints_for_component(&request.component)
        {
            Ok(c) => c,
            Err(_) => return InsertValidation::success(HashMap::new()),
        };

        let active_constraints: Vec<_> = constraints
            .into_iter()
            .filter(|c| c.is_active())
            .collect();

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

    /// Check a single constraint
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

    /// Validate and apply an insert (update indices)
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

/// Batch insert validation
pub struct BatchInsertValidator<'a> {
    checker: InsertConstraintChecker<'a>,
}

impl<'a> BatchInsertValidator<'a> {
    pub fn new(
        index_manager: &'a ConstraintIndexManager,
        constraint_manager: &'a dyn ConstraintManager,
    ) -> Self {
        Self {
            checker: InsertConstraintChecker::new(index_manager, constraint_manager),
        }
    }

    /// Validate a batch of inserts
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
                            .or_insert_with(HashMap::new)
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

    /// Validate and apply a batch of inserts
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

/// Result of batch validation
pub struct BatchValidationResult {
    pub results: Vec<(Uuid, Result<HashMap<ConstraintId, ExtractedKey>, Vec<ConstraintViolation>>)>,
}

impl BatchValidationResult {
    pub fn is_all_valid(&self) -> bool {
        self.results.iter().all(|(_, r)| r.is_ok())
    }

    pub fn valid_count(&self) -> usize {
        self.results.iter().filter(|(_, r)| r.is_ok()).count()
    }

    pub fn invalid_count(&self) -> usize {
        self.results.iter().filter(|(_, r)| r.is_err()).count()
    }

    pub fn get_violations(&self) -> Vec<(Uuid, Vec<ConstraintViolation>)> {
        self.results
            .iter()
            .filter_map(|(id, r)| r.as_ref().err().map(|v| (*id, v.clone())))
            .collect()
    }
}

/// Error from batch insert
#[derive(Debug)]
pub struct BatchInsertError {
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
```

### Implementation Notes
- Early validation before any mutations occur
- All constraints checked before committing
- Batch validation detects cross-insert conflicts
- Index updates atomic with validation
- Null handling respects constraint configuration
- Transaction ID passed through for MVCC
- Consider deferred constraint checking option

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-core/src/constraint/check_insert.rs` | Create | Insert constraint checking |
| `ecsdb-core/src/constraint/mod.rs` | Modify | Add check_insert module |

## Testing Requirements
- [ ] Unit tests for single constraint validation
- [ ] Unit tests for multiple constraint validation
- [ ] Unit tests for violation detection
- [ ] Unit tests for null value handling
- [ ] Unit tests for batch validation
- [ ] Unit tests for cross-batch conflict detection
- [ ] Integration tests with constraint manager
- [ ] Performance tests for bulk inserts

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added for all public types
- [ ] Code reviewed
