//! Shared local/restricted-pod qualification for bounded parallel compilation.
use crate::artifact::supervisor::Supervisor;
use crate::{cache, host};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::compile_cache_fixtures::{cpu, limits, small};

struct Denied;
impl host::Bindings for Denied {
    fn call(&self, _: &host::Context, _: host::Operation) -> Result<host::Reply, host::HostError> {
        Err(host::HostError::Denied)
    }
}

#[derive(Default)]
struct Recorded(Mutex<Vec<String>>);
impl host::Bindings for Recorded {
    fn call(
        &self,
        _: &host::Context,
        operation: host::Operation,
    ) -> Result<host::Reply, host::HostError> {
        assert!(matches!(operation, host::Operation::Log { .. }));
        self.0.lock().unwrap().push(format!("{operation:?}"));
        Ok(host::Reply::Empty)
    }
}

/// Scheduling is outside the cache identity and must preserve observable guest behavior.
pub fn qualify_equivalence(root: &Path, child: &Path) {
    let raw = include_bytes!("execute_fixtures/adversarial.wasm");
    let cancelled = AtomicBool::new(false);
    let mut previous_key = None;
    let mut previous_calls = None;
    for threads in [1, 4] {
        // Separate owners force independent trusted compiles, rather than a cache hit.
        let mut cache =
            cache::Cache::new(root.join(format!("equivalence-{threads}")), child).unwrap();
        cache.set_compile_threads(threads).unwrap();
        let loaded = cache
            .compile(cache::CONTRACT_VERSION, raw, limits(), &cancelled)
            .unwrap();
        assert!(!loaded.cache_hit);
        if let Some(key) = previous_key.replace(loaded.key.clone()) {
            assert_eq!(key, loaded.key);
        }
        let mut calls = Vec::new();
        // Successful output, both handler error variants, a trap, log success,
        // log followed by error, and a log containing nonempty structured fields.
        for (mode, expected_error) in [
            (0, None),
            (1, Some("invalid_input")),
            (2, Some("handler_failed")),
            (4, Some("handler_trapped")),
            (9, None),
            (10, Some("handler_failed")),
            (12, None),
        ] {
            let binding = Arc::new(Recorded::default());
            let mut params = [0; 8];
            params[0] = mode;
            params[4..].copy_from_slice(&16_u32.to_le_bytes());
            let execution = host::execute(
                &loaded,
                host::Host::new(
                    host::Context {
                        grants: host::Grants {
                            topics: vec!["orders".into()],
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    binding.clone(),
                ),
                &params,
            );
            assert_eq!(
                execution.result.as_ref().err().map(|e| e.code),
                expected_error
            );
            if expected_error.is_none() {
                assert_eq!(execution.result.as_ref().unwrap(), &vec![b'x'; 16]);
            }
            let records = binding.0.lock().unwrap().clone();
            assert_eq!(records.len(), usize::from(matches!(mode, 9 | 10 | 12)));
            calls.push((
                execution.outcome,
                execution.result,
                execution.stdout_bytes,
                execution.stdout_truncated,
                records,
            ));
        }
        if let Some(previous) = previous_calls.replace(calls) {
            assert_eq!(previous, *previous_calls.as_ref().unwrap());
        }
        // A live owner also reuses its serial entry after a thread-count change.
        cache
            .set_compile_threads(if threads == 1 { 4 } else { 1 })
            .unwrap();
        let reused = cache
            .compile(cache::CONTRACT_VERSION, raw, limits(), &cancelled)
            .unwrap();
        assert!(reused.cache_hit);
        assert_eq!(reused.key, loaded.key);
        assert_eq!(cache.spawn_count(), 1);
    }
}

pub fn qualify(root: &Path, child: &Path) {
    qualify_equivalence(root, child);
    let cancelled = AtomicBool::new(false);
    let mut compiler = Supervisor::new(child);
    for (bytes, code) in [
        (
            super::compile_cache_fixtures::NATIVE,
            "precompiled_rejected",
        ),
        (super::compile_cache_fixtures::INVALID, "invalid_module"),
    ] {
        assert_eq!(
            compiler
                .compile(bytes, limits(), &cancelled)
                .unwrap_err()
                .code,
            code
        );
    }
    let memory = super::compile_cache_fixtures::memory();
    let bytes = cpu();
    let serial = compiler
        .compile_output(&small(), limits(), &cancelled)
        .unwrap();
    compiler.threads = 4;
    assert_eq!(
        serial.0,
        compiler
            .compile_output(&small(), limits(), &cancelled)
            .unwrap()
            .0
    );

    for code in [
        "compile_cpu_limit_exceeded",
        "compile_memory_limit_exceeded",
        "compile_deadline_exceeded",
    ] {
        let mut budget = limits();
        match code {
            "compile_cpu_limit_exceeded" => budget.cpu_seconds = 1,
            "compile_memory_limit_exceeded" => budget.memory_bytes = 32 * 1024 * 1024,
            _ => budget.wall_clock_deadline = Instant::now() + Duration::from_millis(100),
        }
        assert_eq!(
            compiler
                .compile(
                    if code == "compile_memory_limit_exceeded" {
                        &memory
                    } else {
                        &bytes
                    },
                    budget,
                    &cancelled
                )
                .unwrap_err()
                .code,
            code
        );
        assert!(compiler.last_child_status().unwrap().is_some());
        compiler.compile(&small(), limits(), &cancelled).unwrap();
    }

    // Cancel after the process has started, rather than testing only a pre-set flag.
    let spawned = compiler.spawn_counter();
    let previous = compiler.spawn_count();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let until = Instant::now() + Duration::from_secs(10);
            while spawned.load(Ordering::Acquire) == previous {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(1));
            }
            std::thread::sleep(Duration::from_millis(100));
            cancelled.store(true, Ordering::Release);
        });
        assert_eq!(
            compiler
                .compile(&bytes, limits(), &cancelled)
                .unwrap_err()
                .code,
            "compile_cancelled"
        );
    });
    assert!(compiler.last_child_status().unwrap().is_some());
    cancelled.store(false, Ordering::Release);

    let mut cache = cache::Cache::new(root, child).unwrap();
    cache.set_compile_threads(4).unwrap();
    let raw = include_bytes!("execute_fixtures/cache-state.wasm");
    let loaded = cache
        .compile(cache::CONTRACT_VERSION, raw, limits(), &cancelled)
        .unwrap();
    let spawned = compiler.spawn_counter();
    let previous = compiler.spawn_count();
    // The cluster harness runs this same code inside a real two-CPU quota. Nice
    // priority cannot by itself protect invocations from quota exhaustion.
    std::thread::scope(|scope| {
        let compile = scope.spawn(|| compiler.compile(&bytes, limits(), &cancelled));
        let until = Instant::now() + Duration::from_secs(10);
        while spawned.load(Ordering::Acquire) == previous {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut highest = Duration::ZERO;
        for _ in 0..100 {
            let started = Instant::now();
            let mut host = host::Host::new(host::Context::default(), Arc::new(Denied));
            host.set_until(started + Duration::from_millis(250));
            assert_eq!(host::execute(&loaded, host, b"x").result.unwrap(), [1, 1]);
            highest = highest.max(started.elapsed());
            assert!(
                highest < Duration::from_millis(250),
                "invocation exceeded its 250ms deadline: {highest:?}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        eprintln!(
            "parallel_compile_invocations count=100 highest_seconds={:.6} threads=4",
            highest.as_secs_f64()
        );
        compile.join().unwrap().unwrap();
    });
}
