//! Uniqueness constraint types.
//!
//! This module defines the core types for uniqueness constraints:
//!
//! - [`UniqueConstraint`] - The main constraint definition
//! - [`ConstraintId`] - Unique identifier for constraints
//! - [`FieldPath`] - Path to a field within a component
//! - [`UniqueFields`] - Collection of fields in a constraint
//! - [`ConstraintScope`] - Where the constraint applies
//! - [`ConstraintStatus`] - Current state of the constraint
//!
//! # Example
//!
//! ```
//! use ecsdb_core::constraint::{UniqueConstraint, UniqueConstraintBuilder, ConstraintScope};
//!
//! // Create a simple single-field constraint
//! let constraint = UniqueConstraint::on_field("User", "email");
//! assert!(constraint.is_single_field());
//! assert!(constraint.is_active());
//!
//! // Create a compound constraint with builder
//! let constraint = UniqueConstraintBuilder::new("Order")
//!     .field("customer_id")
//!     .field("order_number")
//!     .name("unique_customer_order")
//!     .global()
//!     .build()
//!     .unwrap();
//!
//! assert!(!constraint.is_single_field());
//! ```

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::ConstraintError;

/// Unique identifier for a constraint.
///
/// Uses UUIDv7 for time-ordered identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ConstraintId(pub Uuid);

impl ConstraintId {
    /// Create a new constraint ID using UUIDv7.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    /// Create a constraint ID from an existing UUID.
    pub fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    /// Get the underlying UUID.
    pub fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl Default for ConstraintId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for ConstraintId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<Uuid> for ConstraintId {
    fn from(uuid: Uuid) -> Self {
        Self(uuid)
    }
}

impl From<ConstraintId> for Uuid {
    fn from(id: ConstraintId) -> Self {
        id.0
    }
}

/// Scope of a uniqueness constraint.
///
/// Determines where the constraint is enforced.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ConstraintScope {
    /// Constraint applies globally across all entities.
    #[default]
    Global,
    /// Constraint applies within entities that have a specific component.
    WithinComponent(String),
    /// Constraint applies within a specific archetype.
    WithinArchetype(String),
}

impl std::fmt::Display for ConstraintScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConstraintScope::Global => write!(f, "global"),
            ConstraintScope::WithinComponent(c) => write!(f, "within_component:{}", c),
            ConstraintScope::WithinArchetype(a) => write!(f, "within_archetype:{}", a),
        }
    }
}

/// Status of a constraint.
///
/// Tracks the lifecycle state of a constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ConstraintStatus {
    /// Constraint is active and being enforced.
    #[default]
    Active,
    /// Constraint is disabled (not enforced).
    Disabled,
    /// Constraint is being built (during creation on existing data).
    Building,
    /// Constraint is invalid (e.g., schema changed).
    Invalid,
}

impl std::fmt::Display for ConstraintStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConstraintStatus::Active => write!(f, "active"),
            ConstraintStatus::Disabled => write!(f, "disabled"),
            ConstraintStatus::Building => write!(f, "building"),
            ConstraintStatus::Invalid => write!(f, "invalid"),
        }
    }
}

/// A field path within a component.
///
/// Supports nested field access using dot notation (e.g., "address.city").
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FieldPath {
    /// Path segments (e.g., ["address", "city"] for address.city).
    pub segments: Vec<String>,
}

impl FieldPath {
    /// Create a new field path from a dot-separated string.
    ///
    /// # Example
    ///
    /// ```
    /// use ecsdb_core::constraint::FieldPath;
    ///
    /// let path = FieldPath::new("address.city");
    /// assert_eq!(path.segments, vec!["address", "city"]);
    /// ```
    pub fn new(path: impl Into<String>) -> Self {
        let path_str = path.into();
        Self {
            segments: path_str.split('.').map(|s| s.to_string()).collect(),
        }
    }

    /// Create a field path from pre-split segments.
    pub fn from_segments(segments: Vec<String>) -> Self {
        Self { segments }
    }

