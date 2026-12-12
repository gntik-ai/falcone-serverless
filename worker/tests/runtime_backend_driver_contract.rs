//! Offline runtime-side FR-MIG-03 contract conformance; no execution authority.
use serde_json::{Value, json};

fn schema() -> Value {
    serde_json::from_str(include_str!(
        "../../docs/contracts/runtime-backend-driver/v1/driver.schema.json"
    ))
    .unwrap()
}

fn fixtures() -> Vec<Value> {
    serde_json::from_str(include_str!(
        "../../docs/contracts/runtime-backend-driver/v1/fixtures.json"
    ))
    .unwrap()
}

fn conforms(exchange: &Value) -> bool {
    if !jsonschema::validator_for(&schema())
        .unwrap()
        .is_valid(exchange)
    {
        return false;
    }
    let source = &exchange["knative_record"];
    let request = &exchange["request"];
    let response = &exchange["response"];
    source["public_identity"] == request["public_identity"]
        && source["function_revision"] == request["function_revision"]
        && [
            "public_identity",
            "function_revision",
            "runtime_mode",
            "owner_generation",
        ]
        .iter()
        .all(|key| request[key] == response[key])
        && ["function_revision", "runtime_mode"]
            .iter()
            .all(|key| response["runtime_identity"][key] == request[key])
}

#[test]
fn knative_native_public_identity_round_trip_in_both_modes() {
    let fixtures = fixtures();
    assert_eq!(fixtures.len(), 2);
    for (fixture, mode) in fixtures.iter().zip(["wasm", "oci"]) {
        let exchange = &fixture["exchange"];
        assert_eq!(exchange["request"]["runtime_mode"], mode);
        assert!(conforms(exchange), "{}", fixture["name"]);
        // Project the native record back to the retained Knative record.
        let mut round_trip = exchange["knative_record"].clone();
        round_trip["public_identity"] = exchange["response"]["public_identity"].clone();
        assert_eq!(round_trip, exchange["knative_record"]);
        let mut failure = exchange.clone();
        failure["response"]["status"] = json!("failure");
        assert!(conforms(&failure));
    }
}

#[test]
fn explicit_mode_and_closed_versioned_shape_are_required() {
    for fixture in fixtures() {
        let exchange = fixture["exchange"].clone();
        for side in ["request", "response"] {
            for key in exchange[side].as_object().unwrap().keys() {
                let mut missing = exchange.clone();
                missing[side].as_object_mut().unwrap().remove(key);
                assert!(!conforms(&missing), "missing {side}.{key}");
                let mut null = exchange.clone();
                null[side][key] = Value::Null;
                assert!(!conforms(&null), "null {side}.{key}");
            }
            for (key, value) in [
                ("runtime_mode", json!("knative")),
                ("runtime_mode", json!("")),
                ("version", json!("2")),
                ("owner_generation", json!(0)),
                ("owner_generation", json!(1.5)),
                ("owner_generation", json!(9007199254740992_u64)),
                ("unexpected", json!(true)),
            ] {
                let mut invalid = exchange.clone();
                invalid[side][key] = value;
                assert!(!conforms(&invalid), "{side}.{key}");
            }
        }
    }
}

#[test]
fn public_rewrites_and_wrong_selection_are_rejected() {
    for fixture in fixtures() {
        let exchange = fixture["exchange"].clone();
        for key in ["function_id", "url_path", "permission_scope"] {
            for sides in [
                vec!["request"],
                vec!["response"],
                vec!["request", "response"],
            ] {
                let mut rewritten = exchange.clone();
                for side in sides {
                    rewritten[side]["public_identity"][key] = json!("/rewritten");
                }
                assert!(!conforms(&rewritten), "rewritten {key}");
            }
        }
        for (path, key, value) in [
            ("response", "function_revision", json!("other-revision")),
            ("response", "owner_generation", json!(8)),
            ("response", "status", json!("ready")),
            (
                "runtime_identity",
                "function_revision",
                json!("other-revision"),
            ),
            ("runtime_identity", "runtime_mode", json!("oci")),
            ("runtime_identity", "backend", json!("knative")),
        ] {
            let mut invalid = exchange.clone();
            let target = if path == "runtime_identity" {
                &mut invalid["response"][path]
            } else {
                &mut invalid[path]
            };
            // Flip the mode so this is a mismatch for either fixture.
            target[key] = if key == "runtime_mode" {
                json!(if exchange["request"][key] == "wasm" {
                    "oci"
                } else {
                    "wasm"
                })
            } else {
                value
            };
            assert!(!conforms(&invalid), "{path}.{key}");
        }
    }
}
