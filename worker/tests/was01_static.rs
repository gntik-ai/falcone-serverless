//! WAS-01 qualification inputs; validates source only, never executes a guest.
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
use toml::Value;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()
}

fn document(path: &str) -> Value {
    toml::from_str(&fs::read_to_string(root().join(path)).unwrap()).unwrap()
}

fn inventory_valid(root: &Path, path: &str, digest: &str) -> bool {
    let path = root.join(path);
    path.is_file()
        && fs::read(path).is_ok_and(|bytes| format!("{:x}", Sha256::digest(bytes)) == digest)
}

#[test]
fn pinned_versions_and_inventory() {
    let versions = document("worker/qualification/was-01/versions.toml");
    let workspace = document("Cargo.toml");
    let dependency = &workspace["workspace"]["dependencies"]["wasmtime"];
    let requirement = dependency["version"].as_str().unwrap();
    assert!(requirement.starts_with('='));
    assert_eq!(dependency["default-features"].as_bool(), Some(false));
    assert_eq!(
        dependency["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "cranelift",
            "runtime",
            "std",
            "wat",
            "component-model",
            "parallel-compilation"
        ]
    );
    assert_eq!(
        document("worker/Cargo.toml")["dependencies"]["wasmtime"]["workspace"].as_bool(),
        Some(true)
    );
    let lock = document("Cargo.lock");
    let packages: Vec<_> = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["name"].as_str() == Some("wasmtime"))
        .collect();
    assert_eq!(packages.len(), 1);
    for package in lock["package"].as_array().unwrap() {
        let name = package["name"].as_str().unwrap();
        let expected = if name.starts_with("wasmtime") || name.starts_with("pulley-") {
            Some("48.0.12")
        } else if name.starts_with("cranelift-") {
            Some("0.135.12")
        } else if ["wasm-metadata", "wasmprinter", "wit-component"].contains(&name) {
            Some("0.254.2")
        } else if name == "rayon" {
            Some("1.12.0")
        } else {
            None
        };
        if let Some(expected) = expected {
            assert_eq!(package["version"].as_str(), Some(expected), "{name}");
        }
    }
    assert_eq!(
        packages[0]["version"].as_str(),
        requirement.strip_prefix('=')
    );
    assert_eq!(
        versions["wasmtime_version"].as_str(),
        requirement.strip_prefix('=')
    );
    // The qualification inventory records the exact engine build, so a feature change is visible there.
    assert_eq!(versions["wasmtime_default_features"].as_bool(), Some(false));
    assert_eq!(versions["wasmtime_features"], dependency["features"]);
    for (key, expected) in [
        ("compilation_backend", "cranelift"),
        ("wasi_interface", "none"),
        ("qualification_status", "unqualified"),
        ("target_arch", std::env::consts::ARCH),
        ("target_os", std::env::consts::OS),
        ("kubernetes_version", "unverified"),
        ("openshift_version", "unverified"),
        ("namespaced_permissions", "unverified"),
    ] {
        assert_eq!(versions[key].as_str(), Some(expected), "{key}");
    }
    assert_eq!(
        versions["rust_toolchain"],
        document("rust-toolchain.toml")["toolchain"]["channel"]
    );
    let path = versions["contract_inventory_path"].as_str().unwrap();
    let digest = versions["contract_inventory_sha256"].as_str().unwrap();
    assert!(inventory_valid(root(), path, digest));
    // The v1 inventory digest is retired: the pin follows the v1.2 inventory (OPS-01.t1).
    let v1_digest = "c9c4921595cfe5e0662e082d1af860453e4c40e49e473f4baa213fa11f871973";
    assert_ne!(digest, v1_digest);
    assert!(!inventory_valid(root(), path, v1_digest));
    assert!(!inventory_valid(root(), path, &"0".repeat(64)));
    assert!(!inventory_valid(root(), "missing-was01-inventory", digest));
    assert!(!inventory_valid(root(), "docs/contracts", digest));
    assert!(!inventory_valid(root(), path, &digest.to_uppercase()));
}

fn fixture_names_valid(names: &[String]) -> bool {
    let mut names = names.to_vec();
    names.sort();
    names
        == [
            "capability-abi-edges.wat",
            "capability-checkpoint.wat",
            "capability-context.wat",
            "capability-events.wat",
            "capability-handles.wat",
            "capability-http.wat",
            "capability-import.wat",
            "capability-logging.wat",
            "capability-random.wat",
            "capability-realloc-callback.wat",
            "capability-stale-handles.wat",
            "capability-storage.wat",
            "capability-table.wat",
            "capability-workflows.wat",
            "infinite_loop.wat",
            "valid.wat",
        ]
}

