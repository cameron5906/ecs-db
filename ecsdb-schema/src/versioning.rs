//! Schema version management for controlled schema evolution.
//!
//! This module provides tools for managing schema versions, detecting changes,
//! and calculating migration paths between versions.
//!
//! # Overview
//!
//! Schema versioning follows semantic versioning:
//! - **Major**: Breaking changes (incompatible with old data)
//! - **Minor**: Backward compatible changes (old data works)
//! - **Patch**: Bug fixes in validation rules
//!
//! # Example
//!
//! ```rust
//! use ecsdb_schema::versioning::{JsonSchemaComparator, SchemaComparator, CompatibilityLevel};
//! use serde_json::json;
//!
//! let comparator = JsonSchemaComparator::new();
//!
//! let old_schema = json!({
//!     "type": "object",
//!     "properties": {
//!         "x": { "type": "number" }
//!     }
//! });
//!
//! let new_schema = json!({
//!     "type": "object",
//!     "properties": {
//!         "x": { "type": "number" },
//!         "y": { "type": "number" }
//!     }
//! });
//!
//! let report = comparator.compare(&old_schema, &new_schema);
//! assert!(report.level.is_compatible());
//! ```

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::component::{ComponentSchema, SchemaVersion};
use crate::error::SchemaError;

// ============================================================================
// CompatibilityLevel
// ============================================================================

/// Compatibility level between schema versions.
///
/// Determines how data written with one schema version can be read
/// with another version.
///
/// # Compatibility Rules
///
/// | Level | Old data → New schema | New data → Old schema |
/// |-------|----------------------|----------------------|
/// | Identical | ✓ | ✓ |
/// | BackwardCompatible | ✓ | ✗ |
/// | ForwardCompatible | ✗ | ✓ |
/// | FullyCompatible | ✓ | ✓ |
/// | Breaking | ✗ | ✗ |
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum CompatibilityLevel {
    /// No changes, identical schemas.
    #[default]
    Identical,
    /// Backward compatible: old data works with new schema.
    BackwardCompatible,
    /// Forward compatible: new data works with old schema.
    ForwardCompatible,
    /// Fully compatible: both directions work.
    FullyCompatible,
    /// Breaking change: requires migration.
    Breaking,
}

impl CompatibilityLevel {
    /// Returns true if the schemas are compatible in at least one direction.
    pub fn is_compatible(&self) -> bool {
        matches!(
            self,
            CompatibilityLevel::Identical
                | CompatibilityLevel::BackwardCompatible
                | CompatibilityLevel::ForwardCompatible
                | CompatibilityLevel::FullyCompatible
        )
    }

    /// Returns true if migration is required.
    pub fn requires_migration(&self) -> bool {
        matches!(self, CompatibilityLevel::Breaking)
    }

    /// Returns true if old data can be read with the new schema.
    pub fn is_backward_compatible(&self) -> bool {
        matches!(
            self,
            CompatibilityLevel::Identical
                | CompatibilityLevel::BackwardCompatible
                | CompatibilityLevel::FullyCompatible
        )
    }

    /// Returns true if new data can be read with the old schema.
    pub fn is_forward_compatible(&self) -> bool {
        matches!(
            self,
            CompatibilityLevel::Identical
                | CompatibilityLevel::ForwardCompatible
                | CompatibilityLevel::FullyCompatible
        )
    }
}

impl std::fmt::Display for CompatibilityLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompatibilityLevel::Identical => write!(f, "identical"),
            CompatibilityLevel::BackwardCompatible => write!(f, "backward-compatible"),
            CompatibilityLevel::ForwardCompatible => write!(f, "forward-compatible"),
            CompatibilityLevel::FullyCompatible => write!(f, "fully-compatible"),
            CompatibilityLevel::Breaking => write!(f, "breaking"),
        }
    }
}

// ============================================================================
// SchemaChange
// ============================================================================

/// Types of schema changes between versions.
///
/// Each change type indicates a specific modification to the schema
/// structure and whether it's a breaking change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SchemaChange {
    /// New required field added (breaking).
    RequiredFieldAdded {
        /// JSON path to the field.
        path: String,
        /// Type of the new field.
        field_type: String,
    },
    /// New optional field added (backward compatible).
    OptionalFieldAdded {
        /// JSON path to the field.
        path: String,
        /// Type of the new field.
        field_type: String,
    },
    /// Field removed (breaking).
    FieldRemoved {
        /// JSON path to the removed field.
        path: String,
    },
    /// Field type changed (usually breaking).
    TypeChanged {
        /// JSON path to the field.
        path: String,
        /// Original type.
        from: String,
        /// New type.
        to: String,
    },
    /// Field made required (breaking).
    FieldMadeRequired {
        /// JSON path to the field.
        path: String,
    },
    /// Field made optional (backward compatible).
    FieldMadeOptional {
        /// JSON path to the field.
        path: String,
    },
    /// Default value added (backward compatible).
    DefaultAdded {
        /// JSON path to the field.
        path: String,
        /// The default value as string.
        value: String,
    },
    /// Default value removed (may be breaking).
    DefaultRemoved {
        /// JSON path to the field.
        path: String,
    },
    /// Enum value added (backward compatible).
    EnumValueAdded {
        /// JSON path to the enum field.
        path: String,
        /// The new enum value.
        value: String,
    },
    /// Enum value removed (breaking).
    EnumValueRemoved {
        /// JSON path to the enum field.
        path: String,
        /// The removed enum value.
        value: String,
    },
    /// Constraint added (may be breaking).
    ConstraintAdded {
        /// JSON path to the field.
        path: String,
        /// Description of the constraint.
        constraint: String,
    },
    /// Constraint removed (backward compatible).
    ConstraintRemoved {
        /// JSON path to the field.
        path: String,
        /// Description of the removed constraint.
        constraint: String,
    },
}

impl SchemaChange {
    /// Returns true if this change is a breaking change.
    pub fn is_breaking(&self) -> bool {
        matches!(
            self,
            SchemaChange::RequiredFieldAdded { .. }
                | SchemaChange::FieldRemoved { .. }
                | SchemaChange::TypeChanged { .. }
                | SchemaChange::FieldMadeRequired { .. }
                | SchemaChange::EnumValueRemoved { .. }
        )
    }

