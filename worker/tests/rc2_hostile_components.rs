//! Local RC2 regression through the production raw-component/cache/compiler/host path.
#![cfg(target_os = "linux")]
use falcone_serverless_worker::{artifact::supervisor::CompileLimits, cache, host, limits};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Duration, Instant};

struct Deny;
impl host::Bindings for Deny {
    fn call(&self, _: &host::Context, _: host::Operation) -> Result<host::Reply, host::HostError> {
        Err(host::HostError::Denied)
    }
}
const SEED: u64 = 0x570_2027_0102;
const FIXTURES: [&[u8]; 5] = [
    include_bytes!("../src/qualification/execute_fixtures/handler.wasm"),
    include_bytes!("../src/qualification/execute_fixtures/adversarial.wasm"),
    include_bytes!("../src/qualification/execute_fixtures/cache-state.wasm"),
    include_bytes!("../src/qualification/execute_fixtures/post-return.wasm"),
    include_bytes!("../src/qualification/execute_fixtures/handler-wrapper.wasm"),
];
fn next(state: &mut u64, bound: usize) -> usize {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    (*state % bound as u64) as usize
}
// Scan only trusted fixture bytes, before mutation. Ranges include section id and length.
fn sections(bytes: &[u8]) -> Vec<std::ops::Range<usize>> {
    let mut sections = Vec::new();
    let mut offset = 8;
    while offset < bytes.len() {
        let start = offset;
        offset += 1;
        let mut length = 0;
        let mut shift = 0;
        loop {
            let byte = bytes[offset];
            offset += 1;
            length |= usize::from(byte & 127) << shift;
            shift += 7;
            if byte & 128 == 0 {
                break;
            }
        }
        let payload = offset;
        offset += length;
        sections.push(start..offset);
        // Module/component payloads carry their own Wasm header. Include their
        // sections so the corpus also damages nested declarations and code.
        if matches!(bytes[start], 1 | 4) && bytes[payload..offset].starts_with(b"\0asm") {
            sections.extend(
                self::sections(&bytes[payload..offset])
                    .into_iter()
                    .map(|range| payload + range.start..payload + range.end),
            );
        }
    }
    assert_eq!(offset, bytes.len());
    sections
}
fn damaged(index: usize, state: &mut u64) -> Vec<u8> {
    let original = FIXTURES[next(state, FIXTURES.len())];
    let mut bytes = original.to_vec();
    let sections = sections(original);
    let section = sections[next(state, sections.len())].clone();
    match index % 5 {
        0 => {
            let offset = next(state, bytes.len());
            bytes[offset] ^= 1 << next(state, 8);
        }
        1 => bytes.truncate(next(state, bytes.len())),
        2 => {
            let repeats = 1 + next(state, 16);
            let destination = next(state, bytes.len() + 1);
            let repeated = original[section.clone()].repeat(repeats);
            bytes.splice(destination..destination, repeated);
        }
        3 => {
            let moved: Vec<_> = bytes.drain(section.clone()).collect();
            let destination = next(state, bytes.len() + 1);
            bytes.splice(destination..destination, moved);
        }
        _ => {
            // Vary multi-byte length encodings, including continuation bits.
            let count = 1 + next(state, 5);
            let replacement: Vec<u8> = (0..count)
                .map(|position| {
                    let value = next(state, 128) as u8;
                    if position + 1 == count {
                        value
                    } else {
                        value | 128
                    }
                })
                .collect();
            bytes.splice(section.start + 1..section.start + 2, replacement);
        }
    }
    bytes
}
fn guest() -> host::Host {
    let mut contract = serde_json::json!({"version": 1});
    for field in limits::Field::ALL {
        contract[field.name()] = limits::Limits::compatibility().value(field).into();
    }
    contract["guest_deadline_ms"] = 100.into();
    host::Host::with_limits(
        host::Context::default(),
        Arc::new(Deny),
        limits::Limits::parse(&contract.to_string()).unwrap(),
    )
}
fn budget() -> CompileLimits {
    CompileLimits {
        input_bytes: 1024 * 1024,
        cpu_seconds: 2,
        memory_bytes: 2 * 1024 * 1024 * 1024,
        wall_clock_deadline: Instant::now() + Duration::from_secs(3),
    }
}
#[test]
fn fixed_seed_2000_damaged_components_use_the_real_execution_path() {
    let root = std::env::temp_dir().join(format!("rc2-damaged-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mut cache = cache::Cache::new(&root, env!("CARGO_BIN_EXE_artifact-compile-child")).unwrap();
    let started = Instant::now();
    let mut state = SEED;
    let mut accepted = 0;
    let mut distinct = std::collections::HashSet::new();
    let mut attempts = 0;
    for index in 0..2000 {
        let bytes = loop {
            attempts += 1;
            assert!(
                attempts < 100_000,
                "mutation generator exhausted distinct inputs"
            );
            let bytes = damaged(index, &mut state);
            if !FIXTURES.contains(&bytes.as_slice()) && distinct.insert(bytes.clone()) {
                break bytes;
            }
        };
        // Keep the abort reproducer outside the checkout. Only a failing case is
        // promoted to a source fixture; successful runs never write source files.
        let fixture = root.join("in-progress.wasm");
        std::fs::write(&fixture, &bytes).unwrap();
        eprintln!("RC2 mutation {index}, seed {SEED:x}: {}", fixture.display());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let started = Instant::now();
            let compiled = cache.compile(
                cache::CONTRACT_VERSION,
                &bytes,
                budget(),
                &AtomicBool::new(false),
            );
            assert!(started.elapsed() < Duration::from_secs(5));
            match compiled {
                Ok(loaded) => {
                    accepted += 1;
                    let executing = Instant::now();
                    let execution = host::execute(&loaded, guest(), b"{}");
                    assert!(executing.elapsed() < Duration::from_secs(2));
                    if let Err(error) = execution.result {
                        assert!(
                            matches!(
                                error.code,
                                "invalid_input"
                                    | "handler_failed"
                                    | "handler_trapped"
                                    | "deadline_exceeded"
                                    | "guest_memory_limit_exceeded"
                                    | "buffer_limit_exceeded"
                                    | "fuel_exhausted"
                                    | "host_call_budget_exceeded"
                                    | "instantiation_failed"
                                    | "invalid_handler_signature"
                                    | "missing_handler_export"
                            ),
                            "{}",
                            error.code
                        );
                    }
                }
                Err(error) => assert!(
                    matches!(
                        error.code,
                        "precompiled_rejected"
                            | "invalid_module"
                            | "undeclared_import"
                            | "unsupported_string_encoding"
                            | "missing_handler_export"
                            | "invalid_handler_signature"
                            | "compile_failed"
                            | "compile_cpu_limit_exceeded"
                            | "compile_memory_limit_exceeded"
                            | "compile_deadline_exceeded"
                    ),
                    "{}",
                    error.code
                ),
            }
        }));
        if let Err(panic) = result {
            let destination = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("tests/fixtures/rc2-failure-{SEED:x}-{index}.wasm"));
            if let Err(error) = std::fs::copy(&fixture, &destination) {
                eprintln!("Could not preserve source fixture: {error}; temporary copy remains");
            }
            eprintln!(
                "RC2 failing mutation {index}, seed {SEED:x}: {}",
                fixture.display()
            );
            std::panic::resume_unwind(panic);
        }
        std::fs::remove_file(fixture).unwrap();
    }
    assert_eq!(distinct.len(), 2000);
    let loaded = cache
        .compile(
            cache::CONTRACT_VERSION,
            FIXTURES[0],
            budget(),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(
        host::execute(&loaded, guest(), b"{\"healthy\":true}")
            .result
            .unwrap(),
        b"{\"healthy\":true}"
    );
    eprintln!(
        "RC2 seed {SEED:x}: 2000 distinct mutations, {accepted} compiled, elapsed {:?}",
        started.elapsed()
    );
    drop(cache);
    std::fs::remove_dir_all(root).unwrap();
}