fn fixture_valid(name: &str, source: &str) -> bool {
    // Module::new uses the locked wat parser and wasmparser validator. No instance
    // is created and no guest executes. Exact source tokens also freeze the bodies.
    let engine = wasmtime::Engine::default();
    let Ok(module) = wasmtime::Module::new(&engine, source) else {
        return false;
    };
    let expected = match name {
        "valid.wat" => "(module (func (export \"run\") (result i32) i32.const 42))",
        "infinite_loop.wat" => "(module (func (export \"run\") (loop br 0)))",
        _ => return false,
    };
    let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    module.imports().len() == 0 && compact(source) == compact(expected)
}

#[test]
fn embedded_fixtures_are_exact_and_import_free() {
    let dir = root().join("worker/src/qualification/fixtures");
    let mut names = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    assert!(fixture_names_valid(&names));
    for required in names.iter() {
        let missing = names
            .iter()
            .filter(|name| *name != required)
            .cloned()
            .collect::<Vec<_>>();
        assert!(!fixture_names_valid(&missing), "missing {required}");
    }
    names.push("extra.wat".into());
    assert!(!fixture_names_valid(&names));
    for name in ["valid.wat", "infinite_loop.wat"] {
        let source = fs::read_to_string(dir.join(name)).unwrap();
        assert!(fixture_valid(name, &source), "{name}");
        let imported = source.replacen("(module", "(module (import \"host\" \"call\" (func))", 1);
        assert!(!fixture_valid(name, &imported));
        assert!(!fixture_valid(
            name,
            &source.replace("42", "41").replace("br 0", "br 1")
        ));
    }
}

/// The hard rule "a tenant-supplied precompiled artifact is never deserialized" is enforced by
/// rejecting `deserialize` in every `worker/src` file, except the trusted `cache/load.rs`.
///
/// Files under `worker/src/api/` are the one other place that may use the word: they parse JSON
/// requests with serde (`serde::Deserialize`, a hand-written `fn deserialize` and
/// `deserialize_with` attributes, and the trait call `T::deserialize(input)`) and load no
/// code. Even there, and in every other file, any
/// Wasmtime artifact-loading API still fails the guard (`loads_precompiled_code`), so the
/// allowance can never carry a `Module` or `Component` load.
fn json_parsing(path: &Path, source: &str) -> bool {
    // The identity wire decoder uses this exact serde visitor entry point for
    // duplicate-member checks. This remains JSON-only and confined to the API tree.
    let source = if path == Path::new("api/identity_json.rs") {
        source.replace("d.deserialize_any(Visitor)", "")
    } else {
        source.to_owned()
    };
    path.starts_with("api")
        && source
            .replace("fn deserialize<", "")
            .replace("fn deserialize(", "")
            .replace("::deserialize(input)", "")
            .replace("deserialize_with", "")
            .find("deserialize")
            .is_none()
}

/// Wasmtime APIs that load precompiled native code: never allowed outside `cache/load.rs`.
fn loads_precompiled_code(source: &str) -> bool {
    [
        "Module::deserialize",
        "Component::deserialize",
        "deserialize_raw",
        "deserialize_file",
        "deserialize_open_file",
    ]
    .iter()
    .any(|api| source.contains(api))
}

fn source_valid(path: &Path, source: &str) -> bool {
    let engine = path == Path::new("qualification/engine.rs");
    let bin = path == Path::new("bin/qualification_runner.rs");
    let outcome = path == Path::new("qualification/outcome.rs");
    let runner = path == Path::new("qualification/runner.rs");
    let capability = [
        "host/mod.rs",
        "host/net.rs",
        "host/runtime.rs",
        "host/execute.rs",
        "main.rs",
        "qualification/execute_cases.rs",
        "qualification/capability_http.rs",
        "qualification/capability_invocations.rs",
        "qualification/leakage.rs",
    ]
    .iter()
    .any(|allowed| path == Path::new(allowed));
    (!source.contains("deserialize")
        || path == Path::new("cache/load.rs")
        || json_parsing(path, source))
        && (path == Path::new("cache/load.rs") || !loads_precompiled_code(source))
        && !source.contains("tests/")
        && (!source.contains("wasmtime::") || engine || bin || capability)
        && (!source.contains("Status::Passed") || outcome)
        && (!(runner || bin) || (!source.contains("env::args") && !source.contains("Engine::new")))
}

fn scan_sources(dir: &Path, prefix: &Path) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            scan_sources(&path, prefix);
        } else {
            let bytes = fs::read(&path).unwrap();
            assert!(
                source_valid(
                    path.strip_prefix(prefix).unwrap(),
                    &String::from_utf8_lossy(&bytes)
                ),
                "{}",
                path.display()
            );
        }
    }
}

