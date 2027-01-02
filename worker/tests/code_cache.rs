pub use falcone_serverless_worker::{artifact, cache, host, loader};
#[path = "../src/qualification/code_cache_cases.rs"]
mod cases;

#[test]
fn cache_reuses_code_without_guest_state_and_rejects_native_attachments() {
    let directory = std::env::temp_dir().join(format!("run03-cache-{}", std::process::id()));
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let cleanup = Cleanup(directory);
    cases::qualify(
        &cleanup.0,
        std::path::Path::new(env!("CARGO_BIN_EXE_artifact-compile-child")),
    );
}

fn changed_key_is_a_miss(field: usize) {
    use artifact::cache_key::{CacheKey, ENGINE_CONFIG, ENGINE_VERSION, INTERFACE_VERSION};
    use sha2::{Digest, Sha256};
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};
    let directory = std::env::temp_dir().join(format!("run03-key-{}-{field}", std::process::id()));
    let mut cache =
        cache::Cache::new(&directory, env!("CARGO_BIN_EXE_artifact-compile-child")).unwrap();
    let bytes = include_bytes!("../src/qualification/execute_fixtures/handler.wasm");
    let limits = || artifact::supervisor::CompileLimits {
        input_bytes: bytes.len(),
        cpu_seconds: 120,
        memory_bytes: 4 * 1024 * 1024 * 1024,
        wall_clock_deadline: Instant::now() + Duration::from_secs(300),
    };
    let first = cache
        .compile(
            cache::CONTRACT_VERSION,
            bytes,
            limits(),
            &AtomicBool::new(false),
        )
        .unwrap();
    let digest = Sha256::digest(bytes).into();
    let mut parts = [
        ENGINE_VERSION,
        std::env::consts::ARCH,
        ENGINE_CONFIG,
        INTERFACE_VERSION,
    ];
    let digest = if field == 0 {
        [0; 32]
    } else {
        parts[field - 1] = "different";
        digest
    };
    let stale = CacheKey::new(digest, parts[0], parts[1], parts[2], parts[3]).unwrap();
    assert_ne!(first.key, stale.as_str());
    // Leave only an authenticated entry indexed under the old identity. A worker
    // with the current identity must compile, then hit only its own new entry.
    std::fs::rename(
        directory.join(format!("{}.cache", first.key)),
        directory.join(format!("{}.cache", stale.as_str())),
    )
    .unwrap();
    let next = cache
        .compile(
            cache::CONTRACT_VERSION,
            bytes,
            limits(),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert!(!next.cache_hit);
    assert_eq!(cache.spawn_count(), 2);
    assert!(
        cache
            .compile(
                cache::CONTRACT_VERSION,
                bytes,
                limits(),
                &AtomicBool::new(false)
            )
            .unwrap()
            .cache_hit
    );
    assert_eq!(cache.spawn_count(), 2);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn changed_digest_compiles() {
    changed_key_is_a_miss(0);
}
#[test]
fn changed_engine_version_compiles() {
    changed_key_is_a_miss(1);
}
#[test]
fn changed_architecture_compiles() {
    changed_key_is_a_miss(2);
}
#[test]
fn changed_engine_configuration_compiles() {
    changed_key_is_a_miss(3);
}
#[test]
fn changed_interface_version_compiles() {
    changed_key_is_a_miss(4);
}

#[path = "../src/qualification/compile_cache_fixtures.rs"]
mod compile_cache_fixtures;
#[path = "../src/qualification/parallel_compile_cases.rs"]
mod parallel_compile_cases;

#[test]
fn serial_and_parallel_components_preserve_results_logs_errors_and_cache_identity() {
    let root = std::env::temp_dir().join(format!("compile-equivalence-{}", std::process::id()));
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = Cleanup(root);
    parallel_compile_cases::qualify_equivalence(
        &root.0,
        std::path::Path::new(env!("CARGO_BIN_EXE_artifact-compile-child")),
    );
}

#[test]
fn parallel_compilation_preserves_limits_and_other_function_deadlines() {
    let root = std::env::temp_dir().join(format!("parallel-compile-{}", std::process::id()));
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = Cleanup(root);
    parallel_compile_cases::qualify(
        &root.0,
        std::path::Path::new(env!("CARGO_BIN_EXE_artifact-compile-child")),
    );
}

#[test]
fn wide_arithmetic_fixture_matches_source() {
    assert_eq!(
        wat::parse_str(include_str!(
            "../src/qualification/execute_fixtures/wide-arithmetic.wat"
        ))
        .unwrap(),
        include_bytes!("../src/qualification/execute_fixtures/wide-arithmetic.wasm")
    );
}
