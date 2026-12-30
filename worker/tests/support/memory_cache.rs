//! These cases run both locally and in the restricted execute-api cluster suite.
use super::*;
use falcone_serverless_worker::server::{ArtifactFiles, LocalPlatform};

struct Files {
    local: LocalPlatform,
    facts: Mutex<Vec<serde_json::Value>>,
    contexts: Mutex<Vec<Context>>,
}
impl Platform for Files {
    fn open_artifact(&self, digest: &str) -> Result<Option<ArtifactFiles>, Unavailable> {
        self.local.open_artifact(digest)
    }
    fn component_left(&self, digest: &str) -> bool {
        self.local.component_left(digest)
    }
    fn artifact(&self, digest: &str) -> Result<Vec<u8>, Unavailable> {
        self.local.artifact(digest)
    }
    fn verify_artifact(&self, revision: &str, digest: &str, raw: &[u8]) -> bool {
        self.local.verify_artifact(revision, digest, raw)
    }
    fn bind(
        &self,
        context: &Context,
        credential: Secret,
    ) -> Result<Arc<dyn Bindings>, Unavailable> {
        self.contexts.lock().unwrap().push(context.clone());
        self.local.bind(context, credential)
    }
    fn usage(&self, fact: &falcone_serverless_worker::server::usage::AttemptUsage) {
        self.facts
            .lock()
            .unwrap()
            .push(serde_json::to_value(fact).unwrap());
    }
}
struct Fixture {
    server: Server,
    files: Arc<Files>,
    artifacts: std::path::PathBuf,
    roots: std::path::PathBuf,
    dir: TempDir,
    tenant: String,
}
impl Fixture {
    fn new(count: usize, bytes: u64) -> Self {
        Self::with(count, bytes, |_| {})
    }
    fn with(count: usize, bytes: u64, change: impl FnOnce(&mut ServerConfig)) -> Self {
        let dir = TempDir::new("memory");
        let artifacts = dir.0.join("artifacts");
        let roots = dir.0.join("roots");
        std::fs::create_dir(&artifacts).unwrap();
        std::fs::create_dir(&roots).unwrap();
        std::fs::write(
            roots.join(format!("{}.json", artifact_evidence("unused").key_id)),
            serde_json::to_vec(&artifact_root()).unwrap(),
        )
        .unwrap();
        let files = Arc::new(Files {
            local: LocalPlatform::new(&artifacts).with_trust_roots(&roots),
            facts: Mutex::default(),
            contexts: Mutex::default(),
        });
        let mut config = config(&dir, 4);
        config.memory_cache_count = count;
        config.memory_cache_bytes = bytes;
        change(&mut config);
        let tenant = config.service_identity.as_ref().unwrap().tenant.clone();
        let server = Server::start(config, files.clone()).unwrap();
        Self {
            server,
            files,
            artifacts,
            roots,
            dir,
            tenant,
        }
    }
    fn add(&self, raw: &[u8]) -> String {
        let digest = format!("sha256:{:x}", Sha256::digest(raw));
        std::fs::write(self.path(&digest, "wasm"), raw).unwrap();
        std::fs::write(
            self.path(&digest, "signature.json"),
            serde_json::to_vec(&artifact_evidence(&digest)).unwrap(),
        )
        .unwrap();
        digest
    }
    fn path(&self, digest: &str, suffix: &str) -> std::path::PathBuf {
        self.artifacts.join(format!("{}.{suffix}", &digest[7..]))
    }
    fn call(&self, digest: &str) -> Reply2 {
        self.request(Spec::new(digest).request())
    }
    fn request(&self, mut request: serde_json::Value) -> Reply2 {
        request["credential"]["tenant"] = json!(self.tenant);
        let reply = post(
            self.server.execute_addr(),
            "/v1/execute",
            request.to_string().as_bytes(),
        );
        assert!(!reply.json().to_string().contains("memory_cache_hit"));
        reply
    }
    fn hit(&self) -> bool {
        self.files.facts.lock().unwrap().last().unwrap()["memory_cache_hit"]
            .as_bool()
            .unwrap()
    }
}