    /// Returns the path affected by this change.
    pub fn path(&self) -> &str {
        match self {
            SchemaChange::RequiredFieldAdded { path, .. } => path,
            SchemaChange::OptionalFieldAdded { path, .. } => path,
            SchemaChange::FieldRemoved { path } => path,
            SchemaChange::TypeChanged { path, .. } => path,
            SchemaChange::FieldMadeRequired { path } => path,
            SchemaChange::FieldMadeOptional { path } => path,
            SchemaChange::DefaultAdded { path, .. } => path,
            SchemaChange::DefaultRemoved { path } => path,
            SchemaChange::EnumValueAdded { path, .. } => path,
            SchemaChange::EnumValueRemoved { path, .. } => path,
            SchemaChange::ConstraintAdded { path, .. } => path,
            SchemaChange::ConstraintRemoved { path, .. } => path,
        }
    }

    /// Returns a human-readable description of the change.
    pub fn description(&self) -> String {
        match self {
            SchemaChange::RequiredFieldAdded { path, field_type } => {
                format!("Added required field '{}' of type '{}'", path, field_type)
            }
            SchemaChange::OptionalFieldAdded { path, field_type } => {
                format!("Added optional field '{}' of type '{}'", path, field_type)
            }
            SchemaChange::FieldRemoved { path } => {
                format!("Removed field '{}'", path)
            }
            SchemaChange::TypeChanged { path, from, to } => {
                format!("Changed type of '{}' from '{}' to '{}'", path, from, to)
            }
            SchemaChange::FieldMadeRequired { path } => {
                format!("Made field '{}' required", path)
            }
            SchemaChange::FieldMadeOptional { path } => {
                format!("Made field '{}' optional", path)
            }
            SchemaChange::DefaultAdded { path, value } => {
                format!("Added default value '{}' to field '{}'", value, path)
            }
            SchemaChange::DefaultRemoved { path } => {
                format!("Removed default value from field '{}'", path)
            }
            SchemaChange::EnumValueAdded { path, value } => {
                format!("Added enum value '{}' to '{}'", value, path)
            }
            SchemaChange::EnumValueRemoved { path, value } => {
                format!("Removed enum value '{}' from '{}'", value, path)
            }
            SchemaChange::ConstraintAdded { path, constraint } => {
                format!("Added constraint '{}' to '{}'", constraint, path)
            }
            SchemaChange::ConstraintRemoved { path, constraint } => {
                format!("Removed constraint '{}' from '{}'", constraint, path)
            }
        }
    }
}

impl std::fmt::Display for SchemaChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.description())
    }
}

// ============================================================================
// CompatibilityReport
// ============================================================================

/// Result of comparing two schema versions.
///
/// Contains the compatibility level and a list of all detected changes.
#[derive(Debug, Clone)]
pub struct CompatibilityReport {
    /// Version being migrated from.
    pub from_version: SchemaVersion,
    /// Version being migrated to.
    pub to_version: SchemaVersion,
    /// Overall compatibility level.
    pub level: CompatibilityLevel,
    /// List of detected changes.
    pub changes: Vec<SchemaChange>,
}

impl CompatibilityReport {
    /// Creates a report for identical schemas.
    pub fn identical(version: SchemaVersion) -> Self {
        Self {
            from_version: version.clone(),
            to_version: version,
            level: CompatibilityLevel::Identical,
            changes: Vec::new(),
        }
    }

    /// Creates a new compatibility report.
    pub fn new(
        from_version: SchemaVersion,
        to_version: SchemaVersion,
        changes: Vec<SchemaChange>,
    ) -> Self {
        let level = Self::determine_level(&changes);
        Self {
            from_version,
            to_version,
            level,
            changes,
        }
    }

    /// Determines the compatibility level from changes.
    fn determine_level(changes: &[SchemaChange]) -> CompatibilityLevel {
        if changes.is_empty() {
            CompatibilityLevel::Identical
        } else if changes.iter().any(|c| c.is_breaking()) {
            CompatibilityLevel::Breaking
        } else {
            CompatibilityLevel::BackwardCompatible
        }
    }

    /// Returns all breaking changes.
    pub fn breaking_changes(&self) -> Vec<&SchemaChange> {
        self.changes.iter().filter(|c| c.is_breaking()).collect()
    }

    /// Returns all non-breaking changes.
    pub fn non_breaking_changes(&self) -> Vec<&SchemaChange> {
        self.changes.iter().filter(|c| !c.is_breaking()).collect()
    }

    /// Returns true if there are no changes.
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Formats a summary of the report.
    pub fn summary(&self) -> String {
        let breaking = self.breaking_changes().len();
        let non_breaking = self.non_breaking_changes().len();
        format!(
            "{} -> {}: {} ({} breaking, {} compatible changes)",
            self.from_version, self.to_version, self.level, breaking, non_breaking
        )
    }
}

impl std::fmt::Display for CompatibilityReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "{}", self.summary())?;
        for change in &self.changes {
            let marker = if change.is_breaking() { "!" } else { "+" };
            writeln!(f, "  [{}] {}", marker, change)?;
        }
        Ok(())
    }
}

// ============================================================================
// VersionGraph
// ============================================================================

