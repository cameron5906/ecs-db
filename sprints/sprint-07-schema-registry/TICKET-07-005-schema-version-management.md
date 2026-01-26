# TICKET-07-005: Schema Version Management

## Metadata
- **Sprint:** 07
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-07-001, TICKET-07-003
- **Blocks:** TICKET-07-006, TICKET-07-008

## Description
Implement schema version management including version numbering schemes, migration path tracking, and compatibility checking. This module ensures that schema evolution is controlled and that data can safely migrate between versions without data loss.

## Acceptance Criteria
- [ ] Semantic versioning support (major.minor.patch)
- [ ] Version compatibility rules defined
- [ ] Migration path calculation between versions
- [ ] Breaking change detection
- [ ] Version history graph maintenance
- [ ] Forward and backward compatibility checking

## Technical Details

### Data Structures
```rust
use crate::component::{ComponentSchema, SchemaVersion, SchemaError};
use std::collections::{HashMap, HashSet, BTreeMap};
use serde::{Deserialize, Serialize};

/// Compatibility level between schema versions
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompatibilityLevel {
    /// No changes, identical schemas
    Identical,
    /// Backward compatible: old data works with new schema
    BackwardCompatible,
    /// Forward compatible: new data works with old schema
    ForwardCompatible,
    /// Fully compatible: both directions work
    FullyCompatible,
    /// Breaking change: requires migration
    Breaking,
}

impl CompatibilityLevel {
    pub fn is_compatible(&self) -> bool {
        matches!(
            self,
            CompatibilityLevel::Identical
                | CompatibilityLevel::BackwardCompatible
                | CompatibilityLevel::ForwardCompatible
                | CompatibilityLevel::FullyCompatible
        )
    }

    pub fn requires_migration(&self) -> bool {
        matches!(self, CompatibilityLevel::Breaking)
    }
}

/// Result of comparing two schema versions
#[derive(Debug, Clone)]
pub struct CompatibilityReport {
    pub from_version: SchemaVersion,
    pub to_version: SchemaVersion,
    pub level: CompatibilityLevel,
    pub changes: Vec<SchemaChange>,
}

impl CompatibilityReport {
    pub fn identical(version: SchemaVersion) -> Self {
        Self {
            from_version: version.clone(),
            to_version: version,
            level: CompatibilityLevel::Identical,
            changes: Vec::new(),
        }
    }
}

/// Types of schema changes
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SchemaChange {
    /// New required field added (breaking)
    RequiredFieldAdded { path: String, field_type: String },
    /// New optional field added (backward compatible)
    OptionalFieldAdded { path: String, field_type: String },
    /// Field removed (breaking)
    FieldRemoved { path: String },
    /// Field type changed (usually breaking)
    TypeChanged { path: String, from: String, to: String },
    /// Field made required (breaking)
    FieldMadeRequired { path: String },
    /// Field made optional (backward compatible)
    FieldMadeOptional { path: String },
    /// Default value added (backward compatible)
    DefaultAdded { path: String, value: String },
    /// Default value removed (may be breaking)
    DefaultRemoved { path: String },
    /// Enum value added (backward compatible)
    EnumValueAdded { path: String, value: String },
    /// Enum value removed (breaking)
    EnumValueRemoved { path: String, value: String },
    /// Constraint added (may be breaking)
    ConstraintAdded { path: String, constraint: String },
    /// Constraint removed (backward compatible)
    ConstraintRemoved { path: String, constraint: String },
}

impl SchemaChange {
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
}

/// Version graph for a component's schema history
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionGraph {
    /// Component name
    pub component: String,
    /// All versions in order
    pub versions: Vec<SchemaVersion>,
    /// Migration edges: from -> to
    pub migrations: HashMap<SchemaVersion, SchemaVersion>,
    /// Compatibility between adjacent versions
    pub compatibility: HashMap<(SchemaVersion, SchemaVersion), CompatibilityLevel>,
}

impl VersionGraph {
    pub fn new(component: impl Into<String>) -> Self {
        Self {
            component: component.into(),
            versions: Vec::new(),
            migrations: HashMap::new(),
            compatibility: HashMap::new(),
        }
    }

    pub fn add_version(&mut self, version: SchemaVersion) {
        if !self.versions.contains(&version) {
            self.versions.push(version);
            self.versions.sort();
        }
    }

    pub fn add_migration(
        &mut self,
        from: SchemaVersion,
        to: SchemaVersion,
        compatibility: CompatibilityLevel,
    ) {
        self.migrations.insert(from.clone(), to.clone());
        self.compatibility.insert((from, to), compatibility);
    }

    pub fn latest(&self) -> Option<&SchemaVersion> {
        self.versions.last()
    }

    /// Find migration path from one version to another
    pub fn find_migration_path(
        &self,
        from: &SchemaVersion,
        to: &SchemaVersion,
    ) -> Option<Vec<SchemaVersion>> {
        if from == to {
            return Some(vec![from.clone()]);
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
}

/// Manager for schema versioning
pub struct VersionManager {
    /// Version graphs per component
    graphs: HashMap<String, VersionGraph>,
}

impl VersionManager {
    pub fn new() -> Self {
        Self {
            graphs: HashMap::new(),
        }
    }

    pub fn register_version(
        &mut self,
        schema: &ComponentSchema,
    ) -> Result<(), SchemaError> {
        let graph = self.graphs
            .entry(schema.name.clone())
            .or_insert_with(|| VersionGraph::new(&schema.name));

        graph.add_version(schema.version.clone());

        if let Some(ref from_version) = schema.migration_from {
            if !graph.versions.contains(from_version) {
                return Err(SchemaError::NotFound(format!(
                    "Migration source version {} not found",
                    from_version
                )));
            }
        }

        Ok(())
    }

    pub fn add_migration(
        &mut self,
        component: &str,
        from: SchemaVersion,
        to: SchemaVersion,
        compatibility: CompatibilityLevel,
    ) -> Result<(), SchemaError> {
        let graph = self.graphs
            .get_mut(component)
            .ok_or_else(|| SchemaError::NotFound(component.to_string()))?;

        graph.add_migration(from, to, compatibility);
        Ok(())
    }

    pub fn get_graph(&self, component: &str) -> Option<&VersionGraph> {
        self.graphs.get(component)
    }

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

    pub fn get_latest_version(&self, component: &str) -> Option<SchemaVersion> {
        self.graphs
            .get(component)
            .and_then(|g| g.latest())
            .cloned()
    }
}
```