#[test]
fn memory_reuses_code_and_imports_but_authenticates_every_attempt() {
    let fixture = Fixture::new(16, 128 * 1024 * 1024);
    let digest = fixture.add(&success());
    assert_eq!(fixture.call(&digest).status, 200);
    let hooks = fixture.server.cache_hooks();
    let before = [
        hooks.artifact_reads.load(Ordering::Acquire),
        hooks.artifact_hashes.load(Ordering::Acquire),
        hooks.validations.load(Ordering::Acquire),
        hooks.deserializations.load(Ordering::Acquire),
    ];
    assert_eq!(fixture.call(&digest).status, 200);
    assert!(fixture.hit());
    assert_eq!(
        before,
        [
            hooks.artifact_reads.load(Ordering::Acquire),
            hooks.artifact_hashes.load(Ordering::Acquire),
            hooks.validations.load(Ordering::Acquire),
            hooks.deserializations.load(Ordering::Acquire)
        ]
    );
    assert_eq!(hooks.signature_checks.load(Ordering::Acquire), 2);
    let facts = fixture.files.facts.lock().unwrap();
    assert_eq!(facts[0]["cold_start"], true);
    assert_eq!(facts[1]["cold_start"], false);
    println!(
        "memory_cache_measurement cold_load_ns={} repeated_load_ns={}",
        facts[0]["load_duration_ns"], facts[1]["load_duration_ns"]
    );
}

#[test]
fn memory_rechecks_revocation_evidence_component_and_revision() {
    for change in [
        "root",
        "evidence",
        "missing-evidence",
        "component",
        "missing-component",
        "revision",
    ] {
        let fixture = Fixture::new(16, 128 * 1024 * 1024);
        let digest = fixture.add(&success());
        assert_eq!(fixture.call(&digest).status, 200);
        assert_eq!(fixture.call(&digest).status, 200);
        assert!(fixture.hit());
        let mut request = Spec::new(&digest).request();
        let expected = match change {
            "root" => {
                std::fs::remove_file(
                    fixture
                        .roots
                        .join(format!("{}.json", artifact_evidence(&digest).key_id)),
                )
                .unwrap();
                "artifact_signature_invalid"
            }
            "evidence" => {
                let mut evidence = artifact_evidence(&digest);
                evidence.signature[0] ^= 1;
                std::fs::write(
                    fixture.path(&digest, "signature.json"),
                    serde_json::to_vec(&evidence).unwrap(),
                )
                .unwrap();
                "artifact_signature_invalid"
            }
            "missing-evidence" => {
                std::fs::remove_file(fixture.path(&digest, "signature.json")).unwrap();
                "artifact_signature_invalid"
            }
            "component" => {
                std::fs::write(
                    fixture.path(&digest, "wasm"),
                    guest(&[], 64, &[], "unreachable"),
                )
                .unwrap();
                "artifact_signature_invalid"
            }
            "missing-component" => {
                std::fs::remove_file(fixture.path(&digest, "wasm")).unwrap();
                "execution_failed"
            }
            "revision" => {
                for field in [
                    "admitted_revision",
                    "projection.revision",
                    "credential.revision",
                ] {
                    match field {
                        "admitted_revision" => request[field] = json!("rev-other-0002"),
                        "projection.revision" => {
                            request["projection"]["revision"] = json!("rev-other-0002")
                        }
                        _ => request["credential"]["revision"] = json!("rev-other-0002"),
                    }
                }
                "artifact_signature_invalid"
            }
            _ => unreachable!(),
        };
        let reply = fixture.request(request);
        assert_eq!(code(&reply).1, expected, "{change}: {}", reply.json());
        assert!(
            fixture.files.facts.lock().unwrap().last().unwrap()["load_duration_ns"].is_null(),
            "{change}"
        );
        if change == "missing-component" {
            assert_eq!(code(&reply).2, "artifact_unavailable");
        }
    }
}

