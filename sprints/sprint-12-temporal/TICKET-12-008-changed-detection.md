# TICKET-12-008: $changed Detection

## Metadata
- **Sprint:** 12
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-12-005, TICKET-12-007
- **Blocks:** TICKET-12-010

## Description
Implement the `$changed` temporal query operator that detects which properties of an entity changed within a specified time range. This enables precise change auditing, showing exactly what fields were modified, added, or removed.

## Acceptance Criteria
- [ ] Detect changed properties within time range
- [ ] Distinguish between added, modified, and removed properties
- [ ] Support nested property path tracking
- [ ] Filter by specific property paths
- [ ] Include before/after values
- [ ] Integration with query executor

## Technical Details

### Changed Query Structure
```rust
// ecsdb-temporal/src/query/changed.rs

use crate::checkpoint::{Checkpoint, EntitySnapshot};
use crate::delta::{Delta, EntityDelta, MergePatch};
use crate::error::{TemporalError, TemporalResult};
use crate::storage::CheckpointStorage;
use crate::{Timestamp, TimeRange};
use serde_json::Value as JsonValue;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct ChangedQuery {
    pub time_range: TimeRange,
    pub entity_ids: Vec<Uuid>,
    pub component_filter: Option<Vec<String>>,
    pub property_filter: Option<Vec<String>>,
    pub include_values: bool,
    pub change_types: ChangeTypeFilter,
}

#[derive(Debug, Clone, Default)]
pub struct ChangeTypeFilter {
    pub additions: bool,
    pub modifications: bool,
    pub deletions: bool,
}

impl ChangeTypeFilter {
    pub fn all() -> Self {
        Self {
            additions: true,
            modifications: true,
            deletions: true,
        }
    }

    pub fn modifications_only() -> Self {
        Self {
            additions: false,
            modifications: true,
            deletions: false,
        }
    }
}

impl ChangedQuery {
    pub fn new(start: Timestamp, end: Timestamp, entity_ids: Vec<Uuid>) -> TemporalResult<Self> {
        let time_range = TimeRange::new(start, end)?;
        Ok(Self {
            time_range,
            entity_ids,
            component_filter: None,
            property_filter: None,
            include_values: true,
            change_types: ChangeTypeFilter::all(),
        })
    }

    pub fn with_components(mut self, components: Vec<String>) -> Self {
        self.component_filter = Some(components);
        self
    }

    pub fn with_properties(mut self, properties: Vec<String>) -> Self {
        self.property_filter = Some(properties);
        self
    }

    pub fn without_values(mut self) -> Self {
        self.include_values = false;
        self
    }

    pub fn change_types(mut self, filter: ChangeTypeFilter) -> Self {
        self.change_types = filter;
        self
    }
}
```

### Change Detection Results
```rust
// ecsdb-temporal/src/query/changed.rs (continued)

#[derive(Debug, Clone)]
pub struct ChangedResult {
    pub entity_id: Uuid,
    pub changes: Vec<PropertyChange>,
    pub summary: ChangeSummary,
}

#[derive(Debug, Clone)]
pub struct PropertyChange {
    pub component: String,
    pub property_path: String,
    pub change_type: ChangeType,
    pub timestamp: Timestamp,
    pub old_value: Option<JsonValue>,
    pub new_value: Option<JsonValue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeType {
    Added,
    Modified,
    Removed,
}

#[derive(Debug, Clone, Default)]
pub struct ChangeSummary {
    pub total_changes: usize,
    pub additions: usize,
    pub modifications: usize,
    pub deletions: usize,
    pub affected_components: HashSet<String>,
    pub first_change: Option<Timestamp>,
    pub last_change: Option<Timestamp>,
}

impl PropertyChange {
    pub fn full_path(&self) -> String {
        format!("{}.{}", self.component, self.property_path)
    }

    pub fn is_addition(&self) -> bool {
        self.change_type == ChangeType::Added
    }

    pub fn is_modification(&self) -> bool {
        self.change_type == ChangeType::Modified
    }

    pub fn is_removal(&self) -> bool {
        self.change_type == ChangeType::Removed
    }
}
```