#[test]
fn qualification_sources_obey_boundaries() {
    let src = root().join("worker/src");
    scan_sources(&src, &src);
    let engine = fs::read_to_string(src.join("qualification/engine.rs")).unwrap();
    assert!(engine.contains(".increment_epoch()"));
    assert!(engine.contains("Module::new("));
    assert!(engine.contains("include_str!(\"fixtures/valid.wat\")"));
    assert!(engine.contains("include_str!(\"fixtures/infinite_loop.wat\")"));
    let bin = fs::read_to_string(src.join("bin/qualification_runner.rs")).unwrap();
    assert!(bin.contains("run_checks("));
    for (path, source) in [
        ("qualification/engine.rs", "deserialize"),
        ("config.rs", "wasmtime::Engine"),
        ("host/other.rs", "wasmtime::Engine"),
        ("host/execute.rs.bak", "wasmtime::Engine"),
        ("qualification/execute_other.rs", "wasmtime::Engine"),
        ("host/nested/runtime.rs", "wasmtime::Engine"),
        ("qualification/capability_other.rs", "wasmtime::Engine"),
        ("qualification/leakage_other.rs", "wasmtime::Engine"),
        (
            "qualification/capability_invocations.rs.bak",
            "wasmtime::Engine",
        ),
        ("host/runtime.rs", "deserialize"),
        ("host/runtime.rs", "Status::Passed"),
        ("qualification/runner.rs", "Status::Passed"),
        ("qualification/runner.rs", "env::args()"),
        ("bin/qualification_runner.rs", "Engine::new()"),
        (
            "qualification/compile_cache_runner.rs",
            "include_bytes!(\"../../tests/fixtures/was-02/native.elf\")",
        ),
    ] {
        assert!(!source_valid(Path::new(path), source), "{path}: {source}");
    }
}

#[test]
fn native_load_exception_is_exactly_one_source_path() {
    assert!(source_valid(Path::new("cache/load.rs"), "deserialize"));
    for sibling in [
        "cache/other.rs",
        "cache/nested/load.rs",
        "artifact/load.rs",
        "qualification/load.rs",
        "cache/load.rs.bak",
    ] {
        assert!(
            !source_valid(Path::new(sibling), "deserialize"),
            "{sibling}"
        );
    }
}

#[test]
fn serde_json_parsing_is_allowed_only_under_the_api_directory() {
    let serde = "impl<'de> Deserialize<'de> for A {\n    fn deserialize<D: Deserializer<'de>>(d: D) {}\n}\n#[serde(deserialize_with = \"present\")]";
    for allowed in ["api/types.rs", "api/nested/more.rs", "api/mod.rs"] {
        assert!(source_valid(Path::new(allowed), serde), "{allowed}");
    }
    // The same code anywhere else, and in near misses of the directory name, still fails.
    for other in [
        "config.rs",
        "host/runtime.rs",
        "artifact/mod.rs",
        "api.rs",
        "server/identity.rs",
        "api_extra/types.rs",
        "apis/types.rs",
        "cache/other.rs",
        "qualification/api/types.rs",
        "api.rs/types.rs",
    ] {
        assert!(!source_valid(Path::new(other), serde), "{other}");
    }
    // Every Wasmtime load API fails everywhere, including under the api directory and inside
    // an otherwise allowed serde implementation.
    for api in [
        "Module::deserialize(&engine, bytes)",
        "Module::deserialize_file(&engine, path)",
        "Component::deserialize(&engine, bytes)",
        "Component::deserialize_file(&engine, path)",
        "Component::deserialize_open_file(&engine, file)",
        "Module::deserialize_open_file(&engine, file)",
        "Module::deserialize_raw(&engine, memory)",
        "Component::deserialize_raw(&engine, memory)",
        "loader.deserialize_raw(memory)",
        "wasmtime::Module::deserialize(&engine, bytes)",
    ] {
        for path in [
            "api/types.rs",
            "api/nested/loader.rs",
            "api/identity_json.rs",
            "host/runtime.rs",
            "qualification/leakage.rs",
            "config.rs",
        ] {
            let source = format!("{serde}\nfn load() {{ {api}; }}");
            assert!(!source_valid(Path::new(path), &source), "{path}: {api}");
        }
    }
    let visitor = format!("{serde}\nd.deserialize_any(Visitor)");
    assert!(source_valid(Path::new("api/identity_json.rs"), &visitor));
    for path in [
        "api/types.rs",
        "api/identity_json.rs.bak",
        "server/identity.rs",
    ] {
        assert!(!source_valid(Path::new(path), &visitor), "{path}");
    }
    let call = "let v = Vec::<String>::deserialize(input)?;";
    assert!(source_valid(Path::new("api/types.rs"), call));
    assert!(!source_valid(Path::new("config.rs"), call));
    for load in [
        "Module::deserialize(input)",
        "Component::deserialize(input)",
        "Vec::<u8>::deserialize(bytes)",
    ] {
        assert!(!source_valid(Path::new("api/types.rs"), load), "{load}");
    }
    // Other `deserialize` uses under api, such as a bare call, are not the serde forms.
    assert!(!source_valid(
        Path::new("api/types.rs"),
        "engine.deserialize_artifact(bytes)"
    ));
    assert!(!source_valid(
        Path::new("api/types.rs"),
        "fn load() { deserialize(bytes) }"
    ));
    // The trusted loader exception is unchanged.
    assert!(source_valid(
        Path::new("cache/load.rs"),
        "Module::deserialize(&engine, bytes)"
    ));
}