    /// Check if this is a simple (non-nested) field path.
    pub fn is_simple(&self) -> bool {
        self.segments.len() == 1
    }

    /// Check if this is a nested field path.
    pub fn is_nested(&self) -> bool {
        self.segments.len() > 1
    }

    /// Get the field path as a dot-separated string.
    pub fn as_string(&self) -> String {
        self.segments.join(".")
    }

    /// Get the root field name.
    pub fn root(&self) -> Option<&str> {
        self.segments.first().map(|s| s.as_str())
    }

    /// Get the leaf field name (last segment).
    pub fn leaf(&self) -> Option<&str> {
        self.segments.last().map(|s| s.as_str())
    }

    /// Get the number of segments in the path.
    pub fn depth(&self) -> usize {
        self.segments.len()
    }

    /// Check if the path is empty.
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// Get an iterator over the path segments.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.segments.iter().map(|s| s.as_str())
    }
}

impl std::fmt::Display for FieldPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_string())
    }
}

impl From<&str> for FieldPath {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl From<String> for FieldPath {
    fn from(s: String) -> Self {
        Self::new(s)
    }
}

/// Definition of fields included in a unique constraint.
///
/// The order of fields matters for compound constraints as it determines
/// the key generation order.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UniqueFields {
    /// Ordered list of field paths.
    pub fields: Vec<FieldPath>,
}

impl UniqueFields {
    /// Create a constraint on a single field.
    pub fn single(field: impl Into<String>) -> Self {
        Self {
            fields: vec![FieldPath::new(field)],
        }
    }

    /// Create a compound constraint on multiple fields.
    pub fn compound(fields: Vec<impl Into<String>>) -> Self {
        Self {
            fields: fields.into_iter().map(FieldPath::new).collect(),
        }
    }

    /// Create from a vector of FieldPaths.
    pub fn from_paths(fields: Vec<FieldPath>) -> Self {
        Self { fields }
    }

    /// Check if this is a single-field constraint.
    pub fn is_single(&self) -> bool {
        self.fields.len() == 1
    }

    /// Check if this is a compound (multi-field) constraint.
    pub fn is_compound(&self) -> bool {
        self.fields.len() > 1
    }

    /// Get the number of fields.
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    /// Check if empty.
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Get field paths as strings for display.
    pub fn field_names(&self) -> Vec<String> {
        self.fields.iter().map(|f| f.as_string()).collect()
    }

    /// Get an iterator over the field paths.
    pub fn iter(&self) -> impl Iterator<Item = &FieldPath> {
        self.fields.iter()
    }

    /// Add a field to the constraint.
    pub fn add_field(&mut self, field: impl Into<String>) {
        self.fields.push(FieldPath::new(field));
    }
}

/// A uniqueness constraint on a component.
///
/// Ensures that no two entities have the same values for the specified
/// fields within a component.
///
/// # Example
///
/// ```
/// use ecsdb_core::constraint::UniqueConstraint;
///
/// // Create a constraint on the "email" field of the "User" component
/// let constraint = UniqueConstraint::on_field("User", "email");
///
/// assert_eq!(constraint.component, "User");
/// assert!(constraint.is_single_field());
/// assert!(constraint.is_active());
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UniqueConstraint {
    /// Unique identifier for this constraint.
    pub id: ConstraintId,
    /// Human-readable name for the constraint.
    pub name: String,
    /// Component this constraint applies to.
    pub component: String,
    /// Fields that must be unique.
    pub fields: UniqueFields,
    /// Scope of the constraint.
    pub scope: ConstraintScope,
    /// Current status.
    pub status: ConstraintStatus,
    /// When the constraint was created.
    pub created_at: DateTime<Utc>,
    /// When the constraint was last modified.
    pub modified_at: DateTime<Utc>,
    /// Optional description.
    pub description: Option<String>,
    /// Whether null values are considered equal (true) or distinct (false).
    pub nulls_equal: bool,
}

