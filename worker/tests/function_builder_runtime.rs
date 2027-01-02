//! Execute raw components produced by the beta function-builder image.
//! This does not enable source builds or establish security qualification.
//!
//! `builder_setting_components` (issue #548) and `builder_clock_components` (issue #562) are part
//! of `cargo test`. They build two-setting components and clock probes with the image
//! `FS_BUILDER_IMAGE` names and run them here.
//! It uses Docker, or with `FS_TEST_CLUSTER=1` restricted pods in the shared namespace
//! (`FS_TEST_NAMESPACE_MODE=shared`, `FS_TEST_NAMESPACE`). Without an image it says it skipped.
use falcone_serverless_worker::{
    artifact::{self, supervisor::CompileLimits},
    cache,
    host::{self, Context, Host},
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

#[path = "function_builder_capabilities/support.rs"]
mod capabilities;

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
fn builder_engine_matches_workspace_and_owner_matrix() {
    let workspace: toml::Value = toml::from_str(include_str!("../../Cargo.toml")).unwrap();
    let engine = artifact::cache_key::ENGINE_VERSION;
    assert_eq!(engine, "48.0.12");
    assert_eq!(
        workspace["workspace"]["dependencies"]["wasmtime"]["version"].as_str(),
        Some("=48.0.12")
    );
    let matrix: serde_json::Value = serde_json::from_str(include_str!(
        "../../docs/contracts/language-profile-matrix.json"
    ))
    .unwrap();
    for profile in matrix["profiles"].as_object().unwrap().values() {
        assert_eq!(profile["wasmtimeVersion"], engine);
    }
}

#[test]
#[ignore = "requires components from the function-builder image regression suite"]
fn builder_components() {
    run_cases(&PathBuf::from(
        std::env::var_os("FS_BUILDER_CASES").expect("FS_BUILDER_CASES required"),
    ));
}

#[test]
fn builder_setting_components() {
    build_and_run("builder_setting_components", "--settings-only");
}

/// Issue #562: a probe in each of the six languages reads the worker's clock.
#[test]
fn builder_clock_components() {
    build_and_run("builder_clock_components", "--clock-only");
}

/// Issue #566: local TLS and secret cases execute inside the restricted shared-cluster pod.
#[test]
fn builder_capabilities_cluster() {
    if std::env::var("FS_TEST_CLUSTER").as_deref() != Ok("1") {
        writeln!(
            std::io::stderr(),
            "SKIP builder_capabilities_cluster: set FS_TEST_CLUSTER=1 and FS_BUILDER_IMAGE"
        )
        .unwrap();
        return;
    }
    let image = std::env::var("FS_BUILDER_IMAGE").expect("FS_BUILDER_IMAGE required");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("function-builder");
    let directory =
        Scratch(std::env::temp_dir().join(format!("builder-capabilities-{}", std::process::id())));
    let mut build = Command::new("python3");
    build
        .arg(root.join("qualify.py"))
        .args([
            "--backend",
            "cluster",
            "--capabilities-only",
            "--image",
            &image,
            "--out",
        ])
        .arg(&directory.0);
    if std::env::var_os("FS_BUILDER_OVERLAY").is_some() {
        build.arg("--overlay");
    }
    assert!(build.status().unwrap().success());
    assert!(
        Command::new("python3")
            .arg(root.join("cluster_runtime.py"))
            .args(["--image", &image, "--cases"])
            .arg(&directory.0)
            .arg("--runner")
            .arg(std::env::current_exe().unwrap())
            .arg("--compiler")
            .arg(env!("CARGO_BIN_EXE_artifact-compile-child"))
            .status()
            .unwrap()
            .success()
    );
}

/// Builds the selected cases with `FS_BUILDER_IMAGE` and runs them here.
fn build_and_run(test: &str, selection: &str) {
    let Some(image) = std::env::var_os("FS_BUILDER_IMAGE").filter(|image| !image.is_empty()) else {
        // Written past the test harness's capture, so a passing run still says it skipped.
        let mut stderr = std::io::stderr();
        writeln!(
            stderr,
            "SKIP {test}: no component was built; set FS_BUILDER_IMAGE to a function-builder \
             image of this checkout"
        )
        .unwrap();
        return;
    };
    let directory = Scratch(std::env::temp_dir().join(format!("{test}-{}", std::process::id())));
    let cluster = std::env::var_os("FS_TEST_CLUSTER").is_some_and(|value| value == "1");
    let status = Command::new("python3")
        .arg("-B")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("function-builder/qualify.py"))
        .arg(selection)
        .args(["--backend", if cluster { "cluster" } else { "docker" }])
        .arg("--image")
        .arg(image)
        .arg("--out")
        .arg(&directory.0)
        .status()
        .expect("python3 is required to build the components");
    assert!(status.success(), "{test}: building the components failed");
    run_cases(&directory.0);
}

