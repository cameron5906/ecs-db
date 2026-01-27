//! Delta encoding using JSONB merge-patch (RFC 7396).
//!
//! This module provides efficient storage of incremental changes between entity
//! states using JSON merge patches. Instead of storing full state snapshots,
//! deltas capture only the differences, reducing storage requirements.
//!
//! # RFC 7396 JSON Merge Patch Rules
//!
//! 1. If patch is not an object, replace target entirely
//! 2. For each key in patch:
//!    - If value is null, remove key from target
//!    - If value is object and target[key] is object, recurse
//!    - Otherwise, set target[key] = patch[key]
//!
//! # Examples
//!
//! ```rust
//! use ecsdb_temporal::delta::{MergePatch, Delta};
//! use serde_json::json;
//!
//! // Basic merge patch
//! let original = json!({"a": 1, "b": 2, "c": 3});
//! let patch = MergePatch::new(json!({"a": null, "b": 5, "d": 4}));
//! let result = patch.apply(&original);
//! assert_eq!(result, json!({"b": 5, "c": 3, "d": 4}));
//!
//! // Computing deltas with round-trip support
//! let modified = json!({"x": 15, "y": 20});
//! let original = json!({"x": 10, "y": 20});
//! let delta = Delta::compute(&original, &modified);
//! assert_eq!(delta.apply_forward(&original), modified);
//! assert_eq!(delta.apply_reverse(&modified), original);
//! ```

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue};

use crate::error::{CheckpointId, TemporalError, TemporalResult};
use crate::Timestamp;

/// A JSON merge patch according to RFC 7396.
///
/// MergePatch wraps a JSON value that represents changes to apply to a target.
/// Null values indicate deletion, objects are merged recursively.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MergePatch {
    /// The patch data.
    pub patch: JsonValue,
}

impl MergePatch {
    /// Create a new merge patch from a JSON value.
    pub fn new(patch: JsonValue) -> Self {
        Self { patch }
    }

    /// Create an empty merge patch (no changes).
    pub fn empty() -> Self {
        Self {
            patch: JsonValue::Object(Map::new()),
        }
    }

    /// Check if this patch represents no changes.
    pub fn is_empty(&self) -> bool {
        match &self.patch {
            JsonValue::Object(map) => map.is_empty(),
            _ => false,
        }
    }

    /// Apply this patch to a target value according to RFC 7396.
    pub fn apply(&self, target: &JsonValue) -> JsonValue {
        merge_patch(target, &self.patch)
    }

    /// Generate a patch that transforms `original` into `modified`.
    pub fn from_diff(original: &JsonValue, modified: &JsonValue) -> Self {
        Self {
            patch: generate_patch(original, modified),
        }
    }

    /// Get the size of this patch in terms of number of changes.
    pub fn change_count(&self) -> usize {
        count_changes(&self.patch)
    }
}

impl Default for MergePatch {
    fn default() -> Self {
        Self::empty()
    }
}

/// Apply a merge patch to a target value (RFC 7396).
fn merge_patch(target: &JsonValue, patch: &JsonValue) -> JsonValue {
    // Rule 1: If patch is not an object, replace target entirely
    if !patch.is_object() {
        return patch.clone();
    }

    // Start with target if it's an object, otherwise create empty object
    let mut result = match target {
        JsonValue::Object(map) => JsonValue::Object(map.clone()),
        _ => JsonValue::Object(Map::new()),
    };

    // Rule 2: Process each key in patch
    if let (JsonValue::Object(result_map), JsonValue::Object(patch_map)) = (&mut result, patch) {
        for (key, value) in patch_map {
            if value.is_null() {
                // Null value means delete the key
                result_map.remove(key);
            } else if value.is_object() && result_map.get(key).is_some_and(|v| v.is_object()) {
                // Both are objects, recurse
                let merged = merge_patch(&result_map[key], value);
                result_map.insert(key.clone(), merged);
            } else {
                // Otherwise, set the value
                result_map.insert(key.clone(), value.clone());
            }
        }
    }

    result
}

