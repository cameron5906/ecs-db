//! Uniqueness constraints for ECSdb.
//!
//! This module provides types for defining and managing uniqueness constraints
//! on component fields. Constraints ensure that no two entities can have the
//! same values for specified fields.
//!
//! # Overview
//!
//! A uniqueness constraint is defined on one or more fields within a component.
//! When enforced, it prevents duplicate values from being stored.
//!
//! ## Single-Field Constraints
//!
//! The simplest constraint ensures a single field is unique:
//!
//! ```
//! use ecsdb_core::constraint::UniqueConstraint;
//!
//! // Ensure email is unique across all User entities
//! let constraint = UniqueConstraint::on_field("User", "email");
//! ```
//!
//! ## Compound Constraints
//!
//! Compound constraints ensure uniqueness across multiple fields:
//!
//! ```
//! use ecsdb_core::constraint::UniqueConstraint;
//!
//! // Ensure (customer_id, order_number) is unique
//! let constraint = UniqueConstraint::on_fields("Order", vec!["customer_id", "order_number"]);
//! ```
//!
//! ## Builder Pattern
//!
//! For complex constraints, use the builder:
//!
//! ```
//! use ecsdb_core::constraint::{UniqueConstraintBuilder, ConstraintScope};
//!
//! let constraint = UniqueConstraintBuilder::new("Product")
//!     .field("sku")
//!     .field("variant")
//!     .name("unique_product_variant")
//!     .within_component("Store")
//!     .description("Each product variant must have a unique SKU within a store")
//!     .build()
//!     .unwrap();
//! ```
//!
//! ## Constraint Scope
//!
//! Constraints can be scoped:
//!
//! - `Global` - Applies to all entities (default)
//! - `WithinComponent` - Applies only to entities with a specific component
//! - `WithinArchetype` - Applies only to entities matching an archetype pattern
//!
//! ## Nested Fields
//!
//! Field paths support dot notation for nested fields:
//!
//! ```
//! use ecsdb_core::constraint::UniqueConstraint;
//!
//! // Constraint on a nested field
//! let constraint = UniqueConstraint::on_field("Profile", "address.zipcode");
//! ```

mod check_insert;
mod check_update;
mod enforce;
mod error;
mod extract;
mod index;
mod manager;
mod manager_impl;
mod transaction;
mod types;
mod updater;
mod validate;