fn run_cases(directory: &Path) {
    let cases: serde_json::Value =
        serde_json::from_slice(&fs::read(directory.join("cases.json")).unwrap()).unwrap();
    // Consecutive cases that name the same component (different inputs) compile it once; only
    // one compiled component is kept at a time.
    let mut compiled = None;
    for (index, case) in cases.as_array().unwrap().iter().enumerate() {
        eprintln!("builder case {index}: {}", case["language"]);
        if case["clock"] == true {
            run_clock_case(directory, case, &mut compiled);
        } else if case["capabilities"] == true {
            let (imports, loaded) = load(directory, case, &mut compiled);
            capabilities::execute(imports, loaded, case);
        } else {
            run_case(directory, case, &mut compiled);
        }
    }
    for (language, allowance) in [
        ("go", "goBuildAllowance"),
        ("dotnet", "dotnetBuildAllowance"),
        ("java", "javaBuildAllowance"),
    ] {
        let repeated: Vec<_> = cases
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| {
                case["language"] == language
                    && case["clock"] != true
                    && case["capabilities"] != true
            })
            .collect();
        // One instance per component: consecutive cases that name the same one.
        for component in repeated.chunk_by(|a, b| a["component"] == b["component"]) {
            run_repeated_cases(directory, component, language, allowance);
        }
    }
}

type Compiled = (Vec<String>, cache::Loaded, Scratch);

fn run_case(
    directory: &std::path::Path,
    case: &serde_json::Value,
    compiled: &mut Option<(String, Compiled)>,
) {
    let (imports, loaded) = load(directory, case, compiled);
    execute(imports, loaded, case);
}

fn load<'a>(
    directory: &Path,
    case: &serde_json::Value,
    compiled: &'a mut Option<(String, Compiled)>,
) -> (&'a [String], &'a cache::Loaded) {
    let component = case["component"].as_str().unwrap();
    if compiled.as_ref().is_none_or(|(name, _)| name != component) {
        *compiled = None;
        let bytes = fs::read(directory.join(component)).unwrap();
        *compiled = Some((component.to_owned(), compile(&bytes, case)));
    }
    let (_, (imports, loaded, _scratch)) = compiled.as_ref().unwrap();
    (imports, loaded)
}