### Changed Executor
```rust
// ecsdb-temporal/src/query/changed.rs (continued)

pub struct ChangedExecutor {
    storage: Arc<CheckpointStorage>,
}

impl ChangedExecutor {
    pub fn new(storage: Arc<CheckpointStorage>) -> Self {
        Self { storage }
    }

    pub fn execute(&self, query: &ChangedQuery) -> TemporalResult<Vec<ChangedResult>> {
        let mut results = Vec::with_capacity(query.entity_ids.len());

        for entity_id in &query.entity_ids {
            let result = self.execute_single(*entity_id, query)?;
            if !result.changes.is_empty() {
                results.push(result);
            }
        }

        Ok(results)
    }

    pub fn execute_single(
        &self,
        entity_id: Uuid,
        query: &ChangedQuery,
    ) -> TemporalResult<ChangedResult> {
        let checkpoints = self.storage.get_range(entity_id, query.time_range)?;

        if checkpoints.is_empty() {
            return Ok(ChangedResult {
                entity_id,
                changes: Vec::new(),
                summary: ChangeSummary::default(),
            });
        }

        let mut all_changes = Vec::new();

        for i in 1..checkpoints.len() {
            let prev = &checkpoints[i - 1];
            let curr = &checkpoints[i];

            let changes = self.detect_changes(
                prev,
                curr,
                &query.component_filter,
                &query.property_filter,
                query.include_values,
            );

            for mut change in changes {
                if self.matches_change_type(&change.change_type, &query.change_types) {
                    change.timestamp = curr.timestamp;
                    all_changes.push(change);
                }
            }
        }

        let summary = self.compute_summary(&all_changes);

        Ok(ChangedResult {
            entity_id,
            changes: all_changes,
            summary,
        })
    }

    fn detect_changes(
        &self,
        prev: &Checkpoint,
        curr: &Checkpoint,
        component_filter: &Option<Vec<String>>,
        property_filter: &Option<Vec<String>>,
        include_values: bool,
    ) -> Vec<PropertyChange> {
        let mut changes = Vec::new();

        let prev_components = &prev.state_snapshot.components;
        let curr_components = &curr.state_snapshot.components;

        for (comp_name, curr_value) in curr_components {
            if let Some(ref filter) = component_filter {
                if !filter.contains(comp_name) {
                    continue;
                }
            }

            match prev_components.get(comp_name) {
                None => {
                    changes.push(PropertyChange {
                        component: comp_name.clone(),
                        property_path: "*".to_string(),
                        change_type: ChangeType::Added,
                        timestamp: Timestamp::default(),
                        old_value: None,
                        new_value: if include_values { Some(curr_value.clone()) } else { None },
                    });
                }
                Some(prev_value) if prev_value != curr_value => {
                    let prop_changes = self.detect_property_changes(
                        comp_name,
                        prev_value,
                        curr_value,
                        "",
                        property_filter,
                        include_values,
                    );
                    changes.extend(prop_changes);
                }
                _ => {}
            }
        }

        for comp_name in prev_components.keys() {
            if !curr_components.contains_key(comp_name) {
                if let Some(ref filter) = component_filter {
                    if !filter.contains(comp_name) {
                        continue;
                    }
                }

                changes.push(PropertyChange {
                    component: comp_name.clone(),
                    property_path: "*".to_string(),
                    change_type: ChangeType::Removed,
                    timestamp: Timestamp::default(),
                    old_value: if include_values {
                        prev_components.get(comp_name).cloned()
                    } else {
                        None
                    },
                    new_value: None,
                });
            }
        }

        changes
    }

    fn detect_property_changes(
        &self,
        component: &str,
        prev: &JsonValue,
        curr: &JsonValue,
        path_prefix: &str,
        property_filter: &Option<Vec<String>>,
        include_values: bool,
    ) -> Vec<PropertyChange> {
        let mut changes = Vec::new();

        match (prev, curr) {
            (JsonValue::Object(prev_map), JsonValue::Object(curr_map)) => {
                for (key, curr_val) in curr_map {
                    let path = if path_prefix.is_empty() {
                        key.clone()
                    } else {
                        format!("{}.{}", path_prefix, key)
                    };

                    if let Some(ref filter) = property_filter {
                        if !filter.iter().any(|f| path.starts_with(f) || f.starts_with(&path)) {
                            continue;
                        }
                    }

                    match prev_map.get(key) {
                        None => {
                            changes.push(PropertyChange {
                                component: component.to_string(),
                                property_path: path,
                                change_type: ChangeType::Added,
                                timestamp: Timestamp::default(),
                                old_value: None,
                                new_value: if include_values { Some(curr_val.clone()) } else { None },
                            });
                        }
                        Some(prev_val) if prev_val != curr_val => {
                            if prev_val.is_object() && curr_val.is_object() {
                                changes.extend(self.detect_property_changes(
                                    component,
                                    prev_val,
                                    curr_val,
                                    &path,
                                    property_filter,
                                    include_values,
                                ));
                            } else {
                                changes.push(PropertyChange {
                                    component: component.to_string(),
                                    property_path: path,
                                    change_type: ChangeType::Modified,
                                    timestamp: Timestamp::default(),
                                    old_value: if include_values { Some(prev_val.clone()) } else { None },
                                    new_value: if include_values { Some(curr_val.clone()) } else { None },
                                });
                            }
                        }
                        _ => {}
                    }
                }

                for (key, prev_val) in prev_map {
                    if !curr_map.contains_key(key) {
                        let path = if path_prefix.is_empty() {
                            key.clone()
                        } else {
                            format!("{}.{}", path_prefix, key)
                        };

                        if let Some(ref filter) = property_filter {
                            if !filter.iter().any(|f| path.starts_with(f)) {
                                continue;
                            }
                        }

                        changes.push(PropertyChange {
                            component: component.to_string(),
                            property_path: path,
                            change_type: ChangeType::Removed,
                            timestamp: Timestamp::default(),
                            old_value: if include_values { Some(prev_val.clone()) } else { None },
                            new_value: None,
                        });
                    }
                }
            }
            _ => {
                let path = if path_prefix.is_empty() {
                    "*".to_string()
                } else {
                    path_prefix.to_string()
                };

                changes.push(PropertyChange {
                    component: component.to_string(),
                    property_path: path,
                    change_type: ChangeType::Modified,
                    timestamp: Timestamp::default(),
                    old_value: if include_values { Some(prev.clone()) } else { None },
                    new_value: if include_values { Some(curr.clone()) } else { None },
                });
            }
        }

        changes
    }

    fn matches_change_type(&self, change_type: &ChangeType, filter: &ChangeTypeFilter) -> bool {
        match change_type {
            ChangeType::Added => filter.additions,
            ChangeType::Modified => filter.modifications,
            ChangeType::Removed => filter.deletions,
        }
    }

    fn compute_summary(&self, changes: &[PropertyChange]) -> ChangeSummary {
        let mut summary = ChangeSummary::default();
        summary.total_changes = changes.len();

        for change in changes {
            match change.change_type {
                ChangeType::Added => summary.additions += 1,
                ChangeType::Modified => summary.modifications += 1,
                ChangeType::Removed => summary.deletions += 1,
            }

            summary.affected_components.insert(change.component.clone());

            match summary.first_change {
                None => summary.first_change = Some(change.timestamp),
                Some(first) if change.timestamp.is_before(first) => {
                    summary.first_change = Some(change.timestamp);
                }
                _ => {}
            }

            match summary.last_change {
                None => summary.last_change = Some(change.timestamp),
                Some(last) if change.timestamp.is_after(last) => {
                    summary.last_change = Some(change.timestamp);
                }
                _ => {}
            }
        }

        summary
    }
}
```

