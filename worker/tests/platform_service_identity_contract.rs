//! SEC-01 ac4: versioned service reservations and mutual-TLS identity bindings.
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

#[test]
fn platform_service_identity_v1_is_closed_and_requires_mutual_tls() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../docs/contracts/platform-service-identity/v1");
    let read = |path: &str| -> Value {
        serde_json::from_slice(&fs::read(root.join(path)).unwrap()).unwrap()
    };
    let schema = read("identity.schema.json");
    let validator = jsonschema::validator_for(&schema).unwrap();
    for (directory, expected) in [("valid", true), ("invalid", false)] {
        for entry in fs::read_dir(root.join("fixtures").join(directory)).unwrap() {
            let path = entry.unwrap().path();
            let fixture: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(validator.is_valid(&fixture), expected, "{}", path.display());
        }
    }
    let valid = read("fixtures/valid/platform.json");
    for index in 0..3 {
        for field in ["peer_san", "trust_bundle", "rotation"] {
            let mut missing = valid.clone();
            missing["reservations"][index]["mutual_tls"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            assert!(!validator.is_valid(&missing), "{index}: {field}");
        }
    }
    for san in [
        "",
        "dispatcher",
        "spiffe://platform.example/sa/dispatcher",
        "spiffe://platform.example/ns/*/sa/dispatcher/pod/*",
    ] {
        let mut invalid = valid.clone();
        invalid["dispatcher"]["mutual_tls"]["peer_san"] = json!(san);
        assert!(!validator.is_valid(&invalid), "{san}");
    }
    let mut missing = valid.clone();
    missing["reservations"].as_array_mut().unwrap().pop();
    assert!(!validator.is_valid(&missing));
    let mut duplicate = valid.clone();
    duplicate["reservations"]
        .as_array_mut()
        .unwrap()
        .push(valid["reservations"][0].clone());
    assert!(!validator.is_valid(&duplicate));
}