#[test]
fn memory_still_compares_revision_import_declarations() {
    let fixture = Fixture::new(16, 128 * 1024 * 1024);
    let raw = logging_then_returning("hello", 1, OK_JSON);
    let digest = fixture.add(&raw);
    let declared = Spec::new(&digest)
        .with(|s| s.imports = vec!["logging"])
        .request();
    assert_eq!(fixture.request(declared.clone()).status, 200);
    assert_eq!(fixture.request(declared).status, 200);
    assert!(fixture.hit());
    let reply = fixture.call(&digest);
    assert_eq!(
        code(&reply),
        (
            422,
            "undeclared_import".into(),
            "import_not_declared".into()
        )
    );
}

#[test]
fn memory_limits_evict_the_least_recently_used_and_zero_restores_full_loads() {
    let fixture = Fixture::new(2, 128 * 1024 * 1024);
    let a = fixture.add(&success());
    let b = fixture.add(&guest(
        &[],
        64,
        &[(1024, OK_JSON)],
        &format!("nop {}", ret(OK_JSON.len())),
    ));
    let c = fixture.add(&guest(
        &[],
        64,
        &[(1024, OK_JSON)],
        &format!("nop nop {}", ret(OK_JSON.len())),
    ));
    for digest in [&a, &b, &a, &c, &a] {
        assert_eq!(fixture.call(digest).status, 200);
    }
    assert!(fixture.hit());
    assert_eq!(fixture.call(&b).status, 200);
    assert!(!fixture.hit());
    for (count, bytes) in [(0, 128 * 1024 * 1024), (16, 1)] {
        let fixture = Fixture::new(count, bytes);
        let digest = fixture.add(&success());
        for _ in 0..2 {
            assert_eq!(fixture.call(&digest).status, 200);
            assert!(!fixture.hit());
        }
        assert_eq!(
            fixture
                .server
                .cache_hooks()
                .artifact_reads
                .load(Ordering::Acquire),
            2
        );
        assert_eq!(
            fixture
                .server
                .cache_hooks()
                .validations
                .load(Ordering::Acquire),
            2
        );
        assert_eq!(
            fixture
                .server
                .cache_hooks()
                .deserializations
                .load(Ordering::Acquire),
            2
        );
        assert_eq!(
            fixture
                .server
                .cache_hooks()
                .signature_checks
                .load(Ordering::Acquire),
            2
        );
    }
}

#[test]
fn memory_parallel_first_calls_load_once_and_stores_are_fresh() {
    let fixture = Fixture::new(16, 128 * 1024 * 1024);
    // The guest fails if either the mutable global or linear memory survives an attempt.
    let raw = guest_with(
        &[],
        64,
        &[(1024, OK_JSON)],
        "(global $count (mut i32) (i32.const 0))",
        "",
        &format!(
            "(if (i32.or (global.get $count) (i32.load (i32.const 4096))) (then unreachable))
            (global.set $count (i32.const 1)) (i32.store (i32.const 4096) (i32.const 1)) {}",
            ret(OK_JSON.len())
        ),
    );
    let digest = fixture.add(&raw);
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| fixture.call(&digest)))
            .collect();
        for thread in threads {
            assert_eq!(thread.join().unwrap().status, 200);
        }
    });
    let hooks = fixture.server.cache_hooks();
    assert_eq!(hooks.artifact_reads.load(Ordering::Acquire), 1);
    assert_eq!(hooks.validations.load(Ordering::Acquire), 1);
    assert_eq!(hooks.deserializations.load(Ordering::Acquire), 1);
    assert_eq!(hooks.signature_checks.load(Ordering::Acquire), 4);
    assert_eq!(fixture.files.contexts.lock().unwrap().len(), 4);
    assert_eq!(
        fixture
            .files
            .facts
            .lock()
            .unwrap()
            .iter()
            .filter(|fact| fact["memory_cache_hit"] == true)
            .count(),
        3
    );
}

