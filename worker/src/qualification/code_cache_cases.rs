//! RUN-03 cache controls shared by local tests and the restricted cluster runner.
use crate::{artifact, cache, host, loader};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::{Arc, atomic::AtomicBool};

struct Denied;
impl host::Bindings for Denied {
    fn call(&self, _: &host::Context, _: host::Operation) -> Result<host::Reply, host::HostError> {
        Err(host::HostError::Denied)
    }
}

pub fn qualify(root: &Path, child: &Path) {
    former_engine_entry_is_reprepared(root, child);
    wide_arithmetic_survives_engine_move(root, child);
    let mut cache = cache::Cache::new(root, child).unwrap();
    // Observe both a mutable global and memory. Reusing an instance would return 2.
    let raw = include_bytes!("execute_fixtures/cache-state.wasm");
    let digest = format!("sha256:{:x}", Sha256::digest(raw));
    let limits = || artifact::supervisor::CompileLimits {
        input_bytes: 64 * 1024 * 1024,
        cpu_seconds: 120,
        memory_bytes: 4 * 1024 * 1024 * 1024,
        wall_clock_deadline: std::time::Instant::now() + std::time::Duration::from_secs(300),
    };
    let cancelled = AtomicBool::new(false);
    for hit in [false, true] {
        let loaded =
            loader::load(&mut cache, &digest, raw, None, &[], limits(), &cancelled).unwrap();
        assert_eq!(loaded.cache_hit, hit);
        assert_eq!(cache.spawn_count(), 1);
        let host = host::Host::new(host::Context::default(), Arc::new(Denied));
        // Canonical lowering allocates parameters first, moving the heap by 1.
        assert_eq!(host::execute(&loaded, host, b"x").result.unwrap(), [1, 1]);
    }
    #[cfg(any(test, feature = "qualification-hooks"))]
    let loads = cache
        .hooks()
        .deserializations
        .load(std::sync::atomic::Ordering::Acquire);
    for attachment in [Some(&b""[..]), Some(&b"\x7fELFtenant"[..])] {
        let error = loader::load(
            &mut cache,
            &digest,
            raw,
            attachment,
            &[],
            limits(),
            &cancelled,
        )
        .unwrap_err();
        assert_eq!(error.code, "precompiled_rejected");
        assert_eq!(cache.spawn_count(), 1);
    }
    assert_eq!(
        loader::load(
            &mut cache,
            &digest,
            b"\x7fELFtenant",
            None,
            &[],
            limits(),
            &cancelled,
        )
        .unwrap_err()
        .code,
        "precompiled_rejected"
    );
    assert_eq!(
        loader::load(
            &mut cache,
            "sha256:wrong",
            raw,
            None,
            &[],
            limits(),
            &cancelled,
        )
        .unwrap_err()
        .code,
        "artifact_digest_mismatch"
    );
    #[cfg(any(test, feature = "qualification-hooks"))]
    assert_eq!(
        cache
            .hooks()
            .deserializations
            .load(std::sync::atomic::Ordering::Acquire),
        loads
    );
    cache.set_enabled(false);
    for expected in [2, 3] {
        let loaded =
            loader::load(&mut cache, &digest, raw, None, &[], limits(), &cancelled).unwrap();
        assert!(!loaded.cache_hit);
        assert_eq!(cache.spawn_count(), expected);
    }
    cache.set_enabled(true);
    assert!(
        loader::load(&mut cache, &digest, raw, None, &[], limits(), &cancelled)
            .unwrap()
            .cache_hit
    );
}