fn compile(bytes: &[u8], case: &serde_json::Value) -> Compiled {
    let validated = artifact::validate::validate(bytes, 64 * 1024 * 1024).unwrap();
    if case["language"] == "dotnet" {
        let memories: u32 = wasmparser::Parser::new(0)
            .parse_all(bytes)
            .map(|payload| match payload.unwrap() {
                wasmparser::Payload::MemorySection(memories) => memories.count(),
                _ => 0,
            })
            .sum();
        assert_eq!(memories, 1, ".NET component must define one core memory");
    }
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
        Some("go") => &matrix["profiles"]["go"]["evidence"]["goBuildAllowance"],
        Some("dotnet") => &matrix["profiles"]["dotnet"]["evidence"]["dotnetBuildAllowance"],
        Some("java") => &matrix["profiles"]["java"]["evidence"]["javaBuildAllowance"],
        Some(other) => panic!("unknown case language {other}"),
    };
    let secret_helper = case["secretHelper"] == true;
    let listed = |field: &str, import: &String| {
        allowance[field]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value.as_str() == Some(import))
    };
    for import in &validated.imports {
        assert!(
            listed("imports", import) || (secret_helper && listed("secretsHelperImports", import)),
            "sample imports an interface outside the owner allowance: {import}"
        );
    }
    assert_eq!(
        validated
            .imports
            .iter()
            .any(|import| import.starts_with("falcone:host/secrets@")),
        secret_helper,
        "only a source that uses the secret helper imports falcone:host/secrets"
    );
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
    // JavaScript and Java components embed a SpiderMonkey engine and need a larger
    // operator-test budget.
    let javascript = matches!(
        case.get("language").and_then(|value| value.as_str()),
        Some("javascript" | "typescript" | "java")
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

// Match builder.expected_imports: plain sources retain the owner's full world;
// helper sources select sourceImports plus their helpers. Native toolchains also prune
// unused declarations from plain worlds, leaving the same sourceImports baseline.
fn source_case_imports(case: &serde_json::Value) -> std::collections::BTreeSet<String> {
    let matrix: serde_json::Value = serde_json::from_str(include_str!(
        "../../docs/contracts/language-profile-matrix.json"
    ))
    .unwrap();
    let (language, name) = match case["language"].as_str() {
        None | Some("python") => ("python", "januaryAlphaAllowance"),
        Some("javascript" | "typescript") => ("javascript", "javascriptBuildAllowance"),
        Some("go") => ("go", "goBuildAllowance"),
        Some("java") => ("java", "javaBuildAllowance"),
        Some("dotnet") => ("dotnet", "dotnetBuildAllowance"),
        other => panic!("not a source case: {other:?}"),
    };
    let allowance = &matrix["profiles"][language]["evidence"][name];
    let helpers: Vec<&str> = [
        ("httpHelper", "httpHelperImports"),
        ("secretHelper", "secretsHelperImports"),
    ]
    .into_iter()
    .filter(|(flag, _)| case[*flag] == true)
    .map(|(_, field)| field)
    .collect();
    let native = matches!(language, "go" | "dotnet");
    let fields = if helpers.is_empty() && !native {
        vec!["imports"]
    } else {
        [vec!["sourceImports"], helpers].concat()
    };
    fields
        .iter()
        .flat_map(|field| allowance[field].as_array().unwrap())
        .map(|value| value.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn source_case_imports_follow_owner_matrix() {
    let matrix: serde_json::Value = serde_json::from_str(include_str!(
        "../../docs/contracts/language-profile-matrix.json"
    ))
    .unwrap();
    for language in [None, Some("python"), Some("javascript"), Some("typescript")] {
        let (profile, name) = match language {
            None | Some("python") => ("python", "januaryAlphaAllowance"),
            _ => ("javascript", "javascriptBuildAllowance"),
        };
        let allowance = &matrix["profiles"][profile]["evidence"][name];
        for http_helper in [false, true] {
            let case = serde_json::json!({"language": language, "httpHelper": http_helper});
            let expected: std::collections::BTreeSet<String> = if http_helper {
                allowance["sourceImports"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .chain(allowance["httpHelperImports"].as_array().unwrap())
                    .map(|value| value.as_str().unwrap().to_owned())
                    .collect()
            } else {
                allowance["imports"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|value| value.as_str().unwrap().to_owned())
                    .collect()
            };
            assert_eq!(source_case_imports(&case), expected);
            assert_eq!(expected.len(), if http_helper { 4 } else { 9 });
        }
        let case = serde_json::json!({"language": language, "secretHelper": true});
        assert!(source_case_imports(&case).contains("falcone:host/secrets@0.2.0"));
        assert_eq!(source_case_imports(&case).len(), 4);
    }
}

fn execute(imports: &[String], loaded: &cache::Loaded, case: &serde_json::Value) {
    let context = sample_context();
    let dotnet = case["language"] == "dotnet";
    assert_eq!(
        imports
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        source_case_imports(case)
    );
    for import in imports {
        assert!(host::import_allowed(import, &context.grants));
    }
    let bindings = Arc::new(LoggingOnly::default());
    let mut host = Host::new(context, bindings.clone());
    // The Java manifest's budget: its start alone needs more than the others' 100,000,000.
    host.set_fuel(if dotnet {
        let fuel = case["fuel"].as_u64().expect(".NET manifest fuel required");
        assert_eq!(fuel, 500_000_000);
        fuel
    } else if case["language"] == "java" {
        220_000_000
    } else {
        100_000_000
    });
    host.set_max_host_calls(1024);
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

fn host_millis() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as f64
}

fn numbers(value: &serde_json::Value) -> Vec<f64> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|number| number.as_f64().unwrap())
        .collect()
}

/// Accepts each log line after 30 ms, so the guest has something to measure.
struct SlowLog;
impl host::Bindings for SlowLog {
    fn call(
        &self,
        _: &Context,
        operation: host::Operation,
    ) -> Result<host::Reply, host::HostError> {
        assert!(matches!(operation, host::Operation::Log { .. }));
        std::thread::sleep(Duration::from_millis(30));
        Ok(host::Reply::Empty)
    }
}

/// Issue #562: the probes in `examples/clock.*` return every customary "now" reading as
/// milliseconds since 1970 (`dates`, local ones taken as UTC), the milliseconds elapsed since
/// the probe logged a line (`steady`) and one reading taken before the call (`early`).
fn run_clock_case(
    directory: &Path,
    case: &serde_json::Value,
    compiled: &mut Option<(String, Compiled)>,
) {
    let language = case["language"].as_str().unwrap().to_owned();
    let (imports, loaded) = load(directory, case, compiled);
    assert!(
        imports
            .iter()
            .any(|name| name == "falcone:host/clock@0.2.0"),
        "{language}: {imports:?}"
    );
    assert!(
        !imports.iter().any(|name| name.starts_with("wasi:clocks/")),
        "{language}: {imports:?}"
    );
    // The component was built and compiled before this: each call must see its own time.
    let new_host = |max_host_calls| {
        let mut host = Host::new(sample_context(), Arc::new(SlowLog));
        host.set_fuel(500_000_000);
        host.set_max_host_calls(max_host_calls);
        host.set_until(Instant::now() + Duration::from_secs(30));
        host
    };
    let call = |max_host_calls| {
        let host = new_host(max_host_calls);
        let before = host_millis();
        let outcome = host::execute(loaded, host, b"{}");
        (before, outcome.result, host_millis())
    };
    // Checks one call's readings against the host's clock around that call. `started` is when
    // its instance was created: a reading the guest takes while starting dates from then.
    let check =
        |started: f64, before: f64, result: Result<Vec<u8>, host::ExecuteError>, after: f64| {
            let output: serde_json::Value = serde_json::from_slice(&result.unwrap()).unwrap();
            let near = |time: f64| time >= before - 2000.0 && time <= after + 2000.0;
            let dates = numbers(&output["dates"]);
            assert!(!dates.is_empty());
            assert!(
                dates.iter().all(|time| near(*time)),
                "{language}: {dates:?} is not within two seconds of {before}"
            );
            // Zero is a reading taken while the component was built.
            let early = output["early"].as_f64().unwrap();
            assert!(
                early == 0.0 || (early >= started - 2000.0 && early <= after + 2000.0),
                "{language}: the build's time was kept: {early}"
            );
            let steady = numbers(&output["steady"]);
            assert!(
                steady.len() > 2 && steady[0] == 0.0,
                "{language}: {steady:?}"
            );
            assert!(steady.is_sorted(), "{language}: went back: {steady:?}");
            assert!(
                steady.iter().all(|time| time.fract() == 0.0),
                "{language}: finer than 1 ms: {steady:?}"
            );
            let elapsed = steady[steady.len() - 1];
            assert!(
                (29.0..=after - before + 1.0).contains(&elapsed),
                "{language}: {elapsed} ms elapsed"
            );
            dates[0]
        };
    let read = || {
        let (before, result, after) = call(1024);
        check(before, before, result, after)
    };
    let first = read();
    let pause = Duration::from_millis(2500);
    std::thread::sleep(pause);
    let second = read();
    assert!(
        second - first >= pause.as_millis() as f64 - 100.0,
        "{language}: {}",
        second - first
    );
    // Instantiated in advance and invoked later than the two-second tolerance: a time kept
    // from the initialisation fails the checks on the handler's readings. A value the language
    // reads while the instance starts (a Go package variable) may date from then, never from
    // the build.
    let started = host_millis();
    let Ok(prepared) = host::Prepared::new(loaded, new_host(1024)) else {
        panic!("{language}: preparation failed");
    };
    std::thread::sleep(Duration::from_millis(3000));
    let before = host_millis();
    let outcome = prepared.call(b"{}");
    check(started, before, outcome.result, host_millis());
    // Every reading is a host call of the same budget.
    let (_, result, _) = call(8);
    assert_eq!(
        result.unwrap_err().code,
        "host_call_budget_exceeded",
        "{language}"
    );
}

// The function world declares all eight interfaces even for a pure handler.
// These sample-only scopes admit those imports; bindings allow only captured log calls.
fn sample_context() -> Context {
    Context {
        grants: host::Grants {
            prefixes: vec!["python-510/sample".into()],
            hosts: vec!["python-510.invalid".into()],
            topics: vec!["python-510-sample".into()],
            targets: vec!["python-510-sample".into()],
        },
        ..Context::default()
    }
}

// A single Go, Java or .NET instance handles every input, including after errors/log overflow.
// This also catches stale ABI result buffers and a log sink that was not reset between calls.
#[derive(Debug, wasmtime::component::ComponentType, wasmtime::component::Lift)]
#[component(variant)]
enum HandlerError {
    #[component(name = "invalid-input")]
    InvalidInput(String),
    #[component(name = "failed")]
    Failed(String),
}

fn run_repeated_cases(
    directory: &std::path::Path,
    cases: &[&serde_json::Value],
    language: &str,
    allowance: &str,
) {
    let bytes = fs::read(directory.join(cases[0]["component"].as_str().unwrap())).unwrap();
    assert!(bytes.len() <= 18 * 1024 * 1024);
    let validated = artifact::validate::validate(&bytes, bytes.len()).unwrap();
    let matrix: serde_json::Value = serde_json::from_str(include_str!(
        "../../docs/contracts/language-profile-matrix.json"
    ))
    .unwrap();
    let allowance = &matrix["profiles"][language]["evidence"][allowance];
    for import in validated.imports {
        assert!(
            allowance["imports"]
                .as_array()
                .unwrap()
                .iter()
                .any(|name| name == &import)
        );
    }
    // Trusted test fixture only, compiled from validated raw component bytes, never native input.
    // No fuel limit here: the qualification API cannot seed store fuel before initialization.
    // All cases also run through compile_declared/execute with the manifest budgets.
    let engine = wasmtime::Engine::default();
    let logs = Arc::new(LoggingOnly::default());
    let mut host = Host::new(sample_context(), logs.clone());
    host.set_max_host_calls(1024);
    host.set_until(Instant::now() + Duration::from_secs(30));
    let (mut store, instance) = host::instantiate(&engine, bytes, host).unwrap();
    let (_, interface) = instance
        .get_export(&mut store, None, artifact::validate::HANDLER_EXPORT)
        .unwrap();
    let (_, handle) = instance
        .get_export(&mut store, Some(&interface), "handle")
        .unwrap();
    let call = instance
        .get_typed_func::<(&[u8],), (Result<Vec<u8>, HandlerError>,)>(&mut store, handle)
        .unwrap();
    for case in cases {
        logs.0.lock().unwrap().clear();
        let input = serde_json::to_vec(&case["input"]).unwrap();
        let (output,) = call.call(&mut store, (&input,)).unwrap();
        if let Some(expected) = case.get("error") {
            match output.unwrap_err() {
                HandlerError::Failed(message) => assert_eq!(message, expected.as_str().unwrap()),
                HandlerError::InvalidInput(message) => {
                    panic!("expected failed, got invalid-input: {message}")
                }
            }
        } else {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&output.unwrap()).unwrap(),
                case["expected"]
            );
        }
        assert_eq!(
            serde_json::to_value(&*logs.0.lock().unwrap()).unwrap(),
            case["logs"]
        );
    }
}

