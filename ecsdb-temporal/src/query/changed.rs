//! Property change detection ($changed) temporal queries.
//!
//! This module provides types for detecting and querying property changes
//! within time ranges, supporting event sourcing and audit trail use cases.
//!
//! # Features
//!
//! - **Component-level change detection**: Detect when components are added, modified, or removed
//! - **Property-level detection**: Recursive detection of nested property changes with dot-notation paths
//! - **Change type filtering**: Filter by Added, Modified, or Removed changes
//! - **min_delta filtering**: Filter numeric property changes by minimum change magnitude
//! - **Value preservation**: Optionally include old and new values in results

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use uuid::Uuid;

use crate::error::{TemporalError, TemporalResult};
use crate::storage::CheckpointStorageTrait;
use crate::{TimeRange, Timestamp};

/// Type of change detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChangeType {
    /// Property/component was added.
    Added,
    /// Property/component was modified.
    Modified,
    /// Property/component was removed.
    Removed,
}

/// Filter for which change types to include.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChangeTypeFilter {
    /// Include additions.
    pub additions: bool,
    /// Include modifications.
    pub modifications: bool,
    /// Include deletions.
    pub deletions: bool,
}

impl ChangeTypeFilter {
    /// Include all change types.
    pub fn all() -> Self {
        Self {
            additions: true,
            modifications: true,
            deletions: true,
        }
    }

    /// Only include modifications.
    pub fn modifications_only() -> Self {
        Self {
            additions: false,
            modifications: true,
            deletions: false,
        }
    }

    /// Only include additions.
    pub fn additions_only() -> Self {
        Self {
            additions: true,
            modifications: false,
            deletions: false,
        }
    }

    /// Only include deletions.
    pub fn deletions_only() -> Self {
        Self {
            additions: false,
            modifications: false,
            deletions: true,
        }
    }

    /// Check if a change type matches this filter.
    pub fn matches(&self, change_type: ChangeType) -> bool {
        match change_type {
            ChangeType::Added => self.additions,
            ChangeType::Modified => self.modifications,
            ChangeType::Removed => self.deletions,
        }
    }
}

/// Query for entities where specific properties changed within a time range.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangedQuery {
    /// Time range to check for changes.
    pub time_range: TimeRange,
    /// Entity IDs to check.
    pub entity_ids: Vec<Uuid>,
    /// Optional: filter to specific components.
    pub component_filter: Option<Vec<String>>,
    /// Optional: filter to specific property paths.
    pub property_filter: Option<Vec<String>>,
    /// Whether to include actual values in results.
    pub include_values: bool,
    /// Filter for change types to include.
    pub change_types: ChangeTypeFilter,
    /// Minimum change magnitude for numeric properties (filters out smaller changes).
    pub min_delta: Option<f64>,
}

impl ChangedQuery {
    /// Create a new Changed query.
    pub fn new(start: Timestamp, end: Timestamp, entity_ids: Vec<Uuid>) -> TemporalResult<Self> {
        let time_range = TimeRange::new(start, end)?;
        Ok(Self {
            time_range,
            entity_ids,
            component_filter: None,
            property_filter: None,
            include_values: true,
            change_types: ChangeTypeFilter::all(),
            min_delta: None,
        })
    }

    /// Create from a TimeRange.
    pub fn from_range(range: TimeRange, entity_ids: Vec<Uuid>) -> Self {
        Self {
            time_range: range,
            entity_ids,
            component_filter: None,
            property_filter: None,
            include_values: true,
            change_types: ChangeTypeFilter::all(),
            min_delta: None,
        }
    }

    /// Filter to specific components.
    pub fn with_components(mut self, components: Vec<String>) -> Self {
        self.component_filter = Some(components);
        self
    }

    /// Filter to specific property paths.
    pub fn with_properties(mut self, properties: Vec<String>) -> Self {
        self.property_filter = Some(properties);
        self
    }

    /// Exclude values from results (only track what changed, not the values).
    pub fn without_values(mut self) -> Self {
        self.include_values = false;
        self
    }

    /// Set the change type filter.
    pub fn with_change_types(mut self, filter: ChangeTypeFilter) -> Self {
        self.change_types = filter;
        self
    }

