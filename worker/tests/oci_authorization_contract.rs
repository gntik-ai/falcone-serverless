use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/contracts/oci-authorization/v1")
}

fn read(name: &str) -> Value {
    serde_json::from_slice(&fs::read(root().join(name)).unwrap()).unwrap()
}

#[test]
fn pinned_upstream_bytes_are_available_offline() {
    let provenance = read("provenance.json");
    assert_eq!(provenance["repository"], "gntik-ai/falcone");
    assert_eq!(
        provenance["commit"],
        "a94b3238bc5459f9cd2739fb9f985e73ea8fc935"
    );
    assert_eq!(provenance["mergedPr"], 2132);
    let expected = [
        (
            "upstream/README.md",
            "42ebeeb26be40ec827244639aecef97fc6139cbb",
            "d689aad73f4c9f430dcffe5c7b08b739855e17ce5f3088caa8180253d0133aec",
        ),
        (
            "upstream/oci-authorization.v1.schema.json",
            "d17db5834adf08a202736559ad8188b56a550c87",
            "56d9f1b167b63002afe0bb161ae006056e47c48d5edeb6c9f22358c2b73e1eb1",
        ),
        (
            "upstream/fixtures/disabled-tenant.json",
            "a60e158c84403999b2f64822b7971f37af430c09",
            "0e6d4ae5365196fcb2bb0b625199b2875e44cb01c5410475f8780d835c919629",
        ),
    ];
    let files = provenance["files"].as_array().unwrap();
    assert_eq!(files.len(), expected.len());
    for (entry, (path, blob, digest)) in files.iter().zip(expected) {
        assert_eq!(entry["path"], path);
        assert_eq!(entry["gitBlob"], blob);
        assert_eq!(entry["sha256"], digest);
        assert_eq!(
            entry["upstreamPath"],
            format!(
                "docs/contracts/serverless/oci-authorization/{}",
                path.strip_prefix("upstream/").unwrap()
            )
        );
        assert_eq!(
            format!("{:x}", Sha256::digest(fs::read(root().join(path)).unwrap())),
            digest
        );
    }
}

#[test]
fn exact_schema_accepts_modes_and_rejects_bounded_negative_fixtures() {
    let schema = read("upstream/oci-authorization.v1.schema.json");
    let validator = jsonschema::validator_for(&schema).unwrap();
    let disabled = read("upstream/fixtures/disabled-tenant.json");
    assert!(validator.is_valid(&disabled));
    let workspace = json!({"workspaceId":"synthetic-workspace", "byoEnabled":false, "registeredSigningKeys":[]});
    for mode in ["all", "selected"] {
        let mut valid = disabled.clone();
        valid["mode"] = json!(mode);
        valid["workspaces"] = json!([workspace.clone()]);
        for grace in [0, 86400] {
            valid["revocationGraceSeconds"] = json!(grace);
            assert!(validator.is_valid(&valid));
        }
    }
    let mut all = disabled.clone();
    all["mode"] = json!("all");
    assert!(validator.is_valid(&all));
    let cases = [
        ("/mode", json!("unknown")),
        ("/version", json!(2)),
        ("/workspaces", json!([workspace.clone()])),
        ("/revocationGraceSeconds", json!(-1)),
        ("/revocationGraceSeconds", json!(86401)),
    ];
    for (pointer, value) in cases {
        let mut invalid = disabled.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        assert!(!validator.is_valid(&invalid), "{pointer}");
    }
    let mut selected = disabled.clone();
    selected["mode"] = json!("selected");
    assert!(!validator.is_valid(&selected));
    selected["workspaces"] = json!([workspace]);
    selected["workspaces"][0]["byoEnabled"] = json!(true);
    assert!(!validator.is_valid(&selected));
    // Schema shape only: deliberately not a key or cryptographic verification fixture.
    selected["workspaces"][0]["registeredSigningKeys"] =
        json!([{"keyId":"synthetic-key-id", "publicKeyPem":"synthetic-public-data"}]);
    assert!(validator.is_valid(&selected));
    let mut unknown_key_field = selected.clone();
    unknown_key_field["workspaces"][0]["registeredSigningKeys"][0]["unknown"] = json!(true);
    assert!(!validator.is_valid(&unknown_key_field));
    for field in ["keyId", "publicKeyPem"] {
        let mut missing = selected.clone();
        missing["workspaces"][0]["registeredSigningKeys"][0]
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(!validator.is_valid(&missing));
    }
    selected["workspaces"][0]
        .as_object_mut()
        .unwrap()
        .remove("registeredSigningKeys");
    assert!(!validator.is_valid(&selected));
    for pointer in ["", "/workspaces/0"] {
        let mut invalid = all.clone();
        invalid["workspaces"] = json!([{"workspaceId":"synthetic-workspace", "byoEnabled":false, "registeredSigningKeys":[]}]);
        invalid.pointer_mut(pointer).unwrap()["unknown"] = json!(true);
        assert!(
            !validator.is_valid(&invalid),
            "unknown property at {pointer}"
        );
    }
}
