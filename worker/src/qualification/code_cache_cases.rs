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
