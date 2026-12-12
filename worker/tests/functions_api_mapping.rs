//! Backend parity at the execution-result boundary; no OCI workload is executed.
use falcone_serverless_worker::api::{self, Code, Reason, Refusal, functions_v1};
use serde_json::{Value, json};

fn request() -> api::ExecuteRequest {
    api::parse_request(include_bytes!(
        "fixtures/contract/request/valid/wasm-no-base.json"
    ))
    .unwrap()
}

/// OCI conformance stub emits the same execution outcome protocol as the shim.
fn oci_stub(result: Value) -> Value {
    serde_json::from_slice(&serde_json::to_vec(&json!({"result": result})).unwrap()).unwrap()
}

#[test]
fn every_failure_maps_identically_across_backends() {
    let mapping: Value = serde_json::from_str(include_str!(
        "../../docs/contracts/worker-execution-api/functions-api-mapping.v1.json"
    ))
    .unwrap();
    assert_eq!(mapping["version"], functions_v1::VERSION);
    let fixtures = mapping["fixtures"].as_array().unwrap();
    let mut count = 0;
    for code in Code::ALL {
        for &reason in code.reasons() {
            count += 1;
            let code_wire = serde_json::to_value(code).unwrap();
            let reason_wire = serde_json::to_value(reason).unwrap();
            let cases: Vec<_> = fixtures
                .iter()
                .filter(|case| case["code"] == code_wire && case["reason"] == reason_wire)
                .collect();
            assert_eq!(
                cases.len(),
                1,
                "missing or duplicate mapping: {code:?}/{reason:?}"
            );
            let case = cases[0];
            let (worker_status, bytes) = request().failure(Refusal::new(code, reason), vec![]);
            let worker: Value = serde_json::from_slice(&bytes).unwrap();
            let shim = oci_stub(case["body"].clone());
            for outcome in [&worker, &shim] {
                let (status, body) = functions_v1::failure(outcome["result"].clone()).unwrap();
                assert_eq!(status, worker_status);
                assert_eq!(json!(status), case["http_status"]);
                assert_eq!(body, case["body"]);
            }
        }
    }
    assert_eq!(fixtures.len(), count, "unmapped fixture");
    // Compare the independently pinned Functions API error baselines in full,
    // excluding only the fields supplied by the public facade.
    for bytes in [
        include_bytes!("fixtures/contract/functions-api/errors/base_disabled.json").as_slice(),
        include_bytes!("fixtures/contract/functions-api/errors/base_mismatch.json").as_slice(),
        include_bytes!("fixtures/contract/functions-api/errors/oci_not_authorized.json").as_slice(),
    ] {
        let mut baseline: Value = serde_json::from_slice(bytes).unwrap();
        for field in ["requestId", "correlationId", "timestamp", "resource"] {
            baseline.as_object_mut().unwrap().remove(field);
        }
        let (_, actual) = functions_v1::failure(baseline.clone()).unwrap();
        assert_eq!(actual, baseline);
    }
}

#[test]
fn unmapped_or_inconsistent_failures_are_rejected() {
    let baseline =
        serde_json::to_value(Refusal::new(Code::Timeout, Reason::DeadlineExceeded)).unwrap();
    for (pointer, value) in [
        ("/code", json!("future_code")),
        ("/detail/reason", json!("future_reason")),
        ("/detail/reason", json!("base_disabled")),
        ("/status", json!(500)),
        ("/retryable", json!(false)),
    ] {
        let mut invalid = baseline.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        assert!(functions_v1::failure(invalid).is_err());
    }
}

#[test]
fn inventory_handler_envelopes_survive_both_backends() {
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
        let expected = &fixture["expected"];
        let (_, bytes) = request().success(&serde_json::to_vec(expected).unwrap(), vec![]);
        let wasm: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(&wasm["result"], expected);
        assert_eq!(&oci_stub(expected.clone())["result"], expected);
        count += 1;
    }
    assert_eq!(count, 8);
}

#[test]
fn inventory_invalid_inputs_map_before_invocation() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for (name, code, reason) in [
        ("missing-path", Code::InvalidRequest, Reason::MissingPath),
        ("non-JSON-body", Code::InvalidRequest, Reason::NonJsonBody),
        (
            "oversized-body",
            Code::RequestTooLarge,
            Reason::BodyTooLarge,
        ),
    ] {
        let fixture: Value = serde_json::from_slice(
            &std::fs::read(root.join(format!(
                "docs/contracts/fixtures/legacy-envelope/invalid/{name}.json"
            )))
            .unwrap(),
        )
        .unwrap();
        let mut input: Value = serde_json::from_slice(include_bytes!(
            "fixtures/contract/request/valid/wasm-no-base.json"
        ))
        .unwrap();
        input["params"] = fixture["params"].clone();
        let api::Rejection::Refused(refused) =
            api::parse_request(&serde_json::to_vec(&input).unwrap())
                .err()
                .unwrap()
        else {
            panic!("expected pre-invocation refusal: {name}");
        };
        assert_eq!(refused.refusal.code(), code);
        assert_eq!(refused.refusal.reason(), reason);
        let expected = serde_json::to_value(Refusal::new(code, reason)).unwrap();
        let wasm = functions_v1::failure(serde_json::to_value(refused.refusal).unwrap()).unwrap();
        let shim = functions_v1::failure(oci_stub(expected.clone())["result"].clone()).unwrap();
        assert_eq!(wasm, shim);
        assert_eq!(wasm.1, expected);
    }
}
