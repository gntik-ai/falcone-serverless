use serde_json::Value;
use std::{collections::BTreeMap, fs, path::PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/contracts/function-manifest")
}

fn read(name: &str) -> Value {
    serde_json::from_slice(&fs::read(root().join(name)).unwrap()).unwrap()
}

#[test]
fn version_compatibility_and_base_fixtures() {
    let schema = read("v1/function-manifest.schema.json");
    let validator = jsonschema::validator_for(&schema).unwrap();
    let fixtures = read("v1/fixtures.json");
    let cases = fixtures.as_array().unwrap();
    assert!(cases.iter().any(|case| case["valid"] == false));
    assert!(cases.iter().any(|case| case["valid"] == true));
    for case in cases {
        let manifest = &case["manifest"];
        assert_eq!(
            validator.is_valid(manifest),
            case["valid"].as_bool().unwrap(),
            "{}",
            case["name"]
        );
        if case["valid"] == true {
            // Reference normalization for consumers: schema validation itself does not mutate.
            let runtime = manifest
                .get("runtime")
                .unwrap_or(&schema["properties"]["runtime"]["default"]);
            let mode = runtime
                .get("mode")
                .unwrap_or(&schema["properties"]["runtime"]["properties"]["mode"]["default"]);
            assert_eq!(mode, &case["effective_mode"], "{}", case["name"]);
        }
    }
}

#[test]
fn documented_defaults_match_schema() {
    fn collect(schema: &Value, path: &str, defaults: &mut BTreeMap<String, Value>) {
        if let Some(value) = schema.get("default") {
            defaults.insert(path.to_owned(), value.clone());
        }
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            for (key, child) in properties {
                let path = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                collect(child, &path, defaults);
            }
        }
        // Scan other schema branches as well, so defaults cannot appear undocumented.
        for key in [
            "$defs", "items", "allOf", "anyOf", "oneOf", "if", "then", "else", "not",
        ] {
            if let Some(child) = schema.get(key) {
                match child {
                    Value::Array(children) => {
                        for child in children {
                            collect(child, path, defaults);
                        }
                    }
                    Value::Object(children) if key == "$defs" => {
                        for (name, child) in children {
                            collect(child, &format!("$defs.{name}"), defaults);
                        }
                    }
                    _ => collect(child, path, defaults),
                }
            }
        }
    }
    let mut defaults = BTreeMap::new();
    collect(&read("v1/function-manifest.schema.json"), "", &mut defaults);
    let doc = fs::read_to_string(root().join("README.md")).unwrap();
    let documented: BTreeMap<String, Value> = doc
        .lines()
        .filter(|line| line.starts_with("| runtime"))
        .map(|line| {
            let cells: Vec<_> = line.split('|').map(str::trim).collect();
            (cells[1].to_owned(), serde_json::from_str(cells[2]).unwrap())
        })
        .collect();
    assert!(!defaults.is_empty());
    assert_eq!(documented, defaults);
}