/// Generate a patch that transforms `original` into `modified`.
fn generate_patch(original: &JsonValue, modified: &JsonValue) -> JsonValue {
    // If either is not an object, return modified (replace entirely)
    if !original.is_object() || !modified.is_object() {
        return modified.clone();
    }

    let original_map = original.as_object().unwrap();
    let modified_map = modified.as_object().unwrap();

    let mut patch = Map::new();

    // Check keys in original
    for (key, orig_value) in original_map {
        match modified_map.get(key) {
            None => {
                // Key was removed, set to null
                patch.insert(key.clone(), JsonValue::Null);
            }
            Some(mod_value) if orig_value != mod_value => {
                // Key exists but value changed
                if orig_value.is_object() && mod_value.is_object() {
                    // Both are objects, compute nested patch
                    let nested_patch = generate_patch(orig_value, mod_value);
                    if !nested_patch.as_object().map_or(true, |m| m.is_empty()) {
                        patch.insert(key.clone(), nested_patch);
                    }
                } else {
                    // Replace with new value
                    patch.insert(key.clone(), mod_value.clone());
                }
            }
            _ => {
                // Key exists with same value, no change needed
            }
        }
    }

    // Check for new keys in modified
    for (key, mod_value) in modified_map {
        if !original_map.contains_key(key) {
            patch.insert(key.clone(), mod_value.clone());
        }
    }

    JsonValue::Object(patch)
}

/// Count the number of changes in a patch.
fn count_changes(patch: &JsonValue) -> usize {
    match patch {
        JsonValue::Object(map) => {
            map.values()
                .map(|v| {
                    if v.is_object() && !v.is_null() {
                        count_changes(v)
                    } else {
                        1
                    }
                })
                .sum()
        }
        _ => 1,
    }
}

/// A delta representing bidirectional changes between two states.
///
/// Delta contains both forward and reverse patches, enabling reconstruction
/// of states in either direction. It also tracks which paths were affected.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Delta {
    /// Patch to transform original into modified.
    pub forward: MergePatch,
    /// Patch to transform modified back into original.
    pub reverse: MergePatch,
    /// List of affected property paths (e.g., "a", "b.x", "b.y").
    pub affected_paths: Vec<String>,
}

impl Delta {
    /// Compute a delta between two JSON values.
    pub fn compute(original: &JsonValue, modified: &JsonValue) -> Self {
        let forward = MergePatch::from_diff(original, modified);
        let reverse = MergePatch::from_diff(modified, original);
        let affected_paths = collect_affected_paths(&forward.patch, "");

        Self {
            forward,
            reverse,
            affected_paths,
        }
    }

    /// Apply the forward patch to transform original into modified.
    pub fn apply_forward(&self, state: &JsonValue) -> JsonValue {
        self.forward.apply(state)
    }

    /// Apply the reverse patch to transform modified back into original.
    pub fn apply_reverse(&self, state: &JsonValue) -> JsonValue {
        self.reverse.apply(state)
    }

    /// Check if this delta represents no changes.
    pub fn is_empty(&self) -> bool {
        self.forward.is_empty()
    }

    /// Get the list of affected paths.
    pub fn affected_keys(&self) -> &[String] {
        &self.affected_paths
    }

    /// Check if a specific path was affected by this delta.
    ///
    /// This checks for exact matches and hierarchical relationships.
    /// For example, if "b.y" is affected, `affects_path("b")` returns true.
    pub fn affects_path(&self, path: &str) -> bool {
        self.affected_paths.iter().any(|p| {
            // Exact match
            p == path
            // Or path is a parent of an affected path (e.g., asking about "b" when "b.y" is affected)
            || p.starts_with(&format!("{}.", path))
        })
    }

    /// Get the number of changes in this delta.
    pub fn change_count(&self) -> usize {
        self.forward.change_count()
    }
}

/// Collect all affected paths from a patch.
///
/// Only leaf paths are collected - intermediate object paths are skipped so
/// that `affects_path` can correctly distinguish between affected and unaffected
/// sub-paths.
fn collect_affected_paths(patch: &JsonValue, prefix: &str) -> Vec<String> {
    let mut paths = Vec::new();

    if let JsonValue::Object(map) = patch {
        for (key, value) in map {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{}.{}", prefix, key)
            };

            // Recurse into nested objects (but not null which indicates deletion)
            if value.is_object() && !value.is_null() {
                // Don't add this path - only add the leaf paths from recursion
                paths.extend(collect_affected_paths(value, &path));
            } else {
                // Add leaf paths (primitives, arrays, or null deletions)
                paths.push(path);
            }
        }
    }

    paths
}

