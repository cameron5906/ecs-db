# TICKET-12-012: $changed Detection Implementation

## Metadata
- **Sprint:** 12
- **Priority:** P1
- **Complexity:** L
- **Depends On:** TICKET-12-002, TICKET-12-006, TICKET-12-007
- **Blocks:** Sprint 15 (gRPC Server)

## Description
Implement the `$changed` temporal query operator that detects entities whose specified properties changed within a time range. This is essential for event sourcing patterns and audit trail queries.

The architecture plan mentions `$changed` as a core temporal operator alongside `$asOf` and `$during`, but no ticket implements it.

## Acceptance Criteria
- [ ] Detect changed entities in time range
- [ ] Support property-level change detection
- [ ] Support component-level change detection
- [ ] Return old and new values optionally
- [ ] Support filtering by change type (create, update, delete)
- [ ] Integration with query executor
- [ ] Efficient change detection using temporal index

## Technical Details

### Change Detection Types
```rust
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Type of change detected
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChangeType {
    /// Entity or component was created
    Created,
    /// Entity or component was updated
    Updated,
    /// Entity or component was deleted
    Deleted,
}

/// Filter for $changed queries
#[derive(Debug, Clone, Default)]
pub struct ChangedFilter {
    /// Properties to check for changes (None = any property)
    pub properties: Option<Vec<PropertyPath>>,
    /// Types of changes to include
    pub change_types: Option<HashSet<ChangeType>>,
    /// Components to monitor (None = all components)
    pub components: Option<Vec<String>>,
    /// Include the actual change values
    pub include_values: bool,
    /// Minimum change magnitude for numeric properties
    pub min_delta: Option<f64>,
}

impl ChangedFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_properties(mut self, props: Vec<PropertyPath>) -> Self {
        self.properties = Some(props);
        self
    }

    pub fn with_components(mut self, components: Vec<String>) -> Self {
        self.components = Some(components);
        self
    }

    pub fn created_only(mut self) -> Self {
        self.change_types = Some(HashSet::from([ChangeType::Created]));
        self
    }

    pub fn updated_only(mut self) -> Self {
        self.change_types = Some(HashSet::from([ChangeType::Updated]));
        self
    }

    pub fn deleted_only(mut self) -> Self {
        self.change_types = Some(HashSet::from([ChangeType::Deleted]));
        self
    }

    pub fn include_values(mut self) -> Self {
        self.include_values = true;
        self
    }

    pub fn with_min_delta(mut self, delta: f64) -> Self {
        self.min_delta = Some(delta);
        self
    }
}

/// Path to a property (e.g., "Position.x" or "Health.current")
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PropertyPath {
    pub component: String,
    pub path: Vec<String>,
}

impl PropertyPath {
    pub fn new(component: impl Into<String>, path: Vec<String>) -> Self {
        Self {
            component: component.into(),
            path,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let parts: Vec<&str> = s.split('.').collect();
        if parts.is_empty() {
            return None;
        }
        Some(Self {
            component: parts[0].to_string(),
            path: parts[1..].iter().map(|s| s.to_string()).collect(),
        })
    }

    pub fn extract_value<'a>(&self, state: &'a JsonValue) -> Option<&'a JsonValue> {
        let component_data = state.get(&self.component)?;

        let mut current = component_data;
        for part in &self.path {
            current = current.get(part)?;
        }
        Some(current)
    }
}

/// Result of a $changed query
#[derive(Debug, Clone)]
pub struct ChangedResult {
    pub entity_id: Uuid,
    pub changes: Vec<PropertyChange>,
    pub first_change_at: DateTime<Utc>,
    pub last_change_at: DateTime<Utc>,
    pub change_count: usize,
}

/// Individual property change
#[derive(Debug, Clone)]
pub struct PropertyChange {
    pub property: PropertyPath,
    pub change_type: ChangeType,
    pub timestamp: DateTime<Utc>,
    pub old_value: Option<JsonValue>,
    pub new_value: Option<JsonValue>,
}
```

