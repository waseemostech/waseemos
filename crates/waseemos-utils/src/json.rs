//! JSON utilities: deep merge, merge-patch (RFC 7386).

use serde_json::Value;

/// Deep merge two JSON values. `patch` overwrites `base` for scalar values,
/// and recursively merges objects. Arrays from patch replace those in base.
pub fn deep_merge(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (key, patch_val) in patch_map {
                let base_val = base_map.entry(key.clone()).or_insert(Value::Null);
                deep_merge(base_val, patch_val);
            }
        }
        (base, patch) => {
            *base = patch.clone();
        }
    }
}

/// Apply a JSON Merge Patch (RFC 7386) to a target value.
/// Null values in the patch remove keys from the target.
pub fn merge_patch(target: &mut Value, patch: &Value) {
    if let Value::Object(patch_map) = patch {
        if !target.is_object() {
            *target = Value::Object(serde_json::Map::new());
        }
        if let Value::Object(target_map) = target {
            for (key, patch_val) in patch_map {
                if patch_val.is_null() {
                    target_map.remove(key);
                } else {
                    let entry = target_map.entry(key.clone()).or_insert(Value::Null);
                    merge_patch(entry, patch_val);
                }
            }
        }
    } else {
        *target = patch.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn deep_merge_objects() {
        let mut base = json!({"a": 1, "b": {"c": 2, "d": 3}});
        let patch = json!({"b": {"c": 99, "e": 5}, "f": 6});
        deep_merge(&mut base, &patch);
        assert_eq!(
            base,
            json!({"a": 1, "b": {"c": 99, "d": 3, "e": 5}, "f": 6})
        );
    }

    #[test]
    fn merge_patch_removes_null() {
        let mut target = json!({"a": 1, "b": 2, "c": 3});
        let patch = json!({"b": null, "c": 99});
        merge_patch(&mut target, &patch);
        assert_eq!(target, json!({"a": 1, "c": 99}));
    }

    #[test]
    fn deep_merge_replaces_scalar() {
        let mut base = json!({"a": "old"});
        let patch = json!({"a": "new"});
        deep_merge(&mut base, &patch);
        assert_eq!(base["a"], "new");
    }
}
