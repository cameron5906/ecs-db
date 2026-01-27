//! Delta encoding using JSONB merge-patch.
//!
//! Deltas represent the changes between entity states, stored as JSON merge
//! patches (RFC 7386). This allows efficient storage of incremental changes
//! instead of full state snapshots.
//!
//! This module will be fully implemented in TICKET-12-005.

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::error::{CheckpointId, TemporalError, TemporalResult};
use crate::Timestamp;

/// A delta representing changes between two entity states.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Delta {
    /// Checkpoint this delta is based on.
    pub base_checkpoint_id: CheckpointId,
    /// Timestamp of this delta.
    pub timestamp: Timestamp,
    /// The JSON merge patch representing the changes.
    pub patch: JsonValue,
    /// Position in the delta chain (0 = first delta after checkpoint).
    pub chain_position: u32,
}

impl Delta {
    /// Create a new delta.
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
}

/// Encoder/decoder for JSON merge patches.
#[derive(Debug, Default)]
pub struct MergePatchEncoder;

impl MergePatchEncoder {
    /// Create a new encoder.
    pub fn new() -> Self {
        Self
    }

    /// Compute the merge patch between two JSON values.
    ///
    /// Returns a patch that, when applied to `source`, produces `target`.
    pub fn compute_patch(&self, source: &JsonValue, target: &JsonValue) -> JsonValue {
        Self::diff(source, target)
    }

    /// Apply a merge patch to a JSON value.
    pub fn apply_patch(&self, source: &JsonValue, patch: &JsonValue) -> TemporalResult<JsonValue> {
        let mut result = source.clone();
        Self::merge(&mut result, patch);
        Ok(result)
    }

    fn diff(source: &JsonValue, target: &JsonValue) -> JsonValue {
        match (source, target) {
            (JsonValue::Object(src), JsonValue::Object(tgt)) => {
                let mut patch = serde_json::Map::new();

                for (key, tgt_val) in tgt {
                    match src.get(key) {
                        Some(src_val) if src_val != tgt_val => {
                            let nested = Self::diff(src_val, tgt_val);
                            if !nested.is_null()
                                || !matches!(nested, JsonValue::Object(ref m) if m.is_empty())
                            {
                                patch.insert(key.clone(), nested);
                            }
                        }
                        None => {
                            patch.insert(key.clone(), tgt_val.clone());
                        }
                        _ => {}
                    }
                }

                for key in src.keys() {
                    if !tgt.contains_key(key) {
                        patch.insert(key.clone(), JsonValue::Null);
                    }
                }

                if patch.is_empty() && source == target {
                    JsonValue::Object(serde_json::Map::new())
                } else {
                    JsonValue::Object(patch)
                }
            }
            _ if source == target => JsonValue::Object(serde_json::Map::new()),
            _ => target.clone(),
        }
    }

    fn merge(target: &mut JsonValue, patch: &JsonValue) {
        match patch {
            JsonValue::Object(patch_obj) => {
                if !target.is_object() {
                    *target = JsonValue::Object(serde_json::Map::new());
                }
                if let JsonValue::Object(target_obj) = target {
                    for (key, value) in patch_obj {
                        if value.is_null() {
                            target_obj.remove(key);
                        } else if let Some(existing) = target_obj.get_mut(key) {
                            Self::merge(existing, value);
                        } else {
                            target_obj.insert(key.clone(), value.clone());
                        }
                    }
                }
            }
            _ => {
                *target = patch.clone();
            }
        }
    }
}

/// Computes the difference between entity states.
pub fn compute_delta(
    base: &[u8],
    current: &[u8],
    base_checkpoint_id: CheckpointId,
    timestamp: Timestamp,
    chain_position: u32,
) -> TemporalResult<Delta> {
    let base_json: JsonValue = serde_json::from_slice(base)
        .map_err(|e| TemporalError::SerializationError(e.to_string()))?;
    let current_json: JsonValue = serde_json::from_slice(current)
        .map_err(|e| TemporalError::SerializationError(e.to_string()))?;

    let encoder = MergePatchEncoder::new();
    let patch = encoder.compute_patch(&base_json, &current_json);

    Ok(Delta::new(base_checkpoint_id, timestamp, patch, chain_position))
}

/// Applies a delta to reconstruct state.
pub fn apply_delta(base: &[u8], delta: &Delta) -> TemporalResult<Vec<u8>> {
    let base_json: JsonValue = serde_json::from_slice(base)
        .map_err(|e| TemporalError::SerializationError(e.to_string()))?;

    let encoder = MergePatchEncoder::new();
    let result = encoder.apply_patch(&base_json, &delta.patch)?;

    serde_json::to_vec(&result).map_err(|e| TemporalError::SerializationError(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_delta_new() {
        let delta = Delta::new(
            CheckpointId::new(1),
            Timestamp::from_millis(1000),
            json!({"x": 10}),
            0,
        );
        assert_eq!(delta.base_checkpoint_id, CheckpointId::new(1));
        assert_eq!(delta.chain_position, 0);
    }

    #[test]
    fn test_delta_is_empty() {
        let empty = Delta::new(
            CheckpointId::new(1),
            Timestamp::from_millis(1000),
            json!({}),
            0,
        );
        assert!(empty.is_empty());

        let non_empty = Delta::new(
            CheckpointId::new(1),
            Timestamp::from_millis(1000),
            json!({"x": 10}),
            0,
        );
        assert!(!non_empty.is_empty());
    }

    #[test]
    fn test_merge_patch_compute() {
        let encoder = MergePatchEncoder::new();

        let source = json!({"a": 1, "b": 2});
        let target = json!({"a": 1, "b": 3, "c": 4});
        let patch = encoder.compute_patch(&source, &target);

        assert_eq!(patch, json!({"b": 3, "c": 4}));
    }

    #[test]
    fn test_merge_patch_apply() {
        let encoder = MergePatchEncoder::new();

        let source = json!({"a": 1, "b": 2});
        let patch = json!({"b": 3, "c": 4});
        let result = encoder.apply_patch(&source, &patch).unwrap();

        assert_eq!(result, json!({"a": 1, "b": 3, "c": 4}));
    }

    #[test]
    fn test_merge_patch_delete() {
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
}