impl UniqueConstraint {
    /// Create a new unique constraint on a single field.
    ///
    /// The constraint name is auto-generated as `{component}_{field}_unique`.
    pub fn on_field(component: impl Into<String>, field: impl Into<String>) -> Self {
        let component = component.into();
        let field = field.into();
        let name = format!("{}_{}_unique", component, field.replace('.', "_"));
        let now = Utc::now();

        Self {
            id: ConstraintId::new(),
            name,
            component,
            fields: UniqueFields::single(field),
            scope: ConstraintScope::Global,
            status: ConstraintStatus::Active,
            created_at: now,
            modified_at: now,
            description: None,
            nulls_equal: false,
        }
    }

    /// Create a new compound unique constraint on multiple fields.
    ///
    /// The constraint name is auto-generated as `{component}_{field1}_{field2}_..._unique`.
    pub fn on_fields(component: impl Into<String>, fields: Vec<impl Into<String>>) -> Self {
        let component = component.into();
        let field_names: Vec<String> = fields.into_iter().map(|f| f.into()).collect();
        let name = format!(
            "{}_{}_unique",
            component,
            field_names.join("_").replace('.', "_")
        );
        let now = Utc::now();

        Self {
            id: ConstraintId::new(),
            name,
            component,
            fields: UniqueFields::compound(field_names),
            scope: ConstraintScope::Global,
            status: ConstraintStatus::Active,
            created_at: now,
            modified_at: now,
            description: None,
            nulls_equal: false,
        }
    }

    /// Set a custom name for the constraint.
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Set the constraint scope.
    pub fn with_scope(mut self, scope: ConstraintScope) -> Self {
        self.scope = scope;
        self
    }

    /// Set a description for the constraint.
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Set whether null values are considered equal.
    pub fn with_nulls_equal(mut self, nulls_equal: bool) -> Self {
        self.nulls_equal = nulls_equal;
        self
    }

    /// Set a specific constraint ID.
    pub fn with_id(mut self, id: ConstraintId) -> Self {
        self.id = id;
        self
    }

    /// Check if this is a single-field constraint.
    pub fn is_single_field(&self) -> bool {
        self.fields.is_single()
    }

    /// Check if this is a compound constraint.
    pub fn is_compound(&self) -> bool {
        self.fields.is_compound()
    }

    /// Check if the constraint is currently active.
    pub fn is_active(&self) -> bool {
        self.status == ConstraintStatus::Active
    }

    /// Check if the constraint is disabled.
    pub fn is_disabled(&self) -> bool {
        self.status == ConstraintStatus::Disabled
    }

    /// Check if the constraint is being built.
    pub fn is_building(&self) -> bool {
        self.status == ConstraintStatus::Building
    }

    /// Check if the constraint is invalid.
    pub fn is_invalid(&self) -> bool {
        self.status == ConstraintStatus::Invalid
    }

    /// Disable the constraint.
    pub fn disable(&mut self) {
        self.status = ConstraintStatus::Disabled;
        self.modified_at = Utc::now();
    }

    /// Enable the constraint.
    pub fn enable(&mut self) {
        self.status = ConstraintStatus::Active;
        self.modified_at = Utc::now();
    }

    /// Mark as building.
    pub fn mark_building(&mut self) {
        self.status = ConstraintStatus::Building;
        self.modified_at = Utc::now();
    }

    /// Mark as invalid.
    pub fn invalidate(&mut self) {
        self.status = ConstraintStatus::Invalid;
        self.modified_at = Utc::now();
    }

    /// Get the field paths as strings.
    pub fn field_names(&self) -> Vec<String> {
        self.fields.field_names()
    }

    /// Get the number of fields in the constraint.
    pub fn field_count(&self) -> usize {
        self.fields.len()
    }

    /// Serialize the constraint for storage.
    pub fn to_bytes(&self) -> Result<Vec<u8>, ConstraintError> {
        bincode::serialize(self).map_err(|e| ConstraintError::SerializationFailed(e.to_string()))
    }

    /// Deserialize a constraint from storage.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ConstraintError> {
        bincode::deserialize(bytes)
            .map_err(|e| ConstraintError::DeserializationFailed(e.to_string()))
    }
}