#[test]
fn memory_does_not_keep_a_component_replaced_while_loading() {
    let fixture = Fixture::new(16, 128 * 1024 * 1024);
    let raw = success();
    let digest = fixture.add(&raw);
    let path = fixture.path(&digest, "wasm");
    let replacement = fixture.artifacts.join("replacement.wasm");
    std::fs::write(&replacement, raw).unwrap();
    fixture.server.cache_hooks().set(move |stage| {
        if stage == falcone_serverless_worker::cache::hooks::Stage::ArtifactReadComplete
            && replacement.exists()
        {
            std::fs::rename(&replacement, &path).unwrap();
        }
    });
    assert_eq!(fixture.call(&digest).status, 200);
    assert_eq!(fixture.call(&digest).status, 200);
    assert!(!fixture.hit());
    assert_eq!(fixture.call(&digest).status, 200);
    assert!(fixture.hit());
}

#[test]
fn memory_keeps_in_use_code_owned_when_the_compiled_file_is_overwritten() {
    let fixture = Fixture::new(1, 128 * 1024 * 1024);
    let digest = fixture.add(&success());
    assert_eq!(fixture.call(&digest).status, 200);
    let (started, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    fixture.server.hooks().on_setup(move || {
        started.send(()).unwrap();
        released.lock().unwrap().recv_timeout(LONG).unwrap();
    });
    std::thread::scope(|scope| {
        let call = scope.spawn(|| fixture.call(&digest));
        waiting.recv_timeout(LONG).unwrap();
        let cache = std::fs::read_dir(fixture.dir.0.join("cache"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|ext| ext == "cache"))
            .unwrap();
        std::fs::write(cache, b"overwritten while component is executing").unwrap();
        release.send(()).unwrap();
        assert_eq!(call.join().unwrap().status, 200);
    });
    assert!(fixture.hit());
    // Stop blocking subsequent setup calls.
    fixture.server.hooks().on_setup(|| {});
    assert_eq!(fixture.call(&digest).status, 200);
    assert!(!fixture.hit());
}

#[test]
fn memory_runs_without_retention_when_every_entry_is_in_use() {
    let fixture = Fixture::new(1, 128 * 1024 * 1024);
    let a = fixture.add(&success());
    let b = fixture.add(&guest(
        &[],
        64,
        &[(1024, OK_JSON)],
        &format!("nop {}", ret(OK_JSON.len())),
    ));
    assert_eq!(fixture.call(&a).status, 200);
    let (started, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let first = AtomicBool::new(true);
    fixture.server.hooks().on_setup(move || {
        if first.swap(false, Ordering::AcqRel) {
            started.send(()).unwrap();
            released.lock().unwrap().recv_timeout(LONG).unwrap();
        }
    });
    std::thread::scope(|scope| {
        let held = scope.spawn(|| fixture.call(&a));
        waiting.recv_timeout(LONG).unwrap();
        assert_eq!(fixture.call(&b).status, 200);
        assert!(!fixture.hit());
        assert_eq!(fixture.call(&b).status, 200);
        assert!(!fixture.hit());
        release.send(()).unwrap();
        assert_eq!(held.join().unwrap().status, 200);
    });
    assert_eq!(fixture.call(&a).status, 200);
    assert!(fixture.hit());
}

#[test]
fn memory_byte_budget_and_sweep_remove_retained_entries() {
    let fixture = Fixture::with(16, 1536 * 1024, |config| {
        config.cache_unused_after = Some(Duration::from_millis(1));
    });
    let a = fixture.add(&success());
    let b = fixture.add(&guest(
        &[],
        64,
        &[(1024, OK_JSON)],
        &format!("nop {}", ret(OK_JSON.len())),
    ));
    assert_eq!(fixture.call(&a).status, 200);
    assert_eq!(fixture.call(&b).status, 200);
    let (count, bytes) = fixture.server.memory_cache_stats();
    assert_eq!(count, 1);
    assert!(bytes <= 1536 * 1024);
    assert_eq!(fixture.call(&a).status, 200);
    assert!(!fixture.hit());
    std::fs::remove_file(fixture.path(&a, "wasm")).unwrap();
    std::fs::remove_file(fixture.path(&b, "wasm")).unwrap();
    let until = Instant::now() + LONG;
    while fixture.server.memory_cache_stats().0 != 0 {
        assert!(
            Instant::now() < until,
            "sweep did not release retained code"
        );
        std::thread::yield_now();
    }
}

#[test]
fn memory_equal_digests_in_two_tenants_never_share_guest_state() {
    let raw = guest_with(
        &[],
        64,
        &[(1024, OK_JSON)],
        "(global $count (mut i32) (i32.const 0))",
        "",
        &format!(
            "(if (global.get $count) (then unreachable)) (global.set $count (i32.const 1)) {}",
            ret(OK_JSON.len())
        ),
    );
    let a = Fixture::new(16, 128 * 1024 * 1024);
    let b = Fixture::with(16, 128 * 1024 * 1024, |config| {
        config.service_identity.as_mut().unwrap().tenant = "another-tenant".into();
    });
    let digest = a.add(&raw);
    assert_eq!(b.add(&raw), digest);
    for _ in 0..2 {
        assert_eq!(a.call(&digest).status, 200);
        assert_eq!(b.call(&digest).status, 200);
    }
    assert!(a.hit() && b.hit());
    assert!(
        a.files
            .contexts
            .lock()
            .unwrap()
            .iter()
            .all(|context| context.tenant == a.tenant)
    );
    assert!(
        b.files
            .contexts
            .lock()
            .unwrap()
            .iter()
            .all(|context| context.tenant == b.tenant)
    );
}

#[test]
fn memory_repeated_load_before_after_measurement() {
    let mut medians = Vec::new();
    for count in [0, 16] {
        let fixture = Fixture::new(count, 128 * 1024 * 1024);
        let raw = std::env::var_os("FS_MEMORY_BENCH_COMPONENT")
            .map(|path| std::fs::read(path).unwrap())
            .unwrap_or_else(success);
        let digest = fixture.add(&raw);
        let imports =
            falcone_serverless_worker::artifact::validate::validate(&raw, 64 * 1024 * 1024)
                .unwrap()
                .imports;
        // Both measurements exclude the first (compiling) call. A supplied real
        // workload may reject the fixture parameters; only successful loading is
        // required for this measurement, independently of its handler outcome.
        for _ in 0..6 {
            let mut request = Spec::new(&digest).request();
            request["projection"]["imports"] = json!(imports);
            fixture.request(request);
            assert!(!fixture.files.facts.lock().unwrap().last().unwrap()["cold_start"].is_null());
        }
        let facts = fixture.files.facts.lock().unwrap();
        let mut repeated: Vec<_> = facts
            .iter()
            .skip(1)
            .map(|fact| fact["load_duration_ns"].as_u64().unwrap())
            .collect();
        repeated.sort_unstable();
        medians.push(repeated[repeated.len() / 2]);
    }
    println!(
        "memory_cache_repeated_load before_ns={} after_ns={}",
        medians[0], medians[1]
    );
}

#[test]
fn memory_file_identity_changes_force_full_checks_even_for_identical_bytes() {
    for kind in ["component", "evidence", "root", "compiled"] {
        let fixture = Fixture::new(16, 128 * 1024 * 1024);
        let digest = fixture.add(&success());
        assert_eq!(fixture.call(&digest).status, 200);
        assert_eq!(fixture.call(&digest).status, 200);
        assert!(fixture.hit());
        let path = match kind {
            "component" => fixture.path(&digest, "wasm"),
            "evidence" => fixture.path(&digest, "signature.json"),
            "root" => fixture
                .roots
                .join(format!("{}.json", artifact_evidence(&digest).key_id)),
            "compiled" => std::fs::read_dir(fixture.dir.0.join("cache"))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| path.extension().is_some_and(|ext| ext == "cache"))
                .unwrap(),
            _ => unreachable!(),
        };
        let bytes = std::fs::read(&path).unwrap();
        // Atomic replacement makes this deterministic even on low-resolution filesystems.
        let replacement = path.with_extension("replacement");
        std::fs::write(&replacement, bytes).unwrap();
        std::fs::rename(replacement, path).unwrap();
        let before = fixture
            .server
            .cache_hooks()
            .artifact_reads
            .load(Ordering::Acquire);
        assert_eq!(fixture.call(&digest).status, 200, "{kind}");
        assert!(!fixture.hit(), "{kind}");
        assert_eq!(
            fixture
                .server
                .cache_hooks()
                .artifact_reads
                .load(Ordering::Acquire),
            before + 1
        );
        assert_eq!(fixture.call(&digest).status, 200);
        assert!(fixture.hit());
    }
}

#[test]
fn memory_handles_projected_trust_roots_and_detects_rotation() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new(16, 128 * 1024 * 1024);
    let digest = fixture.add(&success());
    let root = fixture
        .roots
        .join(format!("{}.json", artifact_evidence(&digest).key_id));
    let target = fixture.roots.join("projected-root");
    std::fs::rename(&root, &target).unwrap();
    symlink(&target, &root).unwrap();
    assert_eq!(fixture.call(&digest).status, 200);
    assert_eq!(fixture.call(&digest).status, 200);
    assert!(fixture.hit());
    let revoked = fixture.roots.join("revoked-root");
    std::fs::write(&revoked, b"{}").unwrap();
    std::fs::remove_file(&root).unwrap();
    symlink(revoked, root).unwrap();
    assert_eq!(code(&fixture.call(&digest)).1, "artifact_signature_invalid");
}

