//! Constraint index updater for mutation operations.
//!
//! This module provides the `ConstraintIndexUpdater` type which updates
//! constraint indices when data changes through insert, update, or delete
//! operations.
//!
//! # Example
//!
//! ```ignore
//! use ecsdb_core::constraint::{ConstraintIndexUpdater, ConstraintManager, ConstraintIndexManager};
//! use std::sync::Arc;
//!
//! let updater = ConstraintIndexUpdater::new(constraint_manager, index_manager);
//!
//! // After a successful insert
//! updater.on_insert(entity_id, "User", value, txn_id)?;
//!
//! // After a successful update
//! updater.on_update(entity_id, "User", old_value, new_value, txn_id)?;
//!
//! // After a successful delete
//! updater.on_delete(entity_id, "User", value)?;
//! ```

use std::sync::Arc;

use uuid::Uuid;

use super::{ConstraintError, ConstraintIndexManager, ConstraintManager, ConstraintResult};

/// Updates constraint indices when data changes.
///
/// This type integrates with the mutation execution pipeline to keep
/// constraint indices in sync with data changes.
pub struct ConstraintIndexUpdater {
    constraint_manager: Arc<dyn ConstraintManager>,
    index_manager: Arc<ConstraintIndexManager>,
}

impl ConstraintIndexUpdater {
    /// Create a new index updater.
    pub fn new(
        constraint_manager: Arc<dyn ConstraintManager>,
        index_manager: Arc<ConstraintIndexManager>,
    ) -> Self {
        Self {
            constraint_manager,
            index_manager,
        }
    }

    /// Called after a successful insert.
    ///
    /// Extracts keys from the value and adds them to constraint indices.
    pub fn on_insert(
        &self,
        entity_id: Uuid,
        component: &str,
        value: &[u8],
        txn_id: u64,
    ) -> ConstraintResult<()> {
        let constraints = self.constraint_manager.get_constraints_for_component(component)?;

        let json_value: serde_json::Value = serde_json::from_slice(value)
            .map_err(|e| ConstraintError::DeserializationFailed(e.to_string()))?;

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            if let Some(extractor) = self.index_manager.get_extractor(constraint.id) {
                if let Ok(key) = extractor.extract(&json_value) {
                    if !key.has_null() || constraint.nulls_equal {
                        if let Some(index) = self.index_manager.get_index(constraint.id) {
                            index.insert(key, entity_id, txn_id)?;
                        }
                    }
                }
            }
        }

