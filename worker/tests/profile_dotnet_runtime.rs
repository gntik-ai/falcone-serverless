//! Operator-only .NET qualification; no default guest build.
use falcone_serverless_worker::{
    artifact::{self, supervisor::CompileLimits},
    cache,
    host::{self, Context, Host},
};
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
fn scratch(name: &str) -> Scratch {
    let path = std::env::temp_dir().join(format!(
        "{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&path).unwrap();
    Scratch(path)
}
#[test]
#[ignore = "operator-run: requires FS_TOOLCHAIN_CACHE and trusted image"]
fn built_profile_components() {
    let Some(cache_root) = std::env::var_os("FS_TOOLCHAIN_CACHE") else {
        println!(
            "SKIPPED: FS_TOOLCHAIN_CACHE unset; no guest executed, Dotnet remains disabled and UNVERIFIED"
        );
        return;
    };
    let components = std::env::var_os("FS_PROFILE_COMPONENTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(cache_root).join("profile-dotnet"));
    let evidence = components.join("evidence");
    let manifest: toml::Value =
        toml::from_str(&fs::read_to_string(evidence.join("manifest.toml")).unwrap()).unwrap();
    let exe = std::env::current_exe().unwrap();
    let parent = exe.parent().unwrap();
    let binaries = if parent.file_name().is_some_and(|n| n == "deps") {
        parent.parent().unwrap()
    } else {
        parent
    };
    let dir = scratch("dotnet-runtime");
    let mut compiler = cache::Cache::new(&dir.0, binaries.join("artifact-compile-child")).unwrap();
    for workload in manifest["workloads"].as_array().unwrap() {
        let name = workload["name"].as_str().unwrap();
        let bytes = fs::read(components.join(format!("{name}.wasm"))).unwrap();
        let validated = artifact::validate::validate(&bytes, bytes.len()).unwrap();
        let falcone = manifest["wit"]["interfaces"].as_array().unwrap();
        for import in &validated.imports {
            assert!(
                falcone.iter().any(|v| v.as_str() == Some(import)),
                "{name}: qualification failure: forbidden import {import}"
            );
        }
        println!("{name} imports: {:?}", validated.imports);
        let loaded = compiler
            .compile_declared(
                cache::CONTRACT_VERSION,
                &bytes,
                CompileLimits {
                    input_bytes: 64 * 1024 * 1024,
                    cpu_seconds: 120,
                    memory_bytes: 4 * 1024 * 1024 * 1024,
                    wall_clock_deadline: Instant::now() + Duration::from_secs(300),
                },
                &AtomicBool::new(false),
                Some(&validated.imports),
            )
            .unwrap();
        let mut host = Host::new(Context::default(), Arc::new(NoCapabilities));
        host.set_fuel(100_000_000);
        host.set_max_host_calls(10_000);
        host.set_until(Instant::now() + Duration::from_secs(30));
        let input = fs::read(evidence.join(workload["input"].as_str().unwrap())).unwrap();
        let expected: serde_json::Value = serde_json::from_slice(
            &fs::read(evidence.join(workload["expected"].as_str().unwrap())).unwrap(),
        )
        .unwrap();
        let output = host::execute(&loaded, host, &input).result.unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
            expected,
            "{name}"
        );
    }
    println!(
        "{}",
        serde_json::json!({"check":"profile_dotnet","status":"passed"})
    );
}

#[test]
#[ignore = "operator-run: requires FS_TOOLCHAIN_CACHE and trusted image"]
fn offline_build() {
    if std::env::var_os("FS_TOOLCHAIN_CACHE").is_none() {
        println!("SKIPPED: FS_TOOLCHAIN_CACHE unset; dotnet disabled and UNVERIFIED");
        return;
    }
    let dir = scratch("dotnet-build");
    assert!(
        std::process::Command::new("bash")
            .arg(
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("qualification/dotnet/build-profile.sh")
            )
            .env("FS_PROFILE_COMPONENTS", dir.0.join("components"))
            .status()
            .unwrap()
            .success()
    );
}

struct NoCapabilities;
impl host::Bindings for NoCapabilities {
    fn call(&self, _: &Context, _: host::Operation) -> Result<host::Reply, host::HostError> {
        panic!("pure workload unexpectedly called a capability")
    }
}