### Changed Query
```rust
use crate::temporal::Timestamp;

/// Query for detecting changes
#[derive(Debug, Clone)]
pub struct ChangedQuery {
    pub from: Timestamp,
    pub to: Timestamp,
    pub entity_ids: Option<Vec<Uuid>>,
    pub filter: ChangedFilter,
}

impl ChangedQuery {
    pub fn new(from: Timestamp, to: Timestamp) -> Self {
        Self {
            from,
            to,
            entity_ids: None,
            filter: ChangedFilter::default(),
        }
    }

    pub fn for_entities(mut self, ids: Vec<Uuid>) -> Self {
        self.entity_ids = Some(ids);
        self
    }

    pub fn with_filter(mut self, filter: ChangedFilter) -> Self {
        self.filter = filter;
        self
    }
}
```

### Changed Detector Implementation
```rust
use crate::temporal::{
    CheckpointStorage, DuringExecutor, EntitySnapshot,
    TemporalError, TemporalResult,
};
use std::sync::Arc;

pub struct ChangedDetector {
    storage: Arc<CheckpointStorage>,
    during_executor: DuringExecutor,
}

impl ChangedDetector {
    pub fn new(storage: Arc<CheckpointStorage>) -> Self {
        Self {
            during_executor: DuringExecutor::new(storage.clone()),
            storage,
        }
    }

    pub fn execute(&self, query: &ChangedQuery) -> TemporalResult<Vec<ChangedResult>> {
        let entity_ids = match &query.entity_ids {
            Some(ids) => ids.clone(),
            None => self.storage.get_all_entity_ids()?,
        };

        let mut results = Vec::new();

        for entity_id in entity_ids {
            if let Some(result) = self.detect_changes_for_entity(entity_id, query)? {
                results.push(result);
            }
        }

        Ok(results)
    }

    fn detect_changes_for_entity(
        &self,
        entity_id: Uuid,
        query: &ChangedQuery,
    ) -> TemporalResult<Option<ChangedResult>> {
        let versions = self.during_executor.get_versions_in_range(
            entity_id,
            query.from,
            query.to,
        )?;

        if versions.len() < 2 {
            if versions.len() == 1 && query.filter.change_types.as_ref().map_or(true, |ct| ct.contains(&ChangeType::Created)) {
                let first = &versions[0];
                if first.timestamp.as_millis() >= query.from.as_millis() {
                    let changes = self.detect_creation_changes(first, &query.filter)?;
                    if !changes.is_empty() {
                        return Ok(Some(ChangedResult {
                            entity_id,
                            first_change_at: first.timestamp.to_datetime(),
                            last_change_at: first.timestamp.to_datetime(),
                            change_count: changes.len(),
                            changes,
                        }));
                    }
                }
            }
            return Ok(None);
        }

        let mut all_changes = Vec::new();
        let mut first_change: Option<DateTime<Utc>> = None;
        let mut last_change: Option<DateTime<Utc>> = None;

        for i in 1..versions.len() {
            let old_version = &versions[i - 1];
            let new_version = &versions[i];

            let changes = self.detect_version_changes(
                old_version,
                new_version,
                &query.filter,
            )?;

            if !changes.is_empty() {
                let ts = new_version.timestamp.to_datetime();
                if first_change.is_none() {
                    first_change = Some(ts);
                }
                last_change = Some(ts);
                all_changes.extend(changes);
            }
        }

        if all_changes.is_empty() {
            return Ok(None);
        }

        Ok(Some(ChangedResult {
            entity_id,
            first_change_at: first_change.unwrap(),
            last_change_at: last_change.unwrap(),
            change_count: all_changes.len(),
            changes: all_changes,
        }))
    }

    fn detect_creation_changes(
        &self,
        version: &EntitySnapshot,
        filter: &ChangedFilter,
    ) -> TemporalResult<Vec<PropertyChange>> {
        let mut changes = Vec::new();

        for (component, value) in &version.state.components {
            if let Some(ref comps) = filter.components {
                if !comps.contains(component) {
                    continue;
                }
            }

            if let Some(ref props) = filter.properties {
                for prop in props {
                    if prop.component == *component {
                        if let Some(new_value) = prop.extract_value(&serde_json::json!({component: value})) {
                            changes.push(PropertyChange {
                                property: prop.clone(),
                                change_type: ChangeType::Created,
                                timestamp: version.timestamp.to_datetime(),
                                old_value: None,
                                new_value: if filter.include_values {
                                    Some(new_value.clone())
                                } else {
                                    None
                                },
                            });
                        }
                    }
                }
            } else {
                changes.push(PropertyChange {
                    property: PropertyPath::new(component, vec![]),
                    change_type: ChangeType::Created,
                    timestamp: version.timestamp.to_datetime(),
                    old_value: None,
                    new_value: if filter.include_values {
                        Some(value.clone())
                    } else {
                        None
                    },
                });
            }
        }

        Ok(changes)
    }

    fn detect_version_changes(
        &self,
        old_version: &EntitySnapshot,
        new_version: &EntitySnapshot,
        filter: &ChangedFilter,
    ) -> TemporalResult<Vec<PropertyChange>> {
        let mut changes = Vec::new();

        let all_components: HashSet<_> = old_version.state.components.keys()
            .chain(new_version.state.components.keys())
            .collect();

        for component in all_components {
            if let Some(ref comps) = filter.components {
                if !comps.contains(*component) {
                    continue;
                }
            }

            let old_value = old_version.state.components.get(*component);
            let new_value = new_version.state.components.get(*component);

            match (old_value, new_value) {
                (None, Some(new)) => {
                    if filter.change_types.as_ref().map_or(true, |ct| ct.contains(&ChangeType::Created)) {
                        changes.extend(self.create_property_changes(
                            component,
                            ChangeType::Created,
                            None,
                            Some(new),
                            new_version.timestamp.to_datetime(),
                            filter,
                        )?);
                    }
                }
                (Some(old), None) => {
                    if filter.change_types.as_ref().map_or(true, |ct| ct.contains(&ChangeType::Deleted)) {
                        changes.extend(self.create_property_changes(
                            component,
                            ChangeType::Deleted,
                            Some(old),
                            None,
                            new_version.timestamp.to_datetime(),
                            filter,
                        )?);
                    }
                }
                (Some(old), Some(new)) if old != new => {
                    if filter.change_types.as_ref().map_or(true, |ct| ct.contains(&ChangeType::Updated)) {
                        changes.extend(self.create_property_changes(
                            component,
                            ChangeType::Updated,
                            Some(old),
                            Some(new),
                            new_version.timestamp.to_datetime(),
                            filter,
                        )?);
                    }
                }
                _ => {}
            }
        }

        Ok(changes)
    }

    fn create_property_changes(
        &self,
        component: &str,
        change_type: ChangeType,
        old_value: Option<&JsonValue>,
        new_value: Option<&JsonValue>,
        timestamp: DateTime<Utc>,
        filter: &ChangedFilter,
    ) -> TemporalResult<Vec<PropertyChange>> {
        let mut changes = Vec::new();

        if let Some(ref props) = filter.properties {
            for prop in props {
                if prop.component != component {
                    continue;
                }

                let old_prop = old_value.and_then(|v| {
                    let wrapper = serde_json::json!({ component: v });
                    prop.extract_value(&wrapper).cloned()
                });
                let new_prop = new_value.and_then(|v| {
                    let wrapper = serde_json::json!({ component: v });
                    prop.extract_value(&wrapper).cloned()
                });

                if old_prop != new_prop {
                    if let Some(min_delta) = filter.min_delta {
                        if let (Some(old), Some(new)) = (&old_prop, &new_prop) {
                            if let (Some(old_num), Some(new_num)) = (old.as_f64(), new.as_f64()) {
                                if (new_num - old_num).abs() < min_delta {
                                    continue;
                                }
                            }
                        }
                    }

                    changes.push(PropertyChange {
                        property: prop.clone(),
                        change_type,
                        timestamp,
                        old_value: if filter.include_values { old_prop } else { None },
                        new_value: if filter.include_values { new_prop } else { None },
                    });
                }
            }
        } else {
            changes.push(PropertyChange {
                property: PropertyPath::new(component, vec![]),
                change_type,
                timestamp,
                old_value: if filter.include_values {
                    old_value.cloned()
                } else {
                    None
                },
                new_value: if filter.include_values {
                    new_value.cloned()
                } else {
                    None
                },
            });
        }

        Ok(changes)
    }
}
```