    /// Only include modifications.
    pub fn modifications_only(mut self) -> Self {
        self.change_types = ChangeTypeFilter::modifications_only();
        self
    }

    /// Set minimum delta threshold for numeric property changes.
    ///
    /// Changes to numeric properties with absolute delta less than this value
    /// will be filtered out. Non-numeric property changes are not affected.
    pub fn with_min_delta(mut self, delta: f64) -> Self {
        self.min_delta = Some(delta);
        self
    }
}

/// A detected property change.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PropertyChange {
    /// Component where the change occurred.
    pub component: String,
    /// Property path that changed (dot notation for nested).
    pub property_path: String,
    /// Type of change.
    pub change_type: ChangeType,
    /// Timestamp when the change was detected.
    pub timestamp: Timestamp,
    /// Previous value (if include_values was true).
    pub old_value: Option<JsonValue>,
    /// New value (if include_values was true).
    pub new_value: Option<JsonValue>,
    /// Absolute change magnitude for numeric properties.
    pub numeric_delta: Option<f64>,
}

impl PropertyChange {
    /// Get the full path including component.
    pub fn full_path(&self) -> String {
        format!("{}.{}", self.component, self.property_path)
    }

    /// Check if this is an addition.
    pub fn is_addition(&self) -> bool {
        self.change_type == ChangeType::Added
    }

    /// Check if this is a modification.
    pub fn is_modification(&self) -> bool {
        self.change_type == ChangeType::Modified
    }

    /// Check if this is a removal.
    pub fn is_removal(&self) -> bool {
        self.change_type == ChangeType::Removed
    }

    /// Compute and store the numeric delta if both old and new values are numeric.
    pub fn compute_numeric_delta(&mut self) {
        if let (Some(old), Some(new)) = (&self.old_value, &self.new_value) {
            if let (Some(old_num), Some(new_num)) = (old.as_f64(), new.as_f64()) {
                self.numeric_delta = Some((new_num - old_num).abs());
            }
        }
    }

    /// Check if this change meets the minimum delta threshold.
    ///
    /// Returns true if:
    /// - No min_delta threshold is set
    /// - This is not a numeric change (non-numeric changes always pass)
    /// - The numeric delta meets or exceeds the threshold
    pub fn meets_min_delta(&self, min_delta: Option<f64>) -> bool {
        match (min_delta, &self.numeric_delta) {
            (None, _) => true,
            (Some(threshold), Some(delta)) => *delta >= threshold,
            (Some(_), None) => {
                !self.is_modification() || !self.could_be_numeric()
            }
        }
    }

    /// Check if this change could potentially be numeric (has both old and new values).
    fn could_be_numeric(&self) -> bool {
        if let (Some(old), Some(new)) = (&self.old_value, &self.new_value) {
            old.as_f64().is_some() && new.as_f64().is_some()
        } else {
            false
        }
    }
}

/// Summary of changes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChangeSummary {
    /// Total number of changes.
    pub total_changes: usize,
    /// Number of additions.
    pub additions: usize,
    /// Number of modifications.
    pub modifications: usize,
    /// Number of deletions.
    pub deletions: usize,
    /// Components that were affected.
    pub affected_components: std::collections::HashSet<String>,
    /// Timestamp of first change.
    pub first_change: Option<Timestamp>,
    /// Timestamp of last change.
    pub last_change: Option<Timestamp>,
}

/// Result of a Changed query for a single entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangedResult {
    /// Entity ID.
    pub entity_id: Uuid,
    /// All detected changes.
    pub changes: Vec<PropertyChange>,
    /// Summary of changes.
    pub summary: ChangeSummary,
}

impl ChangedResult {
    /// Check if there are any changes.
    pub fn has_changes(&self) -> bool {
        !self.changes.is_empty()
    }

    /// Get the number of changes.
    pub fn len(&self) -> usize {
        self.changes.len()
    }

    /// Check if empty.
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Get changes for a specific component.
    pub fn changes_for_component(&self, component: &str) -> Vec<&PropertyChange> {
        self.changes
            .iter()
            .filter(|c| c.component == component)
            .collect()
    }