### Interfaces/Traits
```rust
use serde_json::Value as JsonValue;

/// Trait for comparing schemas to determine compatibility
pub trait SchemaComparator {
    fn compare(
        &self,
        old_schema: &JsonValue,
        new_schema: &JsonValue,
    ) -> CompatibilityReport;
}

/// Default implementation using JSON Schema analysis
pub struct JsonSchemaComparator;

impl JsonSchemaComparator {
    pub fn new() -> Self {
        Self
    }

    fn compare_properties(
        &self,
        old_props: Option<&JsonValue>,
        new_props: Option<&JsonValue>,
        required_old: &HashSet<String>,
        required_new: &HashSet<String>,
        path: &str,
    ) -> Vec<SchemaChange> {
        let mut changes = Vec::new();

        let old_map = old_props
            .and_then(|v| v.as_object())
            .map(|m| m.iter().collect::<HashMap<_, _>>())
            .unwrap_or_default();

        let new_map = new_props
            .and_then(|v| v.as_object())
            .map(|m| m.iter().collect::<HashMap<_, _>>())
            .unwrap_or_default();

        for (name, _) in &old_map {
            if !new_map.contains_key(*name) {
                changes.push(SchemaChange::FieldRemoved {
                    path: format!("{}/{}", path, name),
                });
            }
        }

        for (name, schema) in &new_map {
            let field_path = format!("{}/{}", path, name);
            let was_required = required_old.contains(*name);
            let is_required = required_new.contains(*name);

            if !old_map.contains_key(*name) {
                let field_type = schema
                    .get("type")
                    .and_then(|t| t.as_str())
                    .unwrap_or("unknown")
                    .to_string();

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
            } else {
                if !was_required && is_required {
                    changes.push(SchemaChange::FieldMadeRequired {
                        path: field_path.clone(),
                    });
                } else if was_required && !is_required {
                    changes.push(SchemaChange::FieldMadeOptional {
                        path: field_path.clone(),
                    });
                }
            }
        }

        changes
    }
}

impl SchemaComparator for JsonSchemaComparator {
    fn compare(
        &self,
        old_schema: &JsonValue,
        new_schema: &JsonValue,
    ) -> CompatibilityReport {
        let mut changes = Vec::new();

        let required_old: HashSet<String> = old_schema
            .get("required")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();

        let required_new: HashSet<String> = new_schema
            .get("required")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();

        changes.extend(self.compare_properties(
            old_schema.get("properties"),
            new_schema.get("properties"),
            &required_old,
            &required_new,
            "",
        ));

        let level = if changes.is_empty() {
            CompatibilityLevel::Identical
        } else if changes.iter().any(|c| c.is_breaking()) {
            CompatibilityLevel::Breaking
        } else {
            CompatibilityLevel::BackwardCompatible
        };

        CompatibilityReport {
            from_version: SchemaVersion::initial(),
            to_version: SchemaVersion::initial(),
            level,
            changes,
        }
    }
}
```

### Implementation Notes
- Semantic versioning: major = breaking, minor = backward compatible, patch = fixes
- Migration paths form a directed acyclic graph
- Compatibility is determined by analyzing JSON Schema structure
- Breaking changes require explicit migration definitions
- Version graph enables finding optimal migration paths
- Consider caching compatibility results for performance

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-schema/src/versioning.rs` | Create | Version management implementation |
| `ecsdb-schema/src/lib.rs` | Modify | Export versioning module |

## Testing Requirements
- [ ] Unit tests for CompatibilityLevel logic
- [ ] Unit tests for SchemaChange classification
- [ ] Unit tests for VersionGraph operations
- [ ] Unit tests for migration path finding
- [ ] Unit tests for JsonSchemaComparator
- [ ] Tests for breaking change detection
- [ ] Tests for backward compatibility detection

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Documentation added
- [ ] Code reviewed
