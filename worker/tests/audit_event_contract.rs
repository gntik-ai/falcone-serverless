use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/contracts/audit-events/v1")
}

fn schema() -> Value {
    serde_json::from_slice(&fs::read(root().join("audit-event.schema.json")).unwrap()).unwrap()
}

fn fixtures() -> Vec<Value> {
    fs::read_dir(root().join("fixtures"))
        .unwrap()
        .map(|entry| serde_json::from_slice(&fs::read(entry.unwrap().path()).unwrap()).unwrap())
        .collect()
}

#[test]
fn every_event_has_a_valid_fixture_and_stable_unique_id() {
    let schema = schema();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let expected: BTreeSet<_> = schema["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["properties"]["event_type"]["const"].as_str().unwrap())
        .collect();
    assert_eq!(expected.len(), 6);
    let fixtures = fixtures();
    let actual: BTreeSet<_> = fixtures
        .iter()
        .map(|v| v["event_type"].as_str().unwrap())
        .collect();
    assert_eq!(expected, actual);
    let ids: BTreeSet<_> = fixtures
        .iter()
        .map(|v| v["event_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), fixtures.len());
    for fixture in fixtures {
        assert!(validator.is_valid(&fixture), "{fixture}");
        for field in [
            "schema_version",
            "event_id",
            "actor",
            "scope",
            "data",
            "occurred_at_unix_ms",
        ] {
            let mut missing = fixture.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert!(!validator.is_valid(&missing), "missing {field}");
        }
        let mut unknown = fixture;
        unknown["event_type"] = json!("catalog.unknown");
        assert!(!validator.is_valid(&unknown));
    }
}

// Probe every field (including numeric/boolean/null fields) and every nested
// object. This tests schema rejection, not just a blacklist of fixture names.
fn probe(
    value: &Value,
    path: &mut Vec<String>,
    document: &Value,
    validator: &jsonschema::Validator,
) {
    let mut changed = document.clone();
    let mut slot = &mut changed;
    for key in path.iter() {
        slot = if slot.is_array() {
            &mut slot[key.parse::<usize>().unwrap()]
        } else {
            &mut slot[key.as_str()]
        };
    }
    *slot = json!("REDACTION_TEST_VALUE_MUST_BE_REJECTED");
    assert!(
        !validator.is_valid(&changed),
        "unrestricted value at {path:?}"
    );
    match value {
        Value::Object(fields) => {
            for field in [
                "secret",
                "credential",
                "token",
                "password",
                "private_key",
                "headers",
                "payload",
            ] {
                let mut changed = document.clone();
                let mut slot = &mut changed;
                for key in path.iter() {
                    slot = if slot.is_array() {
                        &mut slot[key.parse::<usize>().unwrap()]
                    } else {
                        &mut slot[key.as_str()]
                    };
                }
                slot[field] = json!("REDACTION_TEST_VALUE_MUST_BE_REJECTED");
                assert!(
                    !validator.is_valid(&changed),
                    "secret-bearing field at {path:?}/{field}"
                );
            }
            for (key, child) in fields {
                path.push(key.clone());
                probe(child, path, document, validator);
                path.pop();
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                path.push(index.to_string());
                probe(child, path, document, validator);
                path.pop();
            }
        }
        _ => {}
    }
}

#[test]
fn fixtures_have_no_secret_bearing_fields() {
    let validator = jsonschema::validator_for(&schema()).unwrap();
    for fixture in fixtures() {
        probe(&fixture, &mut Vec::new(), &fixture, &validator);
    }
}