#[test]
fn memory_invalidated_in_use_code_stays_charged_until_released() {
    let fixture = Fixture::new(1, 128 * 1024 * 1024);
    let digest = fixture.add(&success());
    assert_eq!(fixture.call(&digest).status, 200);
    let (started, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let first = AtomicBool::new(true);
    fixture.server.hooks().on_setup(move || {
        if first.swap(false, Ordering::AcqRel) {
            started.send(()).unwrap();
            released.lock().unwrap().recv_timeout(LONG).unwrap();
        }
    });
    std::thread::scope(|scope| {
        let held = scope.spawn(|| fixture.call(&digest));
        waiting.recv_timeout(LONG).unwrap();
        let evidence = fixture.path(&digest, "signature.json");
        let replacement = evidence.with_extension("replacement");
        std::fs::write(&replacement, std::fs::read(&evidence).unwrap()).unwrap();
        std::fs::rename(replacement, evidence).unwrap();
        assert_eq!(fixture.call(&digest).status, 200);
        assert!(!fixture.hit());
        assert_eq!(fixture.call(&digest).status, 200);
        assert!(!fixture.hit());
        assert_eq!(fixture.server.memory_cache_stats().0, 1);
        release.send(()).unwrap();
        assert_eq!(held.join().unwrap().status, 200);
    });
    assert_eq!(fixture.call(&digest).status, 200);
    assert!(!fixture.hit());
    assert_eq!(fixture.call(&digest).status, 200);
    assert!(fixture.hit());
}

#[test]
fn memory_import_refusals_yield_to_deadlines_and_cancellation() {
    use falcone_serverless_worker::cache::hooks::Stage;
    for cancel in [false, true] {
        let fixture = Fixture::new(1, 128 * 1024 * 1024);
        let digest = fixture.add(&logging_then_returning("hello", 1, OK_JSON));
        let declared = Spec::new(&digest)
            .with(|s| s.imports = vec!["logging"])
            .request();
        assert_eq!(fixture.request(declared).status, 200);
        let (arrived, reached) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let held = Mutex::new(held);
        fixture.server.cache_hooks().set(move |stage| {
            if stage == Stage::MemoryHit {
                arrived.send(()).unwrap();
                held.lock().unwrap().recv_timeout(LONG).unwrap();
            }
        });
        let spec = Spec::new(&digest).with(|s| s.timeout_ms = if cancel { 30_000 } else { 100 });
        std::thread::scope(|scope| {
            let call = scope.spawn(|| fixture.request(spec.request()));
            reached.recv_timeout(LONG).unwrap();
            if cancel {
                let request = json!({"version":"1", "type":"cancel", "activation_id":spec.activation,
                    "attempt_id":"att-local-0001", "cancel":{"state":"requested"}});
                assert_eq!(
                    post(
                        fixture.server.control_addr(),
                        "/v1/cancel",
                        request.to_string().as_bytes()
                    )
                    .status,
                    200
                );
            } else {
                // The attempt's 100 ms lifetime started before it reached the hook.
                let expired = Instant::now() + Duration::from_millis(100);
                while Instant::now() < expired {
                    std::thread::yield_now();
                }
            }
            release.send(()).unwrap();
            let reply = call.join().unwrap();
            assert_eq!(code(&reply).1, if cancel { "cancelled" } else { "timeout" });
            assert!(fixture.hit());
        });
    }
}

#[test]
fn memory_parallel_unretained_calls_do_not_queue_for_each_full_load() {
    use falcone_serverless_worker::cache::hooks::Stage;
    let fixture = Fixture::new(16, 1);
    let digest = fixture.add(&success());
    // Exclude compilation: only invocation validation should hold these calls.
    assert_eq!(fixture.call(&digest).status, 200);
    let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let peak = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = peak.clone();
    fixture.server.cache_hooks().set(move |stage| {
        if stage == Stage::InvocationValidate {
            let concurrent = active.fetch_add(1, Ordering::AcqRel) + 1;
            peak.fetch_max(concurrent, Ordering::AcqRel);
            std::thread::sleep(Duration::from_millis(300));
            active.fetch_sub(1, Ordering::AcqRel);
        }
    });
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        let calls: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    fixture.call(&digest)
                })
            })
            .collect();
        for call in calls {
            assert_eq!(call.join().unwrap().status, 200);
        }
    });
    assert!(
        observed.load(Ordering::Acquire) > 1,
        "unretained loads were serialized"
    );
    assert_eq!(fixture.server.memory_cache_stats().0, 0);
}