impl PartialEq for UniqueConstraint {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for UniqueConstraint {}

impl std::hash::Hash for UniqueConstraint {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl std::fmt::Display for UniqueConstraint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}({}.({}))",
            self.name,
            self.component,
            self.fields.field_names().join(", ")
        )
    }
}

/// Builder for creating constraints with a fluent API.
///
/// # Example
///
/// ```
/// use ecsdb_core::constraint::{UniqueConstraintBuilder, ConstraintScope};
///
/// let constraint = UniqueConstraintBuilder::new("Product")
///     .field("sku")
///     .field("variant")
///     .name("unique_product_variant")
///     .within_component("Store")
///     .description("Each product variant must have a unique SKU within a store")
///     .build()
///     .unwrap();
///
/// assert_eq!(constraint.name, "unique_product_variant");
/// assert!(!constraint.is_single_field());
/// ```
pub struct UniqueConstraintBuilder {
    component: String,
    fields: Vec<String>,
    name: Option<String>,
    scope: ConstraintScope,
    description: Option<String>,
    nulls_equal: bool,
}

impl UniqueConstraintBuilder {
    /// Create a new builder for a constraint on the given component.
    pub fn new(component: impl Into<String>) -> Self {
        Self {
            component: component.into(),
            fields: Vec::new(),
            name: None,
            scope: ConstraintScope::Global,
            description: None,
            nulls_equal: false,
        }
    }

    /// Add a field to the constraint.
    pub fn field(mut self, field: impl Into<String>) -> Self {
        self.fields.push(field.into());
        self
    }

    /// Add multiple fields to the constraint.
    pub fn fields(mut self, fields: Vec<impl Into<String>>) -> Self {
        self.fields.extend(fields.into_iter().map(|f| f.into()));
        self
    }

    /// Set the constraint name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Set the scope to global.
    pub fn global(mut self) -> Self {
        self.scope = ConstraintScope::Global;
        self
    }

    /// Set the scope to within a specific component.
    pub fn within_component(mut self, component: impl Into<String>) -> Self {
        self.scope = ConstraintScope::WithinComponent(component.into());
        self
    }

    /// Set the scope to within a specific archetype.
    pub fn within_archetype(mut self, archetype: impl Into<String>) -> Self {
        self.scope = ConstraintScope::WithinArchetype(archetype.into());
        self
    }

    /// Set a description for the constraint.
    pub fn description(mut self, desc: impl Into<String>) -> Self {
        self.description = Some(desc.into());
        self
    }

    /// Set null values to be considered equal.
    pub fn nulls_equal(mut self) -> Self {
        self.nulls_equal = true;
        self
    }

    /// Set null values to be considered distinct (default).
    pub fn nulls_distinct(mut self) -> Self {
        self.nulls_equal = false;
        self
    }