### Query Builder
```rust
// ecsdb-temporal/src/query/changed.rs (continued)

pub struct ChangedQueryBuilder {
    start: Timestamp,
    end: Timestamp,
    entity_ids: Vec<Uuid>,
    components: Vec<String>,
    properties: Vec<String>,
    include_values: bool,
    change_types: ChangeTypeFilter,
}

impl ChangedQueryBuilder {
    pub fn new(start: Timestamp, end: Timestamp) -> Self {
        Self {
            start,
            end,
            entity_ids: Vec::new(),
            components: Vec::new(),
            properties: Vec::new(),
            include_values: true,
            change_types: ChangeTypeFilter::all(),
        }
    }

    pub fn entity(mut self, id: Uuid) -> Self {
        self.entity_ids.push(id);
        self
    }

    pub fn component(mut self, name: impl Into<String>) -> Self {
        self.components.push(name.into());
        self
    }

    pub fn property(mut self, path: impl Into<String>) -> Self {
        self.properties.push(path.into());
        self
    }

    pub fn without_values(mut self) -> Self {
        self.include_values = false;
        self
    }

    pub fn only_modifications(mut self) -> Self {
        self.change_types = ChangeTypeFilter::modifications_only();
        self
    }

    pub fn only_additions(mut self) -> Self {
        self.change_types = ChangeTypeFilter {
            additions: true,
            modifications: false,
            deletions: false,
        };
        self
    }

    pub fn build(self) -> TemporalResult<ChangedQuery> {
        if self.entity_ids.is_empty() {
            return Err(TemporalError::QueryError(
                "$changed requires at least one entity_id".into()
            ));
        }

        let mut query = ChangedQuery::new(self.start, self.end, self.entity_ids)?;

        if !self.components.is_empty() {
            query.component_filter = Some(self.components);
        }

        if !self.properties.is_empty() {
            query.property_filter = Some(self.properties);
        }

        query.include_values = self.include_values;
        query.change_types = self.change_types;

        Ok(query)
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-temporal/src/query/changed.rs` | Create | Changed query implementation |
| `ecsdb-temporal/src/query/mod.rs` | Modify | Add changed module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::CheckpointBuilder;
    use tempfile::TempDir;

    fn setup_test_storage() -> (TempDir, Arc<CheckpointStorage>) {
        let temp_dir = TempDir::new().unwrap();
        let storage = Arc::new(
            CheckpointStorage::new(temp_dir.path(), Default::default()).unwrap()
        );
        (temp_dir, storage)
    }

    #[test]
    fn test_detect_modified_property() {
        let (_dir, storage) = setup_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0, "y": 0}))
            .build(storage.allocate_id());
        storage.store(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 10, "y": 0}))
            .build(storage.allocate_id());
        storage.store(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        ).unwrap();

        let results = executor.execute(&query).unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].changes.len(), 1);
        assert_eq!(results[0].changes[0].property_path, "x");
        assert_eq!(results[0].changes[0].change_type, ChangeType::Modified);
    }

    #[test]
    fn test_detect_added_component() {
        let (_dir, storage) = setup_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .build(storage.allocate_id());
        storage.store(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 0}))
            .component("Velocity", serde_json::json!({"vx": 1}))
            .build(storage.allocate_id());
        storage.store(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        ).unwrap();

        let results = executor.execute(&query).unwrap();

        assert!(results[0].changes.iter().any(|c|
            c.component == "Velocity" && c.change_type == ChangeType::Added
        ));
    }

    #[test]
    fn test_change_summary() {
        let (_dir, storage) = setup_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("A", serde_json::json!({"x": 1}))
            .component("B", serde_json::json!({"y": 2}))
            .build(storage.allocate_id());
        storage.store(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("A", serde_json::json!({"x": 2}))
            .component("C", serde_json::json!({"z": 3}))
            .build(storage.allocate_id());
        storage.store(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        ).unwrap();

        let results = executor.execute(&query).unwrap();
        let summary = &results[0].summary;

        assert!(summary.modifications >= 1);
        assert!(summary.additions >= 1);
        assert!(summary.deletions >= 1);
    }

    #[test]
    fn test_property_filter() {
        let (_dir, storage) = setup_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0, "y": 0, "z": 0}))
            .build(storage.allocate_id());
        storage.store(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 1, "y": 1, "z": 1}))
            .build(storage.allocate_id());
        storage.store(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        ).unwrap().with_properties(vec!["x".to_string()]);

        let results = executor.execute(&query).unwrap();

        assert_eq!(results[0].changes.len(), 1);
        assert_eq!(results[0].changes[0].property_path, "x");
    }
}
```

## Performance Considerations
- Property comparison is recursive but bounded by JSON depth
- Property filter applied early to reduce comparison work
- Summary computed in single pass over changes
- Values excluded when not needed to reduce memory

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Property-level change detection verified
- [ ] Nested property tracking verified
- [ ] Documentation added for public types
