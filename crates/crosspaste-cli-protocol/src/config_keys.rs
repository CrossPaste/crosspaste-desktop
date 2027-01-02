//! Flattens nested v2 `config.json` objects into canonical dotted key paths for CLI output.

use std::collections::BTreeMap;

use serde_json::Value;

pub fn flatten_config_json(root: &serde_json::Map<String, Value>) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    flatten_into("", root, &mut out);
    out
}

fn flatten_into(
    prefix: &str,
    map: &serde_json::Map<String, Value>,
    out: &mut BTreeMap<String, Value>,
) {
    for (key, value) in map {
        if prefix.is_empty() && key == "schemaVersion" {
            continue;
        }
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            Value::Object(nested) => {
                if !nested.is_empty() {
                    flatten_into(&path, nested, out);
                }
            }
            other => {
                out.insert(path, other.clone());
            }
        }
    }
}
