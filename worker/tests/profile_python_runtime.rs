//! Operator-run compatibility check for the measured, wrapped Python sample.
//! This does not enable Python or establish production/security qualification.
use falcone_serverless_worker::{
    artifact::{self, supervisor::CompileLimits},
    cache,
    host::{self, Context, Host},
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct NoCapabilities;
impl host::Bindings for NoCapabilities {
    fn call(&self, _: &Context, _: host::Operation) -> Result<host::Reply, host::HostError> {
        panic!("pure Python sample unexpectedly called a capability")
    }
}

#[test]
#[ignore = "operator-run: requires FS_PYTHON_SAMPLE built with the published compiler and sample.wac"]
fn wrapped_json_transform() {
    let path = std::env::var_os("FS_PYTHON_SAMPLE").expect(
        "SKIP: Python compatibility smoke: published compiler and measured sample unavailable",
    );
    let bytes = fs::read(path).unwrap();
    let measured: serde_json::Value = serde_json::from_str(include_str!(
        "../qualification/python/evidence/wrapped-sample-inspection.json"
    ))
    .unwrap();
    assert_eq!(measured["compatible"], true);
    assert_eq!(measured["componentSize"], bytes.len());
    assert_eq!(
        measured["componentDigest"],
        format!("sha256:{:x}", Sha256::digest(&bytes))
    );
    let validated = artifact::validate::validate(&bytes, 64 * 1024 * 1024).unwrap();
    let matrix: serde_json::Value = serde_json::from_str(include_str!(
        "../../docs/contracts/language-profile-matrix.json"
    ))
    .unwrap();
    let allowance = &matrix["profiles"]["python"]["evidence"]["januaryAlphaAllowance"];
    for import in &validated.imports {
        assert!(
            allowance["imports"]
                .as_array()
                .unwrap()
                .iter()
                .any(|value| value.as_str() == Some(import)),
            "Python sample imports an interface outside the owner allowance: {import}"
        );
    }
    let dir = Scratch(std::env::temp_dir().join(format!(
        "python-runtime-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )));
    fs::create_dir(&dir.0).unwrap();
    let mut compiler =
        cache::Cache::new(&dir.0, env!("CARGO_BIN_EXE_artifact-compile-child")).unwrap();
    let loaded = compiler
        .compile_declared(
            cache::CONTRACT_VERSION,
            &bytes,
            CompileLimits {
                input_bytes: 64 * 1024 * 1024,
                // The embedded CPython component needs more compile time than
                // the small profile fixtures. This is an operator-test budget.
                cpu_seconds: 360,
                memory_bytes: 4 * 1024 * 1024 * 1024,
                wall_clock_deadline: Instant::now() + Duration::from_secs(600),
            },
            &AtomicBool::new(false),
            Some(&validated.imports),
        )
        .unwrap();
    // The function world declares all eight interfaces even for a pure handler.
    // These sample-only scopes admit those imports; bindings still refuse calls.
    let context = Context {
        grants: host::Grants {
            prefixes: vec!["python-510/sample".into()],
            hosts: vec!["python-510.invalid".into()],
            topics: vec!["python-510-sample".into()],
            targets: vec!["python-510-sample".into()],
        },
        ..Context::default()
    };
    assert_eq!(validated.imports.len(), 8);
    for import in &validated.imports {
        assert!(host::import_allowed(import, &context.grants));
    }
    let mut host = Host::new(context, Arc::new(NoCapabilities));
    host.set_fuel(100_000_000);
    host.set_max_host_calls(0);
    host.set_until(Instant::now() + Duration::from_secs(30));
    let input =
        include_bytes!("../qualification/profiles/python/examples/json-transform/request.json");
    let output = host::execute(&loaded, host, input).result.unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
        serde_json::json!({"count":2,"names":["a","b"],"total":5})
    );
    println!("PASS: Python wrapped json-transform: non-production-compatibility-only");
}
