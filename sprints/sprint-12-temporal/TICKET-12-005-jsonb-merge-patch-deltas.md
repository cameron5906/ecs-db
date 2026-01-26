# TICKET-12-005: JSONB Merge-Patch Deltas

## Metadata
- **Sprint:** 12
- **Priority:** P1
- **Complexity:** M
- **Depends On:** TICKET-12-001
- **Blocks:** TICKET-12-006, TICKET-12-008

## Description
Implement JSONB merge-patch deltas according to RFC 7396 for efficient storage of incremental changes between entity states. Instead of storing full snapshots, deltas capture only the differences, reducing storage requirements and enabling efficient change reconstruction.

## Acceptance Criteria
- [ ] RFC 7396 compliant merge-patch generation
- [ ] Delta application to reconstruct states
- [ ] Null handling for property deletion
- [ ] Nested object support
- [ ] Delta chain compression
- [ ] Round-trip verification

## Technical Details

### RFC 7396 Merge Patch
```
RFC 7396 JSON Merge Patch Rules:

1. If patch is not an object, replace target entirely
2. For each key in patch:
   - If value is null, remove key from target
   - If value is object and target[key] is object, recurse
   - Otherwise, set target[key] = patch[key]

Examples:
  Original: {"a": 1, "b": 2, "c": 3}
  Patch:    {"a": null, "b": 5, "d": 4}
  Result:   {"b": 5, "c": 3, "d": 4}

  Original: {"a": {"x": 1, "y": 2}}
  Patch:    {"a": {"y": 3, "z": 4}}
  Result:   {"a": {"x": 1, "y": 3, "z": 4}}
```

### Data Structures
```rust
// ecsdb-temporal/src/delta.rs

use crate::error::{TemporalError, TemporalResult};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergePatch {
    pub patch: JsonValue,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Delta {
    pub forward: MergePatch,
    pub reverse: MergePatch,
    pub affected_paths: Vec<String>,
}

impl MergePatch {
    pub fn new(patch: JsonValue) -> Self {
        Self { patch }
    }

    pub fn empty() -> Self {
        Self {
            patch: JsonValue::Object(Map::new()),
        }
    }

    pub fn is_empty(&self) -> bool {
        match &self.patch {
            JsonValue::Object(map) => map.is_empty(),
            _ => false,
        }
    }

    pub fn apply(&self, target: &JsonValue) -> JsonValue {
        merge_patch(target, &self.patch)
    }

    pub fn from_diff(original: &JsonValue, modified: &JsonValue) -> Self {
        Self {
            patch: generate_patch(original, modified),
        }
    }
}

fn merge_patch(target: &JsonValue, patch: &JsonValue) -> JsonValue {
    if !patch.is_object() {
        return patch.clone();
    }

    let mut result = match target {
        JsonValue::Object(map) => JsonValue::Object(map.clone()),
        _ => JsonValue::Object(Map::new()),
    };

    if let (JsonValue::Object(result_map), JsonValue::Object(patch_map)) =
        (&mut result, patch)
    {
        for (key, value) in patch_map {
            if value.is_null() {
                result_map.remove(key);
            } else if value.is_object() && result_map.get(key).map_or(false, |v| v.is_object()) {
                let merged = merge_patch(&result_map[key], value);
                result_map.insert(key.clone(), merged);
            } else {
                result_map.insert(key.clone(), value.clone());
            }
        }
    }

    result
}

fn generate_patch(original: &JsonValue, modified: &JsonValue) -> JsonValue {
    if !original.is_object() || !modified.is_object() {
        return modified.clone();
    }

    let original_map = original.as_object().unwrap();
    let modified_map = modified.as_object().unwrap();

    let mut patch = Map::new();

    for (key, orig_value) in original_map {
        match modified_map.get(key) {
            None => {
                patch.insert(key.clone(), JsonValue::Null);
            }
            Some(mod_value) if orig_value != mod_value => {
                if orig_value.is_object() && mod_value.is_object() {
                    let nested_patch = generate_patch(orig_value, mod_value);
                    if !nested_patch.as_object().map_or(true, |m| m.is_empty()) {
                        patch.insert(key.clone(), nested_patch);
                    }
                } else {
                    patch.insert(key.clone(), mod_value.clone());
                }
            }
            _ => {}
        }
    }

    for (key, mod_value) in modified_map {
        if !original_map.contains_key(key) {
            patch.insert(key.clone(), mod_value.clone());
        }
    }

    JsonValue::Object(patch)
}
```

