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
            panic!("sample unexpectedly called a non-logging capability")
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
    // Consecutive cases that name the same component (different inputs) compile it once; only
    // one compiled component is kept at a time.
    let mut compiled = None;
    for case in cases.as_array().unwrap() {
        run_case(&directory, case, &mut compiled);
    }
}

type Compiled = (Vec<String>, cache::Loaded, Scratch);

fn run_case(
    directory: &std::path::Path,
    case: &serde_json::Value,
    compiled: &mut Option<(String, Compiled)>,
) {
    let component = case["component"].as_str().unwrap();
    if compiled.as_ref().is_none_or(|(name, _)| name != component) {
        *compiled = None;
        let bytes = fs::read(directory.join(component)).unwrap();
        *compiled = Some((component.to_owned(), compile(&bytes, case)));
    }
    let (_, (imports, loaded, _scratch)) = compiled.as_ref().unwrap();
    execute(imports, loaded, case);
}

fn compile(bytes: &[u8], case: &serde_json::Value) -> Compiled {
    let validated = artifact::validate::validate(bytes, 64 * 1024 * 1024).unwrap();
    let matrix: serde_json::Value = serde_json::from_str(include_str!(
        "../../docs/contracts/language-profile-matrix.json"
    ))
    .unwrap();
    // Python cases carry no language; JavaScript and TypeScript cases are checked against
    // the JavaScript build allowance, which approves the same eight host interfaces.
    let allowance = match case.get("language").and_then(|value| value.as_str()) {
        None | Some("python") => &matrix["profiles"]["python"]["evidence"]["januaryAlphaAllowance"],
        Some("javascript" | "typescript") => {
            &matrix["profiles"]["javascript"]["evidence"]["javascriptBuildAllowance"]
        }
        Some(other) => panic!("unknown case language {other}"),
    };
    for import in &validated.imports {
        assert!(
            allowance["imports"]
                .as_array()
                .unwrap()
                .iter()
                .any(|value| value.as_str() == Some(import)),
            "sample imports an interface outside the owner allowance: {import}"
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
    // JavaScript components embed a SpiderMonkey engine and need a larger operator-test budget.
    let javascript = matches!(
        case.get("language").and_then(|value| value.as_str()),
        Some("javascript" | "typescript")
    );
    let loaded = compiler
        .compile_declared(
            cache::CONTRACT_VERSION,
            bytes,
            CompileLimits {
                input_bytes: 64 * 1024 * 1024,
                // The embedded CPython component needs more compile time than
                // the small profile fixtures. This is an operator-test budget.
                cpu_seconds: if javascript { 1200 } else { 360 },
                memory_bytes: 4 * 1024 * 1024 * 1024,
                wall_clock_deadline: Instant::now()
                    + Duration::from_secs(if javascript { 1800 } else { 600 }),
            },
            &AtomicBool::new(false),
            Some(&validated.imports),
        )
        .unwrap();
    (validated.imports, loaded, dir)
}

fn execute(imports: &[String], loaded: &cache::Loaded, case: &serde_json::Value) {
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
    assert_eq!(imports.len(), 8);
    for import in imports {
        assert!(host::import_allowed(import, &context.grants));
    }
    let bindings = Arc::new(LoggingOnly::default());
    let mut host = Host::new(context, bindings.clone());
    host.set_fuel(100_000_000);
    host.set_max_host_calls(201);
    host.set_until(Instant::now() + Duration::from_secs(30));
    let input = serde_json::to_vec(&case["input"]).unwrap();
    let outcome = host::execute(loaded, host, &input);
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