/// Encoder for managing delta chains.
///
/// DeltaEncoder handles encoding sequences of states into a base state
/// plus deltas, and decoding states back from the chain.
#[derive(Debug, Clone)]
pub struct DeltaEncoder {
    /// Maximum length of a delta chain before creating a new snapshot.
    max_chain_length: usize,
}

impl DeltaEncoder {
    /// Create a new delta encoder with specified max chain length.
    pub fn new(max_chain_length: usize) -> Self {
        Self { max_chain_length }
    }

    /// Get the maximum chain length.
    pub fn max_chain_length(&self) -> usize {
        self.max_chain_length
    }

    /// Encode a sequence of states into a base state plus deltas.
    ///
    /// Returns the first state as the base, and a sequence of deltas
    /// that transform each state into the next.
    pub fn encode_chain(&self, states: &[JsonValue]) -> TemporalResult<(JsonValue, Vec<Delta>)> {
        if states.is_empty() {
            return Err(TemporalError::DeltaComputationFailed(
                "Empty state list".into(),
            ));
        }

        let base = states[0].clone();
        let mut deltas = Vec::with_capacity(states.len().saturating_sub(1));

        for i in 1..states.len() {
            let delta = Delta::compute(&states[i - 1], &states[i]);
            deltas.push(delta);
        }

        Ok((base, deltas))
    }

    /// Decode the state at a specific index in the chain.
    ///
    /// Index 0 returns the base state, index 1 applies the first delta, etc.
    pub fn decode_at_index(
        &self,
        base: &JsonValue,
        deltas: &[Delta],
        index: usize,
    ) -> TemporalResult<JsonValue> {
        if index > deltas.len() {
            return Err(TemporalError::DeltaApplicationFailed(format!(
                "Index {} out of range (max {})",
                index,
                deltas.len()
            )));
        }

        let mut state = base.clone();
        for delta in deltas.iter().take(index) {
            state = delta.apply_forward(&state);
        }

        Ok(state)
    }

    /// Check if a new snapshot should be created based on chain length.
    pub fn should_create_snapshot(&self, chain_length: usize) -> bool {
        chain_length >= self.max_chain_length
    }

    /// Compress a chain by creating a new base at the max chain length.
    ///
    /// Returns a new base state and the remaining deltas.
    pub fn compress_chain(
        &self,
        base: &JsonValue,
        deltas: &[Delta],
    ) -> TemporalResult<(JsonValue, Vec<Delta>)> {
        if deltas.len() <= self.max_chain_length {
            return Ok((base.clone(), deltas.to_vec()));
        }

        // Create new base at the max chain length position
        let new_base = self.decode_at_index(base, deltas, self.max_chain_length)?;
        let remaining_deltas = deltas[self.max_chain_length..].to_vec();

        Ok((new_base, remaining_deltas))
    }

    /// Decode all states from a base and delta chain.
    pub fn decode_all(&self, base: &JsonValue, deltas: &[Delta]) -> TemporalResult<Vec<JsonValue>> {
        let mut states = Vec::with_capacity(deltas.len() + 1);
        let mut current = base.clone();

        states.push(current.clone());
        for delta in deltas {
            current = delta.apply_forward(&current);
            states.push(current.clone());
        }

        Ok(states)
    }
}

impl Default for DeltaEncoder {
    fn default() -> Self {
        Self::new(crate::MAX_DELTA_CHAIN_LENGTH)
    }
}

/// A delta for a single component.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ComponentDelta {
    /// The component type name.
    pub component_type: String,
    /// The delta for this component's data.
    pub delta: Delta,
}

impl ComponentDelta {
    /// Create a new component delta.
    pub fn new(component_type: String, delta: Delta) -> Self {
        Self {
            component_type,
            delta,
        }
    }

    /// Check if this component delta is empty.
    pub fn is_empty(&self) -> bool {
        self.delta.is_empty()
    }
}

/// A delta representing changes to an entity's components.
///
/// Tracks per-component changes as well as added and removed components.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct EntityDelta {
    /// Deltas for components that were modified.
    pub component_deltas: Vec<ComponentDelta>,
    /// Components that were added.
    pub added_components: Vec<String>,
    /// Components that were removed.
    pub removed_components: Vec<String>,
}