#[test]
fn memory_failed_insertion_preserves_idle_entries() {
    let fixture = Fixture::new(3, 3 * 1024 * 1024);
    let a = fixture.add(&success());
    let b = fixture.add(&guest(
        &[],
        64,
        &[(1024, OK_JSON)],
        &format!("nop {}", ret(OK_JSON.len())),
    ));
    let payload = "x".repeat(1536 * 1024);
    let c = fixture.add(&guest(
        &[],
        64,
        &[(1024, OK_JSON), (4096, &payload)],
        &ret(OK_JSON.len()),
    ));
    assert_eq!(fixture.call(&a).status, 200);
    assert_eq!(fixture.call(&b).status, 200);
    assert_eq!(fixture.server.memory_cache_stats().0, 2);
    let (started, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let first = AtomicBool::new(true);
    fixture.server.hooks().on_setup(move || {
        if first.swap(false, Ordering::AcqRel) {
            started.send(()).unwrap();
            released.lock().unwrap().recv_timeout(LONG).unwrap();
        }
    });
    std::thread::scope(|scope| {
        let held = scope.spawn(|| fixture.call(&a));
        waiting.recv_timeout(LONG).unwrap();
        assert_eq!(fixture.call(&c).status, 200);
        assert!(!fixture.hit());
        assert_eq!(fixture.call(&b).status, 200);
        assert!(fixture.hit(), "failed insertion evicted an idle component");
        release.send(()).unwrap();
        assert_eq!(held.join().unwrap().status, 200);
    });
}

#[test]
fn memory_identity_checks_yield_to_deadlines_and_cancellation() {
    use falcone_serverless_worker::cache::hooks::Stage;
    for cancel in [false, true] {
        let fixture = Fixture::new(1, 128 * 1024 * 1024);
        let digest = fixture.add(&success());
        assert_eq!(fixture.call(&digest).status, 200);
        let (arrived, reached) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let held = Mutex::new(held);
        fixture.server.cache_hooks().set(move |stage| {
            if stage == Stage::MemoryIdentity {
                arrived.send(()).unwrap();
                held.lock().unwrap().recv_timeout(LONG).unwrap();
            }
        });
        let spec = Spec::new(&digest).with(|s| s.timeout_ms = if cancel { 30_000 } else { 100 });
        std::thread::scope(|scope| {
            let (finished, result) = mpsc::channel();
            let fixture = &fixture;
            let request = spec.request();
            scope.spawn(move || finished.send(fixture.request(request)).unwrap());
            reached.recv_timeout(LONG).unwrap();
            if cancel {
                let request = json!({"version":"1", "type":"cancel", "activation_id":spec.activation,
                    "attempt_id":"att-local-0001", "cancel":{"state":"requested"}});
                assert_eq!(
                    post(
                        fixture.server.control_addr(),
                        "/v1/cancel",
                        request.to_string().as_bytes()
                    )
                    .status,
                    200
                );
            }
            // The request must finish while the identity check is still stalled.
            let reply = result.recv_timeout(Duration::from_secs(2));
            release.send(()).unwrap();
            assert_eq!(
                code(&reply.unwrap()).1,
                if cancel { "cancelled" } else { "timeout" }
            );
            assert!(
                fixture.files.facts.lock().unwrap().last().unwrap()["load_duration_ns"]
                    .as_u64()
                    .unwrap()
                    > 0
            );
        });
    }
}

#[test]
fn memory_gate_waits_are_included_in_load_usage() {
    use falcone_serverless_worker::cache::hooks::Stage;
    let fixture = Fixture::new(16, 128 * 1024 * 1024);
    let digest = fixture.add(&success());
    let (arrived, reached) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let held = Mutex::new(held);
    fixture.server.cache_hooks().set(move |stage| {
        if stage == Stage::Compile {
            arrived.send(()).unwrap();
            held.lock().unwrap().recv_timeout(LONG).unwrap();
        }
    });
    std::thread::scope(|scope| {
        let first = scope.spawn(|| fixture.call(&digest));
        reached.recv_timeout(LONG).unwrap();
        let second = scope.spawn(|| fixture.call(&digest));
        let short = Spec::new(&digest).with(|s| s.timeout_ms = 300);
        let reply = fixture.request(short.request());
        assert_eq!(code(&reply).1, "timeout");
        {
            let facts = fixture.files.facts.lock().unwrap();
            let fact = facts.last().unwrap();
            assert!(fact["load_duration_ns"].as_u64().unwrap() > 0);
        }
        // Keep compilation blocked long enough to make a missing gate wait obvious.
        std::thread::sleep(Duration::from_millis(300));
        release.send(()).unwrap();
        assert_eq!(first.join().unwrap().status, 200);
        assert_eq!(second.join().unwrap().status, 200);
    });
    let facts = fixture.files.facts.lock().unwrap();
    let waiter = facts
        .iter()
        .find(|fact| fact["memory_cache_hit"] == true)
        .unwrap();
    assert_eq!(waiter["cold_start"], false);
    assert!(waiter["load_duration_ns"].as_u64().unwrap() >= 300_000_000);
}
