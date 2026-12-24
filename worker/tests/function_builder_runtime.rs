//! Execute raw components produced by the beta function-builder image.
//! This does not enable source builds or establish security qualification.
use falcone_serverless_worker::{
    artifact::{self, supervisor::CompileLimits},
    cache,
    host::{self, Context, Host},
};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct LoggingOnly(Mutex<Vec<String>>);
impl host::Bindings for LoggingOnly {
    fn call(
        &self,
        _: &Context,
        operation: host::Operation,
    ) -> Result<host::Reply, host::HostError> {
        if let host::Operation::Log { message, .. } = operation {
            self.0.lock().unwrap().push(message);
            Ok(host::Reply::Empty)
        } else {
            panic!("Python sample unexpectedly called a non-logging capability")
        }
    }
}

#[test]
#[ignore = "requires components from the function-builder image regression suite"]
fn builder_components() {
    let directory =
        PathBuf::from(std::env::var_os("FS_BUILDER_CASES").expect("FS_BUILDER_CASES required"));
    let cases: serde_json::Value =
        serde_json::from_slice(&fs::read(directory.join("cases.json")).unwrap()).unwrap();
    for case in cases.as_array().unwrap() {
        run_case(&directory, case);
    }
}

fn run_case(directory: &std::path::Path, case: &serde_json::Value) {
    let bytes = fs::read(directory.join(case["component"].as_str().unwrap())).unwrap();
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
    let mut compiler = cache::Cache::new(
        &dir.0,
        std::env::var_os("FS_BUILDER_COMPILE_CHILD")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_artifact-compile-child"))),
    )
    .unwrap();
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
    // These sample-only scopes admit those imports; bindings allow only captured log calls.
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
    let bindings = Arc::new(LoggingOnly::default());
    let mut host = Host::new(context, bindings.clone());
    host.set_fuel(100_000_000);
    host.set_max_host_calls(201);
    host.set_until(Instant::now() + Duration::from_secs(30));
    let input = serde_json::to_vec(&case["input"]).unwrap();
    let outcome = host::execute(&loaded, host, &input);
    if let Some(expected) = case.get("error") {
        let error = outcome.result.unwrap_err();
        assert_eq!(error.code, "handler_failed");
        assert_eq!(error.message.as_deref(), expected.as_str());
    } else {
        let output = outcome.result.unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
            case["expected"]
        );
    }
    let logs = bindings.0.lock().unwrap();
    assert_eq!(
        serde_json::to_value(&*logs).unwrap(),
        case.get("logs").cloned().unwrap_or(serde_json::json!([]))
    );
}