/// Version graph for a component's schema history.
///
/// Tracks all versions of a component schema and the migration paths
/// between them. This enables finding the shortest migration path
/// from any version to any other version.
///
/// # Example
///
/// ```rust
/// use ecsdb_schema::versioning::{VersionGraph, CompatibilityLevel};
/// use ecsdb_schema::SchemaVersion;
///
/// let mut graph = VersionGraph::new("Position");
///
/// let v1 = SchemaVersion::new(1, 0, 0);
/// let v2 = SchemaVersion::new(1, 1, 0);
/// let v3 = SchemaVersion::new(2, 0, 0);
///
/// graph.add_version(v1.clone());
/// graph.add_version(v2.clone());
/// graph.add_version(v3.clone());
///
/// graph.add_migration(v1.clone(), v2.clone(), CompatibilityLevel::BackwardCompatible);
/// graph.add_migration(v2.clone(), v3.clone(), CompatibilityLevel::Breaking);
///
/// let path = graph.find_migration_path(&v1, &v3).unwrap();
/// assert_eq!(path.len(), 3); // [v1, v2, v3]
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionGraph {
    /// Component name.
    pub component: String,
    /// All versions in order.
    versions: Vec<SchemaVersion>,
    /// Migration edges: from -> to.
    migrations: HashMap<SchemaVersion, SchemaVersion>,
    /// Compatibility between adjacent versions.
    compatibility: HashMap<(SchemaVersion, SchemaVersion), CompatibilityLevel>,
}

impl VersionGraph {
    /// Creates a new version graph for a component.
    pub fn new(component: impl Into<String>) -> Self {
        Self {
            component: component.into(),
            versions: Vec::new(),
            migrations: HashMap::new(),
            compatibility: HashMap::new(),
        }
    }

    /// Adds a version to the graph.
    pub fn add_version(&mut self, version: SchemaVersion) {
        if !self.versions.contains(&version) {
            self.versions.push(version);
            self.versions.sort();
        }
    }

    /// Adds a migration edge between versions.
    pub fn add_migration(
        &mut self,
        from: SchemaVersion,
        to: SchemaVersion,
        compatibility: CompatibilityLevel,
    ) {
        self.migrations.insert(from.clone(), to.clone());
        self.compatibility.insert((from, to), compatibility);
    }

    /// Returns the latest version.
    pub fn latest(&self) -> Option<&SchemaVersion> {
        self.versions.last()
    }

    /// Returns all versions in order.
    pub fn versions(&self) -> &[SchemaVersion] {
        &self.versions
    }

    /// Returns the number of versions.
    pub fn version_count(&self) -> usize {
        self.versions.len()
    }

    /// Checks if a version exists in the graph.
    pub fn contains_version(&self, version: &SchemaVersion) -> bool {
        self.versions.contains(version)
    }

    /// Gets the compatibility level between two versions.
    pub fn get_compatibility(
        &self,
        from: &SchemaVersion,
        to: &SchemaVersion,
    ) -> Option<CompatibilityLevel> {
        self.compatibility.get(&(from.clone(), to.clone())).copied()
    }

    /// Gets the next version in the migration path from a given version.
    pub fn get_next_version(&self, from: &SchemaVersion) -> Option<&SchemaVersion> {
        self.migrations.get(from)
    }

    /// Finds the migration path from one version to another.
    ///
    /// Returns the sequence of versions to migrate through, including
    /// both the source and target versions.
    pub fn find_migration_path(
        &self,
        from: &SchemaVersion,
        to: &SchemaVersion,
    ) -> Option<Vec<SchemaVersion>> {
        if from == to {
            return Some(vec![from.clone()]);
        }

        // Check if both versions exist
        if !self.contains_version(from) || !self.contains_version(to) {
            return None;
        }

        let mut visited = HashSet::new();
        let mut path = Vec::new();

        if self.dfs_path(from, to, &mut visited, &mut path) {
            path.insert(0, from.clone());
            Some(path)
        } else {
            None
        }
    }

    /// DFS helper for finding migration path.
    fn dfs_path(
        &self,
        current: &SchemaVersion,
        target: &SchemaVersion,
        visited: &mut HashSet<SchemaVersion>,
        path: &mut Vec<SchemaVersion>,
    ) -> bool {
        if visited.contains(current) {
            return false;
        }
        visited.insert(current.clone());

        if let Some(next) = self.migrations.get(current) {
            if next == target {
                path.push(next.clone());
                return true;
            }
            if self.dfs_path(next, target, visited, path) {
                path.insert(0, next.clone());
                return true;
            }
        }

        false
    }

    /// Returns all versions that can be migrated to from a given version.
    pub fn reachable_from(&self, from: &SchemaVersion) -> Vec<SchemaVersion> {
        let mut reachable = Vec::new();
        let mut current = from.clone();

        while let Some(next) = self.migrations.get(&current) {
            reachable.push(next.clone());
            current = next.clone();
        }

        reachable
    }

    /// Checks if there's a path from one version to another.
    pub fn has_path(&self, from: &SchemaVersion, to: &SchemaVersion) -> bool {
        self.find_migration_path(from, to).is_some()
    }
}

// ============================================================================
// VersionManager
// ============================================================================

/// Manager for schema versioning across all components.
///
/// Maintains version graphs for each component and provides operations
/// for version registration, migration path calculation, and compatibility
/// checking.
#[derive(Debug, Default)]
pub struct VersionManager {
    /// Version graphs per component.
    graphs: HashMap<String, VersionGraph>,
}

impl VersionManager {
    /// Creates a new version manager.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a schema version.
    ///
    /// If the schema has a `migration_from` set, validates that the
    /// source version exists.
    pub fn register_version(&mut self, schema: &ComponentSchema) -> Result<(), SchemaError> {
        let graph = self
            .graphs
            .entry(schema.name.clone())
            .or_insert_with(|| VersionGraph::new(&schema.name));

        // Add the version
        graph.add_version(schema.version.clone());

        // Validate migration_from if set
        if let Some(ref from_version) = schema.migration_from {
            if !graph.contains_version(from_version) {
                return Err(SchemaError::NotFound(format!(
                    "Migration source version {} not found for component {}",
                    from_version, schema.name
                )));
            }
        }

        Ok(())
    }

    /// Adds a migration edge between versions.
    pub fn add_migration(
        &mut self,
        component: &str,
        from: SchemaVersion,
        to: SchemaVersion,
        compatibility: CompatibilityLevel,
    ) -> Result<(), SchemaError> {
        let graph = self
            .graphs
            .get_mut(component)
            .ok_or_else(|| SchemaError::NotFound(format!("Component {} not found", component)))?;

        if !graph.contains_version(&from) {
            return Err(SchemaError::NotFound(format!(
                "Version {} not found for component {}",
                from, component
            )));
        }

        if !graph.contains_version(&to) {
            return Err(SchemaError::NotFound(format!(
                "Version {} not found for component {}",
                to, component
            )));
        }

        graph.add_migration(from, to, compatibility);
        Ok(())
    }