/// A stored entry produced by the former engine must never be loaded by this
/// engine, even when indexed under the current identity. The same case runs in
/// the restricted-pod qualification runner through `qualify`.
fn former_engine_entry_is_reprepared(root: &Path, child: &Path) {
    use artifact::cache_key::{CacheKey, ENGINE_CONFIG, ENGINE_VERSION, INTERFACE_VERSION};
    use artifact::supervisor::CompileLimits;
    use std::time::{Duration, Instant};

    let directory = root.join("former-engine");
    std::fs::create_dir_all(&directory).unwrap();
    let source = include_bytes!("execute_fixtures/handler.wasm");
    let fixture = include_bytes!("execute_fixtures/wasmtime-49.0.5.cache");
    let digest = Sha256::digest(source).into();
    let old = CacheKey::new(
        digest,
        "49.0.5",
        "x86_64",
        "49.0.5-defaults;consume_fuel=true;epoch_interruption=true",
        INTERFACE_VERSION,
    )
    .unwrap();
    let current = CacheKey::new(
        digest,
        ENGINE_VERSION,
        std::env::consts::ARCH,
        ENGINE_CONFIG,
        INTERFACE_VERSION,
    )
    .unwrap();
    assert_ne!(old, current);
    // Verify that this is a genuine old manifest, rather than a renamed new entry.
    let length = u32::from_be_bytes(fixture[..4].try_into().unwrap()) as usize;
    let manifest: serde_json::Value = serde_json::from_slice(&fixture[4..4 + length]).unwrap();
    assert_eq!(manifest["key"], old.as_str());
    assert_eq!(manifest["provenance"]["engine_version"], "49.0.5");
    let old_path = directory.join(format!("{}.cache", old.as_str()));
    std::fs::write(&old_path, fixture).unwrap();
    // A forged current filename cannot bypass provenance/authentication either.
    std::fs::write(
        directory.join(format!("{}.cache", current.as_str())),
        fixture,
    )
    .unwrap();
    let mut compiler = cache::Cache::new(&directory, child).unwrap();
    for hit in [false, true] {
        let loaded = compiler
            .compile(
                cache::CONTRACT_VERSION,
                source,
                CompileLimits {
                    input_bytes: source.len(),
                    cpu_seconds: 120,
                    memory_bytes: 4 * 1024 * 1024 * 1024,
                    wall_clock_deadline: Instant::now() + Duration::from_secs(30),
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(loaded.cache_hit, hit);
        assert_eq!(loaded.key, current.as_str());
        assert_eq!(compiler.spawn_count(), 1);
        #[cfg(any(test, feature = "qualification-hooks"))]
        if !hit {
            assert_eq!(
                compiler
                    .hooks()
                    .deserializations
                    .load(std::sync::atomic::Ordering::Acquire),
                1,
                "only the newly prepared current-engine component may be loaded"
            );
        }
        let host = host::Host::new(host::Context::default(), Arc::new(Denied));
        assert_eq!(
            host::execute(&loaded, host, b"unchanged").result.unwrap(),
            b"unchanged"
        );
    }
    assert_eq!(std::fs::read(old_path).unwrap(), fixture);
}

/// Shared with the restricted-pod cluster harness: exercise validator, trusted
/// compile child and serving engine, including reuse of the prepared component.
fn wide_arithmetic_survives_engine_move(root: &Path, child: &Path) {
    let raw = include_bytes!("execute_fixtures/wide-arithmetic.wasm");
    artifact::validate::validate(raw, raw.len()).unwrap();
    let digest = format!("sha256:{:x}", Sha256::digest(raw));
    let mut cache = cache::Cache::new(root.join("wide-arithmetic"), child).unwrap();
    for hit in [false, true] {
        let loaded = loader::load(
            &mut cache,
            &digest,
            raw,
            None,
            &[],
            artifact::supervisor::CompileLimits {
                input_bytes: 64 * 1024 * 1024,
                cpu_seconds: 120,
                memory_bytes: 4 * 1024 * 1024 * 1024,
                wall_clock_deadline: std::time::Instant::now()
                    + std::time::Duration::from_secs(300),
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(loaded.cache_hit, hit);
        assert_eq!(cache.spawn_count(), 1);
        let host = host::Host::new(host::Context::default(), Arc::new(Denied));
        // The guest traps unless both halves of the wide product are correct.
        assert_eq!(
            host::execute(&loaded, host, b"wide").result.unwrap(),
            b"wide"
        );
    }
}
