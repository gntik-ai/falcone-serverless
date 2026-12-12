//! Synthetic claim projections only: no bearer credentials or signing material.
use serde_json::Value;
use std::{fs, path::PathBuf};

fn conforms(validator: &jsonschema::Validator, value: &Value, now: u64) -> bool {
    if !validator.is_valid(value) {
        return false;
    }
    let (Some(issued), Some(expires)) = (value["iat"].as_u64(), value["exp"].as_u64()) else {
        return false;
    };
    expires
        .checked_sub(issued)
        .is_some_and(|ttl| ttl > 0 && ttl <= 300)
        && issued <= now
        && now < expires
        && value["tenant"] == "tenant-example"
        && value["workspace"] == "workspace-example"
}

#[test]
fn execution_credential_v1_holder_audience_lifetime_and_scope() {
    let root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/contracts/execution-credential/v1");
    let schema: Value =
        serde_json::from_slice(&fs::read(root.join("claims.schema.json")).unwrap()).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    for entry in fs::read_dir(root.join("fixtures")).unwrap() {
        let path = entry.unwrap().path();
        let fixture: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            conforms(
                &validator,
                &fixture["projection"],
                fixture["now"].as_u64().unwrap()
            ),
            fixture["expected"].as_bool().unwrap(),
            "{}",
            path.display()
        );
    }
    let valid: Value =
        serde_json::from_slice(&fs::read(root.join("fixtures/shim.json")).unwrap()).unwrap();
    for field in [
        "schema_version",
        "holder",
        "aud",
        "tenant",
        "workspace",
        "iat",
        "exp",
    ] {
        let mut missing = valid["projection"].clone();
        missing.as_object_mut().unwrap().remove(field);
        assert!(!conforms(&validator, &missing, 1100), "missing {field}");
    }
}

#[test]
fn malformed_claims_and_time_boundaries_fail_closed() {
    let root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/contracts/execution-credential/v1");
    let schema: Value =
        serde_json::from_slice(&fs::read(root.join("claims.schema.json")).unwrap()).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let fixture: Value =
        serde_json::from_slice(&fs::read(root.join("fixtures/worker.json")).unwrap()).unwrap();
    let valid = &fixture["projection"];
    assert!(conforms(&validator, valid, 1000));
    assert!(conforms(&validator, valid, 1299));
    assert!(!conforms(&validator, valid, 999));
    assert!(!conforms(&validator, valid, 1300));
    for (field, invalid) in [
        ("holder", serde_json::json!("")),
        ("aud", serde_json::json!(["falcone-host-capabilities"])),
        ("tenant", serde_json::json!(" ")),
        ("workspace", serde_json::json!(null)),
        ("iat", serde_json::json!(-1)),
        ("exp", serde_json::json!(1000.5)),
        ("exp", serde_json::json!(999)),
        ("unexpected", serde_json::json!(true)),
    ] {
        let mut projection = valid.clone();
        projection[field] = invalid;
        assert!(!conforms(&validator, &projection, 1100), "{field}");
    }
}