    /// Gets the version graph for a component.
    pub fn get_graph(&self, component: &str) -> Option<&VersionGraph> {
        self.graphs.get(component)
    }

    /// Gets a mutable version graph for a component.
    pub fn get_graph_mut(&mut self, component: &str) -> Option<&mut VersionGraph> {
        self.graphs.get_mut(component)
    }

    /// Finds the migration path between versions.
    pub fn find_migration_path(
        &self,
        component: &str,
        from: &SchemaVersion,
        to: &SchemaVersion,
    ) -> Option<Vec<SchemaVersion>> {
        self.graphs
            .get(component)
            .and_then(|g| g.find_migration_path(from, to))
    }

    /// Gets the latest version for a component.
    pub fn get_latest_version(&self, component: &str) -> Option<SchemaVersion> {
        self.graphs.get(component).and_then(|g| g.latest()).cloned()
    }

    /// Lists all components with registered versions.
    pub fn list_components(&self) -> Vec<&str> {
        self.graphs.keys().map(|s| s.as_str()).collect()
    }

    /// Returns the number of registered components.
    pub fn component_count(&self) -> usize {
        self.graphs.len()
    }

    /// Checks if a component has any registered versions.
    pub fn has_component(&self, component: &str) -> bool {
        self.graphs.contains_key(component)
    }
}

// ============================================================================
// SchemaComparator Trait
// ============================================================================

/// Trait for comparing schemas to determine compatibility.
pub trait SchemaComparator: Send + Sync {
    /// Compares two schemas and returns a compatibility report.
    fn compare(&self, old_schema: &JsonValue, new_schema: &JsonValue) -> CompatibilityReport;

    /// Compares two ComponentSchemas.
    fn compare_schemas(
        &self,
        old: &ComponentSchema,
        new: &ComponentSchema,
    ) -> CompatibilityReport {
        let mut report = self.compare(&old.schema, &new.schema);
        report.from_version = old.version.clone();
        report.to_version = new.version.clone();
        report
    }
}

// ============================================================================
// JsonSchemaComparator
// ============================================================================

/// Default implementation of SchemaComparator using JSON Schema analysis.
///
/// Analyzes JSON Schema structure to detect changes and determine
/// compatibility levels.
#[derive(Debug, Default)]
pub struct JsonSchemaComparator;

impl JsonSchemaComparator {
    /// Creates a new JSON Schema comparator.
    pub fn new() -> Self {
        Self
    }

    /// Compares properties between schemas.
    fn compare_properties(
        &self,
        old_props: Option<&JsonValue>,
        new_props: Option<&JsonValue>,
        required_old: &HashSet<String>,
        required_new: &HashSet<String>,
        path: &str,
    ) -> Vec<SchemaChange> {
        let mut changes = Vec::new();

        let old_map: HashMap<&str, &JsonValue> = old_props
            .and_then(|v| v.as_object())
            .map(|m| m.iter().map(|(k, v)| (k.as_str(), v)).collect())
            .unwrap_or_default();

        let new_map: HashMap<&str, &JsonValue> = new_props
            .and_then(|v| v.as_object())
            .map(|m| m.iter().map(|(k, v)| (k.as_str(), v)).collect())
            .unwrap_or_default();

        // Check for removed fields
        for name in old_map.keys() {
            if !new_map.contains_key(name) {
                changes.push(SchemaChange::FieldRemoved {
                    path: Self::join_path(path, name),
                });
            }
        }

        // Check for added and changed fields
        for (name, new_field_schema) in &new_map {
            let field_path = Self::join_path(path, name);
            let was_required = required_old.contains(*name);
            let is_required = required_new.contains(*name);

            if let Some(old_field_schema) = old_map.get(name) {
                // Field exists in both - check for changes
                self.compare_field(
                    old_field_schema,
                    new_field_schema,
                    &field_path,
                    was_required,
                    is_required,
                    &mut changes,
                );
            } else {
                // New field
                let field_type = Self::get_type_name(new_field_schema);

                if is_required {
                    changes.push(SchemaChange::RequiredFieldAdded {
                        path: field_path,
                        field_type,
                    });
                } else {
                    changes.push(SchemaChange::OptionalFieldAdded {
                        path: field_path,
                        field_type,
                    });
                }
            }
        }

        changes
    }

    /// Compares a single field between schemas.
    fn compare_field(
        &self,
        old_schema: &JsonValue,
        new_schema: &JsonValue,
        path: &str,
        was_required: bool,
        is_required: bool,
        changes: &mut Vec<SchemaChange>,
    ) {
        // Check required status change
        if !was_required && is_required {
            changes.push(SchemaChange::FieldMadeRequired {
                path: path.to_string(),
            });
        } else if was_required && !is_required {
            changes.push(SchemaChange::FieldMadeOptional {
                path: path.to_string(),
            });
        }

        // Check type change
        let old_type = Self::get_type_name(old_schema);
        let new_type = Self::get_type_name(new_schema);
        if old_type != new_type {
            changes.push(SchemaChange::TypeChanged {
                path: path.to_string(),
                from: old_type,
                to: new_type,
            });
        }

        // Check enum changes
        self.compare_enum(old_schema, new_schema, path, changes);

        // Check default value changes
        self.compare_defaults(old_schema, new_schema, path, changes);

        // Recursively compare nested properties for objects
        if old_schema.get("type") == Some(&JsonValue::String("object".to_string()))
            && new_schema.get("type") == Some(&JsonValue::String("object".to_string()))
        {
            let old_required = Self::get_required_set(old_schema);
            let new_required = Self::get_required_set(new_schema);

            let nested_changes = self.compare_properties(
                old_schema.get("properties"),
                new_schema.get("properties"),
                &old_required,
                &new_required,
                path,
            );
            changes.extend(nested_changes);
        }
    }