// Cache::fork shares the authenticated cache and engine, while each context keeps
// its own invocation state. This deliberately does not bypass API pool scoping.
#[test]
fn shared_engine_keeps_500_healthy_calls_separate_from_a_hostile_tenant() {
    use std::sync::atomic::Ordering;
    const MARKER: &str = "rc2-hostile-tenant-A";
    let root = std::env::temp_dir().join(format!("rc2-two-tenants-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mut cache = cache::Cache::new(&root, env!("CARGO_BIN_EXE_artifact-compile-child")).unwrap();
    #[derive(Default)]
    struct Logs(std::sync::Mutex<Vec<String>>);
    impl host::Bindings for Logs {
        fn call(
            &self,
            context: &host::Context,
            operation: host::Operation,
        ) -> Result<host::Reply, host::HostError> {
            match operation {
                host::Operation::Log { message, .. } => {
                    self.0
                        .lock()
                        .unwrap()
                        .push(format!("{}:{message}", context.tenant));
                    Ok(host::Reply::Empty)
                }
                _ => Err(host::HostError::Denied),
            }
        }
    }
    // The engine API emits no server metrics. Observe the real exporter in this
    // process over the same cache directory while the two contexts execute.
    // Its only series are global cache totals, never tenant-labelled series.
    let loopback = "127.0.0.1:0".parse().unwrap();
    let mut config = falcone_serverless_worker::server::ServerConfig::new(
        loopback,
        loopback,
        2,
        falcone_serverless_worker::api::Ceilings {
            max_memory_bytes: 64 * 1024 * 1024,
            max_wall_clock_ms: 1_000,
        },
        root.clone(),
        env!("CARGO_BIN_EXE_artifact-compile-child").into(),
    );
    config.metrics_addr = Some(loopback);
    let server = falcone_serverless_worker::server::Server::start(
        config,
        Arc::new(falcone_serverless_worker::server::LocalPlatform::new(
            root.join("no-platform-artifacts"),
        )),
    )
    .unwrap();
    let metrics_addr = server.metrics_addr().unwrap();
    assert_cache_metrics_have_no_guest_data(metrics_addr, MARKER);
    let logs_a = Arc::new(Logs::default());
    let logs_b = Arc::new(Logs::default());
    // Reuse the reviewed handler/import wrapper, replacing only the body with
    // a log of the input followed by an exact echo. Both tenants use this code.
    let mut source =
        include_str!("../src/qualification/execute_fixtures/adversarial.wat").to_string();
    let body_start = source.find("      (local $mode").unwrap();
    let body_end = source.find("\n  )\n  (core instance $guest").unwrap();
    source.replace_range(
        body_start..body_end,
        r#"
      (call $log (i32.const 0) (local.get $ptr) (local.get $len)
        (i32.const 256) (i32.const 0) (i32.const 16))
      (i32.store (i32.const 0) (i32.const 0))
      (i32.store (i32.const 4) (local.get $ptr))
      (i32.store (i32.const 8) (local.get $len))
      i32.const 0)
"#,
    );
    let normal = wat::parse_str(source).unwrap();
    let healthy = cache
        .compile(
            cache::CONTRACT_VERSION,
            &normal,
            budget(),
            &AtomicBool::new(false),
        )
        .unwrap();
    // Existing declaration fixtures are replayed throughout A's stream, rather
    // than only in a separate test before B starts.
    let template = include_str!("../src/qualification/execute_fixtures/handler.wat");
    let declarations: Vec<_> = [
        "",
        "(memory 0)",
        "(table 0 funcref)(table 0 funcref)(table 0 funcref)(table 0 funcref)(table 0 funcref)",
    ]
    .into_iter()
    .map(|extra| wat::parse_str(template.replace(";; CORE_IMPORTS", extra)).unwrap())
    .collect();
    let mut hostile_cache = cache.fork();
    let hostile_good = healthy.clone();
    let stop = AtomicBool::new(false);
    let (ready, started) = std::sync::mpsc::sync_channel(1);
    let (begin, begun) = std::sync::mpsc::sync_channel(1);
    let attempts = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let stop = &stop;
        let attempts = &attempts;
        let logs_a = logs_a.clone();
        let hostile = scope.spawn(move || {
            let mut state = SEED;
            let mut index = 0;
            ready.send(()).unwrap();
            if begun.recv_timeout(Duration::from_secs(10)).is_err() {
                return;
            }
            loop {
                let mut host = guest();
                host.context.tenant = MARKER.into();
                host.context.grants.topics = vec!["orders".into()];
                let mut host = host::Host::with_limits(
                    host.context.clone(),
                    logs_a.clone(),
                    limits::Limits::compatibility(),
                );
                host.set_until(Instant::now() + Duration::from_secs(1));
                assert_eq!(
                    host::execute(&hostile_good, host, MARKER.as_bytes())
                        .result
                        .unwrap(),
                    MARKER.as_bytes()
                );
                let bytes = damaged(index, &mut state);
                match hostile_cache.compile(
                    cache::CONTRACT_VERSION,
                    &bytes,
                    budget(),
                    &AtomicBool::new(false),
                ) {
                    Ok(loaded) => {
                        let mut host = guest();
                        host.context.tenant = MARKER.into();
                        let execution = host::execute(&loaded, host, MARKER.as_bytes());
                        if let Err(error) = execution.result {
                            assert!(
                                matches!(
                                    error.code,
                                    "invalid_input"
                                        | "handler_failed"
                                        | "handler_trapped"
                                        | "deadline_exceeded"
                                        | "guest_memory_limit_exceeded"
                                        | "buffer_limit_exceeded"
                                        | "fuel_exhausted"
                                        | "host_call_budget_exceeded"
                                        | "instantiation_failed"
                                        | "invalid_handler_signature"
                                        | "missing_handler_export"
                                ),
                                "{}",
                                error.code
                            );
                        }
                    }
                    Err(error) => assert!(
                        matches!(
                            error.code,
                            "precompiled_rejected"
                                | "invalid_module"
                                | "undeclared_import"
                                | "unsupported_string_encoding"
                                | "missing_handler_export"
                                | "invalid_handler_signature"
                                | "compile_failed"
                                | "compile_cpu_limit_exceeded"
                                | "compile_memory_limit_exceeded"
                                | "compile_deadline_exceeded"
                        ),
                        "{}",
                        error.code
                    ),
                }
                for (case, bytes) in declarations.iter().enumerate() {
                    let loaded = hostile_cache
                        .compile(
                            cache::CONTRACT_VERSION,
                            bytes,
                            budget(),
                            &AtomicBool::new(false),
                        )
                        .unwrap();
                    let mut host = guest();
                    host.context.tenant = MARKER.into();
                    let result = host::execute(&loaded, host, b"{}").result;
                    if case == 0 {
                        assert_eq!(result.unwrap(), b"{}");
                    } else {
                        assert_eq!(result.unwrap_err().code, "instantiation_failed");
                    }
                }
                for extra in ["(component)".repeat(1001), "(instance)".repeat(998)] {
                    let bytes = wat::parse_str(template.replace(";; IMPORTS", &extra)).unwrap();
                    let result = hostile_cache.compile(
                        cache::CONTRACT_VERSION,
                        &bytes,
                        budget(),
                        &AtomicBool::new(false),
                    );
                    match result {
                        Err(error) => assert_eq!(error.code, "invalid_module"),
                        Ok(_) => panic!("over-limit declarations must be refused"),
                    }
                }
                replay_resource_cases(hostile_good.component().engine(), MARKER);
                attempts.fetch_add(1, Ordering::SeqCst);
                index += 1;
                if stop.load(Ordering::Acquire) {
                    break;
                }
            }
        });
        if let Err(error) = started.recv_timeout(Duration::from_secs(10)) {
            stop.store(true, Ordering::Release);
            hostile.join().unwrap();
            panic!("hostile stream did not start: {error}");
        }
        // Always stop/join the hostile stream even if a healthy assertion fails.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for index in 0..500 {
                // Keep B's call interval open until every case in A's first
                // cycle has completed, rather than merely counting attempts.
                if index == 499 {
                    let until = Instant::now() + Duration::from_secs(30);
                    while attempts.load(Ordering::SeqCst) == 0 {
                        assert!(Instant::now() < until, "hostile cycle did not complete");
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                let mut host = guest();
                host.context.tenant = "rc2-healthy-tenant-B".into();
                host.context.grants.topics = vec!["orders".into()];
                let input = format!("healthy-{index}");
                let mut host = host::Host::with_limits(
                    host.context.clone(),
                    logs_b.clone(),
                    limits::Limits::compatibility(),
                );
                host.set_until(Instant::now() + Duration::from_secs(1));
                let execution = host::execute(&healthy, host, input.as_bytes());
                assert!(!format!("{execution:?}").contains(MARKER));
                assert_eq!(execution.stdout_bytes, 0);
                assert!(!execution.stdout_truncated);
                assert_eq!(execution.result.unwrap(), input.as_bytes());
                if index == 0 {
                    begin.send(()).unwrap();
                }
                assert_cache_metrics_have_no_guest_data(metrics_addr, MARKER);
            }
        }));
        stop.store(true, Ordering::Release);
        hostile.join().unwrap();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    });
    assert!(attempts.load(Ordering::SeqCst) >= 1);
    let logs_b = logs_b.0.lock().unwrap();
    assert_eq!(logs_b.len(), 500);
    for (index, log) in logs_b.iter().enumerate() {
        assert_eq!(log, &format!("rc2-healthy-tenant-B:healthy-{index}"));
        assert!(!log.contains(MARKER));
    }
    assert!(!logs_a.0.lock().unwrap().is_empty());
    assert_cache_metrics_have_no_guest_data(metrics_addr, MARKER);
    drop(server);
    drop(cache);
    std::fs::remove_dir_all(root).unwrap();
}

