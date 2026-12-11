use serde_json::Value;
use std::{fs, path::PathBuf};

fn read(name: &str) -> Value {
    let root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/contracts/ctr-base-recipe/v1");
    serde_json::from_slice(&fs::read(root.join(name)).unwrap()).unwrap()
}

// Executable reference for producers. Validation never executes recipe content.
#[test]
fn recipe_contract() {
    let validator = jsonschema::validator_for(&read("recipe.schema.json")).unwrap();
    for name in ["wasm", "oci"] {
        validator
            .validate(&read(&format!("fixtures/{name}.json")))
            .unwrap();
    }
    for case in read("fixtures/rejections.json").as_array().unwrap() {
        assert!(!validator.is_valid(&case["recipe"]), "{}", case["name"]);
    }
}

#[test]
fn every_object_rejects_unknown_fields() {
    fn mutations(value: &Value) -> Vec<Value> {
        let mut out = vec![];
        match value {
            Value::Object(object) => {
                let mut changed = value.clone();
                changed["RUN"] = serde_json::json!(["echo rejected"]);
                out.push(changed);
                for (key, child) in object {
                    for mutated in mutations(child) {
                        let mut changed = value.clone();
                        changed[key] = mutated;
                        out.push(changed);
                    }
                }
            }
            Value::Array(array) => {
                for (index, child) in array.iter().enumerate() {
                    for mutated in mutations(child) {
                        let mut changed = value.clone();
                        changed[index] = mutated;
                        out.push(changed);
                    }
                }
            }
            _ => {}
        }
        out
    }
    let validator = jsonschema::validator_for(&read("recipe.schema.json")).unwrap();
    for name in ["wasm", "oci"] {
        for changed in mutations(&read(&format!("fixtures/{name}.json"))) {
            assert!(!validator.is_valid(&changed), "accepted {changed}");
        }
    }
}