### Delta Operations
```rust
// ecsdb-temporal/src/delta.rs (continued)

impl Delta {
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

    pub fn apply_forward(&self, state: &JsonValue) -> JsonValue {
        self.forward.apply(state)
    }

    pub fn apply_reverse(&self, state: &JsonValue) -> JsonValue {
        self.reverse.apply(state)
    }

    pub fn is_empty(&self) -> bool {
        self.forward.is_empty()
    }

    pub fn affected_keys(&self) -> &[String] {
        &self.affected_paths
    }

    pub fn affects_path(&self, path: &str) -> bool {
        self.affected_paths.iter().any(|p| {
            p == path || p.starts_with(&format!("{}.", path)) || path.starts_with(&format!("{}.", p))
        })
    }
}

fn collect_affected_paths(patch: &JsonValue, prefix: &str) -> Vec<String> {
    let mut paths = Vec::new();

    if let JsonValue::Object(map) = patch {
        for (key, value) in map {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{}.{}", prefix, key)
            };

            paths.push(path.clone());

            if value.is_object() && !value.is_null() {
                paths.extend(collect_affected_paths(value, &path));
            }
        }
    }

    paths
}
```

### Delta Encoder
```rust
// ecsdb-temporal/src/delta.rs (continued)

use std::collections::VecDeque;

pub struct DeltaEncoder {
    max_chain_length: usize,
}

impl DeltaEncoder {
    pub fn new(max_chain_length: usize) -> Self {
        Self { max_chain_length }
    }

    pub fn encode_chain(
        &self,
        states: &[JsonValue],
    ) -> TemporalResult<(JsonValue, Vec<Delta>)> {
        if states.is_empty() {
            return Err(TemporalError::DeltaComputationFailed("Empty state list".into()));
        }

        let base = states[0].clone();
        let mut deltas = Vec::with_capacity(states.len() - 1);

        for i in 1..states.len() {
            let delta = Delta::compute(&states[i - 1], &states[i]);
            deltas.push(delta);
        }

        Ok((base, deltas))
    }

    pub fn decode_at_index(
        &self,
        base: &JsonValue,
        deltas: &[Delta],
        index: usize,
    ) -> TemporalResult<JsonValue> {
        if index > deltas.len() {
            return Err(TemporalError::DeltaApplicationFailed(
                format!("Index {} out of range (max {})", index, deltas.len())
            ));
        }

        let mut state = base.clone();
        for delta in deltas.iter().take(index) {
            state = delta.apply_forward(&state);
        }

        Ok(state)
    }

    pub fn should_create_snapshot(&self, chain_length: usize) -> bool {
        chain_length >= self.max_chain_length
    }

    pub fn compress_chain(
        &self,
        base: &JsonValue,
        deltas: &[Delta],
    ) -> TemporalResult<(JsonValue, Vec<Delta>)> {
        if deltas.len() <= self.max_chain_length {
            return Ok((base.clone(), deltas.to_vec()));
        }

        let new_base = self.decode_at_index(base, deltas, self.max_chain_length)?;
        let remaining_deltas = deltas[self.max_chain_length..].to_vec();

        Ok((new_base, remaining_deltas))
    }
}

impl Default for DeltaEncoder {
    fn default() -> Self {
        Self::new(crate::MAX_DELTA_CHAIN_LENGTH)
    }
}
```