// Check the complete production response schema, not just absence of one marker:
// guest-selected values must not become metric names, labels or sample values.
fn assert_cache_metrics_have_no_guest_data(address: std::net::SocketAddr, marker: &str) {
    use std::io::{Read, Write};
    let mut stream =
        std::net::TcpStream::connect_timeout(&address, Duration::from_secs(2)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream
        .write_all(b"GET /metrics HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(!response.contains(marker));
    assert!(response.starts_with("HTTP/1.1 200 "));
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    let lines: Vec<_> = body.lines().collect();
    assert_eq!(lines.len(), 4, "unexpected production metric: {body}");
    for (offset, (name, kind)) in [
        ("code_cache_size_bytes", "gauge"),
        ("code_cache_removals_total", "counter"),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(lines[offset * 2], format!("# TYPE {name} {kind}"));
        let prefix = format!("{name}{{runtime_mode=\"wasm\"}} ");
        let value = lines[offset * 2 + 1].strip_prefix(&prefix).unwrap();
        value
            .parse::<u64>()
            .expect("cache metric must be an unsigned integer");
    }
}

// Replay the existing resource regression on the cache's engine. The binding
// permits resource construction, so stale handles are rejected by the host
// resource table rather than being hidden behind an earlier grant denial.
fn replay_resource_cases(engine: &wasmtime::Engine, tenant: &str) {
    struct Resources;
    impl host::Bindings for Resources {
        fn call(
            &self,
            _: &host::Context,
            operation: host::Operation,
        ) -> Result<host::Reply, host::HostError> {
            match operation {
                host::Operation::Start { .. } => {
                    Ok(host::Reply::Execution("rc2-hostile-tenant-A".into()))
                }
                host::Operation::Read { .. } => Ok(host::Reply::Data(vec![42])),
                _ => Err(host::HostError::Denied),
            }
        }
    }
    // Existing ABI boundary inputs, with an intentionally denying binding.
    for (args, traps) in [
        ((65530, 6, 65536, 0, 0), false),
        ((65531, 6, 0, 0, 0), true),
        ((65536, 0, 0, 0, 0), false),
        ((65537, 1, 0, 0, 0), true),
        ((1024, 6, 65535, 1, 0), false),
        ((1024, 6, 65535, 2, 0), true),
        ((1024, 6, u32::MAX, 2, 0), true),
        ((1024, 6, 1024, 6, 1024), false),
        ((64, 1, 0, 0, 0), false),
    ] {
        let mut host = guest();
        host.context.tenant = tenant.into();
        host.context.grants.topics = vec!["orders".into()];
        let (mut store, instance) = host::instantiate(
            engine,
            include_str!("../src/qualification/fixtures/capability-abi-edges.wat"),
            host,
        )
        .unwrap();
        let run = instance
            .get_typed_func::<(u32, u32, u32, u32, u32), (u32,)>(&mut store, "run")
            .unwrap();
        let result = run.call(&mut store, args);
        if traps {
            assert!(result.is_err());
        } else {
            assert_eq!(result.unwrap(), (1,));
        }
    }
    let mut host = guest();
    host.context.tenant = tenant.into();
    host.context.grants.topics = vec!["orders".into()];
    let (mut store, instance) = host::instantiate(
        engine,
        include_str!("../src/qualification/fixtures/capability-realloc-callback.wat"),
        host,
    )
    .unwrap();
    let consume = instance
        .get_typed_func::<(String,), ()>(&mut store, "consume")
        .unwrap();
    let error = consume
        .call(&mut store, ("callback probe".into(),))
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<wasmtime::Trap>(),
        Some(&wasmtime::Trap::CannotLeaveComponent)
    );
    for mode in [1, 2, 3, 0] {
        let mut context = host::Context {
            tenant: tenant.into(),
            ..Default::default()
        };
        context.grants.prefixes = vec!["objects/".into()];
        context.grants.targets = vec!["invoice".into()];
        let (mut store, instance) = host::instantiate(
            engine,
            include_str!("../src/qualification/fixtures/capability-stale-handles.wat"),
            host::Host::new(context, Arc::new(Resources)),
        )
        .unwrap();
        let run = instance
            .get_typed_func::<(u32,), (u32,)>(&mut store, "run")
            .unwrap();
        let result = run.call(&mut store, (mode,));
        if mode == 0 {
            assert_eq!(result.unwrap(), (0,));
        } else {
            assert!(result.is_err(), "resource mode {mode} must trap");
        }
    }
}

// These are the explicit runtime store count boundaries, independent of the
// compiler's CPU/address-space budgets. Both sides still use the real child.
#[test]
fn memory_and_table_declaration_boundaries_recover_on_the_same_cache() {
    let root = std::env::temp_dir().join(format!("rc2-declarations-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mut cache = cache::Cache::new(&root, env!("CARGO_BIN_EXE_artifact-compile-child")).unwrap();
    let template = include_str!("../src/qualification/execute_fixtures/handler.wat");
    for (name, declarations, allowed) in [
        ("one-memory", String::new(), true),
        ("two-memories", "(memory 0)".into(), false),
        ("four-tables", "(table 0 funcref)".repeat(4), true),
        ("five-tables", "(table 0 funcref)".repeat(5), false),
    ] {
        let bytes = wat::parse_str(template.replace(";; CORE_IMPORTS", &declarations)).unwrap();
        let started = Instant::now();
        let loaded = cache
            .compile(
                cache::CONTRACT_VERSION,
                &bytes,
                budget(),
                &AtomicBool::new(false),
            )
            .unwrap_or_else(|error| panic!("{name}: {}", error.code));
        assert!(started.elapsed() < Duration::from_secs(5), "{name}");
        let result = host::execute(&loaded, guest(), b"{}").result;
        if allowed {
            assert_eq!(result.unwrap(), b"{}", "{name}");
        } else {
            assert_eq!(result.unwrap_err().code, "instantiation_failed", "{name}");
        }
        let healthy = cache
            .compile(
                cache::CONTRACT_VERSION,
                FIXTURES[0],
                budget(),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(
            host::execute(&healthy, guest(), b"{}").result.unwrap(),
            b"{}"
        );
    }
    drop(cache);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn component_and_instance_declaration_boundaries_recover_on_the_same_cache() {
    let root = std::env::temp_dir().join(format!("rc2-component-counts-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mut cache = cache::Cache::new(&root, env!("CARGO_BIN_EXE_artifact-compile-child")).unwrap();
    let template = include_str!("../src/qualification/execute_fixtures/handler.wat");
    // Pinned wasmparser component-model limits: 1,000 component definitions,
    // 1,000 combined core/component instances. The handler already uses three
    // instance slots: core, handler, and the handler export alias.
    for (name, declarations, allowed) in [
        ("1000-components", "(component)".repeat(1000), true),
        ("1001-components", "(component)".repeat(1001), false),
        ("1000-instances", "(instance)".repeat(997), true),
        ("1001-instances", "(instance)".repeat(998), false),
    ] {
        let bytes = wat::parse_str(template.replace(";; IMPORTS", &declarations)).unwrap();
        let started = Instant::now();
        let result = cache.compile(
            cache::CONTRACT_VERSION,
            &bytes,
            budget(),
            &AtomicBool::new(false),
        );
        assert!(started.elapsed() < Duration::from_secs(5), "{name}");
        if allowed {
            let loaded = result.unwrap_or_else(|error| panic!("{name}: {}", error.code));
            assert_eq!(
                host::execute(&loaded, guest(), b"{}").result.unwrap(),
                b"{}",
                "{name}"
            );
        } else {
            match result {
                Err(error) => assert_eq!(error.code, "invalid_module", "{name}"),
                Ok(_) => panic!("{name}: over-limit declaration admitted"),
            }
        }
        let healthy = cache
            .compile(
                cache::CONTRACT_VERSION,
                FIXTURES[0],
                budget(),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(
            host::execute(&healthy, guest(), b"{}").result.unwrap(),
            b"{}"
        );
    }
    drop(cache);
    std::fs::remove_dir_all(root).unwrap();
}

fn leb(mut value: usize, bytes: &mut Vec<u8>) {
    loop {
        let low = (value & 127) as u8;
        value >>= 7;
        bytes.push(low | if value == 0 { 0 } else { 128 });
        if value == 0 {
            break;
        }
    }
}

fn section(id: u8, payload: &[u8], bytes: &mut Vec<u8>) {
    bytes.push(id);
    leb(payload.len(), bytes);
    bytes.extend_from_slice(payload);
}

#[test]
fn function_and_type_declaration_boundaries_use_bounded_compilation() {
    let root = std::env::temp_dir().join(format!("rc2-core-counts-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mut cache = cache::Cache::new(&root, env!("CARGO_BIN_EXE_artifact-compile-child")).unwrap();
    // Both core index spaces have a pinned wasmparser ceiling of 1,000,000.
    // Encode simple empty declarations directly to avoid a million-node WAT AST
    // in the test process. The module is embedded in an otherwise healthy handler.
    for kind in ["functions", "types"] {
        for count in [1_000_000, 1_000_001] {
            let mut module = b"\0asm\x01\0\0\0".to_vec();
            let mut types = Vec::new();
            leb(if kind == "types" { count } else { 1 }, &mut types);
            for _ in 0..if kind == "types" { count } else { 1 } {
                types.extend_from_slice(&[0x60, 0, 0]);
            }
            section(1, &types, &mut module);
            if kind == "functions" {
                let mut functions = Vec::new();
                leb(count, &mut functions);
                functions.resize(functions.len() + count, 0);
                section(3, &functions, &mut module);
                let mut code = Vec::new();
                leb(count, &mut code);
                for _ in 0..count {
                    code.extend_from_slice(&[2, 0, 0x0b]);
                }
                section(10, &code, &mut module);
            }
            let mut bytes = FIXTURES[0].to_vec();
            section(1, &module, &mut bytes);
            let mut limits = budget();
            limits.input_bytes = 8 * 1024 * 1024;
            let started = Instant::now();
            let result = cache.compile(
                cache::CONTRACT_VERSION,
                &bytes,
                limits,
                &AtomicBool::new(false),
            );
            eprintln!(
                "RC2 {kind}/{count}: {}, elapsed {:?}, compiler budgets: 2 CPU seconds, 2 GiB address space, 3 seconds wall",
                result
                    .as_ref()
                    .map_or_else(|error| error.code, |_| "compiled"),
                started.elapsed()
            );
            assert!(started.elapsed() < Duration::from_secs(8), "{kind}/{count}");
            match result {
                Ok(loaded) => {
                    assert_eq!(count, 1_000_000, "{kind}: over-limit input admitted");
                    assert_eq!(
                        host::execute(&loaded, guest(), b"{}").result.unwrap(),
                        b"{}"
                    );
                }
                Err(error) if count > 1_000_000 => {
                    assert_eq!(error.code, "invalid_module", "{kind}")
                }
                Err(error) => assert!(
                    matches!(
                        error.code,
                        "compile_cpu_limit_exceeded"
                            | "compile_memory_limit_exceeded"
                            | "compile_deadline_exceeded"
                    ),
                    "{kind}/{count}: {}",
                    error.code
                ),
            }
            let healthy = cache
                .compile(
                    cache::CONTRACT_VERSION,
                    FIXTURES[0],
                    budget(),
                    &AtomicBool::new(false),
                )
                .unwrap();
            assert_eq!(
                host::execute(&healthy, guest(), b"{}").result.unwrap(),
                b"{}"
            );
        }
    }
    drop(cache);
    std::fs::remove_dir_all(root).unwrap();
}
