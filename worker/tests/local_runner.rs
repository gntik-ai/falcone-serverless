use falcone_serverless_worker::{
    api,
    artifact::supervisor::CompileLimits,
    cache, host, limits,
    local_runner::{self, Manifest},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
struct Denied;
impl host::Bindings for Denied {
    fn call(&self, _: &host::Context, _: host::Operation) -> Result<host::Reply, host::HostError> {
        Err(host::HostError::Denied)
    }
}
#[test]
fn local_and_hosted_envelopes_match() {
    let directory = std::env::temp_dir().join(format!("local-parity-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let mut cache =
        cache::Cache::new(&directory, env!("CARGO_BIN_EXE_artifact-compile-child")).unwrap();
    let bytes = include_bytes!("../src/qualification/execute_fixtures/handler.wasm");
    let loaded = cache
        .compile(
            cache::CONTRACT_VERSION,
            bytes,
            CompileLimits {
                input_bytes: bytes.len(),
                cpu_seconds: 120,
                memory_bytes: 4 * 1024 * 1024 * 1024,
                wall_clock_deadline: Instant::now() + Duration::from_secs(300),
            },
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
    let serialized = loaded.component().serialize().unwrap();
    let manifest = Manifest::parse(br#"{"grants":[]}"#).unwrap();
    assert_eq!(
        local_runner::invoke(&mut cache, &serialized, b"{}", &manifest),
        Err("precompiled_rejected")
    );
    let request = api::parse_request(include_bytes!(
        "fixtures/contract/request/valid/wasm-no-base.json"
    ))
    .unwrap();
    let manifest = Manifest::parse(br#"{"grants":[]}"#).unwrap();
    for params in [
        b"{}".as_slice(),
        br#"{"hello":"world","number":42}"#,
        br#"{"statusCode":600}"#,
        br#"{"statusCode":304,"body":"invalid"}"#,
    ] {
        let host = host::Host::with_limits(
            host::Context::default(),
            Arc::new(Denied),
            limits::Limits::compatibility(),
        );
        let result = host::execute(&loaded, host, params).result.unwrap();
        let (_, hosted) = request.success(&result, vec![]);
        let hosted: serde_json::Value = serde_json::from_slice(&hosted).unwrap();
        let local = local_runner::invoke(&mut cache, bytes, params, &manifest).unwrap();
        for field in ["status", "result", "logs"] {
            assert_eq!(local[field], hosted[field]);
        }
    }
    assert_eq!(
        local_runner::invoke(&mut cache, b"\x7fELF", b"{}", &manifest),
        Err("precompiled_rejected")
    );
    assert_eq!(
        local_runner::invoke(
            &mut cache,
            include_bytes!("../src/qualification/execute_fixtures/adversarial.wasm"),
            b"{}",
            &manifest
        ),
        Err("undeclared_import")
    );
    drop(cache);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn local_manifest_uses_hosted_closed_versioned_grants() {
    for input in [
        r#"{"grants":[{"family":"http","interface":"falcone:host/http@0.1.0","scope":{"hosts":["example.test"]}}]}"#,
        r#"{"grants":[{"family":"http","interface":"falcone:host/http@0.2.0","scope":{"hosts":["*"]}}]}"#,
        r#"{"grants":[{"family":"http","interface":"falcone:host/http@0.2.0","scope":{"hosts":["example.test"],"prefixes":["x"]}}]}"#,
        r#"{"grants":[],"unknown":true}"#,
    ] {
        assert!(Manifest::parse(input.as_bytes()).is_err());
    }
    assert!(Manifest::parse(br#"{"grants":[{"family":"http","interface":"falcone:host/http@0.2.0","scope":{"hosts":["example.test"]}}]}"#).is_ok());
}

#[test]
fn cli_returns_legacy_envelope() {
    let root = std::env::temp_dir().join(format!("local-cli-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(
        root.join("component.wasm"),
        include_bytes!("../src/qualification/execute_fixtures/handler.wasm"),
    )
    .unwrap();
    std::fs::write(root.join("params.json"), br#"{"hello":true}"#).unwrap();
    std::fs::write(root.join("manifest.json"), br#"{"grants":[]}"#).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_falcone-serverless-worker"))
        .arg("local-run")
        .arg(root.join("component.wasm"))
        .arg(root.join("params.json"))
        .arg(root.join("manifest.json"))
        .output()
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"status":"success","result":{"statusCode":200,"body":{"hello":true}},"logs":[]})
    );
}

#[test]
fn every_host_interface_requires_local_authority() {
    let directory = std::env::temp_dir().join(format!("local-imports-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let mut cache =
        cache::Cache::new(&directory, env!("CARGO_BIN_EXE_artifact-compile-child")).unwrap();
    let denied = Manifest::parse(br#"{"grants":[]}"#).unwrap();
    for name in falcone_serverless_worker::artifact::validate::ALLOWED_IMPORTS {
        let source = include_str!("../src/qualification/execute_fixtures/handler.wat")
            .replace(";; IMPORTS", &format!("(import \"{name}\" (instance))"));
        let bytes = wat::parse_str(source).unwrap();
        assert_eq!(
            local_runner::invoke(&mut cache, &bytes, b"{}", &denied),
            Err("undeclared_import"),
            "{name}"
        );
    }
    drop(cache);
    std::fs::remove_dir_all(directory).unwrap();
}