/// The exact production image build must omit the loopback/root override.
#[test]
fn production_worker_excludes_capability_test_hook() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest: toml::Value =
        toml::from_str(&fs::read_to_string(root.join("Cargo.toml")).unwrap()).unwrap();
    let features = manifest["features"].as_table().unwrap();
    let mut pending = vec!["default".to_owned()];
    let mut seen = std::collections::BTreeSet::new();
    while let Some(feature) = pending.pop() {
        assert_ne!(
            feature, "qualification-hooks",
            "test hooks must not be a default feature"
        );
        if seen.insert(feature.clone())
            && let Some(values) = features.get(&feature).and_then(toml::Value::as_array)
        {
            pending.extend(
                values
                    .iter()
                    .filter_map(toml::Value::as_str)
                    .map(str::to_owned),
            );
        }
    }
    let image = fs::read_to_string(root.join("Containerfile")).unwrap();
    let build = "cargo build --release --locked -p falcone-serverless-worker";
    assert!(image.lines().any(|line| line == format!("RUN {build}")));
    assert!(
        !image.contains("--features")
            && !image.contains("--all-features")
            && !image.contains("qualification-hooks")
    );
    let output = Command::new("cargo")
        .args(build.split_whitespace().skip(1))
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.parent().unwrap().join("target"));
    let target = if target.is_absolute() {
        target
    } else {
        root.join(target)
    };
    let binary = fs::read(target.join("release/falcone-serverless-worker")).unwrap();
    // Assemble only at runtime, so the positive control's marker belongs to the hook.
    let encoded = std::hint::black_box([
        28, 27, 22, 25, 21, 20, 31, 5, 111, 108, 108, 5, 22, 21, 25, 27, 22, 5, 14, 22, 9, 5, 14,
        31, 9, 14, 5, 21, 20, 22, 3,
    ]);
    let marker: Vec<u8> = encoded.into_iter().map(|byte| byte ^ 90).collect();
    let contains = |bytes: &[u8]| {
        bytes
            .windows(marker.len())
            .any(|window| window == marker.as_slice())
    };
    assert!(
        !contains(&binary),
        "production worker contains the TLS test hook"
    );
    assert!(
        contains(&fs::read(std::env::current_exe().unwrap()).unwrap()),
        "positive control: test build must contain the hook"
    );
}