### Query Integration
```rust
/// Plan node for $changed queries
#[derive(Debug, Clone)]
pub struct ChangedPlanNode {
    pub from: Timestamp,
    pub to: Timestamp,
    pub inner: Box<PlanSet>,
    pub filter: ChangedFilter,
}

/// Executor integration
pub struct ChangedExecutor {
    detector: ChangedDetector,
}

impl ChangedExecutor {
    pub fn new(storage: Arc<CheckpointStorage>) -> Self {
        Self {
            detector: ChangedDetector::new(storage),
        }
    }

    pub fn execute(
        &self,
        source_entities: Vec<Uuid>,
        from: Timestamp,
        to: Timestamp,
        filter: ChangedFilter,
    ) -> TemporalResult<Vec<ChangedResult>> {
        let query = ChangedQuery::new(from, to)
            .for_entities(source_entities)
            .with_filter(filter);

        self.detector.execute(&query)
    }
}
```

### Query Examples
```sql
-- Find entities with any change in the last hour
SELECT * FROM Position $changed (NOW - 1 HOURS, NOW)

-- Find entities where Health.current changed
SELECT * FROM Health $changed (t1, t2) WITH PROPERTIES ['Health.current']

-- Find deleted entities
SELECT * FROM Player $changed (t1, t2) WITH CHANGE_TYPE 'deleted'

-- Find significant position changes (delta > 10)
SELECT * FROM Position $changed (t1, t2)
    WITH PROPERTIES ['Position.x', 'Position.y']
    MIN_DELTA 10.0
    INCLUDE_VALUES
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-temporal/src/query/changed.rs` | Create | $changed implementation |
| `ecsdb-temporal/src/query/mod.rs` | Modify | Export changed module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_property_change() {
        let storage = setup_test_storage();
        let detector = ChangedDetector::new(storage.clone());

        let entity_id = Uuid::new_v4();

        storage.store_checkpoint(entity_id, t1, json!({"x": 0, "y": 0}));
        storage.store_checkpoint(entity_id, t2, json!({"x": 10, "y": 0}));
        storage.store_checkpoint(entity_id, t3, json!({"x": 10, "y": 5}));

        let query = ChangedQuery::new(Timestamp::from_millis(0), Timestamp::from_millis(5000))
            .for_entities(vec![entity_id])
            .with_filter(ChangedFilter::new().with_properties(vec![
                PropertyPath::parse("Position.x").unwrap(),
            ]));

        let results = detector.execute(&query).unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].changes.len(), 1);
    }

    #[test]
    fn test_filter_by_change_type() {
        let storage = setup_test_storage();
        let detector = ChangedDetector::new(storage.clone());

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        storage.store_checkpoint(entity1, t1, json!({"name": "test"}));

        storage.store_checkpoint(entity2, t1, json!({"name": "old"}));
        storage.store_checkpoint(entity2, t2, json!({"name": "new"}));

        let query = ChangedQuery::new(Timestamp::from_millis(0), Timestamp::from_millis(5000))
            .with_filter(ChangedFilter::new().created_only());

        let results = detector.execute(&query).unwrap();

        assert!(results.iter().all(|r| r.changes.iter().all(|c| c.change_type == ChangeType::Created)));
    }

    #[test]
    fn test_min_delta_filter() {
        let storage = setup_test_storage();
        let detector = ChangedDetector::new(storage.clone());

        let entity_id = Uuid::new_v4();

        storage.store_checkpoint(entity_id, t1, json!({"value": 100.0}));
        storage.store_checkpoint(entity_id, t2, json!({"value": 101.0}));
        storage.store_checkpoint(entity_id, t3, json!({"value": 150.0}));

        let query = ChangedQuery::new(Timestamp::from_millis(0), Timestamp::from_millis(5000))
            .for_entities(vec![entity_id])
            .with_filter(ChangedFilter::new()
                .with_properties(vec![PropertyPath::parse("Value.value").unwrap()])
                .with_min_delta(10.0));

        let results = detector.execute(&query).unwrap();

        assert_eq!(results[0].changes.len(), 1);
    }
}
```

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] Property-level change detection working
- [ ] Component-level change detection working
- [ ] Change type filtering working
- [ ] Min delta filtering working
- [ ] Value inclusion working
- [ ] Documentation added for public types
