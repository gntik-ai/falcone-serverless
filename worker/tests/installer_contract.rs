use serde_json::Value;
use std::{fs, path::PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/contracts")
}
fn read(path: &str) -> Value {
    serde_json::from_slice(&fs::read(root().join(path)).unwrap()).unwrap()
}

#[test]
fn installer_schema_fixtures() {
    for (schema, fixtures) in [
        (
            "serverless-chart-values/chart-values.v3.schema.json",
            "serverless-chart-values/v3",
        ),
        (
            "pool-preflight/v2/pool-preflight.schema.json",
            "pool-preflight/v2",
        ),
    ] {
        let validator = jsonschema::validator_for(&read(schema)).unwrap();
        for (dir, valid) in [("valid", true), ("invalid", false)] {
            for entry in fs::read_dir(root().join(fixtures).join(dir)).unwrap() {
                let path = entry.unwrap().path();
                let value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                assert_eq!(
                    validator.is_valid(&value),
                    valid,
                    "{}: {:?}",
                    path.display(),
                    validator.iter_errors(&value).collect::<Vec<_>>()
                );
            }
        }
    }
}

#[test]
fn pool_status_installer_extension_and_prior_reports() {
    let validator =
        jsonschema::validator_for(&read("pool-status/v1.4/pool-status.schema.json")).unwrap();
    let mut report = read("pool-status/v1.4/installer.json");
    assert!(validator.is_valid(&report));
    report["installerPreflight"]["prerequisites"][0]["state"] = "verified".into();
    assert!(!validator.is_valid(&report));
    for version in ["v1", "v1.1", "v1.2", "v1.3"] {
        let fixtures = read(&format!("pool-status/{version}/conformance.json"));
        // Each earlier contract's accepted fixtures must remain accepted.
        for case in fixtures["valid"].as_array().unwrap() {
            let value = case.get("report").unwrap_or(case);
            assert!(validator.is_valid(value), "{version}: {value}");
        }
    }
}

#[test]
fn installer_chart_version_is_explicit() {
    let v2 = read("serverless-chart-values/chart-values.v2.schema.json");
    let v3 = read("serverless-chart-values/chart-values.v3.schema.json");
    let old = read("serverless-chart-values/fixtures-v2.json");
    let old_validator = jsonschema::validator_for(&v2).unwrap();
    let new_validator = jsonschema::validator_for(&v3).unwrap();
    assert!(old_validator.is_valid(&old));
    assert!(!new_validator.is_valid(&old));
    let mut new = read("serverless-chart-values/v3/valid/installer.json");
    assert!(new_validator.is_valid(&new));
    assert!(!old_validator.is_valid(&new));
    new.as_object_mut().unwrap().remove("installer");
    assert!(old_validator.is_valid(&new));
    let mut projected = v3;
    projected.as_object_mut().unwrap().remove("title");
    projected["$id"] = v2["$id"].clone();
    projected["properties"]
        .as_object_mut()
        .unwrap()
        .remove("installer");
    projected["required"]
        .as_array_mut()
        .unwrap()
        .retain(|v| v != "installer");
    let mut baseline = v2;
    baseline.as_object_mut().unwrap().remove("title");
    assert_eq!(projected, baseline, "v3 must preserve all v2 constraints");
}

#[test]
fn installer_evidence_never_upgrades_assertions_to_verification() {
    let schema = read("pool-preflight/v2/pool-preflight.schema.json");
    let validator = jsonschema::validator_for(&schema).unwrap();
    let golden = read("pool-preflight/v2/valid/installer-golden.json");
    for i in 0..6 {
        let mut missing = golden.clone();
        missing["prerequisites"].as_array_mut().unwrap().remove(i);
        assert!(!validator.is_valid(&missing));
        for state in ["verified", "declared", "missing", "unknown", "failed"] {
            let mut changed = golden.clone();
            changed["prerequisites"][i]["state"] = state.into();
            assert!(!validator.is_valid(&changed), "category {i}: {state}");
        }
    }
    for result in ["denied", "error", "unknown"] {
        let mut failed = golden.clone();
        failed["result"] = "failed".into();
        failed["checks"][0]["result"] = result.into();
        // A failed review cannot retain the verified marker.
        assert!(!validator.is_valid(&failed));
        failed["checks"][0]["state"] = "failed".into();
        assert!(validator.is_valid(&failed));
    }
    let mut body = schema;
    for key in ["$schema", "$id", "title"] {
        body.as_object_mut().unwrap().remove(key);
    }
    body["properties"]
        .as_object_mut()
        .unwrap()
        .remove("schemaVersion");
    body["required"]
        .as_array_mut()
        .unwrap()
        .retain(|v| v != "schemaVersion");
    let pool = read("pool-status/v1.4/pool-status.schema.json");
    assert_eq!(
        body,
        pool["$defs"]["current"]["properties"]["installerPreflight"]
    );
}

#[test]
fn installer_schema_inventory_pins() {
    use sha2::{Digest, Sha256};
    let inventory = fs::read_to_string(root().join("falcone-contract-inventory.md")).unwrap();
    let section = inventory
        .split("## Installer attestations and preflight evidence (#490)")
        .nth(1)
        .unwrap();
    for path in [
        "serverless-chart-values/chart-values.v3.schema.json",
        "pool-preflight/v2/pool-preflight.schema.json",
        "pool-status/v1.4/pool-status.schema.json",
    ] {
        let digest = format!("{:x}", Sha256::digest(fs::read(root().join(path)).unwrap()));
        assert!(
            section
                .lines()
                .any(|line| line.contains(&format!("| docs/contracts/{path} | {digest} |"))),
            "missing exact-byte pin for {path}"
        );
    }
}