    /// Build the constraint.
    ///
    /// Returns an error if no fields were specified.
    pub fn build(self) -> Result<UniqueConstraint, ConstraintError> {
        if self.fields.is_empty() {
            return Err(ConstraintError::EmptyFields);
        }

        let mut constraint = if self.fields.len() == 1 {
            UniqueConstraint::on_field(&self.component, &self.fields[0])
        } else {
            UniqueConstraint::on_fields(&self.component, self.fields)
        };

        if let Some(name) = self.name {
            constraint = constraint.with_name(name);
        }

        constraint = constraint
            .with_scope(self.scope)
            .with_nulls_equal(self.nulls_equal);

        if let Some(desc) = self.description {
            constraint = constraint.with_description(desc);
        }

        Ok(constraint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_constraint_id_new() {
        let id1 = ConstraintId::new();
        let id2 = ConstraintId::new();
        assert_ne!(id1, id2);
    }

    #[test]
    fn test_constraint_id_from_uuid() {
        let uuid = Uuid::new_v4();
        let id = ConstraintId::from_uuid(uuid);
        assert_eq!(id.as_uuid(), uuid);
    }

    #[test]
    fn test_constraint_id_display() {
        let uuid = Uuid::nil();
        let id = ConstraintId::from_uuid(uuid);
        assert_eq!(id.to_string(), uuid.to_string());
    }

    #[test]
    fn test_constraint_id_default() {
        let id = ConstraintId::default();
        assert!(id.as_uuid().get_version() == Some(uuid::Version::SortRand));
    }

    #[test]
    fn test_constraint_id_conversions() {
        let uuid = Uuid::new_v4();
        let id: ConstraintId = uuid.into();
        let back: Uuid = id.into();
        assert_eq!(uuid, back);
    }

    #[test]
    fn test_constraint_scope_default() {
        let scope = ConstraintScope::default();
        assert_eq!(scope, ConstraintScope::Global);
    }

    #[test]
    fn test_constraint_scope_display() {
        assert_eq!(ConstraintScope::Global.to_string(), "global");
        assert_eq!(
            ConstraintScope::WithinComponent("Foo".to_string()).to_string(),
            "within_component:Foo"
        );
        assert_eq!(
            ConstraintScope::WithinArchetype("Bar".to_string()).to_string(),
            "within_archetype:Bar"
        );
    }

    #[test]
    fn test_constraint_status_default() {
        let status = ConstraintStatus::default();
        assert_eq!(status, ConstraintStatus::Active);
    }

    #[test]
    fn test_constraint_status_display() {
        assert_eq!(ConstraintStatus::Active.to_string(), "active");
        assert_eq!(ConstraintStatus::Disabled.to_string(), "disabled");
        assert_eq!(ConstraintStatus::Building.to_string(), "building");
        assert_eq!(ConstraintStatus::Invalid.to_string(), "invalid");
    }

    #[test]
    fn test_field_path_new() {
        let path = FieldPath::new("address.city");
        assert_eq!(path.segments, vec!["address", "city"]);
    }

    #[test]
    fn test_field_path_simple() {
        let path = FieldPath::new("email");
        assert!(path.is_simple());
        assert!(!path.is_nested());
        assert_eq!(path.depth(), 1);
    }

    #[test]
    fn test_field_path_nested() {
        let path = FieldPath::new("user.profile.avatar");
        assert!(!path.is_simple());
        assert!(path.is_nested());
        assert_eq!(path.depth(), 3);
    }

    #[test]
    fn test_field_path_root_leaf() {
        let path = FieldPath::new("address.city");
        assert_eq!(path.root(), Some("address"));
        assert_eq!(path.leaf(), Some("city"));
    }

    #[test]
    fn test_field_path_as_string() {
        let path = FieldPath::new("a.b.c");
        assert_eq!(path.as_string(), "a.b.c");
        assert_eq!(path.to_string(), "a.b.c");
    }

    #[test]
    fn test_field_path_from_segments() {
        let path = FieldPath::from_segments(vec!["a".to_string(), "b".to_string()]);
        assert_eq!(path.as_string(), "a.b");
    }

    #[test]
    fn test_field_path_iter() {
        let path = FieldPath::new("a.b.c");
        let segments: Vec<&str> = path.iter().collect();
        assert_eq!(segments, vec!["a", "b", "c"]);
    }

    #[test]
    fn test_field_path_from_str() {
        let path: FieldPath = "test.field".into();
        assert_eq!(path.segments, vec!["test", "field"]);
    }

    #[test]
    fn test_unique_fields_single() {
        let fields = UniqueFields::single("email");
        assert!(fields.is_single());
        assert!(!fields.is_compound());
        assert_eq!(fields.len(), 1);
    }

    #[test]
    fn test_unique_fields_compound() {
        let fields = UniqueFields::compound(vec!["first_name", "last_name"]);
        assert!(!fields.is_single());
        assert!(fields.is_compound());
        assert_eq!(fields.len(), 2);
    }

    #[test]
    fn test_unique_fields_field_names() {
        let fields = UniqueFields::compound(vec!["a.b", "c"]);
        assert_eq!(fields.field_names(), vec!["a.b", "c"]);
    }

    #[test]
    fn test_unique_fields_add_field() {
        let mut fields = UniqueFields::default();
        assert!(fields.is_empty());

        fields.add_field("email");
        assert_eq!(fields.len(), 1);

        fields.add_field("name");
        assert_eq!(fields.len(), 2);
    }

    #[test]
    fn test_unique_constraint_on_field() {
        let constraint = UniqueConstraint::on_field("User", "email");

        assert_eq!(constraint.component, "User");
        assert_eq!(constraint.name, "User_email_unique");
        assert!(constraint.is_single_field());
        assert!(constraint.is_active());
        assert_eq!(constraint.scope, ConstraintScope::Global);
        assert!(!constraint.nulls_equal);
    }

    #[test]
    fn test_unique_constraint_on_fields() {
        let constraint = UniqueConstraint::on_fields("Order", vec!["customer", "order_num"]);

        assert_eq!(constraint.component, "Order");
        assert_eq!(constraint.name, "Order_customer_order_num_unique");
        assert!(!constraint.is_single_field());
        assert!(constraint.is_compound());
    }

    #[test]
    fn test_unique_constraint_nested_field_name() {
        let constraint = UniqueConstraint::on_field("Profile", "address.zipcode");
        assert_eq!(constraint.name, "Profile_address_zipcode_unique");
    }

    #[test]
    fn test_unique_constraint_with_name() {
        let constraint = UniqueConstraint::on_field("User", "email")
            .with_name("custom_email_unique");
        assert_eq!(constraint.name, "custom_email_unique");
    }

    #[test]
    fn test_unique_constraint_with_scope() {
        let constraint = UniqueConstraint::on_field("Product", "sku")
            .with_scope(ConstraintScope::WithinComponent("Store".to_string()));
        assert_eq!(
            constraint.scope,
            ConstraintScope::WithinComponent("Store".to_string())
        );
    }

    #[test]
    fn test_unique_constraint_with_description() {
        let constraint = UniqueConstraint::on_field("User", "email")
            .with_description("Email must be unique across all users");
        assert_eq!(
            constraint.description,
            Some("Email must be unique across all users".to_string())
        );
    }

    #[test]
    fn test_unique_constraint_with_nulls_equal() {
        let constraint = UniqueConstraint::on_field("User", "email")
            .with_nulls_equal(true);
        assert!(constraint.nulls_equal);
    }

    #[test]
    fn test_unique_constraint_status_transitions() {
        let mut constraint = UniqueConstraint::on_field("User", "email");

        assert!(constraint.is_active());

        constraint.disable();
        assert!(constraint.is_disabled());
        assert!(!constraint.is_active());

        constraint.enable();
        assert!(constraint.is_active());

        constraint.mark_building();
        assert!(constraint.is_building());

        constraint.invalidate();
        assert!(constraint.is_invalid());
    }

    #[test]
    fn test_unique_constraint_field_count() {
        let single = UniqueConstraint::on_field("User", "email");
        assert_eq!(single.field_count(), 1);

        let compound = UniqueConstraint::on_fields("Order", vec!["a", "b", "c"]);
        assert_eq!(compound.field_count(), 3);
    }

    #[test]
    fn test_unique_constraint_display() {
        let constraint = UniqueConstraint::on_fields("Order", vec!["customer", "num"]);
        let display = constraint.to_string();
        assert!(display.contains("Order"));
        assert!(display.contains("customer"));
        assert!(display.contains("num"));
    }

    #[test]
    fn test_unique_constraint_equality() {
        let c1 = UniqueConstraint::on_field("User", "email");
        let c2 = c1.clone().with_name("different_name");

        // Same ID means equal
        assert_eq!(c1, c2);

        // Different IDs means not equal
        let c3 = UniqueConstraint::on_field("User", "email");
        assert_ne!(c1, c3);
    }

    #[test]
    fn test_unique_constraint_hash() {
        use std::collections::HashSet;

        let c1 = UniqueConstraint::on_field("User", "email");
        let c2 = c1.clone();

        let mut set = HashSet::new();
        set.insert(c1);
        set.insert(c2);

        // Same ID, so only one in set
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn test_unique_constraint_serialization() {
        let constraint = UniqueConstraint::on_fields("Product", vec!["sku", "variant"])
            .with_name("unique_sku_variant")
            .with_scope(ConstraintScope::WithinComponent("Store".to_string()))
            .with_description("Unique SKU per store")
            .with_nulls_equal(true);

        let bytes = constraint.to_bytes().unwrap();
        let restored = UniqueConstraint::from_bytes(&bytes).unwrap();

        assert_eq!(constraint.id, restored.id);
        assert_eq!(constraint.name, restored.name);
        assert_eq!(constraint.component, restored.component);
        assert_eq!(constraint.fields.field_names(), restored.fields.field_names());
        assert_eq!(constraint.scope, restored.scope);
        assert_eq!(constraint.status, restored.status);
        assert_eq!(constraint.description, restored.description);
        assert_eq!(constraint.nulls_equal, restored.nulls_equal);
    }

    #[test]
    fn test_builder_single_field() {
        let constraint = UniqueConstraintBuilder::new("User")
            .field("email")
            .build()
            .unwrap();

        assert_eq!(constraint.component, "User");
        assert!(constraint.is_single_field());
    }

    #[test]
    fn test_builder_multiple_fields() {
        let constraint = UniqueConstraintBuilder::new("Order")
            .field("customer_id")
            .field("order_number")
            .build()
            .unwrap();

        assert_eq!(constraint.field_count(), 2);
    }

    #[test]
    fn test_builder_with_name() {
        let constraint = UniqueConstraintBuilder::new("User")
            .field("email")
            .name("custom_unique_email")
            .build()
            .unwrap();

        assert_eq!(constraint.name, "custom_unique_email");
    }

    #[test]
    fn test_builder_global_scope() {
        let constraint = UniqueConstraintBuilder::new("User")
            .field("email")
            .global()
            .build()
            .unwrap();

        assert_eq!(constraint.scope, ConstraintScope::Global);
    }

    #[test]
    fn test_builder_within_component() {
        let constraint = UniqueConstraintBuilder::new("Product")
            .field("sku")
            .within_component("Store")
            .build()
            .unwrap();

        assert_eq!(
            constraint.scope,
            ConstraintScope::WithinComponent("Store".to_string())
        );
    }

    #[test]
    fn test_builder_within_archetype() {
        let constraint = UniqueConstraintBuilder::new("Product")
            .field("sku")
            .within_archetype("PhysicalProduct")
            .build()
            .unwrap();

        assert_eq!(
            constraint.scope,
            ConstraintScope::WithinArchetype("PhysicalProduct".to_string())
        );
    }

    #[test]
    fn test_builder_description() {
        let constraint = UniqueConstraintBuilder::new("User")
            .field("email")
            .description("Email must be unique")
            .build()
            .unwrap();

        assert_eq!(
            constraint.description,
            Some("Email must be unique".to_string())
        );
    }

    #[test]
    fn test_builder_nulls_equal() {
        let constraint = UniqueConstraintBuilder::new("User")
            .field("email")
            .nulls_equal()
            .build()
            .unwrap();

        assert!(constraint.nulls_equal);
    }

    #[test]
    fn test_builder_nulls_distinct() {
        let constraint = UniqueConstraintBuilder::new("User")
            .field("email")
            .nulls_equal()
            .nulls_distinct()
            .build()
            .unwrap();

        assert!(!constraint.nulls_equal);
    }

    #[test]
    fn test_builder_empty_fields_error() {
        let result = UniqueConstraintBuilder::new("User").build();
        assert!(matches!(result, Err(ConstraintError::EmptyFields)));
    }

    #[test]
    fn test_builder_fields_method() {
        let constraint = UniqueConstraintBuilder::new("Order")
            .fields(vec!["a", "b", "c"])
            .build()
            .unwrap();

        assert_eq!(constraint.field_count(), 3);
    }
}