### Component-Level Deltas
```rust
// ecsdb-temporal/src/delta.rs (continued)

use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentDelta {
    pub component_type: String,
    pub delta: Delta,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityDelta {
    pub component_deltas: Vec<ComponentDelta>,
    pub added_components: Vec<String>,
    pub removed_components: Vec<String>,
}

impl EntityDelta {
    pub fn compute(
        original: &BTreeMap<String, JsonValue>,
        modified: &BTreeMap<String, JsonValue>,
    ) -> Self {
        let mut component_deltas = Vec::new();
        let mut added_components = Vec::new();
        let mut removed_components = Vec::new();

        for (comp_type, orig_value) in original {
            match modified.get(comp_type) {
                Some(mod_value) if orig_value != mod_value => {
                    component_deltas.push(ComponentDelta {
                        component_type: comp_type.clone(),
                        delta: Delta::compute(orig_value, mod_value),
                    });
                }
                None => {
                    removed_components.push(comp_type.clone());
                }
                _ => {}
            }
        }

        for comp_type in modified.keys() {
            if !original.contains_key(comp_type) {
                added_components.push(comp_type.clone());
            }
        }

        Self {
            component_deltas,
            added_components,
            removed_components,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.component_deltas.is_empty()
            && self.added_components.is_empty()
            && self.removed_components.is_empty()
    }

    pub fn apply(
        &self,
        state: &BTreeMap<String, JsonValue>,
        modified: &BTreeMap<String, JsonValue>,
    ) -> BTreeMap<String, JsonValue> {
        let mut result = state.clone();

        for removed in &self.removed_components {
            result.remove(removed);
        }

        for added in &self.added_components {
            if let Some(value) = modified.get(added) {
                result.insert(added.clone(), value.clone());
            }
        }

        for comp_delta in &self.component_deltas {
            if let Some(current) = result.get(&comp_delta.component_type) {
                let updated = comp_delta.delta.apply_forward(current);
                result.insert(comp_delta.component_type.clone(), updated);
            }
        }

        result
    }
}
```

## Files to Create/Modify
| File | Action | Purpose |
|------|--------|---------|
| `ecsdb-temporal/src/delta.rs` | Create | Delta implementation |
| `ecsdb-temporal/src/lib.rs` | Modify | Add delta module |

## Testing Requirements
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_merge_patch_basic() {
        let original = json!({"a": 1, "b": 2, "c": 3});
        let patch = MergePatch::new(json!({"a": null, "b": 5, "d": 4}));

        let result = patch.apply(&original);

        assert_eq!(result, json!({"b": 5, "c": 3, "d": 4}));
    }

    #[test]
    fn test_merge_patch_nested() {
        let original = json!({"a": {"x": 1, "y": 2}});
        let patch = MergePatch::new(json!({"a": {"y": 3, "z": 4}}));

        let result = patch.apply(&original);

        assert_eq!(result, json!({"a": {"x": 1, "y": 3, "z": 4}}));
    }

    #[test]
    fn test_patch_generation() {
        let original = json!({"a": 1, "b": 2, "c": 3});
        let modified = json!({"a": 1, "b": 5, "d": 4});

        let patch = MergePatch::from_diff(&original, &modified);

        assert_eq!(patch.patch, json!({"b": 5, "c": null, "d": 4}));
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
    fn test_delta_chain() {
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

        let reconstructed = encoder.decode_at_index(&base, &deltas, 2).unwrap();
        assert_eq!(reconstructed, json!({"value": 3}));
    }

    #[test]
    fn test_affected_paths() {
        let original = json!({"a": 1, "b": {"x": 1, "y": 2}});
        let modified = json!({"a": 2, "b": {"x": 1, "y": 3}});

        let delta = Delta::compute(&original, &modified);

        assert!(delta.affects_path("a"));
        assert!(delta.affects_path("b.y"));
        assert!(!delta.affects_path("b.x"));
    }

    #[test]
    fn test_entity_delta() {
        let mut original = BTreeMap::new();
        original.insert("Position".to_string(), json!({"x": 0, "y": 0}));
        original.insert("Health".to_string(), json!({"current": 100}));

        let mut modified = BTreeMap::new();
        modified.insert("Position".to_string(), json!({"x": 10, "y": 0}));
        modified.insert("Velocity".to_string(), json!({"vx": 1, "vy": 0}));

        let delta = EntityDelta::compute(&original, &modified);

        assert_eq!(delta.component_deltas.len(), 1);
        assert_eq!(delta.added_components, vec!["Velocity"]);
        assert_eq!(delta.removed_components, vec!["Health"]);
    }
}
```

## Performance Considerations
- Patch generation is O(n) where n is object key count
- Nested recursion bounded by object depth
- Delta chains trade storage for reconstruction time
- Compression when chain exceeds threshold

## Definition of Done
- [ ] Code compiles with no warnings
- [ ] All tests pass
- [ ] RFC 7396 compliance verified
- [ ] Round-trip tests pass
- [ ] Documentation added for public types