pub use check_insert::{
    BatchInsertError, BatchInsertValidator, BatchValidationResult, EntityValidationResult,
    InsertConstraintChecker, InsertRequest, InsertValidation,
};
pub use check_update::{
    BatchUpdateError, BatchUpdateValidator, KeyChange, UpdateConstraintChecker, UpdateRequest,
    UpdateValidation,
};
pub use error::{
    ConstraintError, ConstraintErrorCode, ConstraintOpResult, ConstraintOperationError,
    ConstraintResult, ErrorContext, ViolationDetails,
};
pub use extract::{
    key_utils, BatchKeyExtractor, ExtractedKey, KeyExtractor, NullHandling, TypeTag,
};
pub use index::{
    ConstraintIndex, ConstraintIndexManager, IndexEntry, IndexPersistence, IndexStats,
};
pub use manager::{
    ConstraintFilter, ConstraintManager, ConstraintManagerExt, ConstraintObserver,
    ConstraintStats, ConstraintUpdates, ConstraintViolation, CreateConstraintRequest,
    NoOpConstraintObserver, ValidationResult,
};
pub use manager_impl::{ConstraintManagerConfig, ConstraintMetrics, DefaultConstraintManager};
pub use enforce::{ConstraintEnforcer, ConstraintEnforcementError, PendingConstraintCheck};
pub use updater::ConstraintIndexUpdater;
pub use types::{
    ConstraintId, ConstraintScope, ConstraintStatus, FieldPath, UniqueConstraint,
    UniqueConstraintBuilder, UniqueFields,
};
pub use transaction::{
    ConstraintTxnContext, IndexOperation, TransactionalConstraintManager, TxnConstraintChecker,
    TxnId, TxnState,
};
pub use validate::{
    ConstraintCreationValidator, ConstraintLookup, ConstraintValidationOptions,
    ConstraintValidationReport, DataScanner, DataViolation, FieldValidationResult,
    SchemaValidator, ValidationMode,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_module_exports() {
        // Verify all types are accessible
        let _id = ConstraintId::new();
        let _scope = ConstraintScope::Global;
        let _status = ConstraintStatus::Active;
        let _path = FieldPath::new("test");
        let _fields = UniqueFields::single("email");
        let _constraint = UniqueConstraint::on_field("User", "email");
        let _builder = UniqueConstraintBuilder::new("Test");
        let _err: ConstraintError = ConstraintError::EmptyFields;

        // Manager types
        let _filter = ConstraintFilter::new();
        let _stats = ConstraintStats::new();
        let _request = CreateConstraintRequest::new(UniqueConstraint::on_field("Test", "f"));
        let _result = ValidationResult::success();
        let _updates = ConstraintUpdates::new();
        let _observer = NoOpConstraintObserver;

        // Extract types
        let _key = ExtractedKey::empty();
        let _null_handling = NullHandling::NullsDistinct;
        let _tag = TypeTag::String;
        let constraint = UniqueConstraint::on_field("User", "email");
        let _extractor = KeyExtractor::new(&constraint);
        let _batch = BatchKeyExtractor::new(KeyExtractor::new(&constraint));
        let _util_key = key_utils::null_key();

        // Index types
        let _index = ConstraintIndex::new(ConstraintId::new());
        let _index_manager = ConstraintIndexManager::new();
        let _index_stats = IndexStats::new();
        let _entry = IndexEntry::new(uuid::Uuid::new_v4(), 1);

        // Check insert types
        let _insert_request = InsertRequest::new(uuid::Uuid::new_v4(), "Test", vec![1, 2], 1);
        let _insert_validation = InsertValidation::success(std::collections::HashMap::new());
        let _batch_result = BatchValidationResult {
            results: Vec::new(),
        };

        // Check update types
        let _update_request =
            UpdateRequest::new(uuid::Uuid::new_v4(), "Test", None, vec![1, 2], 1);
        let _update_validation = UpdateValidation::success(Vec::new());
        let _key_change = KeyChange::unchanged(ConstraintId::new(), ExtractedKey::empty());

        // Validation types
        let _mode = ValidationMode::Full;
        let _options = ConstraintValidationOptions::default();
        let _field_result = FieldValidationResult::valid(FieldPath::new("email"), "string".to_string());
        let _data_violation = DataViolation::new(vec![uuid::Uuid::new_v4()], vec![1, 2, 3]);
        let _report = ConstraintValidationReport::new("test".to_string());

        // Error types (TICKET-14-009)
        let _error_code = ConstraintErrorCode::UniqueViolation;
        let _violation_details = ViolationDetails::new(
            ConstraintId::new(),
            "test".to_string(),
            "User".to_string(),
            vec!["email".to_string()],
            uuid::Uuid::new_v4(),
        );
        let _error_context = ErrorContext::new();
        let _op_error = ConstraintOperationError::already_exists("test");
        let _op_result: ConstraintOpResult<()> = Ok(());

        // Transaction types (TICKET-14-010)
        let _txn_id = TxnId::new(1);
        let _txn_state = TxnState::Active;
        let _txn_manager = TransactionalConstraintManager::new();
        let _txn_ctx = ConstraintTxnContext::new(TxnId::new(1), 100, 200);
        let _index_op = IndexOperation::Insert {
            constraint_id: ConstraintId::new(),
            key: ExtractedKey::empty(),
            entity_id: uuid::Uuid::new_v4(),
        };

        // Manager implementation types (TICKET-14-011)
        let _config = ConstraintManagerConfig::default();
        let _metrics = ConstraintMetrics::new();
        let _manager = DefaultConstraintManager::default();
    }
}