    /// Compares enum values between schemas.
    fn compare_enum(
        &self,
        old_schema: &JsonValue,
        new_schema: &JsonValue,
        path: &str,
        changes: &mut Vec<SchemaChange>,
    ) {
        let old_enum: HashSet<String> = old_schema
            .get("enum")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();

        let new_enum: HashSet<String> = new_schema
            .get("enum")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();

        // Check for removed enum values (breaking)
        for value in old_enum.difference(&new_enum) {
            changes.push(SchemaChange::EnumValueRemoved {
                path: path.to_string(),
                value: value.clone(),
            });
        }

        // Check for added enum values (compatible)
        for value in new_enum.difference(&old_enum) {
            changes.push(SchemaChange::EnumValueAdded {
                path: path.to_string(),
                value: value.clone(),
            });
        }
    }

    /// Compares default values between schemas.
    fn compare_defaults(
        &self,
        old_schema: &JsonValue,
        new_schema: &JsonValue,
        path: &str,
        changes: &mut Vec<SchemaChange>,
    ) {
        let old_default = old_schema.get("default");
        let new_default = new_schema.get("default");

        match (old_default, new_default) {
            (None, Some(val)) => {
                changes.push(SchemaChange::DefaultAdded {
                    path: path.to_string(),
                    value: val.to_string(),
                });
            }
            (Some(_), None) => {
                changes.push(SchemaChange::DefaultRemoved {
                    path: path.to_string(),
                });
            }
            _ => {}
        }
    }

    /// Gets the type name from a JSON Schema.
    fn get_type_name(schema: &JsonValue) -> String {
        schema
            .get("type")
            .and_then(|t| t.as_str())
            .unwrap_or("unknown")
            .to_string()
    }