    /// Get changes by type.
    pub fn changes_of_type(&self, change_type: ChangeType) -> Vec<&PropertyChange> {
        self.changes
            .iter()
            .filter(|c| c.change_type == change_type)
            .collect()
    }
}

/// Executor for Changed (property change detection) queries.
pub struct ChangedExecutor<S: CheckpointStorageTrait> {
    storage: Arc<S>,
}

impl<S: CheckpointStorageTrait> ChangedExecutor<S> {
    /// Create a new executor with the given storage.
    pub fn new(storage: Arc<S>) -> Self {
        Self { storage }
    }

    /// Execute a Changed query and return results.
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

    /// Execute for a single entity.
    pub fn execute_single(
        &self,
        entity_id: Uuid,
        query: &ChangedQuery,
    ) -> TemporalResult<ChangedResult> {
        let checkpoints = self.storage.list_checkpoints(
            entity_id,
            query.time_range.start,
            query.time_range.end,
        )?;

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
                prev.state_snapshot.components.clone(),
                &curr.state_snapshot.components,
                &query.component_filter,
                &query.property_filter,
                query.include_values,
            );

            for mut change in changes {
                if query.include_values {
                    change.compute_numeric_delta();
                }

                if query.change_types.matches(change.change_type)
                    && change.meets_min_delta(query.min_delta)
                {
                    change.timestamp = curr.timestamp;
                    all_changes.push(change);
                }
            }
        }

        let summary = Self::compute_summary(&all_changes);

        Ok(ChangedResult {
            entity_id,
            changes: all_changes,
            summary,
        })
    }

    /// Detect changes between two component states.
    fn detect_changes(
        &self,
        prev_components: BTreeMap<String, JsonValue>,
        curr_components: &BTreeMap<String, JsonValue>,
        component_filter: &Option<Vec<String>>,
        property_filter: &Option<Vec<String>>,
        include_values: bool,
    ) -> Vec<PropertyChange> {
        let mut changes = Vec::new();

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
                        timestamp: Timestamp::EPOCH,
                        old_value: None,
                        new_value: if include_values {
                            Some(curr_value.clone())
                        } else {
                            None
                        },
                        numeric_delta: None,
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

        for (comp_name, prev_value) in &prev_components {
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
                    timestamp: Timestamp::EPOCH,
                    old_value: if include_values {
                        Some(prev_value.clone())
                    } else {
                        None
                    },
                    new_value: None,
                    numeric_delta: None,
                });
            }
        }

        changes
    }

    /// Recursively detect property-level changes.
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
                                timestamp: Timestamp::EPOCH,
                                old_value: None,
                                new_value: if include_values {
                                    Some(curr_val.clone())
                                } else {
                                    None
                                },
                                numeric_delta: None,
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
                                    timestamp: Timestamp::EPOCH,
                                    old_value: if include_values {
                                        Some(prev_val.clone())
                                    } else {
                                        None
                                    },
                                    new_value: if include_values {
                                        Some(curr_val.clone())
                                    } else {
                                        None
                                    },
                                    numeric_delta: None,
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
                            timestamp: Timestamp::EPOCH,
                            old_value: if include_values {
                                Some(prev_val.clone())
                            } else {
                                None
                            },
                            new_value: None,
                            numeric_delta: None,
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
                    timestamp: Timestamp::EPOCH,
                    old_value: if include_values {
                        Some(prev.clone())
                    } else {
                        None
                    },
                    new_value: if include_values {
                        Some(curr.clone())
                    } else {
                        None
                    },
                    numeric_delta: None,
                });
            }
        }

        changes
    }

    /// Compute summary from a list of changes.
    fn compute_summary(changes: &[PropertyChange]) -> ChangeSummary {
        let mut summary = ChangeSummary {
            total_changes: changes.len(),
            ..Default::default()
        };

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

/// Fluent builder for constructing Changed queries.
pub struct ChangedQueryBuilder {
    start: Timestamp,
    end: Timestamp,
    entity_ids: Vec<Uuid>,
    components: Vec<String>,
    properties: Vec<String>,
    include_values: bool,
    change_types: ChangeTypeFilter,
    min_delta: Option<f64>,
}

impl ChangedQueryBuilder {
    /// Create a new builder with a time range.
    pub fn new(start: Timestamp, end: Timestamp) -> Self {
        Self {
            start,
            end,
            entity_ids: Vec::new(),
            components: Vec::new(),
            properties: Vec::new(),
            include_values: true,
            change_types: ChangeTypeFilter::all(),
            min_delta: None,
        }
    }

    /// Create a builder from milliseconds since epoch.
    pub fn from_millis(start_ms: i64, end_ms: i64) -> Self {
        Self::new(
            Timestamp::from_millis(start_ms),
            Timestamp::from_millis(end_ms),
        )
    }

    /// Add an entity to check.
    pub fn entity(mut self, id: Uuid) -> Self {
        self.entity_ids.push(id);
        self
    }

    /// Set multiple entities to check.
    pub fn entities(mut self, ids: impl IntoIterator<Item = Uuid>) -> Self {
        self.entity_ids.extend(ids);
        self
    }

    /// Add a component filter.
    pub fn component(mut self, name: impl Into<String>) -> Self {
        self.components.push(name.into());
        self
    }

    /// Add a property filter.
    pub fn property(mut self, path: impl Into<String>) -> Self {
        self.properties.push(path.into());
        self
    }

    /// Exclude values from results.
    pub fn without_values(mut self) -> Self {
        self.include_values = false;
        self
    }

    /// Only include modifications.
    pub fn only_modifications(mut self) -> Self {
        self.change_types = ChangeTypeFilter::modifications_only();
        self
    }

    /// Only include additions.
    pub fn only_additions(mut self) -> Self {
        self.change_types = ChangeTypeFilter::additions_only();
        self
    }

    /// Only include deletions.
    pub fn only_deletions(mut self) -> Self {
        self.change_types = ChangeTypeFilter::deletions_only();
        self
    }

    /// Set minimum delta threshold for numeric property changes.
    pub fn min_delta(mut self, delta: f64) -> Self {
        self.min_delta = Some(delta);
        self
    }

    /// Build the query.
    pub fn build(self) -> TemporalResult<ChangedQuery> {
        if self.entity_ids.is_empty() {
            return Err(TemporalError::QueryError(
                "$changed requires at least one entity_id".into(),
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
        query.min_delta = self.min_delta;

        Ok(query)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::CheckpointBuilder;
    use crate::storage::InMemoryCheckpointStorage;

    fn create_test_storage() -> Arc<InMemoryCheckpointStorage> {
        Arc::new(InMemoryCheckpointStorage::new())
    }

    #[test]
    fn test_changed_query_new() {
        let entity_id = Uuid::new_v4();
        let query = ChangedQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
            vec![entity_id],
        )
        .unwrap();

        assert_eq!(query.time_range.start, Timestamp::from_millis(1000));
        assert_eq!(query.time_range.end, Timestamp::from_millis(2000));
        assert_eq!(query.entity_ids, vec![entity_id]);
        assert!(query.include_values);
        assert!(query.min_delta.is_none());
    }

    #[test]
    fn test_changed_query_with_min_delta() {
        let entity_id = Uuid::new_v4();
        let query = ChangedQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
            vec![entity_id],
        )
        .unwrap()
        .with_min_delta(10.0);

        assert_eq!(query.min_delta, Some(10.0));
    }

    #[test]
    fn test_changed_query_with_filters() {
        let entity_id = Uuid::new_v4();
        let query = ChangedQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
            vec![entity_id],
        )
        .unwrap()
        .with_components(vec!["Position".to_string()])
        .with_properties(vec!["x".to_string()]);

        assert!(query.component_filter.is_some());
        assert!(query.property_filter.is_some());
    }

    #[test]
    fn test_changed_query_modifications_only() {
        let entity_id = Uuid::new_v4();
        let query = ChangedQuery::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
            vec![entity_id],
        )
        .unwrap()
        .modifications_only();

        assert!(query.change_types.modifications);
        assert!(!query.change_types.additions);
        assert!(!query.change_types.deletions);
    }

    #[test]
    fn test_change_type_filter_all() {
        let filter = ChangeTypeFilter::all();
        assert!(filter.matches(ChangeType::Added));
        assert!(filter.matches(ChangeType::Modified));
        assert!(filter.matches(ChangeType::Removed));
    }

    #[test]
    fn test_change_type_filter_modifications_only() {
        let filter = ChangeTypeFilter::modifications_only();
        assert!(!filter.matches(ChangeType::Added));
        assert!(filter.matches(ChangeType::Modified));
        assert!(!filter.matches(ChangeType::Removed));
    }

    #[test]
    fn test_change_type_filter_additions_only() {
        let filter = ChangeTypeFilter::additions_only();
        assert!(filter.matches(ChangeType::Added));
        assert!(!filter.matches(ChangeType::Modified));
        assert!(!filter.matches(ChangeType::Removed));
    }

    #[test]
    fn test_changed_detect_modified_property() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0, "y": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 10, "y": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].changes.len(), 1);
        assert_eq!(results[0].changes[0].property_path, "x");
        assert_eq!(results[0].changes[0].change_type, ChangeType::Modified);
        assert_eq!(results[0].changes[0].old_value, Some(serde_json::json!(0)));
        assert_eq!(results[0].changes[0].new_value, Some(serde_json::json!(10)));
    }

    #[test]
    fn test_changed_detect_added_component() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 0}))
            .component("Velocity", serde_json::json!({"vx": 1}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();

        assert!(results[0].changes.iter().any(|c| c.component == "Velocity"
            && c.change_type == ChangeType::Added));
    }

    #[test]
    fn test_changed_detect_removed_component() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .component("Health", serde_json::json!({"hp": 100}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();

        assert!(results[0].changes.iter().any(|c| c.component == "Health"
            && c.change_type == ChangeType::Removed));
    }

    #[test]
    fn test_changed_nested_property() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Data", serde_json::json!({"nested": {"a": 1, "b": 2}}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Data", serde_json::json!({"nested": {"a": 1, "b": 99}}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();

        assert_eq!(results[0].changes.len(), 1);
        assert_eq!(results[0].changes[0].property_path, "nested.b");
        assert_eq!(results[0].changes[0].change_type, ChangeType::Modified);
    }

    #[test]
    fn test_min_delta_numeric_filter() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Stats", serde_json::json!({"health": 100.0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Stats", serde_json::json!({"health": 105.0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap()
        .with_min_delta(10.0);

        let results = executor.execute(&query).unwrap();

        assert!(results.is_empty(), "5.0 delta should be filtered out by min_delta of 10.0");
    }

    #[test]
    fn test_min_delta_significant_change() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Stats", serde_json::json!({"health": 100.0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Stats", serde_json::json!({"health": 115.0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap()
        .with_min_delta(10.0);

        let results = executor.execute(&query).unwrap();

        assert!(!results.is_empty(), "15.0 delta should pass min_delta of 10.0");
        assert_eq!(results[0].changes[0].numeric_delta, Some(15.0));
    }

    #[test]
    fn test_min_delta_non_numeric_not_filtered() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Info", serde_json::json!({"name": "Alice"}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Info", serde_json::json!({"name": "Bob"}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap()
        .with_min_delta(10.0);

        let results = executor.execute(&query).unwrap();

        assert!(!results.is_empty(), "Non-numeric changes should not be filtered by min_delta");
        assert!(results[0].changes[0].numeric_delta.is_none());
    }

    #[test]
    fn test_min_delta_mixed_changes() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Mixed", serde_json::json!({"score": 100.0, "name": "Alice"}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Mixed", serde_json::json!({"score": 103.0, "name": "Bob"}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap()
        .with_min_delta(5.0);

        let results = executor.execute(&query).unwrap();

        assert_eq!(results[0].changes.len(), 1, "Only name change should remain (score delta 3.0 < 5.0)");
        assert_eq!(results[0].changes[0].property_path, "name");
    }

    #[test]
    fn test_changed_summary() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("A", serde_json::json!({"x": 1}))
            .component("B", serde_json::json!({"y": 2}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("A", serde_json::json!({"x": 2}))
            .component("C", serde_json::json!({"z": 3}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();
        let summary = &results[0].summary;

        assert!(summary.modifications >= 1);
        assert!(summary.additions >= 1);
        assert!(summary.deletions >= 1);
        assert!(summary.affected_components.contains("A"));
        assert!(summary.affected_components.contains("B"));
        assert!(summary.affected_components.contains("C"));
    }

    #[test]
    fn test_changed_property_filter() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0, "y": 0, "z": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 1, "y": 1, "z": 1}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap()
        .with_properties(vec!["x".to_string()]);

        let results = executor.execute(&query).unwrap();

        assert_eq!(results[0].changes.len(), 1);
        assert_eq!(results[0].changes[0].property_path, "x");
    }

    #[test]
    fn test_changed_component_filter() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .component("Health", serde_json::json!({"hp": 100}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 10}))
            .component("Health", serde_json::json!({"hp": 50}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap()
        .with_components(vec!["Position".to_string()]);

        let results = executor.execute(&query).unwrap();

        assert!(results[0].changes.iter().all(|c| c.component == "Position"));
    }

    #[test]
    fn test_changed_without_values() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 10}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap()
        .without_values();

        let results = executor.execute(&query).unwrap();

        assert!(results[0].changes[0].old_value.is_none());
        assert!(results[0].changes[0].new_value.is_none());
    }

    #[test]
    fn test_changed_type_filter() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("A", serde_json::json!({"x": 1}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("A", serde_json::json!({"x": 2}))
            .component("B", serde_json::json!({"y": 1}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap()
        .modifications_only();

        let results = executor.execute(&query).unwrap();

        assert!(results[0].changes.iter().all(|c| c.is_modification()));
    }

    #[test]
    fn test_changed_no_changes() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("Position", serde_json::json!({"x": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("Position", serde_json::json!({"x": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();

        assert!(results.is_empty());
    }

    #[test]
    fn test_changed_multiple_entities() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity1 = Uuid::new_v4();
        let entity2 = Uuid::new_v4();

        for entity_id in [entity1, entity2] {
            let cp1 = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(1000))
                .component("V", serde_json::json!({"x": 0}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp1).unwrap();

            let cp2 = CheckpointBuilder::new(entity_id)
                .timestamp(Timestamp::from_millis(2000))
                .component("V", serde_json::json!({"x": 1}))
                .build(storage.allocate_id());
            storage.store_checkpoint(&cp2).unwrap();
        }

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity1, entity2],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();

        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_changed_query_builder_new() {
        let entity_id = Uuid::new_v4();
        let query = ChangedQueryBuilder::new(
            Timestamp::from_millis(1000),
            Timestamp::from_millis(2000),
        )
        .entity(entity_id)
        .build()
        .unwrap();

        assert_eq!(query.entity_ids, vec![entity_id]);
    }

    #[test]
    fn test_changed_query_builder_requires_entity() {
        let result = ChangedQueryBuilder::from_millis(1000, 2000).build();

        assert!(result.is_err());
    }

    #[test]
    fn test_changed_query_builder_with_min_delta() {
        let entity_id = Uuid::new_v4();
        let query = ChangedQueryBuilder::from_millis(1000, 5000)
            .entity(entity_id)
            .min_delta(5.0)
            .build()
            .unwrap();

        assert_eq!(query.min_delta, Some(5.0));
    }

    #[test]
    fn test_changed_query_builder_full() {
        let entity_id = Uuid::new_v4();
        let query = ChangedQueryBuilder::from_millis(1000, 5000)
            .entity(entity_id)
            .component("Position")
            .property("x")
            .without_values()
            .only_modifications()
            .min_delta(1.0)
            .build()
            .unwrap();

        assert_eq!(query.entity_ids, vec![entity_id]);
        assert_eq!(query.component_filter, Some(vec!["Position".to_string()]));
        assert_eq!(query.property_filter, Some(vec!["x".to_string()]));
        assert!(!query.include_values);
        assert!(query.change_types.modifications);
        assert!(!query.change_types.additions);
        assert_eq!(query.min_delta, Some(1.0));
    }

    #[test]
    fn test_property_change_full_path() {
        let change = PropertyChange {
            component: "Position".to_string(),
            property_path: "x".to_string(),
            change_type: ChangeType::Modified,
            timestamp: Timestamp::from_millis(1000),
            old_value: Some(serde_json::json!(0)),
            new_value: Some(serde_json::json!(10)),
            numeric_delta: None,
        };

        assert_eq!(change.full_path(), "Position.x");
    }

    #[test]
    fn test_property_change_type_checks() {
        let added = PropertyChange {
            component: "C".to_string(),
            property_path: "p".to_string(),
            change_type: ChangeType::Added,
            timestamp: Timestamp::EPOCH,
            old_value: None,
            new_value: None,
            numeric_delta: None,
        };
        assert!(added.is_addition());
        assert!(!added.is_modification());
        assert!(!added.is_removal());

        let modified = PropertyChange {
            component: "C".to_string(),
            property_path: "p".to_string(),
            change_type: ChangeType::Modified,
            timestamp: Timestamp::EPOCH,
            old_value: None,
            new_value: None,
            numeric_delta: None,
        };
        assert!(!modified.is_addition());
        assert!(modified.is_modification());
        assert!(!modified.is_removal());

        let removed = PropertyChange {
            component: "C".to_string(),
            property_path: "p".to_string(),
            change_type: ChangeType::Removed,
            timestamp: Timestamp::EPOCH,
            old_value: None,
            new_value: None,
            numeric_delta: None,
        };
        assert!(!removed.is_addition());
        assert!(!removed.is_modification());
        assert!(removed.is_removal());
    }

    #[test]
    fn test_property_change_compute_numeric_delta() {
        let mut change = PropertyChange {
            component: "Stats".to_string(),
            property_path: "score".to_string(),
            change_type: ChangeType::Modified,
            timestamp: Timestamp::EPOCH,
            old_value: Some(serde_json::json!(100.0)),
            new_value: Some(serde_json::json!(150.0)),
            numeric_delta: None,
        };

        change.compute_numeric_delta();

        assert_eq!(change.numeric_delta, Some(50.0));
    }

    #[test]
    fn test_property_change_meets_min_delta() {
        let mut change = PropertyChange {
            component: "Stats".to_string(),
            property_path: "score".to_string(),
            change_type: ChangeType::Modified,
            timestamp: Timestamp::EPOCH,
            old_value: Some(serde_json::json!(100.0)),
            new_value: Some(serde_json::json!(105.0)),
            numeric_delta: Some(5.0),
        };

        assert!(change.meets_min_delta(None));
        assert!(change.meets_min_delta(Some(5.0)));
        assert!(change.meets_min_delta(Some(4.0)));
        assert!(!change.meets_min_delta(Some(10.0)));

        change.numeric_delta = None;
        change.old_value = Some(serde_json::json!("text"));
        change.new_value = Some(serde_json::json!("other"));
        assert!(change.meets_min_delta(Some(10.0)));
    }

    #[test]
    fn test_changed_result_helpers() {
        let storage = create_test_storage();
        let executor = ChangedExecutor::new(storage.clone());

        let entity_id = Uuid::new_v4();

        let cp1 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(1000))
            .component("A", serde_json::json!({"x": 0}))
            .component("B", serde_json::json!({"y": 0}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp1).unwrap();

        let cp2 = CheckpointBuilder::new(entity_id)
            .timestamp(Timestamp::from_millis(2000))
            .component("A", serde_json::json!({"x": 1}))
            .component("B", serde_json::json!({"y": 1}))
            .build(storage.allocate_id());
        storage.store_checkpoint(&cp2).unwrap();

        let query = ChangedQuery::new(
            Timestamp::from_millis(0),
            Timestamp::from_millis(3000),
            vec![entity_id],
        )
        .unwrap();

        let results = executor.execute(&query).unwrap();
        let result = &results[0];

        assert!(result.has_changes());
        assert!(!result.is_empty());
        assert_eq!(result.len(), 2);

        let a_changes = result.changes_for_component("A");
        assert_eq!(a_changes.len(), 1);

        let modifications = result.changes_of_type(ChangeType::Modified);
        assert_eq!(modifications.len(), 2);
    }
}