impl EntityDelta {
    /// Compute an entity delta between two component maps.
    pub fn compute(
        original: &BTreeMap<String, JsonValue>,
        modified: &BTreeMap<String, JsonValue>,
    ) -> Self {
        let mut component_deltas = Vec::new();
        let mut added_components = Vec::new();
        let mut removed_components = Vec::new();

        // Check for modified and removed components
        for (comp_type, orig_value) in original {
            match modified.get(comp_type) {
                Some(mod_value) if orig_value != mod_value => {
                    // Component was modified
                    component_deltas.push(ComponentDelta {
                        component_type: comp_type.clone(),
                        delta: Delta::compute(orig_value, mod_value),
                    });
                }
                None => {
                    // Component was removed
                    removed_components.push(comp_type.clone());
                }
                _ => {
                    // Component unchanged
                }
            }
        }

        // Check for added components
        for comp_type in modified.keys() {
            if !original.contains_key(comp_type) {
                added_components.push(comp_type.clone());
            }
        }

        // Sort for consistent ordering
        added_components.sort();
        removed_components.sort();

        Self {
            component_deltas,
            added_components,
            removed_components,
        }
    }

    /// Check if this entity delta represents no changes.
    pub fn is_empty(&self) -> bool {
        self.component_deltas.is_empty()
            && self.added_components.is_empty()
            && self.removed_components.is_empty()
    }

    /// Apply this delta to transform original components into modified state.
    ///
    /// Note: For added components, the values must be provided from `modified`.
    pub fn apply(
        &self,
        state: &BTreeMap<String, JsonValue>,
        modified: &BTreeMap<String, JsonValue>,
    ) -> BTreeMap<String, JsonValue> {
        let mut result = state.clone();

        // Remove components
        for removed in &self.removed_components {
            result.remove(removed);
        }

        // Add new components
        for added in &self.added_components {
            if let Some(value) = modified.get(added) {
                result.insert(added.clone(), value.clone());
            }
        }

        // Apply component deltas
        for comp_delta in &self.component_deltas {
            if let Some(current) = result.get(&comp_delta.component_type) {
                let updated = comp_delta.delta.apply_forward(current);
                result.insert(comp_delta.component_type.clone(), updated);
            }
        }

        result
    }

    /// Get the total number of changes across all components.
    pub fn total_changes(&self) -> usize {
        let delta_changes: usize = self
            .component_deltas
            .iter()
            .map(|cd| cd.delta.change_count())
            .sum();
        delta_changes + self.added_components.len() + self.removed_components.len()
    }

    /// Get all affected component types.
    pub fn affected_components(&self) -> Vec<&str> {
        let mut components: Vec<&str> = self
            .component_deltas
            .iter()
            .map(|cd| cd.component_type.as_str())
            .chain(self.added_components.iter().map(|s| s.as_str()))
            .chain(self.removed_components.iter().map(|s| s.as_str()))
            .collect();
        components.sort();
        components.dedup();
        components
    }
}

// ============================================================================
// Legacy API support (for backward compatibility)
// ============================================================================

/// Legacy delta structure with checkpoint reference.
///
/// This maintains backward compatibility with existing code.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointDelta {
    /// Checkpoint this delta is based on.
    pub base_checkpoint_id: CheckpointId,
    /// Timestamp of this delta.
    pub timestamp: Timestamp,
    /// The JSON merge patch representing the changes.
    pub patch: JsonValue,
    /// Position in the delta chain (0 = first delta after checkpoint).
    pub chain_position: u32,
}

impl CheckpointDelta {
    /// Create a new checkpoint delta.
    pub fn new(
        base_checkpoint_id: CheckpointId,
        timestamp: Timestamp,
        patch: JsonValue,
        chain_position: u32,
    ) -> Self {
        Self {
            base_checkpoint_id,
            timestamp,
            patch,
            chain_position,
        }
    }

    /// Check if this delta represents no changes.
    pub fn is_empty(&self) -> bool {
        match &self.patch {
            JsonValue::Object(map) => map.is_empty(),
            JsonValue::Null => true,
            _ => false,
        }
    }

    /// Apply this delta's patch to a target.
    pub fn apply(&self, target: &JsonValue) -> JsonValue {
        merge_patch(target, &self.patch)
    }
}