/// Stored raw components from the unchanged 49.0.5-era builder run without a
/// build or a registry. Historical imports are checked against their recorded
/// manifest, then admitted by the current worker; they need not import newer
/// optional capabilities such as the clock.
#[test]
fn stored_builder_components_survive_engine_move() {
    use sha2::{Digest, Sha256};
    use std::process::Stdio;
    let fixtures: [(&str, &[u8]); 2] = [
        ("go", include_bytes!("fixtures/engine-migration/go.wasm.xz")),
        (
            "dotnet",
            include_bytes!("fixtures/engine-migration/dotnet.wasm.xz"),
        ),
    ];
    let provenance: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/engine-migration/provenance.json")).unwrap();
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/engine-migration/cases.json")).unwrap();
    assert_eq!(provenance["engine"], "49.0.5");
    assert_eq!(cases.as_array().unwrap().len(), fixtures.len());
    assert_eq!(
        provenance["components"].as_object().unwrap().len(),
        fixtures.len()
    );
    assert_eq!(
        provenance["omitted_languages"],
        serde_json::json!(["python", "javascript", "typescript", "java"])
    );
    let directory =
        Scratch(std::env::temp_dir().join(format!("engine-migration-{}", std::process::id())));
    fs::create_dir_all(&directory.0).unwrap();
    for (language, packed) in fixtures {
        let record = &provenance["components"][language];
        assert_eq!(format!("{:x}", Sha256::digest(packed)), record["xz_sha256"]);
        let result = &record["result"];
        assert_eq!(result["manifest"]["engineVersion"], "49.0.5");
        let path = directory.0.join(format!("{language}.wasm"));
        let mut unpack = Command::new("python3")
            .args(["-c", include_str!("fixtures/engine-migration/unpack.py")])
            .arg(&path)
            .arg(result["artifactDigest"].as_str().unwrap())
            .arg(result["componentSize"].as_u64().unwrap().to_string())
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        unpack.stdin.take().unwrap().write_all(packed).unwrap();
        let output = unpack.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let bytes = fs::read(&path).unwrap();
        let case = cases
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["language"] == language)
            .unwrap();
        let (imports, loaded, _cache) = compile(&bytes, case);
        let recorded: std::collections::BTreeSet<_> = result["manifest"]["imports"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            imports
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>(),
            recorded
        );
        for _ in 0..2 {
            let logs = Arc::new(LoggingOnly::default());
            let mut host = Host::new(sample_context(), logs.clone());
            host.set_fuel(case["fuel"].as_u64().unwrap());
            host.set_max_host_calls(
                result["manifest"]["budgets"]["maxHostCalls"]
                    .as_u64()
                    .unwrap(),
            );
            host.set_until(Instant::now() + Duration::from_secs(30));
            let output = host::execute(&loaded, host, &serde_json::to_vec(&case["input"]).unwrap())
                .result
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
                case["expected"],
                "{language}"
            );
            assert_eq!(
                serde_json::to_value(&*logs.0.lock().unwrap()).unwrap(),
                case["logs"],
                "{language}"
            );
        }
        eprintln!("PASS stored {language} component without rebuilding");
    }
}