        Ok(())
    }

    /// Called after a successful update.
    ///
    /// Removes old keys and adds new keys to constraint indices.
    pub fn on_update(
        &self,
        entity_id: Uuid,
        component: &str,
        old_value: &[u8],
        new_value: &[u8],
        txn_id: u64,
    ) -> ConstraintResult<()> {
        let constraints = self.constraint_manager.get_constraints_for_component(component)?;

        let old_json: serde_json::Value = serde_json::from_slice(old_value)
            .map_err(|e| ConstraintError::DeserializationFailed(e.to_string()))?;
        let new_json: serde_json::Value = serde_json::from_slice(new_value)
            .map_err(|e| ConstraintError::DeserializationFailed(e.to_string()))?;

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            if let Some(extractor) = self.index_manager.get_extractor(constraint.id) {
                if let Some(index) = self.index_manager.get_index(constraint.id) {
                    if let Ok(old_key) = extractor.extract(&old_json) {
                        if !old_key.has_null() || constraint.nulls_equal {
                            index.remove(entity_id);
                        }
                    }

                    if let Ok(new_key) = extractor.extract(&new_json) {
                        if !new_key.has_null() || constraint.nulls_equal {
                            index.insert(new_key, entity_id, txn_id)?;
                        }
                    }
                }
            }
        }

        Ok(())
    }

    /// Called after a successful delete.
    ///
    /// Removes keys from constraint indices.
    pub fn on_delete(&self, entity_id: Uuid, component: &str, value: &[u8]) -> ConstraintResult<()> {
        let constraints = self.constraint_manager.get_constraints_for_component(component)?;

        let json_value: serde_json::Value = serde_json::from_slice(value)
            .map_err(|e| ConstraintError::DeserializationFailed(e.to_string()))?;

        for constraint in constraints.iter().filter(|c| c.is_active()) {
            if let Some(extractor) = self.index_manager.get_extractor(constraint.id) {
                if let Ok(key) = extractor.extract(&json_value) {
                    if !key.has_null() || constraint.nulls_equal {
                        if let Some(index) = self.index_manager.get_index(constraint.id) {
                            index.remove(entity_id);
                        }
                    }
                }
            }
        }

        Ok(())
    }

    /// Remove an entity from all indices (for bulk delete).
    ///
    /// This is more efficient when deleting an entity entirely,
    /// as it doesn't require deserializing the value.
    pub fn remove_entity(&self, entity_id: Uuid) -> usize {
        self.index_manager.remove_all(entity_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constraint::{
        ConstraintFilter, ConstraintId, ConstraintStats, ConstraintUpdates,
        CreateConstraintRequest, UniqueConstraint, ValidationResult,
    };
    use std::collections::HashMap;
    use std::sync::RwLock;

    struct MockConstraintManager {
        constraints: RwLock<HashMap<ConstraintId, UniqueConstraint>>,
    }

    impl MockConstraintManager {
        fn new() -> Self {
            Self {
                constraints: RwLock::new(HashMap::new()),
            }
        }

        fn add_constraint(&self, constraint: UniqueConstraint) {
            self.constraints
                .write()
                .unwrap()
                .insert(constraint.id, constraint);
        }
    }

    impl ConstraintManager for MockConstraintManager {
        fn create_constraint(
            &self,
            request: CreateConstraintRequest,
        ) -> ConstraintResult<UniqueConstraint> {
            let mut constraints = self.constraints.write().unwrap();
            constraints.insert(request.constraint.id, request.constraint.clone());
            Ok(request.constraint)
        }

        fn get_constraint(&self, id: ConstraintId) -> ConstraintResult<UniqueConstraint> {
            let constraints = self.constraints.read().unwrap();
            constraints
                .get(&id)
                .cloned()
                .ok_or(ConstraintError::NotFound(id))
        }

        fn get_constraint_by_name(&self, name: &str) -> ConstraintResult<Option<UniqueConstraint>> {
            let constraints = self.constraints.read().unwrap();
            Ok(constraints.values().find(|c| c.name == name).cloned())
        }

        fn list_constraints(
            &self,
            filter: ConstraintFilter,
        ) -> ConstraintResult<Vec<UniqueConstraint>> {
            let constraints = self.constraints.read().unwrap();
            Ok(constraints
                .values()
                .filter(|c| filter.matches(c))
                .cloned()
                .collect())
        }

        fn get_constraints_for_component(
            &self,
            component: &str,
        ) -> ConstraintResult<Vec<UniqueConstraint>> {
            let constraints = self.constraints.read().unwrap();
            Ok(constraints
                .values()
                .filter(|c| c.component == component)
                .cloned()
                .collect())
        }

        fn update_constraint(
            &self,
            id: ConstraintId,
            updates: ConstraintUpdates,
        ) -> ConstraintResult<UniqueConstraint> {
            let mut constraints = self.constraints.write().unwrap();
            let constraint = constraints
                .get_mut(&id)
                .ok_or(ConstraintError::NotFound(id))?;
            updates.apply(constraint);
            Ok(constraint.clone())
        }

        fn delete_constraint(&self, id: ConstraintId) -> ConstraintResult<()> {
            let mut constraints = self.constraints.write().unwrap();
            constraints
                .remove(&id)
                .ok_or(ConstraintError::NotFound(id))?;
            Ok(())
        }

        fn enable_constraint(&self, id: ConstraintId) -> ConstraintResult<()> {
            let mut constraints = self.constraints.write().unwrap();
            let constraint = constraints
                .get_mut(&id)
                .ok_or(ConstraintError::NotFound(id))?;
            constraint.enable();
            Ok(())
        }

        fn disable_constraint(&self, id: ConstraintId) -> ConstraintResult<()> {
            let mut constraints = self.constraints.write().unwrap();
            let constraint = constraints
                .get_mut(&id)
                .ok_or(ConstraintError::NotFound(id))?;
            constraint.disable();
            Ok(())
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

        fn get_stats(&self) -> ConstraintResult<ConstraintStats> {
            let constraints = self.constraints.read().unwrap();
            let mut stats = ConstraintStats::new();
            for constraint in constraints.values() {
                stats.record(constraint);
            }
            Ok(stats)
        }

        fn constraint_exists(&self, id: ConstraintId) -> bool {
            self.constraints.read().unwrap().contains_key(&id)
        }

        fn constraint_name_exists(&self, name: &str) -> bool {
            self.constraints
                .read()
                .unwrap()
                .values()
                .any(|c| c.name == name)
        }
    }

    #[test]
    fn test_updater_on_insert() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let manager = Arc::new(MockConstraintManager::new());
        manager.add_constraint(constraint.clone());

        let index_manager = Arc::new(ConstraintIndexManager::new());
        index_manager.create_index(&constraint);

        let updater = ConstraintIndexUpdater::new(manager, index_manager.clone());

        let entity_id = Uuid::new_v4();
        let value = br#"{"email": "test@example.com"}"#;

        updater.on_insert(entity_id, "User", value, 1).unwrap();

        let index = index_manager.get_index(constraint.id).unwrap();
        assert!(index.contains_entity(entity_id));
    }

    #[test]
    fn test_updater_on_update() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let manager = Arc::new(MockConstraintManager::new());
        manager.add_constraint(constraint.clone());

        let index_manager = Arc::new(ConstraintIndexManager::new());
        index_manager.create_index(&constraint);

        let updater = ConstraintIndexUpdater::new(manager, index_manager.clone());

        let entity_id = Uuid::new_v4();
        let old_value = br#"{"email": "old@example.com"}"#;
        let new_value = br#"{"email": "new@example.com"}"#;

        updater
            .on_insert(entity_id, "User", old_value, 1)
            .unwrap();

        let index = index_manager.get_index(constraint.id).unwrap();
        assert!(index.contains_entity(entity_id));

        updater
            .on_update(entity_id, "User", old_value, new_value, 2)
            .unwrap();

        assert!(index.contains_entity(entity_id));
    }

    #[test]
    fn test_updater_on_delete() {
        let constraint = UniqueConstraint::on_field("User", "email");
        let manager = Arc::new(MockConstraintManager::new());
        manager.add_constraint(constraint.clone());

        let index_manager = Arc::new(ConstraintIndexManager::new());
        index_manager.create_index(&constraint);

        let updater = ConstraintIndexUpdater::new(manager, index_manager.clone());

        let entity_id = Uuid::new_v4();
        let value = br#"{"email": "test@example.com"}"#;

        updater.on_insert(entity_id, "User", value, 1).unwrap();

        let index = index_manager.get_index(constraint.id).unwrap();
        assert!(index.contains_entity(entity_id));

        updater.on_delete(entity_id, "User", value).unwrap();

        assert!(!index.contains_entity(entity_id));
    }

    #[test]
    fn test_updater_remove_entity() {
        let c1 = UniqueConstraint::on_field("User", "email");
        let c2 = UniqueConstraint::on_field("User", "name");
        let manager = Arc::new(MockConstraintManager::new());
        manager.add_constraint(c1.clone());
        manager.add_constraint(c2.clone());

        let index_manager = Arc::new(ConstraintIndexManager::new());
        let idx1 = index_manager.create_index(&c1);
        let idx2 = index_manager.create_index(&c2);

        let updater = ConstraintIndexUpdater::new(manager, index_manager);

        let entity_id = Uuid::new_v4();
        let value = br#"{"email": "test@example.com", "name": "Alice"}"#;

        updater.on_insert(entity_id, "User", value, 1).unwrap();

        assert!(idx1.contains_entity(entity_id));
        assert!(idx2.contains_entity(entity_id));

        let removed = updater.remove_entity(entity_id);
        assert_eq!(removed, 2);
        assert!(!idx1.contains_entity(entity_id));
        assert!(!idx2.contains_entity(entity_id));
    }

    #[test]
    fn test_updater_no_constraints() {
        let manager = Arc::new(MockConstraintManager::new());
        let index_manager = Arc::new(ConstraintIndexManager::new());

        let updater = ConstraintIndexUpdater::new(manager, index_manager);

        let entity_id = Uuid::new_v4();
        let value = br#"{"email": "test@example.com"}"#;

        let result = updater.on_insert(entity_id, "User", value, 1);
        assert!(result.is_ok());
    }

    #[test]
    fn test_updater_inactive_constraint() {
        let mut constraint = UniqueConstraint::on_field("User", "email");
        constraint.disable();
        let manager = Arc::new(MockConstraintManager::new());
        manager.add_constraint(constraint.clone());

        let index_manager = Arc::new(ConstraintIndexManager::new());
        let index = index_manager.create_index(&constraint);

        let updater = ConstraintIndexUpdater::new(manager, index_manager);

        let entity_id = Uuid::new_v4();
        let value = br#"{"email": "test@example.com"}"#;

        updater.on_insert(entity_id, "User", value, 1).unwrap();

        assert!(!index.contains_entity(entity_id));
    }
}