/// Encoder/decoder for JSON merge patches (legacy API).
#[derive(Debug, Default)]
pub struct MergePatchEncoder;

impl MergePatchEncoder {
    /// Create a new encoder.
    pub fn new() -> Self {
        Self
    }

    /// Compute the merge patch between two JSON values.
    pub fn compute_patch(&self, source: &JsonValue, target: &JsonValue) -> JsonValue {
        generate_patch(source, target)
    }

    /// Apply a merge patch to a JSON value.
    pub fn apply_patch(&self, source: &JsonValue, patch: &JsonValue) -> TemporalResult<JsonValue> {
        Ok(merge_patch(source, patch))
    }
}

/// Computes the difference between entity states (legacy API).
pub fn compute_delta(
    base: &[u8],
    current: &[u8],
    base_checkpoint_id: CheckpointId,
    timestamp: Timestamp,
    chain_position: u32,
) -> TemporalResult<CheckpointDelta> {
    let base_json: JsonValue =
        serde_json::from_slice(base).map_err(|e| TemporalError::SerializationError(e.to_string()))?;
    let current_json: JsonValue = serde_json::from_slice(current)
        .map_err(|e| TemporalError::SerializationError(e.to_string()))?;

    let patch = generate_patch(&base_json, &current_json);

    Ok(CheckpointDelta::new(
        base_checkpoint_id,
        timestamp,
        patch,
        chain_position,
    ))
}