    /// Gets the required fields set from a schema.
    fn get_required_set(schema: &JsonValue) -> HashSet<String> {
        schema
            .get("required")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Joins path segments.
    fn join_path(base: &str, field: &str) -> String {
        if base.is_empty() {
            field.to_string()
        } else {
            format!("{}.{}", base, field)
        }
    }
}

impl SchemaComparator for JsonSchemaComparator {
    fn compare(&self, old_schema: &JsonValue, new_schema: &JsonValue) -> CompatibilityReport {
        let required_old = Self::get_required_set(old_schema);
        let required_new = Self::get_required_set(new_schema);

        let changes = self.compare_properties(
            old_schema.get("properties"),
            new_schema.get("properties"),
            &required_old,
            &required_new,
            "",
        );

        CompatibilityReport::new(
            SchemaVersion::initial(),
            SchemaVersion::initial(),
            changes,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // ==================== CompatibilityLevel Tests ====================

    #[test]
    fn test_compatibility_level_is_compatible() {
        assert!(CompatibilityLevel::Identical.is_compatible());
        assert!(CompatibilityLevel::BackwardCompatible.is_compatible());
        assert!(CompatibilityLevel::ForwardCompatible.is_compatible());
        assert!(CompatibilityLevel::FullyCompatible.is_compatible());
        assert!(!CompatibilityLevel::Breaking.is_compatible());
    }

    #[test]
    fn test_compatibility_level_requires_migration() {
        assert!(!CompatibilityLevel::Identical.requires_migration());
        assert!(!CompatibilityLevel::BackwardCompatible.requires_migration());
        assert!(CompatibilityLevel::Breaking.requires_migration());
    }

    #[test]
    fn test_compatibility_level_backward_compatible() {
        assert!(CompatibilityLevel::Identical.is_backward_compatible());
        assert!(CompatibilityLevel::BackwardCompatible.is_backward_compatible());
        assert!(!CompatibilityLevel::ForwardCompatible.is_backward_compatible());
        assert!(CompatibilityLevel::FullyCompatible.is_backward_compatible());
        assert!(!CompatibilityLevel::Breaking.is_backward_compatible());
    }

    #[test]
    fn test_compatibility_level_forward_compatible() {
        assert!(CompatibilityLevel::Identical.is_forward_compatible());
        assert!(!CompatibilityLevel::BackwardCompatible.is_forward_compatible());
        assert!(CompatibilityLevel::ForwardCompatible.is_forward_compatible());
        assert!(CompatibilityLevel::FullyCompatible.is_forward_compatible());
        assert!(!CompatibilityLevel::Breaking.is_forward_compatible());
    }

    #[test]
    fn test_compatibility_level_display() {
        assert_eq!(CompatibilityLevel::Identical.to_string(), "identical");
        assert_eq!(
            CompatibilityLevel::BackwardCompatible.to_string(),
            "backward-compatible"
        );
        assert_eq!(CompatibilityLevel::Breaking.to_string(), "breaking");
    }

    #[test]
    fn test_compatibility_level_default() {
        assert_eq!(CompatibilityLevel::default(), CompatibilityLevel::Identical);
    }

    // ==================== SchemaChange Tests ====================

    #[test]
    fn test_schema_change_is_breaking() {
        assert!(SchemaChange::RequiredFieldAdded {
            path: "x".to_string(),
            field_type: "number".to_string()
        }
        .is_breaking());

        assert!(SchemaChange::FieldRemoved {
            path: "x".to_string()
        }
        .is_breaking());

        assert!(SchemaChange::TypeChanged {
            path: "x".to_string(),
            from: "string".to_string(),
            to: "number".to_string()
        }
        .is_breaking());

        assert!(SchemaChange::FieldMadeRequired {
            path: "x".to_string()
        }
        .is_breaking());

        assert!(SchemaChange::EnumValueRemoved {
            path: "x".to_string(),
            value: "foo".to_string()
        }
        .is_breaking());
    }

    #[test]
    fn test_schema_change_is_not_breaking() {
        assert!(!SchemaChange::OptionalFieldAdded {
            path: "x".to_string(),
            field_type: "number".to_string()
        }
        .is_breaking());

        assert!(!SchemaChange::FieldMadeOptional {
            path: "x".to_string()
        }
        .is_breaking());

        assert!(!SchemaChange::DefaultAdded {
            path: "x".to_string(),
            value: "0".to_string()
        }
        .is_breaking());

        assert!(!SchemaChange::EnumValueAdded {
            path: "x".to_string(),
            value: "bar".to_string()
        }
        .is_breaking());
    }

    #[test]
    fn test_schema_change_path() {
        let change = SchemaChange::FieldRemoved {
            path: "foo.bar".to_string(),
        };
        assert_eq!(change.path(), "foo.bar");
    }

    #[test]
    fn test_schema_change_description() {
        let change = SchemaChange::RequiredFieldAdded {
            path: "name".to_string(),
            field_type: "string".to_string(),
        };
        assert!(change.description().contains("name"));
        assert!(change.description().contains("string"));
    }

    // ==================== CompatibilityReport Tests ====================

    #[test]
    fn test_compatibility_report_identical() {
        let version = SchemaVersion::new(1, 0, 0);
        let report = CompatibilityReport::identical(version.clone());

        assert_eq!(report.from_version, version);
        assert_eq!(report.to_version, version);
        assert_eq!(report.level, CompatibilityLevel::Identical);
        assert!(report.changes.is_empty());
    }

    #[test]
    fn test_compatibility_report_new_with_breaking() {
        let changes = vec![SchemaChange::FieldRemoved {
            path: "x".to_string(),
        }];

        let report = CompatibilityReport::new(
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            changes,
        );

        assert_eq!(report.level, CompatibilityLevel::Breaking);
    }

    #[test]
    fn test_compatibility_report_new_backward_compatible() {
        let changes = vec![SchemaChange::OptionalFieldAdded {
            path: "y".to_string(),
            field_type: "number".to_string(),
        }];

        let report = CompatibilityReport::new(
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(1, 1, 0),
            changes,
        );

        assert_eq!(report.level, CompatibilityLevel::BackwardCompatible);
    }

    #[test]
    fn test_compatibility_report_breaking_changes() {
        let changes = vec![
            SchemaChange::FieldRemoved {
                path: "x".to_string(),
            },
            SchemaChange::OptionalFieldAdded {
                path: "y".to_string(),
                field_type: "number".to_string(),
            },
        ];

        let report = CompatibilityReport::new(
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            changes,
        );

        assert_eq!(report.breaking_changes().len(), 1);
        assert_eq!(report.non_breaking_changes().len(), 1);
    }

    #[test]
    fn test_compatibility_report_summary() {
        let report = CompatibilityReport::new(
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            vec![SchemaChange::FieldRemoved {
                path: "x".to_string(),
            }],
        );

        let summary = report.summary();
        assert!(summary.contains("1.0.0"));
        assert!(summary.contains("2.0.0"));
        assert!(summary.contains("breaking"));
    }

    // ==================== VersionGraph Tests ====================

    #[test]
    fn test_version_graph_new() {
        let graph = VersionGraph::new("Position");
        assert_eq!(graph.component, "Position");
        assert!(graph.versions().is_empty());
    }

    #[test]
    fn test_version_graph_add_version() {
        let mut graph = VersionGraph::new("Position");
        graph.add_version(SchemaVersion::new(1, 0, 0));
        graph.add_version(SchemaVersion::new(1, 1, 0));

        assert_eq!(graph.version_count(), 2);
        assert!(graph.contains_version(&SchemaVersion::new(1, 0, 0)));
    }

    #[test]
    fn test_version_graph_add_version_dedup() {
        let mut graph = VersionGraph::new("Position");
        graph.add_version(SchemaVersion::new(1, 0, 0));
        graph.add_version(SchemaVersion::new(1, 0, 0));

        assert_eq!(graph.version_count(), 1);
    }

    #[test]
    fn test_version_graph_versions_sorted() {
        let mut graph = VersionGraph::new("Position");
        graph.add_version(SchemaVersion::new(2, 0, 0));
        graph.add_version(SchemaVersion::new(1, 0, 0));
        graph.add_version(SchemaVersion::new(1, 5, 0));

        let versions = graph.versions();
        assert_eq!(versions[0], SchemaVersion::new(1, 0, 0));
        assert_eq!(versions[1], SchemaVersion::new(1, 5, 0));
        assert_eq!(versions[2], SchemaVersion::new(2, 0, 0));
    }

    #[test]
    fn test_version_graph_latest() {
        let mut graph = VersionGraph::new("Position");
        assert!(graph.latest().is_none());

        graph.add_version(SchemaVersion::new(1, 0, 0));
        graph.add_version(SchemaVersion::new(2, 0, 0));

        assert_eq!(graph.latest(), Some(&SchemaVersion::new(2, 0, 0)));
    }

    #[test]
    fn test_version_graph_add_migration() {
        let mut graph = VersionGraph::new("Position");
        let v1 = SchemaVersion::new(1, 0, 0);
        let v2 = SchemaVersion::new(2, 0, 0);

        graph.add_version(v1.clone());
        graph.add_version(v2.clone());
        graph.add_migration(v1.clone(), v2.clone(), CompatibilityLevel::Breaking);

        assert_eq!(graph.get_next_version(&v1), Some(&v2));
        assert_eq!(
            graph.get_compatibility(&v1, &v2),
            Some(CompatibilityLevel::Breaking)
        );
    }

    #[test]
    fn test_version_graph_find_migration_path_same() {
        let mut graph = VersionGraph::new("Position");
        let v1 = SchemaVersion::new(1, 0, 0);
        graph.add_version(v1.clone());

        let path = graph.find_migration_path(&v1, &v1).unwrap();
        assert_eq!(path, vec![v1]);
    }

    #[test]
    fn test_version_graph_find_migration_path_direct() {
        let mut graph = VersionGraph::new("Position");
        let v1 = SchemaVersion::new(1, 0, 0);
        let v2 = SchemaVersion::new(2, 0, 0);

        graph.add_version(v1.clone());
        graph.add_version(v2.clone());
        graph.add_migration(v1.clone(), v2.clone(), CompatibilityLevel::Breaking);

        let path = graph.find_migration_path(&v1, &v2).unwrap();
        assert_eq!(path, vec![v1, v2]);
    }

    #[test]
    fn test_version_graph_find_migration_path_multi_hop() {
        let mut graph = VersionGraph::new("Position");
        let v1 = SchemaVersion::new(1, 0, 0);
        let v2 = SchemaVersion::new(1, 1, 0);
        let v3 = SchemaVersion::new(2, 0, 0);

        graph.add_version(v1.clone());
        graph.add_version(v2.clone());
        graph.add_version(v3.clone());
        graph.add_migration(v1.clone(), v2.clone(), CompatibilityLevel::BackwardCompatible);
        graph.add_migration(v2.clone(), v3.clone(), CompatibilityLevel::Breaking);

        let path = graph.find_migration_path(&v1, &v3).unwrap();
        assert_eq!(path, vec![v1, v2, v3]);
    }

    #[test]
    fn test_version_graph_find_migration_path_not_found() {
        let mut graph = VersionGraph::new("Position");
        let v1 = SchemaVersion::new(1, 0, 0);
        let v2 = SchemaVersion::new(2, 0, 0);

        graph.add_version(v1.clone());
        graph.add_version(v2.clone());
        // No migration edge

        let path = graph.find_migration_path(&v1, &v2);
        assert!(path.is_none());
    }

    #[test]
    fn test_version_graph_reachable_from() {
        let mut graph = VersionGraph::new("Position");
        let v1 = SchemaVersion::new(1, 0, 0);
        let v2 = SchemaVersion::new(1, 1, 0);
        let v3 = SchemaVersion::new(2, 0, 0);

        graph.add_version(v1.clone());
        graph.add_version(v2.clone());
        graph.add_version(v3.clone());
        graph.add_migration(v1.clone(), v2.clone(), CompatibilityLevel::BackwardCompatible);
        graph.add_migration(v2.clone(), v3.clone(), CompatibilityLevel::Breaking);

        let reachable = graph.reachable_from(&v1);
        assert_eq!(reachable, vec![v2, v3]);
    }

    #[test]
    fn test_version_graph_has_path() {
        let mut graph = VersionGraph::new("Position");
        let v1 = SchemaVersion::new(1, 0, 0);
        let v2 = SchemaVersion::new(2, 0, 0);

        graph.add_version(v1.clone());
        graph.add_version(v2.clone());
        graph.add_migration(v1.clone(), v2.clone(), CompatibilityLevel::Breaking);

        assert!(graph.has_path(&v1, &v2));
        assert!(!graph.has_path(&v2, &v1));
    }

    // ==================== VersionManager Tests ====================

    #[test]
    fn test_version_manager_new() {
        let manager = VersionManager::new();
        assert_eq!(manager.component_count(), 0);
    }

    #[test]
    fn test_version_manager_register_version() {
        let mut manager = VersionManager::new();
        let schema = ComponentSchema::new("Position", json!({"type": "object"}));

        manager.register_version(&schema).unwrap();

        assert!(manager.has_component("Position"));
        assert_eq!(
            manager.get_latest_version("Position"),
            Some(SchemaVersion::initial())
        );
    }

    #[test]
    fn test_version_manager_register_multiple_versions() {
        let mut manager = VersionManager::new();

        let v1_schema = ComponentSchema::new("Position", json!({"type": "object"}));
        let v2_schema = ComponentSchema::new("Position", json!({"type": "object"}))
            .with_version(SchemaVersion::new(1, 1, 0));

        manager.register_version(&v1_schema).unwrap();
        manager.register_version(&v2_schema).unwrap();

        let graph = manager.get_graph("Position").unwrap();
        assert_eq!(graph.version_count(), 2);
        assert_eq!(
            manager.get_latest_version("Position"),
            Some(SchemaVersion::new(1, 1, 0))
        );
    }

    #[test]
    fn test_version_manager_add_migration() {
        let mut manager = VersionManager::new();

        let v1 = SchemaVersion::new(1, 0, 0);
        let v2 = SchemaVersion::new(2, 0, 0);

        let v1_schema = ComponentSchema::new("Position", json!({"type": "object"}));
        let v2_schema =
            ComponentSchema::new("Position", json!({"type": "object"})).with_version(v2.clone());

        manager.register_version(&v1_schema).unwrap();
        manager.register_version(&v2_schema).unwrap();
        manager
            .add_migration("Position", v1.clone(), v2.clone(), CompatibilityLevel::Breaking)
            .unwrap();

        let path = manager.find_migration_path("Position", &v1, &v2).unwrap();
        assert_eq!(path, vec![v1, v2]);
    }

    #[test]
    fn test_version_manager_add_migration_not_found() {
        let mut manager = VersionManager::new();

        let result = manager.add_migration(
            "Unknown",
            SchemaVersion::new(1, 0, 0),
            SchemaVersion::new(2, 0, 0),
            CompatibilityLevel::Breaking,
        );

        assert!(result.is_err());
    }

    #[test]
    fn test_version_manager_list_components() {
        let mut manager = VersionManager::new();

        manager
            .register_version(&ComponentSchema::new("Position", json!({"type": "object"})))
            .unwrap();
        manager
            .register_version(&ComponentSchema::new("Velocity", json!({"type": "object"})))
            .unwrap();

        let components = manager.list_components();
        assert_eq!(components.len(), 2);
        assert!(components.contains(&"Position"));
        assert!(components.contains(&"Velocity"));
    }

    // ==================== JsonSchemaComparator Tests ====================

    #[test]
    fn test_comparator_identical_schemas() {
        let comparator = JsonSchemaComparator::new();

        let schema = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" }
            }
        });

