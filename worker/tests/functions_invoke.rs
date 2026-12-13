//! functions.invoke boundary conformance; OCI is a protocol stub, never native execution.
use falcone_serverless_worker::api::{self, Code, Refusal};
use serde_json::{Value, json};

fn request() -> api::ExecuteRequest {
    api::parse_request(include_bytes!(
        "fixtures/contract/request/valid/wasm-no-base.json"
    ))
    .unwrap()
}

fn corpus() -> Value {
    serde_json::from_str(include_str!(
        "../../docs/contracts/worker-execution-api/functions-invoke.v1.json"
    ))
    .unwrap()
}

fn check_modes(bytes: &[u8], expected: &Value, class: Option<&Value>) {
    let wasm: Value = serde_json::from_slice(bytes).unwrap();
    for mode in ["wasm", "oci"] {
        let mut projection: Value = serde_json::from_slice(include_bytes!(
            "fixtures/contract/projection/valid/wasm-no-base.json"
        ))
        .unwrap();
        projection["runtime_mode"] = json!(mode);
        let pinned = api::parse_projection(&serde_json::to_vec(&projection).unwrap()).unwrap();
        // The OCI stub supplies a complete wire result bound to an OCI revision. The
        // worker continues to reject OCI execution; only the result consumer is shared.
        let mut wire = wasm.clone();
        wire["identity"]["runtime_mode"] = json!(mode);
        let parsed = api::parse_result(&serde_json::to_vec(&wire).unwrap(), &pinned).unwrap();
        let actual = serde_json::to_value(parsed).unwrap();
        assert_eq!(actual.get("class"), class, "{mode}");
        assert_eq!(
            json!({"status": actual["status"], "result": actual["result"], "logs": actual["logs"]}),
            *expected,
            "{mode}"
        );
    }
}

#[test]
fn every_declared_failure_has_an_activity_envelope_and_delivery_class() {
    let corpus = corpus();
    assert_eq!(corpus["version"], 1);
    let cases = corpus["failures"].as_array().unwrap();
    let mut count = 0;
    for code in Code::ALL {
        for &reason in code.reasons() {
            count += 1;
            let matches: Vec<_> = cases
                .iter()
                .filter(|case| {
                    case["code"] == serde_json::to_value(code).unwrap()
                        && case["reason"] == serde_json::to_value(reason).unwrap()
                })
                .collect();
            assert_eq!(matches.len(), 1, "{code:?}/{reason:?}");
            let case = matches[0];
            let (status, bytes) = request().failure(
                Refusal::new(code, reason),
                vec!["redacted diagnostic".into()],
            );
            assert_eq!(json!(status), case["http_status"]);
            check_modes(&bytes, &case["envelope"], Some(&case["delivery_class"]));
        }
    }
    assert_eq!(cases.len(), count, "unknown or duplicate outcome");
}

#[test]
fn handler_values_preserve_the_activity_envelope_without_a_failure_class() {
    for case in corpus()["handlers"].as_array().unwrap() {
        let (status, bytes) = request().success(
            &serde_json::to_vec(&case["handler"]).unwrap(),
            vec!["redacted diagnostic".into()],
        );
        assert_eq!(status, 200, "{}", case["name"]);
        check_modes(&bytes, &case["envelope"], None);
    }
}

#[test]
fn frozen_legacy_corpus_preserves_http_errors_as_handler_results() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let inventory =
        std::fs::read_to_string(root.join("docs/contracts/falcone-contract-inventory.md")).unwrap();
    let mut count = 0;
    for line in inventory
        .lines()
        .filter(|line| line.starts_with("| docs/contracts/fixtures/legacy-envelope/valid/"))
    {
        let path = line.split('|').nth(1).unwrap().trim();
        let fixture: Value =
            serde_json::from_slice(&std::fs::read(root.join(path)).unwrap()).unwrap();
        let expected = json!({"status": "success", "result": fixture["expected"], "logs": []});
        let (status, bytes) =
            request().success(&serde_json::to_vec(&fixture["expected"]).unwrap(), vec![]);
        assert_eq!(status, 200);
        check_modes(&bytes, &expected, None);
        count += 1;
    }
    assert_eq!(count, 8);
}

#[test]
fn workspace_assertions_never_replace_credential_scope() {
    let mut document = serde_json::to_value(request()).unwrap();
    let workspace = document["credential"]["workspace"].clone();
    document["workspace"] = workspace.clone();
    document["params"]["workspace"] = workspace.clone();
    let accepted = api::parse_request(&serde_json::to_vec(&document).unwrap()).unwrap();
    assert_eq!(
        accepted.plan().context.workspace,
        workspace.as_str().unwrap()
    );
    for value in [json!("other-workspace"), json!(null), json!(42)] {
        document["params"]["workspace"] = value;
        let rejection = api::parse_request(&serde_json::to_vec(&document).unwrap()).unwrap_err();
        assert_eq!(
            serde_json::to_value(rejection.refusal()).unwrap()["detail"]["reason"],
            "workspace_mismatch"
        );
    }
}

#[test]
fn temporal_identifiers_preserve_unicode_and_long_workflow_names() {
    let mut document = serde_json::to_value(request()).unwrap();
    let workflow = "工作流".repeat(200);
    document["activity"] =
        json!({"workflow_id": workflow, "run_id": "run-1", "activity_id": "任务-1"});
    let parsed = api::parse_request(&serde_json::to_vec(&document).unwrap()).unwrap();
    assert_eq!(
        serde_json::to_value(parsed.plan().activity).unwrap(),
        document["activity"]
    );
    for key in ["workflow_id", "run_id", "activity_id"] {
        let mut malformed = document.clone();
        malformed["activity"][key] = json!("");
        assert!(api::parse_request(&serde_json::to_vec(&malformed).unwrap()).is_err());
    }
}