/// Applies a delta to reconstruct state (legacy API).
pub fn apply_delta(base: &[u8], delta: &CheckpointDelta) -> TemporalResult<Vec<u8>> {
    let base_json: JsonValue =
        serde_json::from_slice(base).map_err(|e| TemporalError::SerializationError(e.to_string()))?;

    let result = merge_patch(&base_json, &delta.patch);

    serde_json::to_vec(&result).map_err(|e| TemporalError::SerializationError(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // ========================================================================
    // MergePatch tests
    // ========================================================================

    #[test]
    fn test_merge_patch_new() {
        let patch = MergePatch::new(json!({"a": 1}));
        assert_eq!(patch.patch, json!({"a": 1}));
    }

    #[test]
    fn test_merge_patch_empty() {
        let patch = MergePatch::empty();
        assert!(patch.is_empty());
        assert_eq!(patch.patch, json!({}));
    }

    #[test]
    fn test_merge_patch_is_empty() {
        assert!(MergePatch::new(json!({})).is_empty());
        assert!(!MergePatch::new(json!({"a": 1})).is_empty());
        assert!(!MergePatch::new(json!(null)).is_empty());
    }

    #[test]
    fn test_merge_patch_basic() {
        // RFC 7396 example
        let original = json!({"a": 1, "b": 2, "c": 3});
        let patch = MergePatch::new(json!({"a": null, "b": 5, "d": 4}));

        let result = patch.apply(&original);

        assert_eq!(result, json!({"b": 5, "c": 3, "d": 4}));
    }

    #[test]
    fn test_merge_patch_nested() {
        // Nested object merge
        let original = json!({"a": {"x": 1, "y": 2}});
        let patch = MergePatch::new(json!({"a": {"y": 3, "z": 4}}));

        let result = patch.apply(&original);

        assert_eq!(result, json!({"a": {"x": 1, "y": 3, "z": 4}}));
    }

    #[test]
    fn test_merge_patch_replace_non_object() {
        // Non-object patch replaces entirely
        let original = json!({"a": 1});
        let patch = MergePatch::new(json!("string"));

        let result = patch.apply(&original);

        assert_eq!(result, json!("string"));
    }

    #[test]
    fn test_merge_patch_target_not_object() {
        // When target is not an object, treat as empty object
        let original = json!("string");
        let patch = MergePatch::new(json!({"a": 1}));

        let result = patch.apply(&original);

        assert_eq!(result, json!({"a": 1}));
    }

    #[test]
    fn test_patch_generation() {
        let original = json!({"a": 1, "b": 2, "c": 3});
        let modified = json!({"a": 1, "b": 5, "d": 4});

        let patch = MergePatch::from_diff(&original, &modified);

        assert_eq!(patch.patch, json!({"b": 5, "c": null, "d": 4}));
    }

    #[test]
    fn test_patch_generation_nested() {
        let original = json!({"obj": {"a": 1, "b": 2}});
        let modified = json!({"obj": {"a": 1, "c": 3}});

        let patch = MergePatch::from_diff(&original, &modified);

        assert_eq!(patch.patch, json!({"obj": {"b": null, "c": 3}}));
    }

    #[test]
    fn test_patch_generation_no_changes() {
        let original = json!({"a": 1, "b": 2});
        let modified = json!({"a": 1, "b": 2});

        let patch = MergePatch::from_diff(&original, &modified);

        assert!(patch.is_empty());
    }

    #[test]
    fn test_merge_patch_change_count() {
        let patch = MergePatch::new(json!({"a": 1, "b": 2, "c": {"x": 1, "y": 2}}));
        assert_eq!(patch.change_count(), 4); // a, b, c.x, c.y
    }

    // ========================================================================
    // Delta tests
    // ========================================================================

    #[test]
    fn test_delta_compute() {
        let original = json!({"x": 10, "y": 20});
        let modified = json!({"x": 15, "y": 20});

        let delta = Delta::compute(&original, &modified);

        assert!(!delta.is_empty());
        assert!(delta.affects_path("x"));
        assert!(!delta.affects_path("y"));
    }

    #[test]
    fn test_delta_roundtrip() {
        let original = json!({"x": 10, "y": 20, "z": {"a": 1}});
        let modified = json!({"x": 15, "y": 20, "z": {"a": 2, "b": 3}});

        let delta = Delta::compute(&original, &modified);

        let forward_result = delta.apply_forward(&original);
        assert_eq!(forward_result, modified);

        let reverse_result = delta.apply_reverse(&modified);
        assert_eq!(reverse_result, original);
    }

    #[test]
    fn test_delta_is_empty() {
        let original = json!({"a": 1});
        let modified = json!({"a": 1});

        let delta = Delta::compute(&original, &modified);

        assert!(delta.is_empty());
    }

    #[test]
    fn test_affected_paths() {
        let original = json!({"a": 1, "b": {"x": 1, "y": 2}});
        let modified = json!({"a": 2, "b": {"x": 1, "y": 3}});

        let delta = Delta::compute(&original, &modified);

        assert!(delta.affects_path("a"));
        assert!(delta.affects_path("b"));
        assert!(delta.affects_path("b.y"));
        assert!(!delta.affects_path("b.x"));
        assert!(!delta.affects_path("c"));
    }

    #[test]
    fn test_delta_affected_keys() {
        let original = json!({"a": 1, "b": 2});
        let modified = json!({"a": 1, "c": 3});

        let delta = Delta::compute(&original, &modified);
        let keys = delta.affected_keys();

        assert!(keys.contains(&"b".to_string())); // removed
        assert!(keys.contains(&"c".to_string())); // added
        assert!(!keys.contains(&"a".to_string())); // unchanged
    }

    // ========================================================================
    // DeltaEncoder tests
    // ========================================================================

    #[test]
    fn test_delta_encoder_new() {
        let encoder = DeltaEncoder::new(50);
        assert_eq!(encoder.max_chain_length(), 50);
    }

    #[test]
    fn test_delta_encoder_default() {
        let encoder = DeltaEncoder::default();
        assert_eq!(encoder.max_chain_length(), crate::MAX_DELTA_CHAIN_LENGTH);
    }

    #[test]
    fn test_delta_chain_encode() {
        let encoder = DeltaEncoder::new(10);

        let states = vec![
            json!({"value": 1}),
            json!({"value": 2}),
            json!({"value": 3}),
            json!({"value": 4}),
        ];

        let (base, deltas) = encoder.encode_chain(&states).unwrap();

        assert_eq!(base, json!({"value": 1}));
        assert_eq!(deltas.len(), 3);
    }

    #[test]
    fn test_delta_chain_decode() {
        let encoder = DeltaEncoder::new(10);

        let states = vec![
            json!({"value": 1}),
            json!({"value": 2}),
            json!({"value": 3}),
            json!({"value": 4}),
        ];

        let (base, deltas) = encoder.encode_chain(&states).unwrap();

        // Verify each state can be reconstructed
        for (i, expected) in states.iter().enumerate() {
            let reconstructed = encoder.decode_at_index(&base, &deltas, i).unwrap();
            assert_eq!(&reconstructed, expected, "State at index {} mismatch", i);
        }
    }

    #[test]
    fn test_delta_chain_empty_error() {
        let encoder = DeltaEncoder::new(10);
        let states: Vec<JsonValue> = vec![];

        let result = encoder.encode_chain(&states);
        assert!(result.is_err());
    }

    #[test]
    fn test_delta_chain_index_out_of_range() {
        let encoder = DeltaEncoder::new(10);

        let (base, deltas) = encoder.encode_chain(&[json!({"a": 1})]).unwrap();

        let result = encoder.decode_at_index(&base, &deltas, 5);
        assert!(result.is_err());
    }

    #[test]
    fn test_should_create_snapshot() {
        let encoder = DeltaEncoder::new(5);

        assert!(!encoder.should_create_snapshot(4));
        assert!(encoder.should_create_snapshot(5));
        assert!(encoder.should_create_snapshot(6));
    }

    #[test]
    fn test_compress_chain() {
        let encoder = DeltaEncoder::new(3);

        let states = vec![
            json!({"v": 1}),
            json!({"v": 2}),
            json!({"v": 3}),
            json!({"v": 4}),
            json!({"v": 5}),
        ];

        let (base, deltas) = encoder.encode_chain(&states).unwrap();
        assert_eq!(deltas.len(), 4);

        let (new_base, remaining) = encoder.compress_chain(&base, &deltas).unwrap();

        // New base should be state at index 3
        assert_eq!(new_base, json!({"v": 4}));
        // Remaining should have 1 delta (4 -> 5)
        assert_eq!(remaining.len(), 1);
    }

    #[test]
    fn test_compress_chain_short() {
        let encoder = DeltaEncoder::new(10);

        let states = vec![json!({"v": 1}), json!({"v": 2}), json!({"v": 3})];

        let (base, deltas) = encoder.encode_chain(&states).unwrap();
        let (new_base, remaining) = encoder.compress_chain(&base, &deltas).unwrap();

        // No compression needed
        assert_eq!(new_base, base);
        assert_eq!(remaining.len(), deltas.len());
    }

    #[test]
    fn test_decode_all() {
        let encoder = DeltaEncoder::new(10);

        let original_states = vec![
            json!({"a": 1}),
            json!({"a": 2}),
            json!({"a": 3, "b": 1}),
        ];

        let (base, deltas) = encoder.encode_chain(&original_states).unwrap();
        let decoded = encoder.decode_all(&base, &deltas).unwrap();

        assert_eq!(decoded, original_states);
    }

    // ========================================================================
    // EntityDelta tests
    // ========================================================================

    #[test]
    fn test_entity_delta_compute() {
        let mut original = BTreeMap::new();
        original.insert("Position".to_string(), json!({"x": 0, "y": 0}));
        original.insert("Health".to_string(), json!({"current": 100}));

        let mut modified = BTreeMap::new();
        modified.insert("Position".to_string(), json!({"x": 10, "y": 0}));
        modified.insert("Velocity".to_string(), json!({"vx": 1, "vy": 0}));

        let delta = EntityDelta::compute(&original, &modified);

        assert_eq!(delta.component_deltas.len(), 1); // Position modified
        assert_eq!(delta.added_components, vec!["Velocity"]);
        assert_eq!(delta.removed_components, vec!["Health"]);
    }

    #[test]
    fn test_entity_delta_is_empty() {
        let mut state = BTreeMap::new();
        state.insert("A".to_string(), json!({"v": 1}));

        let delta = EntityDelta::compute(&state, &state);
        assert!(delta.is_empty());
    }

    #[test]
    fn test_entity_delta_apply() {
        let mut original = BTreeMap::new();
        original.insert("Position".to_string(), json!({"x": 0, "y": 0}));
        original.insert("Health".to_string(), json!({"current": 100}));

        let mut modified = BTreeMap::new();
        modified.insert("Position".to_string(), json!({"x": 10, "y": 0}));
        modified.insert("Velocity".to_string(), json!({"vx": 1, "vy": 0}));

        let delta = EntityDelta::compute(&original, &modified);
        let result = delta.apply(&original, &modified);

        assert_eq!(result.get("Position"), Some(&json!({"x": 10, "y": 0})));
        assert_eq!(result.get("Velocity"), Some(&json!({"vx": 1, "vy": 0})));
        assert!(result.get("Health").is_none());
    }

    #[test]
    fn test_entity_delta_total_changes() {
        let mut original = BTreeMap::new();
        original.insert("A".to_string(), json!({"x": 1, "y": 2}));
        original.insert("B".to_string(), json!({"v": 1}));

        let mut modified = BTreeMap::new();
        modified.insert("A".to_string(), json!({"x": 2, "y": 2}));
        modified.insert("C".to_string(), json!({"w": 1}));

        let delta = EntityDelta::compute(&original, &modified);

        // 1 change in A.x + 1 removed (B) + 1 added (C) = 3
        assert_eq!(delta.total_changes(), 3);
    }

    #[test]
    fn test_entity_delta_affected_components() {
        let mut original = BTreeMap::new();
        original.insert("A".to_string(), json!({"v": 1}));
        original.insert("B".to_string(), json!({"v": 1}));

        let mut modified = BTreeMap::new();
        modified.insert("A".to_string(), json!({"v": 2}));
        modified.insert("C".to_string(), json!({"v": 1}));

        let delta = EntityDelta::compute(&original, &modified);
        let affected = delta.affected_components();

        assert!(affected.contains(&"A")); // modified
        assert!(affected.contains(&"B")); // removed
        assert!(affected.contains(&"C")); // added
    }

    // ========================================================================
    // Legacy API tests
    // ========================================================================

    #[test]
    fn test_checkpoint_delta_new() {
        let delta = CheckpointDelta::new(
            CheckpointId::new(1),
            Timestamp::from_millis(1000),
            json!({"x": 10}),
            0,
        );
        assert_eq!(delta.base_checkpoint_id, CheckpointId::new(1));
        assert_eq!(delta.chain_position, 0);
    }

    #[test]
    fn test_checkpoint_delta_is_empty() {
        let empty = CheckpointDelta::new(
            CheckpointId::new(1),
            Timestamp::from_millis(1000),
            json!({}),
            0,
        );
        assert!(empty.is_empty());

        let non_empty = CheckpointDelta::new(
            CheckpointId::new(1),
            Timestamp::from_millis(1000),
            json!({"x": 10}),
            0,
        );
        assert!(!non_empty.is_empty());
    }

    #[test]
    fn test_merge_patch_encoder_compute() {
        let encoder = MergePatchEncoder::new();

        let source = json!({"a": 1, "b": 2});
        let target = json!({"a": 1, "b": 3, "c": 4});
        let patch = encoder.compute_patch(&source, &target);

        assert_eq!(patch, json!({"b": 3, "c": 4}));
    }

    #[test]
    fn test_merge_patch_encoder_apply() {
        let encoder = MergePatchEncoder::new();

        let source = json!({"a": 1, "b": 2});
        let patch = json!({"b": 3, "c": 4});
        let result = encoder.apply_patch(&source, &patch).unwrap();

        assert_eq!(result, json!({"a": 1, "b": 3, "c": 4}));
    }

    #[test]
    fn test_merge_patch_encoder_delete() {
        let encoder = MergePatchEncoder::new();

        let source = json!({"a": 1, "b": 2});
        let patch = json!({"b": null});
        let result = encoder.apply_patch(&source, &patch).unwrap();

        assert_eq!(result, json!({"a": 1}));
    }

    #[test]
    fn test_compute_and_apply_delta() {
        let base = serde_json::to_vec(&json!({"x": 1, "y": 2})).unwrap();
        let current = serde_json::to_vec(&json!({"x": 1, "y": 3, "z": 4})).unwrap();

        let delta = compute_delta(
            &base,
            &current,
            CheckpointId::new(1),
            Timestamp::from_millis(1000),
            0,
        )
        .unwrap();

        let reconstructed = apply_delta(&base, &delta).unwrap();
        let reconstructed_json: JsonValue = serde_json::from_slice(&reconstructed).unwrap();

        assert_eq!(reconstructed_json, json!({"x": 1, "y": 3, "z": 4}));
    }

    #[test]
    fn test_component_delta_new() {
        let delta = Delta::compute(&json!({"x": 1}), &json!({"x": 2}));
        let comp_delta = ComponentDelta::new("Position".to_string(), delta);

        assert_eq!(comp_delta.component_type, "Position");
        assert!(!comp_delta.is_empty());
    }
}