        let report = comparator.compare(&schema, &schema);
        assert_eq!(report.level, CompatibilityLevel::Identical);
        assert!(report.changes.is_empty());
    }

    #[test]
    fn test_comparator_optional_field_added() {
        let comparator = JsonSchemaComparator::new();

        let old = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" }
            }
        });

        let new = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" },
                "y": { "type": "number" }
            }
        });

        let report = comparator.compare(&old, &new);
        assert_eq!(report.level, CompatibilityLevel::BackwardCompatible);
        assert_eq!(report.changes.len(), 1);
        assert!(matches!(
            &report.changes[0],
            SchemaChange::OptionalFieldAdded { path, .. } if path == "y"
        ));
    }

    #[test]
    fn test_comparator_required_field_added() {
        let comparator = JsonSchemaComparator::new();

        let old = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" }
            }
        });

        let new = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" },
                "y": { "type": "number" }
            },
            "required": ["y"]
        });

        let report = comparator.compare(&old, &new);
        assert_eq!(report.level, CompatibilityLevel::Breaking);
        assert!(report.changes.iter().any(|c| matches!(
            c,
            SchemaChange::RequiredFieldAdded { path, .. } if path == "y"
        )));
    }

    #[test]
    fn test_comparator_field_removed() {
        let comparator = JsonSchemaComparator::new();

        let old = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" },
                "y": { "type": "number" }
            }
        });

        let new = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" }
            }
        });

        let report = comparator.compare(&old, &new);
        assert_eq!(report.level, CompatibilityLevel::Breaking);
        assert!(report.changes.iter().any(|c| matches!(
            c,
            SchemaChange::FieldRemoved { path } if path == "y"
        )));
    }

    #[test]
    fn test_comparator_field_made_required() {
        let comparator = JsonSchemaComparator::new();

        let old = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" }
            }
        });

        let new = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" }
            },
            "required": ["x"]
        });

        let report = comparator.compare(&old, &new);
        assert_eq!(report.level, CompatibilityLevel::Breaking);
        assert!(report.changes.iter().any(|c| matches!(
            c,
            SchemaChange::FieldMadeRequired { path } if path == "x"
        )));
    }

    #[test]
    fn test_comparator_field_made_optional() {
        let comparator = JsonSchemaComparator::new();

        let old = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" }
            },
            "required": ["x"]
        });

        let new = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" }
            }
        });

        let report = comparator.compare(&old, &new);
        assert_eq!(report.level, CompatibilityLevel::BackwardCompatible);
        assert!(report.changes.iter().any(|c| matches!(
            c,
            SchemaChange::FieldMadeOptional { path } if path == "x"
        )));
    }

    #[test]
    fn test_comparator_type_changed() {
        let comparator = JsonSchemaComparator::new();

        let old = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" }
            }
        });

        let new = json!({
            "type": "object",
            "properties": {
                "x": { "type": "string" }
            }
        });

        let report = comparator.compare(&old, &new);
        assert_eq!(report.level, CompatibilityLevel::Breaking);
        assert!(report.changes.iter().any(|c| matches!(
            c,
            SchemaChange::TypeChanged { path, from, to }
            if path == "x" && from == "number" && to == "string"
        )));
    }

    #[test]
    fn test_comparator_enum_value_added() {
        let comparator = JsonSchemaComparator::new();

        let old = json!({
            "type": "object",
            "properties": {
                "status": { "type": "string", "enum": ["active", "inactive"] }
            }
        });

        let new = json!({
            "type": "object",
            "properties": {
                "status": { "type": "string", "enum": ["active", "inactive", "pending"] }
            }
        });

        let report = comparator.compare(&old, &new);
        assert_eq!(report.level, CompatibilityLevel::BackwardCompatible);
        assert!(report.changes.iter().any(|c| matches!(
            c,
            SchemaChange::EnumValueAdded { value, .. } if value == "pending"
        )));
    }

    #[test]
    fn test_comparator_enum_value_removed() {
        let comparator = JsonSchemaComparator::new();

        let old = json!({
            "type": "object",
            "properties": {
                "status": { "type": "string", "enum": ["active", "inactive", "pending"] }
            }
        });

        let new = json!({
            "type": "object",
            "properties": {
                "status": { "type": "string", "enum": ["active", "inactive"] }
            }
        });

        let report = comparator.compare(&old, &new);
        assert_eq!(report.level, CompatibilityLevel::Breaking);
        assert!(report.changes.iter().any(|c| matches!(
            c,
            SchemaChange::EnumValueRemoved { value, .. } if value == "pending"
        )));
    }

    #[test]
    fn test_comparator_default_added() {
        let comparator = JsonSchemaComparator::new();

        let old = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number" }
            }
        });

        let new = json!({
            "type": "object",
            "properties": {
                "x": { "type": "number", "default": 0 }
            }
        });

        let report = comparator.compare(&old, &new);
        assert!(report.changes.iter().any(|c| matches!(
            c,
            SchemaChange::DefaultAdded { path, .. } if path == "x"
        )));
    }

    #[test]
    fn test_comparator_compare_schemas() {
        let comparator = JsonSchemaComparator::new();

        let old = ComponentSchema::new(
            "Position",
            json!({
                "type": "object",
                "properties": {
                    "x": { "type": "number" }
                }
            }),
        );

        let new = ComponentSchema::new(
            "Position",
            json!({
                "type": "object",
                "properties": {
                    "x": { "type": "number" },
                    "y": { "type": "number" }
                }
            }),
        )
        .with_version(SchemaVersion::new(1, 1, 0));

        let report = comparator.compare_schemas(&old, &new);
        assert_eq!(report.from_version, SchemaVersion::new(1, 0, 0));
        assert_eq!(report.to_version, SchemaVersion::new(1, 1, 0));
        assert_eq!(report.level, CompatibilityLevel::BackwardCompatible);
    }

    #[test]
    fn test_comparator_nested_properties() {
        let comparator = JsonSchemaComparator::new();

        let old = json!({
            "type": "object",
            "properties": {
                "position": {
                    "type": "object",
                    "properties": {
                        "x": { "type": "number" }
                    }
                }
            }
        });

        let new = json!({
            "type": "object",
            "properties": {
                "position": {
                    "type": "object",
                    "properties": {
                        "x": { "type": "number" },
                        "y": { "type": "number" }
                    }
                }
            }
        });

        let report = comparator.compare(&old, &new);
        assert_eq!(report.level, CompatibilityLevel::BackwardCompatible);
        assert!(report.changes.iter().any(|c| matches!(
            c,
            SchemaChange::OptionalFieldAdded { path, .. } if path == "position.y"
        )));
    }
}
